use std::path::Path;
use std::sync::Arc;

use gpui::{FontWeight, TextRun, TextSystem, WindowTextSystem, black, font, px};
use lectio_core::dubbing;
use lectio_core::epub::Epub;
use lectio_core::flow::{BlockKind, load_chapter, read_chapter, resolve_link};
use lectio_core::search::search_chapter;
use lectio_core::selection::Selection;
use lectio_core::typeset::{Page, PageSpec, Rect, Shaped, ShapedGlyph, layout_chapter};

fn main() {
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
    let portrait = PageSpec {
        content: Rect {
            x: 72.0,
            y: 114.0,
            width: 600.0,
            height: 942.0,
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
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/window-layout.epub");
    let mut book = Epub::open(&path).unwrap();
    let blocks = load_chapter(&mut book, 0).unwrap();
    let landscape = PageSpec {
        content: Rect {
            x: 44.0,
            width: 1133.0 / 2.0 - 88.0,
            height: 553.0,
            ..portrait.content
        },
        ..portrait
    };
    let single = layout_chapter(&blocks, &portrait, &mut shape);
    let leaves = layout_chapter(&blocks, &landscape, &mut shape);
    let offset = blocks.iter().find(|block| {
        matches!(&block.kind, BlockKind::Paragraph { text, .. } if text.starts_with("Nora found"))
    }).unwrap().offset;
    let single_index = Page::index_at(&single, offset);
    let leaf_index = Page::index_at(&leaves, offset);
    assert_ne!(single.len(), leaves.len());
    assert_ne!(single_index, leaf_index);
    for page in [&single[single_index], &leaves[leaf_index]] {
        assert!(page.start <= offset && offset < page.end);
        assert!(
            page.runs
                .iter()
                .flat_map(|run| &run.glyphs)
                .any(|glyph| glyph.offset == offset)
        );
    }
    assert_eq!(
        leaf_index % 2,
        1,
        "the same passage should land on the right leaf, at index {leaf_index}"
    );
    eprintln!(
        "window layout: offset {offset} maps to portrait page {} of {}, landscape leaf {} of {} in the chapter",
        single_index + 1,
        single.len(),
        leaf_index + 1,
        leaves.len()
    );
    inline_notes(&portrait, &mut shape);
}

fn inline_notes(spec: &PageSpec, shape: &mut dyn FnMut(&str, usize, f32) -> Shaped) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/inline-notes.epub");
    let mut book = Epub::open(&path).unwrap();
    let chapter = read_chapter(&mut book, 0).unwrap();
    let body = &chapter.blocks[1];
    assert_eq!(body.inline_images.len(), 1);
    let offset = body.inline_images[0].offset;
    let link = &chapter.links[0];
    assert_eq!(link.range, offset..offset + 1);

    let selected = Selection::new(0, body.offset..body.offset + body.char_len()).unwrap();
    assert_eq!(
        selected.text(&chapter.blocks),
        "潮水漫过礁石，守塔人点亮了灯。"
    );
    let spoken = dubbing::passage(selected, &chapter.blocks);
    assert_eq!(spoken.text, selected.text(&chapter.blocks));
    assert_eq!(spoken.anchors, [selected.range()]);
    let hits = search_chapter(&chapter.blocks, "礁石，守塔人");
    assert_eq!(hits[0].start..hits[0].end, offset - 2..offset + 5);

    let note = resolve_link(&mut book, link).unwrap().unwrap();
    assert_eq!(note.spine_index, 0);
    assert_eq!(note.char_offset, chapter.blocks[2].offset);
    let endnote = resolve_link(&mut book, &chapter.links[1]).unwrap().unwrap();
    assert_eq!(endnote.spine_index, 1);
    let appendix = read_chapter(&mut book, endnote.spine_index).unwrap();
    assert_eq!(appendix.anchors, [("钟".to_string(), endnote.char_offset)]);
    assert!(appendix.blocks[0].note);

    let compact = PageSpec {
        content: Rect {
            width: 285.0,
            ..spec.content
        },
        ..*spec
    };
    for spec in [spec, &compact] {
        let pages = layout_chapter(&chapter.blocks, spec, shape);
        let page = &pages[Page::index_at(&pages, offset)];
        let line = page
            .lines
            .iter()
            .find(|line| (line.start..line.end).contains(&offset))
            .unwrap();
        let target = page.rects(offset, offset + 1)[0];
        let icon = page
            .images
            .iter()
            .find(|image| (image.rect.width - 10.0).abs() < 0.01)
            .unwrap();
        assert!((icon.rect.height - 10.0).abs() < 0.01);
        assert!(
            icon.rect.x >= target.x && icon.rect.x + icon.rect.width <= target.x + target.width
        );
        assert!(icon.rect.y >= line.top && icon.rect.y + icon.rect.height < line.baseline);
        assert!(line.start < offset && line.end > offset + 1);
        assert!(
            pages
                .iter()
                .flat_map(|page| &page.images)
                .any(|image| image.rect.width > 200.0)
        );
        assert!(
            pages
                .iter()
                .flat_map(|page| &page.images)
                .any(|image| { (image.rect.height - spec.font_size * 0.6).abs() < 0.01 })
        );
        assert!(
            pages
                .iter()
                .flat_map(|page| &page.lines)
                .filter(|line| (note.char_offset..chapter.blocks[3].offset).contains(&line.start))
                .all(
                    |line| (line.carets[0] - (spec.content.x + spec.font_size * 1.6)).abs() < 0.01
                )
        );
    }
}
