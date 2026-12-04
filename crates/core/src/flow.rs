use anyhow::{Context, Result};
use quick_xml::events::{BytesStart, BytesText, Event};

use crate::epub::{Epub, attr, parent_dir, resolve};

/// 书中的一个位置：spine 项加上该项纯文本里的字符偏移。它不依赖排版，改字号后仍指向同一处。
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Locator {
    pub spine_index: usize,
    pub char_offset: usize,
}

/// `offset` 是块的第一个字符在本章纯文本里的字符偏移。各块首尾相接：标题是编号加正文，图片占一个字符再加图注。
pub struct Block {
    pub offset: usize,
    pub kind: BlockKind,
}

pub enum BlockKind {
    Heading {
        level: u8,
        number: Option<String>,
        title: String,
        centered: bool,
    },
    /// `text` 里的 `\n` 来自 `<br/>`，是强制换行。
    Paragraph { text: String, centered: bool },
    /// `width`、`height` 是图片的像素尺寸，按 CSS px 理解。
    Image {
        href: String,
        width: u32,
        height: u32,
        caption: Option<String>,
        caption_centered: bool,
    },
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

/// 读出一个 spine 项的块流，图片尺寸从图片文件头读出。
pub fn load_chapter(book: &mut Epub, spine_index: usize) -> Result<Vec<Block>> {
    let href = book.spine[spine_index].href.clone();
    let dir = parent_dir(&href);
    let xhtml = book.read(&href)?;

    let mut centered: Vec<Selector> = Vec::new();
    let mut stack: Vec<Element> = Vec::new();
    let mut kinds: Vec<BlockKind> = Vec::new();
    let mut building: Option<Building> = None;
    // 图片所在容器的栈深：容器关闭之前出现的段落算作图注。
    let mut figure_depth: Option<usize> = None;

    let mut reader = quick_xml::Reader::from_reader(xhtml.as_slice());
    loop {
        let event = reader.read_event()?;
        let is_empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(e) | Event::Empty(e) => {
                let element = Element::parse(&e)?;
                let is_centered = centered.iter().any(|s| s.matches(&stack, &element));
                match element.name.as_str() {
                    "link" if attr(&e, b"rel")?.as_deref() == Some("stylesheet") => {
                        if let Some(css_href) = attr(&e, b"href")? {
                            let css = book.read(&resolve(&dir, &css_href))?;
                            centered.extend(centered_selectors(&String::from_utf8_lossy(&css)));
                        }
                    }
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        building = Some(Building::Heading {
                            level: element.name.as_bytes()[1] - b'0',
                            number: None,
                            in_number: false,
                            title: String::new(),
                            centered: is_centered,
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
                    "p" | "li" | "blockquote" => {
                        let in_figure = figure_depth.is_some_and(|depth| stack.len() >= depth);
                        building = Some(if in_figure {
                            Building::Caption {
                                text: String::new(),
                                centered: is_centered,
                            }
                        } else {
                            Building::Paragraph {
                                text: String::new(),
                                centered: is_centered,
                            }
                        });
                    }
                    "br" => {
                        if let Some(text) = building.as_mut().map(Building::text) {
                            text.push('\n');
                        }
                    }
                    "img" | "image" => {
                        let source = match attr(&e, b"src")? {
                            Some(src) => Some(src),
                            None => attr(&e, b"href")?,
                        };
                        if let Some(source) = source {
                            // 段落里夹的图片：先把已有的文字收成一段，再放图片。
                            if let Some(Building::Paragraph { text, centered }) = building.take() {
                                push_paragraph(&mut kinds, text, centered);
                                building = Some(Building::Paragraph {
                                    text: String::new(),
                                    centered,
                                });
                            }
                            let path = resolve(&dir, &source);
                            let bytes = book.read(&path)?;
                            let size = imagesize::blob_size(&bytes)
                                .with_context(|| format!("读不出图片尺寸 {path}"))?;
                            kinds.push(BlockKind::Image {
                                href: path,
                                width: size.width as u32,
                                height: size.height as u32,
                                caption: None,
                                caption_centered: false,
                            });
                            figure_depth = Some(stack.len());
                        }
                    }
                    _ => {}
                }
                if !is_empty {
                    stack.push(element);
                }
            }
            Event::Text(t) => {
                let Some(target) = building.as_mut() else {
                    continue;
                };
                let text = unescape(&t);
                match target {
                    Building::Heading {
                        number: Some(number),
                        in_number: true,
                        ..
                    } => push_collapsed(number, &text),
                    other => push_collapsed(other.text(), &text),
                }
            }
            Event::End(e) => {
                let name = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
                stack.pop();
                if figure_depth.is_some_and(|depth| stack.len() < depth) {
                    figure_depth = None;
                }
                match (name.as_str(), building.take()) {
                    (
                        "span",
                        Some(Building::Heading {
                            level,
                            number,
                            title,
                            centered,
                            ..
                        }),
                    ) => {
                        building = Some(Building::Heading {
                            level,
                            number,
                            in_number: false,
                            title,
                            centered,
                        });
                    }
                    (
                        "h1" | "h2" | "h3" | "h4" | "h5" | "h6",
                        Some(Building::Heading {
                            level,
                            number,
                            title,
                            centered,
                            ..
                        }),
                    ) => {
                        let number = number
                            .map(|n| n.trim().to_string())
                            .filter(|n| !n.is_empty());
                        let title = title.trim().to_string();
                        if number.is_some() || !title.is_empty() {
                            kinds.push(BlockKind::Heading {
                                level,
                                number,
                                title,
                                centered,
                            });
                        }
                    }
                    ("p" | "li" | "blockquote", Some(Building::Paragraph { text, centered })) => {
                        push_paragraph(&mut kinds, text, centered);
                    }
                    ("p" | "li" | "blockquote", Some(Building::Caption { text, centered })) => {
                        let text = text.trim().to_string();
                        if let Some(BlockKind::Image {
                            caption,
                            caption_centered,
                            ..
                        }) = kinds.last_mut()
                            && !text.is_empty()
                        {
                            *caption = Some(text);
                            *caption_centered = centered;
                        }
                    }
                    (_, unfinished) => building = unfinished,
                }
            }
            Event::Eof => break,
            _ => {}
        }
    }

    let mut offset = 0;
    let mut blocks = Vec::with_capacity(kinds.len());
    for kind in kinds {
        let block = Block { offset, kind };
        offset += block.char_len();
        blocks.push(block);
    }
    Ok(blocks)
}

enum Building {
    Heading {
        level: u8,
        number: Option<String>,
        in_number: bool,
        title: String,
        centered: bool,
    },
    Paragraph {
        text: String,
        centered: bool,
    },
    Caption {
        text: String,
        centered: bool,
    },
}

impl Building {
    fn text(&mut self) -> &mut String {
        match self {
            Building::Heading { title, .. } => title,
            Building::Paragraph { text, .. } => text,
            Building::Caption { text, .. } => text,
        }
    }
}

fn push_paragraph(kinds: &mut Vec<BlockKind>, text: String, centered: bool) {
    let text = text
        .trim_matches(|c: char| c == ' ' || c == '\n')
        .to_string();
    if !text.is_empty() {
        kinds.push(BlockKind::Paragraph { text, centered });
    }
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

/// XHTML 里常见的 HTML 命名实体，XML 解析器本身不认识。
fn unescape(text: &BytesText) -> String {
    let unescaped = text.unescape_with(|entity| match entity {
        "nbsp" => Some("\u{a0}"),
        "ensp" => Some("\u{2002}"),
        "emsp" => Some("\u{2003}"),
        "mdash" => Some("—"),
        "ndash" => Some("–"),
        "hellip" => Some("…"),
        "ldquo" => Some("“"),
        "rdquo" => Some("”"),
        "lsquo" => Some("‘"),
        "rsquo" => Some("’"),
        "middot" => Some("·"),
        "copy" => Some("©"),
        _ => None,
    });
    match unescaped {
        Ok(text) => text.into_owned(),
        Err(_) => String::from_utf8_lossy(text).into_owned(),
    }
}

struct Element {
    name: String,
    classes: Vec<String>,
}

impl Element {
    fn parse(e: &BytesStart) -> Result<Element> {
        let name = String::from_utf8_lossy(e.local_name().as_ref()).to_ascii_lowercase();
        let classes = attr(e, b"class")?
            .map(|c| c.split_ascii_whitespace().map(str::to_string).collect())
            .unwrap_or_default();
        Ok(Element { name, classes })
    }
}

/// 第一阶段只读出版方 CSS 的一条信息：哪些选择器直接给元素设了 `text-align: center`。
/// 扉页和章标题的对齐靠它；不做继承，所以居中 div 里的标题仍然靠左，和 Apple 图书一致。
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
}

fn centered_selectors(css: &str) -> Vec<Selector> {
    let mut without_comments = String::with_capacity(css.len());
    let mut rest = css;
    while let Some((before, after)) = rest.split_once("/*") {
        without_comments.push_str(before);
        rest = after.split_once("*/").map_or("", |(_, after)| after);
    }
    without_comments.push_str(rest);

    let mut selectors = Vec::new();
    for rule in without_comments.split('}') {
        let Some((prelude, declarations)) = rule.split_once('{') else {
            continue;
        };
        // `@charset "utf-8";` 之类的语句会粘在下一条规则前面。
        let prelude = prelude.rsplit(';').next().unwrap_or(prelude);
        let centers = declarations.split(';').any(|declaration| {
            declaration
                .split_once(':')
                .is_some_and(|(property, value)| {
                    property.trim() == "text-align" && value.trim() == "center"
                })
        });
        if !centers {
            continue;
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
                selectors.push(Selector(compounds));
            }
        }
    }
    selectors
}
