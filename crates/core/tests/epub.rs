use std::path::PathBuf;

use lectio_core::epub::Epub;
use lectio_core::flow::{Block, BlockKind, load_chapter};

// 测试书有版权，只放在本机的 fixtures/local/（被 .git/info/exclude 忽略），不进仓库。
fn local_fixture(name: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/local")
        .join(name);
    assert!(path.exists(), "缺少本地测试书 {}", path.display());
    path
}

#[test]
fn open_book_and_read_first_chapter() {
    let mut book = Epub::open(&local_fixture("mowang-vol1.epub")).unwrap();

    assert_eq!(book.title, "魔王奶爸 第一卷");
    assert_eq!(book.author.as_deref(), Some("盘古混沌"));
    assert_eq!(book.language.as_deref(), Some("zh-CN"));

    let spine: Vec<&str> = book.spine.iter().map(|item| item.idref.as_str()).collect();
    assert_eq!(&spine[..3], ["cover", "titlepage", "ch01"]);
    assert_eq!(book.spine[2].href, "OEBPS/xhtml/chapter01.xhtml");

    let first_chapter = book
        .toc
        .iter()
        .find(|entry| entry.title.starts_with("第1章"))
        .unwrap();
    assert_eq!(first_chapter.title, "第1章　冰寒的序曲");
    assert_eq!(first_chapter.href, book.spine[2].href);
    assert_eq!(first_chapter.depth, 0);

    let href = book.spine[2].href.clone();
    let xhtml = String::from_utf8(book.read(&href).unwrap()).unwrap();
    assert!(xhtml.contains("黑暗的城市，肮脏的城市。"));

    let cover = book.cover_image.clone().unwrap();
    assert_eq!(cover, "OEBPS/images/cover.jpg");
    let jpeg = book.read(&cover).unwrap();
    assert_eq!(&jpeg[..3], [0xFF, 0xD8, 0xFF]);

    let blocks: Vec<Vec<String>> = (0..3)
        .map(|spine_index| {
            let blocks = load_chapter(&mut book, spine_index).unwrap();
            let mut offset = 0;
            for block in &blocks {
                assert_eq!(block.offset, offset, "块的字符偏移首尾相接");
                offset += block.char_len();
            }
            blocks.iter().map(describe).collect()
        })
        .collect();
    assert_eq!(blocks[0], ["image OEBPS/images/cover.jpg 1200x1800"]);
    assert_eq!(
        blocks[1],
        [
            "heading 1 left 魔王奶爸",
            "heading 2 left 第一卷　第一年",
            "paragraph centered 盘古混沌　著",
            "paragraph centered 这是一个即将坐上骸骨王座的灭世魔帝，\n以及他收养的一个小女婴的故事。",
        ]
    );
    assert_eq!(
        blocks[2][..4],
        [
            "heading 1 centered 第1章|冰寒的序曲",
            "image OEBPS/images/illu01.jpg 832x1216 left 雪夜小巷",
            "paragraph justified 黑暗的城市，肮脏的城市。",
            "paragraph justified 塞纳格，这样一座小小的边境都市，却仿佛正是这个世界的缩写。享有金钱者，掌握权势者，全都拥有那些华丽的住宅，环绕的侍从，可口的食物，以及到了晚上可以享受的温暖床铺。而如果没有金钱与权势，那么，你就是一条狗，一只虫。有时候，你甚至连虫和狗都不如，就和垃圾没什么分别。而这样的人，基本上就只能被那些高高在上的富人贬斥为穷人，或者——",
        ]
    );
}

fn describe(block: &Block) -> String {
    match &block.kind {
        BlockKind::Heading {
            level,
            number,
            title,
            centered,
        } => {
            let align = if *centered { "centered" } else { "left" };
            match number {
                Some(number) => format!("heading {level} {align} {number}|{title}"),
                None => format!("heading {level} {align} {title}"),
            }
        }
        BlockKind::Paragraph { text, centered } => {
            let align = if *centered { "centered" } else { "justified" };
            format!("paragraph {align} {text}")
        }
        BlockKind::Image {
            href,
            width,
            height,
            caption,
            caption_centered,
        } => {
            let caption = match caption {
                Some(caption) if *caption_centered => format!(" centered {caption}"),
                Some(caption) => format!(" left {caption}"),
                None => String::new(),
            };
            format!("image {href} {width}x{height}{caption}")
        }
    }
}
