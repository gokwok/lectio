use std::path::{Path, PathBuf};

use lectio_core::flow::Locator;
use lectio_core::library::{
    Appearance, Bookmark, CollectionKind, Dimming, Library, LibraryView, PageTurn, Profile,
    ReaderSettings, ReadingDay, ShellState, Sort, StoreEdition, Tab, book_id,
};
use rusqlite::Connection;

// 三本自制小书由 fixtures/make-epubs.py 生成，书名、作者各不相同。
fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures")
        .join(name)
}

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lectio-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn titles(library: &Library, sort: Sort, collection: Option<i64>) -> Vec<String> {
    library
        .books(sort, collection)
        .unwrap()
        .into_iter()
        .map(|book| book.title)
        .collect()
}

fn counts(library: &Library) -> Vec<(String, usize)> {
    library
        .collections()
        .unwrap()
        .into_iter()
        .filter(|collection| !collection.hidden)
        .map(|collection| (collection.name, collection.count))
        .collect()
}

#[test]
fn import_sort_collect_and_remove_books() {
    let dir = temp_dir("library");
    let path = dir.join("library.sqlite");
    let library = Library::open(&path).unwrap();
    let now = 1_796_389_200;
    let lantern = library
        .import(&fixture("lantern-keeper.epub"), now)
        .unwrap();
    let small = library
        .import(&fixture("small-hours.epub"), now + 1)
        .unwrap();
    let rain = library
        .import(&fixture("notes-on-rain.epub"), now + 2)
        .unwrap();
    assert_eq!(
        library
            .import(&fixture("lantern-keeper.epub"), now + 3)
            .unwrap(),
        lantern,
        "同一本书再导入还是同一条记录"
    );
    assert!(
        library.import(&fixture("make-epubs.py"), now).is_err(),
        "不是 EPUB 的文件不进书库"
    );

    let books = library.books(Sort::Manual, None).unwrap();
    assert_eq!(books.len(), 3);
    let first = &books[0];
    assert_eq!(first.id, rain, "手动排序时新导入的在最前");
    assert_eq!(first.author.as_deref(), Some("Ivy Chen"));
    assert_eq!(first.last_opened_at, None, "没打开过的书显示 NEW");
    assert_eq!(first.added_at, now + 2);
    assert_eq!(
        std::fs::read(first.file.as_ref().unwrap()).unwrap(),
        std::fs::read(fixture("notes-on-rain.epub")).unwrap()
    );
    assert_eq!(first.file, Some(dir.join(format!("Books/{rain}.epub"))));
    let cover = std::fs::read(first.cover.as_ref().unwrap()).unwrap();
    assert_eq!(&cover[..3], [0xFF, 0xD8, 0xFF], "封面抽出来是 JPEG");

    assert_eq!(
        titles(&library, Sort::Title, None),
        ["Notes on Rain", "Small Hours", "The Lantern Keeper"]
    );
    assert_eq!(
        titles(&library, Sort::Author, None),
        ["Small Hours", "Notes on Rain", "The Lantern Keeper"]
    );
    library
        .open_book(&lantern, "The Lantern Keeper", now + 10)
        .unwrap();
    assert_eq!(
        titles(&library, Sort::Recent, None),
        ["The Lantern Keeper", "Notes on Rain", "Small Hours"],
        "最近打开的在前，没打开过的按导入时间"
    );

    let chapter_two = Locator {
        spine_index: 1,
        char_offset: 3,
    };
    library
        .save_progress(
            &lantern,
            Locator {
                spine_index: 1,
                char_offset: 0,
            },
            Some(0.5),
            Some("Two"),
        )
        .unwrap();
    library
        .save_progress(&lantern, chapter_two, None, Some("Two"))
        .unwrap();
    library
        .import(&fixture("lantern-keeper.epub"), now + 20)
        .unwrap();
    drop(library);
    let library = Library::open(&path).unwrap();
    let reopened = library
        .open_book(&lantern, "The Lantern Keeper", now + 30)
        .unwrap();
    assert_eq!(reopened, chapter_two, "再导入不动读到的位置");
    let lantern_book = library
        .books(Sort::Recent, None)
        .unwrap()
        .into_iter()
        .find(|book| book.id == lantern)
        .unwrap();
    assert_eq!(lantern_book.progress, 0.5, "算不出百分比时留着上次的");
    assert_eq!(lantern_book.chapter_title.as_deref(), Some("Two"));
    assert_eq!(lantern_book.added_at, now, "再导入不改加入时间");

    assert_eq!(
        counts(&library),
        [
            ("Want to Read".to_string(), 0),
            ("Finished".to_string(), 0),
            ("Books".to_string(), 3),
            ("Downloaded".to_string(), 3),
        ]
    );
    let collections = library.collections().unwrap();
    let want_to_read = collections[0].id;
    let books_collection = collections[2].id;
    assert_eq!(collections[0].kind, CollectionKind::WantToRead);
    let holiday = library
        .save_collection(
            None,
            "Holiday",
            "To read on the train",
            &[lantern.clone(), small.clone()],
            &[],
            now,
        )
        .unwrap();
    library
        .add_to_collection(holiday, std::slice::from_ref(&small), now)
        .unwrap();
    library
        .add_to_collection(want_to_read, std::slice::from_ref(&rain), now)
        .unwrap();
    assert!(
        library
            .add_to_collection(books_collection, std::slice::from_ref(&rain), now)
            .is_err(),
        "Books 的成员由书库决定"
    );
    assert_eq!(
        titles(&library, Sort::Title, Some(holiday)),
        ["Small Hours", "The Lantern Keeper"]
    );
    let coast = library
        .save_collection(None, "Coast", "", std::slice::from_ref(&lantern), &[], now)
        .unwrap();
    let reopened = Library::open(&dir.join("library.sqlite")).unwrap();
    assert_eq!(
        reopened.user_memberships().unwrap()[&lantern],
        [holiday, coast]
    );
    assert_eq!(
        reopened
            .collections()
            .unwrap()
            .iter()
            .find(|c| c.id == holiday)
            .unwrap()
            .description,
        "To read on the train"
    );
    reopened
        .save_collection(
            Some(coast),
            "Coastal notes",
            "A field notebook",
            std::slice::from_ref(&rain),
            std::slice::from_ref(&lantern),
            now,
        )
        .unwrap();
    assert!(
        reopened
            .save_collection(
                Some(coast),
                "Incomplete edit",
                "",
                &["missing".into()],
                &[],
                now
            )
            .is_err()
    );
    let coast_details = library
        .collections()
        .unwrap()
        .into_iter()
        .find(|c| c.id == coast)
        .unwrap();
    assert_eq!(
        (
            coast_details.name.as_str(),
            coast_details.description.as_str()
        ),
        ("Coastal notes", "A field notebook")
    );
    assert_eq!(
        titles(&library, Sort::Title, Some(coast)),
        ["Notes on Rain"]
    );
    let memberships = library.user_memberships().unwrap();
    assert_eq!(memberships[&rain], [coast]);
    assert_eq!(memberships[&lantern], [holiday]);
    library.remove_collection(coast).unwrap();
    drop(reopened);
    assert_eq!(
        titles(&library, Sort::Title, Some(books_collection)).len(),
        3
    );
    assert_eq!(
        counts(&library),
        [
            ("Want to Read".to_string(), 1),
            ("Finished".to_string(), 0),
            ("Books".to_string(), 3),
            ("Downloaded".to_string(), 3),
            ("Holiday".to_string(), 2),
        ]
    );

    library
        .add_bookmark(
            &small,
            Bookmark {
                locator: chapter_two,
                created_at: now,
            },
        )
        .unwrap();
    let small_files = library
        .books(Sort::Title, None)
        .unwrap()
        .into_iter()
        .find(|book| book.id == small)
        .map(|book| (book.file.unwrap(), book.cover.unwrap()))
        .unwrap();
    library.remove_books(std::slice::from_ref(&small)).unwrap();
    assert!(!small_files.0.exists() && !small_files.1.exists());
    assert_eq!(
        titles(&library, Sort::Title, None),
        ["Notes on Rain", "The Lantern Keeper"]
    );
    assert_eq!(
        titles(&library, Sort::Title, Some(holiday)),
        ["The Lantern Keeper"]
    );
    assert!(library.bookmarks(&small).unwrap().is_empty());

    library.remove_collection(want_to_read).unwrap();
    library.remove_collection(holiday).unwrap();
    assert_eq!(
        counts(&library),
        [
            ("Finished".to_string(), 0),
            ("Books".to_string(), 2),
            ("Downloaded".to_string(), 2),
        ],
        "系统分类藏起来，用户分类删掉"
    );
    assert_eq!(titles(&library, Sort::Title, None).len(), 2, "书都还在");
    library.show_collection(want_to_read).unwrap();
    assert_eq!(
        counts(&library)[0],
        ("Want to Read".to_string(), 1),
        "藏起来的系统分类放回来，里面的书还在"
    );

    let defaults = ShellState {
        tab: Tab::Library,
        view: LibraryView::Grid,
        sort: Sort::Manual,
        open_book: None,
    };
    assert_eq!(library.shell_state(defaults.clone()).unwrap(), defaults);
    let chosen = ShellState {
        tab: Tab::Radio,
        view: LibraryView::List,
        sort: Sort::Title,
        open_book: Some(lantern.clone()),
    };
    library.save_shell_state(&chosen).unwrap();
    drop(library);
    let path = dir.join("library.sqlite");
    let library = Library::open(&path).unwrap();
    assert_eq!(library.shell_state(defaults.clone()).unwrap(), chosen);
    Connection::open(&path)
        .unwrap()
        .execute("UPDATE shell SET tab = 'audiobooks' WHERE id = 0", [])
        .unwrap();
    assert_eq!(library.shell_state(defaults).unwrap(), chosen);
    drop(library);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// 升级前的书库：只有阅读进度、书签和设置，书由 LECTIO_BOOK 直接打开，没有文件记录。
/// 建表语句照抄 user_version 1、2 时的原文。
fn create_v2_library(path: &Path, id: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let db = Connection::open(path).unwrap();
    db.execute_batch(
        "CREATE TABLE books (
             id TEXT PRIMARY KEY,
             title TEXT NOT NULL,
             spine_index INTEGER NOT NULL,
             char_offset INTEGER NOT NULL,
             opened_at INTEGER NOT NULL
         );
         CREATE TABLE bookmarks (
             book_id TEXT NOT NULL REFERENCES books(id),
             spine_index INTEGER NOT NULL,
             char_offset INTEGER NOT NULL,
             created_at INTEGER NOT NULL,
             PRIMARY KEY (book_id, spine_index, char_offset)
         );
         CREATE TABLE settings (
             id INTEGER PRIMARY KEY CHECK (id = 0),
             theme TEXT NOT NULL,
             font_size REAL NOT NULL,
             page_turn TEXT NOT NULL
         );
         PRAGMA user_version = 2;",
    )
    .unwrap();
    db.execute(
        "INSERT INTO books VALUES (?1, 'The Lantern Keeper', 1, 7, 1796000000)",
        [id],
    )
    .unwrap();
    db.execute("INSERT INTO bookmarks VALUES (?1, 1, 7, 1796000100)", [id])
        .unwrap();
    db.execute_batch("INSERT INTO settings VALUES (0, 'Quiet', 22.0, 'scroll');")
        .unwrap();
}

#[test]
fn upgrade_a_v2_library_and_keep_reading() {
    let dir = temp_dir("upgrade");
    let path = dir.join("library.sqlite");
    let source = fixture("lantern-keeper.epub");
    let id = book_id(&source).unwrap();
    create_v2_library(&path, &id);
    let saved = Locator {
        spine_index: 1,
        char_offset: 7,
    };

    let mut library = Library::open(&path).unwrap();
    assert!(
        library.books(Sort::Recent, None).unwrap().is_empty(),
        "没导入过文件的老记录不在书库里显示"
    );
    let defaults = ReaderSettings {
        theme: "Calm".to_string(),
        font_size: 20.2,
        page_turn: PageTurn::Curl,
        appearance: Appearance::Light,
        line_guide: false,
        dimming: Dimming::High,
    };
    let mut settings = ReaderSettings {
        theme: "Quiet".to_string(),
        font_size: 22.0,
        page_turn: PageTurn::Scroll,
        appearance: Appearance::Light,
        line_guide: false,
        dimming: Dimming::High,
    };
    assert_eq!(library.reader_settings(defaults.clone()).unwrap(), settings);
    for (line_guide, dimming) in [
        (true, Dimming::High),
        (true, Dimming::Medium),
        (true, Dimming::Low),
        (true, Dimming::None),
        (false, Dimming::Low),
    ] {
        settings.line_guide = line_guide;
        settings.dimming = dimming;
        library.save_reader_settings(&settings).unwrap();
        drop(library);
        library = Library::open(&path).unwrap();
        let fallback = ReaderSettings {
            line_guide: !line_guide,
            dimming: match dimming {
                Dimming::High => Dimming::None,
                Dimming::Medium | Dimming::Low | Dimming::None => Dimming::High,
            },
            ..defaults.clone()
        };
        assert_eq!(library.reader_settings(fallback).unwrap(), settings);
    }
    drop(library);
    let db = Connection::open(&path).unwrap();
    db.execute(
        "UPDATE line_guide SET enabled = 1, dimming = 'future' WHERE id = 0",
        [],
    )
    .unwrap();
    drop(db);
    let library = Library::open(&path).unwrap();
    assert_eq!(
        library.reader_settings(defaults).unwrap(),
        ReaderSettings {
            line_guide: true,
            dimming: Dimming::High,
            ..settings
        }
    );

    // 启动时把包里的书重新导入：同一个 id，补上文件，进度和书签照旧。
    library.import(&source, 1_796_400_000).unwrap();
    let books = library.books(Sort::Recent, None).unwrap();
    assert_eq!(books.len(), 1);
    assert_eq!(
        books[0].added_at, 1_796_000_000,
        "加入时间沿用老记录的打开时间"
    );
    assert_eq!(books[0].last_opened_at, Some(1_796_000_000));
    assert_eq!(books[0].author.as_deref(), Some("Mara Quill"));
    assert_eq!(
        library
            .open_book(&id, "The Lantern Keeper", 1_796_400_100)
            .unwrap(),
        saved
    );
    assert_eq!(
        library.bookmarks(&id).unwrap(),
        [Bookmark {
            locator: saved,
            created_at: 1_796_000_100,
        }]
    );
    library.remove_books(std::slice::from_ref(&id)).unwrap();
    assert!(library.bookmarks(&id).unwrap().is_empty());
    drop(library);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn upgrade_a_v4_library_and_keep_store_edition_after_reopening() {
    let dir = temp_dir("store-edition");
    let path = dir.join("library.sqlite");
    let lantern = fixture("lantern-keeper.epub");
    let library = Library::open(&path).unwrap();
    let id = library.import(&lantern, 1).unwrap();
    library.rename_book(&id, "Evening reading").unwrap();
    let progress = Locator {
        spine_index: 1,
        char_offset: 7,
    };
    library
        .save_progress(&id, progress, Some(0.5), None)
        .unwrap();
    drop(library);

    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        "ALTER TABLE books DROP COLUMN image_fraction;
         ALTER TABLE collections DROP COLUMN description;
         ALTER TABLE books DROP COLUMN chapter_title;
         DROP TABLE page_folios;
         DROP TABLE download_settings;
         DELETE FROM collections WHERE system = 'downloaded';
         ALTER TABLE books DROP COLUMN managed_download;
         DROP INDEX books_store_edition;
         ALTER TABLE books DROP COLUMN store_id;
         ALTER TABLE books DROP COLUMN store_hash;
         ALTER TABLE reading_goals DROP COLUMN coaching_minute;
         UPDATE reading_goals SET coaching_hour = 19;
         PRAGMA user_version = 4;",
    )
    .unwrap();
    drop(db);

    let edition = StoreEdition {
        id: u64::MAX,
        hash: "first-edition".into(),
    };
    let other = StoreEdition {
        id: edition.id,
        hash: "second-edition".into(),
    };
    let library = Library::open(&path).unwrap();
    assert!(
        library.books(Sort::Title, None).unwrap()[0]
            .store_edition
            .is_none()
    );
    assert_eq!(library.import_store(&lantern, 2, &edition).unwrap(), id);
    let other_id = library
        .import_store(&fixture("small-hours.epub"), 3, &other)
        .unwrap();
    assert_ne!(id, other_id);
    library.import(&lantern, 4).unwrap();
    drop(library);

    let library = Library::open(&path).unwrap();
    let books = library.books(Sort::Title, None).unwrap();
    assert_eq!(books.len(), 2);
    assert_eq!(books[0].title, "Evening reading");
    assert_eq!(books[0].store_edition.as_ref(), Some(&edition));
    assert_eq!(books[1].store_edition.as_ref(), Some(&other));
    let other_file = books[1].file.as_ref().unwrap();
    let other_cover = books[1].cover.as_ref().unwrap();
    library
        .save_progress(&other_id, progress, Some(0.5), None)
        .unwrap();
    let downloaded = library
        .collections()
        .unwrap()
        .into_iter()
        .find(|collection| collection.kind == CollectionKind::Downloaded)
        .unwrap();
    assert_eq!(downloaded.count, 2);
    library.set_remove_downloads_when_finished(true).unwrap();
    library
        .set_finished(&[id.clone(), other_id.clone()], Some(5))
        .unwrap();
    assert!(!other_file.exists());
    assert!(other_cover.exists());
    assert_eq!(
        titles(&library, Sort::Title, Some(downloaded.id)),
        ["Evening reading"]
    );
    assert_eq!(
        titles(&library, Sort::Title, None),
        ["Evening reading", "Small Hours"]
    );
    library.set_remove_downloads_when_finished(false).unwrap();
    assert_eq!(
        library
            .import_store(&fixture("small-hours.epub"), 6, &other)
            .unwrap(),
        other_id,
    );
    assert!(other_file.exists());
    assert_eq!(
        library.open_book(&other_id, "Small Hours", 7).unwrap(),
        progress
    );
    assert_eq!(
        library.open_book(&id, "Evening reading", 5).unwrap(),
        progress
    );
    library.remove_books(&[id]).unwrap();
    assert_eq!(
        library.books(Sort::Title, None).unwrap()[0]
            .store_edition
            .as_ref(),
        Some(&other)
    );
    let db = Connection::open(&path).unwrap();
    let version: u32 = db
        .pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap();
    assert_eq!(version, 11);
    let reminder = db.query_row(
        "SELECT coaching_hour, coaching_minute FROM reading_goals WHERE id = 0",
        [],
        |row| Ok((row.get::<_, u8>(0)?, row.get::<_, u8>(1)?)),
    );
    assert_eq!(reminder.unwrap(), (19, 0));
    drop(db);
    drop(library);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn continue_reading_and_finish_a_book_this_year() {
    let dir = temp_dir("reading-goals");
    let path = dir.join("library.sqlite");
    let book = fixture("lantern-keeper.epub");
    // A Sunday midnight in the reader's local calendar.
    let sunday = 1_798_310_400;
    let local_day = |time: i64| {
        let day = (time - sunday).div_euclid(86_400);
        let start = sunday + day * 86_400;
        ReadingDay {
            start,
            end: start + 86_400,
            weekday: day.rem_euclid(7) as usize,
        }
    };
    let library = Library::open(&path).unwrap();
    let id = library.import(&book, sunday - 600).unwrap();
    library
        .open_book(&id, "The Lantern Keeper", sunday - 300)
        .unwrap();
    let session = library.begin_reading(&id, sunday - 300).unwrap();
    library.checkpoint_reading(session, sunday + 180).unwrap();
    drop(library);

    // A v3 library can already contain reading sessions.
    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        "ALTER TABLE books DROP COLUMN image_fraction;
         ALTER TABLE collections DROP COLUMN description;
         ALTER TABLE books DROP COLUMN chapter_title;
         DROP TABLE page_folios;
         DROP TABLE download_settings;
         DELETE FROM collections WHERE system = 'downloaded';
         ALTER TABLE books DROP COLUMN managed_download;
         DROP INDEX books_store_edition;
         ALTER TABLE books DROP COLUMN store_id;
         ALTER TABLE books DROP COLUMN store_hash;
         ALTER TABLE books DROP COLUMN display_title;
         ALTER TABLE books DROP COLUMN hidden_from_continue;
         DROP TABLE reading_goals;
         PRAGMA user_version = 3;",
    )
    .unwrap();
    drop(db);
    let library = Library::open(&path).unwrap();
    assert_eq!(
        library.books(Sort::Recent, None).unwrap()[0].chapter_title,
        None
    );
    let goals = library.reading_goals(sunday + 180, local_day).unwrap();
    assert_eq!(goals.settings.daily_minutes, 5);
    assert_eq!(goals.week_seconds, [180, 0, 0, 0, 0, 0, 0]);
    assert_eq!((goals.streak, goals.record), (1, 1));

    library
        .open_book(&id, "The Lantern Keeper", sunday + 200)
        .unwrap();
    let session = library.begin_reading(&id, sunday + 200).unwrap();
    library.checkpoint_reading(session, sunday + 320).unwrap();
    let session = library.begin_reading(&id, sunday + 300).unwrap();
    library.checkpoint_reading(session, sunday + 320).unwrap();
    let goals = library.reading_goals(sunday + 320, local_day).unwrap();
    assert_eq!(goals.week_seconds[goals.weekday], 5 * 60);
    assert_eq!((goals.streak, goals.record), (2, 2));
    let next_week = library
        .reading_goals(sunday + 7 * 86_400, local_day)
        .unwrap();
    assert_eq!((next_week.streak, next_week.record), (0, 2));

    library.hide_from_continue(&id).unwrap();
    assert!(library.books(Sort::Recent, None).unwrap()[0].hidden_from_continue);
    library
        .open_book(&id, "The Lantern Keeper", sunday + 400)
        .unwrap();
    assert!(!library.books(Sort::Recent, None).unwrap()[0].hidden_from_continue);
    library.rename_book(&id, "Lantern").unwrap();
    library.import(&book, sunday + 450).unwrap();
    library
        .set_finished(std::slice::from_ref(&id), Some(sunday + 500))
        .unwrap();
    let finished = library
        .books_read_this_year(sunday - 86_400, sunday + 501)
        .unwrap();
    assert_eq!(finished.len(), 1);
    assert_eq!(finished[0].title, "Lantern");
    assert!(
        library
            .books_read_this_year(sunday + 501, sunday + 600)
            .unwrap()
            .is_empty()
    );
    let mut settings = goals.settings;
    settings.daily_minutes = 10;
    settings.coaching_time = Some((19, 37));
    library.save_reading_goals(settings).unwrap();
    drop(library);
    let library = Library::open(&path).unwrap();
    assert_eq!(
        library
            .reading_goals(sunday + 600, local_day)
            .unwrap()
            .settings,
        settings
    );
    drop(library);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn rename_and_replace_the_avatar_then_reopen() {
    let dir = temp_dir("profile");
    let path = dir.join("library.sqlite");
    let library = Library::open(&path).unwrap();
    assert_eq!(library.profile().unwrap(), Profile::default());

    library.set_profile_name(Some("  林间读者 ")).unwrap();
    library.set_profile_avatar(Some(b"first")).unwrap();
    let first = library.profile().unwrap().avatar.unwrap();
    library.set_profile_avatar(Some(b"second")).unwrap();
    drop(library);

    let library = Library::open(&path).unwrap();
    let profile = library.profile().unwrap();
    assert_eq!(profile.name.as_deref(), Some("林间读者"));
    let second = profile.avatar.unwrap();
    assert_ne!(first, second);
    assert!(!first.exists());
    assert_eq!(std::fs::read(&second).unwrap(), b"second");

    library.set_profile_name(Some("   ")).unwrap();
    library.set_profile_avatar(None).unwrap();
    assert_eq!(library.profile().unwrap(), Profile::default());
    assert!(!second.exists());
}

#[test]
fn each_book_keeps_its_own_reader_settings() {
    let dir = temp_dir("book-settings");
    let path = dir.join("library.sqlite");
    let defaults = ReaderSettings {
        theme: "Original".to_string(),
        font_size: 20.0,
        page_turn: PageTurn::Curl,
        appearance: Appearance::Light,
        line_guide: false,
        dimming: Dimming::High,
    };
    let library = Library::open(&path).unwrap();
    let first = library
        .import(&fixture("notes-on-rain.epub"), 1_796_000_000)
        .unwrap();
    let second = library
        .import(&fixture("small-hours.epub"), 1_796_000_001)
        .unwrap();
    assert_eq!(
        library.book_settings(&first, defaults.clone()).unwrap(),
        defaults
    );

    // 第二本先读过、存下了自己那份，然后第一本改字号和主题。
    library.save_book_settings(&second, &defaults).unwrap();
    let changed = ReaderSettings {
        theme: "Quiet".to_string(),
        font_size: 24.0,
        ..defaults.clone()
    };
    library.save_book_settings(&first, &changed).unwrap();
    assert_eq!(
        library.book_settings(&second, defaults.clone()).unwrap(),
        defaults
    );

    drop(library);
    let library = Library::open(&path).unwrap();
    assert_eq!(
        library.book_settings(&first, defaults.clone()).unwrap(),
        changed
    );
    assert_eq!(
        library.book_settings(&second, defaults.clone()).unwrap(),
        defaults
    );
    let third = library
        .import(&fixture("lantern-keeper.epub"), 1_796_000_002)
        .unwrap();
    assert_eq!(library.book_settings(&third, defaults).unwrap(), changed);
    drop(library);
    std::fs::remove_dir_all(&dir).unwrap();
}
