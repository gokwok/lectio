use std::path::PathBuf;
use std::sync::Arc;

use gpui::{Font, FontWeight, TextRun, TextSystem, WindowTextSystem, black, font, px};
use lectio_core::epub::Epub;
use lectio_core::flow::{Block, BlockKind, load_chapter};
use lectio_core::typeset::{Page, PageSpec, Rect, Shaped, ShapedGlyph, layout_chapter};

// 塑形要用真的 CoreText。macOS 的平台对象只能在主线程创建，所以这个测试不用 libtest 的线程池（harness = false）。
fn main() {
    let text_system = Arc::new(TextSystem::new(
        gpui_platform::current_platform(true).text_system(),
    ));
    open_book_paginate_and_jump(&text_system);
    eprintln!("reading: ok");
}

fn open_book_paginate_and_jump(text_system: &Arc<TextSystem>) {
    let mut book = Epub::open(&local_fixture("mowang-vol1.epub")).unwrap();

    let blocks = load_chapter(&mut book, 2).unwrap();
    let text = chapter_text(&blocks);
    let target = blocks
        .iter()
        .find(|b| matches!(&b.kind, BlockKind::Paragraph { text, .. } if text.starts_with("他是一个乞丐。")))
        .unwrap()
        .offset;

    let fonts = [
        font("PingFang SC"),
        Font {
            weight: FontWeight::SEMIBOLD,
            ..font("PingFang SC")
        },
    ];
    let mut shape = shaper(text_system, &fonts);
    let spec = |font_size: f32| PageSpec {
        content: Rect {
            x: 19.0,
            y: 114.0,
            width: 402.0,
            height: 765.0,
        },
        font_size,
        line_height: 1.617,
        paragraph_spacing: 0.63,
        body_font: 0,
        heading_font: 1,
    };

    let regular = spec(20.2);
    let pages = layout_chapter(&blocks, &regular, &mut shape);
    assert!((5..60).contains(&pages.len()), "{} pages", pages.len());
    check_pages(&pages, &regular, &text);
    let page = page_for(&pages, target);
    assert!(
        pages[page]
            .runs
            .iter()
            .flat_map(|r| &r.glyphs)
            .any(|g| g.offset == target),
        "跳到的页上要有目标段落的第一个字"
    );
    // 插图和图注在同一页。
    let figure = pages.iter().position(|p| !p.images.is_empty()).unwrap();
    let caption: Vec<char> = "雪夜小巷".chars().collect();
    let caption = text
        .windows(caption.len())
        .position(|w| w == caption)
        .unwrap();
    assert!(pages[figure].start <= caption && caption < pages[figure].end);

    let larger = spec(26.0);
    let more_pages = layout_chapter(&blocks, &larger, &mut shape);
    assert!(more_pages.len() > pages.len());
    check_pages(&more_pages, &larger, &text);
    let page = page_for(&more_pages, target);
    assert!(more_pages[page].start <= target && target < more_pages[page].end);
}

/// 每个字形都在正文区里，页与页的字符区间首尾相接，行首行尾没有违反避头尾的标点。
fn check_pages(pages: &[Page], spec: &PageSpec, text: &[char]) {
    let content = spec.content;
    for window in pages.windows(2) {
        assert!(window[0].end <= window[1].start, "页的字符区间重叠");
    }
    for page in pages {
        let mut lines: Vec<(f32, Vec<(f32, usize)>)> = Vec::new();
        for run in &page.runs {
            for glyph in &run.glyphs {
                let wide = text[glyph.offset] >= '\u{2E80}';
                assert!(glyph.x >= content.x - 0.01, "字形越过左边界");
                if wide {
                    assert!(
                        glyph.x + run.size <= content.x + content.width + 0.05,
                        "字形越过右边界"
                    );
                }
                assert!(glyph.y - run.size >= content.y - 0.01, "字形越过上边界");
                assert!(
                    glyph.y + run.size * 0.35 <= content.y + content.height,
                    "字形越过下边界"
                );
                match lines.iter_mut().find(|(y, _)| (*y - glyph.y).abs() < 0.01) {
                    Some((_, line)) => line.push((glyph.x, glyph.offset)),
                    None => lines.push((glyph.y, vec![(glyph.x, glyph.offset)])),
                }
            }
        }
        for (_, line) in &mut lines {
            line.sort_by(|a, b| a.0.total_cmp(&b.0));
            let first = text[line.first().unwrap().1];
            let last = text[line.last().unwrap().1];
            assert!(!"。，、！？；：」』）》".contains(first), "行首是 {first}");
            assert!(!"「『（《".contains(last), "行尾是 {last}");
        }
    }
}

fn page_for(pages: &[Page], offset: usize) -> usize {
    pages
        .partition_point(|page| page.start <= offset)
        .saturating_sub(1)
}

fn chapter_text(blocks: &[Block]) -> Vec<char> {
    let mut text = Vec::new();
    for block in blocks {
        assert_eq!(block.offset, text.len());
        match &block.kind {
            BlockKind::Heading { number, title, .. } => {
                text.extend(number.iter().flat_map(|n| n.chars()));
                text.extend(title.chars());
            }
            BlockKind::Paragraph {
                text: paragraph, ..
            } => text.extend(paragraph.chars()),
            BlockKind::Image { caption, .. } => {
                text.push('\u{FFFC}');
                text.extend(caption.iter().flat_map(|c| c.chars()));
            }
        }
    }
    text
}

fn shaper(text_system: &Arc<TextSystem>, fonts: &[Font]) -> impl FnMut(&str, usize, f32) -> Shaped {
    let window_text_system = WindowTextSystem::new(text_system.clone());
    let fonts = fonts.to_vec();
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

// 测试书有版权，只放在本机的 fixtures/local/（被 .git/info/exclude 忽略），不进仓库。
fn local_fixture(name: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/local")
        .join(name);
    assert!(path.exists(), "缺少本地测试书 {}", path.display());
    path
}
