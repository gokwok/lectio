use std::fs::File;
use std::path::Path;

use lectio_core::epub::Epub;
use lectio_core::flow::{BlockKind, Locator, load_chapter};
use lectio_core::library::{Library, Sort};
use lectio_core::typeset::{ImagePageLayout, Page, Rect, layout_image_pages};

#[test]
fn image_books_keep_their_page_order_and_reopen_after_resize() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("library.sqlite");
    let portrait = Rect {
        x: 0.0,
        y: 64.0,
        width: 402.0,
        height: 733.0,
    };
    let landscape = Rect {
        x: 30.0,
        y: 48.0,
        width: 1060.0,
        height: 610.0,
    };
    let left_leaf = Rect {
        width: 512.0,
        ..landscape
    };
    let right_leaf = Rect {
        x: 18.0,
        ..left_leaf
    };
    let spread = ImagePageLayout::Spread {
        left: left_leaf,
        right: right_leaf,
        unpaired: landscape,
    };
    let sizes = [
        (1200, 1680),
        (1680, 640),
        (960, 2160),
        (1200, 1680),
        (1120, 1440),
    ];

    for (file, title, chapters) in [
        ("image-plates.epub", "Image Plates (EPUB)", &[4, 1][..]),
        (
            "image-plates.mobi",
            "Image Plates (MOBI)",
            &[1, 1, 1, 1, 1][..],
        ),
    ] {
        let library = Library::open(&database).unwrap();
        let id = library.import(&fixtures.join(file), 100).unwrap();
        let record = library
            .books(Sort::Recent, None)
            .unwrap()
            .into_iter()
            .find(|book| book.id == id)
            .unwrap();
        assert_eq!(record.title, title);
        let path = record.file.unwrap();
        let mut book = Epub::open(&path).unwrap();
        assert_eq!(book.spine.len(), chapters.len());
        let mut order = Vec::new();

        for (spine_index, len) in chapters.iter().copied().enumerate() {
            let blocks = load_chapter(&mut book, spine_index).unwrap();
            let pages = layout_image_pages(&blocks, ImagePageLayout::Single(portrait)).unwrap();
            let resized = layout_image_pages(&blocks, spread).unwrap();
            assert_eq!(pages.len(), len);
            assert_eq!(resized.len(), len);
            for (index, (page, resized_page)) in pages.iter().zip(&resized).enumerate() {
                let bitmap = &sizes[order.len()];
                let resized_viewport = if index % 2 == 1 {
                    right_leaf
                } else if index + 1 == len {
                    landscape
                } else {
                    left_leaf
                };
                for (page, viewport) in [(page, portrait), (resized_page, resized_viewport)] {
                    assert_eq!(page.start..page.end, index..index + 1);
                    assert!(page.image_only && page.runs.is_empty());
                    let [image] = page.images.as_slice() else {
                        panic!("expected one bitmap per page");
                    };
                    let Rect {
                        x,
                        y,
                        width,
                        height,
                    } = image.rect;
                    let expected_ratio = bitmap.0 as f32 / bitmap.1 as f32;
                    assert!((width / height - expected_ratio).abs() < 0.001);
                    assert!((x + width / 2.0 - (viewport.x + viewport.width / 2.0)).abs() < 0.001);
                    assert!(
                        (y + height / 2.0 - (viewport.y + viewport.height / 2.0)).abs() < 0.001
                    );
                    assert!(width <= viewport.width + 0.001 && height <= viewport.height + 0.001);
                    assert!(
                        (width - viewport.width).abs() < 0.001
                            || (height - viewport.height).abs() < 0.001
                    );
                }
                let image = &page.images[0];
                assert_eq!(image.href, resized_page.images[0].href);
                let bytes = book.read(&image.href).unwrap();
                let size = imagesize::blob_size(&bytes).unwrap();
                assert_eq!((size.width, size.height), *bitmap);
                order.push((
                    Locator {
                        spine_index,
                        char_offset: page.start,
                    },
                    image.href.clone(),
                ));
            }
        }
        assert_eq!(order.len(), sizes.len());
        assert_eq!(order[0].1, order[3].1);
        assert_ne!(order[0].0, order[3].0);
        library.open_book(&id, title, 101).unwrap();
        library
            .save_progress(&id, order[3].0, Some(4.0 / 5.0), None)
            .unwrap();
        drop(library);

        let library = Library::open(&database).unwrap();
        let place = library.open_book(&id, title, 102).unwrap();
        let mut book = Epub::open(&path).unwrap();
        let blocks = load_chapter(&mut book, place.spine_index).unwrap();
        let pages = layout_image_pages(&blocks, spread).unwrap();
        assert_eq!(place, order[3].0);
        let index = Page::index_at(&pages, place.char_offset);
        assert_eq!(pages[index].images[0].href, order[3].1);
        assert_eq!(
            library
                .books(Sort::Recent, None)
                .unwrap()
                .into_iter()
                .find(|book| book.id == id)
                .unwrap()
                .progress,
            4.0 / 5.0
        );
    }
}

#[test]
fn a_missing_image_keeps_its_page_and_neighbors() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/image-plates.epub");
    let mut input = zip::ZipArchive::new(File::open(path).unwrap()).unwrap();
    let mut output = zip::ZipWriter::new(tempfile::NamedTempFile::new().unwrap());
    let missing = "OEBPS/plate-1.png";
    for index in 0..input.len() {
        let entry = input.by_index_raw(index).unwrap();
        if entry.name() != missing {
            output.raw_copy_file(entry).unwrap();
        }
    }
    let file = output.finish().unwrap();
    let mut book = Epub::open(file.path()).unwrap();
    let blocks = load_chapter(&mut book, 0).unwrap();
    let layout = ImagePageLayout::Single(Rect {
        x: 0.0,
        y: 60.0,
        width: 402.0,
        height: 733.0,
    });
    let pages = layout_image_pages(&blocks, layout).unwrap();
    assert_eq!(pages.len(), 4);
    assert_eq!(pages[1].images[0].href, missing);
    assert!(book.read(missing).is_err());
    for (page, expected) in pages.iter().zip([0, 1, 2, 3]) {
        assert_eq!(page.start..page.end, expected..expected + 1);
        if expected != 1 {
            let bytes = book.read(&page.images[0].href).unwrap();
            assert!(imagesize::blob_size(&bytes).is_ok());
        }
    }
}

#[test]
fn an_image_with_a_caption_stays_in_text_flow() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/listening.epub");
    let mut book = Epub::open(&path).unwrap();
    let blocks = load_chapter(&mut book, 1).unwrap();
    let layout = ImagePageLayout::Single(Rect {
        x: 0.0,
        y: 0.0,
        width: 402.0,
        height: 733.0,
    });
    assert!(layout_image_pages(&blocks, layout).is_none());
    let captioned = blocks
        .iter()
        .find(|block| {
            matches!(
                &block.kind,
                BlockKind::Image {
                    caption: Some(_),
                    ..
                }
            )
        })
        .unwrap();
    assert!(layout_image_pages(std::slice::from_ref(captioned), layout).is_none());
}
