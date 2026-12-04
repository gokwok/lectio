use std::path::PathBuf;

use lectio_core::epub::Epub;
use lectio_core::flow::{BlockKind, Locator, load_chapter};
use lectio_core::library::{Highlight, HighlightStyle, Library};
use lectio_core::selection::word_at;

#[test]
fn reopen_and_edit_highlights_in_book_order() {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/local/mowang-vol1.epub");
    let mut book = Epub::open(&path).unwrap();
    let library_dir =
        std::env::temp_dir().join(format!("lectio-highlights-{}", std::process::id()));
    let db = library_dir.join("library.sqlite");
    let now = 1_796_389_200;
    let library = Library::open(&db).unwrap();
    let id = library.import(&path, now).unwrap();
    library.open_book(&id, &book.title, now).unwrap();
    let mut selections = Vec::new();
    for spine_index in [3, 2] {
        let blocks = load_chapter(&mut book, spine_index).unwrap();
        let paragraph = blocks
            .iter()
            .find(|block| matches!(block.kind, BlockKind::Paragraph { .. }))
            .unwrap();
        let selection = word_at(
            &blocks,
            Locator {
                spine_index,
                char_offset: paragraph.offset,
            },
        )
        .unwrap();
        library
            .add_highlight(
                &id,
                &Highlight {
                    selection,
                    style: HighlightStyle::Yellow,
                    note: None,
                    created_at: now,
                },
            )
            .unwrap();
        selections.push(selection);
    }
    drop(library);

    let mut library = Library::open(&db).unwrap();
    library.open_book(&id, &book.title, now + 86_400).unwrap();
    let highlights = library.highlights(&id).unwrap();
    assert_eq!(
        highlights
            .iter()
            .map(|highlight| highlight.selection)
            .collect::<Vec<_>>(),
        [selections[1], selections[0]],
    );
    let selected = &highlights[0];
    let spine = selected.selection.spine_index();
    let chapter = book
        .toc
        .iter()
        .find(|entry| entry.href == book.spine[spine].href)
        .unwrap();
    assert!(chapter.title.starts_with("第1章"));
    assert!(
        !selected
            .selection
            .text(&load_chapter(&mut book, spine).unwrap())
            .is_empty()
    );
    assert_eq!(selected.created_at, now);
    assert_eq!(selected.style, HighlightStyle::Yellow);
    assert_eq!(selected.note, None);
    library
        .set_highlight_style(&id, selected.selection, HighlightStyle::Green)
        .unwrap();
    library
        .set_highlight_note(&id, selected.selection, Some("Read this again"))
        .unwrap();
    library.add_highlight(&id, selected).unwrap();
    let edited = library.highlights(&id).unwrap();
    assert_eq!(edited[0].style, HighlightStyle::Green);
    assert_eq!(edited[0].note.as_deref(), Some("Read this again"));
    library
        .remove_highlights(&id, &[selected.selection])
        .unwrap();
    assert_eq!(library.highlights(&id).unwrap(), highlights[1..]);
    library.remove_books(std::slice::from_ref(&id)).unwrap();
    assert!(library.highlights(&id).unwrap().is_empty());
    drop(library);
    std::fs::remove_dir_all(library_dir).unwrap();
}
