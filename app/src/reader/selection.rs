//! 正文选区：长按选词、拖手柄扩选，选区淡蓝底和两个手柄。放大镜和编辑菜单是系统的（`native/selection.rs`）。
//! 尺寸量自 `dense/crops/sel_compact.png` 和 `sel_extended.png`（3 倍图）。

use std::ops::Range;
use std::time::{Duration, Instant};

use gpui::rgb;
use lectio_core::flow::{Block, Locator, load_chapter};
use lectio_core::selection::{Selection, word_at};
use lectio_core::typeset::{PageLine, Rect};

use super::{CONTENT_BOTTOM, CONTENT_TOP, Fill, Paint, Press, Reader, SCROLL_FADE};
use crate::native;

/// 手柄圆点的直径（48px）、竖线的宽（6px），圆点中心离行框上下边 6pt（17–18px）。
const KNOB: f32 = 16.0;
const STEM: f32 = 2.0;
const KNOB_GAP: f32 = 6.0;
/// 手指离手柄多近算按住了它。
const GRAB: f32 = 24.0;
/// 拖着手柄停在页边这么久翻一页。
const EDGE_TURN: Duration = Duration::from_millis(600);
/// 页边和 Scroll 时版心上下边往里这么宽算“拖到了边上”。
const EDGE: f32 = 24.0;
/// Scroll 时手指在版心边上自动滚动的最快速度，pt/s。
const AUTOSCROLL: f32 = 900.0;

pub(super) struct Selecting {
    selection: Selection,
    /// 选区那一章的文字块，分词和扩选不越出这一章。
    blocks: Vec<Block>,
    grab: Option<Grab>,
}

/// 正按着的那个手柄。
struct Grab {
    /// 不动的另一端。
    fixed: Locator,
    /// 按下时被拖那一端插入点的中点减去手指：拖动时插入点和手指保持这个距离。
    offset: (f32, f32),
    finger: (f32, f32),
    /// 手指停到页边的时刻。
    edge: Option<Instant>,
    last_frame: Instant,
}

impl Reader {
    /// 第一次长按时冷启动的分词词典、放大镜和编辑菜单图标，开书后先做掉。
    pub(crate) fn warm_selection(cx: &mut gpui::Context<Self>) {
        cx.background_executor()
            .spawn(async { lectio_core::selection::warm_word_breaks() })
            .detach();
        cx.spawn(async move |_, cx| {
            // 等开书的封面过渡和第一章排版过去，不跟它们抢主线程。
            cx.background_executor().timer(Duration::from_secs(1)).await;
            native::selection::warm_up();
        })
        .detach();
    }

    /// 手指所在页上离 `y` 最近的一行。Scroll 时在可见的各页都找。
    fn line_near(&self, x: f32, y: f32, spine: Option<usize>) -> Option<(usize, &PageLine, f32)> {
        let distance = |(_, line, _, dy): &(usize, &PageLine, f32, f32)| {
            (line.top + dy - y).max(y - line.bottom - dy).max(0.0)
        };
        let leaf = (!self.scrolling)
            .then(|| self.leaf_at_x(x))
            .flatten()
            .map(|(at, _)| at);
        self.visible_pages()
            .into_iter()
            .filter(|(at, _, _)| {
                (self.scrolling || leaf == Some(*at)) && spine.is_none_or(|spine| spine == at.spine)
            })
            .filter_map(|(at, dx, dy)| Some((at.spine, self.page(at)?, dx, dy)))
            .flat_map(|(spine, page, dx, dy)| {
                page.lines
                    .iter()
                    .filter(|line| line.start < line.end)
                    .map(move |line| (spine, line, dx, dy))
            })
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))
            .map(|(spine, line, dx, _)| (spine, line, dx))
    }

    /// 手指下面的那个字。
    fn char_at(&self, x: f32, y: f32) -> Option<Locator> {
        let (spine, line, dx) = self.line_near(x, y, None)?;
        let index = line
            .carets
            .partition_point(|caret| *caret <= x - dx)
            .saturating_sub(1)
            .min(line.end - line.start - 1);
        Some(Locator {
            spine_index: spine,
            char_offset: line.start + index,
        })
    }

    /// 这一章里离 (x, y) 最近的插入点。
    fn caret_near(&self, spine: usize, x: f32, y: f32) -> Option<usize> {
        let (_, line, dx) = self.line_near(x, y, Some(spine))?;
        let x = x - dx;
        let index = line
            .carets
            .iter()
            .enumerate()
            .min_by(|(_, a), (_, b)| (*a - x).abs().total_cmp(&(*b - x).abs()))?
            .0;
        Some(line.start + index)
    }

    /// 插入点在屏幕上的竖条（宽为 0）。行首行尾相接处，选区的起点算在后一行开头，终点算在前一行末尾。
    fn caret_rect(&self, spine: usize, offset: usize, end: bool) -> Option<Rect> {
        self.visible_pages()
            .into_iter()
            .filter(|(at, _, _)| at.spine == spine)
            .filter_map(|(at, dx, dy)| Some((self.page(at)?, dx, dy)))
            .flat_map(|(page, dx, dy)| page.lines.iter().map(move |line| (line, dx, dy)))
            .find(|(line, _, _)| {
                if end {
                    line.start < offset && offset <= line.end
                } else {
                    line.start <= offset && offset < line.end
                }
            })
            .map(|(line, dx, dy)| Rect {
                x: line.carets[offset - line.start] + dx,
                y: line.top + dy,
                width: 0.0,
                height: line.bottom - line.top,
            })
    }

    /// 选区在屏幕上每行一块，高是整个行框，上下行首尾相接；中间的行铺满版心宽，录屏第 98.2 秒。
    fn selection_rects(&self, selection: Selection) -> Vec<Rect> {
        let Range { start, end } = selection.range();
        let mut rects = Vec::new();
        for (at, dx, dy) in self.visible_pages() {
            let Some(page) = self
                .page(at)
                .filter(|_| at.spine == selection.spine_index())
            else {
                continue;
            };
            let lines = || page.lines.iter().filter(|line| line.start < line.end);
            let left = lines().map(|line| line.carets[0]).fold(f32::MAX, f32::min);
            let right = lines()
                .filter_map(|line| line.carets.last().copied())
                .fold(f32::MIN, f32::max);
            for line in lines() {
                let (from, to) = (start.max(line.start), end.min(line.end));
                if from >= to {
                    continue;
                }
                let x0 = if start < line.start {
                    left
                } else {
                    line.carets[from - line.start]
                };
                let x1 = if end > line.end {
                    right
                } else {
                    line.carets[to - line.start]
                };
                rects.push(Rect {
                    x: x0 + dx,
                    y: line.top + dy,
                    width: x1 - x0,
                    height: line.bottom - line.top,
                });
            }
        }
        rects
    }

    /// Scroll 时版心上下淡出带以外是页眉页脚：选区裁到带里，整个在带外的不画也不弹菜单。
    fn clip(&self, rect: Rect) -> Option<Rect> {
        if !self.scrolling {
            return Some(rect);
        }
        let top = rect.y.max(CONTENT_TOP - SCROLL_FADE);
        let bottom = (rect.y + rect.height).min(self.page_height - CONTENT_BOTTOM + SCROLL_FADE);
        (top < bottom).then_some(Rect {
            y: top,
            height: bottom - top,
            ..rect
        })
    }

    pub(super) fn selection_paint(&self) -> Vec<Paint> {
        let Some(selecting) = &self.selecting else {
            return Vec::new();
        };
        let selection = selecting.selection;
        let blue = rgb(if self.theme().dark {
            0x0091ff
        } else {
            0x0088ff
        });
        let tint = gpui::Rgba { a: 0.22, ..blue };
        let quad = |rect: Rect, radius: f32, color| Paint::Quad {
            rect,
            radius,
            fill: Fill::Solid(color),
            border: None,
        };
        let mut paint: Vec<Paint> = self
            .selection_rects(selection)
            .into_iter()
            .filter_map(|rect| self.clip(rect))
            .map(|rect| quad(rect, 0.0, tint))
            .collect();
        let range = selection.range();
        for (offset, end) in [(range.start, false), (range.end, true)] {
            let Some(caret) = self
                .caret_rect(selection.spine_index(), offset, end)
                .filter(|caret| self.clip(*caret) == Some(*caret))
            else {
                continue;
            };
            let knob_y = if end {
                caret.y + caret.height + KNOB_GAP
            } else {
                caret.y - KNOB_GAP
            };
            let stem = Rect {
                x: caret.x - STEM / 2.0,
                y: caret.y.min(knob_y),
                width: STEM,
                height: caret.height + KNOB_GAP,
            };
            let knob = Rect {
                x: caret.x - KNOB / 2.0,
                y: knob_y - KNOB / 2.0,
                width: KNOB,
                height: KNOB,
            };
            paint.push(quad(stem, 0.0, blue));
            paint.push(quad(knob, KNOB / 2.0, blue));
        }
        paint
    }

    pub(super) fn clear_selection(&mut self) {
        if self.selecting.take().is_some() {
            native::selection::hide_menu();
            native::selection::end_loupe();
        }
    }

    /// 长按正文：按住时选中手指下的词，按住拖动时换成新位置的词，抬起弹出编辑菜单。放大镜一直跟着手指。
    pub(super) fn press_text(&mut self, press: Press, x: f32, y: f32) {
        if press == Press::Ended {
            native::selection::end_loupe();
            self.show_menu();
            return;
        }
        native::selection::hide_menu();
        let Some(at) = self.char_at(x, y) else {
            return;
        };
        let blocks = match self.selecting.take() {
            Some(old) if old.selection.spine_index() == at.spine_index => old.blocks,
            _ => {
                let loaded = self
                    .epub
                    .lock()
                    .map_err(|_| anyhow::anyhow!("打不开电子书"))
                    .and_then(|mut epub| load_chapter(&mut epub, at.spine_index));
                match loaded {
                    Ok(blocks) => blocks,
                    Err(error) => {
                        eprintln!("lectio: 读不出这一章的文字：{error:#}");
                        return;
                    }
                }
            }
        };
        // 标点和空白不成词，选中那一个字。
        let Some(selection) = word_at(&blocks, at)
            .filter(|word| !word.range().is_empty())
            .or_else(|| Selection::new(at.spine_index, at.char_offset..at.char_offset + 1))
        else {
            return;
        };
        self.selecting = Some(Selecting {
            selection,
            blocks,
            grab: None,
        });
        if let Some(caret) = self.caret_rect(at.spine_index, at.char_offset, false) {
            native::selection::move_loupe(x, y, caret);
        }
    }

    fn show_menu(&self) {
        let Some(selecting) = &self.selecting else {
            return;
        };
        let rects: Vec<Rect> = self
            .selection_rects(selecting.selection)
            .into_iter()
            .filter_map(|rect| self.clip(rect))
            .collect();
        let Some(first) = rects.first() else {
            return;
        };
        let (mut x0, mut y0, mut x1, mut y1) = (
            first.x,
            first.y,
            first.x + first.width,
            first.y + first.height,
        );
        for rect in &rects {
            x0 = x0.min(rect.x);
            y0 = y0.min(rect.y);
            x1 = x1.max(rect.x + rect.width);
            y1 = y1.max(rect.y + rect.height);
        }
        let bounds = Rect {
            x: x0,
            y: y0,
            width: x1 - x0,
            height: y1 - y0,
        };
        native::selection::show_menu(selecting.selection, bounds, rects.len() == 1);
    }

    /// 触摸落在一个手柄上就按住它，返回 true；这次触摸之后的移动和抬起都归手柄。
    pub(super) fn grab_handle(&mut self, x: f32, y: f32, now: Instant) -> bool {
        let Some(selecting) = &self.selecting else {
            return false;
        };
        let selection = selecting.selection;
        let spine = selection.spine_index();
        let range = selection.range();
        let mut grabbed: Option<(f32, Rect, usize)> = None;
        for (offset, end, other) in [
            (range.start, false, range.end),
            (range.end, true, range.start),
        ] {
            let Some(caret) = self.caret_rect(spine, offset, end) else {
                continue;
            };
            let (top, bottom) = if end {
                (caret.y, caret.y + caret.height + KNOB_GAP)
            } else {
                (caret.y - KNOB_GAP, caret.y + caret.height)
            };
            let distance = (x - caret.x).hypot(y - y.clamp(top, bottom));
            if distance < GRAB && grabbed.is_none_or(|(best, _, _)| distance < best) {
                grabbed = Some((distance, caret, other));
            }
        }
        let Some((_, caret, other)) = grabbed else {
            return false;
        };
        native::selection::hide_menu();
        let Some(selecting) = self.selecting.as_mut() else {
            return false;
        };
        selecting.grab = Some(Grab {
            fixed: Locator {
                spine_index: spine,
                char_offset: other,
            },
            offset: (caret.x - x, caret.y + caret.height / 2.0 - y),
            finger: (x, y),
            edge: None,
            last_frame: now,
        });
        self.follow_handle();
        true
    }

    pub(super) fn holds_handle(&self) -> bool {
        self.selecting
            .as_ref()
            .is_some_and(|selecting| selecting.grab.is_some())
    }

    pub(super) fn drag_handle(&mut self, x: f32, y: f32) {
        if let Some(grab) = self
            .selecting
            .as_mut()
            .and_then(|selecting| selecting.grab.as_mut())
        {
            grab.finger = (x, y);
        }
        self.follow_handle();
    }

    pub(super) fn release_handle(&mut self) {
        if let Some(selecting) = self.selecting.as_mut() {
            selecting.grab = None;
        }
        native::selection::end_loupe();
        self.show_menu();
    }

    /// 被拖的一端移到手指带着的那个插入点；两端相遇时留一个字，越过去就换了方向。
    fn follow_handle(&mut self) {
        let Some(selecting) = &self.selecting else {
            return;
        };
        let Some(grab) = &selecting.grab else {
            return;
        };
        let (x, y) = (grab.finger.0 + grab.offset.0, grab.finger.1 + grab.offset.1);
        let fixed = grab.fixed;
        let Some(mut dragged) = self.caret_near(fixed.spine_index, x, y) else {
            return;
        };
        let chapter_end = selecting
            .blocks
            .last()
            .map_or(0, |block| block.offset + block.char_len());
        if dragged == fixed.char_offset {
            dragged = if selecting.selection.range().start == fixed.char_offset {
                (fixed.char_offset + 1).min(chapter_end)
            } else {
                fixed.char_offset.saturating_sub(1)
            };
        }
        let selection = Selection::extend(fixed, dragged);
        let end = dragged > fixed.char_offset;
        let caret = self.caret_rect(fixed.spine_index, dragged, end);
        if let Some(selecting) = self.selecting.as_mut() {
            selecting.selection = selection;
        }
        if let Some(caret) = caret {
            native::selection::move_loupe(caret.x, caret.y + caret.height / 2.0, caret);
        }
    }

    /// 每帧调用：按着手柄停在页边时翻页（同一章里），Scroll 时拖进版心上下边自动滚。返回是否还要出帧。
    pub(super) fn drive_selection(&mut self, now: Instant) -> bool {
        let (page_width, page_height, scrolling, at) =
            (self.page_width, self.page_height, self.scrolling, self.at);
        let Some(grab) = self
            .selecting
            .as_mut()
            .and_then(|selecting| selecting.grab.as_mut())
        else {
            return false;
        };
        let (x, y) = grab.finger;
        let dt = now
            .duration_since(grab.last_frame)
            .as_secs_f32()
            .min(1.0 / 30.0);
        grab.last_frame = now;
        if scrolling {
            let (top, bottom) = (CONTENT_TOP + EDGE, page_height - CONTENT_BOTTOM - EDGE);
            let depth = if y < top {
                -(top - y)
            } else if y > bottom {
                y - bottom
            } else {
                return false;
            };
            self.scroll.y += (depth / (2.0 * EDGE)).clamp(-1.0, 1.0) * AUTOSCROLL * dt;
            self.scroll.velocity = 0.0;
            self.wrap_scroll();
            self.follow_scroll();
            self.follow_handle();
            return true;
        }
        let forward = if x > page_width - EDGE || y > page_height - CONTENT_BOTTOM {
            true
        } else if x < EDGE || y < CONTENT_TOP {
            false
        } else {
            grab.edge = None;
            return false;
        };
        let since = *grab.edge.get_or_insert(now);
        if now.duration_since(since) >= EDGE_TURN {
            grab.edge = Some(now);
            let fixed = grab.fixed.spine_index;
            if self
                .step(at, forward)
                .is_some_and(|next| next.spine == fixed)
            {
                self.turn(forward, false);
            }
        }
        self.follow_handle();
        true
    }
}
