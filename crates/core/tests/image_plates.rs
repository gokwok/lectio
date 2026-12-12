use std::fs::File;
use std::io::{Cursor, Write};
use std::path::Path;

use image::codecs::jpeg::{JpegDecoder, JpegEncoder};
use image::metadata::Orientation;
use image::{ImageDecoder, ImageEncoder, RgbImage};
use lectio_core::epub::{Epub, PageDirection};
use lectio_core::flow::{BlockKind, Locator, load_chapter};
use lectio_core::library::{Library, ReadingPosition, Sort, StoreEdition};
use lectio_core::store;
use lectio_core::typeset::{ImagePageLayout, Page, Rect, layout_image_pages};

#[test]
fn download_a_fixed_layout_kindle_comic_and_resume_after_redownload() -> anyhow::Result<()> {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let directory = tempfile::tempdir()?;
    let library = Library::open(&directory.path().join("library.sqlite"))?;
    let edition = StoreEdition {
        id: 42,
        hash: "panels".into(),
    };
    // KindleGen 双格式样本含隐藏的分格放大图，第三页用 SVG 包图，末页复用第一张图。
    let file = File::open(fixtures.join("panel-pages.mobi"))?;
    let staged = directory.path().join("lectio-store-download");
    std::fs::write(&staged, store::read_download(file, None, |_| {})?)?;
    let id = library.import_store(&staged, 100, &edition)?;
    let record = library.books(Sort::Recent, None)?.remove(0);
    assert_eq!(record.title, "Panel Pages");
    assert_eq!(record.store_edition.as_ref(), Some(&edition));
    let path = record.file.unwrap();
    let mut book = Epub::open(&path)?;
    assert_eq!(book.page_direction, PageDirection::Rtl);
    assert_eq!(book.spine.len(), 4);
    assert_eq!(book.toc.len(), 4);
    let originals = [
        "lantern-keeper",
        "small-hours",
        "notes-on-rain",
        "lantern-keeper",
    ];
    for (i, original) in originals.into_iter().enumerate() {
        assert_eq!(book.toc[i].href, book.spine[i].href);
        let blocks = load_chapter(&mut book, i)?;
        let [block] = blocks.as_slice() else {
            panic!("expected one visible image on page {i}");
        };
        let BlockKind::Image {
            href,
            caption: None,
            ..
        } = &block.kind
        else {
            panic!("expected an image page");
        };
        let mut source = Epub::open(&fixtures.join(format!("{original}.epub")))?;
        let expected = source.read(&source.cover_image.clone().unwrap())?;
        let image = book.read(href)?;
        assert!(image.starts_with(&expected));
        if i == 0 {
            assert_eq!(image, std::fs::read(record.cover.as_ref().unwrap())?);
        }
    }
    drop(book);
    let place = Locator {
        spine_index: 2,
        char_offset: 0,
    };
    library.open_book(&id, &record.title, 101)?;
    library.save_progress(&id, place, Some(0.5), None)?;
    library.remove_downloads(std::slice::from_ref(&id))?;
    assert!(!path.exists());
    assert_eq!(library.import_store(&staged, 102, &edition)?, id);
    assert_eq!(library.open_book(&id, &record.title, 103)?, place);
    Ok(())
}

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
    let spread = ImagePageLayout::Single(landscape);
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
                for (page, viewport) in [(page, portrait), (resized_page, landscape)] {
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
fn scroll_a_long_strip_and_reopen_at_the_same_panel_in_a_wider_window() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/manga-strip.epub");
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("library.sqlite");
    let mut book = Epub::open(&path).unwrap();
    let blocks = load_chapter(&mut book, 0).unwrap();
    let scroll_at_width = |width| {
        layout_image_pages(
            &blocks,
            ImagePageLayout::Scroll(Rect {
                x: 0.0,
                y: 0.0,
                width,
                height: 750.0,
            }),
        )
        .unwrap()
    };
    let phone = scroll_at_width(400.0);
    let image = &phone[0].images[0];
    assert_eq!(
        image.rect,
        Rect {
            x: 0.0,
            y: 0.0,
            width: 400.0,
            height: 8000.0
        }
    );
    let library = Library::open(&database).unwrap();
    let id = library.import(&path, 100).unwrap();
    let first = library.open_book_position(&id, &book.title, 101).unwrap();
    assert_eq!(first.image_fraction, None);
    let scrolled = ReadingPosition {
        locator: first.locator,
        image_fraction: Some(3600.0 / image.rect.height),
    };
    library
        .save_book_position(&id, scrolled, None, None)
        .unwrap();
    drop(library);

    let library = Library::open(&database).unwrap();
    let resumed = library.open_book_position(&id, &book.title, 102).unwrap();
    let wide = scroll_at_width(800.0);
    let image = &wide[Page::index_at(&wide, resumed.locator.char_offset)].images[0];
    assert_eq!(image.rect.height * resumed.image_fraction.unwrap(), 7200.0);
    let next = Locator {
        spine_index: 0,
        char_offset: wide[1].start,
    };
    library.save_progress(&id, next, None, None).unwrap();
    assert_eq!(
        library.open_book_position(&id, &book.title, 103).unwrap(),
        ReadingPosition {
            locator: next,
            image_fraction: None
        }
    );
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
fn an_exif_rotated_scan_fits_as_a_portrait_page() {
    let scan = RgbImage::from_pixel(120, 60, image::Rgb([42, 83, 120]));
    let mut jpeg = Vec::new();
    let mut encoder = JpegEncoder::new(&mut jpeg);
    encoder
        .set_exif_metadata(
            b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0\x06\0\0\0\0\0\0\0".to_vec(),
        )
        .unwrap();
    encoder.encode_image(&scan).unwrap();
    // APP1 can follow the frame dimensions and lie past the initial probe.
    let app1 = jpeg
        .windows(2)
        .position(|marker| marker == [0xff, 0xe1])
        .unwrap();
    let length = u16::from_be_bytes([jpeg[app1 + 2], jpeg[app1 + 3]]) as usize;
    let exif = jpeg.drain(app1..app1 + 2 + length).collect::<Vec<_>>();
    let scan_start = jpeg
        .windows(2)
        .position(|marker| marker == [0xff, 0xda])
        .unwrap();
    let mut app15 = vec![0xff, 0xef];
    app15.extend_from_slice(&5002u16.to_be_bytes());
    app15.resize(5004, 0);
    drop(jpeg.splice(scan_start..scan_start, app15.into_iter().chain(exif)));
    let mut decoder = JpegDecoder::new(Cursor::new(&jpeg)).unwrap();
    assert_eq!(decoder.dimensions(), (120, 60));
    assert_eq!(decoder.orientation().unwrap(), Orientation::Rotate90);

    let file = tempfile::NamedTempFile::new().unwrap();
    let mut archive = zip::ZipWriter::new(File::create(file.path()).unwrap());
    let options =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    for (name, bytes) in [
        ("mimetype", b"application/epub+zip".as_slice()),
        ("META-INF/container.xml", br#"<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container"><rootfiles><rootfile full-path="book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#),
        ("book.opf", br#"<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="id"><metadata xmlns:dc="http://purl.org/dc/elements/1.1/"><dc:identifier id="id">lectio-rotated-scan</dc:identifier><dc:title>Rotated scan</dc:title><dc:language>en</dc:language></metadata><manifest><item id="page" href="page.xhtml" media-type="application/xhtml+xml"/><item id="scan" href="scan.jpg" media-type="image/jpeg"/></manifest><spine><itemref idref="page"/></spine></package>"#),
        ("page.xhtml", br#"<html xmlns="http://www.w3.org/1999/xhtml"><head><title>Scan</title></head><body><img src="scan.jpg" alt="Page scan"/></body></html>"#),
        ("scan.jpg", &jpeg),
    ] {
        archive.start_file(name, options).unwrap();
        archive.write_all(bytes).unwrap();
    }
    archive.finish().unwrap();
    let mut book = Epub::open(file.path()).unwrap();
    let blocks = load_chapter(&mut book, 0).unwrap();
    let viewport = Rect {
        x: 10.0,
        y: 20.0,
        width: 400.0,
        height: 640.0,
    };
    let pages = layout_image_pages(&blocks, ImagePageLayout::Single(viewport)).unwrap();
    assert_eq!(
        pages[0].images[0].rect,
        Rect {
            x: 50.0,
            y: 20.0,
            width: 320.0,
            height: 640.0
        }
    );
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
