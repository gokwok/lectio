use std::time::Instant;

use gpui::{
    BoxShadow, Context, Div, FontWeight, IntoElement, Rgba, SharedString, Stateful, div,
    prelude::*, px, rgb, rgba, svg,
};

use super::{FADE, HEADER_Y, NOTICE, Overlay, Reader, centered_line};

// 量自 t010：按钮直径 44pt，圆心离屏幕边 42pt；“…”按钮直径 48pt，圆心在 (387.5, 903.5)；
// 进度条从 x=122 到 317，粗 7pt，中心 y=896.5；“5 of 702”中心 y=916。
const BUTTON: f32 = 44.0;
const BUTTON_CENTER_X: f32 = 42.0;
const MORE_BUTTON: f32 = 48.0;
const MORE_CENTER: (f32, f32) = (387.5, 903.5);
const PROGRESS_X: (f32, f32) = (122.4, 317.0);
const PROGRESS_Y: f32 = 896.5;
const POSITION_Y: f32 = 916.0;
const BOOKMARK_RED: u32 = 0xF2483B;

impl Reader {
    pub(super) fn render_chrome(
        &self,
        presence: f32,
        now: Instant,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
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
                glass_button("close", BUTTON, theme.dark)
                    .left(px(BUTTON_CENTER_X - BUTTON / 2.0))
                    .top(px(HEADER_Y - BUTTON / 2.0))
                    .child(icon("close", 20.0, chrome_icon(theme.dark))),
            )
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
            .child(self.bookmark_button(width, cx))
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
            .child(
                glass_button("more", MORE_BUTTON, theme.dark)
                    .left(px(width - 440.0 + MORE_CENTER.0 - MORE_BUTTON / 2.0))
                    .top(px(bottom + MORE_CENTER.1 - MORE_BUTTON / 2.0))
                    .on_click(cx.listener(|reader, _, _, cx| {
                        let next = if reader.overlay == Overlay::Menu {
                            Overlay::Chrome
                        } else {
                            Overlay::Menu
                        };
                        reader.set_overlay(next);
                        cx.notify();
                    }))
                    .child(icon("ellipsis", 22.0, chrome_icon(theme.dark))),
            )
    }

    /// “…”菜单：从“…”按钮的位置长出来，右下角与按钮对齐（量自录屏第 16、24 秒）。
    /// 上面一排 Line Guide / Share 第一阶段不做。
    pub(super) fn render_menu(
        &self,
        presence: f32,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme();
        let (label, faint) = if theme.dark {
            (rgb(0xF2F2F7), rgba(0xF2F2F74D))
        } else {
            (rgb(0x1C1C1E), rgba(0x1C1C1E4D))
        };
        let row = |id: &'static str| {
            div()
                .id(id)
                .h(px(44.0))
                .px(px(22.0))
                .flex()
                .items_center()
                .gap(px(14.0))
                .text_size(px(17.0))
        };
        let right = 440.0 - 412.0;
        let bottom = 35.0;
        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("menu-backdrop")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_click(cx.listener(|reader, _, _, cx| {
                        reader.set_overlay(Overlay::Chrome);
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .id("menu")
                    .absolute()
                    .left(px(width - right - 245.0))
                    .top(px(height - bottom - 156.0 + 12.0 * (1.0 - presence)))
                    .w(px(245.0))
                    .py(px(12.0))
                    .rounded(px(30.0))
                    .bg(if theme.dark {
                        rgba(0x2C2C2EF5)
                    } else {
                        rgba(0xFAFAFAF7)
                    })
                    .shadow(vec![BoxShadow {
                        color: gpui::hsla(0.0, 0.0, 0.0, 0.18),
                        offset: gpui::point(px(0.0), px(8.0)),
                        blur_radius: px(30.0),
                        spread_radius: px(0.0),
                        inset: false,
                    }])
                    .occlude()
                    .opacity(presence)
                    .text_color(label)
                    .child(
                        row("menu-contents")
                            .on_click(cx.listener(|reader, _, _, cx| {
                                reader.open_contents();
                                cx.notify();
                            }))
                            .child(icon("contents", 22.0, label))
                            .child("Contents"),
                    )
                    .child(
                        row("menu-search")
                            .text_color(faint)
                            .child(icon("search", 22.0, faint))
                            .child("Search Book"),
                    )
                    .child(
                        row("menu-settings")
                            .on_click(cx.listener(|reader, _, _, cx| {
                                reader.set_overlay(Overlay::Settings);
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .w(px(22.0))
                                    .flex()
                                    .items_baseline()
                                    .justify_center()
                                    .font_weight(FontWeight::MEDIUM)
                                    .child(div().text_size(px(12.0)).child("A"))
                                    .child(div().text_size(px(16.0)).child("A")),
                            )
                            .child("Themes & Settings"),
                    ),
            )
    }
}

impl Reader {
    /// 书签按钮：界面栏和设置面板打开时都在右上角。
    pub(super) fn bookmark_button(&self, width: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let dark = self.theme().dark;
        glass_button("bookmark", BUTTON, dark)
            .left(px(width - BUTTON_CENTER_X - BUTTON / 2.0))
            .top(px(HEADER_Y - BUTTON / 2.0))
            .on_click(cx.listener(|reader, _, window, cx| {
                reader.toggle_bookmark();
                #[cfg(target_os = "ios")]
                crate::ios::light_impact(window);
                #[cfg(not(target_os = "ios"))]
                let _ = window;
                cx.notify();
            }))
            .child(if self.is_bookmarked() {
                icon("bookmark.fill", 24.0, rgb(BOOKMARK_RED))
            } else {
                icon("bookmark", 24.0, chrome_icon(dark))
            })
    }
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
