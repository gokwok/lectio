use std::time::Instant;

use gpui::{
    BoxShadow, Div, FontWeight, IntoElement, Rgba, SharedString, Stateful, div, prelude::*, px,
    rgb, rgba, svg,
};

#[cfg(target_os = "ios")]
use lectio_core::flow::Locator;
#[cfg(target_os = "ios")]
use lectio_core::library::bookmark_date;

use super::{FADE, HEADER_Y, NOTICE, Reader, centered_line};
#[cfg(target_os = "ios")]
use super::{Overlay, Position};

// 量自 t010：按钮直径 44pt，圆心离屏幕边 42pt；“…”按钮直径 48pt，圆心在 (387.5, 903.5)；
// 进度条从 x=122 到 317，粗 7pt，中心 y=896.5；“5 of 702”中心 y=916。
#[cfg(target_os = "ios")]
const BUTTON: f32 = 44.0;
#[cfg(target_os = "ios")]
const BUTTON_CENTER_X: f32 = 42.0;
#[cfg(target_os = "ios")]
const MORE_BUTTON: f32 = 48.0;
#[cfg(target_os = "ios")]
const MORE_CENTER: (f32, f32) = (387.5, 903.5);
const PROGRESS_X: (f32, f32) = (122.4, 317.0);
const PROGRESS_Y: f32 = 896.5;
const POSITION_Y: f32 = 916.0;

impl Reader {
    /// 界面栏里 GPUI 画的部分：顶上的状态文字，底下的进度条和页码。按钮是原生的（`native_chrome`）。
    pub(super) fn render_chrome(
        &self,
        presence: f32,
        now: Instant,
        height: f32,
    ) -> impl IntoElement + use<> {
        let theme = self.theme();
        let left = self
            .pages(self.at.spine)
            .map_or(0, |pages| pages.len().saturating_sub(self.at.page + 1));
        let status: SharedString = match left {
            0 => self.title.clone(),
            1 => "1 page left in chapter".into(),
            n => format!("{n} pages left in chapter").into(),
        };
        // 书签提示和"还剩几页"在同一处交叉淡入淡出：进来、离开各用 FADE，中间停 NOTICE。
        let (notice, notice_opacity) = match &self.notice {
            Some((notice, since)) => {
                let age = now.duration_since(*since).as_secs_f32();
                let fade = FADE.as_secs_f32();
                let leaving = (NOTICE.as_secs_f32() + fade - age) / fade;
                (notice.clone(), (age / fade).min(leaving).clamp(0.0, 1.0))
            }
            None => (SharedString::default(), 0.0),
        };
        let position = self
            .page_number(self.at)
            .zip(self.total_pages())
            .map(|(number, total)| (number, total, format!("{number} of {total}")));
        let progress = position.as_ref().map_or(0.0, |(number, total, _)| {
            (*number as f32 - 1.0) / (*total as f32 - 1.0).max(1.0)
        });
        let track = PROGRESS_X.1 - PROGRESS_X.0;
        let bottom = height - 956.0;

        div()
            .absolute()
            .inset_0()
            .opacity(presence)
            .child(
                centered_line(HEADER_Y, 15.0)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted())
                    .opacity(1.0 - notice_opacity)
                    .child(status),
            )
            .child(
                centered_line(HEADER_Y, 15.0)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted())
                    .opacity(notice_opacity)
                    .child(notice),
            )
            .child(
                div()
                    .absolute()
                    .left(px(PROGRESS_X.0))
                    .top(px(bottom + PROGRESS_Y - 3.5))
                    .w(px(track))
                    .h(px(7.0))
                    .rounded_full()
                    .bg(with_alpha(theme.text, 0.08))
                    .child(
                        div()
                            .h_full()
                            .w(px(7.0 + (track - 7.0) * progress))
                            .rounded_full()
                            .bg(with_alpha(theme.text, 0.75)),
                    ),
            )
            .children(position.map(|(_, _, label)| {
                centered_line(bottom + POSITION_Y, 15.0)
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted())
                    .child(label)
            }))
    }
}

#[cfg(target_os = "ios")]
impl Reader {
    /// 目录面板只经由这里开和关：打开它的菜单项、它自己的 ✕、点一行、拖下去，都是原生事件。
    pub fn on_native(&mut self, event: crate::native::Event, cx: &mut gpui::Context<Self>) {
        use crate::native::Event;
        match event {
            Event::ToggleBookmark => self.toggle_bookmark(),
            Event::Share => crate::native::share(&self.title),
            Event::OpenContents => {
                crate::native::open_contents(self.native_contents());
                self.set_overlay(Overlay::Contents);
            }
            Event::OpenSettings => self.set_overlay(Overlay::Settings),
            Event::Jump(target) => {
                self.jump_to(target);
                crate::native::close_contents();
                self.set_overlay(Overlay::None);
            }
            Event::CloseSheet | Event::SheetDismissed => {
                crate::native::close_contents();
                self.set_overlay(Overlay::None);
            }
        }
        cx.notify();
    }

    /// 目录面板要显示的全部内容。
    pub(super) fn native_contents(&self) -> crate::native::Contents {
        use crate::native::{BookmarkCard, Chapter, Contents};
        let now = super::unix_now();
        let utc_offset = local_utc_offset(now);
        let chapters = self
            .toc
            .iter()
            .map(|(title, spine)| Chapter {
                title: title.clone(),
                page: self.page_number(Position {
                    spine: *spine,
                    page: 0,
                }),
                target: Locator {
                    spine_index: *spine,
                    char_offset: 0,
                },
            })
            .collect();
        let bookmarks = self
            .bookmarks
            .iter()
            .map(|bookmark| {
                let target = bookmark.locator;
                let title = self
                    .toc
                    .iter()
                    .rfind(|(_, spine)| *spine <= target.spine_index)
                    .map_or_else(|| self.title.clone(), |(title, _)| title.clone());
                let page = self.pages(target.spine_index).and_then(|pages| {
                    self.page_number(Position {
                        spine: target.spine_index,
                        page: super::page_for(pages, target.char_offset),
                    })
                });
                BookmarkCard {
                    title,
                    date: bookmark_date(bookmark.created_at, now, utc_offset),
                    page,
                    target,
                }
            })
            .collect();
        Contents {
            title: self.title.clone(),
            position: self.page_number(self.at).zip(self.total_pages()),
            chapters,
            current_chapter: self.current_toc(),
            bookmarks,
            dark: self.theme().dark,
        }
    }

    /// 原生玻璃按钮的位置和样子。`controls` 是 ✕ 和“…”的显现程度，`bookmark` 是书签的。
    pub(super) fn native_chrome(
        &self,
        controls: f32,
        bookmark: f32,
        width: f32,
        height: f32,
    ) -> crate::native::Chrome {
        let circle = |center_x: f32, center_y: f32, diameter: f32| {
            gpui::bounds(
                gpui::point(px(center_x - diameter / 2.0), px(center_y - diameter / 2.0)),
                gpui::size(px(diameter), px(diameter)),
            )
        };
        crate::native::Chrome {
            close: circle(BUTTON_CENTER_X, HEADER_Y, BUTTON),
            bookmark: circle(width - BUTTON_CENTER_X, HEADER_Y, BUTTON),
            more: circle(
                width - 440.0 + MORE_CENTER.0,
                height - 956.0 + MORE_CENTER.1,
                MORE_BUTTON,
            ),
            opacity: controls,
            bookmark_opacity: bookmark,
            bookmarked: self.is_bookmarked(),
            dark: self.theme().dark,
        }
    }
}

/// 本地时间比 UTC 快的秒数，书签卡片上的“Today”按本地日历算。标准库没有时区，直接问 C 库；
/// Apple 平台的 localtime_r 线程安全。
#[cfg(target_os = "ios")]
fn local_utc_offset(now: i64) -> i64 {
    let time: libc::time_t = now;
    // SAFETY: localtime_r 只写入传进去的 tm；全零的 tm 是合法的初值。
    let mut local: libc::tm = unsafe { std::mem::zeroed() };
    if unsafe { libc::localtime_r(&time, &mut local) }.is_null() {
        return 0;
    }
    local.tm_gmtoff
}

/// 界面栏上的圆形按钮。iOS 26 的 Liquid Glass 要原生视图，第一阶段用 GPUI 画：
/// 录屏里玻璃比页面略亮，边上一圈细暗边，几乎没有投影。
pub(super) fn glass_button(id: &'static str, size: f32, dark: bool) -> Stateful<Div> {
    let (fill, rim) = if dark {
        (rgba(0xFFFFFF24), rgba(0xFFFFFF1F))
    } else {
        (rgba(0xFFFFFFE6), rgba(0x00000017))
    };
    div()
        .id(id)
        .absolute()
        .size(px(size))
        .rounded_full()
        .flex()
        .items_center()
        .justify_center()
        .bg(fill)
        .border_1()
        .border_color(rim)
        .shadow(vec![BoxShadow {
            color: gpui::hsla(0.0, 0.0, 0.0, if dark { 0.20 } else { 0.05 }),
            offset: gpui::point(px(0.0), px(1.0)),
            blur_radius: px(6.0),
            spread_radius: px(0.0),
            inset: false,
        }])
        .occlude()
}

pub(super) fn icon(name: &'static str, size: f32, color: Rgba) -> impl IntoElement {
    svg().path(name).size(px(size)).text_color(color)
}

pub(super) fn chrome_icon(dark: bool) -> Rgba {
    if dark { rgb(0xEDEDEF) } else { rgb(0x1C1C1E) }
}

pub(super) fn with_alpha(color: u32, alpha: f32) -> Rgba {
    Rgba {
        a: alpha,
        ..rgb(color)
    }
}
