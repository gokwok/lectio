use std::path::PathBuf;
use std::sync::Arc;

use gpui::{Font, FontWeight, TextRun, TextSystem, WindowTextSystem, black, font, px};
use lectio_core::epub::Epub;
use lectio_core::flow::{Block, BlockKind, Locator, load_chapter};
use lectio_core::library::{
    Appearance, Bookmark, Columns, Dimming, Library, PageTurn, ReaderSettings, ThemeCustomization,
    book_id, bookmark_date,
};
use lectio_core::search::search_chapter;
use lectio_core::typeset::{Ink, Page, PageSpec, Rect, Shaped, ShapedGlyph, layout_chapter};

// 塑形要用真的 CoreText。macOS 的平台对象只能在主线程创建，所以这个测试不用 libtest 的线程池（harness = false）。
fn main() {
    let text_system = Arc::new(TextSystem::new(
        gpui_platform::current_platform(true).text_system(),
    ));
    open_book_paginate_and_jump(&text_system);
    let book = paginate_whole_book_like_apple_books(&text_system);
    point_at_lines_and_phrases(&book);
    search_the_book_like_apple_books(&book);
    reopen_where_the_reader_left_off(&text_system, &book);
    customize_a_theme_and_keep_the_place(&text_system);
    let pages: usize = book.iter().map(|chapter| chapter.pages.len()).sum();
    eprintln!("reading: ok ({pages} pages)");
}

fn open_book_paginate_and_jump(text_system: &Arc<TextSystem>) {
    let mut book = Epub::open(&local_fixture("mowang-vol1.epub")).unwrap();
    assert!(book.latin_language().is_none());

    let blocks = load_chapter(&mut book, 2).unwrap();
    let text = chapter_text(&blocks);
    let target = blocks
        .iter()
        .find(|b| matches!(&b.kind, BlockKind::Paragraph { text, .. } if text.starts_with("他是一个乞丐。")))
        .unwrap()
        .offset;

    let mut shape = shaper(text_system, calm_fonts());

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

/// 排好的一章：块流、纯文本和各页。
struct Chapter {
    blocks: Vec<Block>,
    text: Vec<char>,
    pages: Vec<Page>,
}

/// 全书按 App 的默认版式（Calm 主题、20.2pt）分页，章首页码和总页数与 Apple 图书一致。
/// 页码来自录屏第 29–32 秒的目录；第 19–36、52–53 章在滚动中没露出来。
fn paginate_whole_book_like_apple_books(text_system: &Arc<TextSystem>) -> Vec<Chapter> {
    // 每段是录屏里连续露出的几章：(第一章的编号, 各章的首页页码)。
    let apple_starts: [(usize, &[usize]); 3] = [
        (
            1,
            &[
                3, 20, 30, 40, 49, 60, 70, 81, 93, 104, 115, 126, 136, 146, 156, 167, 176, 186,
            ],
        ),
        (
            37,
            &[
                384, 393, 402, 412, 422, 433, 442, 452, 462, 472, 482, 493, 503, 513, 522,
            ],
        ),
        (
            54,
            &[
                553, 565, 575, 585, 595, 605, 615, 624, 634, 644, 654, 664, 674, 685, 695,
            ],
        ),
    ];
    let mut book = Epub::open(&local_fixture("mowang-vol1.epub")).unwrap();
    let mut shape = shaper(text_system, calm_fonts());
    let spec = spec(20.2);
    let mut starts = Vec::new();
    let mut title_page = Vec::new();
    let mut next_page = 1;
    let mut chapters = Vec::new();
    for spine in 0..book.spine.len() {
        let blocks = load_chapter(&mut book, spine).unwrap();
        starts.push(next_page);
        let pages = layout_chapter(&blocks, &spec, &mut shape);
        if spine == 1 {
            title_page = pages[0]
                .runs
                .iter()
                .map(|run| (run.ink, run.glyphs[0].y))
                .collect();
        }
        next_page += pages.len();
        chapters.push(Chapter {
            text: chapter_text(&blocks),
            blocks,
            pages,
        });
    }
    // spine 0 是封面，1 是扉页，第 n 章在 spine n + 1。
    let mismatches: Vec<String> = apple_starts
        .iter()
        .flat_map(|(first, pages)| (*first..).zip(pages.iter()))
        .filter(|&(chapter, &page)| starts[chapter + 1] != page)
        .map(|(chapter, page)| format!("第{chapter}章 {} ≠ {page}", starts[chapter + 1]))
        .collect();
    assert!(
        mismatches.is_empty(),
        "章首页码和 Apple 图书不同：{mismatches:?}"
    );
    assert_eq!(next_page - 1, 702, "全书页数");

    // 扉页的书名、副标题、作者和简介（同一个字形串）：颜色照 CSS，书名顶上是 `div.tp` 的
    // 28% 边距。这几条基线在模拟器上的墨迹中心是 259.2、326.0、373.0pt，
    // 录屏第 2.6 秒是 259.2、327.2、374.0pt。
    let expected = [
        (Ink::Text, 273.8),
        (Ink::Grey(0x44), 334.0),
        (Ink::Grey(0x66), 380.3),
    ];
    assert_eq!(
        title_page.len(),
        expected.len(),
        "扉页的字形串 {title_page:?}"
    );
    for ((ink, baseline), (expected_ink, expected_baseline)) in title_page.iter().zip(expected) {
        assert_eq!(*ink, expected_ink);
        assert!(
            (baseline - expected_baseline).abs() < 0.5,
            "扉页基线 {baseline} ≠ {expected_baseline}"
        );
    }
    chapters
}

/// 搜“白痴”：结果按书中顺序，页码和所在句子与录屏第 44–47 秒的列表一致，命中处能在页上画出来，
/// 一处不漏（主角后来就叫这个名字，全书 771 处）。
fn search_the_book_like_apple_books(book: &[Chapter]) {
    let mut results = Vec::new();
    let mut first_page = 1;
    for chapter in book {
        let hits = search_chapter(&chapter.blocks, "白痴");
        let query: Vec<char> = "白痴".chars().collect();
        let occurrences = chapter.text.windows(2).filter(|w| *w == query).count();
        assert_eq!(hits.len(), occurrences, "每一处都找到");
        for hit in hits {
            assert_eq!(chapter.text[hit.start..hit.end], query);
            assert_eq!(&hit.sentence[hit.hit.clone()], "白痴");
            let page = page_for(&chapter.pages, hit.start);
            let rects = chapter.pages[page].rects(hit.start, hit.end);
            assert!((1..=2).contains(&rects.len()) && rects.iter().all(|r| r.width > 0.0));
            results.push((first_page + page, hit.sentence));
        }
        first_page += chapter.pages.len();
    }
    let expected = [
        (
            55,
            "那个女人已经走了，自己就是一个白痴，跑到这种没有一个人在的地方。",
        ),
        (
            77,
            "刚才莫名其妙的就把这个小女婴带了过来，可就算再白痴的人也知道，他是不可能带着这个女婴到处跑的。",
        ),
        (100, "「白痴，狗娘养的，兔崽子，吃白饭的。」"),
        (259, "「呵，不会是个白痴吧？」"),
        (
            260,
            "店主人看这小乞丐莫非真的是一个白痴不成，也没心思和他搅，随手拿了一个手提袋扔向小乞丐，呵斥他快点滚。",
        ),
        (264, "「你这个白痴！"),
        (265, "他们呵斥道：「妈的白痴，冷的东西还拿出来？"),
    ];
    let shown: Vec<(usize, &str)> = results
        .iter()
        .take(expected.len())
        .map(|(page, sentence)| (*page, sentence.as_str()))
        .collect();
    assert_eq!(shown, expected);
    // 第八条在录屏里只露出页码。
    assert_eq!(results[7].0, 266);
    assert_eq!(results.len(), 771);
}

/// 行引导、搜索命中和选择都靠页上的行：每一页的行从上到下首尾相接，覆盖页上的全部文字；
/// 点到一个字就得到它的偏移，偏移换回的矩形盖住那个字；一个词跨行时每行一个矩形。
fn point_at_lines_and_phrases(book: &[Chapter]) {
    let mut checked_chars = 0;
    for chapter in book {
        for page in &chapter.pages {
            let mut next = page.start;
            let mut previous_bottom = f32::MIN;
            for line in &page.lines {
                assert!(line.top >= previous_bottom - 0.01, "行框重叠");
                previous_bottom = line.bottom;
                assert_eq!(line.carets.len(), line.end - line.start + 1);
                if line.start == line.end {
                    continue;
                }
                // 两行之间只可能隔着段内的换行符和图片占的那个字符。
                assert!(
                    chapter.text[next..line.start]
                        .iter()
                        .all(|&c| c == '\n' || c == '\u{FFFC}'),
                    "行 {}..{} 前面漏了 {:?}",
                    line.start,
                    line.end,
                    &chapter.text[next..line.start]
                );
                next = line.end;
                let mut previous_right = f32::MIN;
                for offset in line.start..line.end {
                    let [rect] = page.rects(offset, offset + 1)[..] else {
                        panic!("一个字对应一个矩形");
                    };
                    assert!(rect.x >= previous_right - 0.01, "相邻两字的矩形重叠");
                    previous_right = rect.x + rect.width;
                    if rect.width == 0.0 {
                        assert_eq!(chapter.text[offset], ' ', "只有行尾空格没有宽度");
                        continue;
                    }
                    let (x, y) = (rect.x + rect.width * 0.25, rect.y + rect.height / 2.0);
                    assert!(line.top <= y && y <= line.bottom);
                    assert_eq!(page.offset_at(x, y), Some(offset), "点到第 {offset} 个字");
                    checked_chars += 1;
                }
            }
            assert!(
                chapter.text[next..page.end]
                    .iter()
                    .all(|&c| c == '\n' || c == '\u{FFFC}'),
                "页尾漏了字"
            );
            // 每个字形都落在它那个字的矩形里，基线在矩形的上下边之间。
            for run in &page.runs {
                for glyph in &run.glyphs {
                    let [rect] = page.rects(glyph.offset, glyph.offset + 1)[..] else {
                        panic!("字形 {} 不在任何一行上", glyph.offset);
                    };
                    assert!(rect.x - 0.01 <= glyph.x && glyph.x <= rect.x + rect.width);
                    assert!(rect.y < glyph.y && glyph.y < rect.y + rect.height);
                    if chapter.text[glyph.offset] >= '\u{2E80}' {
                        assert!(glyph.x + run.size * 0.95 <= rect.x + rect.width + 0.01);
                    }
                }
            }
        }
    }
    assert!(checked_chars > 200_000, "只查了 {checked_chars} 个字");

    // 全书每一处“白痴”：矩形盖住它的两个字形，一行一个。第 5 章（spine 6）的第一处正好断在行尾。
    let phrase: Vec<char> = "白痴".chars().collect();
    let mut rect_counts = Vec::new();
    for (spine, chapter) in book.iter().enumerate() {
        for start in (0..chapter.text.len()).filter(|&i| chapter.text[i..].starts_with(&phrase)) {
            let page = &chapter.pages[page_for(&chapter.pages, start)];
            if start + 2 > page.end {
                continue;
            }
            let rects = page.rects(start, start + 2);
            for run in &page.runs {
                for glyph in run
                    .glyphs
                    .iter()
                    .filter(|g| (start..start + 2).contains(&g.offset))
                {
                    assert!(
                        rects.iter().any(|rect| rect.x - 0.01 <= glyph.x
                            && glyph.x + run.size * 0.95 <= rect.x + rect.width
                            && rect.y <= glyph.y - run.size * 0.8
                            && glyph.y + run.size * 0.1 <= rect.y + rect.height),
                        "spine {spine} 第 {start} 字的“白痴”没被盖住：{rects:?}"
                    );
                }
            }
            rect_counts.push((spine, rects.len()));
        }
    }
    assert_eq!(
        rect_counts.iter().find(|(spine, _)| *spine == 6),
        Some(&(6, 2))
    );
    assert!(rect_counts.iter().any(|&(_, count)| count == 1));
    assert!(
        rect_counts
            .iter()
            .all(|&(_, count)| count == 1 || count == 2)
    );
}

/// 读到第 1 章中间时关掉书再打开：书库记得位置，重新分页后停在含那个字的一页；书签连日期一起留着，
/// 换过的主题、字号和翻页方式也留着。
fn reopen_where_the_reader_left_off(text_system: &Arc<TextSystem>, chapters: &[Chapter]) {
    let path = local_fixture("mowang-vol1.epub");
    let id = book_id(&path).unwrap();
    let dir = std::env::temp_dir().join(format!("lectio-reading-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let library_path = dir.join("library.sqlite");
    // 2026-12-04 21:00 北京时间（13:00 UTC）。
    let now = 1_796_389_200;
    let beijing = 8 * 3600;
    // 字符偏移从此是存盘格式，所以位置写成数字、断言它指向的文字：
    // 改了 flow 的偏移算法，旧书库里的位置会指错地方，这里就会失败。
    let saved = Locator {
        spine_index: 2,
        char_offset: 2239,
    };
    let chapter_start = Locator {
        spine_index: 2,
        char_offset: 0,
    };
    let chapter_eight = Locator {
        spine_index: 9,
        char_offset: 0,
    };

    let library = Library::open(&library_path).unwrap();
    let first_open = library
        .open_book(&id, "魔王奶爸 第一卷", now - 3 * 86_400)
        .unwrap();
    let cover = Locator {
        spine_index: 0,
        char_offset: 0,
    };
    assert_eq!(first_open, cover, "第一次打开从封面开始");
    let defaults = ReaderSettings {
        theme: "Calm".to_string(),
        font_size: 20.2,
        page_turn: PageTurn::Curl,
        appearance: Appearance::Light,
        line_guide: false,
        dimming: Dimming::High,
    };
    assert_eq!(
        library.reader_settings(defaults.clone()).unwrap(),
        defaults,
        "没改过设置时用调用方给的默认值"
    );
    let chosen = ReaderSettings {
        theme: "Quiet".to_string(),
        font_size: 22.0,
        page_turn: PageTurn::Scroll,
        appearance: Appearance::MatchDevice,
        line_guide: true,
        dimming: Dimming::Low,
    };
    let modified = path.metadata().unwrap().modified().unwrap();
    let layout = format!("{:?}", spec(defaults.font_size));
    let folios: Vec<Vec<usize>> = chapters
        .iter()
        .map(|chapter| chapter.pages.iter().map(|page| page.start).collect())
        .collect();
    assert!(
        library
            .page_folios(&id, modified, &layout, chapters.len())
            .unwrap()
            .is_none()
    );
    library
        .save_page_folios(
            &id,
            modified,
            &layout,
            &folios.iter().map(Vec::as_slice).collect::<Vec<_>>(),
        )
        .unwrap();
    library.save_reader_settings(&defaults).unwrap();
    library.save_progress(&id, saved, None, None).unwrap();
    let bookmarks = [
        // 12-03 23:30 UTC 是北京时间 12-04 07:30：按本地日历是今天。
        (saved, 1_796_340_600),
        (chapter_start, now - 86_400),
        (chapter_eight, 1_796_205_600),
    ];
    for (locator, created_at) in bookmarks {
        library
            .add_bookmark(
                &id,
                Bookmark {
                    locator,
                    created_at,
                },
            )
            .unwrap();
    }
    drop(library);

    let library = Library::open(&library_path).unwrap();
    let restored = library.open_book(&id, "魔王奶爸 第一卷", now).unwrap();
    let same_settings = library.reader_settings(defaults.clone()).unwrap();
    let cached = library
        .page_folios(
            &id,
            modified,
            &format!("{:?}", spec(same_settings.font_size)),
            chapters.len(),
        )
        .unwrap()
        .unwrap();
    assert_eq!(cached, folios);
    assert_eq!(cached.iter().map(Vec::len).sum::<usize>(), 702);

    library.save_reader_settings(&chosen).unwrap();
    drop(library);
    let library = Library::open(&library_path).unwrap();
    assert_eq!(library.reader_settings(defaults).unwrap(), chosen);
    assert!(
        library
            .page_folios(
                &id,
                modified,
                &format!("{:?}", spec(chosen.font_size)),
                chapters.len(),
            )
            .unwrap()
            .is_none()
    );
    assert!(
        library
            .page_folios(
                &id,
                modified + std::time::Duration::from_nanos(1),
                &layout,
                chapters.len(),
            )
            .unwrap()
            .is_none()
    );
    let mut book = Epub::open(&path).unwrap();
    let blocks = load_chapter(&mut book, restored.spine_index).unwrap();
    let text = chapter_text(&blocks);
    let at_restored: String = text[restored.char_offset..].iter().take(9).collect();
    assert_eq!(at_restored, "随手掏出怀中的小刀");
    let mut shape = shaper(text_system, calm_fonts());
    let pages = layout_chapter(&blocks, &spec(20.2), &mut shape);
    let page = &pages[page_for(&pages, restored.char_offset)];
    assert!(
        page.runs
            .iter()
            .flat_map(|run| &run.glyphs)
            .any(|glyph| glyph.offset == restored.char_offset),
        "重新打开后停的那一页上要有读到的那个字"
    );

    let cards: Vec<(Locator, String)> = library
        .bookmarks(&id)
        .unwrap()
        .iter()
        .map(|b| (b.locator, bookmark_date(b.created_at, now, beijing)))
        .collect();
    assert_eq!(
        cards,
        [
            (chapter_start, "Yesterday".to_string()),
            (saved, "Today".to_string()),
            (chapter_eight, "Dec 2, 2026".to_string()),
        ]
    );
    library.remove_bookmark(&id, chapter_start).unwrap();
    assert_eq!(library.bookmarks(&id).unwrap().len(), 2);
    drop(library);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 在 Customize Theme 里加大行距、字距和页边距、关掉两端对齐：重排后读到的那个字还在当前页上，
/// 字距真的加在了字与字之间；再改成两栏，字分在左右两栏里，读到的字仍在当前页上。
/// 关掉书库再打开，这个主题的改动还在，Reset Theme 后消失。
fn customize_a_theme_and_keep_the_place(text_system: &Arc<TextSystem>) {
    let dir = std::env::temp_dir().join(format!("lectio-customize-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let library_path = dir.join("library.sqlite");
    let reading = Locator {
        spine_index: 2,
        char_offset: 2239,
    };
    let mut book = Epub::open(&local_fixture("mowang-vol1.epub")).unwrap();
    let blocks = load_chapter(&mut book, reading.spine_index).unwrap();
    let text = chapter_text(&blocks);
    let mut shape = shaper(text_system, calm_fonts());
    let before = layout_chapter(&blocks, &spec(20.2), &mut shape);

    let customized = ThemeCustomization {
        font: None,
        bold: false,
        layout: true,
        line_spacing: 2.0,
        character_spacing: 5.0,
        word_spacing: 0.0,
        margins: 5.0,
        columns: Columns::Two,
        justify: false,
    };
    let library = Library::open(&library_path).unwrap();
    library
        .save_theme_customization("Paper", &customized)
        .unwrap();
    drop(library);

    // App 把面板上的值换成版式的办法（app/src/reader.rs）：页边距是页宽的百分数，加在原来的 19pt 上。
    let margin = 19.0 + 440.0 * customized.margins / 100.0;
    let custom = PageSpec {
        content: Rect {
            x: margin,
            y: 114.0,
            width: 440.0 - 2.0 * margin,
            height: 765.0,
        },
        line_height: customized.line_spacing,
        letter_spacing: customized.character_spacing / 100.0,
        justify: customized.justify,
        ..spec(20.2)
    };
    let after = layout_chapter(&blocks, &custom, &mut shape);
    assert!(
        after.len() > before.len(),
        "{} ≤ {}",
        after.len(),
        before.len()
    );
    check_pages(&after, &custom, &text);
    let page = &after[page_for(&after, reading.char_offset)];
    assert!(
        page.runs
            .iter()
            .flat_map(|run| &run.glyphs)
            .any(|glyph| glyph.offset == reading.char_offset),
        "重排后当前页上要有读到的那个字"
    );
    // 不两端对齐时，相邻两个汉字的间隔是一个字宽再加 5% 字距。
    let pitches: Vec<f32> = page
        .runs
        .iter()
        .flat_map(|run| run.glyphs.windows(2))
        .filter(|pair| {
            pair[0].y == pair[1].y
                && pair[1].offset == pair[0].offset + 1
                && text[pair[0].offset] >= '\u{4E00}'
                && text[pair[1].offset] >= '\u{4E00}'
        })
        .map(|pair| pair[1].x - pair[0].x)
        .collect();
    assert!(!pitches.is_empty());
    for pitch in pitches {
        assert!((pitch - 20.2 * 1.05).abs() < 0.01, "字距 {pitch}");
    }

    // 两栏：栏宽是正文区减去 2em 栏间距再平分。
    let two = PageSpec {
        columns: 2,
        ..custom
    };
    let column = (two.content.width - 2.0 * 20.2) / 2.0;
    let paired = layout_chapter(&blocks, &two, &mut shape);
    check_pages(&paired, &two, &text);
    let page = &paired[page_for(&paired, reading.char_offset)];
    let glyphs: Vec<f32> = page
        .runs
        .iter()
        .flat_map(|run| &run.glyphs)
        .map(|glyph| glyph.x)
        .collect();
    let right = two.content.x + column + 2.0 * 20.2;
    assert!(
        glyphs
            .iter()
            .all(|&x| x < two.content.x + column || x >= right - 0.01)
    );
    assert!(glyphs.iter().any(|&x| x >= right - 0.01), "右栏有字");
    assert!(
        page.runs
            .iter()
            .flat_map(|run| &run.glyphs)
            .any(|glyph| glyph.offset == reading.char_offset),
        "两栏时当前页上也要有读到的那个字"
    );

    let library = Library::open(&library_path).unwrap();
    assert_eq!(
        library.theme_customizations().unwrap(),
        [("Paper".to_string(), customized)]
    );
    library.remove_theme_customization("Paper").unwrap();
    assert!(library.theme_customizations().unwrap().is_empty());
    drop(library);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// App 的版心：440×956pt 的 Pro Max 屏幕去掉页边（见 app/src/reader.rs）。
fn spec(font_size: f32) -> PageSpec {
    PageSpec {
        content: Rect {
            x: 19.0,
            y: 114.0,
            width: 402.0,
            height: 765.0,
        },
        font_size,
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

/// Calm 主题的正文和标题字体（app/src/theme.rs）。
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

// 测试书有版权，只放在本机的 fixtures/local/（被 .git/info/exclude 忽略），不进仓库。
fn local_fixture(name: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/local")
        .join(name);
    assert!(path.exists(), "缺少本地测试书 {}", path.display());
    path
}
