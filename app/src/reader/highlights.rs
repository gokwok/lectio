use std::ops::Range;

use anyhow::Result;
use gpui::{Rgba, SharedString, rgb};
use lectio_core::epub::Epub;
use lectio_core::flow::{Block, load_chapter};
use lectio_core::library::{Highlight, HighlightStyle, Library};
use lectio_core::selection::Selection;
use lectio_core::typeset::{Page, Rect};

use super::{Fill, Paint, Reader};

pub(super) struct Annotation {
    pub saved: Highlight,
    pub text: SharedString,
}

pub(super) fn load_annotations(
    library: &Library,
    book_id: &str,
    epub: &mut Epub,
    previous: &[Annotation],
) -> Result<Vec<Annotation>> {
    let mut chapter = None;
    let mut blocks = Vec::<Block>::new();
    library
        .highlights(book_id)?
        .into_iter()
        .map(|saved| {
            let selection = saved.selection;
            let text = if let Ok(index) = previous
                .binary_search_by_key(&selection_key(selection), |item| {
                    selection_key(item.saved.selection)
                }) {
                previous[index].text.clone()
            } else {
                let spine = selection.spine_index();
                if chapter != Some(spine) {
                    blocks = load_chapter(epub, spine)?;
                    chapter = Some(spine);
                }
                selection.text(&blocks).into()
            };
            Ok(Annotation { saved, text })
        })
        .collect()
}

fn selection_key(selection: Selection) -> (usize, usize, usize) {
    let range = selection.range();
    (selection.spine_index(), range.start, range.end)
}

impl Reader {
    fn page_annotations<'a>(
        &'a self,
        spine: usize,
        page: &'a Page,
    ) -> impl DoubleEndedIterator<Item = &'a Annotation> {
        let first = self
            .highlights
            .partition_point(|item| item.saved.selection.spine_index() < spine);
        let last = self.highlights.partition_point(|item| {
            let selection = item.saved.selection;
            (selection.spine_index(), selection.range().start) < (spine, page.end)
        });
        self.highlights[first..last.max(first)]
            .iter()
            .filter(|item| item.saved.selection.range().end > page.start)
    }

    pub(super) fn paint_highlights(
        &self,
        spine: usize,
        page: &Page,
        text: &Range<usize>,
        paint: &mut Vec<Paint>,
    ) {
        let theme = self.theme();
        for item in self.page_annotations(spine, page) {
            let range = item.saved.selection.range();
            let visible = range.start.max(text.start)..range.end.min(text.end);
            if visible.is_empty() {
                continue;
            }
            let style = item.saved.style;
            let base = annotation_color(style, theme.dark);
            let color = if style == HighlightStyle::Underline {
                base
            } else {
                Rgba {
                    a: if theme.dark { 0.36 } else { 0.35 },
                    ..base
                }
            };
            let mut rects = highlight_rects(page, visible);
            let Some(first) = rects.next() else {
                continue;
            };
            for mut rect in std::iter::once(first).chain(rects) {
                if style == HighlightStyle::Underline {
                    rect.y += rect.height - 3.0;
                    rect.height = 2.0;
                }
                paint.push(Paint::Quad {
                    rect,
                    radius: if style == HighlightStyle::Underline {
                        1.0
                    } else {
                        3.0
                    },
                    fill: Fill::Solid(color),
                    border: None,
                });
            }
            if item.saved.note.is_some() && page.start <= range.start && text.contains(&range.start)
            {
                let badge = self.note_marker(first);
                for (rect, color, radius) in [
                    (badge, base, 3.0),
                    (
                        Rect {
                            x: badge.x + 3.0,
                            y: badge.y + 3.0,
                            width: 6.0,
                            height: 1.0,
                        },
                        theme.background(),
                        0.5,
                    ),
                    (
                        Rect {
                            x: badge.x + 3.0,
                            y: badge.y + 6.0,
                            width: 4.0,
                            height: 1.0,
                        },
                        theme.background(),
                        0.5,
                    ),
                ] {
                    paint.push(Paint::Quad {
                        rect,
                        radius,
                        fill: Fill::Solid(color),
                        border: None,
                    });
                }
            }
        }
    }

    fn note_marker(&self, first: Rect) -> Rect {
        Rect {
            x: self.page_width - 15.0,
            y: first.y + (first.height - 11.0) / 2.0,
            width: 12.0,
            height: 11.0,
        }
    }
}

fn highlight_rects(page: &Page, range: Range<usize>) -> impl Iterator<Item = Rect> {
    page.rects(range.start, range.end)
        .into_iter()
        .filter(|rect| rect.width > 0.0)
        .map(|rect| Rect {
            x: rect.x - 1.0,
            y: rect.y,
            width: rect.width + 2.0,
            height: rect.height,
        })
}

fn annotation_color(style: HighlightStyle, dark: bool) -> Rgba {
    // GPUI 和卷页缓存共用 HIG 的 sRGB 值。
    rgb(match (style, dark) {
        (HighlightStyle::Yellow, false) => 0xffcc00,
        (HighlightStyle::Yellow, true) => 0xffd600,
        (HighlightStyle::Green, false) => 0x34c759,
        (HighlightStyle::Green, true) => 0x30d158,
        (HighlightStyle::Blue, false) => 0x0088ff,
        (HighlightStyle::Blue, true) => 0x0091ff,
        (HighlightStyle::Pink, false) => 0xff2d55,
        (HighlightStyle::Pink, true) => 0xff375f,
        (HighlightStyle::Purple, false) => 0xcb30e0,
        (HighlightStyle::Purple, true) => 0xdb34f2,
        (HighlightStyle::Underline, false) => 0xff383c,
        (HighlightStyle::Underline, true) => 0xff4245,
    })
}

#[cfg(target_os = "ios")]
mod actions {
    use anyhow::{Context as _, Result, anyhow, ensure};
    use gpui::Context;
    use lectio_core::flow::load_chapter;
    use lectio_core::selection::Selection;

    use crate::native;

    use super::{Highlight, HighlightStyle, Page, Reader, Rect, highlight_rects, load_annotations};
    use crate::reader::{CONTENT_BOTTOM, CONTENT_TOP, Overlay, SCROLL_FADE, extent, unix_now};

    #[derive(Clone, Copy, Debug)]
    #[cfg_attr(not(debug_assertions), allow(dead_code, reason = "选区菜单接入后调用"))]
    pub enum SelectionAction {
        Highlight,
        AddNote,
        LookUp,
        Search,
        Copy,
        Share,
        Speak,
    }

    impl Reader {
        fn highlight_page_at(&self, y: f32) -> Option<(usize, &Page, f32)> {
            if !self.scrolling {
                return Some((self.at.spine, self.page(self.at)?, 0.0));
            }
            if !(CONTENT_TOP - SCROLL_FADE..self.page_height - CONTENT_BOTTOM + SCROLL_FADE)
                .contains(&y)
            {
                return None;
            }
            self.scroll_pages().into_iter().find_map(|(at, origin)| {
                let page = self.page(at)?;
                (origin..origin + extent(page))
                    .contains(&y)
                    .then_some((at.spine, page, origin))
            })
        }

        // 与长按钩子一样，x 与 y 是窗口逻辑点。
        pub fn highlight_at(&self, x: f32, y: f32) -> Option<Selection> {
            let (spine, page, origin) = self.highlight_page_at(y)?;
            let y = y - origin;
            let contains = |rect: Rect| {
                (rect.x..=rect.x + rect.width).contains(&x)
                    && (rect.y..=rect.y + rect.height).contains(&y)
            };
            self.page_annotations(spine, page).rev().find_map(|item| {
                let selection = item.saved.selection;
                let mut rects = highlight_rects(page, selection.range());
                let first = rects.next()?;
                let note = item.saved.note.is_some() && page.start <= selection.range().start;
                (contains(first)
                    || (note && contains(self.note_marker(first)))
                    || rects.any(contains))
                .then_some(selection)
            })
        }

        #[cfg_attr(not(debug_assertions), allow(dead_code, reason = "选区交互接入后调用"))]
        pub fn open_highlight_actions(&self, x: f32, y: f32) -> bool {
            let Some(selection) = self.highlight_at(x, y) else {
                return false;
            };
            let Some(item) = self
                .highlights
                .iter()
                .find(|item| item.saved.selection == selection)
            else {
                return false;
            };
            let Some((_, page, origin)) = self.highlight_page_at(y) else {
                return false;
            };
            let Some(mut rect) = highlight_rects(page, selection.range()).min_by(|a, b| {
                (a.y + origin + a.height / 2.0 - y)
                    .abs()
                    .total_cmp(&(b.y + origin + b.height / 2.0 - y).abs())
            }) else {
                return false;
            };
            rect.y += origin;
            native::highlights::open_palette(&item.saved, rect)
        }

        pub fn selection_action(
            &mut self,
            action: SelectionAction,
            selection: Selection,
            cx: &mut Context<Self>,
        ) -> Result<()> {
            if matches!(action, SelectionAction::Speak) && native::highlights::stop_speaking() {
                return Ok(());
            }
            ensure!(
                selection.spine_index() < self.chapters.len(),
                "选区的章节不存在"
            );
            let (text, author, language) = {
                let mut epub = self.epub.lock().map_err(|_| anyhow!("打不开电子书"))?;
                let text = match self
                    .highlights
                    .iter()
                    .find(|item| item.saved.selection == selection)
                {
                    Some(item) => item.text.to_string(),
                    None => {
                        let blocks = load_chapter(&mut epub, selection.spine_index())?;
                        ensure!(
                            blocks.last().is_some_and(|block| {
                                selection.range().end <= block.offset + block.char_len()
                            }),
                            "选区超出章节"
                        );
                        selection.text(&blocks)
                    }
                };
                (text, epub.author.clone(), epub.language.clone())
            };
            ensure!(!text.trim().is_empty(), "没有选中文字");
            match action {
                SelectionAction::Highlight | SelectionAction::AddNote => {
                    self.library.add_highlight(
                        &self.book_id,
                        &Highlight {
                            selection,
                            style: HighlightStyle::Yellow,
                            note: None,
                            created_at: unix_now(),
                        },
                    )?;
                    self.reload_highlights()?;
                    if matches!(action, SelectionAction::AddNote) {
                        let item = self
                            .highlights
                            .iter()
                            .find(|item| item.saved.selection == selection)
                            .context("找不到刚保存的高亮")?;
                        native::highlights::open_note(&item.saved, &item.text, self.theme().dark);
                        self.set_overlay(Overlay::Note);
                    }
                }
                SelectionAction::LookUp => native::highlights::look_up(&text),
                SelectionAction::Search => {
                    self.search(text.into(), cx);
                    native::open_search(self.native_search());
                    self.set_overlay(Overlay::Search);
                }
                SelectionAction::Copy | SelectionAction::Share => {
                    let author = author.map(|name| format!("\n{name}")).unwrap_or_default();
                    let excerpt = format!(
                        "“{text}”\n\nExcerpt From\n{}{author}\nThis material may be protected by copyright.",
                        self.title
                    );
                    if matches!(action, SelectionAction::Copy) {
                        native::highlights::copy(&excerpt);
                    } else {
                        native::share(&excerpt);
                    }
                }
                SelectionAction::Speak => native::highlights::speak(&text, language.as_deref()),
            }
            cx.notify();
            Ok(())
        }

        pub(in crate::reader) fn reload_highlights(&mut self) -> Result<()> {
            let mut epub = self.epub.lock().map_err(|_| anyhow!("打不开电子书"))?;
            self.highlights =
                load_annotations(&self.library, &self.book_id, &mut epub, &self.highlights)?;
            Ok(())
        }
    }
}

#[cfg(target_os = "ios")]
pub use actions::SelectionAction;

#[cfg(all(target_os = "ios", debug_assertions))]
mod debug {
    use std::time::Duration;

    use gpui::Context;
    use lectio_core::selection::Selection;

    use super::{Reader, SelectionAction, highlight_rects};

    pub(in crate::reader) struct DebugSelection {
        pub selection: Selection,
        action: DebugAction,
    }

    enum DebugAction {
        Selection(SelectionAction),
        Palette,
        SpeakToggle,
    }

    impl DebugSelection {
        pub fn from_env() -> Option<Self> {
            let value = std::env::var("LECTIO_DEBUG_SELECT").ok()?;
            let [spine, start, end] = value.split(':').collect::<Vec<_>>().try_into().ok()?;
            let selection =
                Selection::new(spine.parse().ok()?, start.parse().ok()?..end.parse().ok()?)?;
            let action = match std::env::var("LECTIO_DEBUG_ACTION").as_deref() {
                Ok("highlight") | Err(_) => DebugAction::Selection(SelectionAction::Highlight),
                Ok("note") => DebugAction::Selection(SelectionAction::AddNote),
                Ok("lookup") => DebugAction::Selection(SelectionAction::LookUp),
                Ok("search") => DebugAction::Selection(SelectionAction::Search),
                Ok("copy") => DebugAction::Selection(SelectionAction::Copy),
                Ok("share") => DebugAction::Selection(SelectionAction::Share),
                Ok("speak") => DebugAction::Selection(SelectionAction::Speak),
                Ok("speak-toggle") => DebugAction::SpeakToggle,
                Ok("palette") => DebugAction::Palette,
                Ok(action) => {
                    eprintln!("lectio: 未知的 LECTIO_DEBUG_ACTION：{action}");
                    return None;
                }
            };
            Some(Self { selection, action })
        }
    }

    impl Reader {
        pub(in crate::reader) fn drive_debug_selection(&mut self, cx: &mut Context<Self>) {
            if self.page(self.at).is_none() {
                return;
            }
            let Some(debug) = self.debug_selection.take() else {
                return;
            };
            let selection = debug.selection;
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(350))
                    .await;
                let _ = this.update(cx, |reader, cx| {
                    let action = match debug.action {
                        DebugAction::Selection(action) => action,
                        DebugAction::SpeakToggle => SelectionAction::Speak,
                        DebugAction::Palette => {
                            if let Some(rect) = reader
                                .page(reader.at)
                                .and_then(|page| highlight_rects(page, selection.range()).next())
                            {
                                let origin = if reader.scrolling {
                                    crate::reader::CONTENT_TOP - reader.scroll.y
                                } else {
                                    0.0
                                };
                                let opened = reader.open_highlight_actions(
                                    rect.x + rect.width * 0.5,
                                    origin + rect.y + rect.height * 0.5,
                                );
                                eprintln!("lectio: debug highlight hit = {opened}");
                            }
                            return;
                        }
                    };
                    if let Err(error) = reader.selection_action(action, selection, cx) {
                        eprintln!("lectio: debug selection failed: {error:#}");
                    }
                });
                if matches!(debug.action, DebugAction::SpeakToggle) {
                    cx.background_executor()
                        .timer(Duration::from_millis(650))
                        .await;
                    let _ = this.update(cx, |reader, cx| {
                        if let Err(error) =
                            reader.selection_action(SelectionAction::Speak, selection, cx)
                        {
                            eprintln!("lectio: debug speak toggle failed: {error:#}");
                        }
                    });
                }
            })
            .detach();
        }
    }
}

#[cfg(all(target_os = "ios", debug_assertions))]
pub(super) use debug::DebugSelection;
