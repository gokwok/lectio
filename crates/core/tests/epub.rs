use std::path::PathBuf;

use lectio_core::epub::Epub;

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
}
