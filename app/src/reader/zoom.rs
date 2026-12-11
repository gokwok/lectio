use std::time::{Duration, Instant};

use gpui::{Context, Point, TouchDragEvent, TouchPhase, point};
use lectio_core::typeset::Rect;

use super::{
    CONTENT_BOTTOM, CONTENT_TOP, LONG_PRESS, Overlay, Paint, Position, Reader, TOUCH_SLOP,
};
use crate::native::comic::PinchGesture;

const MAX_ZOOM: f32 = 4.0;
const SETTLE_DURATION: Duration = Duration::from_millis(200);

#[derive(Clone, Copy)]
struct Detail {
    scale: f32,
    offset: Point<f32>,
}

impl Detail {
    const FIT: Self = Self {
        scale: 1.0,
        offset: Point { x: 0.0, y: 0.0 },
    };

    fn rect(self, rect: Rect) -> Rect {
        Rect {
            x: rect.x * self.scale + self.offset.x,
            y: rect.y * self.scale + self.offset.y,
            width: rect.width * self.scale,
            height: rect.height * self.scale,
        }
    }
}

#[derive(Clone, Copy)]
struct Overview {
    leaves: [Position; 2],
    focused: Position,
    amount: f32,
}

#[derive(Clone, Copy)]
enum Frame {
    Detail(Detail),
    Overview(Overview),
}

struct Pinch {
    original: Option<Frame>,
    center: Point<f32>,
    overview: Option<Overview>,
}

struct Pan {
    last: Point<f32>,
    moved: bool,
    since: Instant,
}

struct Settle {
    from: Frame,
    to: Frame,
    since: Instant,
}

pub(super) struct ComicZoom {
    frame: Option<Frame>,
    pinch: Option<Pinch>,
    pan: Option<Pan>,
    settle: Option<Settle>,
}

impl ComicZoom {
    pub(super) fn new() -> Self {
        Self {
            frame: None,
            pinch: None,
            pan: None,
            settle: None,
        }
    }

    pub(super) fn clear(&mut self) {
        self.frame = None;
        self.pinch = None;
        self.pan = None;
        self.settle = None;
    }
}

impl Reader {
    fn comic_art(&self, at: Position) -> Option<(&str, Rect)> {
        let page = self.page(at)?;
        let [image] = page.images.as_slice() else {
            return None;
        };
        page.image_only.then_some((&image.href, image.rect))
    }

    fn comic_detail_bounds(&self) -> Option<Rect> {
        self.leaves(self.at)
            .filter_map(|(at, dx)| {
                let (_, mut rect) = self.comic_art(at)?;
                rect.x += dx;
                Some(rect)
            })
            .reduce(|a, b| {
                let x = a.x.min(b.x);
                let y = a.y.min(b.y);
                Rect {
                    x,
                    y,
                    width: (a.x + a.width).max(b.x + b.width) - x,
                    height: (a.y + a.height).max(b.y + b.height) - y,
                }
            })
    }

    fn bounded_detail(&self, mut detail: Detail) -> Detail {
        if self.scrolling {
            // 滚动时整段可见内容一起缩放，不移动书中的阅读位置。
            let extra = detail.scale - 1.0;
            detail.offset.x = detail.offset.x.clamp(-self.page_width * extra, 0.0);
            detail.offset.y = detail.offset.y.clamp(
                -(self.page_height - CONTENT_BOTTOM).max(CONTENT_TOP) * extra,
                -CONTENT_TOP * extra,
            );
            return detail;
        }
        let Some(fit) = self.comic_detail_bounds() else {
            return Detail::FIT;
        };
        let art = detail.rect(fit);
        let bound = |origin: f32, extent: f32, available: f32, fitted_center: f32| {
            if extent >= available {
                origin.clamp(available - extent, 0.0)
            } else {
                (fitted_center - extent * 0.5).clamp(0.0, available - extent)
            }
        };
        detail.offset.x +=
            bound(art.x, art.width, self.page_width, fit.x + fit.width * 0.5) - art.x;
        detail.offset.y += bound(
            art.y,
            art.height,
            self.page_height,
            fit.y + fit.height * 0.5,
        ) - art.y;
        detail
    }

    fn overview(&self, center: Point<f32>) -> Option<Overview> {
        if let Some(Frame::Overview(mut overview)) = self.comic_zoom.frame {
            overview.focused = overview.leaves[usize::from(center.x >= self.page_width * 0.5)];
            return Some(overview);
        }
        if self.scrolling || self.spread {
            return None;
        }
        let spread = self.comic_spreads.at(self.at)?;
        let [Some((left, _)), Some((right, _))] = spread.leaves(self.page_width) else {
            return None;
        };
        let leaves = [left, right];
        for at in leaves {
            self.page_images.get(self.comic_art(at)?.0)?;
        }
        Some(Overview {
            leaves,
            focused: self.at,
            amount: 0.0,
        })
    }

    fn overview_art(&self, overview: Overview) -> impl Iterator<Item = (Position, Rect)> + '_ {
        overview
            .leaves
            .into_iter()
            .enumerate()
            .filter_map(move |(index, at)| {
                let (_, base) = self.comic_art(at)?;
                let leaf = self.page_width * 0.5;
                let width = base.width * 0.5;
                let height = base.height * 0.5;
                let x = leaf * index as f32 + (leaf - width) * 0.5;
                let y = base.y + (base.height - height) * 0.5;
                let origin_x = if at == overview.focused {
                    base.x
                } else if index == 0 {
                    base.x - self.page_width
                } else {
                    base.x + self.page_width
                };
                let t = overview.amount;
                Some((
                    at,
                    Rect {
                        x: origin_x + (x - origin_x) * t,
                        y: base.y + (y - base.y) * t,
                        width: base.width + (width - base.width) * t,
                        height: base.height + (height - base.height) * t,
                    },
                ))
            })
    }

    fn replace_comic_frame(&mut self, frame: Option<Frame>) {
        self.comic_zoom.frame = frame;
        self.comic_zoom.pan = None;
        self.comic_zoom.settle = None;
        self.turn.drag = None;
        self.turn.offset = 0.0;
        self.turn.velocity = 0.0;
        self.turn.settling = false;
        self.turn.faded_from = None;
        self.held = None;
        self.set_overlay(Overlay::None);
    }

    pub(super) fn pinch_comic(&mut self, gesture: PinchGesture) {
        match gesture {
            PinchGesture::Started(center) => {
                if !self.comic_page() || self.overlay.is_sheet() || self.curl_in_flight() {
                    return;
                }
                self.waiting.clear();
                self.clear_queued_curls();
                self.scroll.velocity = 0.0;
                self.scrub_page = None;
                let original = self.comic_zoom.frame;
                self.replace_comic_frame(original);
                let Some((href, _)) = self.comic_art(self.at) else {
                    return;
                };
                if self.page_images.get(href).is_none() {
                    return;
                }
                crate::tabs::emit(crate::shell::ShellEvent::ReadingActivity);
                let overview = self.overview(center);
                self.comic_zoom.pinch = Some(Pinch {
                    original,
                    center,
                    overview,
                });
            }
            PinchGesture::Moved { center, factor } => {
                let Some(pinch) = &self.comic_zoom.pinch else {
                    return;
                };
                let start = match pinch.original {
                    Some(Frame::Overview(_)) => {
                        if let Some(mut overview) = pinch.overview {
                            overview.amount = (1.0 - (factor - 1.0) * 1.5).clamp(0.0, 1.0);
                            self.comic_zoom.frame = Some(Frame::Overview(overview));
                        }
                        return;
                    }
                    Some(Frame::Detail(detail)) => detail,
                    None => Detail::FIT,
                };
                let scale = start.scale * factor;
                self.comic_zoom.frame = if scale >= 1.0 {
                    let scale = scale.min(MAX_ZOOM);
                    let offset = center - (pinch.center - start.offset) * (scale / start.scale);
                    Some(Frame::Detail(self.bounded_detail(Detail { scale, offset })))
                } else {
                    pinch.overview.map(|mut overview| {
                        overview.amount = ((1.0 - scale) * 2.0).min(1.0);
                        Frame::Overview(overview)
                    })
                };
            }
            PinchGesture::Ended => {
                let Some(pinch) = self.comic_zoom.pinch.take() else {
                    return;
                };
                let zoomed_out = matches!(pinch.original, Some(Frame::Overview(_)));
                match self.comic_zoom.frame {
                    Some(Frame::Overview(overview)) => {
                        let fit = if zoomed_out {
                            overview.amount < 0.65
                        } else {
                            overview.amount < 0.55
                        };
                        self.settle_comic_frame(
                            Frame::Overview(overview),
                            Frame::Overview(Overview {
                                amount: if fit { 0.0 } else { 1.0 },
                                ..overview
                            }),
                        );
                    }
                    Some(Frame::Detail(detail)) if detail.scale <= 1.08 => {
                        self.settle_comic_frame(Frame::Detail(detail), Frame::Detail(Detail::FIT));
                    }
                    _ => {}
                }
            }
            PinchGesture::Cancelled => {
                if let Some(pinch) = self.comic_zoom.pinch.take() {
                    self.comic_zoom.frame = pinch.original;
                }
            }
        }
    }

    fn settle_comic_frame(&mut self, from: Frame, to: Frame) {
        self.comic_zoom.frame = Some(from);
        self.comic_zoom.settle = Some(Settle {
            from,
            to,
            since: Instant::now(),
        });
    }

    pub(super) fn advance_comic_zoom(&mut self, now: Instant) -> bool {
        let Some(settle) = &self.comic_zoom.settle else {
            return false;
        };
        let t = now.saturating_duration_since(settle.since).as_secs_f32()
            / SETTLE_DURATION.as_secs_f32();
        if t >= 1.0 {
            let to = settle.to;
            self.comic_zoom.settle = None;
            self.comic_zoom.frame = match to {
                Frame::Detail(detail) if detail.scale == 1.0 => None,
                Frame::Overview(overview) if overview.amount == 0.0 => {
                    self.select_overview_page(overview.focused);
                    None
                }
                frame => Some(frame),
            };
            return false;
        }
        let ease = 1.0 - (1.0 - t).powi(3);
        self.comic_zoom.frame = Some(match (settle.from, settle.to) {
            (Frame::Overview(from), Frame::Overview(to)) => Frame::Overview(Overview {
                amount: from.amount + (to.amount - from.amount) * ease,
                ..to
            }),
            (Frame::Detail(from), Frame::Detail(to)) => Frame::Detail(Detail {
                scale: from.scale + (to.scale - from.scale) * ease,
                offset: from.offset + (to.offset - from.offset) * ease,
            }),
            (_, to) => to,
        });
        true
    }

    fn select_overview_page(&mut self, at: Position) {
        self.comic_zoom.clear();
        self.go_to(at);
        self.save_progress();
    }

    pub(super) fn touch_comic_zoom(
        &mut self,
        event: &TouchDragEvent,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.comic_zoom.pinch.is_some() || self.comic_zoom.settle.is_some() {
            return true;
        }
        let Some(frame) = self.comic_zoom.frame else {
            return false;
        };
        let pos = event.position.map(f32::from);
        match event.phase {
            TouchPhase::Started => {
                crate::tabs::emit(crate::shell::ShellEvent::ReadingActivity);
                self.comic_zoom.pan = Some(Pan {
                    last: pos,
                    moved: false,
                    since: Instant::now(),
                });
            }
            TouchPhase::Moved => {
                let Some(pan) = self.comic_zoom.pan.as_mut() else {
                    return true;
                };
                let delta = pos - pan.last;
                if !pan.moved && delta.x.hypot(delta.y) <= TOUCH_SLOP {
                    return true;
                }
                pan.last = pos;
                pan.moved = true;
                if let Frame::Detail(mut detail) = frame {
                    detail.offset += delta;
                    self.comic_zoom.frame = Some(Frame::Detail(self.bounded_detail(detail)));
                    cx.notify();
                }
            }
            TouchPhase::Ended => {
                if let Some(pan) = self.comic_zoom.pan.take().filter(|pan| !pan.moved) {
                    if matches!(frame, Frame::Detail(_)) && pan.since.elapsed() >= LONG_PRESS {
                        self.settle_comic_frame(frame, Frame::Detail(Detail::FIT));
                        self.set_overlay(Overlay::None);
                        cx.notify();
                        return true;
                    }
                    if let Frame::Overview(overview) = frame {
                        let target = self.overview_art(overview).find_map(|(at, rect)| {
                            ((rect.x..rect.x + rect.width).contains(&pos.x)
                                && (rect.y..rect.y + rect.height).contains(&pos.y))
                            .then_some(at)
                        });
                        if let Some(at) = target {
                            self.settle_comic_frame(
                                Frame::Overview(Overview {
                                    focused: at,
                                    ..overview
                                }),
                                Frame::Overview(Overview {
                                    focused: at,
                                    amount: 0.0,
                                    ..overview
                                }),
                            );
                            self.set_overlay(Overlay::None);
                            cx.notify();
                            return true;
                        }
                    }
                    let overlay = if self.overlay == Overlay::None {
                        Overlay::Chrome
                    } else {
                        Overlay::None
                    };
                    self.set_overlay(overlay);
                    cx.notify();
                }
            }
            TouchPhase::Cancelled => self.comic_zoom.pan = None,
        }
        true
    }

    pub(super) fn zoom_comic_at(&mut self, focus: Point<f32>) {
        self.replace_comic_frame(None);
        let scale = 2.5;
        let offset = point(self.page_width * 0.5, self.page_height * 0.5) - focus * scale;
        let detail = self.bounded_detail(Detail { scale, offset });
        self.settle_comic_frame(Frame::Detail(Detail::FIT), Frame::Detail(detail));
    }

    pub(super) fn zoom_scroll_rect(&self, rect: Rect) -> Rect {
        match self.comic_zoom.frame {
            Some(Frame::Detail(detail)) => detail.rect(rect),
            _ => rect,
        }
    }

    pub(super) fn comic_zoom_paint(&self) -> Option<Vec<Paint>> {
        if self.scrolling {
            return None;
        }
        let image = |at, rect| {
            let (href, _) = self.comic_art(at)?;
            let image = self.page_images.get(href)?;
            Some(Paint::Image { image, rect })
        };
        let paint = match self.comic_zoom.frame? {
            Frame::Detail(detail) => self
                .leaves(self.at)
                .filter_map(|(at, dx)| {
                    let (_, mut rect) = self.comic_art(at)?;
                    rect.x += dx;
                    image(at, detail.rect(rect))
                })
                .collect(),
            Frame::Overview(overview) => self
                .overview_art(overview)
                .filter_map(|(at, rect)| image(at, rect))
                .collect(),
        };
        Some(paint)
    }

    pub(super) fn comic_image_scale(&self, at: Position) -> f32 {
        if self.comic_zoom.pinch.is_none()
            && self.comic_zoom.settle.is_none()
            && let Some(Frame::Detail(detail)) = self.comic_zoom.frame
            && self
                .visible_pages()
                .into_iter()
                .any(|(leaf, _, _)| leaf == at)
        {
            return detail.scale;
        }
        1.0
    }
}
