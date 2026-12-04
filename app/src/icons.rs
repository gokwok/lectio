use std::borrow::Cow;

use anyhow::Result;
use gpui::{AssetSource, SharedString};

/// 界面图标。`svg()` 只取图形的不透明度，颜色由 `text_color` 决定，所以这里一律画成黑色。
pub struct Icons;

impl AssetSource for Icons {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        let svg = match path {
            "close" => CLOSE,
            "bookmark" => BOOKMARK,
            "bookmark.fill" => BOOKMARK_FILL,
            "ellipsis" => ELLIPSIS,
            "contents" => CONTENTS,
            "search" => SEARCH,
            "sun.small" => SUN_SMALL,
            "sun.large" => SUN_LARGE,
            "page.turn" => PAGE_TURN,
            "appearance" => APPEARANCE,
            "customize" => CUSTOMIZE,
            _ => return Ok(None),
        };
        Ok(Some(Cow::Borrowed(svg.as_bytes())))
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(Vec::new())
    }
}

const CLOSE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M5.5 5.5l13 13M18.5 5.5l-13 13" stroke="#000" stroke-width="1.9" stroke-linecap="round"/></svg>"##;

const BOOKMARK: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M7.2 3.2h9.6c.6 0 1 .4 1 1v16.3l-5.8-4.3-5.8 4.3V4.2c0-.6.4-1 1-1z" fill="none" stroke="#000" stroke-width="1.7" stroke-linejoin="round"/></svg>"##;

const BOOKMARK_FILL: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M7.2 3.2h9.6c.6 0 1 .4 1 1v16.3l-5.8-4.3-5.8 4.3V4.2c0-.6.4-1 1-1z" fill="#000" stroke="#000" stroke-width="1.7" stroke-linejoin="round"/></svg>"##;

const ELLIPSIS: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="5" cy="12" r="2"/><circle cx="12" cy="12" r="2"/><circle cx="19" cy="12" r="2"/></svg>"##;

const CONTENTS: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect x="5" y="3" width="14" height="18" rx="2.5" fill="none" stroke="#000" stroke-width="1.6"/><path d="M8.5 3v6l1.75-1.3L12 9V3" fill="#000"/><path d="M8.5 13h7M8.5 16.5h7" stroke="#000" stroke-width="1.6" stroke-linecap="round"/></svg>"##;

const SEARCH: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="10.5" cy="10.5" r="6.5" fill="none" stroke="#000" stroke-width="1.8"/><path d="M15.4 15.4l5.1 5.1" stroke="#000" stroke-width="1.9" stroke-linecap="round"/></svg>"##;

const SUN_SMALL: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="3.6"/><path d="M12 3.5v2.2M12 18.3v2.2M3.5 12h2.2M18.3 12h2.2M6 6l1.5 1.5M16.5 16.5L18 18M6 18l1.5-1.5M16.5 7.5L18 6" stroke="#000" stroke-width="1.6" stroke-linecap="round"/></svg>"##;

const SUN_LARGE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="4.4"/><path d="M12 1.8v3M12 19.2v3M1.8 12h3M19.2 12h3M4.8 4.8l2.1 2.1M17.1 17.1l2.1 2.1M4.8 19.2l2.1-2.1M17.1 6.9l2.1-2.1" stroke="#000" stroke-width="1.8" stroke-linecap="round"/></svg>"##;

const PAGE_TURN: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M6 3.5h12v10.5l-6.5 6.5H6z" fill="none" stroke="#000" stroke-width="1.7" stroke-linejoin="round"/><path d="M18 14h-5.5c-.6 0-1 .4-1 1v5.5" fill="none" stroke="#000" stroke-width="1.7" stroke-linejoin="round"/></svg>"##;

const APPEARANCE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="M6.5 16a5.5 5.5 0 0 1 11 0z"/><path d="M2.5 16h19M4.5 19.5h15M12 4.5v2.5M5.2 8.7l1.6 1.6M18.8 8.7l-1.6 1.6" stroke="#000" stroke-width="1.6" stroke-linecap="round"/></svg>"##;

const CUSTOMIZE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><circle cx="12" cy="12" r="8.6" fill="none" stroke="#000" stroke-width="1.8"/><path d="M8 7.5l7 4.5-7 4.5z" fill="#000"/></svg>"##;
