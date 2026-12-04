use unicode_linebreak::{BreakOpportunity, linebreaks};

use crate::flow::{Block, BlockKind};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

/// 分页的全部输入。长度单位是 pt；`line_height`、`paragraph_spacing` 是正文字号的倍数。
/// 字体 id 是 app 的句柄，排版时原样交回 `shape`。
#[derive(Clone, Copy, Debug)]
pub struct PageSpec {
    pub content: Rect,
    pub font_size: f32,
    pub line_height: f32,
    pub paragraph_spacing: f32,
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
pub struct Page {
    pub start: usize,
    pub end: usize,
    pub runs: Vec<GlyphRun>,
    pub images: Vec<PageImage>,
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

pub fn layout_chapter(
    blocks: &[Block],
    spec: &PageSpec,
    shape: &mut dyn FnMut(&str, usize, f32) -> Shaped,
) -> Vec<Page> {
    let em = spec.font_size;
    let width = spec.content.width;
    let mut pager = Pager {
        content: spec.content,
        pages: Vec::new(),
        page: empty_page(0),
        y: 0.0,
        gap: 0.0,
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
            } => {
                let style = TextStyle {
                    font: spec.body_font,
                    size: em,
                    line_height: em * spec.line_height,
                    ink: grey.map_or(Ink::Text, Ink::Grey),
                    align: if *centered {
                        Align::Center
                    } else {
                        Align::Justify
                    },
                    indent: !centered,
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
                        indent: false,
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
                    indent: false,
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
                        indent: false,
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

struct TextStyle {
    font: usize,
    size: f32,
    line_height: f32,
    ink: Ink,
    align: Align,
    indent: bool,
}

/// 一行排好的字。`x` 相对正文区左缘，`baseline` 相对行框顶部。
struct Line {
    space_before: f32,
    height: f32,
    baseline: f32,
    size: f32,
    ink: Ink,
    start: usize,
    end: usize,
    glyphs: Vec<LineGlyph>,
}

struct LineGlyph {
    font: usize,
    id: u32,
    x: f32,
    offset: usize,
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
        set_segment(segment, segment_offset, style, width, shape, &mut lines);
        segment_offset += char_count + 1;
    }
    lines
}

fn set_segment(
    text: &str,
    offset: usize,
    style: &TextStyle,
    width: f32,
    shape: &mut dyn FnMut(&str, usize, f32) -> Shaped,
    lines: &mut Vec<Line>,
) {
    let shaped = shape(text, style.font, style.size);
    let baseline = (style.line_height - (shaped.ascent + shaped.descent)) / 2.0 + shaped.ascent;
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let char_count = chars.len();
    if char_count == 0 {
        lines.push(Line {
            space_before: 0.0,
            height: style.line_height,
            baseline,
            size: style.size,
            ink: style.ink,
            start: offset,
            end: offset,
            glyphs: Vec::new(),
        });
        return;
    }
    let char_of_byte = |byte: usize| chars.partition_point(|&(b, _)| b < byte);

    // 每个字符起点的 x；连字内部的字符取连字之后的位置，所以不会从连字中间断开后量错宽度。
    let mut char_x = vec![f32::NAN; char_count + 1];
    char_x[char_count] = shaped.width;
    for glyph in &shaped.glyphs {
        let index = char_of_byte(glyph.byte);
        if index < char_count && (char_x[index].is_nan() || glyph.x < char_x[index]) {
            char_x[index] = glyph.x;
        }
    }
    for index in (0..char_count).rev() {
        if char_x[index].is_nan() {
            char_x[index] = char_x[index + 1];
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
        .collect();
    let trim_end = |mut end: usize, start: usize| {
        while end > start && chars[end - 1].1 == ' ' {
            end -= 1;
        }
        end
    };

    let mut start = 0;
    let mut next_break = 0;
    while start < char_count {
        let first = start == 0;
        let indent = if first && style.indent {
            INDENT_EMS * style.size
        } else {
            0.0
        };
        let available = width - indent;
        let fits = |end: usize| char_x[trim_end(end, start)] - char_x[start] <= available + 0.01;

        while next_break < breaks.len() && breaks[next_break] <= start {
            next_break += 1;
        }
        let mut end = None;
        let mut candidate = next_break;
        while candidate < breaks.len() && fits(breaks[candidate]) {
            end = Some(breaks[candidate]);
            candidate += 1;
        }
        // 一个断不开的片段比整行还宽（长单词、长串数字）：在能放下的最后一个字符后硬断。
        let end = end.unwrap_or_else(|| {
            let mut end = start + 1;
            while end < char_count && fits(end + 1) {
                end += 1;
            }
            end
        });
        let last = end == char_count;
        let visible_end = trim_end(end, start);
        let natural = char_x[visible_end] - char_x[start];

        let in_line: Vec<usize> = (0..shaped.glyphs.len())
            .filter(|&g| glyph_chars[g] >= start && glyph_chars[g] < visible_end)
            .collect();
        // 两端对齐：余量平均分到字间；拉丁字母、数字之间不加，免得单词被拉散。
        // 缩进的两个全角位也参与分配，量自 Apple 图书（t008 首行缩进约 2.1em）。
        let stretchable = |g: usize| {
            let previous = chars[glyph_chars[g].saturating_sub(1)].1;
            let current = chars[glyph_chars[g]].1;
            !(previous.is_ascii_alphanumeric() && current.is_ascii_alphanumeric())
        };
        let indent_slots = if indent > 0.0 { INDENT_EMS } else { 0.0 };
        let gaps =
            in_line.iter().skip(1).filter(|&&g| stretchable(g)).count() as f32 + indent_slots;
        let (shift, extra) = match style.align {
            Align::Justify if !last && gaps > 0.0 => (0.0, (available - natural) / gaps),
            Align::Center => ((available - natural) / 2.0, 0.0),
            Align::Justify | Align::Start => (0.0, 0.0),
        };

        let mut glyphs = Vec::with_capacity(in_line.len());
        let mut slots = indent_slots;
        for (position, &g) in in_line.iter().enumerate() {
            if position > 0 && stretchable(g) {
                slots += 1.0;
            }
            let glyph = &shaped.glyphs[g];
            glyphs.push(LineGlyph {
                font: glyph.font,
                id: glyph.id,
                x: indent + shift + glyph.x - char_x[start] + extra * slots,
                offset: offset + glyph_chars[g],
            });
        }
        lines.push(Line {
            space_before: 0.0,
            height: style.line_height,
            baseline,
            size: style.size,
            ink: style.ink,
            start: offset + start,
            end: offset + end,
            glyphs,
        });
        start = end;
    }
}

fn empty_page(offset: usize) -> Page {
    Page {
        start: offset,
        end: offset,
        runs: Vec::new(),
        images: Vec::new(),
    }
}

/// 往页面上一行行地放内容。`gap` 是待定的块间距，相邻边距取较大的一个；分页之后的页顶不留块间距。
struct Pager {
    content: Rect,
    pages: Vec<Page>,
    page: Page,
    y: f32,
    gap: f32,
}

impl Pager {
    fn is_empty(&self) -> bool {
        self.page.runs.is_empty() && self.page.images.is_empty() && self.y == 0.0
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

    fn break_page(&mut self) {
        let end = self.page.end;
        let page = std::mem::replace(&mut self.page, empty_page(end));
        self.pages.push(page);
        self.y = 0.0;
        self.gap = 0.0;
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
        let baseline = self.content.y + self.y + line.baseline;
        for glyph in line.glyphs {
            let placed = Glyph {
                id: glyph.id,
                x: self.content.x + glyph.x,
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
                x: self.content.x + (self.content.width - width) / 2.0,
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
        if !self.is_empty() || self.pages.is_empty() {
            self.pages.push(self.page);
        }
        self.pages
    }
}
