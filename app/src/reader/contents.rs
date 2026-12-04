use gpui::{
    AnyElement, BoxShadow, Context, FontWeight, IntoElement, SharedString, div, prelude::*, px, rgb,
};
use lectio_core::flow::Locator;
use lectio_core::library::bookmark_date;

use super::chrome::{chrome_icon, glass_button, icon};
use super::{ContentsTab, Overlay, Position, Reader};

// 量自录屏第 28–34 秒（t030、t034 和 sheet_01）：面板顶边 y=63，上角圆角约 38pt；✕ 圆心 (41, 104)；
// 书名中心 y=97，“Page 5 of 702”中心 y=113；分段控件 x 25–415、中心 y=152、高 31；
// 第一行目录中心 y=206，行高 52，文字左缩进 25，页码右对齐到 x=415。
// 面板跟系统的浅色外观走，不跟阅读主题：录屏里 Calm 页面上弹出的是中性浅灰面板。
const TOP: f32 = 63.0;
const RADIUS: f32 = 38.0;
const INSET: f32 = 25.0;
const SEGMENTS_TOP: f32 = 73.5;
const SEGMENTS_HEIGHT: f32 = 31.0;
const LIST_TOP: f32 = 117.0;
pub(super) const ROW: f32 = 52.0;
const SHEET_BG: u32 = 0xF9F9F9;
const LABEL: u32 = 0x000000;
const SECONDARY: u32 = 0x8A8A8E;
const TERTIARY: u32 = 0xABABAB;
const SEPARATOR: u32 = 0xE3E3E3;
const TRACK: u32 = 0xEEEEEF;
const CARD: u32 = 0xEFEFEF;
const CURRENT_ROW: u32 = 0xEBEBEB;

impl Reader {
    pub(super) fn render_contents(
        &self,
        presence: f32,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let sheet_height = height - TOP;
        let position = self.page_number(self.at).zip(self.total_pages());
        let body = match self.contents_tab {
            ContentsTab::Chapters => self.chapter_list(cx),
            ContentsTab::Bookmarks => self.bookmark_list(sheet_height, cx),
            ContentsTab::Highlights => empty_state(
                "No Highlights or Notes",
                "Touch and hold a word to start a selection, drag to take in a whole passage, \
                 then choose Highlight or Note. You can add a note to any highlight later.",
                self.display_serif.clone(),
                sheet_height,
            ),
        };

        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("contents-backdrop")
                    .absolute()
                    .inset_0()
                    .bg(gpui::hsla(0.0, 0.0, 0.0, 0.15 * presence))
                    .occlude()
                    .on_click(cx.listener(|reader, _, _, cx| {
                        if reader.sheet_sliding() {
                            return;
                        }
                        reader.set_overlay(Overlay::None);
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("contents")
                    .absolute()
                    .left_0()
                    .top(px(TOP + (1.0 - presence) * sheet_height))
                    .w(px(width))
                    .h(px(sheet_height))
                    .rounded_t(px(RADIUS))
                    .overflow_hidden()
                    .bg(rgb(SHEET_BG))
                    .shadow(vec![BoxShadow {
                        color: gpui::hsla(0.0, 0.0, 0.0, 0.12),
                        offset: gpui::point(px(0.0), px(-2.0)),
                        blur_radius: px(20.0),
                        spread_radius: px(0.0),
                        inset: false,
                    }])
                    .occlude()
                    .text_color(rgb(LABEL))
                    .child(body)
                    .child(
                        glass_button("contents-close", 44.0, false)
                            .left(px(41.0 - 22.0))
                            .top(px(104.0 - TOP - 22.0))
                            .on_click(cx.listener(|reader, _, _, cx| {
                                reader.set_overlay(Overlay::None);
                                cx.notify();
                            }))
                            .child(icon("close", 20.0, chrome_icon(false))),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(90.0))
                            .right(px(90.0))
                            .top(px(97.0 - TOP - 9.0))
                            .flex()
                            .flex_col()
                            .items_center()
                            .child(
                                div()
                                    .h(px(18.0))
                                    .line_height(px(18.0))
                                    .text_size(px(15.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(self.title.clone()),
                            )
                            .children(position.map(|(number, total)| {
                                div()
                                    .flex()
                                    .gap(px(4.0))
                                    .text_size(px(13.0))
                                    .line_height(px(14.0))
                                    .child(div().text_color(rgb(SECONDARY)).child("Page"))
                                    .child(format!("{number} of {total}"))
                            })),
                    )
                    .child(self.segments(width, cx)),
            )
    }

    fn segments(&self, width: f32, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let tabs = [
            (ContentsTab::Chapters, "Chapters"),
            (ContentsTab::Bookmarks, "Bookmarks"),
            (ContentsTab::Highlights, "Highlights"),
        ];
        div()
            .absolute()
            .left(px(INSET))
            .top(px(SEGMENTS_TOP))
            .w(px(width - 2.0 * INSET))
            .h(px(SEGMENTS_HEIGHT))
            .p(px(2.0))
            .flex()
            .rounded_full()
            .bg(rgb(TRACK))
            .children(tabs.into_iter().map(|(tab, label)| {
                let selected = self.contents_tab == tab;
                div()
                    .id(label)
                    .flex_1()
                    .h_full()
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .text_size(px(15.0))
                    .when(selected, |segment| {
                        segment.bg(rgb(0xFFFFFF)).shadow(vec![BoxShadow {
                            color: gpui::hsla(0.0, 0.0, 0.0, 0.10),
                            offset: gpui::point(px(0.0), px(1.0)),
                            blur_radius: px(3.0),
                            spread_radius: px(0.0),
                            inset: false,
                        }])
                    })
                    .on_click(cx.listener(move |reader, _, _, cx| {
                        reader.contents_tab = tab;
                        cx.notify();
                    }))
                    .child(label)
            }))
    }

    fn chapter_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let current = self.current_toc();
        div()
            .id("toc")
            .track_scroll(&self.toc_scroll)
            .overflow_y_scroll()
            .absolute()
            .left_0()
            .right_0()
            .top(px(LIST_TOP))
            .bottom_0()
            .pb(px(40.0))
            .children(self.toc.iter().enumerate().map(|(index, (title, spine))| {
                let spine = *spine;
                let page = self.page_number(Position { spine, page: 0 });
                div()
                    .id(("toc-row", index))
                    .h(px(ROW))
                    .px(px(12.0))
                    .on_click(cx.listener(move |reader, _, _, cx| {
                        reader.jump_to(Locator {
                            spine_index: spine,
                            char_offset: 0,
                        });
                        reader.set_overlay(Overlay::None);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .size_full()
                            .px(px(INSET - 12.0))
                            .flex()
                            .items_center()
                            .justify_between()
                            .rounded(px(14.0))
                            .when(current == Some(index), |row| row.bg(rgb(CURRENT_ROW)))
                            .child(
                                div()
                                    .text_size(px(15.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(autospace(title)),
                            )
                            .children(page.map(|page| {
                                div()
                                    .text_size(px(15.0))
                                    .text_color(rgb(TERTIARY))
                                    .child(page.to_string())
                            })),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(INSET))
                            .right(px(INSET))
                            .bottom_0()
                            .h(px(1.0 / 3.0))
                            .bg(rgb(SEPARATOR)),
                    )
            }))
            .into_any_element()
    }

    fn bookmark_list(&self, sheet_height: f32, cx: &mut Context<Self>) -> AnyElement {
        if self.bookmarks.is_empty() {
            return empty_state(
                "No Bookmarks",
                "Tap the bookmark button while reading to mark a page.",
                self.display_serif.clone(),
                sheet_height,
            );
        }
        let now = super::unix_now();
        let utc_offset = local_utc_offset(now);
        div()
            .id("bookmarks")
            .overflow_y_scroll()
            .absolute()
            .left(px(8.0))
            .right(px(8.0))
            .top(px(LIST_TOP))
            .bottom_0()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .children(self.bookmarks.iter().enumerate().map(|(index, bookmark)| {
                let date = bookmark_date(bookmark.created_at, now, utc_offset);
                let bookmark = bookmark.locator;
                let title = self
                    .toc
                    .iter()
                    .rfind(|(_, spine)| *spine <= bookmark.spine_index)
                    .map(|(title, _)| title.clone())
                    .unwrap_or_else(|| self.title.clone());
                let page = self.pages(bookmark.spine_index).and_then(|pages| {
                    self.page_number(Position {
                        spine: bookmark.spine_index,
                        page: super::page_for(pages, bookmark.char_offset),
                    })
                });
                div()
                    .id(("bookmark", index))
                    .flex_none()
                    .h(px(71.0))
                    .px(px(17.0))
                    .pt(px(14.0))
                    .rounded(px(20.0))
                    .bg(rgb(CARD))
                    .on_click(cx.listener(move |reader, _, _, cx| {
                        reader.jump_to(bookmark);
                        reader.set_overlay(Overlay::None);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .text_size(px(17.0))
                            .line_height(px(22.0))
                            .child(title)
                            .children(page.map(|page| {
                                div().text_color(rgb(TERTIARY)).child(page.to_string())
                            })),
                    )
                    .child(
                        div()
                            .text_size(px(15.0))
                            .line_height(px(24.0))
                            .text_color(rgb(TERTIARY))
                            .child(date),
                    )
            }))
            .into_any_element()
    }
}

/// 空列表的提示：衬线标题加一段灰字，放在面板正中（录屏第 34 秒，标题中心约在 y=511）。
fn empty_state(
    title: &'static str,
    detail: &'static str,
    serif: SharedString,
    sheet_height: f32,
) -> AnyElement {
    let center = (511.0 - TOP).min(sheet_height / 2.0);
    div()
        .absolute()
        .left(px(38.0))
        .right(px(38.0))
        .top(px(center - 14.0))
        .flex()
        .flex_col()
        .items_center()
        .gap(px(2.0))
        .child(
            div()
                .font_family(serif)
                .text_size(px(22.0))
                .line_height(px(26.0))
                .child(title),
        )
        .child(
            div()
                .text_size(px(15.0))
                .line_height(px(20.0))
                .text_center()
                .text_color(rgb(SECONDARY))
                .child(detail),
        )
        .into_any_element()
}

/// 本地时间比 UTC 快的秒数。标准库没有时区，直接问 C 库；Apple 平台的 localtime_r 线程安全。
fn local_utc_offset(now: i64) -> i64 {
    let time: libc::time_t = now;
    // SAFETY: localtime_r 只写入传进去的 tm；全零的 tm 是合法的初值。
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&time, &mut local) }.is_null() {
        return 0;
    }
    local.tm_gmtoff
}

/// 汉字和西文数字之间加四分之一空格，对应 iOS 标签里“第 4 章”那样的自动间距。
fn autospace(text: &str) -> String {
    let is_cjk =
        |c: char| ('\u{4E00}'..='\u{9FFF}').contains(&c) || ('\u{3400}'..='\u{4DBF}').contains(&c);
    let mut out = String::with_capacity(text.len() + 8);
    let mut previous: Option<char> = None;
    for c in text.chars() {
        if let Some(p) = previous
            && ((is_cjk(p) && c.is_ascii_alphanumeric())
                || (p.is_ascii_alphanumeric() && is_cjk(c)))
        {
            out.push('\u{2005}');
        }
        out.push(c);
        previous = Some(c);
    }
    out
}
