use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::ptr;

use anyhow::{Context, Result, anyhow, bail};
use icu_locale::{Locale, LocaleExpander, subtags::script};
use image::metadata::Orientation;
use objc2_core_foundation::{CFMutableString, CFString};
use quick_xml::events::{BytesStart, Event};
use zip::ZipArchive;

use crate::flow::sample_chapter_letters;

pub struct Epub {
    archive: ZipArchive<File>,
    latin_language: Option<String>,
    pub title: String,
    pub author: Option<String>,
    pub language: Option<String>,
    pub page_direction: PageDirection,
    pub spine: Vec<SpineItem>,
    pub toc: Vec<TocEntry>,
    pub cover_image: Option<String>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageDirection {
    Ltr,
    Rtl,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PageSide {
    Left,
    Right,
    Center,
}

/// `href` 是 zip 内的完整路径，可直接交给 [`Epub::read`]。
pub struct SpineItem {
    pub idref: String,
    pub href: String,
    pub media_type: String,
    pub linear: bool,
    pub page_side: Option<PageSide>,
}

pub struct TocEntry {
    pub title: String,
    pub href: String,
    pub fragment: Option<String>,
    pub depth: usize,
}

struct ManifestItem {
    href: String,
    media_type: String,
    properties: String,
}

impl Epub {
    pub fn latin_language(&self) -> Option<&str> {
        self.latin_language.as_deref()
    }

    pub fn open(path: &Path) -> Result<Epub> {
        let file = File::open(path).with_context(|| format!("打不开 {}", path.display()))?;
        let mut archive = ZipArchive::new(file).context("不是有效的 zip 文件")?;

        let container = read_entry(&mut archive, "META-INF/container.xml")?;
        let mut opf_path = None;
        let mut reader = quick_xml::Reader::from_reader(container.as_slice());
        loop {
            match reader.read_event()? {
                Event::Start(e) | Event::Empty(e) if e.local_name().as_ref() == b"rootfile" => {
                    opf_path = attr(&e, b"full-path")?;
                    break;
                }
                Event::Eof => break,
                _ => {}
            }
        }
        let opf_path = opf_path.ok_or_else(|| anyhow!("container.xml 里没有 rootfile"))?;
        let opf_dir = parent_dir(&opf_path);
        let opf = read_entry(&mut archive, &opf_path)?;

        let mut title = None;
        let mut author = None;
        let mut language = None;
        let mut cover_id_epub2 = None;
        let mut manifest: HashMap<String, ManifestItem> = HashMap::new();
        let mut spine_refs = Vec::new();
        let mut page_direction = PageDirection::Ltr;
        let mut ncx_id = None;
        let mut reading: Option<&'static str> = None;
        let mut text = String::new();
        let mut reader = quick_xml::Reader::from_reader(opf.as_slice());
        loop {
            let event = reader.read_event()?;
            let is_start = matches!(event, Event::Start(_));
            match event {
                // 有的 OPF 把 item 写成 <item ...></item>，所以 Start 和 Empty 一起处理。
                Event::Start(e) | Event::Empty(e) => match e.local_name().as_ref() {
                    b"title" if is_start && title.is_none() => reading = Some("title"),
                    b"creator" if is_start && author.is_none() => reading = Some("creator"),
                    b"language" if is_start && language.is_none() => reading = Some("language"),
                    b"spine" => {
                        ncx_id = attr(&e, b"toc")?;
                        if attr(&e, b"page-progression-direction")?.as_deref() == Some("rtl") {
                            page_direction = PageDirection::Rtl;
                        }
                    }
                    b"item" => {
                        let Some(id) = attr(&e, b"id")? else { continue };
                        let Some(href) = attr(&e, b"href")? else {
                            continue;
                        };
                        manifest.insert(
                            id,
                            ManifestItem {
                                href: resolve(&opf_dir, &href),
                                media_type: attr(&e, b"media-type")?.unwrap_or_default(),
                                properties: attr(&e, b"properties")?.unwrap_or_default(),
                            },
                        );
                    }
                    b"itemref" => {
                        let Some(idref) = attr(&e, b"idref")? else {
                            continue;
                        };
                        let linear = attr(&e, b"linear")?.as_deref() != Some("no");
                        let properties = attr(&e, b"properties")?.unwrap_or_default();
                        let side =
                            properties
                                .split_ascii_whitespace()
                                .find_map(|word| match word {
                                    "page-spread-left" | "rendition:page-spread-left" => {
                                        Some(PageSide::Left)
                                    }
                                    "page-spread-right" | "rendition:page-spread-right" => {
                                        Some(PageSide::Right)
                                    }
                                    "rendition:page-spread-center" | "page-spread-center" => {
                                        Some(PageSide::Center)
                                    }
                                    _ => None,
                                });
                        spine_refs.push((idref, linear, side));
                    }
                    // EPUB 2 的封面写法：<meta name="cover" content="封面图片的 id"/>
                    b"meta" if attr(&e, b"name")?.as_deref() == Some("cover") => {
                        cover_id_epub2 = attr(&e, b"content")?;
                    }
                    _ => {}
                },
                Event::Text(t) if reading.is_some() => text.push_str(&t.unescape()?),
                Event::End(_) => {
                    let value = text.trim().to_string();
                    text.clear();
                    match reading.take() {
                        Some("title") => title = Some(value),
                        Some("creator") => author = Some(value),
                        Some("language") => language = Some(value),
                        _ => {}
                    }
                }
                Event::Eof => break,
                _ => {}
            }
        }

        let mut spine = Vec::with_capacity(spine_refs.len());
        for (idref, linear, page_side) in spine_refs {
            let Some(item) = manifest.get(&idref) else {
                bail!("spine 引用了不存在的 manifest 项 {idref}");
            };
            spine.push(SpineItem {
                idref,
                href: item.href.clone(),
                media_type: item.media_type.clone(),
                linear,
                page_side,
            });
        }

        let cover_image = manifest
            .values()
            .find(|item| has_property(&item.properties, "cover-image"))
            .or_else(|| cover_id_epub2.as_ref().and_then(|id| manifest.get(id)))
            .map(|item| item.href.clone());

        let nav = manifest
            .values()
            .find(|item| has_property(&item.properties, "nav"));
        let ncx = ncx_id.as_ref().and_then(|id| manifest.get(id));
        let toc = match (nav, ncx) {
            (Some(nav), _) => {
                let bytes = read_entry(&mut archive, &nav.href)?;
                parse_nav(&bytes, &parent_dir(&nav.href))?
            }
            (None, Some(ncx)) => {
                let bytes = read_entry(&mut archive, &ncx.href)?;
                parse_ncx(&bytes, &parent_dir(&ncx.href))?
            }
            (None, None) => Vec::new(),
        };

        let mut book = Epub {
            archive,
            latin_language: None,
            title: title.unwrap_or_default(),
            author,
            language,
            page_direction,
            spine,
            toc,
            cover_image,
        };
        let declared = book
            .language
            .as_deref()
            .and_then(|language| language.parse::<Locale>().ok())
            .filter(|locale| !locale.id.language.is_unknown() || locale.id.script.is_some());
        if let Some(mut locale) = declared {
            LocaleExpander::new_extended().maximize(&mut locale.id);
            if locale.id.script == Some(script!("Latn")) {
                book.latin_language.clone_from(&book.language);
            }
        } else if book.has_latin_text() {
            book.latin_language = Some("en".to_owned());
        }
        Ok(book)
    }

    fn has_latin_text(&mut self) -> bool {
        // Three 512-letter samples bound the work, and a 3:1 lead tolerates brief quotations.
        let mut sample = String::new();
        let mut chapters = 0;
        let mut candidates = 0;
        for index in 0..self.spine.len() {
            let item = &self.spine[index];
            if !item.linear
                || !matches!(
                    item.media_type.as_str(),
                    "application/xhtml+xml" | "text/html"
                )
            {
                continue;
            }
            candidates += 1;
            if let Ok(letters) = sample_chapter_letters(self, index, 512)
                && letters.chars().count() >= 80
            {
                sample.push_str(&letters);
                chapters += 1;
            }
            if chapters == 3 || candidates == 12 {
                break;
            }
        }
        if sample.is_empty() {
            return false;
        }
        if sample.is_ascii() {
            return true;
        }

        let text = CFString::from_str(&sample);
        let latin = script_letter_count(&text, "[^[[:L:]&[:sc=Latn:]]] Remove");
        let cjk = script_letter_count(
            &text,
            "[^[[:L:]&[[:sc=Hani:][:sc=Hira:][:sc=Kana:][:sc=Hang:]]]] Remove",
        );
        matches!((latin, cjk), (Some(latin), Some(cjk))
            if latin * 2 > sample.chars().count() && latin >= 3 * cjk)
    }

    pub fn read(&mut self, href: &str) -> Result<Vec<u8>> {
        read_entry(&mut self.archive, href)
    }

    pub(crate) fn image_size(&mut self, href: &str) -> Result<imagesize::ImageSize> {
        let mut entry = self
            .archive
            .by_name(href)
            .with_context(|| format!("EPUB 里没有 {href}"))?;
        let mut bytes = Vec::new();
        for limit in [4 * 1024, 128 * 1024] {
            let remaining = entry.size().min(limit).saturating_sub(bytes.len() as u64);
            if remaining == 0 {
                break;
            }
            (&mut entry).take(remaining).read_to_end(&mut bytes)?;
            if let Some(size) = image_header_size(&bytes, false) {
                return Ok(size);
            }
        }
        // JPEG can put multiple large metadata segments before the frame header.
        entry.read_to_end(&mut bytes)?;
        image_header_size(&bytes, true).with_context(|| format!("读不出图片尺寸 {href}"))
    }
}

fn image_header_size(bytes: &[u8], complete: bool) -> Option<imagesize::ImageSize> {
    let mut size = imagesize::blob_size(bytes).ok()?;
    if jpeg_swaps_axes(bytes).or(complete.then_some(false))? {
        std::mem::swap(&mut size.width, &mut size.height);
    }
    Some(size)
}

fn jpeg_swaps_axes(bytes: &[u8]) -> Option<bool> {
    let Some(mut markers) = bytes.strip_prefix(b"\xff\xd8") else {
        return Some(false);
    };
    loop {
        if *markers.first()? != 0xff {
            return Some(false);
        }
        let code = markers.iter().position(|&byte| byte != 0xff)?;
        let (&marker, segment) = markers[code..].split_first()?;
        match marker {
            0xda | 0xd9 | 0xd8 | 0x00 => return Some(false),
            0x01 | 0xd0..=0xd7 => {
                markers = segment;
                continue;
            }
            _ => {}
        }
        let length = usize::from(u16::from_be_bytes(*segment.first_chunk()?));
        if length < 2 {
            return Some(false);
        }
        let (segment, rest) = segment.split_at_checked(length)?;
        if marker == 0xe1
            && let Some(tiff) = segment[2..].strip_prefix(b"Exif\0\0")
            && let Some(orientation) = Orientation::from_exif_chunk(tiff)
        {
            return Some(matches!(
                orientation,
                Orientation::Rotate90
                    | Orientation::Rotate270
                    | Orientation::Rotate90FlipH
                    | Orientation::Rotate270FlipH
            ));
        }
        markers = rest;
    }
}

fn script_letter_count(text: &CFString, transform: &'static str) -> Option<usize> {
    let filtered = CFMutableString::new_copy(None, 0, Some(text))?;
    let transform = CFString::from_static_str(transform);
    // Core Foundation accepts a null range to transform the entire mutable string.
    let transformed = unsafe {
        CFMutableString::transform(Some(&filtered), ptr::null_mut(), Some(&transform), false)
    };
    let filtered: &CFString = &filtered;
    transformed.then(|| filtered.to_string().chars().count())
}

/// EPUB 3 导航文档：只取 `epub:type="toc"` 的那个 <nav>，按 <ol> 的嵌套层数记深度。
fn parse_nav(bytes: &[u8], base_dir: &str) -> Result<Vec<TocEntry>> {
    let mut entries = Vec::new();
    let mut in_toc = false;
    let mut ol_depth = 0usize;
    let mut link: Option<(String, String)> = None;
    let mut reader = quick_xml::Reader::from_reader(bytes);
    loop {
        match reader.read_event()? {
            Event::Start(e) => match e.local_name().as_ref() {
                b"nav" => in_toc = attr(&e, b"type")?.is_some_and(|t| has_property(&t, "toc")),
                b"ol" if in_toc => ol_depth += 1,
                b"a" if in_toc => {
                    if let Some(href) = attr(&e, b"href")? {
                        link = Some((href, String::new()));
                    }
                }
                _ => {}
            },
            Event::Text(t) => {
                if let Some((_, title)) = link.as_mut() {
                    title.push_str(&t.unescape()?);
                }
            }
            Event::End(e) => match e.local_name().as_ref() {
                b"nav" => in_toc = false,
                b"ol" if in_toc => ol_depth = ol_depth.saturating_sub(1),
                b"a" => {
                    let Some((href, title)) = link.take() else {
                        continue;
                    };
                    let (path, fragment) = split_fragment(&href);
                    entries.push(TocEntry {
                        title: navigation_title(&title),
                        href: resolve(base_dir, path),
                        fragment,
                        depth: ol_depth.saturating_sub(1),
                    });
                }
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(entries)
}

/// EPUB 2 的 NCX：navPoint 可以嵌套，标题在 navLabel/text，链接在 content@src。
fn parse_ncx(bytes: &[u8], base_dir: &str) -> Result<Vec<TocEntry>> {
    let mut entries = Vec::new();
    let mut depth = 0usize;
    let mut in_label_text = false;
    let mut title = String::new();
    let mut reader = quick_xml::Reader::from_reader(bytes);
    loop {
        match reader.read_event()? {
            Event::Start(e) | Event::Empty(e) if e.local_name().as_ref() == b"content" => {
                let Some(src) = attr(&e, b"src")? else {
                    continue;
                };
                let (path, fragment) = split_fragment(&src);
                entries.push(TocEntry {
                    title: navigation_title(&title),
                    href: resolve(base_dir, path),
                    fragment,
                    depth: depth.saturating_sub(1),
                });
            }
            Event::Start(e) => match e.local_name().as_ref() {
                b"navPoint" => {
                    depth += 1;
                    title.clear();
                }
                b"text" => in_label_text = true,
                _ => {}
            },
            Event::Text(t) if in_label_text => title.push_str(&t.unescape()?),
            Event::End(e) => match e.local_name().as_ref() {
                b"navPoint" => depth = depth.saturating_sub(1),
                b"text" => in_label_text = false,
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
    }
    Ok(entries)
}

// Some books HTML-escape navigation labels before escaping them for XML.
fn navigation_title(title: &str) -> String {
    let title = title.trim();
    let mut decoded = String::with_capacity(title.len());
    for part in title.split_inclusive(';') {
        if let Some((prefix, entity)) = part.rsplit_once('&')
            && entity.ends_with(';')
            && let Ok(value) = quick_xml::escape::unescape(&part[prefix.len()..])
        {
            decoded.push_str(prefix);
            decoded.push_str(&value);
        } else {
            decoded.push_str(part);
        }
    }
    decoded
}

fn read_entry(archive: &mut ZipArchive<File>, path: &str) -> Result<Vec<u8>> {
    let mut entry = archive
        .by_name(path)
        .with_context(|| format!("EPUB 里没有 {path}"))?;
    let mut bytes = Vec::with_capacity(entry.size() as usize);
    entry.read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub(crate) fn attr(element: &BytesStart, name: &[u8]) -> Result<Option<String>> {
    for attribute in element.attributes() {
        let attribute = attribute?;
        if attribute.key.local_name().as_ref() == name {
            return Ok(Some(attribute.unescape_value()?.into_owned()));
        }
    }
    Ok(None)
}

fn has_property(list: &str, wanted: &str) -> bool {
    list.split_ascii_whitespace().any(|p| p == wanted)
}

pub(crate) fn parent_dir(path: &str) -> String {
    match path.rfind('/') {
        Some(i) => path[..i].to_string(),
        None => String::new(),
    }
}

fn split_fragment(href: &str) -> (&str, Option<String>) {
    match href.split_once('#') {
        Some((path, fragment)) => (path, Some(percent_decode(fragment))),
        None => (href, None),
    }
}

/// 把相对于 `base_dir` 的 href 变成 zip 内的完整路径。href 在 OPF 里是 URL，要先做百分号解码。
pub(crate) fn resolve(base_dir: &str, href: &str) -> String {
    let href = percent_decode(href);
    let mut parts: Vec<&str> = if href.starts_with('/') {
        Vec::new()
    } else {
        base_dir.split('/').filter(|p| !p.is_empty()).collect()
    };
    for part in href.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            _ => parts.push(part),
        }
    }
    parts.join("/")
}

/// 还原 URL 里的百分号转义（`%E4%B8%AD`）；不是合法转义的原样留着。
pub fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes
            .get(i + 1..i + 3)
            .and_then(|h| std::str::from_utf8(h).ok());
        let decoded = hex.and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], decoded) {
            (b'%', Some(byte)) => {
                out.push(byte);
                i += 3;
            }
            (byte, _) => {
                out.push(byte);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::{parse_nav, parse_ncx};

    #[test]
    fn navigation_labels_decode_an_extra_layer_of_entities() {
        let nav = br#"<nav epub:type="toc"><ol>
            <li><a href="comments.xhtml">Comments &amp;amp; Questions</a></li>
            <li><a href="other.xhtml">A &amp; B, &amp;#38; C, &amp;unknown;</a></li>
            </ol></nav>"#;
        let entries = parse_nav(nav, "OEBPS").unwrap();
        assert_eq!(entries[0].title, "Comments & Questions");
        assert_eq!(entries[0].href, "OEBPS/comments.xhtml");
        assert_eq!(entries[1].title, "A & B, & C, &unknown;");

        let ncx = br#"<navMap><navPoint><navLabel><text>Comments &amp;amp; Questions</text>
            </navLabel><content src="comments.xhtml"/></navPoint></navMap>"#;
        let entries = parse_ncx(ncx, "OEBPS").unwrap();
        assert_eq!(entries[0].title, "Comments & Questions");
        assert_eq!(entries[0].href, "OEBPS/comments.xhtml");
    }
}
