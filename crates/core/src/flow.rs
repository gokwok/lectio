use std::collections::{HashMap, hash_map::Entry};
use std::ops::Range;
use std::sync::Arc;

use anyhow::Result;
use quick_xml::events::{BytesStart, BytesText, Event};

use crate::epub::{Epub, attr, parent_dir, percent_decode, resolve};

/// 书中的一个位置：spine 项加上该项纯文本里的字符偏移。它不依赖排版，改字号后仍指向同一处。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Locator {
    pub spine_index: usize,
    pub char_offset: usize,
}

/// `offset` 是块的第一个字符在本章纯文本里的字符偏移。各块首尾相接：标题是编号加正文，图片占一个字符再加图注。
pub struct Block {
    pub offset: usize,
    /// 外层容器的 `margin-top` 百分比，写成比例（扉页 `div.tp` 的 28% 记作 0.28），只挂在容器里的第一块上。
    /// 百分比边距按包含块的宽度算，竖直方向也一样（CSS 2.1 §8.3）。
    pub container_margin_top: Option<f32>,
    pub kind: BlockKind,
    pub inline_images: Vec<InlineImage>,
    pub note: bool,
}

pub(crate) const INLINE_IMAGE: char = '\u{fffc}';

pub struct InlineImage {
    pub offset: usize,
    pub href: String,
    pub aspect: f32,
    pub(crate) width: Option<ImageLength>,
    pub(crate) height: Option<ImageLength>,
}

#[derive(Clone, Copy)]
pub(crate) enum ImageLength {
    Auto,
    Points(f32),
    Em(f32),
}

impl ImageLength {
    fn parse(value: &str) -> Option<Self> {
        let value = value.trim();
        if value == "auto" {
            return Some(Self::Auto);
        }
        let (number, unit) = value.split_at(value.trim_end_matches(char::is_alphabetic).len());
        let number = number
            .parse::<f32>()
            .ok()
            .filter(|&n| n.is_finite() && n > 0.0)?;
        match unit {
            "" | "px" => Some(Self::Points(number)),
            "pt" => Some(Self::Points(number * (4.0 / 3.0))),
            "em" | "rem" => Some(Self::Em(number)),
            _ => None,
        }
    }

    pub(crate) fn points(self, em: f32) -> Option<f32> {
        match self {
            Self::Auto => None,
            Self::Points(points) => Some(points),
            Self::Em(size) => Some(size * em),
        }
    }
}

/// `grey` 是出版方 CSS 给的灰字，`color: #666` 记作 0x66。
pub enum BlockKind {
    Heading {
        level: u8,
        number: Option<String>,
        title: String,
        centered: bool,
        bold: bool,
        grey: Option<u8>,
    },
    /// `text` 里的 `\n` 来自 `<br/>`，是强制换行。
    Paragraph {
        text: String,
        centered: bool,
        grey: Option<u8>,
        words: Option<WordParagraph>,
    },
    /// `width`、`height` 是图片的像素尺寸，按 CSS px 理解。
    Image {
        href: String,
        width: u32,
        height: u32,
        caption: Option<String>,
        caption_centered: bool,
    },
}

#[derive(Clone)]
pub struct WordParagraph {
    pub language: Arc<str>,
    pub indent: TextIndent,
    pub justify: bool,
}

#[derive(Clone, Copy)]
pub enum TextIndent {
    Em(f32),
    Px(f32),
    Fraction(f32),
}

impl TextIndent {
    fn parse(value: &str, inherited: Self) -> Option<Self> {
        let value = value.trim();
        if matches!(value, "inherit" | "unset") {
            return Some(inherited);
        }
        if value == "initial" || value.parse::<f32>() == Ok(0.0) {
            return Some(Self::Em(0.0));
        }
        let unit_start = value
            .trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%')
            .len();
        let (number, unit) = value.split_at(unit_start);
        let number = number.parse::<f32>().ok().filter(|n| n.is_finite())?;
        match unit {
            "em" | "rem" => Some(Self::Em(number)),
            "px" => Some(Self::Px(number)),
            "pt" => Some(Self::Px(number * (4.0 / 3.0))),
            "%" => Some(Self::Fraction(number / 100.0)),
            _ => None,
        }
    }
}

impl Block {
    pub fn char_len(&self) -> usize {
        match &self.kind {
            BlockKind::Heading { number, title, .. } => {
                number.as_deref().map_or(0, |n| n.chars().count()) + title.chars().count()
            }
            BlockKind::Paragraph { text, .. } => text.chars().count(),
            BlockKind::Image { caption, .. } => {
                1 + caption.as_deref().map_or(0, |c| c.chars().count())
            }
        }
    }
}

/// 一个 spine 项读出来的全部东西。`links` 和 `anchors` 的偏移同块流。
pub struct Chapter {
    pub blocks: Vec<Block>,
    /// 出版方给正文指定的字体族，按 CSS 的先后。
    pub families: Vec<String>,
    pub links: Vec<Link>,
    /// 元素的 id 和它在本章的字符偏移：元素在块里时是它前面的字数，在块外时是它后面第一块的开头。
    pub anchors: Vec<(String, usize)>,
}

/// 书内链接：`range` 是链接文字在本章的字符范围，`href` 是目标的 zip 内路径。
pub struct Link {
    pub range: Range<usize>,
    pub href: String,
    pub fragment: Option<String>,
}

/// 读出一个 spine 项的块流，图片尺寸从图片文件头读出。
pub fn load_chapter(book: &mut Epub, spine_index: usize) -> Result<Vec<Block>> {
    Ok(read_chapter(book, spine_index)?.blocks)
}

/// 书内链接指向的位置。目标文件不在 spine 里时返回 None；找不到片段 id 时停在那一章开头。
pub fn resolve_link(book: &mut Epub, link: &Link) -> Result<Option<Locator>> {
    let Some(spine_index) = book.spine.iter().position(|item| item.href == link.href) else {
        return Ok(None);
    };
    let char_offset = match &link.fragment {
        Some(fragment) => read_chapter(book, spine_index)?
            .anchors
            .into_iter()
            .find(|(id, _)| id == fragment)
            .map_or(0, |(_, offset)| offset),
        None => 0,
    };
    Ok(Some(Locator {
        spine_index,
        char_offset,
    }))
}

pub fn read_chapter(book: &mut Epub, spine_index: usize) -> Result<Chapter> {
    parse_chapter(book, spine_index, None)
}

pub(crate) fn sample_chapter_letters(
    book: &mut Epub,
    spine_index: usize,
    limit: usize,
) -> Result<String> {
    let mut letters = String::with_capacity(limit);
    parse_chapter(book, spine_index, Some((&mut letters, limit)))?;
    Ok(letters)
}

fn parse_chapter(
    book: &mut Epub,
    spine_index: usize,
    mut sample: Option<(&mut String, usize)>,
) -> Result<Chapter> {
    let language = book.latin_language().map(Arc::<str>::from);
    let item = &book.spine[spine_index];
    let href = item.href.clone();
    let image_document = item.media_type == "image/svg+xml";
    if matches!(
        item.media_type.as_str(),
        "image/jpeg" | "image/png" | "image/gif" | "image/webp"
    ) {
        let mut blocks = Vec::new();
        if sample.is_none() {
            let (href, size) = image_source(book, href);
            push_block(
                &mut blocks,
                &mut [],
                BlockKind::Image {
                    href,
                    width: size.width as u32,
                    height: size.height as u32,
                    caption: None,
                    caption_centered: false,
                },
            );
        }
        return Ok(Chapter {
            blocks,
            families: Vec::new(),
            links: Vec::new(),
            anchors: Vec::new(),
        });
    }
    let dir = parent_dir(&href);
    let xhtml = book.read(&href)?;

    let mut rules: Vec<Rule> = Vec::new();
    let mut stack: Vec<Element> = Vec::new();
    let mut blocks: Vec<Block> = Vec::new();
    let mut building: Option<Building> = None;
    let mut stylesheet: Option<String> = None;
    let mut root_font = None;
    let mut body_font = None;
    let mut in_body = false;
    // 图片所在容器的栈深：容器关闭之前出现的段落算作图注。
    let mut figure_depth: Option<usize> = None;
    // 链接和锚点先记成 (第几块, 块内字数)，块的偏移要等最后才知道。
    let mut open_link: Option<(String, Option<String>, usize)> = None;
    let mut raw_links: Vec<(usize, Range<usize>, String, Option<String>)> = Vec::new();
    let mut raw_anchors: Vec<(String, usize, usize)> = Vec::new();
    let mut inline_images = Vec::new();
    let mut image_sources = HashMap::new();

    let mut reader = quick_xml::Reader::from_reader(xhtml.as_slice());
    loop {
        let event = reader.read_event()?;
        let is_empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(e) | Event::Empty(e) => {
                let mut element = Element::parse(&e, &rules, &stack)?;
                let inline_note =
                    in_body
                        && matches!(element.name.as_str(), "img" | "image")
                        && (element.note_ref
                            || element.classes.iter().any(|c| c == "epub-footnote")
                            || attr(&e, b"zy-footnote")?.is_some()
                            || stack.iter().rev().take_while(|parent| !parent.block).any(
                                |parent| {
                                    parent.note_ref || (parent.name == "sup" && open_link.is_some())
                                },
                            ));
                // 标题和编号由排版器一起处理，包括 CSS 另起一行的编号。
                if inline_note || matches!(building, Some(Building::Heading { .. })) {
                    element.block = false;
                }
                // CSS 2.1 §9.2.1.1：块级子元素隔开前后的匿名段落。
                if element.block
                    && let Some(unfinished) = building.take()
                {
                    unfinished.finish(&mut blocks, &mut stack);
                }
                let mut id = attr(&e, b"id")?;
                if id.is_none() && element.name == "a" {
                    id = attr(&e, b"name")?;
                }
                if let Some(id) = id {
                    raw_anchors.push((
                        id,
                        blocks.len(),
                        building.as_ref().map_or(0, Building::len),
                    ));
                }
                // 图注不单成一块，挂在图片上，链接的偏移对不上，就不收。`http:`、`mailto:` 这类书外链接也不收。
                if element.name == "a"
                    && !is_empty
                    && let Some(target) = attr(&e, b"href")?
                    && !target.split_once(':').is_some_and(|(scheme, _)| {
                        !scheme.is_empty()
                            && scheme
                                .chars()
                                .all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
                    })
                {
                    let (path, fragment) = match target.split_once('#') {
                        Some((path, fragment)) => (path, Some(percent_decode(fragment))),
                        None => (target.as_str(), None),
                    };
                    let path = if path.is_empty() {
                        href.clone()
                    } else {
                        resolve(&dir, path)
                    };
                    let start = building.as_ref().map_or(0, Building::len);
                    open_link = Some((path, fragment, start));
                }
                if language.is_some() {
                    let inherited = stack
                        .last()
                        .map_or(TextIndent::Em(0.0), |parent| parent.style.indent);
                    let mut inline_font = None;
                    if let Some(inline) = attr(&e, b"style")? {
                        for (property, value) in inline.split(';').filter_map(|d| d.split_once(':'))
                        {
                            let property = property.trim();
                            let value = value.trim();
                            if property.eq_ignore_ascii_case("text-indent")
                                && let Some(indent) = TextIndent::parse(value, inherited)
                            {
                                element.style.indent = indent;
                            }
                            if property.eq_ignore_ascii_case("font-family") && !value.is_empty() {
                                inline_font = Some(value.to_string());
                            }
                        }
                    }
                    match element.name.as_str() {
                        "html" => root_font = inline_font,
                        "body" => {
                            body_font = inline_font
                                .or_else(|| css_font_family(&rules, &stack, &element))
                                .filter(|value| !matches!(value.as_str(), "inherit" | "unset"))
                                .or(root_font.take())
                                .or_else(|| {
                                    stack
                                        .first()
                                        .and_then(|root| css_font_family(&rules, &[], root))
                                });
                        }
                        _ => {}
                    }
                }
                match element.name.as_str() {
                    "link" if attr(&e, b"rel")?.as_deref() == Some("stylesheet") => {
                        if let Some(css_href) = attr(&e, b"href")? {
                            let css = book.read(&resolve(&dir, &css_href))?;
                            rules.extend(parse_rules(&String::from_utf8_lossy(&css)));
                        }
                    }
                    "style" if !is_empty => stylesheet = Some(String::new()),
                    "body" if !is_empty => in_body = true,
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
                        if element.block && in_body && !is_empty =>
                    {
                        building = Some(Building::Heading {
                            level: element.name.as_bytes()[1] - b'0',
                            number: None,
                            in_number: false,
                            title: String::new(),
                            style: element.style,
                        });
                    }
                    "span" if element.classes.iter().any(|c| c == "num") => {
                        if let Some(Building::Heading {
                            number, in_number, ..
                        }) = &mut building
                        {
                            *number = Some(String::new());
                            *in_number = true;
                        }
                    }
                    "br" => {
                        if let Some(text) = building.as_mut().map(Building::text) {
                            text.push('\n');
                        }
                    }
                    "img" | "image" if in_body || image_document => {
                        let source = match attr(&e, b"src")? {
                            Some(src) => Some(src),
                            None => attr(&e, b"href")?,
                        };
                        if let Some(source) = source {
                            // 段落里夹的图片：先把已有的文字收成一段，再放图片。
                            if !inline_note
                                && matches!(building, Some(Building::Paragraph { .. }))
                                && let Some(paragraph) = building.take()
                            {
                                paragraph.finish(&mut blocks, &mut stack);
                            }
                            if sample.is_none() {
                                let path = resolve(&dir, &source);
                                let (path, size) = match image_sources.entry(path) {
                                    Entry::Occupied(entry) => entry.into_mut(),
                                    Entry::Vacant(entry) => {
                                        let source = image_source(book, entry.key().clone());
                                        entry.insert(source)
                                    }
                                };
                                if inline_note {
                                    if building.is_none() {
                                        building = Building::paragraph(
                                            &stack,
                                            language.as_ref(),
                                            figure_depth,
                                        );
                                    }
                                    if let Some(active) = &mut building
                                        && !matches!(active, Building::Caption { .. })
                                    {
                                        let text = match active {
                                            Building::Heading {
                                                number: Some(number),
                                                in_number: true,
                                                ..
                                            } => number,
                                            other => other.text(),
                                        };
                                        text.push(INLINE_IMAGE);
                                        inline_images.push((
                                            blocks.len(),
                                            InlineImage {
                                                offset: 0,
                                                href: path.clone(),
                                                aspect: size.width.max(1) as f32
                                                    / size.height.max(1) as f32,
                                                width: element.image_width,
                                                height: element.image_height,
                                            },
                                        ));
                                    }
                                } else {
                                    push_block(
                                        &mut blocks,
                                        &mut stack,
                                        BlockKind::Image {
                                            href: path.clone(),
                                            width: size.width as u32,
                                            height: size.height as u32,
                                            caption: None,
                                            caption_centered: false,
                                        },
                                    );
                                }
                            }
                            if !inline_note {
                                figure_depth = Some(stack.len());
                            }
                        }
                    }
                    _ => {}
                }
                if !is_empty {
                    stack.push(element);
                }
            }
            Event::Text(_) | Event::CData(_) => {
                let text = match event {
                    Event::Text(t) => unescape(&t),
                    Event::CData(data) => data.decode()?.into_owned(),
                    _ => unreachable!(),
                };
                if let Some(css) = &mut stylesheet {
                    css.push_str(&text);
                    continue;
                }
                if !in_body
                    || stack.iter().any(|element| {
                        matches!(element.name.as_str(), "script" | "style" | "template")
                            || (matches!(element.name.as_str(), "title" | "desc" | "metadata")
                                && stack.iter().any(|parent| parent.name == "svg"))
                    })
                {
                    continue;
                }
                if building.is_none() && !text.bytes().all(|byte| byte.is_ascii_whitespace()) {
                    building = Building::paragraph(&stack, language.as_ref(), figure_depth);
                }
                let Some(target) = building.as_mut() else {
                    continue;
                };
                if let Some((letters, remaining)) = &mut sample {
                    if matches!(target, Building::Paragraph { .. })
                        && !stack
                            .iter()
                            .any(|element| matches!(element.name.as_str(), "a" | "nav"))
                    {
                        for letter in text.chars().filter(|c| c.is_alphabetic()).take(*remaining) {
                            letters.push(letter);
                            *remaining -= 1;
                        }
                        if *remaining == 0 {
                            break;
                        }
                    }
                    continue;
                }
                match target {
                    Building::Heading {
                        number: Some(number),
                        in_number: true,
                        ..
                    } => push_collapsed(number, &text),
                    Building::Paragraph {
                        text: paragraph,
                        words: Some(_),
                        has_unlinked_text,
                        ..
                    } => {
                        if !*has_unlinked_text
                            && !text.trim().is_empty()
                            && !stack.iter().any(|e| e.name == "a")
                        {
                            *has_unlinked_text = true;
                        }
                        push_collapsed(paragraph, &text);
                    }
                    other => push_collapsed(other.text(), &text),
                }
            }
            Event::End(_) => {
                let Some(element) = stack.last() else {
                    continue;
                };
                match element.name.as_str() {
                    "a" => {
                        if let Some((path, fragment, start)) = open_link.take()
                            && let Some(active) = &building
                            && !matches!(active, Building::Caption { .. })
                            && active.len() > start
                        {
                            raw_links.push((blocks.len(), start..active.len(), path, fragment));
                        }
                    }
                    "style" => {
                        if let Some(css) = stylesheet.take() {
                            rules.extend(parse_rules(&css));
                        }
                    }
                    "span" => {
                        if let Some(Building::Heading { in_number, .. }) = &mut building {
                            *in_number = false;
                        }
                    }
                    "body" => in_body = false,
                    _ => {}
                }
                if element.block
                    && let Some(unfinished) = building.take()
                {
                    unfinished.finish(&mut blocks, &mut stack);
                }
                stack.pop();
                if figure_depth.is_some_and(|depth| stack.len() < depth) {
                    figure_depth = None;
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    // 图注是事后挂到图片上的，所以等块都齐了再算偏移。
    let mut offset = 0;
    for block in &mut blocks {
        block.offset = offset;
        offset += block.char_len();
    }
    for (index, mut image) in inline_images {
        let Some(block) = blocks.get_mut(index) else {
            continue;
        };
        let (first, second) = match &block.kind {
            BlockKind::Heading { number, title, .. } => {
                (number.as_deref().unwrap_or(""), title.as_str())
            }
            BlockKind::Paragraph { text, .. } => (text.as_str(), ""),
            BlockKind::Image { .. } => continue,
        };
        let from = block
            .inline_images
            .last()
            .map_or(0, |previous| previous.offset - block.offset + 1);
        if let Some((position, _)) = first
            .chars()
            .chain(second.chars())
            .enumerate()
            .skip(from)
            .find(|&(_, c)| c == INLINE_IMAGE)
        {
            image.offset = block.offset + position;
            block.inline_images.push(image);
        }
    }
    let chapter_end = offset;
    let at = |block: usize, within: usize| {
        blocks.get(block).map_or(chapter_end, |block: &Block| {
            block.offset + within.min(block.char_len())
        })
    };
    let links = raw_links
        .into_iter()
        .map(|(block, range, href, fragment)| Link {
            range: at(block, range.start)..at(block, range.end),
            href,
            fragment,
        })
        .filter(|link| !link.range.is_empty())
        .collect();
    let anchors = raw_anchors
        .into_iter()
        .map(|(id, block, within)| (id, at(block, within)))
        .collect();
    let families = body_font
        .iter()
        .flat_map(|value| value.split(','))
        .map(|name| name.trim().trim_matches(['\'', '"']))
        .filter(|name| !matches!(*name, "" | "inherit" | "initial" | "unset"))
        .map(str::to_string)
        .collect();
    Ok(Chapter {
        blocks,
        families,
        links,
        anchors,
    })
}

fn image_source(book: &mut Epub, href: String) -> (String, imagesize::ImageSize) {
    let href = if href
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("svg"))
    {
        svg_bitmap(book, &href).ok().flatten().unwrap_or(href)
    } else {
        href
    };
    // Keep the slot and its locator even if the archive omitted the image.
    let size = book.image_size(&href).unwrap_or(imagesize::ImageSize {
        width: 1,
        height: 1,
    });
    (href, size)
}

fn svg_bitmap(book: &mut Epub, path: &str) -> Result<Option<String>> {
    let bytes = book.read(path)?;
    let mut reader = quick_xml::Reader::from_reader(bytes.as_slice());
    let mut root = false;
    let mut bitmap = None;
    loop {
        let event = reader.read_event()?;
        let opens = matches!(event, Event::Start(_));
        match event {
            Event::Start(e) | Event::Empty(e) => match e.local_name().as_ref() {
                b"svg" if !root && opens => root = true,
                b"title" | b"desc" | b"metadata" if root => {
                    if opens {
                        reader.read_to_end(e.name())?;
                    }
                }
                b"image" if root && bitmap.is_none() => {
                    let Some(href) = attr(&e, b"href")? else {
                        return Ok(None);
                    };
                    bitmap = Some(resolve(&parent_dir(path), &href));
                    if opens {
                        reader.read_to_end(e.name())?;
                    }
                }
                _ => return Ok(None),
            },
            Event::End(e) if e.local_name().as_ref() == b"svg" => return Ok(bitmap),
            Event::Eof => return Ok(None),
            _ => {}
        }
    }
}

enum Building {
    Heading {
        level: u8,
        number: Option<String>,
        in_number: bool,
        title: String,
        style: Style,
    },
    Paragraph {
        text: String,
        style: Style,
        words: Option<WordParagraph>,
        has_unlinked_text: bool,
    },
    Caption {
        text: String,
        centered: bool,
    },
}

impl Building {
    fn paragraph(
        stack: &[Element],
        language: Option<&Arc<str>>,
        figure_depth: Option<usize>,
    ) -> Option<Self> {
        let (index, container) = stack
            .iter()
            .enumerate()
            .rfind(|(_, element)| element.block)?;
        let style = container.style;
        if figure_depth.is_some_and(|depth| index >= depth)
            && matches!(container.name.as_str(), "p" | "li" | "blockquote")
        {
            return Some(Self::Caption {
                text: String::new(),
                centered: style.centered,
            });
        }
        Some(Self::Paragraph {
            text: String::new(),
            style,
            words: language.map(|language| WordParagraph {
                language: language.clone(),
                indent: style.indent,
                justify: !stack
                    .iter()
                    .any(|element| matches!(element.name.as_str(), "nav" | "li")),
            }),
            has_unlinked_text: false,
        })
    }

    /// 已经收进这一块的字数，同 `Block::char_len`。
    fn len(&self) -> usize {
        match self {
            Building::Heading { number, title, .. } => {
                number.as_deref().map_or(0, |n| n.chars().count()) + title.chars().count()
            }
            Building::Paragraph { text, .. } | Building::Caption { text, .. } => {
                text.chars().count()
            }
        }
    }

    fn text(&mut self) -> &mut String {
        match self {
            Building::Heading { title, .. } => title,
            Building::Paragraph { text, .. } => text,
            Building::Caption { text, .. } => text,
        }
    }
    fn finish(self, blocks: &mut Vec<Block>, stack: &mut [Element]) {
        let kind = match self {
            Self::Heading {
                level,
                number,
                title,
                style,
                ..
            } => {
                let number = number
                    .map(|number| number.trim().to_string())
                    .filter(|number| !number.is_empty());
                let title = title.trim().to_string();
                if number.is_none() && title.is_empty() {
                    return;
                }
                BlockKind::Heading {
                    level,
                    number,
                    title,
                    centered: style.centered,
                    bold: style.bold,
                    grey: style.grey,
                }
            }
            Self::Paragraph {
                text,
                style,
                mut words,
                has_unlinked_text,
            } => {
                let text = text.trim_matches([' ', '\n']);
                if text.is_empty() {
                    return;
                }
                if let Some(words) = &mut words {
                    words.justify &= has_unlinked_text && !text.contains('\n');
                }
                BlockKind::Paragraph {
                    text: text.to_string(),
                    centered: style.centered,
                    grey: style.grey,
                    words,
                }
            }
            Self::Caption { text, centered } => {
                let text = text.trim();
                if let Some(Block {
                    kind:
                        BlockKind::Image {
                            caption,
                            caption_centered,
                            ..
                        },
                    ..
                }) = blocks.last_mut()
                    && !text.is_empty()
                {
                    *caption = Some(text.to_string());
                    *caption_centered = centered;
                }
                return;
            }
        };
        push_block(blocks, stack, kind);
    }
}

fn push_block(blocks: &mut Vec<Block>, stack: &mut [Element], kind: BlockKind) {
    let container_margin_top = stack
        .iter_mut()
        .filter(|element| element.block)
        .fold(None, |margin, element| {
            element.style.margin_top.take().or(margin)
        });
    blocks.push(Block {
        offset: 0,
        container_margin_top,
        kind,
        inline_images: Vec::new(),
        note: stack.iter().any(|element| element.note_body),
    });
}

/// HTML 的空白折叠：连续空白变成一个空格，`<br/>` 之后不留空格。
fn push_collapsed(buffer: &mut String, text: &str) {
    for c in text.chars() {
        if c.is_ascii_whitespace() {
            if !buffer.is_empty() && !buffer.ends_with([' ', '\n']) {
                buffer.push(' ');
            }
        } else {
            buffer.push(c);
        }
    }
}

// XHTML 正文常用 HTML 的命名实体（`&nbsp;`、`&mdash;`），XML 只认五个预定义实体，
// 所以开着 quick-xml 的 `escape-html`，两套一起认。
fn unescape(text: &BytesText) -> String {
    match text.unescape() {
        Ok(text) => text.into_owned(),
        Err(_) => String::from_utf8_lossy(text).into_owned(),
    }
}

struct Element {
    name: String,
    classes: Vec<String>,
    block: bool,
    style: Style,
    note_ref: bool,
    note_body: bool,
    image_width: Option<ImageLength>,
    image_height: Option<ImageLength>,
}

#[derive(Clone, Copy)]
struct Style {
    centered: bool,
    bold: bool,
    grey: Option<u8>,
    /// 百分比上边距，写成比例。
    margin_top: Option<f32>,
    indent: TextIndent,
}

impl Element {
    fn parse(e: &BytesStart, rules: &[Rule], ancestors: &[Self]) -> Result<Self> {
        let name = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
        let classes = attr(e, b"class")?
            .map(|c| c.split_ascii_whitespace().map(str::to_string).collect())
            .unwrap_or_default();
        let heading = matches!(name.as_str(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6");
        let block = heading
            || matches!(
                name.as_str(),
                "address"
                    | "article"
                    | "aside"
                    | "blockquote"
                    | "body"
                    | "caption"
                    | "dd"
                    | "details"
                    | "dialog"
                    | "div"
                    | "dl"
                    | "dt"
                    | "fieldset"
                    | "figcaption"
                    | "figure"
                    | "footer"
                    | "form"
                    | "header"
                    | "hgroup"
                    | "hr"
                    | "li"
                    | "main"
                    | "menu"
                    | "nav"
                    | "ol"
                    | "p"
                    | "pre"
                    | "section"
                    | "summary"
                    | "table"
                    | "tbody"
                    | "td"
                    | "tfoot"
                    | "th"
                    | "thead"
                    | "tr"
                    | "ul"
            );
        // 显式段落和标题保留原有的排版，例如居中的 div.tp 内扉页标题仍靠左。
        let inherited = ancestors.last().map(|parent| parent.style);
        let inherit_alignment = !heading && name != "p";
        let indent = inherited.map_or(TextIndent::Em(0.0), |style| style.indent);
        let kind = attr(e, b"type")?.unwrap_or_default();
        let role = attr(e, b"role")?.unwrap_or_default();
        let is_image = matches!(name.as_str(), "img" | "image");
        let mut element = Self {
            name,
            classes,
            block,
            note_ref: kind.split_ascii_whitespace().any(|t| t == "noteref")
                || role.split_ascii_whitespace().any(|r| r == "doc-noteref"),
            note_body: kind
                .split_ascii_whitespace()
                .any(|t| matches!(t, "footnote" | "endnote"))
                || role
                    .split_ascii_whitespace()
                    .any(|r| matches!(r, "doc-footnote" | "doc-endnote")),
            image_width: None,
            image_height: None,
            style: Style {
                centered: inherit_alignment && inherited.is_some_and(|style| style.centered),
                bold: heading,
                grey: inherited
                    .filter(|_| inherit_alignment)
                    .and_then(|style| style.grey),
                margin_top: None,
                indent,
            },
        };
        if is_image {
            element.image_width = attr(e, b"width")?.as_deref().and_then(ImageLength::parse);
            element.image_height = attr(e, b"height")?.as_deref().and_then(ImageLength::parse);
        }
        // 同特指度的规则按出现顺序覆盖。
        let mut matching: Vec<&Rule> = rules
            .iter()
            .filter(|rule| rule.selector.matches(ancestors, &element))
            .collect();
        matching.sort_by_key(|rule| rule.selector.specificity());
        for rule in matching {
            if is_image {
                element.image_width = rule.image_width.or(element.image_width);
                element.image_height = rule.image_height.or(element.image_height);
            }
            if let Some(block) = rule.block
                && !matches!(element.name.as_str(), "body" | "br")
            {
                element.block = block;
            }
            let style = &mut element.style;
            if let Some(centered) = rule.centered {
                style.centered = centered;
            }
            if let Some(bold) = rule.bold {
                style.bold = bold;
            }
            if let Some(grey) = rule.grey {
                style.grey = Some(grey);
            }
            if let Some(margin_top) = rule.margin_top {
                style.margin_top = Some(margin_top);
            }
            if let Some(indent) = rule
                .text_indent
                .as_deref()
                .and_then(|value| TextIndent::parse(value, indent))
            {
                style.indent = indent;
            }
        }
        if is_image && let Some(inline) = attr(e, b"style")? {
            for (key, value) in inline.split(';').filter_map(|d| d.split_once(':')) {
                match key.trim() {
                    "width" => {
                        element.image_width = ImageLength::parse(value).or(element.image_width)
                    }
                    "height" => {
                        element.image_height = ImageLength::parse(value).or(element.image_height)
                    }
                    _ => {}
                }
            }
        }
        Ok(element)
    }
}

/// 一条选择器和它的声明里读得懂的部分；没写的是 `None`。
struct Rule {
    selector: Selector,
    block: Option<bool>,
    centered: Option<bool>,
    bold: Option<bool>,
    grey: Option<u8>,
    margin_top: Option<f32>,
    text_indent: Option<String>,
    font_family: Option<String>,
    image_width: Option<ImageLength>,
    image_height: Option<ImageLength>,
}

fn css_font_family(rules: &[Rule], ancestors: &[Element], element: &Element) -> Option<String> {
    rules
        .iter()
        .filter(|rule| rule.font_family.is_some() && rule.selector.matches(ancestors, element))
        .max_by_key(|rule| rule.selector.specificity())
        .and_then(|rule| rule.font_family.clone())
}

/// 只认类型、类和后代组合（`h1.ct`、`div.tp p`），其余写法跳过。
struct Selector(Vec<Compound>);

struct Compound {
    tag: Option<String>,
    class: Option<String>,
}

impl Compound {
    fn matches(&self, element: &Element) -> bool {
        self.tag.as_ref().is_none_or(|tag| *tag == element.name)
            && self
                .class
                .as_ref()
                .is_none_or(|class| element.classes.contains(class))
    }
}

impl Selector {
    fn matches(&self, ancestors: &[Element], element: &Element) -> bool {
        let Some((last, rest)) = self.0.split_last() else {
            return false;
        };
        if !last.matches(element) {
            return false;
        }
        let mut ancestors = ancestors.iter().rev();
        rest.iter()
            .rev()
            .all(|compound| ancestors.any(|ancestor| compound.matches(ancestor)))
    }

    /// (类的个数, 类型的个数)，按元组比大小就是 CSS 的特指度。
    fn specificity(&self) -> (usize, usize) {
        let classes = self.0.iter().filter(|c| c.class.is_some()).count();
        let tags = self.0.iter().filter(|c| c.tag.is_some()).count();
        (classes, tags)
    }
}

fn parse_rules(css: &str) -> Vec<Rule> {
    let mut without_comments = String::with_capacity(css.len());
    let mut rest = css;
    while let Some((before, after)) = rest.split_once("/*") {
        without_comments.push_str(before);
        rest = after.split_once("*/").map_or("", |(_, after)| after);
    }
    without_comments.push_str(rest);

    let mut rules = Vec::new();
    for rule in without_comments.split('}') {
        let Some((prelude, declarations)) = rule.split_once('{') else {
            continue;
        };
        // `@charset "utf-8";` 之类的语句会粘在下一条规则前面。
        let prelude = prelude.rsplit(';').next().unwrap_or(prelude);
        let mut block = None;
        let (mut centered, mut bold, mut grey, mut margin_top) = (None, None, None, None);
        let mut text_indent = None;
        let mut font_family = None;
        let (mut image_width, mut image_height) = (None, None);
        for declaration in declarations.split(';') {
            let Some((property, value)) = declaration.split_once(':') else {
                continue;
            };
            let value = value.trim();
            match property.trim() {
                "display" => match value {
                    "block" | "flow-root" | "list-item" | "table" | "table-caption"
                    | "table-cell" | "table-row" | "table-row-group" | "table-header-group"
                    | "table-footer-group" | "flex" | "grid" => block = Some(true),
                    "inline" | "inline-block" | "inline-table" | "inline-flex" | "inline-grid" => {
                        block = Some(false);
                    }
                    _ => {}
                },
                "text-align" => centered = Some(value == "center"),
                "font-weight" if value == "normal" => bold = Some(false),
                "font-weight" if value == "bold" => bold = Some(true),
                "color" => grey = parse_grey(value).or(grey),
                "text-indent" if TextIndent::parse(value, TextIndent::Em(0.0)).is_some() => {
                    text_indent = Some(value.to_string());
                }
                "font-family" if !value.is_empty() => font_family = Some(value.to_string()),
                "width" => image_width = ImageLength::parse(value).or(image_width),
                "height" => image_height = ImageLength::parse(value).or(image_height),
                "margin-top" => {
                    let percent = value.strip_suffix('%').and_then(|p| p.parse::<f32>().ok());
                    margin_top = percent.map(|p| p / 100.0).or(margin_top);
                }
                _ => {}
            }
        }
        for selector in prelude.split(',') {
            let compounds: Option<Vec<Compound>> = selector
                .split_ascii_whitespace()
                .map(|part| {
                    if part.contains(['#', '>', '+', '~', ':', '[', '*', '@']) {
                        return None;
                    }
                    let (tag, class) = match part.split_once('.') {
                        Some((tag, class)) => (tag, Some(class.to_string())),
                        None => (part, None),
                    };
                    let tag = (!tag.is_empty()).then(|| tag.to_ascii_lowercase());
                    Some(Compound { tag, class })
                })
                .collect();
            if let Some(compounds) = compounds.filter(|c| !c.is_empty()) {
                rules.push(Rule {
                    selector: Selector(compounds),
                    block,
                    centered,
                    bold,
                    grey,
                    margin_top,
                    text_indent: text_indent.clone(),
                    font_family: font_family.clone(),
                    image_width,
                    image_height,
                });
            }
        }
    }
    rules
}

/// `#666`、`#666666` 这样三个分量相等的颜色读成灰度，别的颜色不读。
fn parse_grey(value: &str) -> Option<u8> {
    let hex = value.strip_prefix('#')?;
    let channel = |range: std::ops::Range<usize>| u8::from_str_radix(hex.get(range)?, 16).ok();
    let (r, g, b) = match hex.len() {
        3 => (
            channel(0..1)? * 17,
            channel(1..2)? * 17,
            channel(2..3)? * 17,
        ),
        6 => (channel(0..2)?, channel(2..4)?, channel(4..6)?),
        _ => return None,
    };
    (r == g && g == b).then_some(r)
}
