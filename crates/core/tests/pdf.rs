#![cfg(target_os = "macos")]

use std::path::Path;
use std::process::Command;

use lectio_core::flow::Locator;
use lectio_core::library::{BookFormat, Library, PdfImport, Sort};

#[test]
fn import_pdf_and_reopen_on_the_saved_page() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/tideline-atlas.pdf");
    let directory = tempfile::tempdir().unwrap();
    let database = directory.path().join("library.sqlite");
    let cover = directory.path().join("first-page.png");

    // Use the system PDF parser at the import boundary, where the app supplies the metadata.
    let metadata = Command::new("swift")
        .args([
            "-e",
            r#"
            import Foundation
            import CoreGraphics
            let path = ProcessInfo.processInfo.environment["LECTIO_FIXTURE_PDF"]!
            let pdf = CGPDFDocument(URL(fileURLWithPath: path) as CFURL)!
            for key in ["Title", "Author"] {
                var text: CGPDFStringRef?
                precondition(CGPDFDictionaryGetString(pdf.info!, key, &text))
                print(CGPDFStringCopyTextString(text!)!)
            }
            print(pdf.numberOfPages)
            "#,
        ])
        .env("LECTIO_FIXTURE_PDF", &source)
        .output()
        .unwrap();
    assert!(
        metadata.status.success(),
        "{}",
        String::from_utf8_lossy(&metadata.stderr)
    );
    let metadata = String::from_utf8(metadata.stdout).unwrap();
    let fields: Vec<_> = metadata.lines().collect();
    assert_eq!(fields, ["Tideline Atlas", "Lina Chen", "6"]);
    let [title, author, pages] = fields.as_slice() else {
        panic!("expected Title, Author and page count");
    };
    assert!(
        Command::new("sips")
            .args(["-s", "format", "png", "-Z", "128"])
            .arg(&source)
            .arg("--out")
            .arg(&cover)
            .output()
            .unwrap()
            .status
            .success()
    );
    let cover_png = std::fs::read(cover).unwrap();
    let import = || PdfImport {
        title: Some(title),
        author: Some(author),
        pages: pages.parse().unwrap(),
        cover_png: &cover_png,
    };

    let library = Library::open(&database).unwrap();
    let id = library.import_pdf(&source, 100, import(), None).unwrap();
    let books = library.books(Sort::Recent, None).unwrap();
    let [book] = books.as_slice() else {
        panic!("expected one imported PDF");
    };
    assert_eq!(book.format, BookFormat::Pdf { pages: 6 });
    assert_eq!(book.title, "Tideline Atlas");
    assert_eq!(book.author.as_deref(), Some("Lina Chen"));
    let stored_pdf = directory.path().join(format!("Books/{id}.pdf"));
    assert_eq!(book.file.as_deref(), Some(stored_pdf.as_path()));
    assert_eq!(
        std::fs::read(stored_pdf).unwrap(),
        std::fs::read(&source).unwrap()
    );
    assert_eq!(
        std::fs::read(book.cover.as_ref().unwrap()).unwrap(),
        cover_png
    );
    library.open_book(&id, &book.title, 101).unwrap();
    library
        .save_pdf_page(&id, 3, Some("Across the inlet"))
        .unwrap();
    drop(library);

    let library = Library::open(&database).unwrap();
    let position = library.open_book(&id, &book.title, 102).unwrap();
    assert_eq!(
        position,
        Locator {
            spine_index: 3,
            char_offset: 0,
        }
    );
    let books = library.books(Sort::Recent, None).unwrap();
    assert_eq!(books[0].progress, 4.0 / 6.0);
    assert_eq!(books[0].chapter_title.as_deref(), Some("Across the inlet"));

    let renamed = directory.path().join("renamed.PDF");
    std::fs::copy(&source, &renamed).unwrap();
    assert_eq!(
        library.import_pdf(&renamed, 103, import(), None).unwrap(),
        id
    );
    let books = library.books(Sort::Recent, None).unwrap();
    assert_eq!(books.len(), 1);
    assert_eq!(books[0].added_at, 100);
    assert_eq!(books[0].progress, 4.0 / 6.0);

    library.save_pdf_page(&id, 0, None).unwrap();
    let books = library.books(Sort::Recent, None).unwrap();
    assert_eq!(books[0].progress, 1.0 / 6.0);
    assert_eq!(books[0].chapter_title, None);
}
