//! 卷页（Curl）。UIKit 的翻页控制器在原生浮层里卷页（`native.rs`），卷的是这里画好的整页图：照 GPUI 画布
//! 同一张 `Paint` 单子在 CPU 上画，字形用 GPUI 自己的字形蒙版，每一笔照 gpui-pre-apple 的 Metal 着色器
//! （shaders.metal）算颜色、照它的混色叠上去，所以浮层盖上来、撤下去时和 GPUI 的画面逐像素一致。
//! 整页图在后台线程上一张张画，按单子的哈希留着：翻过一页后三张里有两张现成，只画新露出来的那一页。

use std::collections::{HashMap, VecDeque};
use std::f32::consts::PI;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use gpui::{
    Context, FontId, GlyphId, PlatformTextSystem, RenderGlyphParams, Rgba, Window, point, px,
};
use lectio_core::library::PageTurn;
use objc2_core_foundation::{CFData, CFRetained};
use objc2_core_graphics::{
    CGBitmapInfo, CGColorRenderingIntent, CGColorSpace, CGDataProvider, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, kCGColorSpaceSRGB,
};

use super::{FADE, Fill, Overlay, Paint, Position, Reader, round_half_toward_zero};
use crate::native::{self, CurlPages, CurlTurn};

/// 留着的整页图：当前页、前后各一页、往后预画的一页，再多一张给刚翻过去的那页。一张 1320×2868 约 15MB。
const CACHED: usize = 5;
/// 卷页落定后 GPUI 先出这么多帧新页面，再撤下浮层：Metal 上屏不跟 Core Animation 的事务走（原型在 60Hz 模拟器上量的）。
const HIDE_AFTER_FRAMES: u8 = 3;
/// 字形蒙版留多少个，超过就清空重来。中文正文一个蒙版约 4KB。
const MASKS: usize = 8000;

/// 字形蒙版：相对字形原点的左上角、宽高（设备像素）和每个像素的覆盖率。
type Mask = (i32, i32, i32, i32, Vec<u8>);

pub(super) struct Curl {
    text_system: Arc<dyn PlatformTextSystem>,
    masks: Arc<Mutex<HashMap<RenderGlyphParams, Mask>>>,
    /// 画好的整页图和它的单子哈希，先画好的在前。
    images: Vec<(u64, CFRetained<CGImage>)>,
    drawing: bool,
    /// 交给翻页控制器的三页：当前页、上一页、下一页。
    installed: Option<[Option<u64>; 3]>,
    /// 一次卷页从开始到撤下浮层之间。
    busy: bool,
    generation: usize,
    hide_in: Option<u8>,
    /// 还没开始的点按翻页，true 是往后翻。
    queue: VecDeque<bool>,
    /// 上一次卷页开始或落定的时刻：书签按钮照它淡出淡入。
    changed: Instant,
}

impl Curl {
    pub(super) fn new(text_system: Arc<dyn PlatformTextSystem>, now: Instant) -> Curl {
        Curl {
            text_system,
            masks: Arc::new(Mutex::new(HashMap::new())),
            images: Vec::new(),
            drawing: false,
            installed: None,
            busy: false,
            generation: 0,
            hide_in: None,
            queue: VecDeque::new(),
            changed: now - FADE,
        }
    }
}

impl Reader {
    /// 点按翻页先排队，等三页都交给了翻页控制器、上一次卷页撤下了，再一个个卷：每一下都翻一页。
    pub(super) fn queue_curl(&mut self, forward: bool) {
        self.curl.queue.push_back(forward);
    }

    pub(super) fn clear_queued_curls(&mut self) {
        self.curl.queue.clear();
    }

    pub(super) fn curl_in_flight(&self) -> bool {
        self.curl.busy && self.curl.hide_in.is_none()
    }

    /// 每帧调用：卷页落定后撤下浮层；备好当前页和前后两页的整页图交给翻页控制器；排着的点按翻页挨个开始。
    pub(super) fn drive_curl(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(frames) = self.curl.hide_in {
            window.request_animation_frame();
            if frames > 0 {
                self.curl.hide_in = Some(frames - 1);
                return;
            }
            self.curl.hide_in = None;
            self.curl.busy = false;
            native::hide_curl();
        }
        // 换到 Curl 后 Scroll 的排版还在屏幕上时，一整章排成的一页不画成整页图。
        if self.page_turn_style() != PageTurn::Curl || self.scrolling {
            native::set_curl_capture(false);
            self.curl.queue.clear();
            self.curl.images.clear();
            self.curl.installed = None;
            return;
        }
        if self.shown_generation != self.generation {
            native::set_curl_capture(false);
            return;
        }
        if self.curl.busy {
            return;
        }

        // 每一页都照翻到它以后静止时的样子画：界面栏收着、页眉页码全显，引导条停在翻过去后它会在的那一行，
        // 搜索标记翻页就去掉。
        let scale = window.scale_factor();
        let theme = self.theme();
        let background = theme.background();
        let (width, height) = (self.page_width, self.page_height);
        let after = self.step(self.at, true);
        let slots = [
            Some(self.at),
            self.step(self.at, false),
            after,
            after.and_then(|after| self.step(after, true)),
        ];
        let mut lists: Vec<(usize, u64, Vec<Paint>)> = Vec::new();
        let mut waiting_for_image = false;
        for (slot, at) in slots.into_iter().enumerate() {
            let Some(at) = at else {
                continue;
            };
            if self.leaves(at).any(|(leaf, _)| {
                self.page(leaf).is_some_and(|page| {
                    page.image_only
                        && page
                            .images
                            .iter()
                            .any(|image| !self.page_images.finished(&image.href))
                })
            }) {
                waiting_for_image |= slot < 3;
                continue;
            }
            let paint = self.rest_paint(at, slot, window, cx);
            let key = paint_key(&paint, background, width, height, scale);
            lists.push((slot, key, paint));
        }
        let wanted: Vec<u64> = lists.iter().map(|(_, key, _)| *key).collect();
        while self.curl.images.len() > CACHED {
            let Some(oldest) = self
                .curl
                .images
                .iter()
                .position(|(key, _)| !wanted.contains(key))
            else {
                break;
            };
            self.curl.images.remove(oldest);
        }
        let physical_order = if self.forward_at_right() {
            [0, 1, 2]
        } else {
            [0, 2, 1]
        };
        let keys = physical_order.map(|slot| {
            lists
                .iter()
                .find(|(listed, _, _)| *listed == slot)
                .map(|(_, key, _)| *key)
        });
        let image = |key: u64| {
            self.curl
                .images
                .iter()
                .find(|(drawn, _)| *drawn == key)
                .map(|(_, image)| image.clone())
        };

        if !self.curl.drawing
            && let Some((_, key, paint)) = [0, 2, 1, 3].into_iter().find_map(|slot| {
                lists
                    .iter()
                    .find(|(listed, key, _)| *listed == slot && image(*key).is_none())
            })
        {
            let (key, paint) = (*key, paint.clone());
            let (text_system, masks) = (self.curl.text_system.clone(), self.curl.masks.clone());
            self.curl.drawing = true;
            cx.spawn(async move |this, cx| {
                let drawn = cx
                    .background_executor()
                    .spawn(async move {
                        draw(
                            &paint,
                            background,
                            width,
                            height,
                            scale,
                            &*text_system,
                            &masks,
                        )
                    })
                    .await;
                let _ = this.update(cx, |reader, cx| {
                    reader.curl.drawing = false;
                    match drawn {
                        Some(image) => reader.curl.images.push((key, image)),
                        None => eprintln!("lectio: 卷页用的整页图没有画出来"),
                    }
                    cx.notify();
                });
            })
            .detach();
        }

        if !waiting_for_image
            && self.curl.installed != Some(keys)
            && let Some(current) = keys[0].and_then(image)
            && keys.iter().flatten().all(|key| image(*key).is_some())
        {
            let pages = CurlPages {
                current,
                before: keys[1].and_then(image),
                after: keys[2].and_then(image),
                scale: f64::from(scale),
                dark_back: theme.dark.then_some(theme.background),
            };
            if native::set_curl_pages(pages) {
                self.curl.installed = Some(keys);
            }
        }
        let in_place = !waiting_for_image && self.curl.installed == Some(keys);
        native::set_curl_capture(
            in_place
                && matches!(self.overlay, Overlay::None | Overlay::Chrome)
                && self.selecting.is_none(),
        );
        if !in_place {
            return;
        }
        // 书的两头那边没有页，这一下就不翻了；相邻一章还在排，或手指拖起的卷页正在走，这一下等着。
        while let Some(&forward) = self.curl.queue.front() {
            match native::curl_turn(forward == self.forward_at_right()) {
                CurlTurn::Started => {
                    self.curl.queue.pop_front();
                    self.curl.busy = true;
                    self.curl.generation = self.shown_generation;
                    self.curl.changed = Instant::now();
                    break;
                }
                CurlTurn::Busy => break,
                CurlTurn::NoPage if self.unready(self.at, forward) => break,
                CurlTurn::NoPage => {
                    self.curl.queue.pop_front();
                }
            }
        }
    }

    /// 翻到 `at` 以后它静止时的样子。`slot` 0 是当前页，1 是上一页（引导条停在末行），2、3 是后面的页（停在首行）。
    fn rest_paint(
        &self,
        at: Position,
        slot: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Paint> {
        let guide = self.guide.map(|guide| {
            let guide = match slot {
                0 => guide,
                1 => self.last_line_guide(at),
                _ => super::Guide::Pending,
            };
            (guide, 1.0)
        });
        self.spread_paint(at, 0.0, guide, slot == 0, window, cx)
    }

    /// 手指拖起了一页：和拖动翻页一样收起界面栏。
    pub(super) fn curl_began(&mut self) {
        self.curl.busy = true;
        self.curl.generation = self.shown_generation;
        self.curl.changed = Instant::now();
        if self.overlay == Overlay::Chrome {
            self.set_overlay(Overlay::None);
        }
    }

    /// 卷页落定：翻过去了就换页、存进度。浮层几帧后撤下（`drive_curl`）。
    pub(super) fn curl_ended(&mut self, toward_right_page: bool, completed: bool) {
        if completed && self.curl.generation == self.generation {
            self.land(toward_right_page == self.forward_at_right());
            self.save_progress();
        }
        self.curl.hide_in = Some(HIDE_AFTER_FRAMES);
        self.curl.changed = Instant::now();
    }

    /// 右上角的书签按钮跟着卷页：卷起时随离开的那页淡出，落定后在新的一页上淡入。
    pub(super) fn curl_bookmark(&self, now: Instant) -> f32 {
        let t = (now.duration_since(self.curl.changed).as_secs_f32() / FADE.as_secs_f32()).min(1.0);
        if self.curl_in_flight() { 1.0 - t } else { t }
    }

    pub(super) fn curl_fading(&self, now: Instant) -> bool {
        now.duration_since(self.curl.changed) < FADE
    }
}

/// 整页图的身份：单子、页面大小、设备像素每点和底色一样，画出来就一样。
fn paint_key(paint: &[Paint], background: Rgba, width: f32, height: f32, scale: f32) -> u64 {
    let mut hasher = DefaultHasher::new();
    let floats = |hasher: &mut DefaultHasher, values: &[f32]| {
        for value in values {
            value.to_bits().hash(hasher);
        }
    };
    let rgba = |color: &Rgba| [color.r, color.g, color.b, color.a];
    floats(&mut hasher, &rgba(&background));
    floats(&mut hasher, &[width, height, scale]);
    for paint in paint {
        match paint {
            Paint::Image { image, rect } => {
                0u8.hash(&mut hasher);
                image.id.hash(&mut hasher);
                floats(&mut hasher, &[rect.x, rect.y, rect.width, rect.height]);
            }
            Paint::Glyphs {
                font,
                size,
                color,
                glyphs,
            } => {
                1u8.hash(&mut hasher);
                font.hash(&mut hasher);
                floats(&mut hasher, &[*size]);
                floats(&mut hasher, &rgba(color));
                for &(id, x, y) in glyphs {
                    id.hash(&mut hasher);
                    floats(&mut hasher, &[x, y]);
                }
            }
            Paint::Quad {
                rect,
                radius,
                fill,
                border,
            } => {
                2u8.hash(&mut hasher);
                floats(
                    &mut hasher,
                    &[rect.x, rect.y, rect.width, rect.height, *radius],
                );
                match fill {
                    Fill::Solid(color) => floats(&mut hasher, &rgba(color)),
                    Fill::Down { from, to, until } => {
                        floats(&mut hasher, &rgba(from));
                        floats(&mut hasher, &rgba(to));
                        floats(&mut hasher, &[*until]);
                    }
                }
                if let Some(border) = border {
                    floats(&mut hasher, &rgba(border));
                }
            }
            Paint::Shadow {
                rect,
                radius,
                color,
                offset_y,
                blur,
            } => {
                3u8.hash(&mut hasher);
                floats(
                    &mut hasher,
                    &[
                        rect.x,
                        rect.y,
                        rect.width,
                        rect.height,
                        *radius,
                        *offset_y,
                        *blur,
                    ],
                );
                floats(&mut hasher, &rgba(color));
            }
        }
    }
    hasher.finish()
}

/// 照 `paint` 在 CPU 上画出整页（BGRA，设备像素）。先铺 GPUI 根视图的底色，再一笔笔照着色器算出颜色，
/// 照 GPUI 的混色（源 alpha、1 − 源 alpha，写进 8 位通道）叠上去。
fn draw(
    paint: &[Paint],
    background: Rgba,
    width: f32,
    height: f32,
    scale: f32,
    text_system: &dyn PlatformTextSystem,
    masks: &Mutex<HashMap<RenderGlyphParams, Mask>>,
) -> Option<CFRetained<CGImage>> {
    let (columns, rows) = (
        (width * scale).round() as usize,
        (height * scale).round() as usize,
    );
    let mut pixels = vec![0u8; columns * rows * 4];
    let base = [
        to_byte(background.b),
        to_byte(background.g),
        to_byte(background.r),
        255,
    ];
    for pixel in pixels.as_chunks_mut::<4>().0 {
        *pixel = base;
    }
    let mut masks = masks.lock().ok()?;
    if masks.len() > MASKS {
        masks.clear();
    }
    // 设备像素坐标里的一块，裁到画面以内。
    let span = |from: f32, to: f32, limit: usize| {
        (from.max(0.0) as usize).min(limit)..(to.max(0.0) as usize).min(limit)
    };
    let snap = |value: f32| round_half_toward_zero(value * scale);

    for paint in paint {
        match paint {
            // 插图：GPUI 把位置对齐到设备像素，在解码好的 BGRA 图上按纹素中心双线性取样（polychrome_sprite_fragment）。
            Paint::Image { image, rect } => {
                let (left, top) = (snap(rect.x), snap(rect.y));
                let right = snap(rect.x + rect.width).max(left);
                let bottom = snap(rect.y + rect.height).max(top);
                let size = image.size(0);
                let (texels_x, texels_y) = (size.width.0 as usize, size.height.0 as usize);
                let Some(texels) = image.as_bytes(0) else {
                    continue;
                };
                if texels_x == 0 || texels_y == 0 {
                    continue;
                }
                let texel = |x: usize, y: usize, channel: usize| {
                    f32::from(texels[(y * texels_x + x) * 4 + channel])
                };
                for row in span(top, bottom, rows) {
                    let v = ((row as f32 + 0.5 - top) / (bottom - top) * texels_y as f32 - 0.5)
                        .clamp(0.0, (texels_y - 1) as f32);
                    let (y0, fy) = (v.floor() as usize, v - v.floor());
                    let y1 = (y0 + 1).min(texels_y - 1);
                    for column in span(left, right, columns) {
                        let u = ((column as f32 + 0.5 - left) / (right - left) * texels_x as f32
                            - 0.5)
                            .clamp(0.0, (texels_x - 1) as f32);
                        let (x0, fx) = (u.floor() as usize, u - u.floor());
                        let x1 = (x0 + 1).min(texels_x - 1);
                        let sample = |channel: usize| {
                            let upper =
                                texel(x0, y0, channel) * (1.0 - fx) + texel(x1, y0, channel) * fx;
                            let lower =
                                texel(x0, y1, channel) * (1.0 - fx) + texel(x1, y1, channel) * fx;
                            (upper * (1.0 - fy) + lower * fy) / 255.0
                        };
                        let at = (row * columns + column) * 4;
                        blend(
                            &mut pixels[at..at + 4],
                            [sample(2), sample(1), sample(0), sample(3)],
                        );
                    }
                }
            }
            // 字形：位置照 `paint_glyph` 量化（横向 1/4 设备像素，纵向整像素），蒙版向平台的文字系统要，
            // 和 GPUI 图集里的是同一份；着色器把颜色的 alpha 乘上覆盖率（monochrome_sprite_fragment）。
            Paint::Glyphs {
                font,
                size,
                color,
                glyphs,
            } => {
                let dilation = text_system.glyph_dilation_for_color((*color).into());
                for &(id, x, y) in glyphs {
                    let quantized_x = round_half_toward_zero(x * scale * 4.0) / 4.0;
                    let quantized_y = round_half_toward_zero(y * scale);
                    let params = RenderGlyphParams {
                        font_id: FontId(*font),
                        glyph_id: GlyphId(id),
                        font_size: px(*size),
                        subpixel_variant: point((quantized_x.fract() * 4.0) as u8, 0),
                        scale_factor: scale,
                        is_emoji: false,
                        subpixel_rendering: false,
                        dilation,
                    };
                    let mask = masks.entry(params.clone()).or_insert_with(|| {
                        text_system
                            .glyph_raster_bounds(&params)
                            .ok()
                            .filter(|bounds| bounds.size.width.0 > 0 && bounds.size.height.0 > 0)
                            .and_then(|bounds| {
                                let (size, coverage) =
                                    text_system.rasterize_glyph(&params, bounds).ok()?;
                                Some((
                                    bounds.origin.x.0,
                                    bounds.origin.y.0,
                                    size.width.0,
                                    size.height.0,
                                    coverage,
                                ))
                            })
                            .unwrap_or((0, 0, 0, 0, Vec::new()))
                    });
                    let (offset_x, offset_y, mask_width, mask_height, coverage) = &*mask;
                    let left = quantized_x.trunc() as i32 + offset_x;
                    let top = quantized_y.trunc() as i32 + offset_y;
                    for mask_y in 0..*mask_height {
                        let row = top + mask_y;
                        if row < 0 || row as usize >= rows {
                            continue;
                        }
                        for mask_x in 0..*mask_width {
                            let column = left + mask_x;
                            let covered = coverage[(mask_y * mask_width + mask_x) as usize];
                            if column < 0 || column as usize >= columns || covered == 0 {
                                continue;
                            }
                            let at = (row as usize * columns + column as usize) * 4;
                            blend(
                                &mut pixels[at..at + 4],
                                [
                                    color.r,
                                    color.g,
                                    color.b,
                                    color.a * f32::from(covered) / 255.0,
                                ],
                            );
                        }
                    }
                }
            }
            // 矩形：位置对齐到设备像素，圆角和 1pt 描边照 quad_fragment 的有向距离场抗锯齿。
            Paint::Quad {
                rect,
                radius,
                fill,
                border,
            } => {
                let (left, top) = (snap(rect.x), snap(rect.y));
                let right = snap(rect.x + rect.width).max(left);
                let bottom = snap(rect.y + rect.height).max(top);
                let (half_width, half_height) = ((right - left) / 2.0, (bottom - top) / 2.0);
                let radius = radius * scale;
                let border_width = if border.is_some() {
                    snap(1.0).max(1.0)
                } else {
                    0.0
                };
                let border_color =
                    border.map_or([0.0; 4], |color| [color.r, color.g, color.b, color.a]);
                // 0 宽的边当作 -0.5，里面的像素就不抗锯齿。
                let reduced = if border_width == 0.0 {
                    -0.5
                } else {
                    border_width
                };
                for row in span(top, bottom, rows) {
                    for column in span(left, right, columns) {
                        let (x, y) = (column as f32 + 0.5, row as f32 + 0.5);
                        let background = match *fill {
                            Fill::Solid(color) => [color.r, color.g, color.b, color.a],
                            Fill::Down { from, to, until } => gradient(
                                (x, y),
                                (left, top, right - left, bottom - top),
                                [from.r, from.g, from.b, from.a],
                                [to.r, to.g, to.b, to.a],
                                until,
                            ),
                        };
                        let at = (row * columns + column) * 4;
                        if border_width == 0.0 && radius == 0.0 {
                            blend(&mut pixels[at..at + 4], background);
                            continue;
                        }
                        let to_center = (x - left - half_width, y - top - half_height);
                        let to_corner = (
                            to_center.0.abs() - half_width,
                            to_center.1.abs() - half_height,
                        );
                        let to_corner_center = (to_corner.0 + radius, to_corner.1 + radius);
                        let near_rounded_corner =
                            to_corner_center.0 >= 0.0 && to_corner_center.1 >= 0.0;
                        let to_inner = (to_corner.0 + reduced, to_corner.1 + reduced);
                        if to_inner.0 < -0.5 && to_inner.1 < -0.5 && !near_rounded_corner {
                            blend(&mut pixels[at..at + 4], background);
                            continue;
                        }
                        let outer = quad_sdf(to_corner_center, radius);
                        let inner = if to_corner_center.0 <= 0.0 || to_corner_center.1 <= 0.0 {
                            -to_inner.0.max(to_inner.1)
                        } else if to_inner.0 > 0.0 || to_inner.1 > 0.0 {
                            -1.0
                        } else {
                            -(outer + reduced)
                        };
                        let mut color = background;
                        if inner.max(outer) < 0.5 {
                            let bordered = over(background, border_color);
                            let t = saturate(0.5 - inner);
                            for channel in 0..4 {
                                color[channel] += (bordered[channel] - color[channel]) * t;
                            }
                        }
                        color[3] *= saturate(0.5 - outer);
                        blend(&mut pixels[at..at + 4], color);
                    }
                }
            }
            // 外投影：范围是下移后的矩形向外取整，再留出 3 倍模糊半径；alpha 照 shadow_fragment 的四点高斯积分。
            Paint::Shadow {
                rect,
                radius,
                color,
                offset_y,
                blur,
            } => {
                let left = (rect.x * scale).floor();
                let top = ((rect.y + offset_y) * scale).floor();
                let right = ((rect.x + rect.width) * scale).ceil().max(left);
                let bottom = ((rect.y + offset_y + rect.height) * scale).ceil().max(top);
                let half = ((right - left) / 2.0, (bottom - top) / 2.0);
                let center = (left + half.0, top + half.1);
                let (sigma, corner) = (blur * scale, radius * scale);
                let margin = 3.0 * sigma;
                for row in span((top - margin).floor(), (bottom + margin).ceil(), rows) {
                    for column in span((left - margin).floor(), (right + margin).ceil(), columns) {
                        let x = column as f32 + 0.5 - center.0;
                        let y = row as f32 + 0.5 - center.1;
                        let low = y - half.1;
                        let high = y + half.1;
                        let start = (-3.0 * sigma).max(low).min(high);
                        let end = (3.0 * sigma).max(low).min(high);
                        let step = (end - start) / 4.0;
                        let mut sample_y = start + step * 0.5;
                        let mut alpha = 0.0;
                        for _ in 0..4 {
                            alpha += blur_along_x(x, y - sample_y, sigma, corner, half)
                                * gaussian(sample_y, sigma)
                                * step;
                            sample_y += step;
                        }
                        let at = (row * columns + column) * 4;
                        blend(
                            &mut pixels[at..at + 4],
                            [color.r, color.g, color.b, color.a * alpha],
                        );
                    }
                }
            }
        }
    }
    drop(masks);

    let data = CFData::from_bytes(&pixels);
    let provider = CGDataProvider::with_cf_data(Some(&data))?;
    // SAFETY: kCGColorSpaceSRGB 是 CoreGraphics 导出的常量字符串。
    let space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    // SAFETY: 宽、高、每行字节数和数据大小一致；decode 传空指针表示不重映射。
    unsafe {
        CGImage::new(
            columns,
            rows,
            8,
            32,
            columns * 4,
            Some(&space),
            CGBitmapInfo(CGImageAlphaInfo::NoneSkipFirst.0 | CGImageByteOrderInfo::Order32Little.0),
            Some(&provider),
            std::ptr::null(),
            false,
            CGColorRenderingIntent::RenderingIntentDefault,
        )
    }
}

/// 一笔叠到 BGRA 像素上：片元颜色先截到 0–1（8 位目标），再按源 alpha 混合。
fn blend(pixel: &mut [u8], [r, g, b, a]: [f32; 4]) {
    let a = saturate(a);
    for (channel, source) in [(0, b), (1, g), (2, r)] {
        let destination = f32::from(pixel[channel]) / 255.0;
        pixel[channel] = to_byte(saturate(source) * a + destination * (1.0 - a));
    }
}

fn to_byte(value: f32) -> u8 {
    (saturate(value) * 255.0).round() as u8
}

fn saturate(value: f32) -> f32 {
    value.clamp(0.0, 1.0)
}

/// shaders.metal 的 `quad_sdf_impl`：到圆角矩形边的有向距离，外正内负。
fn quad_sdf(to_corner_center: (f32, f32), radius: f32) -> f32 {
    if radius == 0.0 {
        return to_corner_center.0.max(to_corner_center.1);
    }
    let (x, y) = (to_corner_center.0.max(0.0), to_corner_center.1.max(0.0));
    (x * x + y * y).sqrt() + to_corner_center.0.max(to_corner_center.1).min(0.0) - radius
}

/// shaders.metal 的 `over`：`above` 盖在 `below` 上。
fn over(below: [f32; 4], above: [f32; 4]) -> [f32; 4] {
    let alpha = above[3] + below[3] * (1.0 - above[3]);
    if alpha == 0.0 {
        return [0.0; 4];
    }
    let mix = |channel: usize| {
        (above[channel] * above[3] + below[channel] * below[3] * (1.0 - above[3])) / alpha
    };
    [mix(0), mix(1), mix(2), alpha]
}

/// shaders.metal 的 `fill_color` 里 180° 的线性渐变（从上往下），连同它为防色带加的抖动。抖动用 sin 散列，
/// GPU 和 CPU 的 sin 在大参数上不一致，所以引导条顶上渐变那几行可能差一两个色阶。
fn gradient(
    position: (f32, f32),
    (left, top, width, height): (f32, f32, f32, f32),
    from: [f32; 4],
    to: [f32; 4],
    until: f32,
) -> [f32; 4] {
    let radians = (180.0_f32 % 360.0 - 90.0) * (PI / 180.0);
    let mut direction = (radians.cos(), radians.sin());
    if width > height {
        direction.1 *= height / width;
    } else {
        direction.0 *= width / height;
    }
    let half = (width / 2.0, height / 2.0);
    let to_center = (position.0 - left - half.0, position.1 - top - half.1);
    let along = (to_center.0 * direction.0 + to_center.1 * direction.1)
        / (direction.0 * direction.0 + direction.1 * direction.1).sqrt();
    let t = if direction.0.abs() > direction.1.abs() {
        (along + half.0) / width
    } else {
        (along + half.1) / height
    };
    let t = (t / until).clamp(0.0, 1.0);
    let mut color = [0.0; 4];
    for channel in 0..4 {
        color[channel] = from[channel] + (to[channel] - from[channel]) * t;
    }
    let fract = |value: f32| value - value.floor();
    let seed = (position.0 * 0.618_034, position.1 * 0.618_034);
    let r1 = fract((seed.0 * 12.9898 + seed.1 * 78.233).sin() * 43_758.547);
    let r2 = fract((seed.0 * 39.346 + seed.1 * 11.135).sin() * 24_634.635);
    let triangle = r1 + r2 - 1.0;
    for channel in color.iter_mut().take(3) {
        *channel += triangle * 2.0 / 255.0;
    }
    color[3] += triangle * 3.0 / 255.0;
    color
}

/// shaders.metal 的 `blur_along_x`：圆角矩形的一行在横向高斯模糊后的覆盖率。
fn blur_along_x(x: f32, y: f32, sigma: f32, corner: f32, half: (f32, f32)) -> f32 {
    let delta = (half.1 - corner - y.abs()).min(0.0);
    let curved = half.0 - corner + (corner * corner - delta * delta).max(0.0).sqrt();
    let scale = 0.5_f32.sqrt() / sigma;
    let low = 0.5 + 0.5 * erf((x - curved) * scale);
    let high = 0.5 + 0.5 * erf((x + curved) * scale);
    high - low
}

/// shaders.metal 的 `erf` 近似。
fn erf(x: f32) -> f32 {
    let sign = if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        0.0
    };
    let a = x.abs();
    let r1 = 1.0 + (0.278_393 + (0.230_389 + (0.000_972 + 0.078_108 * a) * a) * a) * a;
    let r2 = r1 * r1;
    sign - sign / (r2 * r2)
}

fn gaussian(x: f32, sigma: f32) -> f32 {
    (-(x * x) / (2.0 * sigma * sigma)).exp() / ((2.0 * PI).sqrt() * sigma)
}
