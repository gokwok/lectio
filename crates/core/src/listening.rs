use std::ops::Range;
use std::time::Duration;

use serde::Deserialize;
use unicode_segmentation::UnicodeSegmentation;

use crate::dubbing::{self, Failure};
use crate::flow::{Block, Locator};
use crate::selection::Selection;

#[derive(Debug)]
pub struct Passage {
    pub next: Locator,
    text: String,
    offsets: Vec<Option<usize>>,
    sentences: Vec<Sentence>,
}

#[derive(Debug)]
struct Sentence {
    characters: Range<usize>,
    selection: Selection,
}

pub fn passage(start: Locator, blocks: &[Block], first: bool) -> Option<Passage> {
    const MAX_CHARACTERS: usize = 240;
    let limit = MAX_CHARACTERS + 1;
    let mut text = String::new();
    let mut offsets = Vec::with_capacity(limit);
    let remainder = Selection::new(start.spine_index, start.char_offset..usize::MAX)?;
    for (mut offset, mut piece) in remainder.piece_iter(blocks) {
        if text.is_empty() {
            let trimmed = piece.trim_start();
            offset += piece[..piece.len() - trimmed.len()].chars().count();
            piece = trimmed;
        }
        if piece.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push('\n');
            offsets.push(None);
        }
        for (index, character) in piece.chars().take(limit - offsets.len()).enumerate() {
            text.push(character);
            offsets.push(Some(offset + index));
        }
        if offsets.len() == limit {
            break;
        }
    }

    let capped = offsets.len() > MAX_CHARACTERS;
    let cap = text
        .char_indices()
        .nth(MAX_CHARACTERS)
        .map_or(text.len(), |(byte, _)| byte);
    let complete = text
        .split_sentence_bound_indices()
        .filter_map(|(start, sentence)| {
            let end = start + sentence.trim_end().len();
            (end > start
                && end <= cap
                && (!capped || start + sentence.len() < text.len() || text.ends_with('\n')))
            .then_some(end)
        })
        .take(if first { 2 } else { 4 })
        .last();
    let cut = complete.unwrap_or_else(|| {
        let graphemes: Vec<usize> = text
            .grapheme_indices(true)
            .map(|(byte, _)| byte)
            .skip(1)
            .take_while(|&byte| byte <= cap)
            .collect();
        text.split_word_bound_indices()
            .map(|(byte, _)| byte)
            .skip(1)
            .take_while(|&byte| byte <= cap)
            .filter(|byte| graphemes.binary_search(byte).is_ok())
            .last()
            .or_else(|| graphemes.last().copied())
            // 单个字素超出硬上限时，按字符切开才能继续。
            .unwrap_or(cap)
    });
    text.truncate(text[..cut].trim_end().len());
    offsets.truncate(text.chars().count());
    let last = offsets.last().copied().flatten()?;
    let sentences = text
        .split_sentence_bound_indices()
        .filter_map(|(byte, sentence)| {
            let trimmed = sentence.trim();
            let first_byte = byte + sentence.len() - sentence.trim_start().len();
            let first = text[..first_byte].chars().count();
            let end = first + trimmed.chars().count();
            let source = &offsets[first..end];
            let from = source.iter().flatten().next()?;
            let to = source.iter().flatten().next_back()?;
            Some(Sentence {
                characters: first..end,
                selection: Selection::new(start.spine_index, *from..*to + 1)?,
            })
        })
        .collect();
    Some(Passage {
        next: Locator {
            spine_index: start.spine_index,
            char_offset: last + 1,
        },
        text,
        offsets,
        sentences,
    })
}

#[derive(Debug)]
pub struct SpokenPassage {
    pub audio: Vec<u8>,
    pub timeline: Timeline,
}

#[derive(Debug)]
pub struct Timeline {
    characters: Vec<TimedCharacter>,
}

#[derive(Debug)]
struct TimedCharacter {
    start: f64,
    source: (Locator, Selection),
}

impl Timeline {
    pub fn at(&self, seconds: f64) -> Option<(Locator, Selection)> {
        if !seconds.is_finite() {
            return None;
        }
        let index = self
            .characters
            .partition_point(|character| character.start <= seconds)
            .checked_sub(1)?;
        Some(self.characters[index].source)
    }

    pub fn first(&self) -> Option<(Locator, Selection)> {
        self.characters.first().map(|character| character.source)
    }

    pub fn last(&self) -> Option<(Locator, Selection)> {
        self.characters.last().map(|character| character.source)
    }
}

pub fn speak(
    key: &str,
    voice_id: &str,
    model: &str,
    passage: Passage,
) -> Result<SpokenPassage, Failure> {
    let (status, reply) = dubbing::request_speech(
        key,
        voice_id,
        model,
        &passage.text,
        Duration::from_secs(25),
        2 * 1024 * 1024,
    )?;
    parse_speech(status, &reply, passage)
}

fn parse_speech(status: u16, body: &[u8], passage: Passage) -> Result<SpokenPassage, Failure> {
    #[derive(Deserialize)]
    struct Alignment {
        characters: Vec<char>,
        character_start_times_seconds: Vec<f64>,
        character_end_times_seconds: Vec<f64>,
    }

    let (audio, mut reply) = dubbing::speech_reply(status, body)?;
    let alignment = reply.get_mut("alignment").ok_or(Failure::Malformed)?;
    let Alignment {
        characters,
        character_start_times_seconds: starts,
        character_end_times_seconds: ends,
    } = serde_json::from_value(alignment.take()).map_err(|_| Failure::Malformed)?;
    if !characters.into_iter().eq(passage.text.chars())
        || starts.len() != passage.offsets.len()
        || ends.len() != passage.offsets.len()
        || !starts.is_sorted()
        || !ends.is_sorted()
        || starts.iter().zip(&ends).any(|(&start, &end)| {
            !start.is_finite() || !end.is_finite() || start < 0.0 || end < start
        })
        || ends
            .last()
            .zip(starts.first())
            .is_none_or(|(end, start)| end <= start)
    {
        return Err(Failure::Malformed);
    }

    let mut characters = Vec::with_capacity(starts.len());
    for sentence in passage.sentences {
        for index in sentence.characters {
            if let Some(char_offset) = passage.offsets[index] {
                characters.push(TimedCharacter {
                    start: starts[index],
                    source: (
                        Locator {
                            spine_index: sentence.selection.spine_index(),
                            char_offset,
                        },
                        sentence.selection,
                    ),
                });
            }
        }
    }
    Ok(SpokenPassage {
        audio,
        timeline: Timeline { characters },
    })
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use serde_json::{Value, json};

    use super::*;
    use crate::epub::Epub;
    use crate::flow::load_chapter;
    use crate::search::search_chapter;

    fn book() -> Epub {
        Epub::open(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/listening.epub"))
            .unwrap()
    }

    fn locator(spine_index: usize, char_offset: usize) -> Locator {
        Locator {
            spine_index,
            char_offset,
        }
    }

    #[test]
    fn listen_from_a_search_hit_through_a_caption() {
        let mut book = book();
        let cover = load_chapter(&mut book, 0).unwrap();
        assert!(passage(locator(0, 0), &cover, true).is_none());
        let blocks = load_chapter(&mut book, 1).unwrap();
        let hits = search_chapter(&blocks, "3.14");
        assert_eq!(hits.len(), 1);
        let start = locator(1, hits[0].start);
        let text = passage(start, &blocks, true).unwrap();
        assert_eq!(text.text, "3.14，Cafe\u{301}好。\n圖注。");
        assert_eq!(text.next, locator(1, 22));
        let next = passage(text.next, &blocks, false).unwrap();
        assert_eq!(next.text, "After “high tide.” Next dawn.");
        assert!(passage(next.next, &blocks, false).is_none());

        let body = include_bytes!("../../../fixtures/dubbing/listening.json");
        let spoken = parse_speech(200, body, text).unwrap();
        assert!(spoken.audio.starts_with(b"ID3"));
        let first_sentence = Selection::new(1, 6..18).unwrap();
        let caption = Selection::new(1, 19..22).unwrap();
        assert_eq!(spoken.timeline.at(0.0), None);
        assert_eq!(
            spoken.timeline.first(),
            Some((locator(1, 6), first_sentence))
        );
        assert_eq!(
            spoken.timeline.at(0.65),
            Some((locator(1, 11), first_sentence))
        );
        assert_eq!(
            spoken.timeline.at(1.05),
            Some((locator(1, 15), first_sentence))
        );
        assert_eq!(
            spoken.timeline.at(1.35),
            Some((locator(1, 17), first_sentence))
        );
        assert_eq!(spoken.timeline.at(1.45), Some((locator(1, 19), caption)));
        assert_eq!(spoken.timeline.last(), Some((locator(1, 21), caption)));

        let valid: Value = serde_json::from_slice(body).unwrap();
        for (pointer, invalid) in [
            ("/alignment", Value::Null),
            ("/alignment/characters/1", json!("。")),
            ("/alignment/characters/8", json!("e\u{301}")),
            (
                "/alignment/character_start_times_seconds",
                json!([0, 0.1, 0.2]),
            ),
            ("/alignment/character_start_times_seconds/1", json!(0)),
            ("/alignment/character_start_times_seconds/0", json!(-0.1)),
            ("/alignment/character_start_times_seconds/1", json!(0.31)),
            ("/alignment/character_end_times_seconds/2", json!(0.28)),
            ("/alignment/character_end_times_seconds/0", Value::Null),
        ] {
            let mut reply = valid.clone();
            *reply.pointer_mut(pointer).unwrap() = invalid;
            let body = serde_json::to_vec(&reply).unwrap();
            let text = passage(start, &blocks, true).unwrap();
            assert_eq!(
                parse_speech(200, &body, text).unwrap_err(),
                Failure::Malformed,
                "{pointer}"
            );
        }
    }

    #[test]
    fn resume_a_capped_sentence_at_the_next_grapheme() {
        let mut book = book();
        let blocks = load_chapter(&mut book, 2).unwrap();
        let first = passage(locator(2, 0), &blocks, true).unwrap();
        assert_eq!(first.text, "a".repeat(239));
        assert_eq!(first.next, locator(2, 239));
        let next = passage(first.next, &blocks, false).unwrap();
        assert_eq!(next.text, "e\u{301}bbbbbbbbbbb。");
        assert_eq!(next.next, locator(2, 253));
        assert!(passage(next.next, &blocks, false).is_none());
    }
}
