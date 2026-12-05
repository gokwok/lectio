use std::path::Path;
use std::sync::Arc;

use gpui::{FontWeight, TextRun, TextSystem, WindowTextSystem, black, font, px};
use lectio_core::epub::Epub;
use lectio_core::flow::{BlockKind, load_chapter};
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
}
