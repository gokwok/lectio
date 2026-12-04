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
    /// 外层容器的 `margin-top` 百分比，写成比例（扉页 `div.tp` 的 28% 记作 0.28），只挂在容器里的第一块上。
    /// 百分比边距按包含块的宽度算，竖直方向也一样（CSS 2.1 §8.3）。
    pub container_margin_top: Option<f32>,
    pub kind: BlockKind,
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

    let mut rules: Vec<Rule> = Vec::new();
    let mut stack: Vec<Element> = Vec::new();
    let mut blocks: Vec<Block> = Vec::new();
    let mut building: Option<Building> = None;
    // 图片所在容器的栈深：容器关闭之前出现的段落算作图注。
    let mut figure_depth: Option<usize> = None;
    // 容器的上边距等着挂到它里面出现的第一块上。
    let mut container_margin_top: Option<f32> = None;

    let mut reader = quick_xml::Reader::from_reader(xhtml.as_slice());
    loop {
        let event = reader.read_event()?;
        let is_empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(e) | Event::Empty(e) => {
                let element = Element::parse(&e)?;
                let style = Style::of(&rules, &stack, &element);
                match element.name.as_str() {
                    "link" if attr(&e, b"rel")?.as_deref() == Some("stylesheet") => {
                        if let Some(css_href) = attr(&e, b"href")? {
                            let css = book.read(&resolve(&dir, &css_href))?;
                            rules.extend(parse_rules(&String::from_utf8_lossy(&css)));
                        }
                    }
                    "h1" | "h2" | "h3" | "h4" | "h5" | "h6" => {
                        building = Some(Building::Heading {
                            level: element.name.as_bytes()[1] - b'0',
                            number: None,
                            in_number: false,
                            title: String::new(),
                            style,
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
                                centered: style.centered,
                            }
                        } else {
                            Building::Paragraph {
                                text: String::new(),
                                style,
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
                            if let Some(Building::Paragraph { text, style }) = building.take() {
                                push_paragraph(&mut blocks, &mut container_margin_top, text, style);
                                building = Some(Building::Paragraph {
                                    text: String::new(),
                                    style,
                                });
                            }
                            let path = resolve(&dir, &source);
                            let bytes = book.read(&path)?;
                            let size = imagesize::blob_size(&bytes)
                                .with_context(|| format!("读不出图片尺寸 {path}"))?;
                            push_block(
                                &mut blocks,
                                &mut container_margin_top,
                                BlockKind::Image {
                                    href: path,
                                    width: size.width as u32,
                                    height: size.height as u32,
                                    caption: None,
                                    caption_centered: false,
                                },
                            );
                            figure_depth = Some(stack.len());
                        }
                    }
                    _ => {
                        if style.margin_top.is_some() {
                            container_margin_top = style.margin_top;
                        }
                    }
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
                            style,
                            ..
                        }),
                    ) => {
                        building = Some(Building::Heading {
                            level,
                            number,
                            in_number: false,
                            title,
                            style,
                        });
                    }
                    (
                        "h1" | "h2" | "h3" | "h4" | "h5" | "h6",
                        Some(Building::Heading {
                            level,
                            number,
                            title,
                            style,
                            ..
                        }),
                    ) => {
                        let number = number
                            .map(|n| n.trim().to_string())
                            .filter(|n| !n.is_empty());
                        let title = title.trim().to_string();
                        if number.is_some() || !title.is_empty() {
                            push_block(
                                &mut blocks,
                                &mut container_margin_top,
                                BlockKind::Heading {
                                    level,
                                    number,
                                    title,
                                    centered: style.centered,
                                    bold: style.bold,
                                    grey: style.grey,
                                },
                            );
                        }
                    }
                    ("p" | "li" | "blockquote", Some(Building::Paragraph { text, style })) => {
                        push_paragraph(&mut blocks, &mut container_margin_top, text, style);
                    }
                    ("p" | "li" | "blockquote", Some(Building::Caption { text, centered })) => {
                        let text = text.trim().to_string();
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

    // 图注是事后挂到图片上的，所以等块都齐了再算偏移。
    let mut offset = 0;
    for block in &mut blocks {
        block.offset = offset;
        offset += block.char_len();
    }
    Ok(blocks)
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

fn push_block(blocks: &mut Vec<Block>, container_margin_top: &mut Option<f32>, kind: BlockKind) {
    blocks.push(Block {
        offset: 0,
        container_margin_top: container_margin_top.take(),
        kind,
    });
}

fn push_paragraph(
    blocks: &mut Vec<Block>,
    container_margin_top: &mut Option<f32>,
    text: String,
    style: Style,
) {
    let text = text
        .trim_matches(|c: char| c == ' ' || c == '\n')
        .to_string();
    if !text.is_empty() {
        push_block(
            blocks,
            container_margin_top,
            BlockKind::Paragraph {
                text,
                centered: style.centered,
                grey: style.grey,
            },
        );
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

/// 一个元素从出版方 CSS 得到的、排版用得上的几项。不做继承：扉页居中的 `div.tp` 里，
/// 标题仍然靠左，和 Apple 图书一致（录屏第 2.6 秒）。
#[derive(Clone, Copy)]
struct Style {
    centered: bool,
    bold: bool,
    grey: Option<u8>,
    /// 百分比的 `margin-top`，写成比例。
    margin_top: Option<f32>,
}

impl Style {
    /// 按特指度从低到高叠上匹配的规则，同特指度的按出现顺序，后面的覆盖前面的。
    fn of(rules: &[Rule], ancestors: &[Element], element: &Element) -> Style {
        let mut style = Style {
            centered: false,
            bold: matches!(
                element.name.as_str(),
                "h1" | "h2" | "h3" | "h4" | "h5" | "h6"
            ),
            grey: None,
            margin_top: None,
        };
        let mut matching: Vec<&Rule> = rules
            .iter()
            .filter(|rule| rule.selector.matches(ancestors, element))
            .collect();
        matching.sort_by_key(|rule| rule.selector.specificity());
        for rule in matching {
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
        }
        style
    }
}

/// 一条选择器和它的声明里读得懂的部分；没写的是 `None`。
struct Rule {
    selector: Selector,
    centered: Option<bool>,
    bold: Option<bool>,
    grey: Option<u8>,
    margin_top: Option<f32>,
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

/// 只读扉页和章标题用得上的声明：`text-align`、`font-weight` 的 normal 和 bold、灰色的 `color`、
/// 百分比的 `margin-top`。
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
        let (mut centered, mut bold, mut grey, mut margin_top) = (None, None, None, None);
        for declaration in declarations.split(';') {
            let Some((property, value)) = declaration.split_once(':') else {
                continue;
            };
            let value = value.trim();
            match property.trim() {
                "text-align" => centered = Some(value == "center"),
                "font-weight" if value == "normal" => bold = Some(false),
                "font-weight" if value == "bold" => bold = Some(true),
                "color" => grey = parse_grey(value).or(grey),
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
                    centered,
                    bold,
                    grey,
                    margin_top,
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
