use objc2_core_foundation::{
    CFLocale, CFRange, CFString, CFStringTokenizer, kCFStringTokenizerUnitWord,
};
use unicode_linebreak::{BreakOpportunity, linebreaks};
use unicode_segmentation::UnicodeSegmentation;

use crate::flow::{Block, BlockKind, InlineImage, TextIndent};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ImagePageLayout {
    Single(Rect),
    Scroll(Rect),
    Spread {
        left: Rect,
        right: Rect,
        unpaired: Rect,
    },
}

/// 分页的全部输入。长度单位是 pt；`line_height`、`paragraph_spacing` 是正文字号的倍数，
/// `letter_spacing` 加在字符间、`word_spacing` 再加在词间，都是所在那段文字字号的倍数。
/// 字体 id 是 app 的句柄，排版时原样交回 `shape`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PageSpec {
    pub content: Rect,
    pub font_size: f32,
    pub line_height: f32,
    pub paragraph_spacing: f32,
    pub letter_spacing: f32,
    pub word_spacing: f32,
    /// 正文段落两端对齐；关掉时左对齐。居中的段落不受影响。
    pub justify: bool,
    /// 每页分几栏。栏宽是正文区宽度减去栏间距再平分，一栏排满接着排下一栏，最后一栏排满才换页。
    pub columns: usize,
    pub body_font: usize,
    pub heading_font: usize,
}

/// 塑形结果。`x` 是字形在整段里的起点，`byte` 是它对应的 UTF-8 下标；`font` 是实际用到的字体（可能是回退字体）。
pub struct Shaped {
    pub width: f32,
    pub ascent: f32,
    pub descent: f32,
    pub glyphs: Vec<ShapedGlyph>,
}

pub struct ShapedGlyph {
    pub font: usize,
    pub id: u32,
    pub x: f32,
    pub byte: usize,
}

/// 一页：页内坐标（原点在页面左上角）的字形和图片，以及这一页覆盖的章内字符区间 `start..end`。
/// `lines` 按从上到下排列；页内不属于任何一行的字符只有图片占的那一个和段内 `<br/>` 的换行符。
pub struct Page {
    pub start: usize,
    pub end: usize,
    pub runs: Vec<GlyphRun>,
    pub images: Vec<PageImage>,
    pub lines: Vec<PageLine>,
    pub image_only: bool,
}

/// 排好的一行，页内坐标。`top..bottom` 是行框（相邻两行的行框首尾相接），`ascent`、`descent` 是字体从基线
/// 往上、往下的高度。`carets[i]` 是字符 `start + i` 之前的插入点的 x，共 `end - start + 1` 个：两端对齐
/// 加进来的字间空白归前一个字符，行尾的空格宽度为零。
pub struct PageLine {
    pub start: usize,
    pub end: usize,
    pub top: f32,
    pub bottom: f32,
    pub baseline: f32,
    pub ascent: f32,
    pub descent: f32,
    pub carets: Vec<f32>,
}

impl Page {
    pub fn index_at(pages: &[Self], offset: usize) -> usize {
        pages
            .partition_point(|page| page.start <= offset)
            .saturating_sub(1)
    }

    /// 章内字符区间 `start..end` 在这一页上的矩形，每行一个，高度是字体的上下高度。
    pub fn rects(&self, start: usize, end: usize) -> Vec<Rect> {
        self.lines
            .iter()
            .filter_map(|line| {
                let from = start.max(line.start);
                let to = end.min(line.end);
                if from >= to {
                    return None;
                }
                let left = line.carets[from - line.start];
                let right = line.carets[to - line.start];
                Some(Rect {
                    x: left,
                    y: line.baseline - line.ascent,
                    width: right - left,
                    height: line.ascent + line.descent,
                })
            })
            .collect()
    }

    /// 页内一点对应的插入点（章内字符偏移）：先取竖直方向最近的一行，再取这一行里最近的插入点。
    /// 页上没有文字时返回 None。
    pub fn offset_at(&self, x: f32, y: f32) -> Option<usize> {
        let distance = |line: &PageLine| (line.top - y).max(y - line.bottom).max(0.0);
        let line = self
            .lines
            .iter()
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))?;
        let nearest = line
            .carets
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| (*a - x).abs().total_cmp(&(*b - x).abs()))
            .map_or(0, |(index, _)| index);
        Some(line.start + nearest)
    }
}

pub struct GlyphRun {
    pub font: usize,
    pub size: f32,
    pub ink: Ink,
    pub glyphs: Vec<Glyph>,
}

/// `y` 是基线；`offset` 是字形对应的章内字符偏移。
pub struct Glyph {
    pub id: u32,
    pub x: f32,
    pub y: f32,
    pub offset: usize,
}

/// `Grey` 是出版方 CSS 的灰字（`color: #555` 记作 0x55），由主题换算成正文色和底色之间的颜色。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ink {
    Text,
    Grey(u8),
    Muted,
}

pub struct PageImage {
    pub href: String,
    pub rect: Rect,
}

const ORPHANS: usize = 2;
const WIDOWS: usize = 2;
const INDENT_EMS: f32 = 2.0;

// 下面几个比例按 Apple 图书对测试书的排法量出来（.design/reference/apple-books/t004、t008）。
const HEADING_SPACE_BEFORE: f32 = 1.6;
const HEADING_NUMBER_GAP: f32 = 0.3;
const HEADING_SPACE_AFTER: f32 = 1.0;
const FIGURE_MARGIN: f32 = 1.2;
const CAPTION_SIZE: f32 = 0.85;
/// 图底到图注行框顶的距离（正文 em）。Apple 图书把图片当行内元素排在行框里，
/// 图下还留着基线到行底的空隙，再加图注的上边距，量自录屏第 6 秒约 14.7pt。
const CAPTION_GAP: f32 = 0.73;
/// 两栏之间的空白（正文 em）。
const COLUMN_GAP: f32 = 2.0;

pub fn layout_image_pages(blocks: &[Block], layout: ImagePageLayout) -> Option<Vec<Page>> {
    let blank = |text: &str| {
        text.chars()
            .all(|c| c.is_whitespace() || matches!(c, '\u{200b}' | '\u{feff}'))
    };
    let mut figures = Vec::new();
    for block in blocks {
        match &block.kind {
            BlockKind::Image {
                href,
                width,
                height,
                caption,
                ..
            } if !block.note && caption.as_deref().is_none_or(blank) => {
                figures.push((block.offset, href, *width, *height));
            }
            BlockKind::Paragraph { text, .. } if blank(text) => {}
            _ => return None,
        }
    }
    let first = blocks.first()?.offset;
    let last = blocks.last()?;
    let end = last.offset + last.char_len();
    if figures.is_empty() {
        return None;
    }

    Some(
        figures
            .iter()
            .enumerate()
            .map(|(index, &(offset, href, width, height))| {
                let next = figures.get(index + 1);
                let area = match layout {
                    ImagePageLayout::Single(area) | ImagePageLayout::Scroll(area) => area,
                    ImagePageLayout::Spread { right, .. } if index % 2 == 1 => right,
                    ImagePageLayout::Spread { unpaired, .. } if next.is_none() => unpaired,
                    ImagePageLayout::Spread { left, .. } => left,
                };
                let (width, height) = (width.max(1) as f32, height.max(1) as f32);
                let scale = (area.width / width).min(area.height / height);
                let (width, height) = (width * scale, height * scale);
                let row_height = match layout {
                    ImagePageLayout::Scroll(_) => height.max(area.height / 3.0),
                    _ => area.height,
                };
                Page {
                    start: if index == 0 { first } else { offset },
                    end: next.map_or(end, |(offset, ..)| *offset),
                    runs: Vec::new(),
                    lines: Vec::new(),
                    images: vec![PageImage {
                        href: href.clone(),
                        rect: Rect {
                            x: area.x + (area.width - width) / 2.0,
                            y: area.y + (row_height - height) / 2.0,
                            width,
                            height,
                        },
                    }],
                    image_only: true,
                }
            })
            .collect(),
    )
}

pub fn layout_chapter(
    blocks: &[Block],
    spec: &PageSpec,
    shape: &mut dyn FnMut(&str, usize, f32) -> Shaped,
) -> Vec<Page> {
    let em = spec.font_size;
    let columns = spec.columns.max(1);
    let column_gap = em * COLUMN_GAP;
    let width = (spec.content.width - column_gap * (columns - 1) as f32) / columns as f32;
    let mut pager = Pager {
        content: spec.content,
        pages: Vec::new(),
        page: empty_page(0),
        y: 0.0,
        gap: 0.0,
        column: 0,
        columns,
        column_width: width,
        column_gap,
    };
    let locale = if spec.justify {
        blocks
            .iter()
            .find_map(|block| match &block.kind {
                BlockKind::Paragraph {
                    words: Some(words), ..
                } if words.justify => Some(&words.language),
                _ => None,
            })
            .and_then(|language| CFLocale::new(None, Some(&CFString::from_str(language))))
            .filter(|locale| CFString::is_hyphenation_available_for_locale(Some(locale)))
    } else {
        None
    };

    for block in blocks {
        let container_margin = block
            .container_margin_top
            .map_or(0.0, |share| share * width);
        match &block.kind {
            BlockKind::Paragraph {
                text,
                centered,
                grey,
                words,
            } => {
                let align = if block.note {
                    Align::Start
                } else {
                    match (
                        *centered,
                        spec.justify && words.as_ref().is_none_or(|p| p.justify),
                    ) {
                        (true, _) => Align::Center,
                        (false, true) => Align::Justify,
                        (false, false) => Align::Start,
                    }
                };
                let indent = if block.note {
                    0.0
                } else {
                    match (centered, words.as_ref().map(|p| p.indent)) {
                        (true, None) => 0.0,
                        (false, None) => INDENT_EMS * em,
                        (_, Some(TextIndent::Em(indent))) => indent * em,
                        (_, Some(TextIndent::Px(indent))) => indent,
                        (_, Some(TextIndent::Fraction(indent))) => indent * width,
                    }
                };
                let style = TextStyle {
                    font: spec.body_font,
                    size: em,
                    line_height: em * spec.line_height,
                    ink: grey.map_or(Ink::Text, Ink::Grey),
                    align,
                    indent,
                    word_based: words.is_some(),
                    hyphenation: locale
                        .as_deref()
                        .filter(|_| words.is_some() && align == Align::Justify),
                    letter_spacing: spec.letter_spacing,
                    word_spacing: spec.word_spacing,
                    inset: if block.note {
                        (1.6 * em).min(width * 0.2)
                    } else {
                        0.0
                    },
                    inline_images: &block.inline_images,
                };
                let lines = set_text(text, block.offset, &style, width, shape);
                pager.add_gap(em * spec.paragraph_spacing);
                pager.add_gap(container_margin);
                pager.place_paragraph(lines);
            }
            BlockKind::Heading {
                level,
                number,
                title,
                centered,
                bold,
                grey,
            } => {
                let align = if *centered {
                    Align::Center
                } else {
                    Align::Start
                };
                let font = if *bold {
                    spec.heading_font
                } else {
                    spec.body_font
                };
                let mut lines = Vec::new();
                let mut offset = block.offset;
                if let Some(number) = number {
                    // 编号在 h1 里，继承标题的字重。颜色是 `h1.ct .num` 的 #555，写在这里：
                    // flow 不读行内元素的样式。
                    let style = TextStyle {
                        font,
                        size: em,
                        line_height: em * spec.line_height,
                        ink: Ink::Grey(0x55),
                        align,
                        indent: 0.0,
                        word_based: false,
                        hyphenation: None,
                        letter_spacing: spec.letter_spacing,
                        word_spacing: spec.word_spacing,
                        inset: 0.0,
                        inline_images: &block.inline_images,
                    };
                    lines.extend(set_text(number, offset, &style, width, shape));
                    offset += number.chars().count();
                }
                // 边距是正文 em 的倍数。章标题（带编号）的边距对着 Apple 图书量（t004），
                // 比 h1.ct 的 CSS 低约 2pt，原因没查清；扉页标题照 `div.tp h1`、`div.tp h2` 的
                // margin（0.4em、0.3em，按自己的字号），量自录屏第 2.6 秒。
                let (scale, space_before, space_after) = match (number, level) {
                    (Some(_), _) => (1.25, HEADING_SPACE_BEFORE, HEADING_SPACE_AFTER),
                    (None, 1) => (2.0, 2.0 * 0.4, 2.0 * 0.4),
                    (None, 2) => (1.1, 1.1 * 0.3, 1.1 * 0.3),
                    (None, _) => (1.0, HEADING_SPACE_BEFORE, HEADING_SPACE_AFTER),
                };
                let style = TextStyle {
                    font,
                    size: em * scale,
                    line_height: em * scale * spec.line_height,
                    ink: grey.map_or(Ink::Text, Ink::Grey),
                    align,
                    indent: 0.0,
                    word_based: false,
                    hyphenation: None,
                    letter_spacing: spec.letter_spacing,
                    word_spacing: spec.word_spacing,
                    inset: 0.0,
                    inline_images: &block.inline_images,
                };
                let title_lines = set_text(title, offset, &style, width, shape);
                let first_title_line = lines.len();
                lines.extend(title_lines);
                if first_title_line > 0
                    && let Some(line) = lines.get_mut(first_title_line)
                {
                    line.space_before = em * HEADING_NUMBER_GAP;
                }
                // 父元素的上边距和第一个子元素的折叠（CSS 2.1 §8.3.1）。
                let space_before = (em * space_before).max(container_margin);
                pager.place_heading(lines, space_before, 2.0 * em * spec.line_height);
                pager.add_gap(em * space_after);
            }
            BlockKind::Image {
                href,
                width: pixel_width,
                height: pixel_height,
                caption,
                caption_centered,
            } => {
                let mut caption_lines = Vec::new();
                if let Some(caption) = caption {
                    // 行高继承正文的行框高度，不随图注字号缩小（与录屏一致）。
                    let style = TextStyle {
                        font: spec.body_font,
                        size: em * CAPTION_SIZE,
                        line_height: em * spec.line_height,
                        ink: Ink::Muted,
                        align: if *caption_centered {
                            Align::Center
                        } else {
                            Align::Start
                        },
                        indent: 0.0,
                        word_based: false,
                        hyphenation: None,
                        letter_spacing: spec.letter_spacing,
                        word_spacing: spec.word_spacing,
                        inset: 0.0,
                        inline_images: &block.inline_images,
                    };
                    caption_lines = set_text(caption, block.offset + 1, &style, width, shape);
                    if let Some(first) = caption_lines.first_mut() {
                        first.space_before = em * CAPTION_GAP;
                    }
                }
                let caption_height: f32 = caption_lines.iter().map(Line::total_height).sum();
                let (natural_width, natural_height) =
                    (*pixel_width.max(&1) as f32, *pixel_height.max(&1) as f32);
                let mut image_width = natural_width.min(width);
                let mut image_height = natural_height * image_width / natural_width;
                let max_height = spec.content.height - caption_height;
                if image_height > max_height {
                    image_height = max_height;
                    image_width = natural_width * image_height / natural_height;
                }
                pager.add_gap(em * FIGURE_MARGIN);
                pager.add_gap(container_margin);
                pager.place_figure(
                    href,
                    block.offset,
                    image_width,
                    image_height,
                    caption_lines,
                    em * FIGURE_MARGIN,
                );
                pager.add_gap(em * FIGURE_MARGIN);
            }
        }
    }
    pager.finish()
}

#[derive(Clone, Copy, PartialEq)]
enum Align {
    Justify,
    Center,
    Start,
}

struct TextStyle<'a> {
    font: usize,
    size: f32,
    line_height: f32,
    ink: Ink,
    align: Align,
    indent: f32,
    word_based: bool,
    hyphenation: Option<&'a CFLocale>,
    letter_spacing: f32,
    word_spacing: f32,
    inset: f32,
    inline_images: &'a [InlineImage],
}

/// 一行排好的字。`x` 和 `carets` 相对正文区左缘，`baseline` 相对行框顶部。
struct Line {
    space_before: f32,
    height: f32,
    baseline: f32,
    ascent: f32,
    descent: f32,
    size: f32,
    ink: Ink,
    start: usize,
    end: usize,
    glyphs: Vec<LineGlyph>,
    carets: Vec<f32>,
    images: Vec<PageImage>,
}

struct LineGlyph {
    font: usize,
    id: u32,
    x: f32,
    offset: usize,
}

// 中文等不以空格分词的文字，用系统分词来找相邻词的边界。
pub fn word_spacing_after(text: &str) -> Vec<usize> {
    let mut boundaries = Vec::new();
    if !text.is_ascii() {
        let string = CFString::from_str(text);
        // SAFETY: the range spans the entire CFString in UTF-16 code units.
        if let Some(tokenizer) = unsafe {
            CFStringTokenizer::new(
                None,
                Some(&string),
                CFRange::new(0, string.length()),
                kCFStringTokenizerUnitWord,
                None,
            )
        } {
            let mut previous_end = 0;
            while !tokenizer.advance_to_next_token().is_empty() {
                let token = tokenizer.current_token_range();
                if token.location > 0 && token.location == previous_end {
                    boundaries.push(token.location as usize);
                }
                previous_end = token.location + token.length;
            }
        }
    }
    let mut boundaries = boundaries.into_iter().peekable();
    let mut chars = text.chars().enumerate().peekable();
    let mut utf16_end = 0;
    let mut slots = Vec::new();
    while let Some((index, c)) = chars.next() {
        utf16_end += c.len_utf16();
        let between_tokens = boundaries.next_if_eq(&utf16_end).is_some();
        if (c.is_whitespace() && !matches!(c, '\r' | '\n'))
            || (between_tokens
                && c.is_alphanumeric()
                && chars.peek().is_some_and(|(_, next)| next.is_alphanumeric()))
        {
            slots.push(index);
        }
    }
    slots
}

impl Line {
    fn total_height(&self) -> f32 {
        self.space_before + self.height
    }
}

/// 一段文字只塑形一次，在塑形结果的步进上断行、两端对齐。`\n` 处强制换行。
fn set_text(
    text: &str,
    offset: usize,
    style: &TextStyle,
    width: f32,
    shape: &mut dyn FnMut(&str, usize, f32) -> Shaped,
) -> Vec<Line> {
    let mut lines = Vec::new();
    let mut segment_offset = offset;
    for segment in text.split('\n') {
        let char_count = segment.chars().count();
        let indent = if !style.word_based || segment_offset == offset {
            style.indent
        } else {
            0.0
        };
        set_segment(
            segment,
            segment_offset,
            style,
            width,
            indent,
            shape,
            &mut lines,
        );
        segment_offset += char_count + 1;
    }
    lines
}

fn set_segment(
    text: &str,
    offset: usize,
    style: &TextStyle,
    width: f32,
    first_indent: f32,
    shape: &mut dyn FnMut(&str, usize, f32) -> Shaped,
    lines: &mut Vec<Line>,
) {
    let shaped = shape(text, style.font, style.size);
    let baseline = (style.line_height - (shaped.ascent + shaped.descent)) / 2.0 + shaped.ascent;
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let char_count = chars.len();
    if char_count == 0 {
        let x = match style.align {
            Align::Center => (width + first_indent + style.inset) / 2.0,
            Align::Justify | Align::Start => first_indent + style.inset,
        };
        lines.push(Line {
            space_before: 0.0,
            height: style.line_height,
            baseline,
            ascent: shaped.ascent,
            descent: shaped.descent,
            size: style.size,
            ink: style.ink,
            start: offset,
            end: offset,
            glyphs: Vec::new(),
            carets: vec![x],
            images: Vec::new(),
        });
        return;
    }
    let char_of_byte = |byte: usize| chars.partition_point(|&(b, _)| b < byte);
    let mut images = Vec::new();
    let image_gap = style.size * 0.1;
    for image in style
        .inline_images
        .iter()
        .filter(|image| (offset..offset + char_count).contains(&image.offset))
    {
        images.resize(char_count, None);
        let image_width = image.width.and_then(|length| length.points(style.size));
        let image_height = image.height.and_then(|length| length.points(style.size));
        let (w, h) = match (image_width, image_height) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, w / image.aspect),
            (None, Some(h)) => (h * image.aspect, h),
            (None, None) => (style.size * 0.65 * image.aspect, style.size * 0.65),
        };
        let scale = (style.size * 0.9 / h).min(style.size * 1.5 / w).min(1.0);
        images[image.offset - offset] = Some((image, w * scale, h * scale));
    }
    let image_at = |index| images.get(index).copied().flatten();

    // 每个字符起点的 x；连字内部的字符取连字之后的位置，所以不会从连字中间断开后量错宽度。
    let mut char_x = vec![f32::NAN; char_count + 1];
    char_x[char_count] = shaped.width;
    for glyph in &shaped.glyphs {
        let index = char_of_byte(glyph.byte);
        if index < char_count && (char_x[index].is_nan() || glyph.x < char_x[index]) {
            char_x[index] = glyph.x;
        }
    }
    let mut cluster_starts = Vec::new();
    if style.word_based || style.letter_spacing != 0.0 {
        cluster_starts.resize(char_count + 1, false);
        cluster_starts[char_count] = true;
        for (byte, _) in text.grapheme_indices(true) {
            let index = char_of_byte(byte);
            cluster_starts[index] = !char_x[index].is_nan();
        }
    }
    let can_break =
        |index| image_at(index).is_none() && (!style.word_based || cluster_starts[index]);
    for index in (0..char_count).rev() {
        if char_x[index].is_nan() {
            char_x[index] = char_x[index + 1];
        }
    }
    // 字形在自己字符里的位置按塑形结果算，字符的起点再加上前面累计的字距和词距。
    let glyph_origin = char_x.clone();
    let mut word_slots = if style.word_spacing != 0.0 {
        word_spacing_after(text)
    } else {
        Vec::new()
    }
    .into_iter()
    .peekable();
    let mut spacing = 0.0;
    for (index, x) in char_x.iter_mut().enumerate() {
        *x += spacing;
        if let Some((_, w, _)) = image_at(index) {
            spacing += w + 2.0 * image_gap - (glyph_origin[index + 1] - glyph_origin[index]);
        }
        if cluster_starts.get(index + 1) == Some(&true) {
            spacing += style.letter_spacing * style.size;
        }
        if word_slots.next_if_eq(&index).is_some() {
            spacing += style.word_spacing * style.size;
        }
    }
    let glyph_chars: Vec<usize> = shaped.glyphs.iter().map(|g| char_of_byte(g.byte)).collect();

    // UAX #14 的断行机会已经包含避头尾：。，、」等不放行首，「（等不放行尾，——、…… 不拆开。
    let breaks: Vec<usize> = linebreaks(text)
        .filter(|&(_, opportunity)| {
            matches!(
                opportunity,
                BreakOpportunity::Allowed | BreakOpportunity::Mandatory
            )
        })
        .map(|(byte, _)| char_of_byte(byte))
        .filter(|&index| can_break(index))
        .collect();
    let trim_end = |mut end: usize, start: usize| {
        while end > start && chars[end - 1].1 == ' ' {
            end -= 1;
        }
        end
    };
    let words: Vec<_> = if style.hyphenation.is_some() {
        text.unicode_word_indices().collect()
    } else {
        Vec::new()
    };
    // 空白超过每个词间 0.25em 时先试着断字，断不了照样两端对齐（Apple 图书不留参差的行）。
    let max_word_stretch = 0.25 * style.size;
    let mut hyphen = None;

    let mut start = 0;
    let mut next_break = 0;
    let mut previous_hyphenated = false;
    while start < char_count {
        let indent = style.inset + if start == 0 { first_indent } else { 0.0 };
        let available = width - indent;
        let natural_width = |end: usize| char_x[trim_end(end, start)] - char_x[start];
        let fits = |end| natural_width(end) <= available + 0.01;

        while next_break < breaks.len() && breaks[next_break] <= start {
            next_break += 1;
        }
        let mut end = None;
        let mut candidate = next_break;
        while candidate < breaks.len() && fits(breaks[candidate]) {
            end = Some(breaks[candidate]);
            candidate += 1;
        }
        let stretchable = |c: usize| {
            c > start
                && image_at(c).is_none()
                && if style.word_based {
                    chars[c - 1].1 == ' '
                } else {
                    !(chars[c - 1].1.is_ascii_alphanumeric() && chars[c].1.is_ascii_alphanumeric())
                }
        };
        // 缩进的两个全角位也参与中日韩字间的分配，量自 Apple 图书（t008 首行缩进约 2.1em）。
        let indent_slots = if !style.word_based && indent > style.inset {
            INDENT_EMS
        } else {
            0.0
        };
        let gaps = |end| {
            (start..trim_end(end, start))
                .filter(|&c| stretchable(c))
                .count() as f32
        };
        let mut hyphenated = false;
        if let Some(locale) = style.hyphenation
            && end.is_none_or(|end| {
                !previous_hyphenated
                    && end < char_count
                    && available - natural_width(end) > gaps(end) * max_word_stretch
            })
        {
            let next_byte = chars[end.unwrap_or(start)].0;
            let next_word = words.partition_point(|&(byte, word)| byte + word.len() <= next_byte);
            if let Some(&(byte, word)) = words.get(next_word) {
                let word_start = char_of_byte(byte);
                let word_end = char_of_byte(byte + word.len());
                if let Some(limit) = (word_start.max(start) + 2..word_end.saturating_sub(1))
                    .take_while(|&index| fits(index))
                    .last()
                {
                    let mark = hyphen.get_or_insert_with(|| shape("‐", style.font, style.size));
                    if let Some(split) = hyphenate(word, limit - word_start, locale, |index| {
                        let split = word_start + index;
                        split >= start + 2
                            && can_break(split)
                            && natural_width(split) + mark.width <= available + 0.01
                    }) {
                        end = Some(word_start + split);
                        hyphenated = true;
                    }
                }
            }
        }
        // 一个断不开的片段比整行还宽（长单词、长串数字）：在能放下的最后一个字符后硬断。
        let end = end.unwrap_or_else(|| {
            let first_break = (start + 1..=char_count)
                .find(|&index| can_break(index))
                .unwrap_or(char_count);
            (first_break + 1..=char_count)
                .take_while(|&index| fits(index))
                .filter(|&index| can_break(index))
                .last()
                .unwrap_or(first_break)
        });
        let last = end == char_count;
        let visible_end = trim_end(end, start);
        let mark = hyphen.as_ref().filter(|_| hyphenated);
        let natural = natural_width(end) + mark.map_or(0.0, |mark| mark.width);
        let gaps = gaps(end) + indent_slots;
        let (shift, extra) = match style.align {
            Align::Justify if !last && gaps > 0.0 => (0.0, (available - natural) / gaps),
            Align::Center => ((available - natural) / 2.0, 0.0),
            Align::Justify | Align::Start => (0.0, 0.0),
        };

        // 每个字符左缘的 x；行尾的空格和行末都落在最后一个可见字符的右缘。
        let mut carets = Vec::with_capacity(end - start + 1);
        let mut slots = indent_slots;
        for c in start..visible_end {
            if stretchable(c) {
                slots += 1.0;
            }
            carets.push(indent + shift + char_x[c] - char_x[start] + extra * slots);
        }
        carets.resize(end - start + 1, indent + shift + natural + extra * slots);

        let mut glyphs: Vec<_> = (0..shaped.glyphs.len())
            .filter(|&g| {
                glyph_chars[g] >= start
                    && glyph_chars[g] < visible_end
                    && image_at(glyph_chars[g]).is_none()
            })
            .map(|g| {
                let glyph = &shaped.glyphs[g];
                let c = glyph_chars[g];
                LineGlyph {
                    font: glyph.font,
                    id: glyph.id,
                    x: carets[c - start] + glyph.x - glyph_origin[c],
                    offset: offset + c,
                }
            })
            .collect();
        if let Some(mark) = mark {
            let x = carets[end - start] - mark.width;
            glyphs.extend(mark.glyphs.iter().map(|glyph| LineGlyph {
                font: glyph.font,
                id: glyph.id,
                x: x + glyph.x,
                offset: offset + end - 1,
            }));
        }
        lines.push(Line {
            space_before: 0.0,
            height: style.line_height,
            baseline,
            ascent: shaped.ascent,
            descent: shaped.descent,
            size: style.size,
            ink: style.ink,
            start: offset + start,
            end: offset + end,
            glyphs,
            images: (start..visible_end)
                .filter_map(|index| {
                    let (image, w, h) = image_at(index)?;
                    Some(PageImage {
                        href: image.href.clone(),
                        rect: Rect {
                            x: carets[index - start] + image_gap,
                            y: (baseline - h - style.size * 0.2).max(0.0),
                            width: w,
                            height: h,
                        },
                    })
                })
                .collect(),
            carets,
        });
        start = end;
        previous_hyphenated = hyphenated;
    }
}

fn hyphenate(
    word: &str,
    limit: usize,
    locale: &CFLocale,
    fits: impl Fn(usize) -> bool,
) -> Option<usize> {
    let string = CFString::from_str(word);
    let utf16: Vec<_> = std::iter::once(0)
        .chain(word.chars().scan(0, |index, c| {
            *index += c.len_utf16() as isize;
            Some(*index)
        }))
        .collect();
    let range = CFRange {
        location: 0,
        length: *utf16.last()?,
    };
    let mut before = utf16[limit + 1];
    while before > 0 {
        // CFString 用 UTF-16 偏移，书签和选择用 Rust 字符偏移。
        before = unsafe {
            string.hyphenation_location_before_index(
                before,
                range,
                0,
                Some(locale),
                std::ptr::null_mut(),
            )
        };
        let Ok(index) = utf16.binary_search(&before) else {
            continue;
        };
        if index >= 2 && fits(index) {
            return Some(index);
        }
    }
    None
}

fn empty_page(offset: usize) -> Page {
    Page {
        start: offset,
        end: offset,
        runs: Vec::new(),
        images: Vec::new(),
        lines: Vec::new(),
        image_only: false,
    }
}

/// 往页面上一行行地放内容。`gap` 是待定的块间距，相邻边距取较大的一个；分页（或换栏）之后的顶上不留块间距。
struct Pager {
    content: Rect,
    pages: Vec<Page>,
    page: Page,
    y: f32,
    gap: f32,
    /// 正在排第几栏。
    column: usize,
    columns: usize,
    column_width: f32,
    column_gap: f32,
}

impl Pager {
    /// 当前这一栏还什么都没放。
    fn is_empty(&self) -> bool {
        self.y == 0.0
            && (self.column > 0 || (self.page.runs.is_empty() && self.page.images.is_empty()))
    }

    fn column_x(&self) -> f32 {
        self.content.x + self.column as f32 * (self.column_width + self.column_gap)
    }

    fn pending_gap(&self) -> f32 {
        if self.is_empty() { 0.0 } else { self.gap }
    }

    fn room(&self) -> f32 {
        self.content.height - self.y - self.pending_gap()
    }

    fn add_gap(&mut self, gap: f32) {
        self.gap = self.gap.max(gap);
    }

    /// 换到下一栏；已经是最后一栏时换页。
    fn break_page(&mut self) {
        self.y = 0.0;
        self.gap = 0.0;
        if self.column + 1 < self.columns {
            self.column += 1;
            return;
        }
        self.column = 0;
        let end = self.page.end;
        let page = std::mem::replace(&mut self.page, empty_page(end));
        self.pages.push(page);
    }

    fn take_gap(&mut self) {
        self.y += self.pending_gap();
        self.gap = 0.0;
    }

    fn mark(&mut self, start: usize, end: usize) {
        if self.page.runs.is_empty() && self.page.images.is_empty() {
            self.page.start = start;
        }
        self.page.end = self.page.end.max(end);
    }

    fn place_line(&mut self, line: Line) {
        self.y += line.space_before;
        self.mark(line.start, line.end);
        let top = self.content.y + self.y;
        let baseline = top + line.baseline;
        let left = self.column_x();
        self.page.lines.push(PageLine {
            start: line.start,
            end: line.end,
            top,
            bottom: top + line.height,
            baseline,
            ascent: line.ascent,
            descent: line.descent,
            carets: line.carets.iter().map(|x| left + x).collect(),
        });
        self.page
            .images
            .extend(line.images.into_iter().map(|mut image| {
                image.rect.x += left;
                image.rect.y += top;
                image
            }));
        for glyph in line.glyphs {
            let placed = Glyph {
                id: glyph.id,
                x: left + glyph.x,
                y: baseline,
                offset: glyph.offset,
            };
            match self.page.runs.last_mut() {
                Some(run)
                    if run.font == glyph.font && run.size == line.size && run.ink == line.ink =>
                {
                    run.glyphs.push(placed);
                }
                _ => self.page.runs.push(GlyphRun {
                    font: glyph.font,
                    size: line.size,
                    ink: line.ink,
                    glyphs: vec![placed],
                }),
            }
        }
        self.y += line.height;
    }

    /// 段落可以跨页，页底至少留 `ORPHANS` 行。页顶不足 `WIDOWS` 行时从页底挪几行下去，
    /// 但不让页底因此少于 `ORPHANS` 行，挪不动就留着寡行。这是 WebKit 的做法
    /// （RenderBlockFlow 处理 widows 时 `numLinesAvailable <= 0` 就放弃），Apple 图书按它分页：
    /// 三行的段落遇到页底只剩两行时拆成 2+1，而不是整段推到下一页。
    fn place_paragraph(&mut self, lines: Vec<Line>) {
        let mut lines = lines.into_iter().peekable();
        let mut remaining = lines.len();
        while let Some(line) = lines.peek() {
            let line_height = line.total_height();
            let fit = (self.room() / line_height + 0.001).floor().max(0.0) as usize;
            let take = if fit >= remaining {
                remaining
            } else if fit >= ORPHANS {
                let widow_shortfall = WIDOWS.saturating_sub(remaining - fit);
                fit - widow_shortfall.min(fit - ORPHANS)
            } else if self.is_empty() {
                fit.max(1)
            } else {
                self.break_page();
                continue;
            };
            self.take_gap();
            for line in lines.by_ref().take(take) {
                self.place_line(line);
            }
            remaining -= take;
            if remaining > 0 {
                self.break_page();
            }
        }
    }

    /// 标题不跨页，并且要和后面至少 `keep_with_next` 高的正文留在同一页。
    /// 上边距和前一块的下边距折叠，在页顶也保留：章首是强制分页，按 CSS 分页规则不截断边距。
    fn place_heading(&mut self, lines: Vec<Line>, space_before: f32, keep_with_next: f32) {
        let height: f32 = lines.iter().map(Line::total_height).sum();
        let room = self.content.height - self.y - self.pending_gap().max(space_before);
        if !self.is_empty() && room < height + keep_with_next {
            self.break_page();
        }
        self.y += self.pending_gap().max(space_before);
        self.gap = 0.0;
        for line in lines {
            self.place_line(line);
        }
    }

    fn place_figure(
        &mut self,
        href: &str,
        offset: usize,
        width: f32,
        height: f32,
        caption: Vec<Line>,
        bottom_margin: f32,
    ) {
        let caption_height: f32 = caption.iter().map(Line::total_height).sum();
        if !self.is_empty() && self.room() < height + caption_height + bottom_margin {
            self.break_page();
        }
        self.take_gap();
        self.mark(offset, offset + 1);
        self.page.images.push(PageImage {
            href: href.to_string(),
            rect: Rect {
                x: self.column_x() + (self.column_width - width) / 2.0,
                y: self.content.y + self.y,
                width,
                height,
            },
        });
        self.y += height;
        for line in caption {
            self.place_line(line);
        }
    }

    fn finish(mut self) -> Vec<Page> {
        let placed = !self.page.runs.is_empty() || !self.page.images.is_empty() || self.y > 0.0;
        if placed || self.pages.is_empty() {
            self.pages.push(self.page);
        }
        self.pages
    }
}
