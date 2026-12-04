use std::fs::File;
use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

use crate::flow::Locator;

/// 本机书库：一个 SQLite 文件，记着每本书读到哪里、它的书签，和阅读设置。
/// `Locator` 的 (spine_index, char_offset) 原样存盘，所以 `flow` 的字符偏移算法从此是存盘格式。
pub struct Library {
    db: Connection,
}

/// `created_at` 是 Unix 时间（秒）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Bookmark {
    pub locator: Locator,
    pub created_at: i64,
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

/// 阅读设置，所有书共用，和 Apple 图书一样换一本书不换主题。主题存名字、字号存点数：
/// 主题表或字号档位以后变了，存着的值照样指得到。
#[derive(Clone, Debug, PartialEq)]
pub struct ReaderSettings {
    pub theme: String,
    pub font_size: f32,
    pub page_turn: PageTurn,
    pub appearance: Appearance,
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

impl Library {
    pub fn open(path: &Path) -> Result<Library> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let db =
            Connection::open(path).with_context(|| format!("打不开书库 {}", path.display()))?;
        // 每次翻页都写一次进度，而写在主线程上：WAL 加 synchronous=NORMAL 时提交不等 fsync，
        // 只有检查点才落盘；断电最多丢最后几次翻页，库本身不会坏。
        db.execute_batch("PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL;")?;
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
        // 下面两张表不占 user_version：书库的迁移序号归书库外壳那条分支，这里只按需建表。
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS appearance (
                 id INTEGER PRIMARY KEY CHECK (id = 0),
                 appearance TEXT NOT NULL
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
             );",
        )?;
        Ok(Library { db })
    }

    /// 记下这本书在 `now` 打开过，返回上次读到的位置；第一次打开的书从头开始。
    pub fn open_book(&self, id: &str, title: &str, now: i64) -> Result<Locator> {
        let locator = self.db.query_row(
            "INSERT INTO books (id, title, spine_index, char_offset, opened_at)
             VALUES (?1, ?2, 0, 0, ?3)
             ON CONFLICT (id) DO UPDATE SET title = excluded.title, opened_at = excluded.opened_at
             RETURNING spine_index, char_offset",
            params![id, title, now],
            |row| {
                Ok(Locator {
                    spine_index: row.get(0)?,
                    char_offset: row.get(1)?,
                })
            },
        )?;
        Ok(locator)
    }

    pub fn save_progress(&self, id: &str, locator: Locator) -> Result<()> {
        self.db.execute(
            "UPDATE books SET spine_index = ?2, char_offset = ?3 WHERE id = ?1",
            params![id, locator.spine_index, locator.char_offset],
        )?;
        Ok(())
    }

    /// 存着的阅读设置；从没存过时是 `defaults`。存的翻页方式、外观认不出来（比如来自更新的版本）时用 `defaults` 的。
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
                ..defaults
            });
        };
        Ok(ReaderSettings {
            theme,
            font_size,
            page_turn: PageTurn::from_stored(&page_turn).unwrap_or(defaults.page_turn),
            appearance,
        })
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
