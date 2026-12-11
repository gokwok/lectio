use std::time::Instant;

use gpui::{
    Bounds, Context, FontWeight, IntoElement, Pixels, Rgba, SharedString, TouchDragEvent,
    TouchPhase, bounds, div, point, prelude::*, px, rgb, size,
};

#[cfg(target_os = "ios")]
use crate::localization::tr;
use crate::localization::tr_numbers;
use lectio_core::flow::Locator;
#[cfg(target_os = "ios")]
use lectio_core::typeset::{Page, PageImage};

#[cfg(target_os = "ios")]
use super::{CONTENT_BOTTOM, CONTENT_TOP, FONT_SIZES, Guide, Overlay, Position, SCROLL_FADE};
use super::{FADE, HEADER_Y, NOTICE, Reader, centered_line};
#[cfg(target_os = "ios")]
use crate::native::{self, ZoomPage};

// 量自 t010：按钮直径 44pt，圆心离屏幕边 42pt；“…”按钮直径 48pt，圆心在 (387.5, 903.5)；
// 进度条从 x=122 到 317，粗 7pt，中心 y=896.5；“5 of 702”中心 y=916。
const BUTTON: f32 = 44.0;
const BUTTON_CENTER_X: f32 = 42.0;
pub(super) const HEADER_INSET: f32 = BUTTON_CENTER_X + BUTTON / 2.0 + 16.0;
#[cfg(target_os = "ios")]
const MORE_BUTTON: f32 = 48.0;
#[cfg(target_os = "ios")]
const MORE_CENTER: (f32, f32) = (387.5, 903.5);
const PROGRESS_Y: f32 = 896.5;
const PROGRESS_HEIGHT: f32 = 7.0;
const POSITION_Y: f32 = 916.0;

#[cfg(target_os = "ios")]
impl Reader {
    fn can_zoom_image(&self) -> bool {
        self.layout_key.is_some()
            && self.shown_generation == self.generation
            && !self.overlay.is_sheet()
            && self.scrub_page.is_none()
            && !self.curl_in_flight()
            && self.turn.offset == 0.0
    }

    fn zoom_image(page: &Page) -> Option<&PageImage> {
        let [image] = page.images.as_slice() else {
            return None;
        };
        (page.image_only
            && !image
                .href
                .rsplit_once('.')
                .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("svg")))
        .then_some(image)
    }

    pub(super) fn zoom_image_at(&mut self, x: f32, y: f32) -> bool {
        if !self.can_zoom_image()
            || (self.scrolling
                && !(CONTENT_TOP - SCROLL_FADE..self.page_height - CONTENT_BOTTOM + SCROLL_FADE)
                    .contains(&y))
        {
            return false;
        }
        let at = self.visible_pages().into_iter().find_map(|(at, dx, dy)| {
            let image = Self::zoom_image(self.page(at)?)?;
            self.page_images.get(&image.href)?;
            let rect = image.rect;
            ((rect.x + dx..rect.x + dx + rect.width).contains(&x)
                && (rect.y + dy..rect.y + dy + rect.height).contains(&y))
            .then_some(at)
        });
        let Some(at) = at else {
            return false;
        };
        if self.scrolling || !self.comic_page() {
            return self.open_image_zoom(at);
        }
        self.zoom_comic_at(gpui::point(x, y));
        true
    }

    fn zoom_pages(&self) -> [Option<ZoomPage>; 2] {
        if self.overlay != Overlay::Chrome || !self.can_zoom_image() {
            return [None, None];
        }
        let candidate = |at: Position| {
            let page = self.page(at)?;
            let image = Self::zoom_image(page)?;
            if self.page_images.finished(&image.href) && self.page_images.get(&image.href).is_none()
            {
                return None;
            }
            let locator = Locator {
                spine_index: at.spine,
                char_offset: page.start,
            };
            Some((locator, page.end, image.rect))
        };
        if self.scrolling {
            let anchor = self.anchor;
            let top = CONTENT_TOP;
            let bottom = self.page_height - CONTENT_BOTTOM;
            let target = self
                .scroll_pages()
                .into_iter()
                .filter_map(|(at, dy)| {
                    let (locator, end, rect) = candidate(at)?;
                    let visible = (dy + rect.y + rect.height).min(bottom) - (dy + rect.y).max(top);
                    let anchored = locator.spine_index == anchor.spine_index
                        && (locator.char_offset..end).contains(&anchor.char_offset);
                    (visible > 0.0).then_some((locator, anchored, visible))
                })
                .max_by(|a, b| a.1.cmp(&b.1).then_with(|| a.2.total_cmp(&b.2)));
            return [target.map(|(locator, _, _)| ZoomPage::Epub(locator)), None];
        }
        let mut leaves = self.leaves(self.at);
        let left = leaves
            .next()
            .and_then(|(at, _)| candidate(at).map(|(locator, _, _)| locator));
        let Some((right, _)) = leaves.next() else {
            return [left.map(ZoomPage::Epub), None];
        };
        [
            left.map(ZoomPage::LeftEpub),
            candidate(right).map(|(locator, _, _)| ZoomPage::RightEpub(locator)),
        ]
    }

    fn open_image_zoom(&mut self, at: Position) -> bool {
        let Some(image) = self.page(at).and_then(Self::zoom_image) else {
            return false;
        };
        let href = image.href.clone();
        let epub = self.epub.clone();
        if !native::page_zoom::open_image(move || epub.lock().ok()?.read(&href).ok()) {
            return false;
        }
        self.scroll.velocity = 0.0;
        self.turn.drag = None;
        self.clear_queued_curls();
        true
    }
}

impl Reader {
    fn progress_track(&self) -> (f32, f32) {
        let width = (self.page_width - 245.4).clamp(100.0, 360.0);
        (
            (self.page_width - width) / 2.0,
            (self.page_width + width) / 2.0,
        )
    }

    fn scrub_bounds(&self) -> Option<Bounds<Pixels>> {
        if self.overlay != super::Overlay::Chrome || self.shown_generation != self.generation {
            return None;
        }
        let total = self.total_pages()?;
        if total < 2 {
            return None;
        }
        #[cfg(target_os = "ios")]
        if self.comic_page() {
            return Some(self.comic_strip_layout(total).0.dilate(px(8.0)));
        }
        let (start, end) = self.progress_track();
        Some(bounds(
            point(px(start), px(self.page_height - 956.0 + PROGRESS_Y - 22.0)),
            size(px(end - start), px(44.0)),
        ))
    }

    pub(super) fn scrub_touch(&mut self, event: &TouchDragEvent, cx: &mut Context<Self>) -> bool {
        if event.phase == TouchPhase::Started {
            if self.turn.drag.is_some()
                || !self
                    .scrub_bounds()
                    .is_some_and(|area| area.contains(&event.position))
            {
                return false;
            }
            #[cfg(target_os = "ios")]
            {
                crate::tabs::emit(crate::shell::ShellEvent::ReadingActivity);
                self.clear_selection();
                self.clear_queued_curls();
                self.comic_zoom.clear();
            }
            self.scroll.velocity = 0.0;
        } else if self.scrub_page.is_none() {
            return false;
        }

        if event.phase == TouchPhase::Cancelled {
            self.scrub_page = None;
            return true;
        }
        let Some(total) = self.total_pages() else {
            self.scrub_page = None;
            return true;
        };
        let (start, end) = self.progress_track();
        let (center_start, center_travel) =
            (start + PROGRESS_HEIGHT / 2.0, end - start - PROGRESS_HEIGHT);
        #[cfg(target_os = "ios")]
        let (center_start, center_travel) = if self.comic_page() {
            let (bounds, inset) = self.comic_strip_layout(total);
            (
                f32::from(bounds.origin.x) + inset,
                f32::from(bounds.size.width) - 2.0 * inset,
            )
        } else {
            (center_start, center_travel)
        };
        let fraction =
            ((f32::from(event.position.x) - center_start) / center_travel).clamp(0.0, 1.0);
        let fraction = if self.forward_at_right() {
            fraction
        } else {
            1.0 - fraction
        };
        let page = (fraction * (total - 1) as f32).round() as usize;
        if event.phase != TouchPhase::Ended {
            self.scrub_page = Some(page + 1);
            return true;
        }

        self.scrub_page = None;
        #[cfg(target_os = "ios")]
        if self.comic_page() {
            self.set_overlay(Overlay::None);
            if self.page_number(self.reading_at()) == Some(page + 1) {
                return true;
            }
        }
        let mut index = page;
        for (spine_index, starts) in self.folios.iter().enumerate() {
            let Some(starts) = starts else { break };
            if let Some(&char_offset) = starts.get(index) {
                self.jump_to(
                    Locator {
                        spine_index,
                        char_offset,
                    },
                    cx,
                );
                break;
            }
            index -= starts.len();
        }
        true
    }

    /// 界面栏里 GPUI 画的部分：顶上的状态文字，底下的进度条和页码。按钮是原生的（`native_chrome`）。
    pub(super) fn render_chrome(
        &self,
        presence: f32,
        now: Instant,
        height: f32,
    ) -> impl IntoElement + use<> {
        let theme = self.theme();
        let reading = self.reading_at();
        let left = self
            .chapter_pages(reading.spine_index)
            .zip(self.page_in_chapter(reading))
            .map_or(0, |(pages, page)| pages.saturating_sub(page + 1));
        let status: SharedString = match left {
            0 => self.title.clone(),
            1 => tr_numbers("{0} page left in chapter", &[left]).into(),
            n => tr_numbers("{0} pages left in chapter", &[n]).into(),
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
            .scrub_page
            .or_else(|| self.page_number(reading))
            .zip(self.total_pages());
        let progress = position.map_or(0.0, |(number, total)| {
            (number as f32 - 1.0) / (total as f32 - 1.0).max(1.0)
        });
        let (start, end) = self.progress_track();
        let track = end - start;
        let bottom = height - 956.0;
        let centered_folio = !self.spread || self.page(self.at).is_some_and(|page| page.image_only);

        div()
            .absolute()
            .inset_0()
            .opacity(presence)
            .when(centered_folio, |chrome| {
                chrome
                    .child(
                        centered_line(HEADER_Y, 15.0)
                            .px(px(HEADER_INSET))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted())
                            .opacity(1.0 - notice_opacity)
                            .child(div().min_w_0().truncate().child(status)),
                    )
                    .child(
                        centered_line(HEADER_Y, 15.0)
                            .px(px(HEADER_INSET))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted())
                            .opacity(notice_opacity)
                            .child(div().min_w_0().truncate().child(notice)),
                    )
            })
            .child(
                div()
                    .absolute()
                    .left(px(start))
                    .top(px(bottom + PROGRESS_Y - PROGRESS_HEIGHT / 2.0))
                    .w(px(track))
                    .h(px(PROGRESS_HEIGHT))
                    .rounded_full()
                    .bg(with_alpha(theme.text, 0.08))
                    .child(
                        div()
                            .absolute()
                            .when(!self.forward_at_right(), |fill| fill.right_0())
                            .h_full()
                            .w(px(PROGRESS_HEIGHT + (track - PROGRESS_HEIGHT) * progress))
                            .rounded_full()
                            .bg(with_alpha(theme.text, 0.75)),
                    ),
            )
            .children(
                position
                    .filter(|_| centered_folio || self.scrub_page.is_some())
                    .map(|(number, total)| {
                        centered_line(bottom + POSITION_Y, 15.0)
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted())
                            .child(tr_numbers("{0} of {1}", &[number, total]))
                    }),
            )
    }
}

#[cfg(target_os = "ios")]
impl Reader {
    /// 目录、搜索和设置面板只经由这里开和关：打开它们的菜单项、面板上的 ✕、点一行、拖下去或点面板外面，都是原生事件。
    pub fn on_native(&mut self, event: crate::native::Event, cx: &mut gpui::Context<Self>) {
        use crate::native::Event;
        if matches!(
            event,
            Event::CurlBegan
                | Event::PageTap(..)
                | Event::PagePress(..)
                | Event::Jump(..)
                | Event::JumpChapter(..)
                | Event::OpenHit(..)
                | Event::ZoomPage(..)
                | Event::ReturnFromJump
        ) {
            crate::tabs::emit(crate::shell::ShellEvent::ReadingActivity);
        }
        match event {
            Event::ToggleBookmark => self.toggle_bookmark(),
            Event::Share => crate::native::share(&self.title),
            Event::ZoomPage(target) => {
                let (ZoomPage::Epub(locator)
                | ZoomPage::LeftEpub(locator)
                | ZoomPage::RightEpub(locator)) = target
                else {
                    return;
                };
                if self.zoom_pages().contains(&Some(target))
                    && let Some(pages) = self.pages(locator.spine_index)
                {
                    let at = Position {
                        spine: locator.spine_index,
                        page: Page::index_at(pages, locator.char_offset),
                    };
                    self.open_image_zoom(at);
                }
            }
            Event::SetPageDirection(direction) => {
                if let Err(error) = self
                    .library
                    .set_book_page_direction(&self.book_id, direction)
                {
                    eprintln!("lectio: 保存翻页方向失败：{error:#}");
                    return;
                }
                let previous = self.page_direction();
                self.direction_override = direction;
                crate::native::comic::update_direction(direction);
                if self.page_direction() != previous {
                    self.clear_queued_curls();
                }
            }
            Event::OpenContents => {
                if self.overlay.is_sheet() {
                    return;
                }
                if !self.open_comic_pages() {
                    crate::native::open_contents(self.native_contents());
                }
                self.set_overlay(Overlay::Contents);
            }
            Event::OpenSettings => {
                if self.overlay.is_sheet() {
                    return;
                }
                if self.comic_page() {
                    if !crate::native::comic::open_settings(
                        self.page_turn == lectio_core::library::PageTurn::Scroll,
                        self.direction_override,
                    ) {
                        return;
                    }
                } else {
                    crate::native::open_settings(self.native_settings(Instant::now()));
                }
                self.set_overlay(Overlay::Settings);
            }
            Event::FontSmaller => {
                let (theme, font_step) = self.pending_style();
                if font_step > 0 {
                    self.restyle_to(theme, font_step - 1);
                    self.font_changed = Some(Instant::now());
                }
            }
            Event::FontLarger => {
                let (theme, font_step) = self.pending_style();
                if font_step + 1 < FONT_SIZES.len() {
                    self.restyle_to(theme, font_step + 1);
                    self.font_changed = Some(Instant::now());
                }
            }
            Event::Theme(index) => self.restyle_to(index, self.pending_style().1),
            Event::PageTurn(turn) => {
                self.page_turn = turn;
                self.save_settings();
            }
            Event::Appearance(appearance) => {
                self.appearance = appearance;
                self.save_settings();
            }
            Event::OpenCustomize => {
                self.customizing = Some(self.customization().clone());
                crate::native::open_customize(
                    self.native_customize(self.page_width, self.page_height),
                );
            }
            Event::Customize(values) => self.customizations[self.theme] = values,
            Event::ResetTheme => self.customizations[self.theme] = super::plain_customization(),
            // ✓ 存下这次的改动，✕ 回到打开时的样子。
            Event::CloseCustomize { keep } => {
                if let Some(before) = self.customizing.take() {
                    if keep {
                        self.save_customization();
                    } else {
                        self.customizations[self.theme] = before;
                    }
                }
                crate::native::close_customize();
            }
            Event::DeviceAppearanceChanged
                if self.appearance != lectio_core::library::Appearance::MatchDevice =>
            {
                return;
            }
            Event::DeviceAppearanceChanged => {}
            // 低于这个亮度算周围暗。自动亮度在室内灯光下通常停在四成以上，关灯后落到两成以下。
            Event::Brightness(brightness) => self.surroundings_dark = brightness < 0.3,
            // 开启时引导条停在版心里第一行（录屏第 18 秒）。
            Event::LineGuideOn => {
                if let Some(start) = self.first_visible_line() {
                    let guide = Guide::At(start);
                    self.guide = Some(guide);
                    self.guide_toggled = (Instant::now(), guide);
                    self.notice = Some((tr("Line Guide: On").into(), Instant::now()));
                    crate::native::light_impact();
                    self.save_settings();
                }
            }
            Event::Dimming(dimming) => {
                self.dimming = dimming;
                self.save_settings();
            }
            Event::LineGuideOff => {
                if let Some(guide) = self.guide.take() {
                    self.guide_toggled = (Instant::now(), guide);
                    self.notice = Some((tr("Line Guide: Off").into(), Instant::now()));
                    crate::native::light_impact();
                    self.save_settings();
                }
            }
            Event::Jump(target) => {
                self.jump_to(target, cx);
                crate::native::close_sheet();
                self.set_overlay(Overlay::None);
            }
            Event::JumpChapter(index) => {
                let Some(chapter) = self.toc.get(index) else {
                    return;
                };
                let spine = chapter.spine;
                if chapter.fragment.is_some() {
                    let parsed = self.epub.lock().ok().and_then(|mut epub| {
                        lectio_core::flow::read_chapter(&mut epub, spine).ok()
                    });
                    if let Some(parsed) = parsed {
                        self.resolve_toc(spine, &parsed.anchors);
                    }
                }
                let target = self.toc[index].target().unwrap_or(Locator {
                    spine_index: spine,
                    char_offset: 0,
                });
                self.jump_to(target, cx);
                crate::native::close_sheet();
                self.set_overlay(Overlay::None);
            }
            Event::ReturnFromJump => {
                if let Some((locator, _)) = self.back.take() {
                    self.clear_selection();
                    self.listening_moved(Some(locator));
                    self.relocate(locator);
                }
            }
            Event::DeleteBookmarks(locators) => {
                match self.library.remove_bookmarks(&self.book_id, &locators) {
                    Ok(()) => self
                        .bookmarks
                        .retain(|item| !locators.contains(&item.locator)),
                    Err(error) => eprintln!("lectio: 删除书签失败：{error:#}"),
                }
            }
            Event::DeleteHighlights(selections) => {
                if let Err(error) = self
                    .library
                    .remove_highlights(&self.book_id, &selections)
                    .and_then(|()| self.reload_highlights())
                {
                    eprintln!("lectio: 删除高亮失败：{error:#}");
                }
            }
            Event::HighlightStyle(selection, style) => {
                if let Err(error) = self
                    .library
                    .set_highlight_style(&self.book_id, selection, style)
                    .and_then(|()| self.reload_highlights())
                {
                    eprintln!("lectio: 改高亮颜色失败：{error:#}");
                }
            }
            Event::SaveNote(selection, note) => {
                let note = (!note.trim().is_empty()).then_some(note.as_str());
                match self
                    .library
                    .set_highlight_note(&self.book_id, selection, note)
                    .and_then(|()| self.reload_highlights())
                {
                    Ok(()) => {
                        crate::native::close_sheet();
                        self.set_overlay(Overlay::None);
                    }
                    Err(error) => eprintln!("lectio: 保存笔记失败：{error:#}"),
                }
            }
            Event::SelectionAction(selection, action) => {
                self.clear_selection();
                if let Err(error) = self.selection_action(action, selection, cx) {
                    eprintln!("lectio: 选区操作失败：{error:#}");
                }
            }
            Event::OpenSearch => {
                if self.overlay.is_sheet() {
                    return;
                }
                crate::native::open_search(self.native_search());
                self.set_overlay(Overlay::Search);
            }
            Event::Search(query) => self.search(query, cx),
            Event::ClearRecentSearches => self.search.recent.clear(),
            // 录屏里没点过结果：照系统的做法关面板、跳到那一页、把命中标出来，再开面板时查询和结果还在。
            Event::OpenHit(target, end) => {
                self.jump_to(target, cx);
                self.mark = Some((target.spine_index, target.char_offset..end));
                crate::native::close_sheet();
                self.set_overlay(Overlay::None);
            }
            // 录屏第 36.3、48.4、91 秒：关掉目录、搜索、设置后界面栏还在。
            // 搜索面板上的 ✕ 连查询一起清掉：录屏第 48.3 秒面板滑下途中已经换成 Recent Searches。
            Event::CloseSheet => {
                if self.overlay == Overlay::Search {
                    self.search(gpui::SharedString::default(), cx);
                }
                crate::native::close_sheet();
                self.set_overlay(Overlay::Chrome);
            }
            Event::SheetDismissed => {
                crate::native::close_sheet();
                self.set_overlay(Overlay::Chrome);
            }
            Event::CloseBook => {
                self.save_progress();
                self.end_listening();
                self.dubbing = None;
                self.following = None;
                crate::dubbing::close();
                crate::native::hold_page_until_next_book();
                crate::native::restore_shell_appearance();
                cx.emit(super::CloseBook);
            }
            Event::CurlBegan => self.curl_began(),
            Event::CurlEnded { forward, completed } => self.curl_ended(forward, completed),
            Event::PageTap(x, y) => self.tap(x, y, cx),
            Event::ComicDrag(event) => return self.touch(&event, cx),
            Event::ComicPinch(gesture) => self.pinch_comic(gesture),
            Event::PagePress(press, x, y) => self.long_press(press, gpui::point(px(x), px(y))),
            Event::Dubbing(command) => self.dubbing_command(command, cx),
            Event::Listening(command) => self.listening_command(command, cx),
        }
        cx.notify();
    }

    /// 目录面板要显示的全部内容。
    pub(super) fn native_contents(&self) -> crate::native::Contents {
        use crate::native::{BookmarkCard, Chapter, Contents, HighlightCard};
        let calendar = objc2_foundation::NSCalendar::autoupdatingCurrentCalendar();
        let chapters = self
            .toc
            .iter()
            .map(|chapter| {
                let target = chapter.target().unwrap_or(Locator {
                    spine_index: chapter.spine,
                    char_offset: 0,
                });
                Chapter {
                    title: chapter.title.clone(),
                    depth: 0,
                    page: self.page_number(target),
                    target,
                }
            })
            .collect();
        let location = |target: Locator, created_at| {
            let title = self
                .current_toc(target)
                .map_or_else(|| self.title.clone(), |index| self.toc[index].title.clone());
            let page = self.page_number(target);
            BookmarkCard {
                title,
                date: bookmark_date(created_at, &calendar),
                page,
                target,
            }
        };
        let bookmarks = self
            .bookmarks
            .iter()
            .map(|bookmark| location(bookmark.locator, bookmark.created_at))
            .collect();
        let highlights = self
            .highlights
            .iter()
            .map(|item| HighlightCard {
                location: location(item.saved.selection.start_locator(), item.saved.created_at),
                selection: item.saved.selection,
                style: item.saved.style,
                text: item.text.clone(),
                note: item.saved.note.clone(),
            })
            .collect();
        Contents {
            title: self.title.clone(),
            position: self.page_number(self.reading_at()).zip(self.total_pages()),
            chapters,
            current_chapter: self.current_toc(self.anchor),
            bookmarks,
            highlights,
            chapters_only: false,
            dark: self.comic_page() || self.theme().dark,
        }
    }

    /// 设置面板要显示的状态。改了字号后刻度亮 NOTICE 这么久，再用 FADE 淡掉。
    pub(super) fn native_settings(&self, now: Instant) -> crate::native::Settings {
        let dots = self.font_changed.map_or(0.0, |since| {
            let age = now.duration_since(since);
            if age < NOTICE {
                1.0
            } else {
                1.0 - ((age - NOTICE).as_secs_f32() / FADE.as_secs_f32()).min(1.0)
            }
        });
        let (theme, font_step) = self.pending_style();
        crate::native::Settings {
            font_step,
            font_steps: FONT_SIZES.len(),
            page_turn: self.page_turn,
            dots,
            theme,
            themes: self.palette,
            starred: std::array::from_fn(|index| {
                self.customizations[index] != super::plain_customization()
            }),
            appearance: self.appearance,
            dark: self.theme().dark,
        }
    }

    /// Customize Theme 要显示的全部内容。预览照阅读页的版式排，所以从同一份 `LayoutKey` 取值。
    pub(super) fn native_customize(&self, width: f32, height: f32) -> crate::native::Customize {
        let theme = self.theme();
        let layout = self.layout_for(width, height, gpui::Edges::all(px(0.0)));
        crate::native::Customize {
            values: self.customization().clone(),
            preview: crate::native::Preview {
                family: layout.family,
                weight: layout.weight,
                latin: self.latin_layout,
                text: theme.text,
                background: theme.background,
                line_height: layout.line_height,
                letter_spacing: layout.letter_spacing,
                word_spacing: layout.word_spacing,
                margin: layout.margin,
                justify: layout.justify,
            },
            dark: theme.dark,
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
        let comic = self.comic_page();
        let safe = self.layout_key.as_ref().map(|key| key.safe);
        let left = safe.map_or(0.0, |safe| f32::from(safe.left)) + BUTTON_CENTER_X;
        let right = width - (safe.map_or(0.0, |safe| f32::from(safe.right)) + BUTTON_CENTER_X);
        let header = safe.map_or(HEADER_Y, |safe| {
            (f32::from(safe.top) + BUTTON / 2.0).max(42.0)
        });
        crate::native::Chrome {
            close: if comic {
                circle(left, header, BUTTON)
            } else {
                circle(BUTTON_CENTER_X, HEADER_Y, BUTTON)
            },
            bookmark: if comic {
                circle(right, header, BUTTON)
            } else {
                circle(width - BUTTON_CENTER_X, HEADER_Y, BUTTON)
            },
            more: circle(
                width - 440.0 + MORE_CENTER.0,
                height - 956.0 + MORE_CENTER.1,
                MORE_BUTTON,
            ),
            comic: comic.then(|| {
                let tool_width = ((right - left - 66.0) / 3.0).clamp(BUTTON, 52.0);
                let position = if controls > 0.0 && self.shown_generation == self.generation {
                    self.page_number(self.reading_at()).zip(self.total_pages())
                } else {
                    None
                };
                native::comic::Controls {
                    pages: circle(left + 56.0, header, BUTTON),
                    tools: bounds(
                        point(
                            px(right + BUTTON / 2.0 - 3.0 * tool_width),
                            px(header - BUTTON / 2.0),
                        ),
                        size(px(3.0 * tool_width), px(BUTTON)),
                    ),
                    position,
                }
            }),
            scrub: self.scrub_bounds(),
            back: self
                .back
                .as_ref()
                .filter(|_| {
                    !self.overlay.is_sheet()
                        && !self.curl_in_flight()
                        && (!comic
                            || (self.overlay == Overlay::Chrome && self.scrub_page.is_none()))
                })
                .and_then(|(locator, _)| {
                    let page = self.page_number(*locator)?;
                    let frame = if comic {
                        let strip = self.comic_strip_layout(self.total_pages()?).0;
                        bounds(
                            point(px(left - BUTTON / 2.0), strip.origin.y - px(46.0)),
                            size(px(160.0), px(38.0)),
                        )
                    } else {
                        bounds(
                            point(px(16.0), px(height - 54.0)),
                            size(px(160.0), px(38.0)),
                        )
                    };
                    Some((frame, page))
                }),
            opacity: controls,
            bookmark_opacity: bookmark,
            bookmarked: self.is_bookmarked(),
            dark: comic || self.theme().dark,
            menu: crate::native::ReaderMenu::Epub {
                line_guide: self.guide.map(|_| self.dimming),
            },
            direction_override: self.direction_override,
            zoom: if comic {
                [None, None]
            } else {
                self.zoom_pages()
            },
            home_indicator_hidden: self.overlay == Overlay::None,
        }
    }
}

#[cfg(target_os = "ios")]
fn bookmark_date(created_at: i64, calendar: &objc2_foundation::NSCalendar) -> String {
    use objc2_foundation::{NSDate, NSInteger, NSString};
    let date = NSDate::dateWithTimeIntervalSince1970(created_at as f64);
    if calendar.isDateInToday(&date) {
        return tr("Today");
    }
    if calendar.isDateInYesterday(&date) {
        return tr("Yesterday");
    }
    // NSDateFormatterMediumStyle (2) and NSDateFormatterNoStyle (0).
    let formatted: objc2::rc::Retained<NSString> = unsafe {
        objc2::msg_send![
            objc2::class!(NSDateFormatter),
            localizedStringFromDate: &*date,
            dateStyle: 2 as NSInteger,
            timeStyle: 0 as NSInteger
        ]
    };
    formatted.to_string()
}

pub(super) fn with_alpha(color: u32, alpha: f32) -> Rgba {
    Rgba {
        a: alpha,
        ..rgb(color)
    }
}
