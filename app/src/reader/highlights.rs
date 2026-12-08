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

    fn page_clips<'a>(
        &'a self,
        spine: usize,
        page: &'a Page,
    ) -> impl Iterator<Item = Selection> + 'a {
        self.clips.iter().copied().filter(move |clip| {
            let range = clip.range();
            clip.spine_index() == spine && range.start < page.end && range.end > page.start
        })
    }

    /// 配过音的文字：平时下面一道淡淡的字色细线，开头那一行的左页边一个小声波，点了就放（quiet.md 的配音也是这样）。
    /// 正在放的那段整段铺一层更淡的字色，念到的那一句由 `paint_following` 再深一档。
    pub(super) fn paint_clips(
        &self,
        spine: usize,
        page: &Page,
        text: &Range<usize>,
        paint: &mut Vec<Paint>,
    ) {
        let theme = self.theme();
        #[cfg(target_os = "ios")]
        let playing = self.dubbing.as_ref().map(|dubbing| dubbing.selection);
        #[cfg(not(target_os = "ios"))]
        let playing: Option<Selection> = None;
        let ink = |alpha: f32| Rgba {
            a: alpha,
            ..theme.text()
        };
        for clip in self.page_clips(spine, page) {
            let range = clip.range();
            let visible = range.start.max(text.start)..range.end.min(text.end);
            if visible.is_empty() {
                continue;
            }
            let wash = playing == Some(clip);
            let mut rects = highlight_rects(page, visible).peekable();
            let first = rects.peek().copied();
            for mut rect in rects {
                if !wash {
                    rect.y += rect.height - 1.5;
                    rect.height = 1.0;
                }
                paint.push(Paint::Quad {
                    rect,
                    radius: if wash { 3.0 } else { 0.5 },
                    fill: Fill::Solid(ink(match (wash, theme.dark) {
                        (true, false) => 0.05,
                        (true, true) => 0.08,
                        (false, false) => 0.28,
                        (false, true) => 0.36,
                    })),
                    border: None,
                });
            }
            if let Some(first) = first
                && page.start <= range.start
                && text.contains(&range.start)
            {
                let marker = clip_marker(first);
                for (offset, height) in [(1.0, 5.0), (5.0, 9.0), (9.0, 5.0)] {
                    paint.push(Paint::Quad {
                        rect: Rect {
                            x: marker.x + offset,
                            y: marker.y + (marker.height - height) / 2.0,
                            width: 2.0,
                            height,
                        },
                        radius: 1.0,
                        fill: Fill::Solid(ink(if theme.dark { 0.6 } else { 0.5 })),
                        border: None,
                    });
                }
            }
        }
    }

    /// 配音念到的那一句铺一层淡淡的字色：每个主题里都不抢高亮的颜色。
    pub(super) fn paint_following(
        &self,
        spine: usize,
        page: &Page,
        text: &Range<usize>,
        paint: &mut Vec<Paint>,
    ) {
        let Some((following, range)) = &self.following else {
            return;
        };
        if *following != spine {
            return;
        }
        let theme = self.theme();
        let color = Rgba {
            a: if theme.dark { 0.16 } else { 0.1 },
            ..theme.text()
        };
        let visible =
            range.start.max(text.start).max(page.start)..range.end.min(text.end).min(page.end);
        if visible.is_empty() {
            return;
        }
        for rect in highlight_rects(page, visible) {
            paint.push(Paint::Quad {
                rect,
                radius: 3.0,
                fill: Fill::Solid(color),
                border: None,
            });
        }
    }

    fn note_marker(&self, first: Rect) -> Rect {
        Rect {
            x: self.leaf_width() - 15.0,
            y: first.y + (first.height - 11.0) / 2.0,
            width: 12.0,
            height: 11.0,
        }
    }
}

/// 左页边上的小声波，和右页边的笔记标记对称。
fn clip_marker(first: Rect) -> Rect {
    Rect {
        x: 3.0,
        y: first.y + (first.height - 11.0) / 2.0,
        width: 12.0,
        height: 11.0,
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
    use std::time::Duration;

    use anyhow::{Context as _, Result, anyhow, ensure};
    use gpui::{Context, Task};
    use lectio_core::dubbing::{self, Clip};
    use lectio_core::flow::load_chapter;
    use lectio_core::library::Library;
    use lectio_core::selection::Selection;

    use crate::native;

    use super::{
        Highlight, HighlightStyle, Page, Reader, Rect, clip_marker, highlight_rects,
        load_annotations,
    };
    use crate::reader::{CONTENT_BOTTOM, CONTENT_TOP, Overlay, SCROLL_FADE, extent, unix_now};

    #[derive(Clone, Copy, Debug)]
    pub enum SelectionAction {
        Highlight,
        AddNote,
        LookUp,
        Translate,
        Search,
        Copy,
        Share,
        Dub,
    }

    /// 播放条上的那段配音。换一段、关掉播放条时整个换掉：`task` 跟着丢掉，没做完的生成结果不再用。
    pub struct Dubbing {
        pub selection: Selection,
        _task: Task<()>,
    }

    impl Reader {
        fn highlight_page_at(&self, x: f32, y: f32) -> Option<(usize, &Page, f32, f32)> {
            if !self.scrolling {
                let (at, dx) = self.leaf_at_x(x)?;
                return Some((at.spine, self.page(at)?, dx, 0.0));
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
                    .then_some((at.spine, page, 0.0, origin))
            })
        }

        // 与长按钩子一样，x 与 y 是窗口逻辑点。
        pub fn highlight_at(&self, x: f32, y: f32) -> Option<Selection> {
            let (spine, page, dx, dy) = self.highlight_page_at(x, y)?;
            let (x, y) = (x - dx, y - dy);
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

        /// 点在配过音的文字或它的小声波上：放这段；正在放的就暂停或接着放。
        pub fn play_clip_at(&mut self, x: f32, y: f32, cx: &mut Context<Self>) -> bool {
            let Some((spine, page, dx, dy)) = self.highlight_page_at(x, y) else {
                return false;
            };
            let (x, y) = (x - dx, y - dy);
            let contains = |rect: Rect| {
                (rect.x..=rect.x + rect.width).contains(&x)
                    && (rect.y - 4.0..=rect.y + rect.height + 4.0).contains(&y)
            };
            let Some(clip) = self.page_clips(spine, page).find(|clip| {
                let mut rects = highlight_rects(page, clip.range());
                let Some(first) = rects.next() else {
                    return false;
                };
                let starts_here = page.start <= clip.range().start;
                contains(first)
                    || (starts_here && contains(clip_marker(first)))
                    || rects.any(contains)
            }) else {
                return false;
            };
            if self
                .dubbing
                .as_ref()
                .is_some_and(|dubbing| dubbing.selection == clip)
            {
                crate::dubbing::toggle_playback();
            } else if let Err(error) = self.dub(clip, None, cx) {
                eprintln!("lectio: 配音放不了：{error:#}");
            }
            cx.notify();
            true
        }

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
            let Some((_, page, dx, origin)) = self.highlight_page_at(x, y) else {
                return false;
            };
            let Some(mut rect) = highlight_rects(page, selection.range()).min_by(|a, b| {
                (a.y + origin + a.height / 2.0 - y)
                    .abs()
                    .total_cmp(&(b.y + origin + b.height / 2.0 - y).abs())
            }) else {
                return false;
            };
            rect.x += dx;
            rect.y += origin;
            native::highlights::open_palette(&item.saved, rect)
        }

        pub fn selection_action(
            &mut self,
            action: SelectionAction,
            selection: Selection,
            cx: &mut Context<Self>,
        ) -> Result<()> {
            ensure!(
                selection.spine_index() < self.chapters.len(),
                "选区的章节不存在"
            );
            let (text, author) = {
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
                (text, epub.author.clone())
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
                SelectionAction::Translate => native::selection::translate(&text),
                SelectionAction::Search => {
                    self.search(text.into(), cx);
                    native::open_search(self.native_search());
                    self.set_overlay(Overlay::Search);
                }
                SelectionAction::Copy | SelectionAction::Share => {
                    let key = if author.is_some() {
                        "“{0}”\n\nExcerpt From\n{1}\n{2}\nThis material may be protected by copyright."
                    } else {
                        "“{0}”\n\nExcerpt From\n{1}\nThis material may be protected by copyright."
                    };
                    let excerpt: String = crate::localization::tr(key)
                        .split_inclusive('}')
                        .flat_map(|part| match part.rsplit_once('{') {
                            Some((prefix, "0}")) => [prefix, &text],
                            Some((prefix, "1}")) => [prefix, &self.title],
                            Some((prefix, "2}")) => [prefix, author.as_deref().unwrap_or("")],
                            _ => [part, ""],
                        })
                        .collect();
                    if matches!(action, SelectionAction::Copy) {
                        native::highlights::copy(&excerpt);
                    } else {
                        native::share(&excerpt);
                    }
                }
                SelectionAction::Dub => self.dub(selection, None, cx)?,
            }
            cx.notify();
            Ok(())
        }

        /// 配过音的选区直接放；没配过的在后台生成。情景配音先让文本模型写台本，普通配音照原文念。
        /// `redo` 是重新生成时要的方式（`true` 情景配音）；`None` 时按设置里的默认方式。
        fn dub(
            &mut self,
            selection: Selection,
            redo: Option<bool>,
            cx: &mut Context<Self>,
        ) -> Result<()> {
            self.end_listening();
            self.following = None;
            if redo.is_none()
                && let Some(clip) = self.library.clip_covering(&self.book_id, selection)?
            {
                if self.library.clip_audio(&clip.id).exists() {
                    self.play_clip(clip, cx);
                    return Ok(());
                }
                // 音频没了（比如被清理掉）：这条记录放不出来，删掉重新生成。
                self.library.remove_clip(&self.book_id, clip.selection)?;
                self.reload_clips();
            }
            let settings = self.library.dubbing_settings()?;
            let scene_ready = crate::dubbing::scene_ready(&settings);
            let (Some(key), Some(voice_id)) = (crate::dubbing::voice_key(), settings.voice_id)
            else {
                crate::dubbing::needs_setup(crate::dubbing::Pages {
                    library: self.library_path.clone(),
                    background: cx.background_executor().clone(),
                    foreground: cx.foreground_executor().clone(),
                    changed: std::rc::Rc::new(|| {}),
                });
                return Ok(());
            };
            let scene = redo.unwrap_or(settings.scene);
            if redo == Some(true) && !scene_ready {
                crate::dubbing::needs_text_model();
                return Ok(());
            }
            let voice_name = settings.voice_name.unwrap_or_else(|| voice_id.clone());
            let model = settings.voice_model;
            let writer = match (scene, settings.text_base, settings.text_model) {
                (true, Some(base), Some(text_model)) if dubbing::performs_tags(&model) => {
                    crate::dubbing::text_key(&base).map(|text_key| (base, text_key, text_model))
                }
                _ => None,
            };
            let (passage, before, after) = {
                let mut epub = self.epub.lock().map_err(|_| anyhow!("打不开电子书"))?;
                let blocks = load_chapter(&mut epub, selection.spine_index())?;
                let (before, after) = dubbing::surroundings(selection, &blocks);
                (dubbing::passage(selection, &blocks), before, after)
            };
            ensure!(!passage.sentences.is_empty(), "选区里没有可以念的字");
            crate::dubbing::show_progress(
                &voice_name,
                writer.is_some(),
                if writer.is_some() {
                    crate::dubbing::Stage::Script
                } else {
                    crate::dubbing::Stage::Voice
                },
            );
            let id = Library::new_clip_id();
            let audio = self.library.clip_audio(&id);
            let title = self.title.to_string();
            let task = cx.spawn(async move |this, cx| {
                let background = cx.background_executor().clone();
                let script = match writer {
                    Some((base, text_key, text_model)) => {
                        let user =
                            dubbing::script_request(&passage, &title, &voice_name, &before, &after);
                        let lines_for = passage.clone();
                        let written = background
                            .spawn(async move {
                                dubbing::write_script(
                                    &base,
                                    &text_key,
                                    &text_model,
                                    &user,
                                    Duration::from_secs(120),
                                )
                                .and_then(|reply| dubbing::script_lines(&reply, &lines_for))
                            })
                            .await;
                        // 台本写不出来就照原文念：配音照样有，只是少了语气标签。
                        #[cfg(debug_assertions)]
                        if let Err(failure) = &written {
                            eprintln!("lectio: 台本没写成，照原文念：{failure}");
                        }
                        written.ok()
                    }
                    None => None,
                };
                let scene = script.is_some();
                let script = script.unwrap_or_else(|| {
                    passage
                        .sentences
                        .iter()
                        .map(|range| passage.text[range.clone()].to_owned())
                        .collect()
                });
                let spoken = dubbing::join(&passage, &script);
                let progress_name = voice_name.clone();
                let _ = this.update(cx, |_, _| {
                    crate::dubbing::show_progress(
                        &progress_name,
                        scene,
                        crate::dubbing::Stage::Voice,
                    );
                });
                let request = (spoken.clone(), model.clone());
                let speech = background
                    .spawn(async move {
                        let (spoken, model) = request;
                        dubbing::speak(&key, &voice_id, &model, &spoken)
                            .map(|speech| (speech, voice_id, model))
                    })
                    .await;
                let _ = this.update(cx, |reader, cx| {
                    // 音频在这里才写：播放条上点了 ✕ 的生成走不到这一步，不会留下没人指着的 mp3。
                    let saved = speech.map_err(Some).and_then(|speech| {
                        dubbing::save_audio(&audio, &speech.0.audio)
                            .map(|()| speech)
                            .map_err(|_| None)
                    });
                    let (speech, voice_id, model) = match saved {
                        Ok(done) => done,
                        Err(failure) => {
                            reader.dubbing = None;
                            crate::dubbing::fail(failure.as_ref());
                            cx.notify();
                            return;
                        }
                    };
                    let clip = Clip {
                        id,
                        selection,
                        voice_id,
                        voice_name,
                        model,
                        text: passage.text,
                        script,
                        spoken,
                        starts: speech.starts,
                        length: speech.length,
                        anchors: passage.anchors,
                        scene,
                        created_at: unix_now(),
                    };
                    if let Err(error) = reader.library.save_clip(&reader.book_id, &clip) {
                        eprintln!("lectio: 保存配音失败：{error:#}");
                    }
                    reader.reload_clips();
                    reader.play_clip(clip, cx);
                });
            });
            self.dubbing = Some(Dubbing {
                selection,
                _task: task,
            });
            Ok(())
        }

        fn play_clip(&mut self, clip: Clip, cx: &mut Context<Self>) {
            let selection = clip.selection;
            if !crate::dubbing::play(
                &clip.voice_name,
                clip.scene,
                &self.library.clip_audio(&clip.id),
            ) {
                self.dubbing = None;
                return;
            }
            // 每 0.1 秒看一眼放到哪了，换了一句才重画；播放条关掉就停。
            let task = cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(100))
                        .await;
                    let open = this
                        .update(cx, |reader, cx| {
                            let following = match crate::dubbing::tick() {
                                crate::dubbing::Tick::Closed => {
                                    reader.dubbing = None;
                                    reader.following = None;
                                    cx.notify();
                                    return false;
                                }
                                crate::dubbing::Tick::Idle => None,
                                crate::dubbing::Tick::At(seconds) => clip
                                    .sentence_at(seconds)
                                    .map(|range| (selection.spine_index(), range)),
                            };
                            if reader.following != following {
                                reader.following = following;
                                cx.notify();
                            }
                            true
                        })
                        .unwrap_or(false);
                    if !open {
                        return;
                    }
                }
            });
            self.dubbing = Some(Dubbing {
                selection,
                _task: task,
            });
        }

        pub(in crate::reader) fn dubbing_command(
            &mut self,
            command: crate::dubbing::Command,
            cx: &mut Context<Self>,
        ) {
            self.following = None;
            let Some(selection) = self.dubbing.take().map(|dubbing| dubbing.selection) else {
                crate::dubbing::close();
                return;
            };
            crate::dubbing::close();
            let result = match command {
                crate::dubbing::Command::Close => Ok(()),
                crate::dubbing::Command::Regenerate(scene) => self.dub(selection, Some(scene), cx),
                crate::dubbing::Command::Delete => {
                    let removed = self.library.remove_clip(&self.book_id, selection);
                    self.reload_clips();
                    removed
                }
            };
            if let Err(error) = result {
                eprintln!("lectio: 配音操作失败：{error:#}");
            }
        }

        fn reload_clips(&mut self) {
            match self.library.clip_selections(&self.book_id) {
                Ok(clips) => self.clips = clips,
                Err(error) => eprintln!("lectio: 读不出配音：{error:#}"),
            }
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
pub use actions::{Dubbing, SelectionAction};
