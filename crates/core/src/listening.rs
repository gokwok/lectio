use std::ops::Range;
use std::time::Duration;

use serde::Deserialize;
use unicode_segmentation::UnicodeSegmentation;

use crate::dubbing::{self, Failure};
use crate::flow::{Block, INLINE_IMAGE, Locator};
use crate::selection::Selection;

#[derive(Debug)]
pub struct Passage {
    pub next: Locator,
    text: String,
    offsets: Vec<Option<usize>>,
    sentences: Vec<Sentence>,
}

impl Passage {
    fn dubbing_passage(&self) -> dubbing::Passage {
        let mut bytes: Vec<_> = self.text.char_indices().map(|(byte, _)| byte).collect();
        bytes.push(self.text.len());
        dubbing::Passage {
            text: self.text.clone(),
            sentences: self
                .sentences
                .iter()
                .map(|sentence| bytes[sentence.characters.start]..bytes[sentence.characters.end])
                .collect(),
            anchors: self
                .sentences
                .iter()
                .map(|sentence| sentence.selection.range())
                .collect(),
        }
    }

    pub fn script_request(&self, blocks: &[Block], title: &str, voice: &str) -> Option<String> {
        let first = self.sentences.first()?;
        let range = first.selection.range().start..self.next.char_offset;
        let selection = Selection::new(self.next.spine_index, range)?;
        let (before, after) = dubbing::surroundings(selection, blocks);
        Some(dubbing::script_request(
            &self.dubbing_passage(),
            title,
            voice,
            &before,
            &after,
        ))
    }

    pub fn render_script(&self, reply: &str) -> Option<String> {
        let passage = self.dubbing_passage();
        let mut lines = dubbing::script_lines(reply, &passage).ok()?;
        for (line, sentence) in lines.iter_mut().zip(&passage.sentences) {
            let original = &passage.text[sentence.clone()];
            let spoken: String = dubbing::untagged(line)
                .map(|(_, character)| character)
                .collect();
            if !spoken_content(original).eq(spoken_content(&spoken)) {
                *line = original.to_owned();
            }
        }
        let spoken = dubbing::join(&passage, &lines);
        (spoken != self.text
            && self.text.chars().any(char::is_alphanumeric)
            && same_words(
                self.text.chars(),
                dubbing::untagged(&spoken).map(|(_, c)| c),
            ))
        .then_some(spoken)
    }
}

fn spoken_content(text: &str) -> impl Iterator<Item = char> + '_ {
    text.chars()
        .filter(|c| {
            !c.is_whitespace()
                && !matches!(
                    c,
                    '.' | ','
                        | '!'
                        | '?'
                        | ':'
                        | ';'
                        | '\''
                        | '"'
                        | '-'
                        | '…'
                        | '—'
                        | '。'
                        | '，'
                        | '、'
                        | '！'
                        | '？'
                        | '：'
                        | '；'
                        | '“'
                        | '”'
                        | '‘'
                        | '’'
                        | '「'
                        | '」'
                        | '『'
                        | '』'
                )
        })
        .map(|c| c.to_ascii_lowercase())
}

fn same_words(left: impl Iterator<Item = char>, right: impl Iterator<Item = char>) -> bool {
    left.filter(|c| c.is_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .eq(right
            .filter(|c| c.is_alphanumeric())
            .map(|c| c.to_ascii_lowercase()))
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
            let trimmed =
                piece.trim_start_matches(|c: char| c.is_whitespace() || c == INLINE_IMAGE);
            offset += piece[..piece.len() - trimmed.len()].chars().count();
            piece = trimmed;
        }
        if !piece
            .chars()
            .any(|c| !c.is_whitespace() && c != INLINE_IMAGE)
        {
            continue;
        }
        if !text.is_empty() {
            text.push('\n');
            offsets.push(None);
        }
        for (index, character) in piece
            .chars()
            .enumerate()
            .filter(|&(_, character)| character != INLINE_IMAGE)
            .take(limit - offsets.len())
        {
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
    performed: Option<&str>,
) -> Result<SpokenPassage, Failure> {
    let (status, reply) = dubbing::request_speech(
        key,
        voice_id,
        model,
        performed.unwrap_or(&passage.text),
        Duration::from_secs(25),
        2 * 1024 * 1024,
    )?;
    parse_speech(status, &reply, passage, performed.is_some())
}

fn parse_speech(
    status: u16,
    body: &[u8],
    passage: Passage,
    performed: bool,
) -> Result<SpokenPassage, Failure> {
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
    if starts.len() != characters.len()
        || ends.len() != characters.len()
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

    let mut times = if performed {
        let echoed: String = characters.into_iter().collect();
        let words: Vec<_> = dubbing::untagged(&echoed)
            .filter(|(_, c)| c.is_alphanumeric())
            .collect();
        if !same_words(passage.text.chars(), words.iter().map(|&(_, c)| c)) {
            return Err(Failure::Malformed);
        }
        words
            .into_iter()
            .map(|(index, _)| starts[index])
            .collect::<Vec<_>>()
            .into_iter()
    } else {
        if !characters.into_iter().eq(passage.text.chars()) {
            return Err(Failure::Malformed);
        }
        starts.into_iter()
    };
    let mut located = Vec::with_capacity(times.len());
    let mut original = passage
        .text
        .chars()
        .enumerate()
        .filter(|&(_, character)| !performed || character.is_alphanumeric())
        .peekable();
    for sentence in passage.sentences {
        while let Some((index, _)) = original.next_if(|(index, _)| *index < sentence.characters.end)
        {
            let start = times.next().ok_or(Failure::Malformed)?;
            if index >= sentence.characters.start
                && let Some(char_offset) = passage.offsets[index]
            {
                located.push(TimedCharacter {
                    start,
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
        timeline: Timeline {
            characters: located,
        },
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
        let spoken = parse_speech(200, body, text, false).unwrap();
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
                parse_speech(200, &body, text, false).unwrap_err(),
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

    #[test]
    fn follow_a_directed_passage_with_or_without_echoed_tags() {
        let blocks = load_chapter(&mut book(), 1).unwrap();
        let start = locator(1, search_chapter(&blocks, "3.14")[0].start);
        let text = passage(start, &blocks, true).unwrap();
        let request: Value = serde_json::from_str(
            &text
                .script_request(&blocks, "The Tide Chart", "Narrator")
                .unwrap(),
        )
        .unwrap();
        assert!(request["before"].as_str().unwrap().contains("前言"));
        assert!(request["after"].as_str().unwrap().contains("high tide"));
        assert_eq!(request["lines"][0]["text"], "3.14，Cafe\u{301}好。");
        let script = json!({ "lines": [
            { "n": 1, "text": "[tense] 3.14，Cafe\u{301}好！" },
            { "n": 2, "text": "[hushed] 圖注。" }
        ]});
        let rendered = text.render_script(&script.to_string()).unwrap();
        assert_eq!(rendered, "[tense] 3.14，Cafe\u{301}好！\n[hushed] 圖注。");
        let dropped_word = json!({ "lines": [{ "n": 1, "text": "[tense] 3.14" }] });
        assert!(text.render_script(&dropped_word.to_string()).is_none());

        let fixture: Value =
            serde_json::from_slice(include_bytes!("../../../fixtures/dubbing/listening.json"))
                .unwrap();
        for alignment in [rendered.as_str(), "3.14，Cafe\u{301}好！\n圖注。"] {
            let mut reply = fixture.clone();
            let n = alignment.chars().count();
            reply["alignment"] = json!({
                "characters": alignment.chars().collect::<Vec<_>>(),
                "character_start_times_seconds": (0..n).map(|i| i as f64 / 100.0).collect::<Vec<_>>(),
                "character_end_times_seconds": (1..=n).map(|i| i as f64 / 100.0).collect::<Vec<_>>(),
            });
            let spoken = parse_speech(
                200,
                &serde_json::to_vec(&reply).unwrap(),
                passage(start, &blocks, true).unwrap(),
                true,
            )
            .unwrap();
            assert_eq!(
                spoken.timeline.first(),
                Some((start, Selection::new(1, 6..18).unwrap()))
            );
            let caption_at = alignment.chars().position(|c| c == '圖').unwrap() as f64 / 100.0;
            assert_eq!(
                spoken.timeline.at(caption_at),
                Some((locator(1, 19), Selection::new(1, 19..22).unwrap()))
            );
        }
    }
}
