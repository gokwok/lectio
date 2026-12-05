use std::path::Path;
use std::sync::Arc;

use gpui::{FontWeight, TextRun, TextSystem, WindowTextSystem, black, font, px};
use lectio_core::epub::Epub;
use lectio_core::flow::{BlockKind, load_chapter, read_chapter, resolve_link};
use lectio_core::typeset::{PageSpec, Rect, Shaped, ShapedGlyph, layout_chapter};

fn main() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/local/wuthering-heights.epub");
    if !path.is_file() {
        eprintln!("latin_reading: optional local Wuthering Heights sample is absent");
        return;
    }
    let mut book = Epub::open(&path).unwrap();
    let text_system = WindowTextSystem::new(Arc::new(TextSystem::new(
        gpui_platform::current_platform(true).text_system(),
    )));
    let mut shape = |text: &str, font_index, size| {
        let run = TextRun {
            len: text.len(),
            font: gpui::Font {
                weight: if font_index == 0 {
                    FontWeight::NORMAL
                } else {
                    FontWeight::SEMIBOLD
                },
                ..font("Palatino")
            },
            color: black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let layout = text_system.layout_line(text, px(size), &[run], None);
        Shaped {
            width: layout.width.into(),
            ascent: layout.ascent.into(),
            descent: layout.descent.into(),
            glyphs: layout
                .runs
                .iter()
                .flat_map(|run| {
                    run.glyphs.iter().map(|glyph| ShapedGlyph {
                        font: run.font_id.0,
                        id: glyph.id.0,
                        x: glyph.position.x.into(),
                        byte: glyph.index,
                    })
                })
                .collect(),
        }
    };
    let mut spec = PageSpec {
        content: Rect {
            x: 19.0,
            y: 114.0,
            width: 402.0,
            height: 765.0,
        },
        font_size: 20.2,
        line_height: 1.617,
        paragraph_spacing: 0.63,
        letter_spacing: 0.0,
        word_spacing: 0.0,
        justify: true,
        columns: 1,
        body_font: 0,
        heading_font: 1,
    };

    let contents = read_chapter(&mut book, 2).unwrap();
    let chapter_one = contents
        .links
        .iter()
        .find(|link| {
            contents.blocks.iter().any(|block| {
                matches!(&block.kind,
                BlockKind::Paragraph { text, .. } if text == "Chapter I"
                    && link.range == (block.offset..block.offset + block.char_len()))
            })
        })
        .expect("the contents entry for Chapter I should be a link");
    let target = resolve_link(&mut book, chapter_one).unwrap().unwrap();
    assert_eq!(target.spine_index, 13);
    let heading = load_chapter(&mut book, 13)
        .unwrap()
        .into_iter()
        .find(|block| block.offset + block.char_len() > target.char_offset)
        .unwrap();
    assert!(
        matches!(&heading.kind, BlockKind::Heading { title, .. } | BlockKind::Paragraph { text: title, .. } if title == "Chapter I")
    );
    let contents = contents.blocks;
    let pages = layout_chapter(&contents, &spec, &mut shape);
    assert!(
        contents.iter().any(|block| matches!(&block.kind,
            BlockKind::Paragraph { text, .. } if text == "Comments & Questions")),
        "contents entries should decode XML entities"
    );
    for phrase in ["Brontë", "EDITOR’S", "[1850]", "‘WUTHERING"] {
        let mut seen = false;
        for block in &contents {
            let BlockKind::Paragraph {
                text,
                centered: false,
                ..
            } = &block.kind
            else {
                continue;
            };
            let Some(byte) = text.find(phrase) else {
                continue;
            };
            let start = block.offset + text[..byte].chars().count();
            let end = start + phrase.chars().count();
            let page = pages
                .iter()
                .find(|page| (page.start..page.end).contains(&start))
                .unwrap();
            let [rect] = page.rects(start, end)[..] else {
                panic!("{phrase} was split or omitted in the contents");
            };
            let natural = shape(phrase, spec.body_font, spec.font_size).width;
            assert!(
                (rect.width - natural).abs() < 1.0,
                "{phrase} is spaced apart"
            );
            assert_eq!(
                page.lines
                    .iter()
                    .find(|line| line.start == block.offset)
                    .unwrap()
                    .carets[0],
                spec.content.x
            );
            seen = true;
        }
        assert!(seen, "{phrase} is missing from the contents");
    }
    spec.justify = false;
    let ragged = layout_chapter(&contents, &spec, &mut shape);
    assert_eq!(pages.len(), ragged.len());
    for (page, ragged) in pages.iter().zip(&ragged) {
        for (line, ragged) in page.lines.iter().zip(&ragged.lines) {
            assert_eq!(
                line.carets, ragged.carets,
                "contents entries should keep natural spacing"
            );
        }
    }

    let chapter = load_chapter(&mut book, 13).unwrap();
    let prose: Vec<_> = chapter
        .iter()
        .filter(|block| matches!(&block.kind, BlockKind::Paragraph { text, .. } if text.starts_with("1801.") || text.starts_with("‘Mr")))
        .take(2)
        .collect();
    spec.justify = true;
    let pages = layout_chapter(&chapter, &spec, &mut shape);
    let lines: Vec<_> = pages.iter().flat_map(|page| &page.lines).collect();
    let [opening, dialogue] = prose[..] else {
        panic!("opening and dialogue are missing")
    };
    for (block, indent) in [(opening, 0.0), (dialogue, spec.font_size)] {
        let line = lines
            .iter()
            .find(|line| line.start == block.offset)
            .unwrap();
        assert!((line.carets[0] - (spec.content.x + indent)).abs() < 0.01);
    }
    let right = spec.content.x + spec.content.width;
    let opening_end = opening.offset + opening.char_len();
    let opening_lines: Vec<_> = lines
        .iter()
        .filter(|line| (opening.offset..opening_end).contains(&line.start))
        .collect();
    assert!(opening_lines.len() > 3);
    for line in &opening_lines[..opening_lines.len() - 1] {
        assert!(
            (line.carets.last().unwrap() - right).abs() < 0.01,
            "every line but the last of a justified paragraph should reach the right margin"
        );
    }
    assert!(*opening_lines.last().unwrap().carets.last().unwrap() < right - 1.0);

    let mark = &shape("‐", spec.body_font, spec.font_size).glyphs[0];
    let mut hyphen_count = 0;
    for page in &pages {
        for run in &page.runs {
            for glyph in &run.glyphs {
                if (run.font, glyph.id) != (mark.font, mark.id) {
                    continue;
                }
                let block = chapter
                    .iter()
                    .find(|block| {
                        (block.offset..block.offset + block.char_len()).contains(&glyph.offset)
                    })
                    .unwrap();
                let BlockKind::Paragraph { text, .. } = &block.kind else {
                    continue;
                };
                let mut chars = text.chars().skip(glyph.offset - block.offset);
                if !chars.next().is_some_and(char::is_alphabetic) {
                    continue;
                }
                assert!(chars.next().is_some_and(char::is_alphabetic));
                let line = page
                    .lines
                    .iter()
                    .find(|line| line.end == glyph.offset + 1)
                    .unwrap();
                assert!(glyph.x < *line.carets.last().unwrap());
                hyphen_count += 1;
            }
        }
    }
    assert!(
        hyphen_count > 0,
        "English body text should use the system hyphenation dictionary"
    );
}
