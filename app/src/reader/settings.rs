use std::time::Instant;

use gpui::{BoxShadow, Context, FontWeight, IntoElement, Rgba, div, prelude::*, px, rgb};

use super::chrome::{chrome_icon, glass_button, icon, with_alpha};
use super::{FADE, FONT_SIZES, NOTICE, Overlay, Reader};
use crate::theme::THEMES;

// 量自录屏第 52、72 秒（t072、sheet_02）：浮在底部的面板，左右各缩进 8pt，底边离屏幕 9pt，高 480，
// 圆角约 44pt。以下坐标都相对面板左上角：✕ 圆心 (40, 39)，标题左缘 x=74；
// A/A 胶囊 x 30–259、y 72–118，翻页和外观胶囊 x 271–395；亮度条中心 y=144，轨道 x 55–367；
// 主题色块 113×87，三列左缘 30、155、281，两行上缘 186、290；Customize x 30–395、y 393–438。
const INSET_X: f32 = 8.0;
const INSET_BOTTOM: f32 = 9.0;
const HEIGHT: f32 = 480.0;
const RADIUS: f32 = 44.0;
const PILL_TOP: f32 = 72.0;
const PILL_HEIGHT: f32 = 46.0;
const FONT_PILL: (f32, f32) = (30.0, 229.0);
const TURN_PILL: (f32, f32) = (271.0, 124.0);
const BRIGHTNESS_Y: f32 = 144.0;
const TRACK: (f32, f32) = (55.0, 367.0);
/// 亮度滑块第一阶段不接系统亮度，停在录屏里的位置。
const BRIGHTNESS: f32 = 0.68;
const TILE: (f32, f32) = (113.0, 87.0);
const TILE_X: [f32; 3] = [30.0, 155.0, 281.0];
const TILE_Y: [f32; 2] = [186.0, 290.0];
const CUSTOMIZE_TOP: f32 = 393.0;

impl Reader {
    pub(super) fn render_settings(
        &self,
        presence: f32,
        width: f32,
        height: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let theme = self.theme();
        let dark = theme.dark;
        // 面板是半透明的玻璃，透出页面的底色：录屏里 Calm 页面上的面板偏暖、比页面略暗。
        let (sheet, label, pill) = if dark {
            (
                mix(theme.background, 0x2C2C2E, 0.6),
                rgb(0xF2F2F7),
                with_alpha(0xFFFFFF, 0.10),
            )
        } else {
            (
                mix(theme.background, 0xE9E9E9, 0.4),
                rgb(0x000000),
                with_alpha(0x000000, 0.06),
            )
        };
        let sheet_width = width - 2.0 * INSET_X;
        let top = height - INSET_BOTTOM - HEIGHT;
        let now = Instant::now();
        let dots = self.font_changed.map_or(0.0, |since| {
            let age = now.duration_since(since);
            if age < NOTICE {
                1.0
            } else {
                1.0 - ((age - NOTICE).as_secs_f32() / FADE.as_secs_f32()).min(1.0)
            }
        });
        let smallest = self.font_step == 0;
        let largest = self.font_step + 1 == FONT_SIZES.len();
        let font_button = |id: &'static str, size: f32, enabled: bool| {
            div()
                .id(id)
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(size))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if enabled {
                    label
                } else {
                    Rgba { a: 0.3, ..label }
                })
                .child("A")
        };

        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .id("settings-backdrop")
                    .absolute()
                    .inset_0()
                    .occlude()
                    .on_click(cx.listener(|reader, _, _, cx| {
                        if reader.sheet_sliding() {
                            return;
                        }
                        reader.set_overlay(Overlay::None);
                        cx.notify();
                    })),
            )
            .child(self.bookmark_button(width, cx).opacity(presence))
            .child(
                div()
                    .id("settings")
                    .absolute()
                    .left(px(INSET_X))
                    .top(px(top + (1.0 - presence) * (HEIGHT + INSET_BOTTOM + 20.0)))
                    .w(px(sheet_width))
                    .h(px(HEIGHT))
                    .rounded(px(RADIUS))
                    .bg(sheet)
                    .shadow(vec![BoxShadow {
                        color: gpui::hsla(0.0, 0.0, 0.0, 0.14),
                        offset: gpui::point(px(0.0), px(4.0)),
                        blur_radius: px(24.0),
                        spread_radius: px(0.0),
                        inset: false,
                    }])
                    .occlude()
                    .text_color(label)
                    .child(
                        glass_button("settings-close", 44.0, dark)
                            .left(px(40.0 - 22.0))
                            .top(px(39.0 - 22.0))
                            .on_click(cx.listener(|reader, _, _, cx| {
                                reader.set_overlay(Overlay::None);
                                cx.notify();
                            }))
                            .child(icon("close", 20.0, chrome_icon(dark))),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(74.0))
                            .top(px(39.0 - 12.0))
                            .h(px(24.0))
                            .flex()
                            .items_center()
                            .text_size(px(17.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Themes & Settings"),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(FONT_PILL.0))
                            .top(px(PILL_TOP))
                            .w(px(FONT_PILL.1))
                            .h(px(PILL_HEIGHT))
                            .flex()
                            .items_center()
                            .rounded_full()
                            .bg(pill)
                            .child(
                                font_button("smaller", 15.0, !smallest).on_click(cx.listener(
                                    |reader, _, _, cx| {
                                        if reader.font_step > 0 {
                                            reader.font_step -= 1;
                                            reader.font_changed = Some(Instant::now());
                                        }
                                        cx.notify();
                                    },
                                )),
                            )
                            .child(div().w(px(1.0)).h(px(24.0)).bg(Rgba { a: 0.15, ..label }))
                            .child(font_button("larger", 22.0, !largest).on_click(cx.listener(
                                |reader, _, _, cx| {
                                    if reader.font_step + 1 < FONT_SIZES.len() {
                                        reader.font_step += 1;
                                        reader.font_changed = Some(Instant::now());
                                    }
                                    cx.notify();
                                },
                            ))),
                    )
                    .when(dots > 0.0, |sheet| {
                        sheet.child(
                            div()
                                .absolute()
                                .left(px(FONT_PILL.0))
                                .top(px(PILL_TOP + PILL_HEIGHT + 6.0))
                                .w(px(FONT_PILL.1))
                                .flex()
                                .justify_center()
                                .gap(px(6.0))
                                .opacity(dots)
                                .children((0..FONT_SIZES.len()).map(|step| {
                                    div().size(px(3.5)).rounded_full().bg(
                                        if step <= self.font_step {
                                            label
                                        } else {
                                            Rgba { a: 0.25, ..label }
                                        },
                                    )
                                })),
                        )
                    })
                    // 翻页方式和外观第一阶段不做，按钮只摆样子。
                    .child(
                        div()
                            .absolute()
                            .left(px(TURN_PILL.0))
                            .top(px(PILL_TOP))
                            .w(px(TURN_PILL.1))
                            .h(px(PILL_HEIGHT))
                            .flex()
                            .items_center()
                            .justify_around()
                            .px(px(10.0))
                            .rounded_full()
                            .bg(pill)
                            .child(icon("page.turn", 24.0, label))
                            .child(icon("appearance", 26.0, label)),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(38.0 - 9.0))
                            .top(px(BRIGHTNESS_Y - 9.0))
                            .child(icon("sun.small", 18.0, label)),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(TRACK.0))
                            .top(px(BRIGHTNESS_Y - 3.0))
                            .w(px(TRACK.1 - TRACK.0))
                            .h(px(6.0))
                            .rounded_full()
                            .bg(pill)
                            .child(
                                div()
                                    .h_full()
                                    .w(px((TRACK.1 - TRACK.0) * BRIGHTNESS))
                                    .rounded_full()
                                    .bg(label),
                            ),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(TRACK.0 + (TRACK.1 - TRACK.0) * BRIGHTNESS - 18.0))
                            .top(px(BRIGHTNESS_Y - 12.0))
                            .w(px(36.0))
                            .h(px(24.0))
                            .rounded_full()
                            .bg(rgb(0xFFFFFF))
                            .shadow(vec![BoxShadow {
                                color: gpui::hsla(0.0, 0.0, 0.0, 0.18),
                                offset: gpui::point(px(0.0), px(1.0)),
                                blur_radius: px(4.0),
                                spread_radius: px(0.0),
                                inset: false,
                            }]),
                    )
                    .child(
                        div()
                            .absolute()
                            .left(px(385.0 - 11.0))
                            .top(px(BRIGHTNESS_Y - 11.0))
                            .child(icon("sun.large", 22.0, label)),
                    )
                    .children(THEMES.iter().enumerate().map(|(index, tile_theme)| {
                        let selected = index == self.theme;
                        let family = if tile_theme.serif {
                            self.serif_family.clone()
                        } else {
                            "PingFang SC".into()
                        };
                        let name_family = if tile_theme.serif {
                            self.display_serif.clone()
                        } else {
                            "PingFang SC".into()
                        };
                        div()
                            .id(("theme", index))
                            .absolute()
                            .left(px(TILE_X[index % 3]))
                            .top(px(TILE_Y[index / 3]))
                            .w(px(TILE.0))
                            .h(px(TILE.1))
                            .rounded(px(18.0))
                            .bg(tile_theme.background())
                            .text_color(tile_theme.text())
                            .when(selected, |tile| tile.border(px(2.5)).border_color(label))
                            .when(!selected, |tile| {
                                tile.border_1().border_color(with_alpha(0x000000, 0.06))
                            })
                            .on_click(cx.listener(move |reader, _, _, cx| {
                                reader.theme = index;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .right_0()
                                    .top(px(34.0 - 23.0))
                                    .flex()
                                    .justify_center()
                                    .items_baseline()
                                    .font_family(family)
                                    .font_weight(tile_theme.heading_weight)
                                    .child(div().text_size(px(28.0)).child("大"))
                                    .child(div().text_size(px(14.0)).child("小")),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .right_0()
                                    .top(px(60.0 - 12.0))
                                    .flex()
                                    .justify_center()
                                    .font_family(name_family)
                                    .text_size(px(15.0))
                                    .font_weight(if tile_theme.weight == FontWeight::NORMAL {
                                        FontWeight::MEDIUM
                                    } else {
                                        tile_theme.heading_weight
                                    })
                                    .child(tile_theme.name),
                            )
                    }))
                    // 自定义主题第一阶段不做，按钮只摆样子。
                    .child(
                        div()
                            .absolute()
                            .left(px(FONT_PILL.0))
                            .top(px(CUSTOMIZE_TOP))
                            .w(px(TURN_PILL.0 + TURN_PILL.1 - FONT_PILL.0))
                            .h(px(45.0))
                            .flex()
                            .items_center()
                            .justify_center()
                            .gap(px(8.0))
                            .rounded_full()
                            .bg(pill)
                            .child(icon("customize", 22.0, label))
                            .child(
                                div()
                                    .text_size(px(17.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Customize"),
                            ),
                    ),
            )
    }
}

/// 按 `amount` 把 `base` 混向 `toward`，两者都是 0xRRGGBB。
fn mix(base: u32, toward: u32, amount: f32) -> Rgba {
    let (a, b) = (rgb(base), rgb(toward));
    Rgba {
        r: a.r + (b.r - a.r) * amount,
        g: a.g + (b.g - a.g) * amount,
        b: a.b + (b.b - a.b) * amount,
        a: 1.0,
    }
}
