use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Result, anyhow};
use gpui::{
    App, Context, DispatchPhase, Font, FontId, FontWeight, GlyphId, Hitbox, HitboxBehavior, Image,
    ImageFormat, IntoElement, Render, ScrollHandle, SharedString, SpringConfig, SpringState, Task,
    TextRun, TextSystem, TouchDragEvent, TouchPhase, Window, WindowTextSystem, canvas, div, font,
    img, point, prelude::*, px,
};
use lectio_core::epub::Epub;
use lectio_core::flow::{BlockKind, Locator, load_chapter};
use lectio_core::library::{Bookmark, Library, book_id};
use lectio_core::typeset::{Ink, Page, PageSpec, Rect, Shaped, ShapedGlyph, layout_chapter};

use crate::theme::{THEMES, Theme};

mod chrome;
mod contents;
#[cfg(target_os = "ios")]
mod probe;
mod settings;

pub const FONT_SIZES: [f32; 9] = [14.0, 15.5, 17.0, 18.5, 20.2, 22.0, 24.0, 26.5, 29.0];
const DEFAULT_FONT_STEP: usize = 4;
/// Calm：录屏里阅读页用的就是它（第 52 秒的设置面板里它被选中），从它开始才能和参考帧逐像素对照。
const DEFAULT_THEME: usize = 4;

// 版心按 Apple 图书在 440×956pt 的 Pro Max 上的排法量出（.design/reference/apple-books/t008、t004）：
// 正文字号 20.2pt 时每行 19 个汉字，行距 32.67pt，段距 12.7pt，首行基线约在 y=138。
const MARGIN_X: f32 = 19.0;
const CONTENT_TOP: f32 = 114.0;
const CONTENT_BOTTOM: f32 = 77.0;
const LINE_HEIGHT: f32 = 1.617;
const PARAGRAPH_SPACING: f32 = 0.63;
/// 页眉（书名）和页码的垂直中心，与界面栏按钮同一行。
const HEADER_Y: f32 = 84.0;
const FOLIO_Y: f32 = 906.0;

/// 翻页的弹簧：接近临界阻尼，约 0.3 秒到位，松手时的速度原样带进来。
const TURN_SPRING: SpringConfig = SpringConfig::new(500.0, 43.8, 1.0);
/// 界面栏和菜单的淡入淡出。
const FADE: Duration = Duration::from_millis(220);
/// 目录、设置面板从底部滑上来。
const SHEET: Duration = Duration::from_millis(380);
const NOTICE: Duration = Duration::from_millis(1600);
/// 与 GPUI 手势识别的 touch_slop 一致：移动不超过它算点按。
const TOUCH_SLOP: f32 = 8.0;

/// 页面上面盖着什么。“…”菜单开着时还是 Chrome：菜单是 UIKit 的，开合由它自己管。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Overlay {
    None,
    Chrome,
    Contents,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ContentsTab {
    Chapters,
    Bookmarks,
    Highlights,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Position {
    spine: usize,
    page: usize,
}

/// 决定分页结果的全部设置；任何一项变了就重排。
#[derive(Clone, PartialEq)]
struct LayoutKey {
    width: f32,
    height: f32,
    font_size: f32,
    family: SharedString,
    weight: FontWeight,
    heading_weight: FontWeight,
}

/// 当前页的水平位移和拖动、回弹状态。`offset` 为负时右边的下一页露出来。
struct Turn {
    offset: f32,
    velocity: f32,
    drag: Option<Drag>,
    settling: bool,
    last_frame: Instant,
}

struct Drag {
    start_x: f32,
    start_y: f32,
    moved: bool,
    samples: Vec<(Instant, f32)>,
}

struct ChapterLayout {
    pages: Vec<Page>,
    images: Vec<(String, Arc<Image>)>,
}

pub struct Reader {
    library: Library,
    book_id: String,
    /// 书库里存着的位置，和 `anchor` 不同时才写。
    saved: Locator,
    title: SharedString,
    /// 目录项的标题和它指向的 spine 项。
    toc: Vec<(SharedString, usize)>,
    toc_scroll: ScrollHandle,
    epub: Arc<Mutex<Epub>>,
    serif_family: SharedString,
    /// 西文衬线：Paper 主题名和目录空状态的标题用它（Apple 用的是 New York）。
    display_serif: SharedString,
    chapters: Vec<Option<Arc<Vec<Page>>>>,
    images: HashMap<String, Arc<Image>>,
    layout_key: Option<LayoutKey>,
    generation: usize,
    shown_generation: usize,
    _layout: Task<()>,
    at: Position,
    /// 用户最后停留处的位置。重排按它找页，连续改几次字号也不会一点点往前漂。
    anchor: Locator,
    turn: Turn,
    page_width: f32,
    overlay: Overlay,
    overlay_from: Overlay,
    overlay_changed: Instant,
    contents_tab: ContentsTab,
    theme: usize,
    font_step: usize,
    bookmarks: Vec<Bookmark>,
    notice: Option<(SharedString, Instant)>,
    /// 上次调字号的时间：设置面板在 A/A 下面短暂显示字号档位。
    font_changed: Option<Instant>,
}

impl Reader {
    pub fn open(path: &Path, library_path: &Path, cx: &App) -> Result<Reader> {
        let epub = Epub::open(path)?;
        let book_id = book_id(path)?;
        let library = Library::open(library_path)?;
        let saved = library.open_book(&book_id, &epub.title, unix_now())?;
        let bookmarks = library.bookmarks(&book_id)?;
        let toc = epub
            .toc
            .iter()
            .filter_map(|entry| {
                let spine = epub.spine.iter().position(|item| item.href == entry.href)?;
                Some((SharedString::from(entry.title.clone()), spine))
            })
            .collect();
        let names = cx.text_system().all_font_names();
        let has = |family: &str| names.iter().any(|name| name == family);
        // iOS 模拟器没有预装宋体（Songti SC 要从网络下载），这时衬线主题退回苹方。
        let serif_family = if has("Songti SC") {
            "Songti SC"
        } else {
            "PingFang SC"
        };
        // New York 在 iOS 上是隐藏的系统字体，族名带点。
        let display_serif = [".New York", "New York", "Georgia", "Times New Roman"]
            .into_iter()
            .find(|family| has(family))
            .unwrap_or("PingFang SC");
        let now = Instant::now();
        Ok(Reader {
            library,
            book_id,
            saved,
            title: epub.title.clone().into(),
            chapters: vec![None; epub.spine.len()],
            toc,
            toc_scroll: ScrollHandle::new(),
            epub: Arc::new(Mutex::new(epub)),
            serif_family: serif_family.into(),
            display_serif: display_serif.into(),
            images: HashMap::new(),
            layout_key: None,
            generation: 0,
            shown_generation: 0,
            _layout: Task::ready(()),
            // 先停在那一章的第一页，排好后 `accept` 按 `anchor` 找到含它的那一页。
            at: Position {
                spine: saved.spine_index,
                page: 0,
            },
            anchor: saved,
            turn: Turn {
                offset: 0.0,
                velocity: 0.0,
                drag: None,
                settling: false,
                last_frame: now,
            },
            page_width: 440.0,
            overlay: Overlay::None,
            overlay_from: Overlay::None,
            overlay_changed: now,
            contents_tab: ContentsTab::Chapters,
            theme: DEFAULT_THEME,
            font_step: DEFAULT_FONT_STEP,
            bookmarks,
            notice: None,
            font_changed: None,
        })
    }

    fn theme(&self) -> &'static Theme {
        &THEMES[self.theme]
    }

    fn pages(&self, spine: usize) -> Option<&Arc<Vec<Page>>> {
        self.chapters.get(spine)?.as_ref()
    }

    fn page(&self, at: Position) -> Option<&Page> {
        self.pages(at.spine)?.get(at.page)
    }

    /// 相邻的一页。下一章还没排好时返回 None，翻页就停在这里。
    fn step(&self, at: Position, forward: bool) -> Option<Position> {
        let pages = self.pages(at.spine)?;
        if forward {
            if at.page + 1 < pages.len() {
                return Some(Position {
                    spine: at.spine,
                    page: at.page + 1,
                });
            }
            let spine = at.spine + 1;
            self.pages(spine)?;
            return Some(Position { spine, page: 0 });
        }
        if at.page > 0 {
            return Some(Position {
                spine: at.spine,
                page: at.page - 1,
            });
        }
        let spine = at.spine.checked_sub(1)?;
        let pages = self.pages(spine)?;
        Some(Position {
            spine,
            page: pages.len() - 1,
        })
    }

    /// 全书页码（从 1 开始）。前面有章节还没排好时不知道。
    fn page_number(&self, at: Position) -> Option<usize> {
        let before: Option<usize> = (0..at.spine).map(|s| self.pages(s).map(|p| p.len())).sum();
        Some(before? + at.page + 1)
    }

    fn total_pages(&self) -> Option<usize> {
        (0..self.chapters.len())
            .map(|s| self.pages(s).map(|p| p.len()))
            .sum()
    }

    fn go_to(&mut self, at: Position) {
        self.at = at;
        if let Some(page) = self.page(at) {
            self.anchor = Locator {
                spine_index: at.spine,
                char_offset: page.start,
            };
        }
    }

    /// 跳到书里某处。那一章还没排好时先停在它的第一页，排好后 `accept` 按 `anchor` 找准页。
    fn jump_to(&mut self, locator: Locator) {
        let page = self
            .pages(locator.spine_index)
            .map_or(0, |pages| page_for(pages, locator.char_offset));
        self.at = Position {
            spine: locator.spine_index,
            page,
        };
        self.anchor = locator;
        self.turn.offset = 0.0;
        self.turn.velocity = 0.0;
        self.turn.settling = false;
        self.save_progress();
    }

    /// 每次翻页落定、每次跳转都写，不去抖：书库开了 WAL，提交不等 fsync（见 `Library::open`），主线程上写得起。
    fn save_progress(&mut self) {
        if self.anchor == self.saved {
            return;
        }
        match self.library.save_progress(&self.book_id, self.anchor) {
            Ok(()) => self.saved = self.anchor,
            Err(error) => eprintln!("lectio: 阅读进度没有存上：{error:#}"),
        }
    }

    /// 当前页所在的目录项：spine 不超过当前页的最后一项。
    fn current_toc(&self) -> Option<usize> {
        self.toc
            .iter()
            .rposition(|(_, spine)| *spine <= self.at.spine)
    }

    fn open_contents(&mut self) {
        self.contents_tab = ContentsTab::Chapters;
        // 让当前章停在列表第三行，上面露出前两章。行高固定，直接算偏移：
        // `scroll_to_top_of_item` 用的是上一帧的行位置，面板正往上滑时会算错。
        let rows_above = self.current_toc().unwrap_or(0).saturating_sub(2);
        self.toc_scroll
            .set_offset(point(px(0.0), px(-(rows_above as f32) * contents::ROW)));
        self.set_overlay(Overlay::Contents);
    }

    fn relayout(&mut self, key: LayoutKey, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let spine_count = self.chapters.len();
        let first = self.anchor.spine_index;
        // 先排读者所在的一章，再由近及远排其余各章。
        let order: Vec<usize> = std::iter::once(first)
            .chain((1..spine_count).flat_map(|d| [first + d, first.wrapping_sub(d)]))
            .filter(|&spine| spine < spine_count)
            .collect();
        let spec = PageSpec {
            content: Rect {
                x: MARGIN_X,
                y: CONTENT_TOP,
                width: key.width - 2.0 * MARGIN_X,
                height: key.height - CONTENT_TOP - CONTENT_BOTTOM,
            },
            font_size: key.font_size,
            line_height: LINE_HEIGHT,
            paragraph_spacing: PARAGRAPH_SPACING,
            body_font: 0,
            heading_font: 1,
        };
        let fonts = Arc::new([
            Font {
                weight: key.weight,
                ..font(key.family.clone())
            },
            Font {
                weight: key.heading_weight,
                ..font(key.family.clone())
            },
        ]);
        let text_system = cx.text_system().clone();
        let epub = self.epub.clone();
        let known_images: Arc<HashSet<String>> = Arc::new(self.images.keys().cloned().collect());
        self.layout_key = Some(key);
        self._layout = cx.spawn(async move |this, cx| {
            for spine in order {
                let (epub, fonts, text_system, known_images) = (
                    epub.clone(),
                    fonts.clone(),
                    text_system.clone(),
                    known_images.clone(),
                );
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        lay_out(&epub, spine, &spec, &fonts, &text_system, &known_images)
                    })
                    .await;
                let accepted = this.update(cx, |reader, cx| {
                    reader.accept(generation, spine, result, cx);
                });
                if accepted.is_err() {
                    return;
                }
            }
        });
    }

    fn accept(
        &mut self,
        generation: usize,
        spine: usize,
        result: Result<ChapterLayout>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        let layout = result.unwrap_or_else(|error| {
            eprintln!("lectio: 第 {spine} 个 spine 项排版失败：{error:#}");
            ChapterLayout {
                pages: Vec::new(),
                images: Vec::new(),
            }
        });
        // 新一轮的第一章（读者所在的那章）到了才换掉旧结果，重排期间屏幕上不会空白。
        if self.shown_generation != generation {
            self.shown_generation = generation;
            self.chapters.iter_mut().for_each(|chapter| *chapter = None);
        }
        self.images.extend(layout.images);
        let mut pages = layout.pages;
        if pages.is_empty() {
            pages.push(Page {
                start: 0,
                end: 0,
                runs: Vec::new(),
                images: Vec::new(),
            });
        }
        if spine == self.anchor.spine_index {
            self.at = Position {
                spine,
                page: page_for(&pages, self.anchor.char_offset),
            };
        }
        self.chapters[spine] = Some(Arc::new(pages));
        cx.notify();
    }

    fn set_overlay(&mut self, overlay: Overlay) {
        if overlay == self.overlay {
            return;
        }
        self.overlay_from = self.overlay;
        self.overlay = overlay;
        self.overlay_changed = Instant::now();
    }

    /// 面板（目录、设置）滑动的这段时间里点背景不关面板：连点打开它的按钮时，
    /// 后一下会落在刚出现的背景上，把面板又关掉。
    fn sheet_sliding(&self) -> bool {
        self.overlay_changed.elapsed() < SHEET
    }

    /// 某一层（界面栏、菜单、目录、设置）此刻显现了多少，0 到 1，过渡期间按 ease-out 走完 `duration`。
    fn presence(&self, now: Instant, duration: Duration, visible: impl Fn(Overlay) -> bool) -> f32 {
        let t = (now.duration_since(self.overlay_changed).as_secs_f32() / duration.as_secs_f32())
            .min(1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        let from = if visible(self.overlay_from) { 1.0 } else { 0.0 };
        let to = if visible(self.overlay) { 1.0 } else { 0.0 };
        from + (to - from) * eased
    }

    fn turn_page(&mut self, forward: bool, velocity: f32) {
        self.turn.velocity = velocity;
        self.turn.settling = true;
        self.turn.last_frame = Instant::now();
        let Some(next) = self.step(self.at, forward) else {
            return;
        };
        self.go_to(next);
        self.turn.offset += if forward {
            self.page_width
        } else {
            -self.page_width
        };
        if self.overlay == Overlay::Chrome {
            self.set_overlay(Overlay::None);
        }
    }

    fn touch(&mut self, event: &TouchDragEvent, cx: &mut Context<Self>) {
        let now = Instant::now();
        let x = f32::from(event.position.x);
        match event.phase {
            TouchPhase::Started => {
                // 按下时不停住正在走的翻页：这次触摸成了点按或拖动，才让它落定（见 `tap` 和下面的 Moved）。
                self.turn.drag = Some(Drag {
                    start_x: f32::from(event.start_position.x),
                    start_y: f32::from(event.start_position.y),
                    moved: false,
                    samples: vec![(now, x)],
                });
            }
            TouchPhase::Moved => {
                let Some(drag) = self.turn.drag.as_mut() else {
                    return;
                };
                let dx = x - drag.start_x;
                let dy = f32::from(event.position.y) - drag.start_y;
                if !drag.moved {
                    if dx.hypot(dy) <= TOUCH_SLOP {
                        return;
                    }
                    // 和 Apple 图书一样，翻页途中开始的拖动先让上一页落定，再从这里拖：
                    // 残留的位移若带进来，松手时会被当成反方向的拖动。
                    drag.moved = true;
                    self.turn.offset = 0.0;
                    self.turn.velocity = 0.0;
                    self.turn.settling = false;
                }
                drag.samples.push((now, x));
                drag.samples
                    .retain(|(time, _)| now.duration_since(*time) < Duration::from_millis(100));
                let raw = dx;
                let open = if raw < 0.0 {
                    self.step(self.at, true).is_some()
                } else {
                    self.step(self.at, false).is_some()
                };
                // 书的两头没有下一页：像系统滚动视图一样越拉越紧。
                self.turn.offset = if open {
                    raw
                } else {
                    let width = self.page_width;
                    raw.signum() * (1.0 - 1.0 / (raw.abs() * 0.55 / width + 1.0)) * width
                };
            }
            TouchPhase::Ended => {
                let Some(drag) = self.turn.drag.take() else {
                    return;
                };
                if !drag.moved {
                    self.tap(drag.start_x);
                } else {
                    let velocity = match (drag.samples.first(), drag.samples.last()) {
                        (Some((t0, x0)), Some((t1, x1))) if t1 > t0 => {
                            (x1 - x0) / t1.duration_since(*t0).as_secs_f32()
                        }
                        _ => 0.0,
                    };
                    let offset = self.turn.offset;
                    let width = self.page_width;
                    if offset < 0.0 && (offset < -width * 0.25 || velocity < -300.0) {
                        self.turn_page(true, velocity);
                    } else if offset > 0.0 && (offset > width * 0.25 || velocity > 300.0) {
                        self.turn_page(false, velocity);
                    } else {
                        self.turn.velocity = velocity;
                        self.turn.settling = true;
                        self.turn.last_frame = now;
                    }
                }
            }
            TouchPhase::Cancelled => {
                self.turn.drag = None;
                self.turn.settling = true;
                self.turn.last_frame = now;
            }
        }
        cx.notify();
    }

    /// 点左三分之一翻回上一页，右三分之一翻到下一页，中间显示或收起界面栏。
    fn tap(&mut self, x: f32) {
        let third = self.page_width / 3.0;
        let forward = if x < third {
            false
        } else if x > 2.0 * third {
            true
        } else {
            let next = if self.overlay == Overlay::None {
                Overlay::Chrome
            } else {
                Overlay::None
            };
            self.set_overlay(next);
            return;
        };
        // 上一次翻页还在走就又点了一下：让它落定，新的一页从屏幕边上进来，每一下都翻一页。
        self.turn.offset = 0.0;
        self.turn_page(forward, 0.0);
    }

    /// 推进一帧回弹，返回是否还要继续出帧。手指按着但还没拖动时，回弹照走。
    fn advance_turn(&mut self, now: Instant) -> bool {
        if !self.turn.settling {
            return self.turn.drag.is_some();
        }
        let dt = now
            .duration_since(self.turn.last_frame)
            .as_secs_f32()
            .min(1.0 / 30.0);
        self.turn.last_frame = now;
        let state = TURN_SPRING.step(
            SpringState {
                position: self.turn.offset,
                velocity: self.turn.velocity,
            },
            0.0,
            dt,
        );
        if TURN_SPRING.is_settled(state, 0.0, 0.1) {
            self.turn.offset = 0.0;
            self.turn.velocity = 0.0;
            self.turn.settling = false;
            self.save_progress();
            return self.turn.drag.is_some();
        }
        self.turn.offset = state.position;
        self.turn.velocity = state.velocity;
        true
    }

    fn toggle_bookmark(&mut self) {
        let Some(page) = self.page(self.at) else {
            return;
        };
        let (start, end, spine) = (page.start, page.end.max(page.start + 1), self.at.spine);
        let on_page = |bookmark: &Bookmark| {
            bookmark.locator.spine_index == spine
                && (start..end).contains(&bookmark.locator.char_offset)
        };
        let removed: Vec<Bookmark> = self.bookmarks.iter().copied().filter(on_page).collect();
        self.bookmarks.retain(|bookmark| !on_page(bookmark));
        for bookmark in &removed {
            if let Err(error) = self
                .library
                .remove_bookmark(&self.book_id, bookmark.locator)
            {
                eprintln!("lectio: 书签没有删掉：{error:#}");
            }
        }
        let message = if removed.is_empty() {
            let bookmark = Bookmark {
                locator: Locator {
                    spine_index: spine,
                    char_offset: start,
                },
                created_at: unix_now(),
            };
            if let Err(error) = self.library.add_bookmark(&self.book_id, bookmark) {
                eprintln!("lectio: 书签没有存上：{error:#}");
            }
            self.bookmarks.push(bookmark);
            self.bookmarks.sort_by_key(|bookmark| bookmark.locator);
            "Bookmark: Added"
        } else {
            "Bookmark: Removed"
        };
        self.notice = Some((message.into(), Instant::now()));
    }

    fn is_bookmarked(&self) -> bool {
        let Some(page) = self.page(self.at) else {
            return false;
        };
        let end = page.end.max(page.start + 1);
        self.bookmarks.iter().any(|b| {
            b.locator.spine_index == self.at.spine
                && (page.start..end).contains(&b.locator.char_offset)
        })
    }

    fn page_view(
        &self,
        at: Position,
        dx: f32,
        folio_opacity: f32,
        height: f32,
    ) -> impl IntoElement + use<> {
        let theme = self.theme();
        let pages = self.pages(at.spine).cloned();
        let number = self.page_number(at);
        let images: Vec<_> = pages
            .as_ref()
            .and_then(|pages| pages.get(at.page))
            .map(|page| {
                page.images
                    .iter()
                    .filter_map(|image| Some((self.images.get(&image.href)?.clone(), image.rect)))
                    .collect()
            })
            .unwrap_or_default();
        let (text, muted) = (theme.text(), theme.muted());
        div()
            .absolute()
            .top_0()
            .left(px(dx))
            .w(px(self.page_width))
            .h(px(height))
            .children(images.into_iter().map(|(image, rect)| {
                img(image)
                    .absolute()
                    .left(px(rect.x))
                    .top(px(rect.y))
                    .w(px(rect.width))
                    .h(px(rect.height))
            }))
            .child(
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let Some(page) = pages.as_ref().and_then(|pages| pages.get(at.page)) else {
                            return;
                        };
                        for run in &page.runs {
                            let color = match run.ink {
                                Ink::Text => text,
                                Ink::Grey(level) => theme.grey(level),
                                Ink::Muted => muted,
                            };
                            for glyph in &run.glyphs {
                                let origin = bounds.origin + point(px(glyph.x), px(glyph.y));
                                window
                                    .paint_glyph(
                                        origin,
                                        FontId(run.font),
                                        GlyphId(glyph.id),
                                        px(run.size),
                                        color.into(),
                                    )
                                    .ok();
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .when(folio_opacity > 0.0, |page| {
                page.child(
                    centered_line(HEADER_Y, 14.0)
                        .text_color(muted)
                        .opacity(folio_opacity)
                        .child(self.title.clone()),
                )
                .children(number.map(|number| {
                    centered_line(FOLIO_Y, 14.0)
                        .text_color(muted)
                        .opacity(folio_opacity)
                        .child(number.to_string())
                }))
            })
    }

    /// 全屏的翻页手势层。只在按下时手指正落在它上面（没有被按钮、面板挡住）才接管这次触摸，
    /// 接管后 GPUI 不再把它识别成滚动或点按，点按由 `tap` 自己判断。
    fn gesture_layer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let reader = cx.entity();
        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
            move |_, hitbox: Hitbox, window, _| {
                window.on_mouse_event(move |event: &TouchDragEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    if event.phase == TouchPhase::Started {
                        if !hitbox.is_hovered_at(event.start_position, window) {
                            return;
                        }
                        window.prevent_default();
                    }
                    reader.update(cx, |reader, cx| reader.touch(event, cx));
                });
            },
        )
        .absolute()
        .size_full()
    }
}

impl Render for Reader {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let viewport = window.viewport_size();
        let (width, height) = (f32::from(viewport.width), f32::from(viewport.height));
        self.page_width = width;
        let theme = self.theme();
        let key = LayoutKey {
            width,
            height,
            font_size: FONT_SIZES[self.font_step],
            family: if theme.serif {
                self.serif_family.clone()
            } else {
                "PingFang SC".into()
            },
            weight: theme.weight,
            heading_weight: theme.heading_weight,
        };
        if self.layout_key.as_ref() != Some(&key) {
            self.relayout(key, cx);
        }

        let now = Instant::now();
        let turning = self.advance_turn(now);
        let fading = now.duration_since(self.overlay_changed) < SHEET;
        let noticing = self
            .notice
            .as_ref()
            .is_some_and(|(_, since)| now.duration_since(*since) < NOTICE + FADE)
            || self
                .font_changed
                .is_some_and(|since| now.duration_since(since) < NOTICE + FADE);
        let animating = turning || fading || noticing;
        if animating {
            window.request_animation_frame();
        }

        let chrome = self.presence(now, FADE, |o| o == Overlay::Chrome);
        let contents = self.presence(now, SHEET, |o| o == Overlay::Contents);
        let settings = self.presence(now, SHEET, |o| o == Overlay::Settings);

        #[cfg(target_os = "ios")]
        {
            crate::ios::set_animating(animating);
            crate::ios::set_status_bar(
                self.overlay == Overlay::None,
                if theme.dark {
                    gpui_ios::StatusBarContentStyle::Light
                } else {
                    gpui_ios::StatusBarContentStyle::Dark
                },
            );
            // 录屏第 52、72 秒：设置面板开着时右上角的书签还在。
            let bookmark = self.presence(now, FADE, |o| {
                matches!(o, Overlay::Chrome | Overlay::Settings)
            });
            crate::native::chrome(window, self.native_chrome(chrome, bookmark, width, height));
        }

        // 整设备像素对齐：页面停在小数位置时，所有字形都会按新的亚像素位置重新光栅化。
        let scale = window.scale_factor();
        let offset = (self.turn.offset * scale).round() / scale;
        let mut pages = vec![(self.at, offset)];
        if offset > 0.0
            && let Some(previous) = self.step(self.at, false)
        {
            pages.push((previous, offset - width));
        }
        if offset < 0.0
            && let Some(next) = self.step(self.at, true)
        {
            pages.push((next, offset + width));
        }
        let folio = 1.0 - chrome;

        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(theme.background())
            .children(
                pages
                    .into_iter()
                    .map(|(at, dx)| self.page_view(at, dx, folio, height)),
            )
            .child(self.gesture_layer(cx))
            .when(chrome > 0.0, |root| {
                root.child(self.render_chrome(chrome, now, height))
            })
            .when(contents > 0.0, |root| {
                root.child(self.render_contents(contents, width, height, cx))
            })
            .when(settings > 0.0, |root| {
                root.child(self.render_settings(settings, width, height, cx))
            })
    }
}

/// 以 `center_y` 为垂直中心、横向居中的一行字。
fn centered_line(center_y: f32, size: f32) -> gpui::Div {
    div()
        .absolute()
        .left_0()
        .right_0()
        .top(px(center_y - size))
        .h(px(size * 2.0))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(size))
}

fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

fn page_for(pages: &[Page], offset: usize) -> usize {
    pages
        .partition_point(|page| page.start <= offset)
        .saturating_sub(1)
}

/// 在后台线程读出一章、排版。每章用一个新的 `WindowTextSystem`：它的行缓存只能靠帧结束时清理，后台用完即丢。
fn lay_out(
    epub: &Mutex<Epub>,
    spine: usize,
    spec: &PageSpec,
    fonts: &[Font; 2],
    text_system: &Arc<TextSystem>,
    known_images: &HashSet<String>,
) -> Result<ChapterLayout> {
    let (blocks, images) = {
        let mut epub = epub.lock().map_err(|_| anyhow!("EPUB 锁已损坏"))?;
        let blocks = load_chapter(&mut epub, spine)?;
        let mut images = Vec::new();
        for block in &blocks {
            let BlockKind::Image { href, .. } = &block.kind else {
                continue;
            };
            if known_images.contains(href) {
                continue;
            }
            let bytes = epub.read(href)?;
            let extension = href
                .rsplit('.')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let format = match extension.as_str() {
                "png" => ImageFormat::Png,
                "gif" => ImageFormat::Gif,
                "webp" => ImageFormat::Webp,
                "svg" => ImageFormat::Svg,
                _ => ImageFormat::Jpeg,
            };
            images.push((href.clone(), Arc::new(Image::from_bytes(format, bytes))));
        }
        (blocks, images)
    };
    let shaper = WindowTextSystem::new(text_system.clone());
    let mut shape = |text: &str, font: usize, size: f32| {
        let run = TextRun {
            len: text.len(),
            font: fonts[font].clone(),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let layout = shaper.layout_line(text, px(size), &[run], None);
        Shaped {
            width: layout.width.into(),
            ascent: layout.ascent.into(),
            descent: layout.descent.into(),
            glyphs: layout
                .runs
                .iter()
                .flat_map(|run| {
                    run.glyphs.iter().map(|glyph| ShapedGlyph {
                        font: run.font_id.0,
                        id: glyph.id.0,
                        x: glyph.position.x.into(),
                        byte: glyph.index,
                    })
                })
                .collect(),
        }
    };
    let pages = layout_chapter(&blocks, spec, &mut shape);
    Ok(ChapterLayout { pages, images })
}
