use std::ops::Range;

use objc2_core_foundation::{
    CFIndex, CFLocale, CFRange, CFString, CFStringTokenizer, kCFStringTokenizerUnitWordBoundary,
};

use crate::flow::{Block, BlockKind, INLINE_IMAGE, Locator};

/// 一章内的半开字符区间，使用与 `Locator` 和 `Page` 相同的偏移。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Selection {
    spine_index: usize,
    start: usize,
    end: usize,
}

impl Selection {
    pub fn new(spine_index: usize, range: Range<usize>) -> Option<Self> {
        (range.start <= range.end).then_some(Self {
            spine_index,
            start: range.start,
            end: range.end,
        })
    }

    pub fn spine_index(self) -> usize {
        self.spine_index
    }

    pub fn range(self) -> Range<usize> {
        self.start..self.end
    }

    pub fn start_locator(self) -> Locator {
        Locator {
            spine_index: self.spine_index,
            char_offset: self.start,
        }
    }

    pub fn end_locator(self) -> Locator {
        Locator {
            spine_index: self.spine_index,
            char_offset: self.end,
        }
    }

    pub fn extend(fixed: Locator, dragged: usize) -> Self {
        Self {
            spine_index: fixed.spine_index,
            start: fixed.char_offset.min(dragged),
            end: fixed.char_offset.max(dragged),
        }
    }

    pub fn text(self, blocks: &[Block]) -> String {
        let pieces: Vec<&str> = self
            .pieces(blocks)
            .into_iter()
            .map(|(_, text)| text)
            .collect();
        pieces.join("\n").replace(INLINE_IMAGE, "")
    }

    /// 选区落在各段文字里的几截，每截带着它第一个字的章内偏移。`text` 用换行把它们接起来，
    /// 换行不占偏移，所以要把选中文字里的位置换回章内偏移时用这个。
    pub fn pieces(self, blocks: &[Block]) -> Vec<(usize, &str)> {
        self.piece_iter(blocks).collect()
    }

    pub(crate) fn piece_iter(self, blocks: &[Block]) -> impl Iterator<Item = (usize, &str)> {
        let first = blocks
            .partition_point(|block| block.offset <= self.start)
            .saturating_sub(1);
        blocks[first..]
            .iter()
            .take_while(move |block| self.start < self.end && block.offset < self.end)
            .flat_map(|block| text_segments(block).into_iter().flatten())
            .take_while(move |(offset, _)| *offset < self.end)
            .filter_map(move |(offset, text)| {
                let start = self.start.saturating_sub(offset);
                let end = self.end - offset;
                let mut indices = text.char_indices();
                let (start_byte, _) = indices.nth(start)?;
                let end_byte = if end >= text.len() {
                    text.len()
                } else {
                    indices
                        .nth(end - start - 1)
                        .map_or(text.len(), |(byte, _)| byte)
                };
                Some((offset + start, &text[start_byte..end_byte]))
            })
    }
}

pub fn word_at(blocks: &[Block], at: Locator) -> Option<Selection> {
    let last = blocks.last()?;
    let chapter_end = last.offset + last.char_len();
    if at.char_offset > chapter_end {
        return None;
    }
    // 页面的章末插入点落在最后一个字符之后。
    let target = at.char_offset.min(chapter_end.checked_sub(1)?);
    let index = blocks
        .partition_point(|block| block.offset <= target)
        .checked_sub(1)?;
    let (offset, text) = text_segments(&blocks[index])
        .into_iter()
        .flatten()
        .take_while(|&(offset, _)| offset <= target)
        .last()?;
    let range = word_range(text, target - offset)?;
    Selection::new(at.spine_index, offset + range.start..offset + range.end)
}

/// 第一次分词要载入中文词典（模拟器上 3–10ms）。开书后在后台线程先分一次，第一次长按就不用等。
pub fn warm_word_breaks() {
    word_range("分词", 0);
}

fn word_range(text: &str, target: usize) -> Option<Range<usize>> {
    let chars: Vec<char> = text.chars().collect();
    chars.get(target)?;

    let mut utf16_offsets = Vec::with_capacity(chars.len() + 1);
    let mut utf16_offset: CFIndex = 0;
    for c in &chars {
        utf16_offsets.push(utf16_offset);
        utf16_offset += c.len_utf16() as CFIndex;
    }
    utf16_offsets.push(utf16_offset);

    let string = CFString::from_str(text);
    let locale_id = CFString::from_static_str("zh-Hans");
    let locale = CFLocale::new(None, Some(&locale_id))?;
    // SAFETY: 字符串和区域设置有效，范围是整个字符串，None 使用系统分配器。
    let tokenizer = unsafe {
        CFStringTokenizer::new(
            None,
            Some(&string),
            CFRange {
                location: 0,
                length: string.length(),
            },
            kCFStringTokenizerUnitWordBoundary,
            Some(&locale),
        )
    }?;

    let token_at = |index: usize| {
        if tokenizer
            .go_to_token_at_index(utf16_offsets[index])
            .is_empty()
        {
            return None;
        }
        let range = tokenizer.current_token_range();
        let start = utf16_offsets.binary_search(&range.location).ok()?;
        let end = utf16_offsets
            .binary_search(&range.location.checked_add(range.length)?)
            .ok()?;
        let range = start..end;
        range.contains(&index).then_some(range)
    };
    let current = token_at(target);
    if current
        .as_ref()
        .is_some_and(|range| chars[range.clone()].iter().any(|c| c.is_alphanumeric()))
    {
        return current;
    }

    // 标点或空白就近取词，等距取前一个；整段无词时才取最近的可见符号。
    let nearest = |matches: fn(char) -> bool| {
        let before = chars[..target].iter().rposition(|&c| matches(c));
        let after = chars[target..]
            .iter()
            .position(|&c| matches(c))
            .map(|index| target + index);
        before
            .into_iter()
            .chain(after)
            .min_by_key(|&index| index.abs_diff(target))
    };
    token_at(nearest(char::is_alphanumeric).or_else(|| nearest(|c| !c.is_whitespace()))?)
}

fn text_segments(block: &Block) -> [Option<(usize, &str)>; 2] {
    match &block.kind {
        BlockKind::Heading { number, title, .. } => {
            let number = number.as_deref();
            let title_offset = block.offset + number.map_or(0, |text| text.chars().count());
            [
                number.map(|text| (block.offset, text)),
                Some((title_offset, title)),
            ]
        }
        BlockKind::Paragraph { text, .. } => [Some((block.offset, text)), None],
        BlockKind::Image { caption, .. } => [
            caption.as_deref().map(|text| (block.offset + 1, text)),
            None,
        ],
    }
}
