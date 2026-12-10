use std::collections::HashMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OptionalExtension, Row, params};
use sha2::{Digest, Sha256};

use crate::dubbing::{Clip, DEFAULT_VOICE_MODEL, DubbingSettings};
use crate::epub::{Epub, PageDirection};
use crate::flow::Locator;
use crate::mobi;
use crate::selection::Selection;

/// 本机书库：一个目录，里面是 SQLite 文件 `library.sqlite`、导入的书 `Books/<id>.<格式>` 和抽出来的封面
/// `Covers/<id>.<扩展名>`。SQLite 记着书的元数据、读到哪里、书签、分类和设置。
/// `Locator` 的 (spine_index, char_offset) 原样存盘，所以 `flow` 的字符偏移算法从此是存盘格式。
/// 文件路径存成相对书库目录的：iOS 每次装新版本，App 容器的绝对路径都会变。
pub struct Library {
    db: Connection,
    root: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ReadingPosition {
    pub locator: Locator,
    /// Fraction of this image above the top of the scroll viewport.
    pub image_fraction: Option<f32>,
}

/// 书库里的一本书。`file`、`cover` 已经接上书库目录，是绝对路径。
#[derive(Clone, Debug, PartialEq)]
pub struct Book {
    pub id: String,
    pub title: String,
    pub author: Option<String>,
    pub file: Option<PathBuf>,
    pub format: BookFormat,
    pub cover: Option<PathBuf>,
    pub added_at: i64,
    /// 从没打开过时是 None，书库里显示 NEW。
    pub last_opened_at: Option<i64>,
    /// 读到全书的几分之几，0 到 1。
    pub progress: f64,
    pub chapter_title: Option<String>,
    pub finished_at: Option<i64>,
    pub hidden_from_continue: bool,
    pub store_edition: Option<StoreEdition>,
    pub managed_download: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BookFormat {
    Epub,
    Pdf { pages: usize },
}

pub struct PdfImport<'a> {
    pub title: Option<&'a str>,
    pub author: Option<&'a str>,
    pub pages: usize,
    pub cover_png: &'a [u8],
}

enum ImportSource<'a> {
    Reflowable,
    Pdf(PdfImport<'a>),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct StoreEdition {
    pub id: u64,
    pub hash: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadingGoalSettings {
    pub daily_minutes: u16,
    pub yearly_books: u16,
    pub coaching_dismissed: bool,
    pub coaching_time: Option<(u8, u8)>,
}

#[derive(Clone, Copy)]
pub struct ReadingDay {
    pub start: i64,
    pub end: i64,
    pub weekday: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadingGoals {
    pub settings: ReadingGoalSettings,
    pub week_seconds: [i64; 7],
    pub weekday: usize,
    pub streak: usize,
    pub record: usize,
}

/// 书库"…"菜单里的 Sort by…（新录屏第 21.5 秒）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    /// 最近打开的在前，没打开过的按导入时间算。
    Recent,
    Title,
    Author,
    /// 用户自己排的顺序，新导入的排在最前。
    Manual,
}

/// 书库用网格还是列表显示。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LibraryView {
    Grid,
    List,
}

/// 底部标签栏的五项。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Home,
    Library,
    BookStore,
    Radio,
    Search,
}

/// App 外壳要记住的状态：重开 App 回到上次的标签页；关 App 时正在读书就直接回到那本书（`open_book`）。
#[derive(Clone, Debug, PartialEq)]
pub struct ShellState {
    pub tab: Tab,
    pub view: LibraryView,
    pub sort: Sort,
    pub open_book: Option<String>,
}

/// Collections 面板里的一行。
#[derive(Clone, Debug, PartialEq)]
pub struct Collection {
    pub id: i64,
    pub kind: CollectionKind,
    pub name: String,
    pub description: String,
    pub count: usize,
    /// 在 Collections 面板里删掉的系统分类：只在编辑态列出来，可以加回来。
    pub hidden: bool,
}

/// 系统分类和用户分类。Want to Read 和用户分类的成员存在 `book_collections` 里；
/// Finished、Books 和 Downloaded 由书本身的状态得出。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectionKind {
    WantToRead,
    Finished,
    Books,
    Downloaded,
    User,
}

/// `created_at` 是 Unix 时间（秒）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bookmark {
    pub locator: Locator,
    pub created_at: i64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HighlightStyle {
    Yellow,
    Green,
    Blue,
    Pink,
    Purple,
    Underline,
}

impl HighlightStyle {
    fn stored(self) -> &'static str {
        match self {
            Self::Yellow => "yellow",
            Self::Green => "green",
            Self::Blue => "blue",
            Self::Pink => "pink",
            Self::Purple => "purple",
            Self::Underline => "underline",
        }
    }

    fn from_stored(style: &str) -> Option<Self> {
        match style {
            "yellow" => Some(Self::Yellow),
            "green" => Some(Self::Green),
            "blue" => Some(Self::Blue),
            "pink" => Some(Self::Pink),
            "purple" => Some(Self::Purple),
            "underline" => Some(Self::Underline),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Highlight {
    pub selection: Selection,
    pub style: HighlightStyle,
    pub note: Option<String>,
    pub created_at: i64,
}

/// 本机资料：书架和账户页上显示的名字和头像，和书店账号无关。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    pub name: Option<String>,
    pub avatar: Option<PathBuf>,
}

/// 翻页方式，设置面板里翻页按钮的菜单（录屏第 77.5 秒）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageTurn {
    Slide,
    Curl,
    FastFade,
    Scroll,
}

impl PageTurn {
    fn stored(self) -> &'static str {
        match self {
            PageTurn::Slide => "slide",
            PageTurn::Curl => "curl",
            PageTurn::FastFade => "fast_fade",
            PageTurn::Scroll => "scroll",
        }
    }

    fn from_stored(text: &str) -> Option<PageTurn> {
        match text {
            "slide" => Some(PageTurn::Slide),
            "curl" => Some(PageTurn::Curl),
            "fast_fade" => Some(PageTurn::FastFade),
            "scroll" => Some(PageTurn::Scroll),
            _ => None,
        }
    }
}

/// 外观，设置面板里外观按钮的菜单（录屏第 80.5 秒）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Appearance {
    Light,
    Dark,
    MatchDevice,
    MatchSurroundings,
}

impl Appearance {
    fn stored(self) -> &'static str {
        match self {
            Appearance::Light => "light",
            Appearance::Dark => "dark",
            Appearance::MatchDevice => "match_device",
            Appearance::MatchSurroundings => "match_surroundings",
        }
    }

    fn from_stored(text: &str) -> Option<Appearance> {
        match text {
            "light" => Some(Appearance::Light),
            "dark" => Some(Appearance::Dark),
            "match_device" => Some(Appearance::MatchDevice),
            "match_surroundings" => Some(Appearance::MatchSurroundings),
            _ => None,
        }
    }
}

impl Sort {
    fn stored(self) -> &'static str {
        match self {
            Sort::Recent => "recent",
            Sort::Title => "title",
            Sort::Author => "author",
            Sort::Manual => "manual",
        }
    }

    fn from_stored(text: &str) -> Option<Sort> {
        match text {
            "recent" => Some(Sort::Recent),
            "title" => Some(Sort::Title),
            "author" => Some(Sort::Author),
            "manual" => Some(Sort::Manual),
            _ => None,
        }
    }
}

impl LibraryView {
    fn stored(self) -> &'static str {
        match self {
            LibraryView::Grid => "grid",
            LibraryView::List => "list",
        }
    }

    fn from_stored(text: &str) -> Option<LibraryView> {
        match text {
            "grid" => Some(LibraryView::Grid),
            "list" => Some(LibraryView::List),
            _ => None,
        }
    }
}

impl Tab {
    fn stored(self) -> &'static str {
        match self {
            Tab::Home => "home",
            Tab::Library => "library",
            Tab::BookStore => "book_store",
            Tab::Radio => "radio",
            Tab::Search => "search",
        }
    }

    fn from_stored(text: &str) -> Option<Tab> {
        match text {
            "home" => Some(Tab::Home),
            "library" => Some(Tab::Library),
            "book_store" => Some(Tab::BookStore),
            "radio" | "audiobooks" => Some(Tab::Radio),
            "search" => Some(Tab::Search),
            _ => None,
        }
    }
}

impl CollectionKind {
    fn from_stored(system: Option<&str>) -> CollectionKind {
        match system {
            Some("want_to_read") => CollectionKind::WantToRead,
            Some("finished") => CollectionKind::Finished,
            Some("books") => CollectionKind::Books,
            Some("downloaded") => CollectionKind::Downloaded,
            _ => CollectionKind::User,
        }
    }
}

/// Line Guide 把其余各行压暗的档位（"…"菜单里的 Background Dimming）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dimming {
    High,
    Medium,
    Low,
    None,
}

impl Dimming {
    fn stored(self) -> &'static str {
        match self {
            Dimming::High => "high",
            Dimming::Medium => "medium",
            Dimming::Low => "low",
            Dimming::None => "none",
        }
    }

    fn from_stored(text: &str) -> Option<Dimming> {
        match text {
            "high" => Some(Dimming::High),
            "medium" => Some(Dimming::Medium),
            "low" => Some(Dimming::Low),
            "none" => Some(Dimming::None),
            _ => None,
        }
    }
}

/// 阅读设置，每本书一份；没打开过的书用上次改过的那份。主题存名字、字号存点数：
/// 主题表或字号档位以后变了，存着的值照样指得到。
#[derive(Clone, Debug, PartialEq)]
pub struct ReaderSettings {
    pub theme: String,
    pub font_size: f32,
    pub page_turn: PageTurn,
    pub appearance: Appearance,
    pub line_guide: bool,
    pub dimming: Dimming,
}

/// Customize Theme 里的分栏。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Columns {
    Auto,
    One,
    Two,
}

impl Columns {
    fn stored(self) -> &'static str {
        match self {
            Columns::Auto => "auto",
            Columns::One => "one",
            Columns::Two => "two",
        }
    }

    fn from_stored(text: &str) -> Option<Columns> {
        match text {
            "auto" => Some(Columns::Auto),
            "one" => Some(Columns::One),
            "two" => Some(Columns::Two),
            _ => None,
        }
    }
}

/// 一个主题在 Customize Theme 里被改成的样子，按主题名存，每个主题各一份（录屏第 77.5 秒三个色块同时带星号）。
/// 数值和面板上显示的一样：行距是倍数，字距、词距、页边距是百分数。
#[derive(Clone, Debug, PartialEq)]
pub struct ThemeCustomization {
    /// 字体族名；None 是主题自己的字体。
    pub font: Option<String>,
    pub bold: bool,
    /// “Customize”开关。关着时行距、字距、词距、页边距不生效，用主题的排法。
    pub layout: bool,
    pub line_spacing: f32,
    pub character_spacing: f32,
    pub word_spacing: f32,
    pub margins: f32,
    pub columns: Columns,
    pub justify: bool,
}

/// 书的 id 是文件内容的 SHA-256：同一本书换了路径、改了文件名，仍是同一条记录。
pub fn book_id(path: &Path) -> Result<String> {
    let mut file = File::open(path).with_context(|| format!("打不开 {}", path.display()))?;
    let mut hasher = Sha256::new();
    std::io::copy(&mut file, &mut hasher)?;
    Ok(format!("{:x}", hasher.finalize()))
}

/// 先写到同目录的临时文件再改名：中断时目标要么不存在、要么完整，下次照常重做。
fn write_atomically(path: &Path, write: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let parent = path.parent().context("目标文件没有所在目录")?;
    std::fs::create_dir_all(parent)?;
    let part = tempfile::NamedTempFile::new_in(parent)?.into_temp_path();
    write(&part)?;
    part.persist(path)?;
    Ok(())
}

impl Library {
    /// `path` 是 SQLite 文件；它所在的目录就是书库目录，导入的书和封面放在它旁边。
    pub fn open(path: &Path) -> Result<Library> {
        let root = path
            .parent()
            .context("书库文件要放在一个目录里")?
            .to_path_buf();
        std::fs::create_dir_all(&root)?;
        let db =
            Connection::open(path).with_context(|| format!("打不开书库 {}", path.display()))?;
        // 每次翻页都写一次进度，而写在主线程上：WAL 加 synchronous=NORMAL 时提交不等 fsync，
        // 只有检查点才落盘；断电最多丢最后几次翻页，库本身不会坏。
        db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
        // 打包的 SQLite 编译时默认开着外键检查（libsqlite3-sys 的 SQLITE_DEFAULT_FOREIGN_KEYS=1）。
        // 升级途中重建 books 要先删旧表，开着检查时删表会被书签的外键挡住，所以升完再开。
        db.execute_batch("PRAGMA foreign_keys = OFF;")?;
        // 按 user_version 依次升级。
        let version: i64 = db.pragma_query_value(None, "user_version", |row| row.get(0))?;
        if version < 1 {
            db.execute_batch(
                "BEGIN;
                 CREATE TABLE books (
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
                 PRAGMA user_version = 1;
                 COMMIT;",
            )?;
        }
        if version < 2 {
            // 只有一行（id 恒为 0）。
            db.execute_batch(
                "BEGIN;
                 CREATE TABLE settings (
                     id INTEGER PRIMARY KEY CHECK (id = 0),
                     theme TEXT NOT NULL,
                     font_size REAL NOT NULL,
                     page_turn TEXT NOT NULL
                 );
                 PRAGMA user_version = 2;
                 COMMIT;",
            )?;
        }
        if version < 3 {
            // books 要加列，还要把 opened_at 改成可空的 last_opened_at（NULL 表示没打开过，显示 NEW），
            // SQLite 改不了列约束，只能重建：先建新表、拷数据、删旧表，最后把新表改名。
            // 顺序不能反：先改旧表的名，bookmarks 的外键会跟着指到旧表上去。
            // 老库里的书没有 file：它们是 LECTIO_BOOK 或包里的 book.epub，启动时按同一个 id 重新导入，补上文件，进度不变。
            db.execute_batch(
                "BEGIN;
                 CREATE TABLE books_v3 (
                     id TEXT PRIMARY KEY,
                     file TEXT,
                     title TEXT NOT NULL,
                     author TEXT,
                     cover TEXT,
                     added_at INTEGER NOT NULL,
                     last_opened_at INTEGER,
                     spine_index INTEGER NOT NULL,
                     char_offset INTEGER NOT NULL,
                     progress REAL NOT NULL,
                     finished_at INTEGER,
                     manual_order INTEGER NOT NULL
                 );
                 INSERT INTO books_v3
                     SELECT id, NULL, title, NULL, NULL, opened_at, opened_at, spine_index, char_offset,
                            0, NULL, -ROW_NUMBER() OVER (ORDER BY opened_at)
                     FROM books;
                 DROP TABLE books;
                 ALTER TABLE books_v3 RENAME TO books;
                 CREATE TABLE collections (
                     id INTEGER PRIMARY KEY,
                     system TEXT UNIQUE,
                     name TEXT NOT NULL,
                     position INTEGER NOT NULL,
                     hidden INTEGER NOT NULL,
                     created_at INTEGER NOT NULL
                 );
                 INSERT INTO collections (system, name, position, hidden, created_at) VALUES
                     ('want_to_read', 'Want to Read', 0, 0, 0),
                     ('finished', 'Finished', 1, 0, 0),
                     ('books', 'Books', 2, 0, 0);
                 CREATE TABLE book_collections (
                     collection_id INTEGER NOT NULL REFERENCES collections(id) ON DELETE CASCADE,
                     book_id TEXT NOT NULL REFERENCES books(id) ON DELETE CASCADE,
                     added_at INTEGER NOT NULL,
                     PRIMARY KEY (collection_id, book_id)
                 );
                 CREATE TABLE reading_sessions (
                     id INTEGER PRIMARY KEY,
                     book_id TEXT NOT NULL REFERENCES books(id) ON DELETE CASCADE,
                     started_at INTEGER NOT NULL,
                     ended_at INTEGER NOT NULL
                 );
                 CREATE TABLE shell (
                     id INTEGER PRIMARY KEY CHECK (id = 0),
                     tab TEXT NOT NULL,
                     library_view TEXT NOT NULL,
                     sort TEXT NOT NULL,
                     open_book TEXT
                 );
                 PRAGMA user_version = 3;
                 COMMIT;",
            )?;
        }
        if version < 4 {
            db.execute_batch(
                "BEGIN;
                 ALTER TABLE books ADD COLUMN display_title TEXT;
                 ALTER TABLE books ADD COLUMN hidden_from_continue INTEGER NOT NULL DEFAULT 0;
                 CREATE TABLE reading_goals (
                     id INTEGER PRIMARY KEY CHECK (id = 0),
                     daily_minutes INTEGER NOT NULL CHECK (daily_minutes BETWEEN 1 AND 1440),
                     yearly_books INTEGER NOT NULL CHECK (yearly_books BETWEEN 1 AND 365),
                     coaching_dismissed INTEGER NOT NULL CHECK (coaching_dismissed IN (0, 1)),
                     coaching_hour INTEGER CHECK (coaching_hour BETWEEN 0 AND 23)
                 );
                 INSERT INTO reading_goals VALUES (0, 5, 3, 0, NULL);
                 PRAGMA user_version = 4;
                 COMMIT;",
            )?;
        }
        if version < 5 {
            db.execute_batch(
                "BEGIN;
                 ALTER TABLE books ADD COLUMN store_id INTEGER;
                 ALTER TABLE books ADD COLUMN store_hash TEXT;
                 CREATE UNIQUE INDEX books_store_edition ON books (store_id, store_hash)
                     WHERE store_id IS NOT NULL;
                 PRAGMA user_version = 5;
                 COMMIT;",
            )?;
        }
        if version < 6 {
            db.execute_batch(
                "BEGIN;
                 ALTER TABLE books ADD COLUMN managed_download INTEGER NOT NULL DEFAULT 0;
                 UPDATE books SET managed_download = 1 WHERE store_id IS NOT NULL;
                 INSERT INTO collections (system, name, position, hidden, created_at)
                     VALUES ('downloaded', 'Downloaded', 3, 0, 0);
                 CREATE TABLE download_settings (
                     id INTEGER PRIMARY KEY CHECK (id = 0),
                     remove_when_finished INTEGER NOT NULL
                 );
                 INSERT INTO download_settings VALUES (0, 0);
                 PRAGMA user_version = 6;
                 COMMIT;",
            )?;
        }
        if version < 7 {
            db.execute_batch(
                "BEGIN;
                 ALTER TABLE reading_goals ADD COLUMN coaching_minute INTEGER NOT NULL
                     DEFAULT 0 CHECK (coaching_minute BETWEEN 0 AND 59);
                 PRAGMA user_version = 7;
                 COMMIT;",
            )?;
        }
        if version < 8 {
            db.execute_batch(
                "BEGIN;
                 CREATE TABLE IF NOT EXISTS page_folios (
                     book_id TEXT NOT NULL REFERENCES books(id) ON DELETE CASCADE,
                     epub_modified TEXT NOT NULL,
                     layout TEXT NOT NULL,
                     folios TEXT NOT NULL,
                     PRIMARY KEY (book_id, epub_modified, layout)
                 ) WITHOUT ROWID;
                 PRAGMA user_version = 8;
                 COMMIT;",
            )?;
        }
        if version < 9 {
            db.execute_batch(
                "BEGIN;
                 ALTER TABLE books ADD COLUMN chapter_title TEXT;
                 PRAGMA user_version = 9;
                 COMMIT;",
            )?;
        }
        if version < 10 {
            db.execute_batch(
                "BEGIN;
                 ALTER TABLE collections ADD COLUMN description TEXT NOT NULL DEFAULT '';
                 PRAGMA user_version = 10;
                 COMMIT;",
            )?;
        }
        if version < 11 {
            db.execute_batch(
                "BEGIN;
                 ALTER TABLE books ADD COLUMN image_fraction REAL CHECK (image_fraction BETWEEN 0 AND 1);
                 PRAGMA user_version = 11;
                 COMMIT;",
            )?;
        }
        db.execute_batch("PRAGMA foreign_keys = ON;")?;
        // 下面几张表不占 user_version：书库的迁移序号归书库外壳那条分支，这里只按需建表。
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS appearance (
                 id INTEGER PRIMARY KEY CHECK (id = 0),
                 appearance TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS line_guide (
                 id INTEGER PRIMARY KEY CHECK (id = 0),
                 enabled INTEGER NOT NULL CHECK (enabled IN (0, 1)),
                 dimming TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS theme_customizations (
                 theme TEXT PRIMARY KEY,
                 font TEXT,
                 bold INTEGER NOT NULL,
                 layout INTEGER NOT NULL,
                 line_spacing REAL NOT NULL,
                 character_spacing REAL NOT NULL,
                 word_spacing REAL NOT NULL,
                 margins REAL NOT NULL,
                 columns TEXT NOT NULL,
                 justify INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS book_page_directions (
                 book_id TEXT PRIMARY KEY REFERENCES books(id) ON DELETE CASCADE,
                 rtl INTEGER NOT NULL CHECK (rtl IN (0, 1))
             ) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS book_settings (
                 book_id TEXT PRIMARY KEY REFERENCES books(id) ON DELETE CASCADE,
                 theme TEXT NOT NULL,
                 font_size REAL NOT NULL,
                 page_turn TEXT NOT NULL,
                 appearance TEXT NOT NULL,
                 line_guide INTEGER NOT NULL CHECK (line_guide IN (0, 1)),
                 dimming TEXT NOT NULL
             ) WITHOUT ROWID;",
        )?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS highlights (
                 book_id TEXT NOT NULL REFERENCES books(id),
                 spine_index INTEGER NOT NULL,
                 start_offset INTEGER NOT NULL,
                 end_offset INTEGER NOT NULL CHECK (end_offset > start_offset),
                 style TEXT NOT NULL,
                 note TEXT,
                 created_at INTEGER NOT NULL,
                 PRIMARY KEY (book_id, spine_index, start_offset, end_offset)
             );",
        )?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS profile (
                 id INTEGER PRIMARY KEY CHECK (id = 0),
                 name TEXT,
                 avatar TEXT
             );",
        )?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS dubbing_settings (
                 id INTEGER PRIMARY KEY CHECK (id = 0),
                 text_base TEXT,
                 text_model TEXT,
                 voice_model TEXT NOT NULL,
                 voice_id TEXT,
                 voice_name TEXT,
                 scene INTEGER NOT NULL DEFAULT 1 CHECK (scene IN (0, 1)),
                 scene_listening INTEGER NOT NULL DEFAULT 0 CHECK (scene_listening IN (0, 1))
             );",
        )?;
        // 配音的锚点和高亮一样是选区；音频文件在 `Dubbing/<id>.mp3`，删书时一起删。
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS clips (
                 book_id TEXT NOT NULL REFERENCES books(id) ON DELETE CASCADE,
                 spine_index INTEGER NOT NULL,
                 start_offset INTEGER NOT NULL,
                 end_offset INTEGER NOT NULL CHECK (end_offset > start_offset),
                 id TEXT NOT NULL UNIQUE,
                 voice_id TEXT NOT NULL,
                 voice_name TEXT NOT NULL,
                 model TEXT NOT NULL,
                 text TEXT NOT NULL,
                 script TEXT NOT NULL,
                 spoken TEXT NOT NULL,
                 starts TEXT NOT NULL,
                 length REAL NOT NULL,
                 anchors TEXT NOT NULL,
                 created_at INTEGER NOT NULL,
                 scene INTEGER NOT NULL DEFAULT 0 CHECK (scene IN (0, 1)),
                 PRIMARY KEY (book_id, spine_index, start_offset, end_offset)
             );",
        )?;
        // 最早一版配音表没有 `scene`（没发布过，只在开发机和自己的手机上）。补上这一列时，
        // 当时默认的 Eleven v3 换成现在默认的 v4：那时还不能选 v4。
        let has_column = |table: &str, column: &str| -> Result<bool> {
            let mut columns = db.prepare(&format!("PRAGMA table_info({table})"))?;
            let names = columns.query_map([], |row| row.get::<_, String>(1))?;
            Ok(names
                .collect::<rusqlite::Result<Vec<_>>>()?
                .iter()
                .any(|name| name == column))
        };
        if !has_column("dubbing_settings", "scene")? {
            db.execute_batch(
                "BEGIN;
                 ALTER TABLE dubbing_settings ADD COLUMN scene INTEGER NOT NULL DEFAULT 1
                     CHECK (scene IN (0, 1));
                 UPDATE dubbing_settings SET voice_model = 'eleven_v4'
                     WHERE voice_model = 'eleven_v3';
                 COMMIT;",
            )?;
        }
        if !has_column("dubbing_settings", "scene_listening")? {
            db.execute_batch(
                "ALTER TABLE dubbing_settings ADD COLUMN scene_listening INTEGER NOT NULL DEFAULT 0
                     CHECK (scene_listening IN (0, 1));",
            )?;
        }
        if !has_column("clips", "scene")? {
            db.execute_batch(
                "ALTER TABLE clips ADD COLUMN scene INTEGER NOT NULL DEFAULT 0
                     CHECK (scene IN (0, 1));",
            )?;
        }
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS kindle_imports (
                 source_id TEXT PRIMARY KEY,
                 book_id TEXT NOT NULL UNIQUE REFERENCES books(id) ON DELETE CASCADE
             ) WITHOUT ROWID;",
        )?;
        if !has_column("books", "format")? {
            db.execute_batch(
                "BEGIN;
                 ALTER TABLE books ADD COLUMN format TEXT NOT NULL DEFAULT 'epub'
                     CHECK (format IN ('epub', 'pdf'));
                 ALTER TABLE books ADD COLUMN pdf_pages INTEGER CHECK (pdf_pages > 0);
                 COMMIT;",
            )?;
        }
        Ok(Library { db, root })
    }

    /// 把一本书导入书库：保存为 EPUB `Books/<id>.epub`，抽出封面，写进 books 表，返回书的 id。
    /// 同一本书导入几次、上次导到一半中断，结果都一样：文件先写临时名再改名，已有的不重写；
    /// 已在书库里的书只更新元数据，进度、加入时间、分类都不动。
    pub fn import(&self, source: &Path, now: i64) -> Result<String> {
        self.import_book(source, now, None, ImportSource::Reflowable)
    }

    pub fn import_store(&self, source: &Path, now: i64, edition: &StoreEdition) -> Result<String> {
        self.import_book(source, now, Some(edition), ImportSource::Reflowable)
    }

    pub fn import_pdf(
        &self,
        source: &Path,
        now: i64,
        pdf: PdfImport<'_>,
        edition: Option<&StoreEdition>,
    ) -> Result<String> {
        anyhow::ensure!(pdf.pages > 0, "The PDF has no pages.");
        self.import_book(source, now, edition, ImportSource::Pdf(pdf))
    }

    fn import_book(
        &self,
        source: &Path,
        now: i64,
        edition: Option<&StoreEdition>,
        format: ImportSource<'_>,
    ) -> Result<String> {
        let previous_source = if let Some(edition) = edition {
            let existing: Option<(String, Option<String>, String)> = self
                .db
                .query_row(
                    "SELECT books.id, file, COALESCE(kindle_imports.source_id, books.id)
                     FROM books LEFT JOIN kindle_imports ON kindle_imports.book_id = books.id
                     WHERE store_id = ?1 AND store_hash = ?2",
                    params![edition.id as i64, edition.hash],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?;
            match existing {
                Some((id, Some(_), _)) => return Ok(id),
                Some((_, None, source)) => Some(source),
                None => None,
            }
        } else {
            None
        };
        let source_id = book_id(source)?;
        if previous_source.is_some_and(|previous| previous != source_id) {
            bail!("The downloaded edition differs from the saved copy.");
        }

        let (id, extension, title, author, cover, pdf_pages, kindle) = match format {
            ImportSource::Reflowable => {
                let (id, epub, cover, kindle) = self.import_epub_files(source, &source_id)?;
                (
                    id,
                    "epub",
                    Some(epub.title),
                    epub.author,
                    cover,
                    None,
                    kindle,
                )
            }
            ImportSource::Pdf(pdf) => {
                let file = self.root.join(format!("Books/{source_id}.pdf"));
                if !file.exists() {
                    write_atomically(&file, |part| {
                        std::fs::copy(source, part)?;
                        Ok(())
                    })?;
                }
                let cover = format!("Covers/{source_id}.png");
                let path = self.root.join(&cover);
                if !path.exists() {
                    write_atomically(&path, |part| Ok(std::fs::write(part, pdf.cover_png)?))?;
                }
                (
                    source_id.clone(),
                    "pdf",
                    pdf.title.map(str::trim).map(str::to_owned),
                    pdf.author.map(str::to_owned),
                    Some(cover),
                    Some(pdf.pages),
                    false,
                )
            }
        };
        let title = title.filter(|title| !title.is_empty()).unwrap_or_else(|| {
            source
                .file_stem()
                .map_or_else(String::new, |stem| stem.to_string_lossy().into_owned())
        });
        let transaction = self.db.unchecked_transaction()?;
        transaction.execute(
            "INSERT INTO books (id, file, title, author, cover, added_at, last_opened_at,
                                spine_index, char_offset, progress, finished_at, manual_order,
                                store_id, store_hash, managed_download, format, pdf_pages)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL, 0, 0, 0, NULL,
                     (SELECT COALESCE(MIN(manual_order), 0) - 1 FROM books),
                     ?7, ?8, ?7 IS NOT NULL, ?9, ?10)
             ON CONFLICT (id) DO UPDATE SET
                 file = excluded.file,
                 title = excluded.title,
                 author = excluded.author,
                 cover = excluded.cover,
                 store_id = COALESCE(excluded.store_id, books.store_id),
                 store_hash = COALESCE(excluded.store_hash, books.store_hash),
                 managed_download = excluded.managed_download AND books.managed_download,
                 format = excluded.format,
                 pdf_pages = excluded.pdf_pages",
            params![
                id,
                format!("Books/{id}.{extension}"),
                title,
                author,
                cover,
                now,
                edition.map(|edition| edition.id as i64),
                edition.map(|edition| edition.hash.as_str()),
                extension,
                pdf_pages,
            ],
        )?;
        if kindle {
            transaction.execute(
                "INSERT OR IGNORE INTO kindle_imports (source_id, book_id) VALUES (?1, ?2)",
                params![source_id, id],
            )?;
        }
        transaction.commit()?;
        Ok(id)
    }

    fn import_epub_files(
        &self,
        source: &Path,
        source_id: &str,
    ) -> Result<(String, Epub, Option<String>, bool)> {
        let kindle = mobi::is_kindle(source)?;
        let (id, mut epub) = if kindle {
            let previous: Option<String> = self
                .db
                .query_row(
                    "SELECT book_id FROM kindle_imports WHERE source_id = ?1",
                    [source_id],
                    |row| row.get(0),
                )
                .optional()?;
            let saved = previous
                .as_ref()
                .map(|id| self.root.join(format!("Books/{id}.epub")));
            if let Some((id, path)) = previous
                .as_ref()
                .zip(saved)
                .filter(|(_, path)| path.exists())
            {
                (id.clone(), Epub::open(&path)?)
            } else {
                let directory = self.root.join("Books");
                std::fs::create_dir_all(&directory)?;
                let part = tempfile::NamedTempFile::new_in(&directory)?.into_temp_path();
                mobi::convert(source, &part, source_id)?;
                let epub = Epub::open(&part)?;
                // The reader identifies a book by the bytes of the EPUB it opens.
                let id = book_id(&part)?;
                if previous.is_some_and(|previous| previous != id) {
                    bail!("The converted edition differs from the saved copy.");
                }
                part.persist(directory.join(format!("{id}.epub")))?;
                (id, epub)
            }
        } else {
            let epub = Epub::open(source)?;
            let destination = self.root.join(format!("Books/{source_id}.epub"));
            if !destination.exists() {
                write_atomically(&destination, |part| {
                    std::fs::copy(source, part)?;
                    Ok(())
                })?;
            }
            (source_id.to_owned(), epub)
        };
        let cover = match epub.cover_image.clone() {
            Some(href) => {
                let extension = Path::new(&href)
                    .extension()
                    .and_then(|extension| extension.to_str())
                    .unwrap_or("jpg")
                    .to_ascii_lowercase();
                let cover = format!("Covers/{id}.{extension}");
                let path = self.root.join(&cover);
                if !path.exists() {
                    let bytes = epub.read(&href)?;
                    write_atomically(&path, |part| Ok(std::fs::write(part, &bytes)?))?;
                }
                Some(cover)
            }
            None => None,
        };
        Ok((id, epub, cover, kindle))
    }

    /// 书库里的书（含已移除下载的商店书），按 `sort` 排；`collection` 给了时只列这个分类里的。
    pub fn books(&self, sort: Sort, collection: Option<i64>) -> Result<Vec<Book>> {
        let order = match sort {
            Sort::Recent => "COALESCE(books.last_opened_at, books.added_at) DESC",
            Sort::Title => "title COLLATE NOCASE, books.author COLLATE NOCASE",
            Sort::Author => {
                "books.author IS NULL, books.author COLLATE NOCASE, title COLLATE NOCASE"
            }
            Sort::Manual => "books.manual_order",
        };
        let kind = match collection {
            Some(id) => Some(self.collection_kind(id)?),
            None => None,
        };
        let filter = match kind {
            None | Some(CollectionKind::Books) => "",
            Some(CollectionKind::Finished) => "AND books.finished_at IS NOT NULL",
            Some(CollectionKind::Downloaded) => "AND books.file IS NOT NULL",
            Some(CollectionKind::WantToRead | CollectionKind::User) => {
                "AND books.id IN (SELECT book_id FROM book_collections WHERE collection_id = ?1)"
            }
        };
        let sql = format!(
            "SELECT id, file, COALESCE(display_title, books.title) AS title, author, cover,
                    added_at, last_opened_at, progress, finished_at, hidden_from_continue,
                    store_id, store_hash, managed_download, format, pdf_pages, chapter_title
             FROM books WHERE (file IS NOT NULL OR store_id IS NOT NULL)
             {filter} ORDER BY {order}, books.id"
        );
        let mut statement = self.db.prepare(&sql)?;
        let read = |row: &Row| {
            let file: Option<String> = row.get(1)?;
            let cover: Option<String> = row.get(4)?;
            let store_id: Option<i64> = row.get(10)?;
            let store_hash: Option<String> = row.get(11)?;
            Ok(Book {
                id: row.get(0)?,
                file: file.map(|file| self.root.join(file)),
                title: row.get(2)?,
                author: row.get(3)?,
                cover: cover.map(|cover| self.root.join(cover)),
                added_at: row.get(5)?,
                last_opened_at: row.get(6)?,
                progress: row.get(7)?,
                chapter_title: row.get(15)?,
                finished_at: row.get(8)?,
                hidden_from_continue: row.get(9)?,
                store_edition: store_id.zip(store_hash).map(|(id, hash)| StoreEdition {
                    id: id as u64,
                    hash,
                }),
                managed_download: row.get(12)?,
                format: if row.get::<_, String>(13)? == "pdf" {
                    BookFormat::Pdf {
                        pages: row.get(14)?,
                    }
                } else {
                    BookFormat::Epub
                },
            })
        };
        let rows = if filter.contains("?1") {
            statement.query_map(params![collection], read)?
        } else {
            statement.query_map([], read)?
        };
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn collection_kind(&self, id: i64) -> Result<CollectionKind> {
        let system: Option<String> = self
            .db
            .query_row(
                "SELECT system FROM collections WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?
            .with_context(|| format!("没有 id 为 {id} 的分类"))?;
        Ok(CollectionKind::from_stored(system.as_deref()))
    }

    /// Collections 面板的各行：系统分类在前（包括藏起来的），用户分类按建立顺序，各带书数。
    pub fn collections(&self) -> Result<Vec<Collection>> {
        let mut statement = self.db.prepare(
            "SELECT c.id, c.system, c.name,
                    CASE c.system
                        WHEN 'books' THEN (SELECT COUNT(*) FROM books
                                           WHERE file IS NOT NULL OR store_id IS NOT NULL)
                        WHEN 'downloaded' THEN (SELECT COUNT(*) FROM books WHERE file IS NOT NULL)
                        WHEN 'finished' THEN (SELECT COUNT(*) FROM books
                                              WHERE (file IS NOT NULL OR store_id IS NOT NULL)
                                                AND finished_at IS NOT NULL)
                        ELSE (SELECT COUNT(*) FROM book_collections bc JOIN books b ON b.id = bc.book_id
                              WHERE bc.collection_id = c.id
                                AND (b.file IS NOT NULL OR b.store_id IS NOT NULL))
                    END,
                    c.hidden, c.description
             FROM collections c
             ORDER BY c.system IS NULL, c.position, c.id",
        )?;
        let rows = statement.query_map([], |row| {
            let system: Option<String> = row.get(1)?;
            Ok(Collection {
                id: row.get(0)?,
                kind: CollectionKind::from_stored(system.as_deref()),
                name: row.get(2)?,
                count: row.get(3)?,
                hidden: row.get(4)?,
                description: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn user_memberships(&self) -> Result<HashMap<String, Vec<i64>>> {
        let mut statement = self.db.prepare(
            "SELECT bc.book_id, c.id FROM book_collections bc
             JOIN collections c ON c.id = bc.collection_id
             WHERE c.system IS NULL ORDER BY c.position, c.id",
        )?;
        let mut memberships = HashMap::<String, Vec<i64>>::new();
        let mut rows = statement.query([])?;
        while let Some(row) = rows.next()? {
            memberships
                .entry(row.get(0)?)
                .or_default()
                .push(row.get(1)?);
        }
        Ok(memberships)
    }

    pub fn save_collection(
        &self,
        id: Option<i64>,
        name: &str,
        description: &str,
        added: &[String],
        removed: &[String],
        now: i64,
    ) -> Result<i64> {
        let name = name.trim();
        if name.is_empty() {
            bail!("藏书名称不能为空");
        }
        let tx = self.db.unchecked_transaction()?;
        let id = match id {
            Some(id) => {
                if tx.execute(
                    "UPDATE collections SET name = ?2, description = ?3 WHERE id = ?1 AND system IS NULL",
                    params![id, name, description.trim()],
                )? == 0 {
                    bail!("没有 id 为 {id} 的自建藏书");
                }
                id
            }
            None => tx.query_row(
                "INSERT INTO collections (system, name, description, position, hidden, created_at)
                 VALUES (NULL, ?1, ?2, (SELECT COALESCE(MAX(position), 0) + 1 FROM collections), 0, ?3)
                 RETURNING id",
                params![name, description.trim(), now], |row| row.get(0),
            )?,
        };
        Self::insert_members(&tx, id, added, now)?;
        Self::delete_members(&tx, id, removed)?;
        tx.commit()?;
        Ok(id)
    }

    /// 用户分类删掉，系统分类只是藏起来（新录屏第 16 秒的编辑态里系统分类也有删除钮）。书都留在书库里。
    pub fn remove_collection(&self, id: i64) -> Result<()> {
        self.db.execute(
            "UPDATE collections SET hidden = 1 WHERE id = ?1 AND system IS NOT NULL",
            params![id],
        )?;
        self.db.execute(
            "DELETE FROM collections WHERE id = ?1 AND system IS NULL",
            params![id],
        )?;
        Ok(())
    }

    /// 把藏起来的系统分类放回 Collections 面板。
    pub fn show_collection(&self, id: i64) -> Result<()> {
        self.db.execute(
            "UPDATE collections SET hidden = 0 WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    }

    pub fn set_collection_order(&self, ids: &[i64]) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        for (position, id) in ids.iter().enumerate() {
            tx.execute(
                "UPDATE collections SET position = ?2 WHERE id = ?1 AND system IS NULL",
                params![id, position as i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 把书加进 Want to Read 或用户分类。
    pub fn add_to_collection(&self, collection: i64, books: &[String], now: i64) -> Result<()> {
        match self.collection_kind(collection)? {
            CollectionKind::WantToRead | CollectionKind::User => {}
            CollectionKind::Finished | CollectionKind::Books | CollectionKind::Downloaded => {
                bail!("分类 {collection} 的成员由书的状态决定，不能手动加")
            }
        }
        let tx = self.db.unchecked_transaction()?;
        Self::insert_members(&tx, collection, books, now)?;
        Ok(tx.commit()?)
    }

    pub fn remove_from_collection(&self, collection: i64, books: &[String]) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        Self::delete_members(&tx, collection, books)?;
        Ok(tx.commit()?)
    }

    fn insert_members(db: &Connection, collection: i64, books: &[String], now: i64) -> Result<()> {
        let mut insert = db.prepare_cached(
            "INSERT OR IGNORE INTO book_collections (collection_id, book_id, added_at)
             VALUES (?1, ?2, ?3)",
        )?;
        for book in books {
            insert.execute(params![collection, book, now])?;
        }
        Ok(())
    }

    fn delete_members(db: &Connection, collection: i64, books: &[String]) -> Result<()> {
        let mut delete = db.prepare_cached(
            "DELETE FROM book_collections WHERE collection_id = ?1 AND book_id = ?2",
        )?;
        for book in books {
            delete.execute(params![collection, book])?;
        }
        Ok(())
    }

    /// 手动排序：`books` 是用户排好的新顺序，排在前面的在前。没列出的书留在原位置之后。
    pub fn set_manual_order(&self, books: &[String]) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        // 先把所有书挪到 len 之后（新导入的书 manual_order 是负数），再给列出的书 0..len。
        tx.execute(
            "UPDATE books SET manual_order =
                 manual_order - (SELECT MIN(manual_order) FROM books) + ?1",
            params![books.len() as i64],
        )?;
        for (position, book) in books.iter().enumerate() {
            tx.execute(
                "UPDATE books SET manual_order = ?2 WHERE id = ?1",
                params![book, position as i64],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// 标成读完（`finished_at` 给时间）或改回没读完（None）。读完的书在 Finished 分类里。
    pub fn set_finished(&self, books: &[String], finished_at: Option<i64>) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        for book in books {
            tx.execute(
                "UPDATE books SET finished_at = ?2 WHERE id = ?1",
                params![book, finished_at],
            )?;
        }
        tx.commit()?;
        if finished_at.is_some() && self.remove_downloads_when_finished()? {
            self.remove_downloads(books)?;
        }
        Ok(())
    }

    pub fn remove_downloads_when_finished(&self) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT remove_when_finished FROM download_settings WHERE id = 0",
            [],
            |row| row.get(0),
        )?)
    }

    pub fn set_remove_downloads_when_finished(&self, on: bool) -> Result<()> {
        self.db.execute(
            "UPDATE download_settings SET remove_when_finished = ?1 WHERE id = 0",
            [on],
        )?;
        Ok(())
    }

    pub fn remove_downloads(&self, books: &[String]) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        let mut files = Vec::new();
        for book in books {
            let file: Option<String> = tx
                .query_row(
                    "SELECT file FROM books WHERE id = ?1 AND file IS NOT NULL
                     AND managed_download = 1 AND store_id IS NOT NULL",
                    [book],
                    |row| row.get(0),
                )
                .optional()?;
            if let Some(file) = file {
                tx.execute("UPDATE books SET file = NULL WHERE id = ?1", [book])?;
                files.push(file);
            }
        }
        tx.commit()?;
        for file in files {
            match std::fs::remove_file(self.root.join(file)) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(error.into());
                }
                _ => {}
            }
        }
        Ok(())
    }

    pub fn rename_book(&self, id: &str, title: &str) -> Result<()> {
        let title = title.trim();
        if title.is_empty() {
            bail!("A book title cannot be empty");
        }
        self.db.execute(
            "UPDATE books SET display_title = ?2 WHERE id = ?1",
            params![id, title],
        )?;
        Ok(())
    }

    pub fn hide_from_continue(&self, id: &str) -> Result<()> {
        self.db.execute(
            "UPDATE books SET hidden_from_continue = 1 WHERE id = ?1",
            [id],
        )?;
        Ok(())
    }

    pub fn begin_reading(&self, book: &str, started_at: i64) -> Result<i64> {
        Ok(self.db.query_row(
            "INSERT INTO reading_sessions (book_id, started_at, ended_at) VALUES (?1, ?2, ?2)
             RETURNING id",
            params![book, started_at],
            |row| row.get(0),
        )?)
    }

    pub fn checkpoint_reading(&self, session: i64, ended_at: i64) -> Result<()> {
        self.db.execute(
            "UPDATE reading_sessions SET ended_at = ?2 WHERE id = ?1 AND ended_at < ?2",
            params![session, ended_at],
        )?;
        Ok(())
    }

    pub fn save_reading_goals(&self, settings: ReadingGoalSettings) -> Result<()> {
        let (hour, minute) = settings
            .coaching_time
            .map_or((None, 0), |(hour, minute)| (Some(hour), minute));
        self.db.execute(
            "UPDATE reading_goals SET daily_minutes = ?1, yearly_books = ?2,
                                      coaching_dismissed = ?3, coaching_hour = ?4,
                                      coaching_minute = ?5
             WHERE id = 0",
            params![
                settings.daily_minutes,
                settings.yearly_books,
                settings.coaching_dismissed,
                hour,
                minute,
            ],
        )?;
        Ok(())
    }

    pub fn reading_goals(
        &self,
        now: i64,
        local_day: impl Fn(i64) -> ReadingDay,
    ) -> Result<ReadingGoals> {
        let settings = self.db.query_row(
            "SELECT daily_minutes, yearly_books, coaching_dismissed, coaching_hour, coaching_minute
             FROM reading_goals WHERE id = 0",
            [],
            |row| {
                let hour: Option<u8> = row.get(3)?;
                let minute = row.get(4)?;
                Ok(ReadingGoalSettings {
                    daily_minutes: row.get(0)?,
                    yearly_books: row.get(1)?,
                    coaching_dismissed: row.get(2)?,
                    coaching_time: hour.map(|hour| (hour, minute)),
                })
            },
        )?;
        let today = local_day(now);
        let yesterday = local_day(today.start - 1);
        let target = i64::from(settings.daily_minutes) * 60;
        let mut totals = std::collections::BTreeMap::<i64, (ReadingDay, i64)>::new();
        let mut sessions = self.db.prepare(
            "SELECT started_at, ended_at FROM reading_sessions
             WHERE started_at < ?1 AND ended_at > started_at ORDER BY started_at, ended_at",
        )?;
        let mut rows = sessions.query([now])?;
        let mut counted_until = i64::MIN;
        while let Some(row) = rows.next()? {
            let mut start = row.get::<_, i64>(0)?.max(counted_until);
            let end = row.get::<_, i64>(1)?.min(now);
            while start < end {
                let day = local_day(start);
                let next = end.min(day.end);
                totals.entry(day.start).or_insert((day, 0)).1 += next - start;
                start = next;
            }
            counted_until = counted_until.max(end);
        }
        let mut week_start = today.start;
        for _ in 0..today.weekday {
            week_start = local_day(week_start - 1).start;
        }
        let mut week_seconds = [0; 7];
        let mut streak = 0;
        let mut record = 0;
        let mut next_day = i64::MIN;
        for (day, seconds) in totals.into_values() {
            if day.start >= week_start {
                week_seconds[day.weekday] = seconds;
            }
            if seconds >= target {
                streak = if day.start == next_day { streak + 1 } else { 1 };
                record = record.max(streak);
                next_day = day.end;
            }
        }
        if next_day < yesterday.end {
            streak = 0;
        }
        Ok(ReadingGoals {
            settings,
            week_seconds,
            weekday: today.weekday,
            streak,
            record,
        })
    }

    pub fn books_read_this_year(&self, year_start: i64, now: i64) -> Result<Vec<Book>> {
        let mut books = self.books(Sort::Recent, None)?;
        books.retain(|book| {
            book.finished_at
                .is_some_and(|date| (year_start..=now).contains(&date))
        });
        books.sort_by_key(|book| std::cmp::Reverse(book.finished_at));
        Ok(books)
    }

    /// 把书从书库删掉：记录、书签、高亮、分类成员、文件和封面一起删。先删记录再删文件，
    /// 删到一半中断时留下的只是没人指着的文件，同一本书再导入时照常复用。
    pub fn remove_books(&self, books: &[String]) -> Result<()> {
        for book in books {
            let transaction = self.db.unchecked_transaction()?;
            let files: Option<(Option<String>, Option<String>)> = transaction
                .query_row(
                    "SELECT file, cover FROM books WHERE id = ?1",
                    params![book],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()?;
            transaction.execute("DELETE FROM bookmarks WHERE book_id = ?1", params![book])?;
            transaction.execute("DELETE FROM highlights WHERE book_id = ?1", params![book])?;
            let clips: Vec<String> = transaction
                .prepare("SELECT id FROM clips WHERE book_id = ?1")?
                .query_map(params![book], |row| row.get(0))?
                .collect::<rusqlite::Result<_>>()?;
            transaction.execute("DELETE FROM clips WHERE book_id = ?1", params![book])?;
            transaction.execute("DELETE FROM books WHERE id = ?1", params![book])?;
            transaction.commit()?;
            for clip in clips {
                let _ = std::fs::remove_file(self.clip_audio(&clip));
            }
            let Some((file, cover)) = files else {
                continue;
            };
            for relative in file.into_iter().chain(cover) {
                match std::fs::remove_file(self.root.join(relative)) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                        return Err(error.into());
                    }
                    _ => {}
                }
            }
        }
        Ok(())
    }

    /// 外壳状态；从没存过时是 `defaults`，存着的值认不出来时那一项用 `defaults` 的。
    pub fn shell_state(&self, defaults: ShellState) -> Result<ShellState> {
        let stored = self
            .db
            .query_row(
                "SELECT tab, library_view, sort, open_book FROM shell WHERE id = 0",
                [],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(3)?,
                    ))
                },
            )
            .optional()?;
        let Some((tab, view, sort, open_book)) = stored else {
            return Ok(defaults);
        };
        Ok(ShellState {
            tab: Tab::from_stored(&tab).unwrap_or(defaults.tab),
            view: LibraryView::from_stored(&view).unwrap_or(defaults.view),
            sort: Sort::from_stored(&sort).unwrap_or(defaults.sort),
            open_book,
        })
    }

    pub fn save_shell_state(&self, state: &ShellState) -> Result<()> {
        self.db.execute(
            "INSERT INTO shell (id, tab, library_view, sort, open_book) VALUES (0, ?1, ?2, ?3, ?4)
             ON CONFLICT (id) DO UPDATE SET
                 tab = excluded.tab,
                 library_view = excluded.library_view,
                 sort = excluded.sort,
                 open_book = excluded.open_book",
            params![
                state.tab.stored(),
                state.view.stored(),
                state.sort.stored(),
                state.open_book
            ],
        )?;
        Ok(())
    }

    /// 记下这本书在 `now` 打开过，返回上次读到的位置；第一次打开的书从头开始。
    /// 书不在书库里时建一条没有文件的记录（直接打开 LECTIO_BOOK 的老路径），之后导入同一本书会补上文件。
    pub fn open_book(&self, id: &str, title: &str, now: i64) -> Result<Locator> {
        Ok(self.open_book_position(id, title, now)?.locator)
    }

    pub fn open_book_position(&self, id: &str, title: &str, now: i64) -> Result<ReadingPosition> {
        let position = self.db.query_row(
            "INSERT INTO books (id, file, title, author, cover, added_at, last_opened_at,
                                spine_index, char_offset, progress, finished_at, manual_order)
             VALUES (?1, NULL, ?2, NULL, NULL, ?3, ?3, 0, 0, 0, NULL,
                     (SELECT COALESCE(MIN(manual_order), 0) - 1 FROM books))
             ON CONFLICT (id) DO UPDATE SET last_opened_at = excluded.last_opened_at,
                                           hidden_from_continue = 0
             RETURNING spine_index, char_offset, image_fraction",
            params![id, title, now],
            |row| {
                Ok(ReadingPosition {
                    locator: Locator {
                        spine_index: row.get(0)?,
                        char_offset: row.get(1)?,
                    },
                    image_fraction: row.get(2)?,
                })
            },
        )?;
        Ok(position)
    }

    pub fn page_folios(
        &self,
        id: &str,
        modified: SystemTime,
        layout: &str,
        spine_count: usize,
    ) -> Result<Option<Vec<Vec<usize>>>> {
        let stored: Option<String> = self
            .db
            .query_row(
                "SELECT folios FROM page_folios
                 WHERE book_id = ?1 AND epub_modified = ?2 AND layout = ?3",
                params![id, format!("{modified:?}"), layout],
                |row| row.get(0),
            )
            .optional()?;
        let Some(stored) = stored else {
            return Ok(None);
        };
        let folios: Vec<Vec<usize>> = serde_json::from_str(&stored)?;
        Ok((folios.len() == spine_count
            && folios
                .iter()
                .all(|starts| !starts.is_empty() && starts.is_sorted()))
        .then_some(folios))
    }

    pub fn save_page_folios(
        &self,
        id: &str,
        modified: SystemTime,
        layout: &str,
        folios: &[&[usize]],
    ) -> Result<()> {
        self.db.execute(
            "INSERT INTO page_folios (book_id, epub_modified, layout, folios) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (book_id, epub_modified, layout) DO UPDATE SET folios = excluded.folios
             WHERE page_folios.folios <> excluded.folios",
            params![
                id,
                format!("{modified:?}"),
                layout,
                serde_json::to_string(folios)?
            ],
        )?;
        Ok(())
    }

    /// `progress` 是读到全书的几分之几；阅读器还没排完全书、算不出来时给 None，保留上次存的。
    pub fn save_progress(
        &self,
        id: &str,
        locator: Locator,
        progress: Option<f64>,
        chapter_title: Option<&str>,
    ) -> Result<()> {
        self.save_book_position(
            id,
            ReadingPosition {
                locator,
                image_fraction: None,
            },
            progress,
            chapter_title,
        )
    }

    pub fn save_book_position(
        &self,
        id: &str,
        position: ReadingPosition,
        progress: Option<f64>,
        chapter_title: Option<&str>,
    ) -> Result<()> {
        self.db.execute(
            "UPDATE books SET spine_index = ?2, char_offset = ?3, progress = COALESCE(?4, progress),
                              chapter_title = ?5, image_fraction = ?6
             WHERE id = ?1",
            params![id, position.locator.spine_index, position.locator.char_offset, progress, chapter_title, position.image_fraction],
        )?;
        Ok(())
    }

    pub fn save_pdf_page(&self, id: &str, page: usize, chapter_title: Option<&str>) -> Result<()> {
        self.db.execute(
            "UPDATE books SET spine_index = ?2, char_offset = 0,
                              progress = (?2 + 1.0) / pdf_pages, chapter_title = ?3
             WHERE id = ?1 AND format = 'pdf' AND ?2 < pdf_pages",
            params![id, page, chapter_title],
        )?;
        Ok(())
    }

    pub fn profile(&self) -> Result<Profile> {
        let stored = self
            .db
            .query_row("SELECT name, avatar FROM profile WHERE id = 0", [], |row| {
                Ok((
                    row.get::<_, Option<String>>(0)?,
                    row.get::<_, Option<String>>(1)?,
                ))
            })
            .optional()?;
        let (name, avatar) = stored.unwrap_or_default();
        Ok(Profile {
            name,
            avatar: avatar.map(|file| self.root.join(file)),
        })
    }

    pub fn set_profile_name(&self, name: Option<&str>) -> Result<()> {
        let name = name.map(str::trim).filter(|name| !name.is_empty());
        self.db.execute(
            "INSERT INTO profile (id, name, avatar) VALUES (0, ?1, NULL)
             ON CONFLICT (id) DO UPDATE SET name = excluded.name",
            params![name],
        )?;
        Ok(())
    }

    /// 头像每次换一个文件名：UIImage 按路径缓存，同名覆盖会显示旧图。
    pub fn set_profile_avatar(&self, png: Option<&[u8]>) -> Result<()> {
        let old = self.profile()?.avatar;
        let file = match png {
            Some(png) => {
                let file = format!("avatar-{:016x}.png", rand_suffix());
                let temp = self.root.join(format!("{file}.part"));
                std::fs::write(&temp, png)?;
                std::fs::rename(&temp, self.root.join(&file))?;
                Some(file)
            }
            None => None,
        };
        self.db.execute(
            "INSERT INTO profile (id, name, avatar) VALUES (0, NULL, ?1)
             ON CONFLICT (id) DO UPDATE SET avatar = excluded.avatar",
            params![file],
        )?;
        if let Some(old) = old {
            let _ = std::fs::remove_file(old);
        }
        Ok(())
    }

    pub fn dubbing_settings(&self) -> Result<DubbingSettings> {
        let stored = self
            .db
            .query_row(
                "SELECT text_base, text_model, voice_model, voice_id, voice_name, scene, scene_listening
                 FROM dubbing_settings WHERE id = 0",
                [],
                |row| {
                    Ok(DubbingSettings {
                        text_base: row.get(0)?,
                        text_model: row.get(1)?,
                        voice_model: row.get(2)?,
                        voice_id: row.get(3)?,
                        voice_name: row.get(4)?,
                        scene: row.get(5)?,
                        scene_listening: row.get(6)?,
                    })
                },
            )
            .optional()?;
        Ok(stored.unwrap_or_else(|| DubbingSettings {
            text_base: None,
            text_model: None,
            voice_model: DEFAULT_VOICE_MODEL.to_owned(),
            voice_id: None,
            voice_name: None,
            scene: true,
            scene_listening: false,
        }))
    }

    pub fn save_dubbing_settings(&self, settings: &DubbingSettings) -> Result<()> {
        self.db.execute(
            "INSERT INTO dubbing_settings (id, text_base, text_model, voice_model, voice_id, voice_name,
                 scene, scene_listening)
             VALUES (0, ?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (id) DO UPDATE SET text_base = excluded.text_base,
                 text_model = excluded.text_model, voice_model = excluded.voice_model,
                 voice_id = excluded.voice_id, voice_name = excluded.voice_name,
                 scene = excluded.scene, scene_listening = excluded.scene_listening",
            params![
                settings.text_base,
                settings.text_model,
                settings.voice_model,
                settings.voice_id,
                settings.voice_name,
                settings.scene,
                settings.scene_listening,
            ],
        )?;
        Ok(())
    }

    /// 存着的阅读设置；从没存过时是 `defaults`。存的翻页方式、外观、压暗档位认不出来（比如来自更新的版本）时用 `defaults` 的。
    pub fn reader_settings(&self, defaults: ReaderSettings) -> Result<ReaderSettings> {
        let appearance = self
            .db
            .query_row(
                "SELECT appearance FROM appearance WHERE id = 0",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .and_then(|stored| Appearance::from_stored(&stored))
            .unwrap_or(defaults.appearance);
        let (line_guide, dimming) = self
            .db
            .query_row(
                "SELECT enabled, dimming FROM line_guide WHERE id = 0",
                [],
                |row| Ok((row.get::<_, bool>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?
            .map_or(
                (defaults.line_guide, defaults.dimming),
                |(enabled, dimming)| {
                    (
                        enabled,
                        Dimming::from_stored(&dimming).unwrap_or(defaults.dimming),
                    )
                },
            );
        let stored = self
            .db
            .query_row(
                "SELECT theme, font_size, page_turn FROM settings WHERE id = 0",
                [],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, f32>(1)?,
                        row.get::<_, String>(2)?,
                    ))
                },
            )
            .optional()?;
        let Some((theme, font_size, page_turn)) = stored else {
            return Ok(ReaderSettings {
                appearance,
                line_guide,
                dimming,
                ..defaults
            });
        };
        Ok(ReaderSettings {
            theme,
            font_size,
            page_turn: PageTurn::from_stored(&page_turn).unwrap_or(defaults.page_turn),
            appearance,
            line_guide,
            dimming,
        })
    }

    pub fn book_page_direction(&self, book_id: &str) -> Result<Option<PageDirection>> {
        let rtl = self
            .db
            .query_row(
                "SELECT rtl FROM book_page_directions WHERE book_id = ?1",
                [book_id],
                |row| row.get::<_, bool>(0),
            )
            .optional()?;
        Ok(rtl.map(|rtl| {
            if rtl {
                PageDirection::Rtl
            } else {
                PageDirection::Ltr
            }
        }))
    }

    pub fn set_book_page_direction(
        &self,
        book_id: &str,
        direction: Option<PageDirection>,
    ) -> Result<()> {
        if let Some(direction) = direction {
            self.db.execute(
                "INSERT INTO book_page_directions (book_id, rtl) VALUES (?1, ?2)
                 ON CONFLICT (book_id) DO UPDATE SET rtl = excluded.rtl",
                params![book_id, direction == PageDirection::Rtl],
            )?;
        } else {
            self.db.execute(
                "DELETE FROM book_page_directions WHERE book_id = ?1",
                [book_id],
            )?;
        }
        Ok(())
    }

    /// 这本书的阅读设置；还没存过时是上次改过的那份（`reader_settings`）。
    pub fn book_settings(&self, book_id: &str, defaults: ReaderSettings) -> Result<ReaderSettings> {
        let stored = self
            .db
            .query_row(
                "SELECT theme, font_size, page_turn, appearance, line_guide, dimming
                 FROM book_settings WHERE book_id = ?1",
                params![book_id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, f32>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, bool>(4)?,
                        row.get::<_, String>(5)?,
                    ))
                },
            )
            .optional()?;
        let Some((theme, font_size, page_turn, appearance, line_guide, dimming)) = stored else {
            return self.reader_settings(defaults);
        };
        Ok(ReaderSettings {
            theme,
            font_size,
            page_turn: PageTurn::from_stored(&page_turn).unwrap_or(defaults.page_turn),
            appearance: Appearance::from_stored(&appearance).unwrap_or(defaults.appearance),
            line_guide,
            dimming: Dimming::from_stored(&dimming).unwrap_or(defaults.dimming),
        })
    }

    /// 存这本书的设置，同时记成上次的设置，下一本没打开过的书照这样开。
    pub fn save_book_settings(&self, book_id: &str, settings: &ReaderSettings) -> Result<()> {
        let transaction = self.db.unchecked_transaction()?;
        transaction.execute(
            "INSERT INTO book_settings
                 (book_id, theme, font_size, page_turn, appearance, line_guide, dimming)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (book_id) DO UPDATE SET
                 theme = excluded.theme,
                 font_size = excluded.font_size,
                 page_turn = excluded.page_turn,
                 appearance = excluded.appearance,
                 line_guide = excluded.line_guide,
                 dimming = excluded.dimming",
            params![
                book_id,
                settings.theme,
                settings.font_size,
                settings.page_turn.stored(),
                settings.appearance.stored(),
                settings.line_guide,
                settings.dimming.stored()
            ],
        )?;
        self.save_reader_settings(settings)?;
        transaction.commit()?;
        Ok(())
    }

    pub fn save_reader_settings(&self, settings: &ReaderSettings) -> Result<()> {
        self.db.execute(
            "INSERT INTO settings (id, theme, font_size, page_turn) VALUES (0, ?1, ?2, ?3)
             ON CONFLICT (id) DO UPDATE SET
                 theme = excluded.theme,
                 font_size = excluded.font_size,
                 page_turn = excluded.page_turn",
            params![
                settings.theme,
                settings.font_size,
                settings.page_turn.stored()
            ],
        )?;
        self.db.execute(
            "INSERT INTO appearance (id, appearance) VALUES (0, ?1)
             ON CONFLICT (id) DO UPDATE SET appearance = excluded.appearance",
            params![settings.appearance.stored()],
        )?;
        self.db.execute(
            "INSERT INTO line_guide (id, enabled, dimming) VALUES (0, ?1, ?2)
             ON CONFLICT (id) DO UPDATE SET
                 enabled = excluded.enabled,
                 dimming = excluded.dimming",
            params![settings.line_guide, settings.dimming.stored()],
        )?;
        Ok(())
    }

    /// 所有改过的主题，按主题名。分栏认不出来时当作 Auto。
    pub fn theme_customizations(&self) -> Result<Vec<(String, ThemeCustomization)>> {
        let mut statement = self.db.prepare(
            "SELECT theme, font, bold, layout, line_spacing, character_spacing, word_spacing,
                    margins, columns, justify
             FROM theme_customizations ORDER BY theme",
        )?;
        let rows = statement.query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                ThemeCustomization {
                    font: row.get(1)?,
                    bold: row.get(2)?,
                    layout: row.get(3)?,
                    line_spacing: row.get(4)?,
                    character_spacing: row.get(5)?,
                    word_spacing: row.get(6)?,
                    margins: row.get(7)?,
                    columns: Columns::from_stored(&row.get::<_, String>(8)?)
                        .unwrap_or(Columns::Auto),
                    justify: row.get(9)?,
                },
            ))
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn save_theme_customization(
        &self,
        theme: &str,
        customization: &ThemeCustomization,
    ) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO theme_customizations
                 (theme, font, bold, layout, line_spacing, character_spacing, word_spacing,
                  margins, columns, justify)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                theme,
                customization.font,
                customization.bold,
                customization.layout,
                customization.line_spacing,
                customization.character_spacing,
                customization.word_spacing,
                customization.margins,
                customization.columns.stored(),
                customization.justify
            ],
        )?;
        Ok(())
    }

    /// Reset Theme：这个主题回到没改过的样子。
    pub fn remove_theme_customization(&self, theme: &str) -> Result<()> {
        self.db.execute(
            "DELETE FROM theme_customizations WHERE theme = ?1",
            params![theme],
        )?;
        Ok(())
    }

    /// 按书中顺序排好的书签。
    pub fn bookmarks(&self, id: &str) -> Result<Vec<Bookmark>> {
        let mut statement = self.db.prepare(
            "SELECT spine_index, char_offset, created_at FROM bookmarks
             WHERE book_id = ?1 ORDER BY spine_index, char_offset",
        )?;
        let rows = statement.query_map(params![id], |row| {
            Ok(Bookmark {
                locator: Locator {
                    spine_index: row.get(0)?,
                    char_offset: row.get(1)?,
                },
                created_at: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn add_bookmark(&self, id: &str, bookmark: Bookmark) -> Result<()> {
        self.db.execute(
            "INSERT OR IGNORE INTO bookmarks (book_id, spine_index, char_offset, created_at)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                id,
                bookmark.locator.spine_index,
                bookmark.locator.char_offset,
                bookmark.created_at
            ],
        )?;
        Ok(())
    }

    pub fn remove_bookmark(&self, id: &str, locator: Locator) -> Result<()> {
        self.db.execute(
            "DELETE FROM bookmarks WHERE book_id = ?1 AND spine_index = ?2 AND char_offset = ?3",
            params![id, locator.spine_index, locator.char_offset],
        )?;
        Ok(())
    }

    pub fn remove_bookmarks(&mut self, id: &str, locators: &[Locator]) -> Result<()> {
        let transaction = self.db.transaction()?;
        {
            let mut delete = transaction.prepare(
                "DELETE FROM bookmarks WHERE book_id = ?1 AND spine_index = ?2 AND char_offset = ?3",
            )?;
            for locator in locators {
                delete.execute(params![id, locator.spine_index, locator.char_offset])?;
            }
        }
        Ok(transaction.commit()?)
    }

    pub fn highlights(&self, id: &str) -> Result<Vec<Highlight>> {
        let mut statement = self.db.prepare(
            "SELECT spine_index, start_offset, end_offset, style, note, created_at FROM highlights
             WHERE book_id = ?1 ORDER BY spine_index, start_offset, end_offset",
        )?;
        let mut rows = statement.query([id])?;
        let mut highlights = Vec::new();
        while let Some(row) = rows.next()? {
            let selection = Selection::new(row.get(0)?, row.get::<_, usize>(1)?..row.get(2)?)
                .context("高亮区间无效")?;
            let style: String = row.get(3)?;
            highlights.push(Highlight {
                selection,
                style: HighlightStyle::from_stored(&style)
                    .with_context(|| format!("未知的高亮样式 {style}"))?,
                note: row.get(4)?,
                created_at: row.get(5)?,
            });
        }
        Ok(highlights)
    }

    pub fn add_highlight(&self, id: &str, highlight: &Highlight) -> Result<()> {
        let selection = highlight.selection;
        let range = selection.range();
        self.db.execute(
            "INSERT INTO highlights (book_id, spine_index, start_offset, end_offset, style, note, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT (book_id, spine_index, start_offset, end_offset) DO NOTHING",
            params![
                id, selection.spine_index(), range.start, range.end, highlight.style.stored(),
                highlight.note, highlight.created_at,
            ],
        )?;
        Ok(())
    }

    pub fn set_highlight_style(
        &self,
        id: &str,
        selection: Selection,
        style: HighlightStyle,
    ) -> Result<()> {
        let range = selection.range();
        self.db.execute(
            "UPDATE highlights SET style = ?5
             WHERE book_id = ?1 AND spine_index = ?2 AND start_offset = ?3 AND end_offset = ?4",
            params![
                id,
                selection.spine_index(),
                range.start,
                range.end,
                style.stored()
            ],
        )?;
        Ok(())
    }

    pub fn set_highlight_note(
        &self,
        id: &str,
        selection: Selection,
        note: Option<&str>,
    ) -> Result<()> {
        let range = selection.range();
        self.db.execute(
            "UPDATE highlights SET note = ?5
             WHERE book_id = ?1 AND spine_index = ?2 AND start_offset = ?3 AND end_offset = ?4",
            params![id, selection.spine_index(), range.start, range.end, note],
        )?;
        Ok(())
    }

    pub fn new_clip_id() -> String {
        format!("{:016x}", rand_suffix())
    }

    pub fn clip_audio(&self, clip_id: &str) -> PathBuf {
        self.root.join("Dubbing").join(format!("{clip_id}.mp3"))
    }

    /// 音频要先用 `dubbing::save_audio` 写到 `clip_audio`。同一个选区再配一次时换掉旧的，旧音频删掉。
    pub fn save_clip(&self, book_id: &str, clip: &Clip) -> Result<()> {
        let selection = clip.selection;
        let range = selection.range();
        let replaced = self.clip_id(book_id, selection)?;
        let anchors: Vec<(usize, usize)> = clip
            .anchors
            .iter()
            .map(|anchor| (anchor.start, anchor.end))
            .collect();
        self.db.execute(
            "INSERT OR REPLACE INTO clips (book_id, spine_index, start_offset, end_offset, id,
                 voice_id, voice_name, model, text, script, spoken, starts, length, anchors, created_at,
                 scene)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
                book_id,
                selection.spine_index(),
                range.start,
                range.end,
                clip.id,
                clip.voice_id,
                clip.voice_name,
                clip.model,
                clip.text,
                serde_json::to_string(&clip.script)?,
                clip.spoken,
                serde_json::to_string(&clip.starts)?,
                clip.length,
                serde_json::to_string(&anchors)?,
                clip.created_at,
                clip.scene,
            ],
        )?;
        if let Some(old) = replaced.filter(|old| *old != clip.id) {
            let _ = std::fs::remove_file(self.clip_audio(&old));
        }
        Ok(())
    }

    /// 盖住整个选区的配音里最短的那段：选中配过音的一部分，放的是那一整段。
    pub fn clip_covering(&self, book_id: &str, selection: Selection) -> Result<Option<Clip>> {
        let range = selection.range();
        let stored = self
            .db
            .query_row(
                "SELECT spine_index, start_offset, end_offset, id, voice_id, voice_name, model,
                     text, script, spoken, starts, length, anchors, created_at, scene
                 FROM clips
                 WHERE book_id = ?1 AND spine_index = ?2 AND start_offset <= ?3 AND end_offset >= ?4
                 ORDER BY end_offset - start_offset LIMIT 1",
                params![book_id, selection.spine_index(), range.start, range.end],
                |row| {
                    Ok((
                        (
                            row.get::<_, usize>(0)?,
                            row.get::<_, usize>(1)?,
                            row.get::<_, usize>(2)?,
                        ),
                        (
                            row.get::<_, String>(3)?,
                            row.get::<_, String>(4)?,
                            row.get::<_, String>(5)?,
                            row.get::<_, String>(6)?,
                            row.get::<_, String>(7)?,
                        ),
                        (
                            row.get::<_, String>(8)?,
                            row.get::<_, String>(9)?,
                            row.get::<_, String>(10)?,
                            row.get::<_, f32>(11)?,
                            row.get::<_, String>(12)?,
                            row.get::<_, i64>(13)?,
                            row.get::<_, bool>(14)?,
                        ),
                    ))
                },
            )
            .optional()?;
        let Some((
            (spine, start, end),
            (id, voice_id, voice_name, model, text),
            (script, spoken, starts, length, anchors, created_at, scene),
        )) = stored
        else {
            return Ok(None);
        };
        let anchors: Vec<(usize, usize)> = serde_json::from_str(&anchors)?;
        Ok(Some(Clip {
            id,
            selection: Selection::new(spine, start..end).context("配音区间无效")?,
            voice_id,
            voice_name,
            model,
            text,
            script: serde_json::from_str(&script)?,
            spoken,
            starts: serde_json::from_str(&starts)?,
            length,
            anchors: anchors.into_iter().map(|(start, end)| start..end).collect(),
            scene,
            created_at,
        }))
    }

    /// 这本书配过音的地方，按章、按起点排：阅读界面在页上标出来，点了放。
    pub fn clip_selections(&self, book_id: &str) -> Result<Vec<Selection>> {
        let mut query = self.db.prepare(
            "SELECT spine_index, start_offset, end_offset FROM clips
             WHERE book_id = ?1 ORDER BY spine_index, start_offset, end_offset",
        )?;
        let rows = query.query_map(params![book_id], |row| {
            Ok((
                row.get::<_, usize>(0)?,
                row.get::<_, usize>(1)?,
                row.get::<_, usize>(2)?,
            ))
        })?;
        rows.map(|row| {
            let (spine, start, end) = row?;
            Selection::new(spine, start..end).context("配音区间无效")
        })
        .collect()
    }

    pub fn remove_clip(&self, book_id: &str, selection: Selection) -> Result<()> {
        let Some(id) = self.clip_id(book_id, selection)? else {
            return Ok(());
        };
        self.db
            .execute("DELETE FROM clips WHERE id = ?1", params![id])?;
        match std::fs::remove_file(self.clip_audio(&id)) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error.into()),
            _ => Ok(()),
        }
    }

    fn clip_id(&self, book_id: &str, selection: Selection) -> Result<Option<String>> {
        let range = selection.range();
        Ok(self
            .db
            .query_row(
                "SELECT id FROM clips
                 WHERE book_id = ?1 AND spine_index = ?2 AND start_offset = ?3 AND end_offset = ?4",
                params![book_id, selection.spine_index(), range.start, range.end],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub fn remove_highlights(&mut self, id: &str, selections: &[Selection]) -> Result<()> {
        let transaction = self.db.transaction()?;
        {
            let mut delete = transaction.prepare(
                "DELETE FROM highlights
                 WHERE book_id = ?1 AND spine_index = ?2 AND start_offset = ?3 AND end_offset = ?4",
            )?;
            for selection in selections {
                let range = selection.range();
                delete.execute(params![id, selection.spine_index(), range.start, range.end])?;
            }
        }
        Ok(transaction.commit()?)
    }
}

/// 书签卡片上的日期，照 iOS 英文界面的相对日期：今天、昨天，再早是 "Dec 2, 2026"。
/// `utc_offset` 是本地时间比 UTC 快的秒数：是不是"今天"按本地日历算。
pub fn bookmark_date(created_at: i64, now: i64, utc_offset: i64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let local_day = |time: i64| (time + utc_offset).div_euclid(86_400);
    match local_day(now) - local_day(created_at) {
        0 => "Today".to_string(),
        1 => "Yesterday".to_string(),
        _ => {
            // 从 1970-01-01 起的天数换成公历日期（Howard Hinnant 的 civil_from_days）。
            let z = local_day(created_at) + 719_468;
            let era = z.div_euclid(146_097);
            let day_of_era = z.rem_euclid(146_097);
            let year_of_era =
                (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
            let day_of_year =
                day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
            let shifted_month = (5 * day_of_year + 2) / 153;
            let day = day_of_year - (153 * shifted_month + 2) / 5 + 1;
            let month = if shifted_month < 10 {
                shifted_month + 3
            } else {
                shifted_month - 9
            };
            let year = year_of_era + era * 400 + i64::from(month <= 2);
            format!("{} {day}, {year}", MONTHS[(month - 1) as usize])
        }
    }
}

fn rand_suffix() -> u64 {
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let digest = Sha256::digest(nanos.to_le_bytes());
    u64::from_le_bytes(digest[..8].try_into().expect("eight bytes"))
}
