use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use gpui::{TextRun, TextSystem, WindowTextSystem, black, font, px};
use lectio_core::epub::Epub;
use lectio_core::flow::{BlockKind, Link, Locator, read_chapter, resolve_link};
use lectio_core::library::{Library, Sort, StoreEdition, book_id};
use lectio_core::mobi::{DRM_MESSAGE, DrmProtected};
use lectio_core::typeset::{PageSpec, Rect, Shaped, ShapedGlyph, layout_chapter};

fn main() {
    let shaper = WindowTextSystem::new(Arc::new(TextSystem::new(
        gpui_platform::current_platform(true).text_system(),
    )));
    let fixtures = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures");
    let sandbox = tempfile::tempdir().unwrap();
    let library = Library::open(&sandbox.path().join("library.sqlite")).unwrap();

    for (path, title, headings, prose, kf8) in [
        (
            fixtures.join("kindle-legacy.mobi"),
            "The Ferry at Dusk",
            ["The Last Crossing", "The Quiet Cove"],
            ["At dusk the ferry waited", "The cove was empty"],
            false,
        ),
        (
            fixtures.join("kindle-legacy.azw"),
            "The Ferry at Dusk",
            ["The Last Crossing", "The Quiet Cove"],
            ["At dusk Ada’s ferry waited", "The cove was empty"],
            false,
        ),
        (
            fixtures.join("kindle-orchard.azw3"),
            "The Glass Orchard",
            ["Under Glass", "Winter Pears"],
            ["In the glass orchard", "By morning the orchard"],
            true,
        ),
        (
            fixtures.join("kindle-combo.mobi"),
            "The Glass Orchard",
            ["Under Glass", "Winter Pears"],
            ["In the glass orchard", "By morning the orchard"],
            true,
        ),
    ] {
        let edition = StoreEdition {
            id: 1,
            hash: "self-made-edition".to_owned(),
        };
        // Store downloads use a temporary filename and must still import by content.
        let staged = if path.extension().is_some_and(|ext| ext == "azw") {
            let renamed = sandbox.path().join("staged-download");
            std::fs::copy(&path, &renamed).unwrap();
            Some(renamed)
        } else {
            None
        };
        let start = Instant::now();
        let id = if let Some(staged) = &staged {
            library.import_store(staged, 12, &edition).unwrap()
        } else {
            library.import(&path, 12).unwrap()
        };
        eprintln!(
            "{} import: {:.2?}",
            path.file_name().unwrap().to_string_lossy(),
            start.elapsed()
        );
        let record = library
            .books(Sort::Recent, None)
            .unwrap()
            .into_iter()
            .find(|book| book.id == id)
            .unwrap();
        assert_eq!(record.title, title);
        assert_eq!(record.author.as_deref(), Some("Mara Quill"));
        assert_eq!(record.added_at, 12);
        let epub_path = record.file.unwrap();
        assert_eq!(
            epub_path,
            sandbox.path().join("Books").join(format!("{id}.epub"))
        );
        let reader_id = book_id(&epub_path).unwrap();
        assert_eq!(reader_id, id);
        library.open_book(&reader_id, title, 13).unwrap();
        let place = Locator {
            spine_index: 1,
            char_offset: 0,
        };
        library
            .save_progress(&reader_id, place, Some(0.5), None)
            .unwrap();
        if let Some(staged) = staged {
            library.remove_downloads(std::slice::from_ref(&id)).unwrap();
            assert!(!epub_path.exists());
            assert_eq!(library.import_store(&staged, 14, &edition).unwrap(), id);
        }
        assert_eq!(library.import(&path, 14).unwrap(), id);
        assert_eq!(library.open_book(&reader_id, title, 15).unwrap(), place);
        let mut book = Epub::open(&epub_path).unwrap();
        assert_eq!(book.language.as_deref(), Some("en-US"));
        assert_eq!(book.spine.len(), 2);
        assert_eq!(
            book.toc
                .iter()
                .map(|entry| entry.title.as_str())
                .collect::<Vec<_>>(),
            headings
        );
        assert_eq!(book.toc[1].depth, usize::from(kf8));
        let cover = book.cover_image.clone().unwrap();
        assert_eq!(
            std::fs::read(record.cover.unwrap()).unwrap(),
            book.read(&cover).unwrap()
        );
        if kf8 {
            let css = String::from_utf8(book.read("flow-1.css").unwrap()).unwrap();
            assert!(css.contains("url(image-0.jpg)"), "{css}");
        }

        let mut shape = |text: &str, _, size| {
            let run = TextRun {
                len: text.len(),
                font: font("Georgia"),
                color: black(),
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let line = shaper.layout_line(text, px(size), &[run], None);
            Shaped {
                width: line.width.into(),
                ascent: line.ascent.into(),
                descent: line.descent.into(),
                glyphs: line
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
        let spec = PageSpec {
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
            heading_font: 0,
        };
        for (i, expected) in prose.into_iter().enumerate() {
            let chapter = read_chapter(&mut book, i).unwrap();
            assert!(
                matches!(&chapter.blocks[0].kind, BlockKind::Heading { title, .. } if title == headings[i])
            );
            let paragraph = chapter.blocks.iter().find(|block|
                matches!(&block.kind, BlockKind::Paragraph { text, .. } if text.starts_with(expected))
            ).unwrap();
            if kf8 && i == 1 {
                assert!(matches!(
                    paragraph.kind,
                    BlockKind::Paragraph { centered: true, .. }
                ));
            }
            let pages = layout_chapter(&chapter.blocks, &spec, &mut shape);
            assert!(
                pages[0]
                    .runs
                    .iter()
                    .flat_map(|run| &run.glyphs)
                    .any(|glyph| glyph.offset == paragraph.offset)
            );
            let entry = &book.toc[i];
            let toc_link = Link {
                range: 0..0,
                href: entry.href.clone(),
                fragment: entry.fragment.clone(),
            };
            let locator = resolve_link(&mut book, &toc_link).unwrap().unwrap();
            assert_eq!(locator.spine_index, i);
            assert_eq!(locator.char_offset, chapter.blocks[0].offset);
            assert!(
                chapter
                    .anchors
                    .iter()
                    .any(|(id, _)| Some(id) == toc_link.fragment.as_ref())
            );
            if i == 0 {
                let jump = resolve_link(&mut book, chapter.links.first().unwrap())
                    .unwrap()
                    .unwrap();
                assert_eq!(jump.spine_index, 1);
                assert_eq!(jump.char_offset, 0);
            } else {
                assert!(
                    pages
                        .iter()
                        .any(|page| page.images.iter().any(|image| image.href == cover))
                );
            }
        }
    }

    let count = library.books(Sort::Recent, None).unwrap().len();
    let protected = fixtures.join("kindle-protected.mobi");
    let kfx = sandbox.path().join("kindle-container.azw");
    std::fs::write(&kfx, b"CONT\0\0\0\0").unwrap();
    let drm_flags = sandbox.path().join("drm-flags.mobi");
    let mut flags = std::fs::read(&protected).unwrap();
    let header = u32::from_be_bytes(flags[78..82].try_into().unwrap()) as usize;
    flags[header + 12..header + 14].fill(0);
    flags[header + 0xb7] = 1;
    std::fs::write(&drm_flags, flags).unwrap();
    for path in [protected, drm_flags, kfx] {
        let start = Instant::now();
        let error = library.import(&path, 12).unwrap_err();
        assert!(error.is::<DrmProtected>());
        assert_eq!(error.to_string(), DRM_MESSAGE);
        eprintln!(
            "{} rejection: {:.2?}",
            path.file_name().unwrap().to_string_lossy(),
            start.elapsed()
        );
    }
    assert_eq!(library.books(Sort::Recent, None).unwrap().len(), count);

    let mut local_count = 0;
    if let Ok(local) = std::fs::read_dir(fixtures.join("local")) {
        for path in local.map(|entry| entry.unwrap().path()).filter(|path| {
            path.extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    ext.eq_ignore_ascii_case("mobi") || ext.eq_ignore_ascii_case("azw3")
                })
        }) {
            let id = library
                .import(&path, 12)
                .unwrap_or_else(|error| panic!("{}: {error:#}", path.display()));
            let mut book =
                Epub::open(&sandbox.path().join("Books").join(format!("{id}.epub"))).unwrap();
            let mut text_found = false;
            for i in 0..book.spine.len() {
                text_found |= read_chapter(&mut book, i)
                    .unwrap()
                    .blocks
                    .iter()
                    .any(|block| {
                        matches!(
                            &block.kind,
                            BlockKind::Heading { .. } | BlockKind::Paragraph { .. }
                        )
                    });
            }
            assert!(text_found, "{}", path.display());
            local_count += 1;
        }
    }
    if local_count == 0 {
        eprintln!("kindle: no local MOBI/AZW3 fixtures");
    }
}
