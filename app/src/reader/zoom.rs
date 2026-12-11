use std::time::{Duration, Instant};

use gpui::{AsyncApp, Context, Point, TouchDragEvent, TouchPhase, WeakEntity, Window, point};
use lectio_core::typeset::Rect;
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_ui_kit::{UIGestureRecognizerState, UIPinchGestureRecognizer, UIView};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::{LONG_PRESS, Overlay, Paint, Position, Reader, TOUCH_SLOP};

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

struct PinchHandler {
    reader: WeakEntity<Reader>,
    cx: AsyncApp,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[name = "LectioComicPinchTarget"]
    #[thread_kind = MainThreadOnly]
    #[ivars = PinchHandler]
    struct PinchTarget;

    unsafe impl NSObjectProtocol for PinchTarget {}

    impl PinchTarget {
        #[unsafe(method(pinched:))]
        fn pinched(&self, gesture: &UIPinchGestureRecognizer) {
            let state = gesture.state();
            let center = gesture.locationInView(gesture.view().as_deref());
            let center = point(center.x as f32, center.y as f32);
            let factor = gesture.scale() as f32;
            let reader = self.ivars().reader.clone();
            let mut cx = self.ivars().cx.clone();
            cx.foreground_executor()
                .clone()
                .spawn(async move {
                    let _ = reader.update(&mut cx, |reader, cx| {
                        reader.pinch_comic(state, center, factor, cx);
                    });
                })
                .detach();
        }
    }
);

struct Binding {
    recognizer: Retained<UIPinchGestureRecognizer>,
    _target: Retained<PinchTarget>,
}

impl Drop for Binding {
    fn drop(&mut self) {
        if let Some(view) = self.recognizer.view() {
            view.removeGestureRecognizer(&self.recognizer);
        }
    }
}

pub(super) struct ComicZoom {
    binding: Option<Binding>,
    frame: Option<Frame>,
    pinch: Option<Pinch>,
    pan: Option<Pan>,
    settle: Option<Settle>,
}

impl ComicZoom {
    pub(super) fn new() -> Self {
        Self {
            binding: None,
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
    pub(super) fn bind_comic_pinch(&mut self, window: &Window, cx: &Context<Self>) {
        let enabled = self.comic_page()
            && !self.scrolling
            && !self.overlay.is_sheet()
            && self.scrub_page.is_none()
            && !self.curl_in_flight();
        if !enabled {
            self.comic_zoom.binding = None;
            self.comic_zoom.clear();
            return;
        }
        if self.comic_zoom.binding.is_some() {
            return;
        }
        let Ok(handle) = HasWindowHandle::window_handle(window) else {
            return;
        };
        let RawWindowHandle::UiKit(handle) = handle.as_raw() else {
            return;
        };
        let Some(mtm) = MainThreadMarker::new() else {
            return;
        };
        // GPUI's UIKit window handle points to the Metal view.
        let view = unsafe { &*handle.ui_view.as_ptr().cast::<UIView>() };
        let target = PinchTarget::alloc(mtm).set_ivars(PinchHandler {
            reader: cx.weak_entity(),
            cx: cx.to_async(),
        });
        let target: Retained<PinchTarget> = unsafe { msg_send![super(target), init] };
        let recognizer = unsafe {
            UIPinchGestureRecognizer::initWithTarget_action(
                UIPinchGestureRecognizer::alloc(mtm),
                Some(&target),
                Some(sel!(pinched:)),
            )
        };
        view.addGestureRecognizer(&recognizer);
        self.comic_zoom.binding = Some(Binding {
            recognizer,
            _target: target,
        });
    }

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
        if self.spread {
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

    fn pinch_comic(
        &mut self,
        state: UIGestureRecognizerState,
        center: Point<f32>,
        factor: f32,
        cx: &mut Context<Self>,
    ) {
        if state == UIGestureRecognizerState::Began {
            if self.comic_zoom.binding.is_none()
                || self.comic_zoom.settle.is_some()
                || self.overlay.is_sheet()
            {
                return;
            }
            let Some((href, _)) = self.comic_art(self.at) else {
                return;
            };
            if self.page_images.get(href).is_none() {
                return;
            }
            crate::tabs::emit(crate::shell::ShellEvent::ReadingActivity);
            let original = self.comic_zoom.frame;
            let overview = self.overview(center);
            self.replace_comic_frame(original);
            self.comic_zoom.pinch = Some(Pinch {
                original,
                center,
                overview,
            });
        }
        let Some(pinch) = &self.comic_zoom.pinch else {
            return;
        };
        match state {
            UIGestureRecognizerState::Began | UIGestureRecognizerState::Changed => {
                let start = match pinch.original {
                    Some(Frame::Overview(_)) => {
                        if let Some(mut overview) = pinch.overview {
                            overview.amount = (1.0 - (factor - 1.0) * 1.5).clamp(0.0, 1.0);
                            self.comic_zoom.frame = Some(Frame::Overview(overview));
                        }
                        cx.notify();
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
            UIGestureRecognizerState::Ended => {
                let zoomed_out = matches!(pinch.original, Some(Frame::Overview(_)));
                self.comic_zoom.pinch = None;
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
            UIGestureRecognizerState::Cancelled | UIGestureRecognizerState::Failed => {
                self.comic_zoom.frame = pinch.original;
                self.comic_zoom.pinch = None;
            }
            _ => return,
        }
        cx.notify();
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
                        self.zoom_comic_at(self.at);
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

    pub(super) fn zoom_comic_at(&mut self, at: Position) -> bool {
        let (_, mut rect) = match self.comic_art(at) {
            Some((href, rect))
                if self.comic_page() && !self.scrolling && self.page_images.get(href).is_some() =>
            {
                (href, rect)
            }
            _ => return false,
        };
        if let Some((_, dx)) = self.leaves(self.at).find(|(leaf, _)| *leaf == at) {
            rect.x += dx;
        } else {
            return false;
        }
        let old = self.comic_zoom.frame;
        self.replace_comic_frame(old);
        let scale = 2.5;
        let offset = point(
            self.page_width * 0.5 - (rect.x + rect.width * 0.5) * scale,
            self.page_height * 0.5 - (rect.y + rect.height * 0.5) * scale,
        );
        let detail = self.bounded_detail(Detail { scale, offset });
        let (from, to) = match old {
            Some(Frame::Detail(detail)) => (Frame::Detail(detail), Frame::Detail(Detail::FIT)),
            Some(Frame::Overview(overview)) => (
                Frame::Overview(overview),
                Frame::Overview(Overview {
                    amount: 0.0,
                    focused: at,
                    ..overview
                }),
            ),
            None => (Frame::Detail(Detail::FIT), Frame::Detail(detail)),
        };
        self.settle_comic_frame(from, to);
        true
    }

    pub(super) fn comic_zoom_paint(&self) -> Option<Vec<Paint>> {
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
            && self.leaves(self.at).any(|(leaf, _)| leaf == at)
        {
            return detail.scale;
        }
        1.0
    }
}
