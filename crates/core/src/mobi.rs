use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};
use std::fs::File;
use std::io::{Read, Write as _};
use std::ops::Range;
use std::path::Path;
use std::sync::LazyLock;

use anyhow::{Context, Result, bail, ensure};
use quick_xml::escape::escape;
use regex::bytes::Regex;
use scraper::{ElementRef, Html, Node};
use zip::write::SimpleFileOptions;

pub const DRM_MESSAGE: &str = "This book is protected by DRM and can't be opened.";

#[derive(Debug)]
pub struct DrmProtected;

impl fmt::Display for DrmProtected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(DRM_MESSAGE)
    }
}

impl std::error::Error for DrmProtected {}

pub fn import_extension(extension: &str) -> Option<&'static str> {
    if extension.eq_ignore_ascii_case("com.adobe.pdf") {
        return Some("pdf");
    }
    ["epub", "pdf", "mobi", "azw", "azw3", "kfx", "kfx-zip"]
        .into_iter()
        .find(|format| extension.eq_ignore_ascii_case(format))
}

pub(crate) fn is_kindle(source: &Path) -> Result<bool> {
    let mut header = [0; 78];
    let mut file = File::open(source)?;
    let size = file.read(&mut header)?;
    let extension = source
        .extension()
        .and_then(|ext| import_extension(ext.to_str()?));
    if matches!(extension, Some("kfx" | "kfx-zip"))
        || header.starts_with(b"CONT")
        || header.starts_with(b"\xeaDRMION\xee")
    {
        bail!(DrmProtected);
    }
    if size == header.len() && header[60..68] == *b"BOOKMOBI" {
        return Ok(true);
    }
    Ok(!header.starts_with(b"PK") && matches!(extension, Some("mobi" | "azw" | "azw3")))
}

fn bytes(data: &[u8], offset: usize, len: usize) -> Result<&[u8]> {
    data.get(offset..offset.saturating_add(len))
        .context("Truncated Kindle data")
}

fn u16_at(data: &[u8], offset: usize) -> Result<usize> {
    Ok(u16::from_be_bytes(bytes(data, offset, 2)?.try_into()?) as usize)
}

fn u32_at(data: &[u8], offset: usize) -> Result<usize> {
    Ok(u32::from_be_bytes(bytes(data, offset, 4)?.try_into()?) as usize)
}

fn index_at(data: &[u8], offset: usize) -> Option<usize> {
    u32_at(data, offset)
        .ok()
        .filter(|&value| value != u32::MAX as usize)
}

fn read_varint(data: &mut &[u8]) -> Result<usize> {
    let mut value = 0;
    for _ in 0..5 {
        let (&next, rest) = data
            .split_first()
            .context("Truncated Kindle index integer")?;
        *data = rest;
        value = (value << 7) | usize::from(next & 0x7f);
        if next & 0x80 != 0 {
            return Ok(value);
        }
    }
    bail!("Invalid Kindle index integer")
}

// https://wiki.mobileread.com/wiki/MOBI#Format defines PDB record offsets, the MOBI header and EXTH.
struct Pdb<'a> {
    data: &'a [u8],
    offsets: Vec<usize>,
}

impl<'a> Pdb<'a> {
    fn parse(data: &'a [u8]) -> Result<Self> {
        ensure!(
            data.get(60..68) == Some(b"BOOKMOBI"),
            "Invalid MOBI database"
        );
        let count = u16_at(data, 76)?;
        let directory_end = 78 + count * 8;
        bytes(data, 78, count * 8)?;
        let mut offsets = Vec::with_capacity(count + 1);
        let mut previous = directory_end;
        for i in 0..count {
            let offset = u32_at(data, 78 + i * 8)?;
            ensure!(
                (previous..=data.len()).contains(&offset),
                "Invalid MOBI record offset"
            );
            offsets.push(offset);
            previous = offset;
        }
        offsets.push(data.len());
        Ok(Self { data, offsets })
    }

    fn record(&self, index: usize) -> Result<&'a [u8]> {
        let pair = self
            .offsets
            .get(index..index.saturating_add(2))
            .context("Missing Kindle record")?;
        Ok(&self.data[pair[0]..pair[1]])
    }

    fn len(&self) -> usize {
        self.offsets.len() - 1
    }
}

struct Header<'a> {
    record: &'a [u8],
    start: usize,
    version: usize,
    encoding: usize,
    text_len: usize,
    text_records: usize,
    flows: Vec<Range<usize>>,
    exth: BTreeMap<usize, &'a [u8]>,
}

impl<'a> Header<'a> {
    fn parse(pdb: &Pdb<'a>, start: usize) -> Result<Self> {
        let data = pdb.record(start)?;
        ensure!(data.get(16..20) == Some(b"MOBI"), "Missing MOBI header");
        if u16_at(data, 12)? != 0 {
            bail!(DrmProtected);
        }
        let end = 16 + u32_at(data, 20)?;
        let record = bytes(data, 0, end)?;
        let drm_table = index_at(record, 0xa8).is_some_and(|offset| offset != 0)
            && index_at(record, 0xac).is_some_and(|count| count != 0);
        if drm_table || index_at(record, 0xb4).is_some_and(|flags| flags != 0) {
            bail!(DrmProtected);
        }
        let mut exth = BTreeMap::new();
        if u32_at(record, 0x80).unwrap_or(0) & 0x40 != 0 {
            let extension = bytes(data, end, data.len() - end)?;
            ensure!(extension.starts_with(b"EXTH"), "Missing EXTH metadata");
            let size = u32_at(extension, 4)?;
            let count = u32_at(extension, 8)?;
            let mut position = 12;
            for _ in 0..count {
                let kind = u32_at(extension, position)?;
                let length = u32_at(extension, position + 4)?;
                ensure!(
                    length >= 8 && position + length <= size,
                    "Invalid EXTH entry"
                );
                let value = bytes(extension, position + 8, length - 8)?;
                exth.entry(kind).or_insert(value);
                position += length;
            }
        }
        if exth.get(&405).is_some_and(|value| value.ends_with(&[1]))
            || exth
                .get(&406)
                .is_some_and(|value| value.iter().any(|&byte| byte != 0))
        {
            bail!(DrmProtected);
        }
        let mut header = Self {
            record,
            start,
            version: u32_at(record, 0x24)?,
            encoding: u32_at(record, 0x1c)?,
            text_len: u32_at(record, 4)?,
            text_records: u16_at(record, 8)?,
            flows: Vec::new(),
            exth,
        };
        if header.version == 8
            && let Some(fdst) = header.index(0xc0).and_then(|index| pdb.record(index).ok())
            && fdst.starts_with(b"FDST")
        {
            let header_len = u32_at(fdst, 4)?;
            let count = u32_at(fdst, 8)?;
            bytes(fdst, header_len, count * 8)?;
            ensure!(count > 0, "Missing KF8 text flow");
            let mut previous = 0;
            for i in 0..count {
                let start = u32_at(fdst, header_len + i * 8)?;
                let end = u32_at(fdst, header_len + i * 8 + 4)?;
                ensure!(start == previous && start <= end, "Invalid KF8 flow range");
                header.flows.push(start..end);
                previous = end;
            }
            // KindleGen 的 PalmDOC 长度可能只含正文，后续 CSS 和 SVG 仍在同一组压缩记录中。
            header.text_len = header.text_len.max(previous);
        } else if header.version == 8 {
            ensure!(
                u32_at(record, 0xc4).unwrap_or(1) <= 1,
                "Missing KF8 FDST record"
            );
        }
        Ok(header)
    }

    fn index(&self, offset: usize) -> Option<usize> {
        Some(self.start + index_at(self.record, offset)?)
    }

    fn number(&self, tag: usize) -> Option<usize> {
        index_at(self.exth.get(&tag)?, 0)
    }

    fn string(&self, tag: usize) -> Option<String> {
        let text = decode(self.exth.get(&tag)?, self.encoding);
        let text = text.trim_matches('\0').trim();
        (!text.is_empty()).then(|| text.to_owned())
    }

    fn first_resource(&self) -> usize {
        self.index(0x6c)
            .unwrap_or(self.start + 1 + self.text_records)
    }

    fn text(&self, pdb: &Pdb<'_>) -> Result<Vec<u8>> {
        ensure!(
            self.text_len <= 128 * 1024 * 1024,
            "Kindle text exceeds the import size limit"
        );
        ensure!(
            self.start + self.text_records < pdb.len(),
            "Missing Kindle text records"
        );
        let compression = u16_at(self.record, 0)?;
        let mut huff = if compression == 0x4448 {
            Some(Huff::parse(
                pdb,
                self.index(0x70).context("Missing HUFF record index")?,
                u32_at(self.record, 0x74)?,
            )?)
        } else {
            None
        };
        let flags = if self.version >= 5 {
            u16_at(self.record, 0xf2).unwrap_or(0)
        } else {
            0
        };
        let mut text = Vec::with_capacity(self.text_len);
        for i in 1..=self.text_records {
            let mut data = pdb.record(self.start + i)?;
            for _ in 0..(flags >> 1).count_ones() {
                let tail = &data[data.len().saturating_sub(4)..];
                let size = tail.iter().fold(0, |size, &byte| {
                    let high = if byte & 0x80 == 0 { size << 7 } else { 0 };
                    high | usize::from(byte & 0x7f)
                });
                ensure!(size > 0, "Invalid MOBI text trailer");
                data = bytes(
                    data,
                    0,
                    data.len()
                        .checked_sub(size)
                        .context("Invalid MOBI text trailer")?,
                )?;
            }
            if flags & 1 != 0 {
                let overlap =
                    usize::from(data.last().context("Missing MOBI text overlap")? & 3) + 1;
                data = bytes(
                    data,
                    0,
                    data.len()
                        .checked_sub(overlap)
                        .context("Invalid MOBI text overlap")?,
                )?;
            }
            let limit = self.text_len - text.len() + 4096;
            match compression {
                1 => {
                    ensure!(data.len() <= limit, "Invalid MOBI text length");
                    text.extend_from_slice(data);
                }
                2 => palm_doc(data, &mut text, limit)?,
                0x4448 => huff
                    .as_mut()
                    .context("Missing HUFF tables")?
                    .decode(data, &mut text, limit, 0)?,
                _ => bail!("Unsupported MOBI compression {compression}"),
            }
            text.truncate(self.text_len);
        }
        ensure!(text.len() == self.text_len, "Truncated MOBI text");
        Ok(text)
    }
}

// https://wiki.mobileread.com/wiki/PalmDOC#LZ77_compression and https://wiki.mobileread.com/wiki/MOBI#Description (HUFF/CDIC).
fn palm_doc(data: &[u8], out: &mut Vec<u8>, limit: usize) -> Result<()> {
    let start = out.len();
    let mut i = 0;
    while i < data.len() {
        let byte = data[i];
        i += 1;
        match byte {
            1..=8 => {
                out.extend_from_slice(bytes(data, i, usize::from(byte))?);
                i += usize::from(byte);
            }
            0 | 9..=127 => out.push(byte),
            128..=191 => {
                let code = u16_at(data, i - 1)?;
                i += 1;
                let distance = (code >> 3) & 0x7ff;
                ensure!(
                    distance > 0 && distance <= out.len() - start,
                    "Invalid PalmDOC back reference"
                );
                for _ in 0..(code & 7) + 3 {
                    out.push(out[out.len() - distance]);
                }
            }
            _ => out.extend_from_slice(&[b' ', byte ^ 0x80]),
        }
        ensure!(
            out.len() - start <= limit,
            "PalmDOC record exceeds its text length"
        );
    }
    Ok(())
}

struct Huff<'a> {
    prefix: [(usize, bool, u64); 256],
    codes: [(u64, u64); 33],
    phrases: Vec<Option<(Cow<'a, [u8]>, bool)>>,
    cached_bytes: usize,
}

impl<'a> Huff<'a> {
    fn parse(pdb: &Pdb<'a>, start: usize, count: usize) -> Result<Self> {
        ensure!(
            count >= 2 && count <= pdb.len() - start.min(pdb.len()),
            "Invalid HUFF/CDIC record count"
        );
        let data = pdb.record(start)?;
        ensure!(data.starts_with(b"HUFF\0\0\0\x18"), "Invalid HUFF record");
        let prefix_at = u32_at(data, 8)?;
        let codes_at = u32_at(data, 12)?;
        let mut prefix = [(0, false, 0); 256];
        let mut codes = [(0, 0); 33];
        for (i, slot) in prefix.iter_mut().enumerate() {
            let value = u32_at(data, prefix_at + 4 * i)?;
            let len = value & 31;
            let terminal = value & 0x80 != 0;
            ensure!(len != 0 && (len > 8 || terminal), "Invalid HUFF prefix");
            *slot = (len, terminal, (((value >> 8) as u64 + 1) << (32 - len)) - 1);
        }
        for (len, slot) in codes.iter_mut().enumerate().skip(1) {
            let min = u32_at(data, codes_at + 8 * (len - 1))? as u64;
            let max = u32_at(data, codes_at + 8 * (len - 1) + 4)? as u64;
            *slot = (min << (32 - len), ((max + 1) << (32 - len)) - 1);
        }
        let mut phrases = Vec::new();
        let total = u32_at(pdb.record(start + 1)?, 8)?;
        for i in start + 1..start + count {
            let data = pdb.record(i)?;
            ensure!(data.starts_with(b"CDIC\0\0\0\x10"), "Invalid CDIC record");
            let bits = u32_at(data, 12)?;
            ensure!(
                bits <= 16 && u32_at(data, 8)? == total,
                "Invalid CDIC dictionary"
            );
            let entries = (1 << bits).min(total - phrases.len());
            for j in 0..entries {
                let at = 16 + u16_at(data, 16 + 2 * j)?;
                let len = u16_at(data, at)?;
                phrases.push(Some((
                    Cow::Borrowed(bytes(data, at + 2, len & 0x7fff)?),
                    len & 0x8000 != 0,
                )));
            }
        }
        ensure!(phrases.len() == total, "Truncated CDIC dictionary");
        Ok(Self {
            prefix,
            codes,
            phrases,
            cached_bytes: 0,
        })
    }

    fn decode(
        &mut self,
        input: &[u8],
        out: &mut Vec<u8>,
        limit: usize,
        depth: usize,
    ) -> Result<()> {
        ensure!(depth < 64, "CDIC dictionary is nested too deeply");
        let start = out.len();
        let mut bit = 0;
        while bit < input.len() * 8 {
            let byte = bit / 8;
            let mut window = [0; 8];
            let used = (input.len() - byte).min(5);
            window[..used].copy_from_slice(&input[byte..byte + used]);
            let code = (u64::from_be_bytes(window) << (bit % 8)) >> 32;
            let (mut len, terminal, mut max) = self.prefix[(code >> 24) as usize];
            if !terminal {
                while len < 32 && code < self.codes[len].0 {
                    len += 1;
                }
                max = self.codes[len].1;
            }
            bit += len;
            if bit > input.len() * 8 {
                break;
            }
            let value = max.checked_sub(code).context("Invalid HUFF code")?;
            let index = (value >> (32 - len)) as usize;
            let slot = self
                .phrases
                .get_mut(index)
                .context("Invalid CDIC phrase index")?;
            let Some((phrase, literal)) = slot.as_ref() else {
                bail!("Cyclic CDIC dictionary");
            };
            let remaining = limit - (out.len() - start);
            if *literal {
                ensure!(
                    phrase.len() <= remaining,
                    "HUFF record exceeds its text length"
                );
                out.extend_from_slice(phrase);
                continue;
            }
            let (phrase, _) = slot.take().context("Missing CDIC phrase")?;
            let mut expanded = Vec::new();
            self.decode(&phrase, &mut expanded, remaining, depth + 1)?;
            self.cached_bytes += expanded.len();
            ensure!(
                self.cached_bytes <= 128 * 1024 * 1024,
                "CDIC dictionary exceeds the import size limit"
            );
            out.extend_from_slice(&expanded);
            self.phrases[index] = Some((Cow::Owned(expanded), true));
        }
        Ok(())
    }
}

struct IndexEntry<'a> {
    key: &'a [u8],
    tags: BTreeMap<u8, Vec<usize>>,
}

impl IndexEntry<'_> {
    fn tag(&self, tag: u8, index: usize) -> Option<usize> {
        self.tags.get(&tag)?.get(index).copied()
    }
}

struct Index<'a> {
    entries: Vec<IndexEntry<'a>>,
    strings: Vec<&'a [u8]>,
}

impl<'a> Index<'a> {
    fn parse(pdb: &Pdb<'a>, index: usize) -> Result<Self> {
        let meta = pdb.record(index)?;
        ensure!(meta.starts_with(b"INDX"), "Missing Kindle index metadata");
        let tagx = u32_at(meta, 4)?;
        ensure!(bytes(meta, tagx, 4)? == b"TAGX", "Missing TAGX table");
        let tagx_len = u32_at(meta, tagx + 4)?;
        let control_count = u32_at(meta, tagx + 8)?;
        ensure!(
            tagx_len >= 12 && tagx_len.is_multiple_of(4),
            "Invalid TAGX table"
        );
        let descriptors = bytes(meta, tagx + 12, tagx_len - 12)?;
        let records = u32_at(meta, 24)?;
        let ctoc_records = u32_at(meta, 52)?;
        let ctoc_start = index + 1 + records;
        ensure!(
            ctoc_start + ctoc_records <= pdb.len(),
            "Truncated Kindle index records"
        );
        let strings = (ctoc_start..ctoc_start + ctoc_records)
            .map(|i| pdb.record(i))
            .collect::<Result<Vec<_>>>()?;
        let mut entries = Vec::new();
        for i in index + 1..ctoc_start {
            let data = pdb.record(i)?;
            ensure!(data.starts_with(b"INDX"), "Missing Kindle index data");
            let idxt = u32_at(data, 20)?;
            let count = u32_at(data, 24)?;
            ensure!(bytes(data, idxt, 4)? == b"IDXT", "Missing IDXT offsets");
            bytes(data, idxt + 4, count * 2)?;
            let mut positions = (0..count)
                .map(|j| u16_at(data, idxt + 4 + j * 2))
                .collect::<Result<Vec<_>>>()?;
            positions.push(idxt);
            for pair in positions.windows(2) {
                let entry = data.get(pair[0]..pair[1]).context("Invalid IDXT entry")?;
                let key_len = usize::from(*entry.first().context("Empty IDXT entry")?);
                let key = bytes(entry, 1, key_len)?;
                let controls = bytes(entry, 1 + key_len, control_count)?;
                let mut values = &entry[1 + key_len + control_count..];
                let mut control_index = 0;
                let mut present = Vec::new();
                for &[id, width, mask, end] in descriptors.as_chunks::<4>().0 {
                    if end == 1 {
                        control_index += 1;
                        continue;
                    }
                    let value = controls
                        .get(control_index)
                        .context("Invalid TAGX control byte")?
                        & mask;
                    if value == 0 {
                        continue;
                    }
                    if value == mask && mask.count_ones() > 1 {
                        present.push((id, None, read_varint(&mut values)?));
                    } else {
                        let count =
                            usize::from(value >> mask.trailing_zeros()) * usize::from(width);
                        present.push((id, Some(count), 0));
                    }
                }
                let mut tags = BTreeMap::new();
                for (id, count, len) in present {
                    let mut tag = Vec::new();
                    if let Some(count) = count {
                        for _ in 0..count {
                            tag.push(read_varint(&mut values)?);
                        }
                    } else {
                        let mut encoded = bytes(values, 0, len)?;
                        values = &values[len..];
                        while !encoded.is_empty() {
                            tag.push(read_varint(&mut encoded)?);
                        }
                    }
                    tags.entry(id).or_insert_with(Vec::new).extend(tag);
                }
                entries.push(IndexEntry { key, tags });
            }
        }
        Ok(Self { entries, strings })
    }

    fn string(&self, offset: usize) -> Result<&'a [u8]> {
        let mut data = self
            .strings
            .get(offset >> 16)
            .and_then(|record| record.get((offset & 0xffff)..))
            .context("Missing Kindle index string")?;
        let len = read_varint(&mut data)?;
        bytes(data, 0, len)
    }
}

struct Part {
    start: usize,
    markup: Vec<u8>,
}

struct Content<'a> {
    parts: Vec<Part>,
    fragments: Vec<Fragment>,
    flows: Vec<&'a [u8]>,
}

struct Fragment {
    part: usize,
    position: usize,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Target {
    Filepos(usize),
    Fid(usize, usize),
}

struct TocEntry {
    label: String,
    href: String,
    depth: usize,
}

struct Asset<'a> {
    path: String,
    media: &'static str,
    data: Cow<'a, [u8]>,
}

struct Markup<'a> {
    anchors: BTreeMap<Target, String>,
    flows: Vec<Option<Asset<'a>>>,
    images: Vec<Option<Asset<'a>>>,
    fixed_layout: bool,
}

static PAGEBREAK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i-u)<mbp:pagebreak\b[^>]*>(?:\s*</mbp:pagebreak\s*>)?").unwrap()
});
static HEAD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?is-u)<head\b[^>]*>.*?</head\s*>").unwrap());
static BODY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i-u)<body\b[^>]*>").unwrap());
static START_TAG: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is-u)<!--.*?-->|<([a-z][\w:.-]*)(?:[^>'"]|"[^"]*"|'[^']*')*>"#).unwrap()
});
static POSITION_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?i-u)(?:kindle:pos:fid:[0-9a-v]+:off:[0-9a-v]+|\bfilepos\s*=\s*["']?([0-9]+))"#)
        .unwrap()
});
static RESOURCE_LINK: LazyLock<regex::Regex> = LazyLock::new(|| {
    regex::Regex::new(r"(?i)kindle:(embed|flow):([0-9a-v]+)(?:\?mime=[a-z0-9.+/-]+)?").unwrap()
});

fn decode(data: &[u8], encoding: usize) -> Cow<'_, str> {
    if encoding != 1252 || data.is_ascii() {
        return String::from_utf8_lossy(data);
    }
    const WINDOWS_1252: [char; 32] = [
        '€', '�', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '�', 'Ž', '�', '�', '‘',
        '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '�', 'ž', 'Ÿ',
    ];
    Cow::Owned(
        data.iter()
            .map(|&byte| match byte {
                0x80..=0x9f => WINDOWS_1252[usize::from(byte - 0x80)],
                _ => char::from(byte),
            })
            .collect(),
    )
}

fn locale(code: usize) -> &'static str {
    match (code & 0x3ff, code >> 10) {
        (0x01, _) => "ar",
        (0x04, 1 | 3 | 5) => "zh-Hant",
        (0x04, _) => "zh-Hans",
        (0x05, _) => "cs",
        (0x06, _) => "da",
        (0x07, _) => "de",
        (0x08, _) => "el",
        (0x09, 2) => "en-GB",
        (0x09, _) => "en",
        (0x0a, _) => "es",
        (0x0b, _) => "fi",
        (0x0c, _) => "fr",
        (0x0d, _) => "he",
        (0x0e, _) => "hu",
        (0x0f, _) => "is",
        (0x10, _) => "it",
        (0x11, _) => "ja",
        (0x12, _) => "ko",
        (0x13, _) => "nl",
        (0x14, _) => "no",
        (0x15, _) => "pl",
        (0x16, 1) => "pt-BR",
        (0x16, _) => "pt",
        (0x18, _) => "ro",
        (0x19, _) => "ru",
        (0x1b, _) => "sk",
        (0x1d, _) => "sv",
        (0x1e, _) => "th",
        (0x1f, _) => "tr",
        (0x21, _) => "id",
        (0x22, _) => "uk",
        (0x2a, _) => "vi",
        (0x39, _) => "hi",
        _ => "und",
    }
}

fn legacy_parts(text: &[u8]) -> Vec<Part> {
    let mut parts = Vec::new();
    let mut start = 0;
    for delimiter in PAGEBREAK.find_iter(text) {
        parts.push(Part {
            start,
            markup: text[start..delimiter.start()].to_vec(),
        });
        start = delimiter.end();
    }
    parts.push(Part {
        start,
        markup: text[start..].to_vec(),
    });
    parts
}

// https://wiki.mobileread.com/wiki/KF8 and KindleUnpack's reconstruction notes describe SKEL/FRAG.
fn kf8_parts<'a>(pdb: &Pdb<'_>, header: &Header<'_>, text: &'a [u8]) -> Result<Content<'a>> {
    let mut flows: Vec<_> = header
        .flows
        .iter()
        .map(|range| &text[range.clone()])
        .collect();
    if flows.is_empty() {
        flows.push(text);
    }
    let body = flows[0];
    let Some(skel) = header.index(0xfc) else {
        ensure!(header.index(0xf8).is_none(), "Missing KF8 skeleton index");
        return Ok(Content {
            parts: legacy_parts(body),
            fragments: Vec::new(),
            flows,
        });
    };
    let skeletons = Index::parse(pdb, skel).context("Read KF8 skeleton index")?;
    let frags = header
        .index(0xf8)
        .map(|frag| Index::parse(pdb, frag))
        .transpose()
        .context("Read KF8 fragment index")?;
    let entries = frags
        .as_ref()
        .map_or(&[][..], |index| index.entries.as_slice());
    let mut fragments = Vec::with_capacity(entries.len());
    let mut parts = Vec::new();
    let mut previous_end = 0;
    for skeleton in skeletons.entries {
        let count = skeleton.tag(1, 0).context("Missing KF8 fragment count")?;
        let start = skeleton.tag(6, 0).context("Missing KF8 skeleton start")?;
        let len = skeleton.tag(6, 1).context("Missing KF8 skeleton length")?;
        ensure!(start >= previous_end, "Overlapping KF8 sections");
        let raw = bytes(body, start, len)?;
        let mut source = start + len;
        let mut markup = Vec::new();
        let mut copied = 0usize;
        let group = entries
            .get(fragments.len()..fragments.len().saturating_add(count))
            .context("Missing KF8 fragments")?;
        for fragment in group {
            let absolute: usize = std::str::from_utf8(fragment.key)?.parse()?;
            let position = absolute
                .checked_sub(start)
                .context("Invalid KF8 fragment position")?;
            let len = fragment.tag(6, 1).context("Missing KF8 fragment length")?;
            let until = position
                .checked_sub(markup.len())
                .and_then(|skip| copied.checked_add(skip))
                .context("Out-of-order KF8 fragments")?;
            markup.extend_from_slice(
                raw.get(copied..until)
                    .context("Invalid KF8 fragment insertion")?,
            );
            markup.extend_from_slice(bytes(body, source, len)?);
            copied = until;
            source += len;
            fragments.push(Fragment {
                part: parts.len(),
                position,
            });
        }
        markup.extend_from_slice(&raw[copied..]);
        previous_end = source;
        parts.push(Part { start, markup });
    }
    ensure!(fragments.len() == entries.len(), "Unassigned KF8 fragments");
    Ok(Content {
        parts,
        fragments,
        flows,
    })
}

fn kindle_target(href: &str) -> Option<Target> {
    let (fid, offset) = href.strip_prefix("kindle:pos:fid:")?.split_once(":off:")?;
    Some(Target::Fid(
        usize::from_str_radix(fid, 32).ok()?,
        usize::from_str_radix(offset, 32).ok()?,
    ))
}

fn part_path(index: usize) -> String {
    format!("part-{index}.xhtml")
}

fn mark_anchors(
    parts: &mut [Part],
    fragments: &[Fragment],
    targets: BTreeSet<Target>,
) -> BTreeMap<Target, String> {
    let mut requests = vec![BTreeMap::<usize, Vec<Target>>::new(); parts.len()];
    for target in targets {
        let (index, offset) = match target {
            Target::Filepos(position) => {
                let index = parts
                    .partition_point(|part| part.start <= position)
                    .saturating_sub(1);
                (index, position.saturating_sub(parts[index].start))
            }
            Target::Fid(fid, offset) => {
                let Some(fragment) = fragments.get(fid) else {
                    continue;
                };
                (fragment.part, fragment.position.saturating_add(offset))
            }
        };
        let offset = if offset < parts[index].markup.len() {
            offset
        } else {
            0
        };
        requests[index].entry(offset).or_default().push(target);
    }

    let mut hrefs = BTreeMap::new();
    for (index, (part, requests)) in parts.iter_mut().zip(requests).enumerate() {
        if requests.is_empty() {
            continue;
        }
        let body_start = BODY.find(&part.markup).map_or(0, |tag| tag.end());
        let tags: Vec<_> = START_TAG
            .captures_iter(&part.markup[body_start..])
            .filter_map(|capture| {
                let name = capture.get(1)?.as_bytes().to_ascii_lowercase();
                if matches!(
                    name.as_slice(),
                    b"html"
                        | b"head"
                        | b"body"
                        | b"meta"
                        | b"link"
                        | b"style"
                        | b"guide"
                        | b"reference"
                        | b"mbp:pagebreak"
                ) {
                    return None;
                }
                let tag = capture.get(0)?;
                Some((body_start + tag.start(), body_start + capture.get(1)?.end()))
            })
            .collect();
        let mut marks = BTreeSet::new();
        for (offset, targets) in requests {
            let tag = tags.partition_point(|&(start, _)| start <= offset);
            let path = part_path(index);
            let href = if offset >= body_start && tag != 0 {
                let (start, after_name) = tags[tag - 1];
                marks.insert((start, after_name));
                format!("{path}#lectio-pos-{start}")
            } else {
                path
            };
            for target in targets {
                hrefs.insert(target, href.clone());
            }
        }
        let mut markup = Vec::new();
        let mut copied = 0usize;
        for (start, position) in marks {
            markup.extend_from_slice(&part.markup[copied..position]);
            markup.extend_from_slice(
                format!(" data-lectio-position=\"lectio-pos-{start}\"").as_bytes(),
            );
            copied = position;
        }
        markup.extend_from_slice(&part.markup[copied..]);
        part.markup = markup;
    }
    hrefs
}

fn image(data: &[u8], index: usize) -> Option<Asset<'_>> {
    let data = if data.starts_with(b"CRES") {
        data.get(12..)?
    } else {
        data
    };
    let (ext, media) = match data {
        [0xff, 0xd8, 0xff, ..] => ("jpg", "image/jpeg"),
        b if b.starts_with(b"\x89PNG\r\n\x1a\n") => ("png", "image/png"),
        b if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") => ("gif", "image/gif"),
        b if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") => ("webp", "image/webp"),
        _ => return None,
    };
    imagesize::blob_size(data).ok()?;
    Some(Asset {
        path: format!("image-{index}.{ext}"),
        media,
        data: Cow::Borrowed(data),
    })
}

impl Markup<'_> {
    fn resource(&self, kind: &str, index: usize) -> Option<&str> {
        let asset = if kind.eq_ignore_ascii_case("embed") {
            self.images.get(index.checked_sub(1)?)?
        } else {
            self.flows.get(index)?
        };
        Some(&asset.as_ref()?.path)
    }

    fn rewrite_resources(&self, content: &str) -> String {
        RESOURCE_LINK
            .replace_all(content, |captures: &regex::Captures<'_>| {
                usize::from_str_radix(&captures[2], 32)
                    .ok()
                    .and_then(|index| self.resource(&captures[1], index))
                    .unwrap_or("")
                    .to_owned()
            })
            .into_owned()
    }

    fn element_href(&self, element: ElementRef<'_>) -> Option<String> {
        if let Some(position) = element.attr("filepos").and_then(|value| value.parse().ok())
            && let Some(href) = self.anchors.get(&Target::Filepos(position))
        {
            return Some(href.clone());
        }
        let href = element.attr("href")?;
        if let Some(target) = kindle_target(&href.to_ascii_lowercase()) {
            return self.anchors.get(&target).cloned();
        }
        if href.starts_with("kindle:")
            || href
                .trim_start()
                .to_ascii_lowercase()
                .starts_with("javascript:")
        {
            return None;
        }
        Some(href.to_owned())
    }

    fn inline_contents(&self, doc: &Html, path: &str, guide: &mut Option<String>) -> Vec<TocEntry> {
        let root = doc.root_element();
        if guide.is_none() {
            *guide = root
                .descendent_elements()
                .find(|element| {
                    element.value().name() == "reference" && element.attr("type") == Some("toc")
                })
                .and_then(|element| self.element_href(element));
        }
        let scope = root.descendent_elements().find(|element| {
            element.value().name() == "nav"
                && element
                    .attr("epub:type")
                    .is_some_and(|types| types.split_whitespace().any(|ty| ty == "toc"))
        });
        let mut start = None;
        let contents = if let Some(nav) = scope {
            nav
        } else {
            let Some((guide_path, id)) = guide.as_deref().map(|href| {
                href.split_once('#')
                    .map_or((href, None), |(file, id)| (file, Some(id)))
            }) else {
                return Vec::new();
            };
            if path != guide_path {
                return Vec::new();
            }
            start = id;
            root
        };
        contents
            .descendent_elements()
            .filter_map(|element| {
                if start.is_some() {
                    if element.attr("id") == start || element.attr("data-lectio-position") == start
                    {
                        start = None;
                    } else {
                        return None;
                    }
                }
                if element.value().name() != "a" {
                    return None;
                }
                let href = self.element_href(element)?;
                let href = if href.starts_with('#') {
                    format!("{path}{href}")
                } else {
                    href
                };
                if !href.starts_with("part-") {
                    return None;
                }
                let label = element.text().collect::<String>().trim().to_owned();
                let depth = element
                    .ancestors()
                    .filter_map(ElementRef::wrap)
                    .take_while(|ancestor| *ancestor != contents)
                    .filter(|ancestor| ancestor.value().name() == "li")
                    .count()
                    .saturating_sub(1);
                (!label.is_empty()).then_some(TocEntry { label, href, depth })
            })
            .collect()
    }

    fn write_element(
        &self,
        out: &mut String,
        element: ElementRef<'_>,
        depth: usize,
        headings: &mut Vec<TocEntry>,
        part: usize,
        heading_nav: bool,
    ) -> Result<()> {
        ensure!(depth < 256, "Kindle markup is nested too deeply");
        let tag = element.value().name();
        // KindleGen 把分格放大用的副本和隐藏占位符留在页面里。保留目录锚点，避免再排出一页。
        if self.fixed_layout
            && (element.attr("data-amznremoved-m8") == Some("true")
                || element.attr("style").is_some_and(|style| {
                    style
                        .split(';')
                        .filter_map(|s| s.split_once(':'))
                        .any(|(name, value)| {
                            name.trim().eq_ignore_ascii_case("display")
                                && value.trim().eq_ignore_ascii_case("none")
                        })
                }))
        {
            if let Some(marker) = element.attr("data-lectio-position") {
                write!(out, "<span id=\"{}\"/>", escape(marker))?;
            }
            return Ok(());
        }
        if matches!(
            tag,
            "script"
                | "template"
                | "iframe"
                | "object"
                | "base"
                | "meta"
                | "guide"
                | "reference"
                | "mbp:pagebreak"
        ) {
            return Ok(());
        }
        if tag == "img"
            && let Some(src) = element.attr("src").map(|src| self.rewrite_resources(src))
            && let Some(flow) = self
                .flows
                .iter()
                .flatten()
                .find(|asset| asset.media == "image/svg+xml" && asset.path == src)
        {
            let svg = Html::parse_fragment(std::str::from_utf8(&flow.data)?);
            if let Some(svg) = svg
                .root_element()
                .child_elements()
                .find(|element| element.value().name() == "svg")
            {
                self.write_element(out, svg, depth + 1, headings, part, false)?;
            }
            return Ok(());
        }
        let source = match tag {
            "img" | "image" => element
                .attr("recindex")
                .and_then(|value| value.parse().ok())
                .and_then(|index| self.resource("embed", index))
                .map(str::to_owned)
                .or_else(|| {
                    // SVG 的 xlink:href 带命名空间，attr("href") 只匹配无命名空间的属性。
                    let value = element.attr("src").or_else(|| {
                        element
                            .value()
                            .attrs()
                            .find_map(|(name, value)| (name == "href").then_some(value))
                    })?;
                    let src = self.rewrite_resources(value);
                    self.images
                        .iter()
                        .flatten()
                        .any(|asset| asset.path == src)
                        .then_some(src)
                }),
            "link" if element.attr("rel") == Some("stylesheet") => element
                .attr("href")
                .map(|value| self.rewrite_resources(value))
                .filter(|path| self.flows.iter().flatten().any(|asset| asset.path == *path)),
            _ => None,
        };
        if matches!(tag, "img" | "image" | "link") && source.is_none() {
            return Ok(());
        }
        let emit = tag
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
        if !emit {
            for child in element.children().filter_map(ElementRef::wrap) {
                self.write_element(out, child, depth + 1, headings, part, heading_nav)?;
            }
            return Ok(());
        }
        let original_id = element
            .attr("id")
            .or_else(|| (tag == "a").then(|| element.attr("name")).flatten());
        let marker = element.attr("data-lectio-position");
        let is_heading = matches!(tag, "h1" | "h2" | "h3" | "h4" | "h5" | "h6");
        let heading_id = format!("lectio-heading-{}", headings.len());
        let id = original_id
            .or(marker)
            .or((heading_nav && is_heading).then_some(&heading_id));
        if let (Some(marker), Some(original)) = (marker, original_id)
            && marker != original
        {
            write!(out, "<span id=\"{}\"/>", escape(marker))?;
        }
        write!(out, "<{tag}")?;
        if let Some(id) = id {
            write!(out, " id=\"{}\"", escape(id))?;
            if heading_nav && is_heading {
                let label = element.text().collect::<String>().trim().to_owned();
                if !label.is_empty() {
                    headings.push(TocEntry {
                        label,
                        href: format!("{}#{id}", part_path(part)),
                        depth: usize::from(tag.as_bytes()[1] - b'1'),
                    });
                }
            }
        }
        if let Some(source) = source {
            let attr = if tag == "img" { "src" } else { "href" };
            write!(out, " {attr}=\"{}\"", escape(source))?;
        }
        if tag == "a"
            && let Some(href) = self.element_href(element)
        {
            write!(out, " href=\"{}\"", escape(href))?;
        }
        if tag == "svg" {
            out.push_str(" xmlns=\"http://www.w3.org/2000/svg\"");
        }
        for (name, value) in element.value().attrs() {
            if matches!(
                name,
                "id" | "href"
                    | "src"
                    | "srcset"
                    | "filepos"
                    | "recindex"
                    | "aid"
                    | "data-lectio-position"
                    | "xmlns"
            ) || name.starts_with("on")
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
            {
                continue;
            }
            let value = if name == "style" {
                self.rewrite_resources(value)
            } else {
                value.to_owned()
            };
            write!(out, " {name}=\"{}\"", escape(value))?;
        }
        if tag == "img" && element.attr("alt").is_none() {
            out.push_str(" alt=\"\"");
        }
        if matches!(
            tag,
            "area"
                | "br"
                | "col"
                | "embed"
                | "hr"
                | "img"
                | "input"
                | "link"
                | "param"
                | "source"
                | "track"
                | "wbr"
        ) {
            out.push_str("/>");
            return Ok(());
        }
        out.push('>');
        for child in element.children() {
            if let Some(element) = ElementRef::wrap(child) {
                self.write_element(out, element, depth + 1, headings, part, heading_nav)?;
            } else if let Node::Text(text) = child.value() {
                if tag == "style" {
                    out.push_str(&escape(self.rewrite_resources(text)));
                } else {
                    out.push_str(&escape(&**text));
                }
            }
        }
        write!(out, "</{tag}>")?;
        Ok(())
    }
}

pub(crate) fn convert(source: &Path, destination: &Path, id: &str) -> Result<()> {
    let data = std::fs::read(source)?;
    let pdb = Pdb::parse(&data)?;
    let legacy = Header::parse(&pdb, 0)?;
    let boundary = if legacy.version < 8 {
        legacy
            .number(121)
            .filter(|&index| pdb.record(index).ok() == Some(b"BOUNDARY"))
            .or_else(|| (1..pdb.len()).find(|&index| pdb.record(index).ok() == Some(b"BOUNDARY")))
    } else {
        None
    };
    let newer = boundary
        .map(|index| Header::parse(&pdb, index + 1))
        .transpose()?;
    let header = newer.as_ref().unwrap_or(&legacy);
    ensure!(
        header.version <= 8,
        "Unsupported Kindle version {}",
        header.version
    );
    let kf8 = header.version == 8;
    let fixed_layout = header
        .string(122)
        .or_else(|| legacy.string(122))
        .is_some_and(|flag| flag.eq_ignore_ascii_case("true"));
    let text = header.text(&pdb)?;
    ensure!(
        !text.starts_with(b"%MOP"),
        "Kindle Print Replica isn't supported"
    );
    let Content {
        mut parts,
        fragments,
        flows,
    } = if kf8 {
        kf8_parts(&pdb, header, &text)?
    } else {
        Content {
            parts: legacy_parts(&text),
            fragments: Vec::new(),
            flows: Vec::new(),
        }
    };
    ensure!(!parts.is_empty(), "Empty Kindle book");
    let first_header = (!kf8)
        .then(|| HEAD.find(&text))
        .flatten()
        .map(|head| decode(head.as_bytes(), header.encoding));

    let mut targets = BTreeSet::new();
    for part in &parts {
        for link in POSITION_LINK.captures_iter(&part.markup) {
            let target = if let Some(digits) = link.get(1) {
                std::str::from_utf8(digits.as_bytes())?
                    .parse()
                    .ok()
                    .map(Target::Filepos)
            } else {
                kindle_target(&String::from_utf8_lossy(&link[0]).to_ascii_lowercase())
            };
            targets.extend(target);
        }
    }
    let mut toc_entries = Vec::new();
    if let Some(index) = header.index(0xf4) {
        let ncx = Index::parse(&pdb, index).context("Read Kindle table of contents")?;
        for entry in &ncx.entries {
            let target = if kf8 {
                entry
                    .tag(6, 0)
                    .zip(entry.tag(6, 1))
                    .map(|(fid, off)| Target::Fid(fid, off))
            } else {
                None
            }
            .or_else(|| entry.tag(1, 0).map(Target::Filepos));
            let Some(target) = target else { continue };
            let Some(label) = entry.tag(3, 0).and_then(|at| ncx.string(at).ok()) else {
                continue;
            };
            let label = decode(label, header.encoding).trim().to_owned();
            if !label.is_empty() {
                targets.insert(target);
                toc_entries.push((target, label, entry.tag(4, 0).unwrap_or(0)));
            }
        }
    }

    let anchors = mark_anchors(&mut parts, &fragments, targets);
    let mut toc: Vec<_> = toc_entries
        .into_iter()
        .filter_map(|(target, label, depth)| {
            Some(TocEntry {
                label,
                href: anchors.get(&target)?.clone(),
                depth,
            })
        })
        .collect();

    let shared = boundary.map_or(0..0, |index| legacy.first_resource().min(index)..index);
    let resources = shared.chain(header.first_resource()..pdb.len());
    let images = resources
        .enumerate()
        .map(|(i, index)| image(pdb.record(index).ok()?, i))
        .collect();
    let cover = header.number(201).or_else(|| legacy.number(201));
    let mut markup = Markup {
        anchors,
        images,
        flows: Vec::new(),
        fixed_layout,
    };
    for (i, flow) in flows.into_iter().enumerate() {
        let data = decode(flow, header.encoding);
        let asset = match (i, data.trim_start().starts_with('<')) {
            (0, _) => None,
            (_, true) if data.contains("<svg") => Some(Asset {
                path: format!("flow-{i}.svg"),
                media: "image/svg+xml",
                data: Cow::Owned(data.into_owned().into_bytes()),
            }),
            (_, true) => None,
            _ => Some(Asset {
                path: format!("flow-{i}.css"),
                media: "text/css",
                data: Cow::Owned(data.into_owned().into_bytes()),
            }),
        };
        markup.flows.push(asset);
    }

    let full_title = |header: &Header<'_>| {
        let offset = u32_at(header.record, 0x54).ok()?;
        let length = u32_at(header.record, 0x58).ok()?;
        let title = decode(
            bytes(pdb.record(header.start).ok()?, offset, length).ok()?,
            header.encoding,
        )
        .trim_matches('\0')
        .trim()
        .to_owned();
        (!title.is_empty()).then_some(title)
    };
    let title = header
        .string(503)
        .or_else(|| full_title(header))
        .or_else(|| legacy.string(503))
        .or_else(|| full_title(&legacy))
        .unwrap_or_else(|| {
            let name = &data[..32];
            let name = name.split(|&byte| byte == 0).next().unwrap_or(name);
            let name = decode(name, legacy.encoding).trim().to_owned();
            if name.is_empty() {
                "Kindle Book".into()
            } else {
                name
            }
        });
    let author = header.string(100).or_else(|| legacy.string(100));
    let language = header
        .string(524)
        .or_else(|| legacy.string(524))
        .unwrap_or_else(|| locale(u32_at(header.record, 0x5c).unwrap_or(0)).to_owned());

    let mut zip = zip::ZipWriter::new(File::create(destination)?);
    let compressed =
        SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    let stored = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    zip.start_file("mimetype", stored)?;
    zip.write_all(b"application/epub+zip")?;
    zip.start_file("META-INF/container.xml", compressed)?;
    zip.write_all(br#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
<rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#)?;

    let mut manifest = String::from(
        r#"<item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>"#,
    );
    for (i, asset) in markup.images.iter().enumerate() {
        let Some(asset) = asset else { continue };
        zip.start_file(&asset.path, if fixed_layout { stored } else { compressed })?;
        zip.write_all(&asset.data)?;
        let property = if cover == Some(i) {
            r#" properties="cover-image""#
        } else {
            ""
        };
        write!(
            manifest,
            r#"<item id="image-{i}" href="{}" media-type="{}"{property}/>"#,
            asset.path, asset.media
        )?;
    }
    for (i, asset) in markup.flows.iter().enumerate() {
        let Some(asset) = asset else { continue };
        zip.start_file(&asset.path, compressed)?;
        zip.write_all(
            markup
                .rewrite_resources(&String::from_utf8_lossy(&asset.data))
                .as_bytes(),
        )?;
        write!(
            manifest,
            r#"<item id="flow-{i}" href="{}" media-type="{}"/>"#,
            asset.path, asset.media
        )?;
    }

    let mut spine = String::new();
    let mut has_page_image = false;
    let mut headings = Vec::new();
    let mut inline_contents = Vec::new();
    let mut guide = None;
    let chapter_prefix = format!(
        r#"<?xml version="1.0" encoding="UTF-8"?><html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="{}">"#,
        escape(&language)
    );
    let title_xml = escape(&title);
    for (i, part) in parts.iter().enumerate() {
        let source = decode(&part.markup, header.encoding);
        let source = if i != 0
            && let Some(head) = &first_header
        {
            Cow::Owned(format!("<html>{head}<body>{source}"))
        } else {
            source
        };
        let doc = Html::parse_document(&source);
        let path = part_path(i);
        if toc.is_empty() {
            inline_contents.extend(markup.inline_contents(&doc, &path, &mut guide));
        }
        let mut xhtml = chapter_prefix.clone();
        let mut part_headings = Vec::new();
        for child in doc.root_element().child_elements() {
            if child.value().name() == "head"
                && !child.child_elements().any(|e| e.value().name() == "title")
            {
                write!(xhtml, "<head><title>{title_xml}</title>")?;
                for entry in child.child_elements() {
                    markup.write_element(&mut xhtml, entry, 0, &mut part_headings, i, false)?;
                }
                xhtml.push_str("</head>");
            } else {
                markup.write_element(
                    &mut xhtml,
                    child,
                    0,
                    &mut part_headings,
                    i,
                    toc.is_empty(),
                )?;
            }
        }
        xhtml.push_str("</html>");
        if fixed_layout && !has_page_image {
            has_page_image = xhtml.contains("<img ") || xhtml.contains("<image ");
        }
        let properties = if xhtml.contains("<svg ") {
            r#" properties="svg""#
        } else {
            ""
        };
        zip.start_file(&path, compressed)?;
        zip.write_all(xhtml.as_bytes())?;
        write!(
            manifest,
            r#"<item id="part-{i}" href="{path}" media-type="application/xhtml+xml"{properties}/>"#
        )?;
        write!(spine, r#"<itemref idref="part-{i}"/>"#)?;
        headings.extend(part_headings);
    }
    ensure!(
        !fixed_layout || has_page_image,
        "Fixed-layout Kindle book has no readable page images"
    );
    if toc.is_empty() {
        toc = if inline_contents.is_empty() {
            headings
        } else {
            inline_contents
        };
    }
    if toc.is_empty() {
        toc.push(TocEntry {
            label: title.clone(),
            href: part_path(0),
            depth: 0,
        });
    }

    let mut nav = format!(
        "{chapter_prefix}<head><title>{title_xml}</title></head><body><nav epub:type=\"toc\"><ol>"
    );
    let mut previous = 0;
    for (i, entry) in toc.into_iter().enumerate() {
        let depth = if i == 0 {
            0
        } else {
            entry.depth.min(previous + 1)
        };
        if i != 0 {
            if depth > previous {
                nav.push_str("<ol>");
            } else {
                nav.push_str("</li>");
                for _ in depth..previous {
                    nav.push_str("</ol></li>");
                }
            }
        }
        write!(
            nav,
            "<li><a href=\"{}\">{}</a>",
            escape(entry.href),
            escape(entry.label)
        )?;
        previous = depth;
    }
    for _ in 0..previous {
        nav.push_str("</li></ol>");
    }
    nav.push_str("</li></ol></nav></body></html>");
    zip.start_file("nav.xhtml", compressed)?;
    zip.write_all(nav.as_bytes())?;

    let creator = author.map_or_else(String::new, |name| {
        format!("<dc:creator>{}</dc:creator>", escape(name))
    });
    let lang = escape(&language);
    let direction = if fixed_layout
        && header
            .string(527)
            .or_else(|| legacy.string(527))
            .is_some_and(|direction| direction.eq_ignore_ascii_case("rtl"))
    {
        r#" page-progression-direction="rtl""#
    } else {
        ""
    };
    zip.start_file("book.opf", compressed)?;
    write!(
        zip,
        r#"<?xml version="1.0" encoding="UTF-8"?>
<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="identifier">
<metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="identifier">urn:sha256:{id}</dc:identifier>
<dc:title>{title_xml}</dc:title>{creator}<dc:language>{lang}</dc:language>
<meta property="dcterms:modified">1970-01-01T00:00:00Z</meta></metadata>
<manifest>{manifest}</manifest><spine{direction}>{spine}</spine></package>"#
    )?;
    zip.finish()?;
    Ok(())
}
