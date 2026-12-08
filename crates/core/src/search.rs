use std::ops::Range;

use crate::flow::{Block, BlockKind, INLINE_IMAGE};

/// 一处命中。`start..end` 是章内字符偏移，和 `Page`、`Locator` 同一套；
/// `sentence` 是命中所在的那一句，`hit` 是命中在句中的字节范围，列表里加粗这一段。
#[derive(Clone, Debug, PartialEq)]
pub struct Hit {
    pub start: usize,
    pub end: usize,
    pub sentence: String,
    pub hit: Range<usize>,
}

/// 在一章里找 `query`，按书中顺序返回，彼此不重叠。不分大小写；命中不跨块，和 Apple 图书一样，
/// 一段里的两处命中各算一条。
pub fn search_chapter(blocks: &[Block], query: &str) -> Vec<Hit> {
    let query: Vec<char> = query.trim().chars().map(fold).collect();
    if query.is_empty() {
        return Vec::new();
    }
    let mut hits = Vec::new();
    for block in blocks {
        let mut text: Vec<char> = match &block.kind {
            BlockKind::Heading { number, title, .. } => number
                .iter()
                .flat_map(|number| number.chars())
                .chain(title.chars())
                .collect(),
            BlockKind::Paragraph { text, .. } => text.chars().collect(),
            BlockKind::Image { caption, .. } => std::iter::once(INLINE_IMAGE)
                .chain(caption.iter().flat_map(|caption| caption.chars()))
                .collect(),
        };
        for image in block.inline_images.iter().rev() {
            text.remove(image.offset - block.offset);
        }
        let source_offset = |index: usize| {
            let mut offset = block.offset + index;
            for image in &block.inline_images {
                if image.offset > offset {
                    break;
                }
                offset += 1;
            }
            offset
        };
        let mut at = 0;
        while at + query.len() <= text.len() {
            let matched = text[at..at + query.len()]
                .iter()
                .zip(&query)
                .all(|(&c, &q)| fold(c) == q);
            if !matched {
                at += 1;
                continue;
            }
            let end = at + query.len();
            let (from, to) = sentence_around(&text, at, end);
            let before: String = text[from..at].iter().collect();
            let found: String = text[at..end].iter().collect();
            let after: String = text[end..to].iter().collect();
            hits.push(Hit {
                start: source_offset(at),
                end: source_offset(end - 1) + 1,
                hit: before.len()..before.len() + found.len(),
                sentence: before + &found + &after,
            });
            at = end;
        }
    }
    hits
}

fn fold(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// 命中所在的句子，量自录屏第 44–47 秒的结果列表：从上一个句末标点（连同紧跟的后引号）之后起，
/// 到命中之后的第一个句末标点止，连着的几个标点和紧跟的后引号一起带上；段首段尾和段内换行也是边界。
/// 所以“「你这个白痴！已经凉掉的东西……」”显示成“「你这个白痴！”。
fn sentence_around(text: &[char], start: usize, end: usize) -> (usize, usize) {
    let ends_sentence = |c: char| matches!(c, '。' | '！' | '？' | '!' | '?' | '\n');
    let closes = |c: char| matches!(c, '」' | '』' | '”' | '’' | '）' | ')' | '"');
    let mut from = text[..start]
        .iter()
        .rposition(|&c| ends_sentence(c))
        .map_or(0, |terminator| terminator + 1);
    while from < start && closes(text[from]) {
        from += 1;
    }
    let mut to = text[end..]
        .iter()
        .position(|&c| ends_sentence(c))
        .map_or(text.len(), |terminator| end + terminator);
    while to < text.len() && text[to] != '\n' && (ends_sentence(text[to]) || closes(text[to])) {
        to += 1;
    }
    (from, to)
}
