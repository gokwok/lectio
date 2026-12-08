use std::path::PathBuf;
use std::sync::Arc;

use gpui::{Font, FontWeight, TextRun, TextSystem, WindowTextSystem, black, font, px};
use lectio_core::epub::Epub;
use lectio_core::flow::{Block, BlockKind, Locator, load_chapter};
use lectio_core::selection::{Selection, word_at};
use lectio_core::typeset::{PageSpec, Rect, Shaped, ShapedGlyph, layout_chapter};

// CoreText 的平台对象需要在主线程创建，与 tests/reading.rs 一致。
fn main() {
    select_text_in_book();
    keep_character_offsets_at_utf16_boundary();
    eprintln!("selection: ok");
}

fn select_text_in_book() {
    let mut book = Epub::open(&local_fixture("mowang-vol1.epub")).unwrap();
    let spine_index = 2;
    let blocks = load_chapter(&mut book, spine_index).unwrap();
    let title_page = load_chapter(&mut book, 1).unwrap();
    let text_system = Arc::new(TextSystem::new(
        gpui_platform::current_platform(true).text_system(),
    ));
    let pages = layout_chapter(&blocks, &spec(), &mut shaper(&text_system, calm_fonts()));
    let locator = |char_offset| Locator {
        spine_index,
        char_offset,
    };
    let page_at = |offset| {
        pages
            .iter()
            .find(|page| (page.start..page.end).contains(&offset))
            .unwrap()
    };
    let hit = |offset, fraction: f32| {
        let page = page_at(offset);
        let [rect] = page.rects(offset, offset + 1)[..] else {
            panic!("第 {offset} 字没有高亮矩形");
        };
        page.offset_at(rect.x + rect.width * fraction, rect.y + rect.height / 2.0)
            .unwrap()
    };
    let long_press = |offset| {
        let caret = hit(offset, 0.25);
        assert_eq!(caret, offset);
        let selection = word_at(&blocks, locator(caret)).unwrap();
        assert_eq!(selection.spine_index(), spine_index);
        selection
    };

    for (offset, range, expected) in [
        (364, 364..365, "上"),
        (17, 16..18, "城市"),
        (63, 62..65, "权势者"),
        (173, 171..175, "高高在上"),
    ] {
        let selection = long_press(offset);
        assert_eq!(selection.range(), range);
        assert_eq!(selection.text(&blocks), expected);
    }

    assert_eq!(word_at(&blocks, locator(365)).unwrap().text(&blocks), "上");
    let whitespace = Locator {
        spine_index: 1,
        char_offset: 7,
    };
    assert_eq!(
        word_at(&title_page, whitespace).unwrap().text(&title_page),
        "卷"
    );
    assert_eq!(word_at(&blocks, locator(1025)).unwrap().text(&blocks), "…");
    assert_eq!(word_at(&blocks, locator(8)), None);
    let title_and_caption = Selection::new(spine_index, 0..13).unwrap();
    assert_eq!(
        title_and_caption.text(&blocks),
        "第1章\n冰寒的序曲\n雪夜小巷"
    );

    let start_word = long_press(184);
    let fixed = start_word.start_locator();
    let across_paragraphs = Selection::extend(fixed, hit(194, 0.75));
    assert_eq!(across_paragraphs.end_locator(), locator(195));
    assert_eq!(across_paragraphs.text(&blocks), "或者——\n犯罪者。\n而今天");

    let drag_past_fixed = Selection::extend(fixed, hit(181, 0.25));
    assert_eq!(drag_past_fixed.range(), 181..184);
    assert_eq!(drag_past_fixed.text(&blocks), "穷人，");
    let collapsed = Selection::extend(fixed, fixed.char_offset);
    assert_eq!(collapsed.range(), 184..184);
    assert_eq!(collapsed.text(&blocks), "");

    for (from, to, range, expected) in [
        (22, 26, 22..27, "城市。\n塞纳"),
        (371, 374, 371..375, "普通同龄"),
    ] {
        let first_page = page_at(from);
        let next_page = page_at(to);
        assert!(first_page.end <= next_page.start);
        let selected = Selection::extend(long_press(from).start_locator(), hit(to, 0.75));
        assert_eq!(selected.range(), range);
        assert_eq!(selected.text(&blocks), expected);
        for page in [first_page, next_page] {
            assert!(!page.rects(range.start, range.end).is_empty());
        }
    }
}

fn keep_character_offsets_at_utf16_boundary() {
    let blocks = [Block {
        offset: 0,
        container_margin_top: None,
        inline_images: Vec::new(),
        note: false,
        kind: BlockKind::Paragraph {
            text: "😀黑暗的𠀀城市".to_string(),
            centered: false,
            grey: None,
            words: None,
        },
    }];
    let spine_index = 0;
    for (char_offset, range, expected) in [(1, 1..3, "黑暗"), (4, 4..5, "𠀀"), (7, 5..7, "城市")]
    {
        let at = Locator {
            spine_index,
            char_offset,
        };
        let selection = word_at(&blocks, at).unwrap();
        assert_eq!(selection.range(), range);
        assert_eq!(selection.text(&blocks), expected);
    }
    assert_eq!(
        Selection::new(spine_index, std::ops::Range { start: 5, end: 4 }),
        None
    );
}

fn spec() -> PageSpec {
    PageSpec {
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
    }
}

fn calm_fonts() -> [Font; 2] {
    [
        Font {
            weight: FontWeight::LIGHT,
            ..font("PingFang SC")
        },
        Font {
            weight: FontWeight::SEMIBOLD,
            ..font("PingFang SC")
        },
    ]
}

fn shaper(
    text_system: &Arc<TextSystem>,
    fonts: [Font; 2],
) -> impl FnMut(&str, usize, f32) -> Shaped + use<> {
    let window_text_system = WindowTextSystem::new(text_system.clone());
    move |text, font, size| {
        let run = TextRun {
            len: text.len(),
            font: fonts[font].clone(),
            color: black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let layout = window_text_system.layout_line(text, px(size), &[run], None);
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
    }
}

// 测试书有版权，只放在本机的 fixtures/local/，不进仓库。
fn local_fixture(name: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/local")
        .join(name);
    assert!(path.exists(), "缺少本地测试书 {}", path.display());
    path
}
