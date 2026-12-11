//! 原生 UIKit 视图层。GPUI 画不到原生视图上面，所以玻璃按钮和按钮上的图标、菜单、分享面板、
//! 目录、搜索和设置三个面板，还有卷页（Curl）的翻页控制器都用 UIKit。Reader 是唯一的状态持有者：它把要显示的值交给这里，
//! 这里只留 UIKit 自己必须持有的东西；用户的操作作为 `Event` 交回 Reader。

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::panic::AssertUnwindSafe;
use std::ptr::NonNull;

use block2::RcBlock;
use gpui::{AsyncApp, Bounds, Context, FontWeight, Pixels, SharedString, WeakEntity, Window};
use lectio_core::epub::PageDirection;
use lectio_core::flow::Locator;
use lectio_core::library::{Appearance, Dimming, HighlightStyle, PageTurn, ThemeCustomization};
use lectio_core::selection::Selection;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{
    AllocAnyThread, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class,
    msg_send, sel,
};
use objc2_core_foundation::{CFRetained, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGColor, CGImage, CGLineCap, CGLineJoin};
use objc2_foundation::{
    NSArray, NSIndexPath, NSInteger, NSLocale, NSMutableAttributedString, NSNotification,
    NSNotificationCenter, NSObjectNSKeyValueCoding, NSRange, NSString,
};
use objc2_ui_kit::{
    NSDirectionalEdgeInsets, NSFontAttributeName, NSForegroundColorAttributeName,
    NSIndexPathUIKitAdditions, NSLayoutConstraint, NSMutableParagraphStyle,
    NSObjectUIAccessibility, NSParagraphStyleAttributeName, NSTextAlignment, UIAction,
    UIActivityIndicatorView, UIActivityIndicatorViewStyle, UIActivityViewController,
    UIAdaptivePresentationControllerDelegate, UIBackgroundConfiguration, UIBezierPath, UIButton,
    UIButtonConfiguration, UIButtonConfigurationCornerStyle, UIButtonConfigurationTitleAlignment,
    UIColor, UIContentUnavailableConfiguration, UIContentUnavailableView,
    UIContextMenuConfigurationElementOrder, UIControlEvents, UICornerConfiguration, UIEdgeInsets,
    UIEvent, UIFont, UIFontDescriptorSystemDesignSerif, UIFontWeight, UIFontWeightBold,
    UIFontWeightMedium, UIFontWeightRegular, UIFontWeightSemibold, UIGestureRecognizerState,
    UIGlassEffect, UIGlassEffectStyle, UIGraphicsImageRenderer, UIGraphicsImageRendererContext,
    UIImage, UIImageOrientation, UIImageRenderingMode, UIImageSymbolConfiguration,
    UIImageSymbolWeight, UIImageView, UIImpactFeedbackGenerator, UIImpactFeedbackStyle, UILabel,
    UILongPressGestureRecognizer, UIMenu, UIMenuElement, UIMenuElementSize, UIMenuElementState,
    UIMenuOptions, UIMutableTraits, UIPageViewController, UIPageViewControllerDataSource,
    UIPageViewControllerDelegate, UIPageViewControllerNavigationDirection,
    UIPageViewControllerNavigationOrientation, UIPageViewControllerTransitionStyle,
    UIPanGestureRecognizer, UIPresentationController, UIScreen,
    UIScreenBrightnessDidChangeNotification, UIScrollViewContentInsetAdjustmentBehavior,
    UIScrollViewDelegate, UIScrollViewKeyboardDismissMode, UISegmentedControl,
    UISheetPresentationControllerDetent, UISlider, UITableView, UITableViewCell,
    UITableViewCellSelectionStyle, UITableViewCellSeparatorStyle, UITableViewCellStyle,
    UITableViewDataSource, UITableViewDelegate, UITableViewRowAnimation, UITableViewScrollPosition,
    UITableViewStyle, UITapGestureRecognizer, UITextField, UITextInput, UITraitCollection,
    UITraitEnvironment, UITraitUserInterfaceStyle, UIUserInterfaceStyle, UIView,
    UIViewAnimationOptions, UIViewAutoresizing, UIViewController, UIVisualEffectView,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::localization::{tr, tr_numbers};
use crate::reader::{Press, Reader, SelectionAction};
use crate::theme::Theme;

pub(crate) mod comic;
mod customize;
pub use customize::{
    Customize, Preview, activate_reader_font, close_customize, open_customize, update_customize,
};

pub mod highlights;
pub(crate) mod listening;
pub(crate) mod page_zoom;
pub mod selection;

#[derive(Clone, Debug)]
pub enum Event {
    /// 界面栏上的 ✕：合上书回到书库。
    CloseBook,
    ToggleBookmark,
    Share,
    ZoomPage(ZoomPage),
    SetPageDirection(Option<PageDirection>),
    OpenContents,
    OpenSettings,
    /// 面板上的 ✕。
    CloseSheet,
    /// 用户把面板拖下去关掉了。代码关面板时不发。
    SheetDismissed,
    JumpChapter(usize),
    Jump(Locator),
    ReturnFromJump,
    DeleteBookmarks(Vec<Locator>),
    DeleteHighlights(Vec<Selection>),
    HighlightStyle(Selection, HighlightStyle),
    SaveNote(Selection, String),
    SelectionAction(Selection, SelectionAction),
    FontSmaller,
    FontLarger,
    /// 点了设置面板里的一个主题色块，值是它在主题表里的序号。
    Theme(usize),
    PageTurn(PageTurn),
    Appearance(Appearance),
    /// 点了设置面板底部的 Customize。
    OpenCustomize,
    /// Customize Theme 里改了一项，值是当前主题改好后的整份样子。
    Customize(ThemeCustomization),
    ResetTheme,
    /// Customize Theme 上的 ✓（`keep`）或 ✕。
    CloseCustomize {
        keep: bool,
    },
    DeviceAppearanceChanged,
    /// 屏幕亮度（0–1）。启动时报一次，之后变了再报。
    Brightness(f32),
    LineGuideOn,
    Dimming(Dimming),
    LineGuideOff,
    OpenSearch,
    /// 在搜索框里按了搜索键或点了一条最近搜索。空串表示框被清空了，列表回到最近搜索。
    Search(SharedString),
    ClearRecentSearches,
    /// 点了一条搜索结果：命中从 `Locator` 起，到章内偏移 `end` 止。
    OpenHit(Locator, usize),
    /// 手指拖起了一页，卷页开始。
    CurlBegan,
    /// 一次卷页落定；`completed` 为假时页面落回了原处。
    CurlEnded {
        forward: bool,
        completed: bool,
    },
    /// 卷页接管触摸时页面上的一次点按，逻辑点。
    PageTap(f32, f32),
    /// 卷页接管触摸时页面上的长按和按住后的拖动，逻辑点。
    PagePress(Press, f32, f32),
    /// 配音播放条上的关闭、重新生成、删除。
    Dubbing(crate::dubbing::Command),
    Listening(listening::Command),
}

/// 卷页要的三张整页图：当前页和前后各一页。书的两头没有的那一页是 None。
pub struct CurlPages {
    pub current: CFRetained<CGImage>,
    pub before: Option<CFRetained<CGImage>>,
    pub after: Option<CFRetained<CGImage>>,
    /// 设备像素每点。
    pub scale: f64,
    /// 深色主题的纸色，用于自绘卷页背面。
    pub dark_back: Option<u32>,
}

/// 阅读页上的玻璃按钮。位置用 GPUI 的逻辑点，和 UIKit 的点是同一个单位。
#[derive(Clone, Copy, PartialEq)]
pub struct Chrome {
    pub close: Bounds<Pixels>,
    pub bookmark: Bounds<Pixels>,
    pub more: Bounds<Pixels>,
    pub comic_buttons: Option<[Bounds<Pixels>; 2]>,
    pub scrub: Option<Bounds<Pixels>>,
    pub back: Option<(Bounds<Pixels>, usize)>,
    /// ✕ 和“…”的不透明度。书签另给，设置面板打开时只有它留着。
    pub opacity: f32,
    pub bookmark_opacity: f32,
    pub bookmarked: bool,
    pub dark: bool,
    pub menu: ReaderMenu,
    pub direction_override: Option<PageDirection>,
    pub zoom: [Option<ZoomPage>; 2],
    /// 只剩书页时（界面栏和面板都收着）让系统自动藏起底部的横条，和 Apple 图书一样。
    pub home_indicator_hidden: bool,
}

#[derive(Clone, Copy, PartialEq)]
pub enum ReaderMenu {
    Epub {
        line_guide: Option<Dimming>,
    },
    Pdf {
        contents: bool,
        appearance: Appearance,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZoomPage {
    Epub(Locator),
    LeftEpub(Locator),
    RightEpub(Locator),
    Pdf(usize),
}

/// 目录面板显示的内容。面板开着时 Reader 每帧交来一份，和上次不同才刷新视图。
#[derive(Clone, PartialEq)]
pub struct Contents {
    pub title: SharedString,
    /// 当前页码和全书页数。前面有章节还没排好时不知道。
    pub position: Option<(usize, usize)>,
    pub chapters: Vec<Chapter>,
    pub current_chapter: Option<usize>,
    pub bookmarks: Vec<BookmarkCard>,
    pub highlights: Vec<HighlightCard>,
    pub chapters_only: bool,
    pub dark: bool,
}

/// 设置面板显示的状态。面板开着时 Reader 每帧交来一份，和上次不同才改视图。
#[derive(Clone, Copy, PartialEq)]
pub struct Settings {
    pub font_step: usize,
    pub font_steps: usize,
    /// 字号刻度的不透明度：改了字号亮一会儿，再淡掉。
    pub dots: f32,
    pub theme: usize,
    /// 色块用的那套主题：外观深色时是深色版。
    pub themes: &'static [Theme; 6],
    /// 在 Customize Theme 里改过的主题，色块右上角带星号。
    pub starred: [bool; 6],
    pub page_turn: PageTurn,
    pub appearance: Appearance,
    pub dark: bool,
}

/// 搜索面板显示的内容。面板开着时 Reader 每帧交来一份，和上次不同才刷新列表。
#[derive(Clone, PartialEq)]
pub struct Search {
    /// 正在显示结果的查询；空串时列表是最近搜索。
    pub query: SharedString,
    pub results: Vec<SearchResult>,
    pub searching: bool,
    pub recent: Vec<SharedString>,
    pub dark: bool,
}

#[derive(Clone, PartialEq)]
pub struct SearchResult {
    pub chapter: SharedString,
    pub page: Option<usize>,
    pub sentence: SharedString,
    /// 命中在 `sentence` 里的字节范围，加粗。
    pub hit: Range<usize>,
    pub target: Locator,
    pub end: usize,
}

#[derive(Clone, PartialEq)]
pub struct Chapter {
    pub title: SharedString,
    pub depth: usize,
    pub page: Option<usize>,
    pub target: Locator,
}

#[derive(Clone, PartialEq)]
pub struct BookmarkCard {
    pub title: SharedString,
    pub date: String,
    pub page: Option<usize>,
    pub target: Locator,
}

#[derive(Clone, PartialEq)]
pub struct HighlightCard {
    pub location: BookmarkCard,
    pub selection: Selection,
    pub style: HighlightStyle,
    pub text: SharedString,
    pub note: Option<String>,
}

struct Views {
    metal: Retained<UIView>,
    overlay: Retained<Overlay>,
    _controller: Retained<UIViewController>,
    pages: Retained<UIPageViewController>,
    curl: Retained<CurlSource>,
    close: Retained<UIButton>,
    bookmark: Retained<UIButton>,
    more: Retained<UIButton>,
    comic_settings: Retained<UIButton>,
    comic_pages: Retained<UIButton>,
    comic_search: Retained<UIButton>,
    comic_strip: comic::Strip,
    back: Retained<UIButton>,
    chrome: Option<Chrome>,
    /// 这一帧有按钮该显现却还藏着，等下一帧（见 `chrome`）。
    held_back: bool,
}

/// 原生事件送往哪里。
#[derive(Clone)]
enum ReaderSink {
    Epub(WeakEntity<Reader>),
    Pdf(WeakEntity<crate::pdf::PdfReader>),
}

struct Sink {
    reader: ReaderSink,
    cx: AsyncApp,
}

thread_local! {
    static SINK: RefCell<Option<Sink>> = const { RefCell::new(None) };
    static VIEWS: RefCell<Option<Views>> = const { RefCell::new(None) };
    static SHEET: RefCell<Option<Sheet>> = const { RefCell::new(None) };
    // 关书时盖在 Metal 视图上的最后一页（`hold_page_until_next_book`）。
    static CLOSED_PAGE: RefCell<Option<PageSnapshot>> = const { RefCell::new(None) };
}

pub fn listen(cx: &mut Context<Reader>) {
    listen_to(ReaderSink::Epub(cx.weak_entity()), cx.to_async());
}

pub fn listen_pdf(cx: &mut Context<crate::pdf::PdfReader>) {
    set_curl_capture(false);
    comic_strip(None);
    listen_to(ReaderSink::Pdf(cx.weak_entity()), cx.to_async());
}

fn listen_to(reader: ReaderSink, cx: AsyncApp) {
    let sink = Sink { reader, cx };
    SINK.with(|slot| *slot.borrow_mut() = Some(sink));
}

/// UIKit 的回调可能正好落在 GPUI 更新 Reader 的中途，所以排进前台队列，下一轮再交给 Reader。
pub(crate) fn emit(event: Event) {
    let Some((reader, mut cx)) = SINK.with(|sink| {
        let sink = sink.borrow();
        let sink = sink.as_ref()?;
        Some((sink.reader.clone(), sink.cx.clone()))
    }) else {
        return;
    };
    cx.foreground_executor()
        .clone()
        .spawn(async move {
            match reader {
                ReaderSink::Epub(reader) => {
                    let _ = reader.update(&mut cx, |reader, cx| reader.on_native(event, cx));
                }
                ReaderSink::Pdf(reader) => {
                    let _ = reader.update(&mut cx, |reader, cx| reader.on_native(event, cx));
                }
            }
        })
        .detach();
}

/// 盖在页面上的透明浮层，点到空白处的触摸会落回页面。
pub(crate) fn overlay_view() -> Option<Retained<UIView>> {
    VIEWS.with(|views| {
        Some(Retained::into_super(
            views.borrow().as_ref()?.overlay.clone(),
        ))
    })
}

pub(crate) fn comic_strip(state: Option<comic::StripState<'_>>) {
    VIEWS.with(|views| {
        if let Some(views) = views.borrow().as_ref() {
            views.comic_strip.sync(state);
        }
    });
}

/// 每帧调用。第一次调用时建好浮层和按钮，之后只在值变了时改 UIKit。
pub fn chrome(window: &Window, chrome: Chrome, status_bar_changed: bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    VIEWS.with(|views| {
        let mut views = views.borrow_mut();
        if views.is_none() {
            *views = attach(window, mtm);
        }
        let Some(views) = views.as_mut() else {
            return;
        };
        let previous = views.chrome.replace(chrome);
        if previous == Some(chrome) && !views.held_back {
            return;
        }
        if previous.is_none() {
            CLOSED_PAGE.with(|slot| slot.borrow_mut().take());
        }
        views.overlay.ivars().scrub.set(chrome.scrub);
        views.back.setHidden(chrome.back.is_none());
        if let Some((frame, page)) = chrome.back {
            if previous.and_then(|previous| previous.back.map(|(_, page)| page)) != Some(page) {
                let configuration = glass_configuration(None, mtm);
                configuration.setCornerStyle(UIButtonConfigurationCornerStyle::Capsule);
                configuration.setAttributedTitle(Some(&styled(
                    &tr_numbers("Back to page {0}", &[page]),
                    &UIFont::systemFontOfSize_weight(15.0, unsafe { UIFontWeightMedium }),
                    &UIColor::labelColor(),
                )));
                views.back.setConfiguration(Some(&configuration));
            }
            let mut frame = cg_rect(frame);
            let fitted = views
                .back
                .sizeThatFits(CGSize::new(f64::MAX, frame.size.height));
            frame.size.width = frame.size.width.max(fitted.width);
            views.back.setFrame(frame);
        }
        let (mut revealed, mut held_back) = (status_bar_changed, false);
        let comic = chrome.comic_buttons.is_some();
        let [pages, search] = chrome.comic_buttons.unwrap_or([chrome.close; 2]);
        let comic_opacity = if comic { chrome.opacity } else { 0.0 };
        let menu_opacity = if comic { 0.0 } else { chrome.opacity };
        for (button, frame, opacity) in [
            (&views.close, chrome.close, chrome.opacity),
            (&views.bookmark, chrome.bookmark, chrome.bookmark_opacity),
            (&views.more, chrome.more, menu_opacity),
            (&views.comic_settings, chrome.more, comic_opacity),
            (&views.comic_pages, pages, comic_opacity),
            (&views.comic_search, search, comic_opacity),
        ] {
            button.setFrame(cg_rect(frame));
            button.setAlpha(f64::from(opacity));
            // 完全淡出后藏起来：合成器跳过它，玻璃也不再采样下面的页面。
            // 藏着的玻璃按钮显现时 UIKit 要现建玻璃，模拟器上一个 1–4ms，状态栏出来也要 1–3ms。
            // 一帧只做其中一件，其余的晚一两帧（淡入才刚开始，看不出），点按那一帧就不会超出 120Hz 的预算。
            let hold = opacity > 0.0 && button.isHidden() && std::mem::replace(&mut revealed, true);
            held_back |= hold;
            button.setHidden(opacity == 0.0 || hold);
        }
        views.held_back = held_back;
        if held_back {
            window.request_animation_frame();
        }
        if previous.is_none_or(|previous| previous.bookmarked != chrome.bookmarked) {
            highlights::accessibility_label(
                &views.bookmark,
                if chrome.bookmarked {
                    "Remove Bookmark"
                } else {
                    "Add Bookmark"
                },
            );
            let image = if chrome.bookmarked {
                // 录屏第 12 秒的红书签，#F2483B，比 systemRed 暗一点。玻璃按钮不理 baseForegroundColor，
                // 只能把颜色画进图里。
                symbol("bookmark.fill", BUTTON_SYMBOL).map(|image| {
                    image.imageWithTintColor_renderingMode(
                        &UIColor::colorWithRed_green_blue_alpha(0.949, 0.282, 0.231, 1.0),
                        UIImageRenderingMode::AlwaysOriginal,
                    )
                })
            } else {
                symbol("bookmark", BUTTON_SYMBOL)
            };
            views
                .bookmark
                .setConfiguration(Some(&glass_configuration(image.as_deref(), mtm)));
        }
        if previous.is_none_or(|previous| previous.dark != chrome.dark) {
            let style = interface_style(chrome.dark);
            // 系统切换外观时，阅读窗口继续使用已上屏的纸色，直到新的一帧揭开。
            if let Some(window) = views.metal.window() {
                window.setOverrideUserInterfaceStyle(style);
            }
            views.overlay.setOverrideUserInterfaceStyle(style);
        }
        if !comic
            && previous.is_none_or(|previous| {
                previous.menu != chrome.menu
                    || previous.zoom != chrome.zoom
                    || previous.direction_override != chrome.direction_override
                    || previous.comic_buttons.is_some()
            })
        {
            let mut page_items: Vec<_> = chrome
                .zoom
                .into_iter()
                .flatten()
                .map(|page| {
                    let title = match page {
                        ZoomPage::Epub(_) | ZoomPage::Pdf(_) => "Zoom Page",
                        ZoomPage::LeftEpub(_) => "Zoom Left Page",
                        ZoomPage::RightEpub(_) => "Zoom Right Page",
                    };
                    Retained::into_super(menu_item(
                        title,
                        "plus.magnifyingglass",
                        Event::ZoomPage(page),
                        mtm,
                    ))
                })
                .collect();
            page_items.push(Retained::into_super(direction_menu(
                chrome.direction_override,
                mtm,
            )));
            let menu = match chrome.menu {
                ReaderMenu::Epub { line_guide } => more_menu(line_guide, page_items, mtm),
                ReaderMenu::Pdf {
                    contents,
                    appearance,
                } => pdf_menu(contents, appearance, page_items, mtm),
            };
            views.more.setMenu(Some(&menu));
        }
        if let Some(root) = views
            .metal
            .window()
            .and_then(|window| window.rootViewController())
        {
            crate::ios::set_home_indicator_hidden(&root, chrome.home_indicator_hidden);
        }
    });
}

pub fn restore_shell_appearance() {
    let window = VIEWS.with(|slot| {
        let mut slot = slot.borrow_mut();
        let views = slot.as_mut()?;
        views.chrome = None;
        // 按钮浮层一直留在窗口上：关书时不收起，关书过渡和下一次开书的第一帧里都还看得见上一次的 ✕ 和书签。
        views.comic_strip.reset();
        for button in [
            &views.close,
            &views.bookmark,
            &views.more,
            &views.back,
            &views.comic_settings,
            &views.comic_pages,
            &views.comic_search,
        ] {
            button.setAlpha(0.0);
            button.setHidden(true);
        }
        views.metal.window()
    });
    if let Some(window) = window {
        window.setOverrideUserInterfaceStyle(crate::appearance::Interface::stored().style());
        if let Some(root) = window.rootViewController() {
            crate::ios::set_home_indicator_hidden(&root, false);
        }
    }
}

/// 阅读器「自动」外观跟的是 App 的外观设置；跟随系统时才看场景。
pub fn device_dark(window: &Window) -> bool {
    match crate::appearance::Interface::stored() {
        crate::appearance::Interface::Light => return false,
        crate::appearance::Interface::Dark => return true,
        crate::appearance::Interface::System => {}
    }
    let Some(scene) = metal_view(window)
        .and_then(|view| view.window())
        .and_then(|window| window.windowScene())
    else {
        return window.appearance() == gpui::WindowAppearance::Dark;
    };
    unsafe { scene.traitCollection().userInterfaceStyle() == UIUserInterfaceStyle::Dark }
}

pub struct PageSnapshot(Retained<UIView>);

impl PageSnapshot {
    pub fn reveal(&self) {
        self.0.removeFromSuperview();
    }
}

impl Drop for PageSnapshot {
    fn drop(&mut self) {
        self.reveal();
    }
}

pub fn hold_current_page(window: &Window) -> Option<PageSnapshot> {
    hold_page(metal_view(window)?)
}

/// 关书：阅读器一放下，GPUI 就把窗口画成空白，外壳关书过渡拍下的窗口和最初几帧都是白屏。
/// 先用最后一页的像素盖住 Metal 视图，下一本书画第一帧时（`chrome` 第一次调用）撤掉。
pub fn hold_page_until_next_book() {
    let Some(metal) = VIEWS.with(|views| Some(views.borrow().as_ref()?.metal.clone())) else {
        return;
    };
    let held = hold_page(metal);
    CLOSED_PAGE.with(|slot| *slot.borrow_mut() = held);
}

fn hold_page(metal: Retained<UIView>) -> Option<PageSnapshot> {
    let parent = metal.superview()?;
    // 拷贝像素，避免视图快照在系统过渡期间仍采到新提交的 Metal 表面。
    let bounds = metal.bounds();
    let rendered = std::rc::Rc::new(Cell::new(false));
    let captured = rendered.clone();
    let view = metal.clone();
    let draw = RcBlock::new(move |_: NonNull<UIGraphicsImageRendererContext>| {
        captured.set(view.drawViewHierarchyInRect_afterScreenUpdates(bounds, false));
    });
    let renderer =
        UIGraphicsImageRenderer::initWithSize(UIGraphicsImageRenderer::alloc(), bounds.size);
    // SAFETY: UIKit calls the render block synchronously on the main thread.
    let image = unsafe { renderer.imageWithActions(RcBlock::as_ptr(&draw)) };
    let snapshot = if rendered.get() {
        Retained::into_super(UIImageView::initWithImage(
            UIImageView::alloc(metal.mtm()),
            Some(&image),
        ))
    } else {
        metal.snapshotViewAfterScreenUpdates(false)?
    };
    snapshot.setFrame(metal.frame());
    snapshot.setUserInteractionEnabled(false);
    parent.insertSubview_aboveSubview(&snapshot, &metal);
    Some(PageSnapshot(snapshot))
}

pub fn without_appearance_animation(update: impl Fn()) {
    if let Some(mtm) = MainThreadMarker::new() {
        UIView::performWithoutAnimation(&RcBlock::new(update), mtm);
    }
}

/// 外观从窗口场景读：浮层和面板都改过自己的外观，场景没有，它的就是系统的。
fn observe_environment(view: &UIView) {
    let Some(scene) = view.window().and_then(|window| window.windowScene()) else {
        return;
    };
    let handler = RcBlock::new(
        |_: NonNull<ProtocolObject<dyn UITraitEnvironment>>, _: NonNull<UITraitCollection>| {
            emit(Event::DeviceAppearanceChanged);
        },
    );
    // SAFETY: 类对象也是对象；UIKit 要的正是一组特征类。
    let style: &AnyObject =
        unsafe { &*(UITraitUserInterfaceStyle::class() as *const AnyClass).cast::<AnyObject>() };
    let traits = NSArray::from_slice(&[style]);
    // 注册跟着场景活，返回的凭据只在要注销时用。
    let _registration: Retained<AnyObject> =
        unsafe { msg_send![&*scene, registerForTraitChanges: &*traits, withHandler: &*handler] };

    let screen = scene.screen();
    emit(Event::Brightness(screen.brightness() as f32));
    let observed = screen.clone();
    let brightness = RcBlock::new(move |_: NonNull<NSNotification>| {
        emit(Event::Brightness(observed.brightness() as f32));
    });
    // SAFETY: 通知名是 UIKit 导出的常量；观察者跟着 App 活，不注销。
    let _observer = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(UIScreenBrightnessDidChangeNotification),
            Some(&screen),
            None,
            &brightness,
        )
    };
}

fn set_sheet_appearance(controller: &UIViewController, dark: bool) {
    let style = interface_style(dark);
    // 浮动面板的玻璃也会读取 presentation 的 trait。
    if let Some(presentation) = controller.presentationController() {
        presentation.traitOverrides().setUserInterfaceStyle(style);
    }
    controller.setOverrideUserInterfaceStyle(style);
}

fn interface_style(dark: bool) -> UIUserInterfaceStyle {
    if dark {
        UIUserInterfaceStyle::Dark
    } else {
        UIUserInterfaceStyle::Light
    }
}

/// 浮层里的卷页控制器（搜索框那一行借用这个类时没有），和此刻要不要把页面上的触摸交给它。
struct OverlayState {
    pages: Option<Retained<UIPageViewController>>,
    capture: Cell<bool>,
    scrub: Cell<Option<Bounds<Pixels>>>,
}

define_class!(
    /// 盖在 Metal 视图上的透明浮层：点到空白处时 `hitTest` 返回 nil，触摸落回下面的 GPUI。
    /// 卷页接管触摸时，按钮以外的触摸都交给翻页控制器正显示的那页：控制器的拖动手势只认落在它自己视图里的触摸，
    /// 挂到 Metal 视图或更上层都不会开始；交给控制器的根视图也不行，那样每次拖动都被当成往回翻（原型实测）。
    #[unsafe(super(UIView))]
    #[thread_kind = MainThreadOnly]
    #[name = "LectioOverlay"]
    #[ivars = OverlayState]
    struct Overlay;

    impl Overlay {
        #[unsafe(method_id(hitTest:withEvent:))]
        fn hit_test(&self, point: CGPoint, event: Option<&UIEvent>) -> Option<Retained<UIView>> {
            let hit: Option<Retained<UIView>> =
                unsafe { msg_send![super(self), hitTest: point, withEvent: event] };
            self.touched(hit, point)
        }
    }
);

impl Overlay {
    /// 按钮拿到落在自己上面的触摸；其余的卷页接管时交给翻页控制器正显示的那页，否则落回 GPUI。
    fn touched(&self, hit: Option<Retained<UIView>>, point: CGPoint) -> Option<Retained<UIView>> {
        let pages = self.ivars().pages.as_ref();
        let button = hit.filter(|view| {
            !std::ptr::eq(&**view, &**self)
                && !pages
                    .and_then(|pages| pages.viewIfLoaded())
                    .is_some_and(|pages| view.isDescendantOfView(&pages))
        });
        let on_scrub = self.ivars().scrub.get().is_some_and(|area| {
            area.contains(&gpui::point(
                gpui::px(point.x as f32),
                gpui::px(point.y as f32),
            ))
        });
        if button.is_some() || on_scrub || !self.ivars().capture.get() {
            return button;
        }
        pages?.viewControllers()?.firstObject()?.viewIfLoaded()
    }
}

fn metal_view(window: &Window) -> Option<Retained<UIView>> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::UiKit(handle) = handle.as_raw() else {
        return None;
    };
    // SAFETY: gpui-pre-ios 交出来的窗口句柄就是它的 Metal 视图，窗口在它就在。
    unsafe { Retained::retain(handle.ui_view.as_ptr().cast::<UIView>()) }
}

fn attach(window: &Window, mtm: MainThreadMarker) -> Option<Views> {
    let metal = metal_view(window)?;
    let superview = metal.superview()?;
    let pages = unsafe {
        UIPageViewController::initWithTransitionStyle_navigationOrientation_options(
            UIPageViewController::alloc(mtm),
            UIPageViewControllerTransitionStyle::PageCurl,
            UIPageViewControllerNavigationOrientation::Horizontal,
            None,
        )
    };
    let overlay = Overlay::alloc(mtm).set_ivars(OverlayState {
        pages: Some(pages.clone()),
        capture: Cell::new(false),
        scrub: Cell::new(None),
    });
    let overlay: Retained<Overlay> =
        unsafe { msg_send![super(overlay), initWithFrame: metal.frame()] };
    let fill = UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight;
    overlay.setAutoresizingMask(fill);
    // 按钮的下拉菜单沿响应链找视图控制器来弹出。浮层是 Metal 视图的兄弟，不在 GPUI 控制器的视图里，
    // 没有自己的控制器时菜单根本不出来（原型实测）。也不挂成 GPUI 控制器的子控制器：那样子视图会落在父视图外面。
    let controller = UIViewController::new(mtm);
    controller.setView(Some(&overlay));
    superview.insertSubview_aboveSubview(&overlay, &metal);

    // 卷页控制器垫在按钮底下，平时藏着，由 GPUI 画静止的页面；卷页时露出来，卷的是 Reader 画好的整页图。
    let curl = CurlSource::alloc(mtm).set_ivars(CurlState {
        slots: RefCell::new(None),
        busy: Cell::new(false),
        forward: Cell::new(true),
    });
    let curl: Retained<CurlSource> = unsafe { msg_send![super(curl), init] };
    pages.setDataSource(Some(ProtocolObject::from_ref(&*curl)));
    pages.setDelegate(Some(ProtocolObject::from_ref(&*curl)));
    controller.addChildViewController(&pages);
    let pages_view = pages.view()?;
    pages_view.setFrame(overlay.bounds());
    pages_view.setAutoresizingMask(fill);
    pages_view.setHidden(true);
    overlay.addSubview(&pages_view);
    pages.didMoveToParentViewController(Some(&controller));
    // 控制器自己的点按只在页边翻页，不要它：点哪里做什么由 Reader 的三分区和引导条定。拖动手势留着。
    for recognizer in pages.gestureRecognizers() {
        if !recognizer.isKindOfClass(UIPanGestureRecognizer::class()) {
            recognizer.setEnabled(false);
        }
    }
    let tap = unsafe {
        UITapGestureRecognizer::initWithTarget_action(
            UITapGestureRecognizer::alloc(mtm),
            Some(&curl),
            Some(sel!(tapped:)),
        )
    };
    pages_view.addGestureRecognizer(&tap);
    // 页面上的长按交给 Reader（拖引导条、选字）：开始时翻页控制器的拖动让位。
    let press = unsafe {
        UILongPressGestureRecognizer::initWithTarget_action(
            UILongPressGestureRecognizer::alloc(mtm),
            Some(&curl),
            Some(sel!(pressed:)),
        )
    };
    press.setMinimumPressDuration(LONG_PRESS);
    pages_view.addGestureRecognizer(&press);

    let glass_button = |name: &str| {
        UIButton::buttonWithConfiguration_primaryAction(
            &glass_configuration(symbol(name, BUTTON_SYMBOL).as_deref(), mtm),
            None,
        )
    };
    let close = glass_button("xmark");
    highlights::accessibility_label(&close, "Close");
    close.addAction_forControlEvents(
        &action(|| emit(Event::CloseBook), mtm),
        UIControlEvents::PrimaryActionTriggered,
    );
    let bookmark = glass_button("bookmark");
    bookmark.addAction_forControlEvents(
        &action(
            || {
                light_impact();
                emit(Event::ToggleBookmark);
            },
            mtm,
        ),
        UIControlEvents::PrimaryActionTriggered,
    );
    let more = glass_button("ellipsis");
    highlights::accessibility_label(&more, "Menu");
    more.setShowsMenuAsPrimaryAction(true);
    // 菜单从底部的按钮往上长。默认顺序会把第一项翻到离按钮最近处，Apple 图书是 Line Guide 一排在最上面。
    more.setPreferredMenuElementOrder(UIContextMenuConfigurationElementOrder::Fixed);
    let back = UIButton::buttonWithConfiguration_primaryAction(
        &glass_configuration(None, mtm),
        Some(&action(|| emit(Event::ReturnFromJump), mtm)),
    );
    let comic_settings = glass_button("slider.horizontal.3");
    let comic_pages = glass_button("square.grid.2x2");
    let comic_search = glass_button("magnifyingglass");
    for (button, name, event) in [
        (&comic_settings, "Reading Settings", Event::OpenSettings),
        (&comic_pages, "Pages", Event::OpenContents),
        (&comic_search, "Search Book", Event::OpenSearch),
    ] {
        highlights::accessibility_label(button, name);
        button.addAction_forControlEvents(
            &action(move || emit(event.clone()), mtm),
            UIControlEvents::PrimaryActionTriggered,
        );
    }
    let comic_strip = comic::Strip::new(&overlay, mtm);
    for button in [
        &close,
        &bookmark,
        &more,
        &back,
        &comic_settings,
        &comic_pages,
        &comic_search,
    ] {
        button.setHidden(true);
        overlay.addSubview(button);
    }
    observe_environment(&superview);
    Some(Views {
        metal,
        overlay,
        _controller: controller,
        pages,
        curl,
        close,
        bookmark,
        more,
        comic_settings,
        comic_pages,
        comic_search,
        comic_strip,
        back,
        chrome: None,
        held_back: false,
    })
}

pub fn light_impact() {
    let Some(metal) = VIEWS.with(|views| Some(views.borrow().as_ref()?.metal.clone())) else {
        return;
    };
    let generator = UIImpactFeedbackGenerator::feedbackGeneratorWithStyle_forView(
        UIImpactFeedbackStyle::Light,
        &metal,
    );
    generator.impactOccurred();
}

/// 和 GPUI 那边（`reader::LONG_PRESS`）一样，按住这么久才算长按。
const LONG_PRESS: f64 = 0.5;
/// UIKit 代码翻页的卷曲要 430ms 左右，Apple 图书点按翻页约 280ms（录屏 6.12–6.48 秒）。
/// 卷页时把控制器视图图层的时钟调快，拖动跟着手指走，不受影响。
const TAP_CURL_SPEED: f32 = 1.55;
/// 往前翻完时，UIKit 在一帧里撤掉离开那页压在左边缘的阴影，Apple 图书是淡出的。
/// 照模拟器录屏量出的剖面重画一条，在这段时间里淡掉：左边 10 个像素（页边本身）以外，每 2pt 一个透明度。
/// 这道阴影不是纯黑：同一处在 Calm 上暗 38%、在 Quiet 上只暗 31%，两个主题一起拟合出来是
/// 35/255 的灰，两边的残差都在 2/255 以内（纯黑要差到 7/255）。
const EDGE_SHADOW: [f64; 26] = [
    0.472, 0.446, 0.417, 0.389, 0.353, 0.319, 0.289, 0.26, 0.235, 0.208, 0.184, 0.165, 0.145,
    0.128, 0.11, 0.096, 0.081, 0.067, 0.056, 0.044, 0.039, 0.029, 0.022, 0.015, 0.007, 0.0,
];
const EDGE_SHADOW_WHITE: f64 = 35.0 / 255.0;
const EDGE_SHADOW_LEFT: f64 = 10.0 / 3.0;
const EDGE_SHADOW_STEP: f64 = 2.0;
const EDGE_SHADOW_FADE: f64 = 0.12;

/// 翻页控制器手上的三页，以及向前、向后卷起时各自用到的背面。卷页落定后，Reader 换上新的三页之前往哪边都翻不动。
struct CurlSlots {
    current: Retained<UIViewController>,
    current_back: Option<Retained<UIViewController>>,
    before: Option<Retained<UIViewController>>,
    before_back: Option<Retained<UIViewController>>,
    after: Option<Retained<UIViewController>>,
}

struct CurlState {
    slots: RefCell<Option<CurlSlots>>,
    /// 一次卷页开始到 `hide_curl` 之间。这时不换页，也不开始新的卷页。
    busy: Cell<bool>,
    forward: Cell<bool>,
}

define_class!(
    /// 卷页控制器的数据源和代理，也接页面上的点按和长按。
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LectioCurl"]
    #[ivars = CurlState]
    struct CurlSource;

    unsafe impl NSObjectProtocol for CurlSource {}

    unsafe impl UIPageViewControllerDataSource for CurlSource {
        #[unsafe(method_id(pageViewController:viewControllerBeforeViewController:))]
        fn before(
            &self,
            _pages: &UIPageViewController,
            controller: &UIViewController,
        ) -> Option<Retained<UIViewController>> {
            self.neighbour(controller, false)
        }

        #[unsafe(method_id(pageViewController:viewControllerAfterViewController:))]
        fn after(
            &self,
            _pages: &UIPageViewController,
            controller: &UIViewController,
        ) -> Option<Retained<UIViewController>> {
            self.neighbour(controller, true)
        }
    }

    unsafe impl UIPageViewControllerDelegate for CurlSource {
        #[unsafe(method(pageViewController:willTransitionToViewControllers:))]
        fn will_transition(
            &self,
            pages: &UIPageViewController,
            pending: &NSArray<UIViewController>,
        ) {
            let forward = self.ivars().slots.borrow().as_ref().is_some_and(|slots| {
                slots.after.as_ref().is_some_and(|after| {
                    pending.iter().any(|page| std::ptr::eq(&*page, &**after))
                })
            });
            self.ivars().forward.set(forward);
            self.ivars().busy.set(true);
            if let Some(view) = pages.viewIfLoaded() {
                view.setHidden(false);
            }
            emit(Event::CurlBegan);
        }

        #[unsafe(method(pageViewController:didFinishAnimating:previousViewControllers:transitionCompleted:))]
        fn did_finish(
            &self,
            _pages: &UIPageViewController,
            _finished: bool,
            _previous: &NSArray<UIViewController>,
            completed: bool,
        ) {
            let forward = self.ivars().forward.get();
            if forward && completed {
                soften_edge_shadow();
            }
            emit(Event::CurlEnded { forward, completed });
        }
    }

    impl CurlSource {
        #[unsafe(method(tapped:))]
        fn tapped(&self, recognizer: &UITapGestureRecognizer) {
            let point = recognizer.locationInView(recognizer.view().as_deref());
            emit(Event::PageTap(point.x as f32, point.y as f32));
        }

        #[unsafe(method(pressed:))]
        fn pressed(&self, recognizer: &UILongPressGestureRecognizer) {
            let point = recognizer.locationInView(recognizer.view().as_deref());
            let press = match recognizer.state() {
                UIGestureRecognizerState::Began => Press::Began,
                UIGestureRecognizerState::Changed => Press::Moved,
                _ => Press::Ended,
            };
            emit(Event::PagePress(press, point.x as f32, point.y as f32));
        }
    }
);

impl CurlSource {
    fn neighbour(
        &self,
        controller: &UIViewController,
        forward: bool,
    ) -> Option<Retained<UIViewController>> {
        let slots = self.ivars().slots.borrow();
        let slots = slots.as_ref()?;
        let is = |page: &UIViewController| std::ptr::eq(page, controller);
        // 单页书脊下，UIKit 依次向数据源取背面和目标页。
        let (before, after) = if is(&slots.current) {
            (
                slots.before_back.as_ref().or(slots.before.as_ref()),
                slots.current_back.as_ref().or(slots.after.as_ref()),
            )
        } else if slots.current_back.as_deref().is_some_and(is) {
            (Some(&slots.current), slots.after.as_ref())
        } else if slots.before_back.as_deref().is_some_and(is) {
            (slots.before.as_ref(), Some(&slots.current))
        } else {
            return None;
        };
        if forward {
            after.cloned()
        } else {
            before.cloned()
        }
    }
}

define_class!(
    #[unsafe(super(UIView))]
    #[thread_kind = MainThreadOnly]
    #[name = "LectioCurlBack"]
    #[ivars = Retained<CGColor>]
    struct CurlBack;

    impl CurlBack {
        #[unsafe(method(didMoveToSuperview))]
        fn did_move_to_superview(&self) {
            let _: () = unsafe { msg_send![super(self), didMoveToSuperview] };
            let Some(parent) = self.superview() else {
                return;
            };
            let layer = parent.layer();
            if layer.filters().is_none() {
                return;
            }

            // UIKit 把背面放进自己的卷页图层，并在那里加高光。系统若改了内部滤镜，沿用它的默认高光。
            let key = objc2_foundation::ns_string!("filters.curl.inputBackColor1");
            let _ = objc2::exception::catch(AssertUnwindSafe(|| {
                if layer.valueForKeyPath(key).is_some() {
                    // SAFETY: 卷页滤镜接受作为 Objective-C 对象传入的 CGColor。
                    let color = Retained::as_ptr(self.ivars()).cast::<AnyObject>();
                    unsafe { layer.setValue_forKeyPath(color.as_ref(), key) };
                }
            }));
        }
    }
);

/// 卷页控制器和它的数据源。只短暂借用 `VIEWS`：交给 UIKit 的调用可能同步回调进来。
fn curl_views() -> Option<(Retained<UIPageViewController>, Retained<CurlSource>)> {
    VIEWS.with(|views| {
        let views = views.borrow();
        let views = views.as_ref()?;
        Some((views.pages.clone(), views.curl.clone()))
    })
}

/// 换上新的三页。卷页途中不换，返回 false。
pub fn set_curl_pages(curl_pages: CurlPages) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some((pages, curl)) = curl_views() else {
        return false;
    };
    if curl.ivars().busy.get() {
        return false;
    }
    let page = |image: &CGImage, back: Option<u32>| {
        let controller = UIViewController::new(mtm);
        let orientation = if back.is_some() {
            UIImageOrientation::UpMirrored
        } else {
            UIImageOrientation::Up
        };
        let image =
            UIImage::imageWithCGImage_scale_orientation(image, curl_pages.scale, orientation);
        let image_view = UIImageView::initWithImage(UIImageView::alloc(mtm), Some(&image));
        if let Some(view) = controller.view() {
            let view = if let Some(back) = back {
                let [_, red, green, blue] = back.to_be_bytes();
                let brighten = |channel: u8| channel.saturating_add(8);
                let rim = u32::from_be_bytes([0, brighten(red), brighten(green), brighten(blue)]);
                let highlight = unsafe { rgb(rim).CGColor() };
                let back_view = CurlBack::alloc(mtm).set_ivars(highlight);
                let back_view: Retained<CurlBack> =
                    unsafe { msg_send![super(back_view), initWithFrame: view.frame()] };
                back_view.setBackgroundColor(Some(&rgb(back)));
                controller.setView(Some(&back_view));
                image_view.setAlpha(0.16);
                back_view.into_super()
            } else {
                view
            };
            image_view.setFrame(view.bounds());
            image_view.setAutoresizingMask(
                UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight,
            );
            view.addSubview(&image_view);
        }
        controller
    };
    let slots = CurlSlots {
        current: page(&curl_pages.current, None),
        current_back: curl_pages
            .dark_back
            .filter(|_| curl_pages.after.is_some())
            .map(|back| page(&curl_pages.current, Some(back))),
        before: curl_pages.before.as_deref().map(|image| page(image, None)),
        before_back: curl_pages
            .before
            .as_deref()
            .zip(curl_pages.dark_back)
            .map(|(image, back)| page(image, Some(back))),
        after: curl_pages.after.as_deref().map(|image| page(image, None)),
    };
    let current = slots.current.clone();
    *curl.ivars().slots.borrow_mut() = Some(slots);
    // UIKit 单面卷页会给背面铺亮色。双面模式只在动画时需要传入背面，静止时仍只装正面。
    pages.setDoubleSided(curl_pages.dark_back.is_some());
    pages.setViewControllers_direction_animated_completion(
        Some(&NSArray::from_retained_slice(&[current])),
        UIPageViewControllerNavigationDirection::Forward,
        false,
        None,
    );
    true
}

/// 一次点按翻页的结果。
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum CurlTurn {
    Started,
    /// 还在卷上一页：手指拖起的卷页已经开始，`CurlBegan` 还没到 Reader。
    Busy,
    /// 那边没有页。
    NoPage,
}

/// 点按翻页：代码驱动的卷页。
pub fn curl_turn(forward: bool) -> CurlTurn {
    let Some((pages, curl)) = curl_views() else {
        return CurlTurn::NoPage;
    };
    let state = curl.ivars();
    if state.busy.get() {
        return CurlTurn::Busy;
    }
    let targets = state.slots.borrow().as_ref().and_then(|slots| {
        let (target, back) = if forward {
            (slots.after.as_ref(), slots.current_back.as_ref())
        } else {
            (slots.before.as_ref(), slots.before_back.as_ref())
        };
        let mut targets = vec![target?.clone()];
        targets.extend(back.cloned());
        Some(targets)
    });
    let (Some(targets), Some(view)) = (targets, pages.viewIfLoaded()) else {
        return CurlTurn::NoPage;
    };
    state.busy.set(true);
    state.forward.set(forward);
    view.setHidden(false);
    let layer: Retained<AnyObject> = unsafe { msg_send![&*view, layer] };
    let _: () = unsafe { msg_send![&*layer, setSpeed: TAP_CURL_SPEED] };
    let done = RcBlock::new(move |finished: Bool| {
        let _: () = unsafe { msg_send![&*layer, setSpeed: 1.0f32] };
        if forward && finished.as_bool() {
            soften_edge_shadow();
        }
        emit(Event::CurlEnded {
            forward,
            completed: finished.as_bool(),
        });
    });
    let direction = if forward {
        UIPageViewControllerNavigationDirection::Forward
    } else {
        UIPageViewControllerNavigationDirection::Reverse
    };
    pages.setViewControllers_direction_animated_completion(
        Some(&NSArray::from_retained_slice(&targets)),
        direction,
        true,
        Some(&done),
    );
    CurlTurn::Started
}

/// 卷页落定、GPUI 已经画出同样的页面之后，藏起翻页控制器。
pub fn hide_curl() {
    let Some((pages, curl)) = curl_views() else {
        return;
    };
    curl.ivars().busy.set(false);
    if let Some(view) = pages.viewIfLoaded() {
        view.setHidden(true);
    }
}

/// 卷页时页面上的触摸归翻页控制器，否则归 GPUI。
pub fn set_curl_capture(capture: bool) {
    VIEWS.with(|views| {
        if let Some(views) = views.borrow().as_ref() {
            views.overlay.ivars().capture.set(capture);
        }
    });
}

fn soften_edge_shadow() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some((overlay, pages)) = VIEWS.with(|views| {
        let views = views.borrow();
        let views = views.as_ref()?;
        Some((views.overlay.clone(), views.pages.view()?))
    }) else {
        return;
    };
    let width = EDGE_SHADOW_STEP * (EDGE_SHADOW.len() - 1) as f64;
    // 一点高的横条，每个设备像素一列，照 CAGradientLayer 在均匀分布的色标之间线性插值。
    let renderer = UIGraphicsImageRenderer::initWithSize(
        UIGraphicsImageRenderer::alloc(),
        CGSize::new(width, 1.0),
    );
    let scale = overlay
        .window()
        .map_or(3.0, |window| window.screen().scale());
    let columns = (width * scale).round() as usize;
    let draw = RcBlock::new(move |_: NonNull<UIGraphicsImageRendererContext>| {
        let last = EDGE_SHADOW.len() - 1;
        for column in 0..columns {
            let at = (column as f64 + 0.5) / columns as f64 * last as f64;
            let (index, t) = (at.floor() as usize, at.fract());
            let next = EDGE_SHADOW[(index + 1).min(last)];
            let alpha = EDGE_SHADOW[index] + (next - EDGE_SHADOW[index]) * t;
            UIColor::colorWithWhite_alpha(EDGE_SHADOW_WHITE, alpha).setFill();
            UIBezierPath::bezierPathWithRect(CGRect::new(
                CGPoint::new(column as f64 / scale, 0.0),
                CGSize::new(1.0 / scale, 1.0),
            ))
            .fill();
        }
    });
    // SAFETY: 绘制块只在这次调用里同步执行。
    let image = unsafe { renderer.imageWithActions(RcBlock::as_ptr(&draw)) };
    let shadow = UIImageView::initWithImage(UIImageView::alloc(mtm), Some(&image));
    shadow.setFrame(CGRect::new(
        CGPoint::new(EDGE_SHADOW_LEFT, 0.0),
        CGSize::new(width, overlay.bounds().size.height),
    ));
    overlay.insertSubview_aboveSubview(&shadow, &pages);
    let fading = shadow.clone();
    let fade = RcBlock::new(move || fading.setAlpha(0.0));
    let removed = shadow.clone();
    let remove = RcBlock::new(move |_: Bool| removed.removeFromSuperview());
    UIView::animateWithDuration_delay_options_animations_completion(
        EDGE_SHADOW_FADE,
        0.0,
        UIViewAnimationOptions::CurveLinear,
        &fade,
        Some(&remove),
        mtm,
    );
}

/// “…”菜单，照录屏第 16 秒：上面一排 Line Guide、Share，下面 Contents、Search Book、Themes & Settings。
/// Line Guide 开着时那一项展开成子菜单（录屏第 24 秒）：压暗档位和 Turn Off Line Guide。
fn more_menu(
    line_guide: Option<Dimming>,
    mut items: Vec<Retained<UIMenuElement>>,
    mtm: MainThreadMarker,
) -> Retained<UIMenu> {
    let line_guide = match line_guide {
        None => Retained::into_super(menu_item(
            "Line Guide",
            LINE_GUIDE_SYMBOL,
            Event::LineGuideOn,
            mtm,
        )),
        Some(current) => {
            let levels: Vec<Retained<UIMenuElement>> = [
                (Dimming::High, "High"),
                (Dimming::Medium, "Medium"),
                (Dimming::Low, "Low"),
                (Dimming::None, "None"),
            ]
            .into_iter()
            .map(|(dimming, title)| {
                let item = menu_item(title, "", Event::Dimming(dimming), mtm);
                if dimming == current {
                    item.setState(UIMenuElementState::On);
                }
                Retained::into_super(item)
            })
            .collect();
            let section = |title: &str, children: &[Retained<UIMenuElement>]| {
                Retained::into_super(UIMenu::menuWithTitle_image_identifier_options_children(
                    &NSString::from_str(&tr(title)),
                    None,
                    None,
                    UIMenuOptions::DisplayInline,
                    &NSArray::from_retained_slice(children),
                    mtm,
                ))
            };
            let turn_off = menu_item("Turn Off Line Guide", "", Event::LineGuideOff, mtm);
            Retained::into_super(UIMenu::menuWithTitle_image_identifier_options_children(
                &NSString::from_str(&tr("Line Guide")),
                symbol(LINE_GUIDE_SYMBOL, MENU_SYMBOL).as_deref(),
                None,
                UIMenuOptions::empty(),
                &NSArray::from_retained_slice(&[
                    section("Background Dimming", &levels),
                    section("", &[Retained::into_super(turn_off)]),
                ]),
                mtm,
            ))
        }
    };
    let row = UIMenu::menuWithTitle_image_identifier_options_children(
        &NSString::new(),
        None,
        None,
        UIMenuOptions::DisplayInline,
        &NSArray::from_retained_slice(&[
            line_guide,
            Retained::into_super(menu_item("Share", "square.and.arrow.up", Event::Share, mtm)),
        ]),
        mtm,
    );
    row.setPreferredElementSize(UIMenuElementSize::Medium);
    items.insert(0, Retained::into_super(row));
    items.extend([
        Retained::into_super(menu_item(
            "Contents",
            "list.bullet.rectangle.portrait",
            Event::OpenContents,
            mtm,
        )),
        Retained::into_super(menu_item(
            "Search Book",
            "magnifyingglass",
            Event::OpenSearch,
            mtm,
        )),
        Retained::into_super(menu_item(
            listening::TITLE,
            "headphones",
            Event::Listening(listening::Command::Open),
            mtm,
        )),
        Retained::into_super(menu_item(
            "Themes & Settings",
            "textformat.size",
            Event::OpenSettings,
            mtm,
        )),
    ]);
    UIMenu::menuWithChildren(&NSArray::from_retained_slice(&items), mtm)
}

fn direction_menu(
    direction_override: Option<PageDirection>,
    mtm: MainThreadMarker,
) -> Retained<UIMenu> {
    let directions = [
        (None, "Follow Book"),
        (Some(PageDirection::Ltr), "Left to Right"),
        (Some(PageDirection::Rtl), "Right to Left"),
    ]
    .map(|(direction, title)| {
        let item = menu_item(title, "", Event::SetPageDirection(direction), mtm);
        if direction_override == direction {
            item.setState(UIMenuElementState::On);
        }
        Retained::into_super(item)
    });
    UIMenu::menuWithTitle_image_identifier_options_children(
        &NSString::from_str(&tr("Page Direction")),
        symbol("arrow.left.arrow.right", MENU_SYMBOL).as_deref(),
        None,
        UIMenuOptions::empty(),
        &NSArray::from_retained_slice(&directions),
        mtm,
    )
}

fn pdf_menu(
    contents: bool,
    current: Appearance,
    mut items: Vec<Retained<UIMenuElement>>,
    mtm: MainThreadMarker,
) -> Retained<UIMenu> {
    if contents {
        items.push(Retained::into_super(menu_item(
            "Contents",
            "list.bullet.rectangle.portrait",
            Event::OpenContents,
            mtm,
        )));
    }
    for (appearance, label) in [
        (Appearance::Light, "Light"),
        (Appearance::Dark, "Dark"),
        (Appearance::MatchDevice, "Match Device"),
    ] {
        let item = menu_item(
            label,
            appearance_symbol(appearance),
            Event::Appearance(appearance),
            mtm,
        );
        if appearance == current {
            item.setState(UIMenuElementState::On);
        }
        items.push(Retained::into_super(item));
    }
    UIMenu::menuWithChildren(&NSArray::from_retained_slice(&items), mtm)
}

const LINE_GUIDE_SYMBOL: &str = "text.line.magnify";

/// `symbol` 为空时不带图标。
fn menu_item(title: &str, symbol: &str, event: Event, mtm: MainThreadMarker) -> Retained<UIAction> {
    let handler = RcBlock::new(move |_: NonNull<UIAction>| emit(event.clone()));
    let image = if symbol.is_empty() {
        None
    } else {
        self::symbol(symbol, MENU_SYMBOL)
    };
    unsafe {
        UIAction::actionWithTitle_image_identifier_handler(
            &NSString::from_str(&tr(title)),
            image.as_deref(),
            None,
            RcBlock::as_ptr(&handler),
            mtm,
        )
    }
}

pub(crate) fn action(handler: impl Fn() + 'static, mtm: MainThreadMarker) -> Retained<UIAction> {
    let block = RcBlock::new(move |_: NonNull<UIAction>| handler());
    unsafe { UIAction::actionWithHandler(RcBlock::as_ptr(&block), mtm) }
}

/// 界面栏按钮上的图标，量自 t010：✕ 宽约 17pt，书签高约 23pt。
const BUTTON_SYMBOL: f64 = 18.0;
/// 菜单里的图标跟着菜单字号走，交给系统定。
const MENU_SYMBOL: f64 = 0.0;

/// SF Symbol。按英文取图：App 的开发语言是中文，不指定时 textformat.size 会变成“大小”，录屏里是“AA”。
/// `point_size` 为 0 时用系统默认大小。
pub(crate) fn symbol(name: &str, point_size: f64) -> Option<Retained<UIImage>> {
    let english = UIImageSymbolConfiguration::configurationWithLocale(Some(
        &NSLocale::localeWithLocaleIdentifier(&NSString::from_str("en")),
    ));
    let configuration = if point_size > 0.0 {
        english.configurationByApplyingConfiguration(Some(
            &UIImageSymbolConfiguration::configurationWithPointSize_weight(
                point_size,
                UIImageSymbolWeight::Regular,
            ),
        ))
    } else {
        Retained::into_super(english)
    };
    UIImage::systemImageNamed_withConfiguration(&NSString::from_str(name), Some(&configuration))
}

pub(crate) fn glass_configuration(
    image: Option<&UIImage>,
    mtm: MainThreadMarker,
) -> Retained<UIButtonConfiguration> {
    let configuration = UIButtonConfiguration::glassButtonConfiguration(mtm);
    configuration.setImage(image);
    configuration
}

/// 系统分享面板，分享 `text`。在 iPhone 上它总是从底部弹出，不需要锚点。
pub fn share(text: &str) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(mut presenter) = root_controller() else {
        return;
    };
    while let Some(presented) = presenter.presentedViewController() {
        presenter = presented;
    }
    let items: Retained<NSArray<AnyObject>> =
        NSArray::from_retained_slice(&[Retained::into_super(Retained::into_super(
            NSString::from_str(text),
        ))]);
    let sheet = unsafe {
        UIActivityViewController::initWithActivityItems_applicationActivities(
            UIActivityViewController::alloc(mtm),
            &items,
            None,
        )
    };
    presenter.presentViewController_animated_completion(&sheet, true, None);
}

// 目录面板，量自录屏第 30、34 秒（t030、t034）。面板顶边在 y≈63，以下坐标都相对面板左上角：
// ✕ 圆心 (41, 41)；书名中心 y=34，“Page 5 of 702”中心 y=50；分段控件 x 25–415、中心 y=89、高 31；
// 列表从 y=117 起，滚上去的行在这里齐齐切掉，没有渐隐也没有分隔线；行高 52，文字左缘 25，页码右缘 x=407，分隔线 x 25–415，当前章的底色左右各缩进 12、圆角 14。
// 书签卡片高 71、左右缩进 8、彼此隔 8、圆角 20；标题 17pt、中心离卡片顶 27；日期 15pt、中心离卡片顶 49；
// 页码右缘离卡片右边 19。
const SHEET_TOP: f64 = 63.0;
const SHEET_CLOSE: (f64, f64) = (42.0, 41.0);
const SHEET_TITLE_Y: f64 = 34.0;
const SHEET_POSITION_Y: f64 = 50.0;
const LIST_INSET: f64 = 25.0;
const PAGE_TRAILING: f64 = 33.0;
const SEGMENTS_Y: f64 = 89.0;
const SEGMENTS_HEIGHT: f64 = 31.0;
const LIST_TOP: f64 = 117.0;
/// 列表最后一行下面留出主屏指示条的位置。
const LIST_BOTTOM: f64 = 40.0;
const ROW: f64 = 52.0;
const CARD: f64 = 71.0;
const CARD_INSET: f64 = 8.0;

/// 弹出着的面板，同一时间只有一个。关面板时从这里取出来，只关它自己。
struct Sheet {
    controller: Retained<UIViewController>,
    // 展示代理、数据源都是 UIKit 的弱引用，得有人拿着。
    _delegate: Retained<SheetDelegate>,
    content: SheetContent,
}

enum SheetContent {
    Comic,
    ComicSettings {
        direction_button: Retained<UIButton>,
    },
    Contents {
        list: Retained<ContentsList>,
        table: Retained<UITableView>,
        position: Retained<UILabel>,
    },
    Settings {
        views: SettingsViews,
        shown: Settings,
    },
    Search {
        list: Retained<SearchList>,
        table: Retained<UITableView>,
        bar: SearchBar,
    },
    Note {
        dark: bool,
    },
}

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Chapters,
    Bookmarks,
    Highlights,
}

struct ListState {
    contents: RefCell<Contents>,
    tab: Cell<Tab>,
    multiselect: Weak<UIButton>,
    delete: Weak<UIButton>,
    share: Weak<UIButton>,
}

define_class!(
    /// 目录列表的数据源和代理。UIKit 随时会来要行，所以它留着面板正显示的那份内容。
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LectioContentsList"]
    #[ivars = ListState]
    struct ContentsList;

    unsafe impl NSObjectProtocol for ContentsList {}

    unsafe impl UITableViewDataSource for ContentsList {
        #[unsafe(method(tableView:numberOfRowsInSection:))]
        fn rows(&self, _table: &UITableView, _section: NSInteger) -> NSInteger {
            let contents = self.ivars().contents.borrow();
            let rows = match self.ivars().tab.get() {
                Tab::Chapters => contents.chapters.len(),
                Tab::Bookmarks => contents.bookmarks.len(),
                Tab::Highlights => contents.highlights.len(),
            };
            rows as NSInteger
        }

        #[unsafe(method_id(tableView:cellForRowAtIndexPath:))]
        fn cell(&self, table: &UITableView, index_path: &NSIndexPath) -> Retained<UITableViewCell> {
            let mtm = self.mtm();
            let contents = self.ivars().contents.borrow();
            let row = index_path.row() as usize;
            let cell = match self.ivars().tab.get() {
                Tab::Chapters => contents.chapters.get(row).map(|chapter| {
                    chapter_cell(chapter, contents.current_chapter == Some(row), mtm)
                }),
                Tab::Bookmarks => contents
                    .bookmarks
                    .get(row)
                    .map(|card| bookmark_cell(card, mtm)),
                Tab::Highlights => contents
                    .highlights
                    .get(row)
                    .map(|card| highlights::highlight_cell(card, table, mtm)),
            };
            cell.unwrap_or_else(|| UITableViewCell::new(mtm))
        }
    }

    unsafe impl UIScrollViewDelegate for ContentsList {}

    unsafe impl UITableViewDelegate for ContentsList {
        #[unsafe(method(tableView:heightForRowAtIndexPath:))]
        fn height(&self, table: &UITableView, index_path: &NSIndexPath) -> CGFloat {
            if self.ivars().tab.get() != Tab::Highlights {
                return table.rowHeight();
            }
            self.ivars()
                .contents
                .borrow()
                .highlights
                .get(index_path.row() as usize)
                .map_or(CARD + CARD_INSET, |card| {
                    highlights::highlight_row_height(card, table, self.mtm())
                })
        }

        #[unsafe(method(tableView:didSelectRowAtIndexPath:))]
        fn select(&self, table: &UITableView, index_path: &NSIndexPath) {
            if table.isEditing() {
                update_contents_actions(self, table);
                return;
            }
            table.deselectRowAtIndexPath_animated(index_path, true);
            let row = index_path.row() as usize;
            let event = {
                let contents = self.ivars().contents.borrow();
                match self.ivars().tab.get() {
                    Tab::Chapters => contents.chapters.get(row).map(|_| Event::JumpChapter(row)),
                    Tab::Bookmarks => contents
                        .bookmarks
                        .get(row)
                        .map(|card| Event::Jump(card.target)),
                    Tab::Highlights => contents
                        .highlights
                        .get(row)
                        .map(|card| Event::Jump(card.location.target)),
                }
            };
            if let Some(event) = event {
                emit(event);
            }
        }

        #[unsafe(method(tableView:didDeselectRowAtIndexPath:))]
        fn deselect(&self, table: &UITableView, _index_path: &NSIndexPath) {
            update_contents_actions(self, table);
        }
    }
);

define_class!(
    /// 面板的展示代理：用户把面板拖下去关掉时告诉 Reader。代码关面板时 UIKit 不调它。
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LectioSheetDelegate"]
    struct SheetDelegate;

    unsafe impl NSObjectProtocol for SheetDelegate {}

    unsafe impl UIAdaptivePresentationControllerDelegate for SheetDelegate {
        #[unsafe(method(presentationControllerDidDismiss:))]
        fn did_dismiss(&self, _presentation: &UIPresentationController) {
            emit(Event::SheetDismissed);
        }
    }
);

/// 从底部弹出目录面板：标题和页码，Chapters / Bookmarks / Highlights 三个页签，下面是列表。
/// 页签只活在分段控件里，每次打开都从目录开始，当前章停在第三行。
pub fn open_contents(contents: Contents) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(root) = root_controller() else {
        return;
    };
    let Some(root_view) = root.view() else {
        return;
    };
    let controller = UIViewController::new(mtm);
    let Some(view) = controller.view() else {
        return;
    };
    // 先按面板将来的大小摆好，弹出前就能算出列表的初始位置。
    let width = root_view.bounds().size.width;
    view.setFrame(CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(width, root_view.bounds().size.height - SHEET_TOP),
    ));
    set_sheet_appearance(&controller, contents.dark);
    // 面板自带的底色跟着弹出它的那一侧（浅色），深色主题下得自己铺一层，不然白底白字。
    view.setBackgroundColor(Some(&UIColor::systemBackgroundColor()));

    let chapters_only = contents.chapters_only;
    let list_top = if chapters_only { 94.0 } else { LIST_TOP };
    let table = UITableView::initWithFrame_style(
        UITableView::alloc(mtm),
        CGRect::new(
            CGPoint::new(0.0, list_top),
            CGSize::new(width, view.bounds().size.height - list_top),
        ),
        UITableViewStyle::Plain,
    );
    table.setAutoresizingMask(
        UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight,
    );
    table.setBackgroundColor(Some(&UIColor::clearColor()));
    table.setContentInsetAdjustmentBehavior(UIScrollViewContentInsetAdjustmentBehavior::Never);
    let insets = UIEdgeInsets {
        top: 0.0,
        left: 0.0,
        bottom: LIST_BOTTOM,
        right: 0.0,
    };
    table.setContentInset(insets);
    table.setVerticalScrollIndicatorInsets(insets);
    table.setEstimatedRowHeight(0.0);
    table.setAllowsMultipleSelectionDuringEditing(true);
    table.topEdgeEffect().setHidden(true);
    table.setSeparatorInset(UIEdgeInsets {
        top: 0.0,
        left: LIST_INSET,
        bottom: 0.0,
        right: LIST_INSET,
    });
    let title = contents.title.clone();
    let position = contents.position;
    let multiselect = UIButton::new(mtm);
    let delete = UIButton::new(mtm);
    let share_selected = UIButton::new(mtm);
    let list = ContentsList::alloc(mtm).set_ivars(ListState {
        contents: RefCell::new(contents),
        tab: Cell::new(Tab::Chapters),
        multiselect: Weak::new(&multiselect),
        delete: Weak::new(&delete),
        share: Weak::new(&share_selected),
    });
    let list: Retained<ContentsList> = unsafe { msg_send![super(list), init] };
    table.setDataSource(Some(ProtocolObject::from_ref(&*list)));
    // SAFETY: `list` 由 SHEET 拿着，活得比面板长。
    unsafe { table.setDelegate(Some(ProtocolObject::from_ref(&*list))) };
    view.addSubview(&table);

    let header = UIView::initWithFrame(
        UIView::alloc(mtm),
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, list_top)),
    );
    header.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth);

    let close = UIButton::buttonWithConfiguration_primaryAction(
        &glass_configuration(symbol("xmark", BUTTON_SYMBOL).as_deref(), mtm),
        Some(&action(|| emit(Event::CloseSheet), mtm)),
    );
    highlights::accessibility_label(&close, "Close");
    close.setFrame(CGRect::new(
        CGPoint::new(SHEET_CLOSE.0 - 22.0, SHEET_CLOSE.1 - 22.0),
        CGSize::new(44.0, 44.0),
    ));
    header.addSubview(&close);

    multiselect.setFrame(CGRect::new(
        CGPoint::new(width - SHEET_CLOSE.0 - 22.0, SHEET_CLOSE.1 - 22.0),
        CGSize::new(44.0, 44.0),
    ));
    multiselect.setAutoresizingMask(UIViewAutoresizing::FlexibleLeftMargin);
    {
        let (list, table) = (list.clone(), table.clone());
        multiselect.addAction_forControlEvents(
            &action(
                move || set_contents_editing(&list, &table, !table.isEditing()),
                mtm,
            ),
            UIControlEvents::TouchUpInside,
        );
    }
    header.addSubview(&multiselect);

    let trash = symbol("trash", BUTTON_SYMBOL).map(|image| {
        image.imageWithTintColor_renderingMode(
            &UIColor::systemRedColor(),
            UIImageRenderingMode::AlwaysOriginal,
        )
    });
    delete.setConfiguration(Some(&glass_configuration(trash.as_deref(), mtm)));
    highlights::accessibility_label(&delete, "Delete Selected");
    delete.setFrame(CGRect::new(
        CGPoint::new(width - 64.0, view.bounds().size.height - 78.0),
        CGSize::new(44.0, 44.0),
    ));
    delete.setAutoresizingMask(
        UIViewAutoresizing::FlexibleLeftMargin | UIViewAutoresizing::FlexibleTopMargin,
    );
    {
        let (list, table) = (list.clone(), table.clone());
        delete.addAction_forControlEvents(
            &action(move || delete_contents_selection(&list, &table), mtm),
            UIControlEvents::TouchUpInside,
        );
    }
    share_selected.setConfiguration(Some(&glass_configuration(
        symbol("square.and.arrow.up", BUTTON_SYMBOL).as_deref(),
        mtm,
    )));
    highlights::accessibility_label(&share_selected, "Share Selected");
    share_selected.setFrame(CGRect::new(
        CGPoint::new(width - 116.0, view.bounds().size.height - 78.0),
        CGSize::new(44.0, 44.0),
    ));
    share_selected.setAutoresizingMask(
        UIViewAutoresizing::FlexibleLeftMargin | UIViewAutoresizing::FlexibleTopMargin,
    );
    {
        let (list, table) = (list.clone(), table.clone());
        share_selected.addAction_forControlEvents(
            &action(move || share_contents_selection(&list, &table), mtm),
            UIControlEvents::TouchUpInside,
        );
    }

    let title = label(
        &title,
        15.0,
        unsafe { UIFontWeightSemibold },
        &UIColor::labelColor(),
        mtm,
    );
    let position_label = label(
        "",
        13.0,
        unsafe { UIFontWeightRegular },
        &UIColor::labelColor(),
        mtm,
    );
    for (label, center_y) in [(&title, SHEET_TITLE_Y), (&position_label, SHEET_POSITION_Y)] {
        label.setFrame(CGRect::new(
            CGPoint::new(90.0, center_y - 10.0),
            CGSize::new(width - 180.0, 20.0),
        ));
        label.setTextAlignment(NSTextAlignment::Center);
        label.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth);
        header.addSubview(label);
    }
    set_position(&position_label, position);

    let tabs = [
        (Tab::Chapters, "Chapters"),
        (Tab::Bookmarks, "Bookmarks"),
        (Tab::Highlights, "Highlights"),
    ];
    let actions: Vec<Retained<UIAction>> = tabs
        .into_iter()
        .map(|(tab, title)| {
            let (list, table) = (list.clone(), table.clone());
            let handler = RcBlock::new(move |_: NonNull<UIAction>| {
                list.ivars().tab.set(tab);
                set_contents_editing(&list, &table, false);
                scroll_home(&list, &table);
            });
            unsafe {
                UIAction::actionWithTitle_image_identifier_handler(
                    &NSString::from_str(&tr(title)),
                    None,
                    None,
                    RcBlock::as_ptr(&handler),
                    mtm,
                )
            }
        })
        .collect();
    let segments = UISegmentedControl::initWithFrame_actions(
        UISegmentedControl::alloc(mtm),
        CGRect::new(
            CGPoint::new(LIST_INSET, SEGMENTS_Y - SEGMENTS_HEIGHT / 2.0),
            CGSize::new(width - 2.0 * LIST_INSET, SEGMENTS_HEIGHT),
        ),
        &NSArray::from_retained_slice(&actions),
    );
    segments.setSelectedSegmentIndex(0);
    segments.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth);
    if !chapters_only {
        header.addSubview(&segments);
    }
    view.addSubview(&header);
    view.addSubview(&delete);
    view.addSubview(&share_selected);

    set_contents_editing(&list, &table, false);
    scroll_home(&list, &table);

    present(
        &root,
        &controller,
        SheetContent::Contents {
            list,
            table,
            position: position_label,
        },
        mtm,
    );
}

/// 记下面板，接上拖下去关面板的通知，再弹出来。
fn present(
    root: &UIViewController,
    controller: &Retained<UIViewController>,
    content: SheetContent,
    mtm: MainThreadMarker,
) {
    let delegate: Retained<SheetDelegate> = unsafe { msg_send![SheetDelegate::alloc(mtm), init] };
    if let Some(presentation) = controller.presentationController() {
        // SAFETY: `delegate` 由 SHEET 拿着，活得比面板长。
        unsafe { presentation.setDelegate(Some(ProtocolObject::from_ref(&*delegate))) };
    }
    SHEET.with(|slot| {
        *slot.borrow_mut() = Some(Sheet {
            controller: controller.clone(),
            _delegate: delegate,
            content,
        });
    });
    root.presentViewController_animated_completion(controller, true, None);
}

/// 面板开着时每帧调用；和上次显示的一样就什么都不做。只刷新内容，不动滚动位置和页签。
pub fn update_contents(contents: &Contents) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some((controller, list, table, position)) = SHEET.with(|slot| {
        let slot = slot.borrow();
        let sheet = slot.as_ref()?;
        let SheetContent::Contents {
            list,
            table,
            position,
        } = &sheet.content
        else {
            return None;
        };
        Some((
            sheet.controller.clone(),
            list.clone(),
            table.clone(),
            position.clone(),
        ))
    }) else {
        return;
    };
    let previous = {
        let mut shown = list.ivars().contents.borrow_mut();
        if *shown == *contents {
            return;
        }
        std::mem::replace(&mut *shown, contents.clone())
    };
    if previous.position != contents.position {
        set_position(&position, contents.position);
    }
    if previous.dark != contents.dark {
        set_sheet_appearance(&controller, contents.dark);
    }
    let changed = match list.ivars().tab.get() {
        Tab::Chapters => {
            previous.chapters != contents.chapters
                || previous.current_chapter != contents.current_chapter
        }
        Tab::Bookmarks => previous.bookmarks != contents.bookmarks,
        Tab::Highlights => previous.highlights != contents.highlights,
    };
    if changed {
        reload(&list, &table, mtm);
    }
}

/// 关掉开着的面板。两次关（先点 ✕ 再收到拖下去的通知，或者反过来）时第二次什么都不做；
/// 面板已经被拖下去时它不再有 presenting，也什么都不做。只关它自己，不碰别的弹出层。
pub fn close_sheet() {
    let Some(sheet) = SHEET.with(|slot| slot.borrow_mut().take()) else {
        return;
    };
    let Some(presenting) = sheet.controller.presentingViewController() else {
        return;
    };
    let ours = presenting
        .presentedViewController()
        .is_some_and(|presented| {
            Retained::as_ptr(&presented) == Retained::as_ptr(&sheet.controller)
        });
    if ours {
        presenting.dismissViewControllerAnimated_completion(true, None);
    }
}

// 搜索面板，量自录屏第 38.5–48.4 秒（f038500、f043750、f046000，crops/search_*）。面板顶边 y≈63，以下相对面板：
// 标题“Search Book”17pt 中心 y=42；标题下 y=74 一条分隔线，列表从这里起。
// 结果行：章名 15pt 粗体，中心离行顶 33；页码灰色，右缘离屏幕右边 37；句子 15pt，首行中心离行顶 58，
// 末行中心离下一条分隔线 30；文字左缘 36，分隔线 x 36–420。“Searching...”一行高 68。
// 搜索框是玻璃胶囊，高 48：空闲时 x 28–412、底边离屏幕底 28；有字或在输入时右边让出一个 48 的玻璃 ✕，隔 12；
// 键盘起来时左右缩到 8，底边在键盘顶上 8。框里放大镜中心离左边 21，文字从 42 起，麦克风中心离右边 29，⊗ 离右边 24。
const SEARCH_TITLE_Y: f64 = 42.0;
const SEARCH_LIST_TOP: f64 = 74.0;
const RESULT_INSET: f64 = 36.0;
const RESULT_SEPARATOR_TRAILING: f64 = 20.0;
const RESULT_PAGE_TRAILING: f64 = 37.0;
const RESULT_TITLE_TOP: f64 = 22.0;
const RESULT_SENTENCE_TOP: f64 = 47.0;
const RESULT_BOTTOM: f64 = 23.0;
const STATUS_ROW: f64 = 68.0;
const RECENT_ROW: f64 = 48.0;
const RECENT_HEADER: f64 = 56.0;
const SEARCH_BAR: f64 = 48.0;
const SEARCH_INSET: f64 = 28.0;
const SEARCH_EDITING_INSET: f64 = 8.0;
const SEARCH_GAP: f64 = 12.0;
const ABOVE_KEYBOARD: f64 = 8.0;
const SEARCH_TEXT_X: f64 = 42.0;

/// 搜索框和它旁边的 ✕。框里的几样东西跟着框的宽度伸缩，框和 ✕ 的位置由 `lay_out_search_bar` 摆。
#[derive(Clone)]
struct SearchBar {
    sheet: Retained<UIView>,
    glass: Retained<UIVisualEffectView>,
    field: Retained<UITextField>,
    mic: Retained<UIButton>,
    clear: Retained<UIButton>,
    close: Retained<UIButton>,
}

define_class!(
    /// 搜索列表的数据源和代理：第 0 节是结果（没有查询时是最近搜索），第 1 节是“Searching...”或“No Results”。
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LectioSearchList"]
    #[ivars = RefCell<Search>]
    struct SearchList;

    unsafe impl NSObjectProtocol for SearchList {}

    unsafe impl UITableViewDataSource for SearchList {
        #[unsafe(method(numberOfSectionsInTableView:))]
        fn sections(&self, _table: &UITableView) -> NSInteger {
            2
        }

        #[unsafe(method(tableView:numberOfRowsInSection:))]
        fn rows(&self, _table: &UITableView, section: NSInteger) -> NSInteger {
            let search = self.ivars().borrow();
            let rows = match section {
                0 if search.query.is_empty() => search.recent.len(),
                0 => search.results.len(),
                _ => usize::from(has_status_row(&search)),
            };
            rows as NSInteger
        }

        #[unsafe(method_id(tableView:cellForRowAtIndexPath:))]
        fn cell(&self, table: &UITableView, index_path: &NSIndexPath) -> Retained<UITableViewCell> {
            let mtm = self.mtm();
            let search = self.ivars().borrow();
            let width = table.bounds().size.width;
            let row = index_path.row() as usize;
            let cell = match index_path.section() {
                0 if search.query.is_empty() => {
                    search.recent.get(row).map(|query| recent_cell(query, mtm))
                }
                0 => search
                    .results
                    .get(row)
                    .map(|result| result_cell(result, width, mtm)),
                _ => Some(status_cell(search.searching, width, mtm)),
            };
            cell.unwrap_or_else(|| UITableViewCell::new(mtm))
        }
    }

    unsafe impl UIScrollViewDelegate for SearchList {}

    unsafe impl UITableViewDelegate for SearchList {
        #[unsafe(method(tableView:heightForRowAtIndexPath:))]
        fn height(&self, table: &UITableView, index_path: &NSIndexPath) -> CGFloat {
            let search = self.ivars().borrow();
            match index_path.section() {
                0 if search.query.is_empty() => RECENT_ROW,
                0 => search.results.get(index_path.row() as usize).map_or(0.0, |result| {
                    RESULT_SENTENCE_TOP
                        + sentence_height(result, table.bounds().size.width, self.mtm())
                        + RESULT_BOTTOM
                }),
                _ => STATUS_ROW,
            }
        }

        #[unsafe(method(tableView:didSelectRowAtIndexPath:))]
        fn select(&self, table: &UITableView, index_path: &NSIndexPath) {
            table.deselectRowAtIndexPath_animated(index_path, true);
            if index_path.section() != 0 {
                return;
            }
            let row = index_path.row() as usize;
            let event = {
                let search = self.ivars().borrow();
                if search.query.is_empty() {
                    search.recent.get(row).cloned().map(Event::Search)
                } else {
                    search
                        .results
                        .get(row)
                        .map(|result| Event::OpenHit(result.target, result.end))
                }
            };
            let Some(event) = event else {
                return;
            };
            // 点最近搜索：查询填回框里再搜一遍。
            if let (Event::Search(query), Some(bar)) = (&event, search_bar()) {
                bar.field.setText(Some(&NSString::from_str(query)));
                bar.field.resignFirstResponder();
                lay_out_search_bar(&bar);
            }
            emit(event);
        }
    }
);

fn has_status_row(search: &Search) -> bool {
    !search.query.is_empty() && (search.searching || search.results.is_empty())
}

/// 从底部弹出搜索面板：标题，下面是列表，底部是玻璃搜索框。框不自动聚焦：录屏里面板落定后
/// 框在底部停了半秒（38.6–39.0），点了它键盘才起来。
pub fn open_search(search: Search) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(root) = root_controller() else {
        return;
    };
    let Some(root_view) = root.view() else {
        return;
    };
    let controller = UIViewController::new(mtm);
    let Some(view) = controller.view() else {
        return;
    };
    let width = root_view.bounds().size.width;
    view.setFrame(CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(width, root_view.bounds().size.height - SHEET_TOP),
    ));
    set_sheet_appearance(&controller, search.dark);
    view.setBackgroundColor(Some(&UIColor::systemBackgroundColor()));

    let title = label(
        &tr("Search Book"),
        17.0,
        unsafe { UIFontWeightSemibold },
        &UIColor::labelColor(),
        mtm,
    );
    title.setFrame(CGRect::new(
        CGPoint::new(0.0, SEARCH_TITLE_Y - 11.0),
        CGSize::new(width, 22.0),
    ));
    title.setTextAlignment(NSTextAlignment::Center);
    title.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth);
    view.addSubview(&title);
    let rule = UIView::initWithFrame(
        UIView::alloc(mtm),
        CGRect::new(
            CGPoint::new(RESULT_INSET, SEARCH_LIST_TOP - 0.5),
            CGSize::new(width - RESULT_INSET - RESULT_SEPARATOR_TRAILING, 0.5),
        ),
    );
    rule.setBackgroundColor(Some(&UIColor::separatorColor()));
    rule.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth);
    view.addSubview(&rule);

    // 列表一直伸到屏幕底，从玻璃搜索框后面滚过（录屏第 46 秒）。
    let table = UITableView::initWithFrame_style(
        UITableView::alloc(mtm),
        CGRect::new(
            CGPoint::new(0.0, SEARCH_LIST_TOP),
            CGSize::new(width, view.bounds().size.height - SEARCH_LIST_TOP),
        ),
        UITableViewStyle::Plain,
    );
    table.setAutoresizingMask(
        UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight,
    );
    table.setBackgroundColor(Some(&UIColor::clearColor()));
    table.setContentInsetAdjustmentBehavior(UIScrollViewContentInsetAdjustmentBehavior::Never);
    let insets = UIEdgeInsets {
        top: 0.0,
        left: 0.0,
        bottom: SEARCH_INSET + SEARCH_BAR + 16.0,
        right: 0.0,
    };
    table.setContentInset(insets);
    table.setVerticalScrollIndicatorInsets(insets);
    table.setEstimatedRowHeight(100.0);
    table.topEdgeEffect().setHidden(true);
    table.bottomEdgeEffect().setHidden(true);
    table.setKeyboardDismissMode(UIScrollViewKeyboardDismissMode::OnDrag);
    table.setSeparatorInset(UIEdgeInsets {
        top: 0.0,
        left: RESULT_INSET,
        bottom: 0.0,
        right: RESULT_SEPARATOR_TRAILING,
    });
    let query = search.query.clone();
    let list = SearchList::alloc(mtm).set_ivars(RefCell::new(search));
    let list: Retained<SearchList> = unsafe { msg_send![super(list), init] };
    table.setDataSource(Some(ProtocolObject::from_ref(&*list)));
    // SAFETY: `list` 由 SHEET 拿着，活得比面板长。
    unsafe { table.setDelegate(Some(ProtocolObject::from_ref(&*list))) };
    view.addSubview(&table);

    let bar = search_bar_views(&view, &query, mtm);
    reload_search(&list, &table, mtm);
    present(
        &root,
        &controller,
        SheetContent::Search { list, table, bar },
        mtm,
    );
}

/// 建好搜索框和 ✕，竖直位置交给自动布局：平时贴底，键盘起来时跟着键盘顶走，动画也随键盘。
fn search_bar_views(sheet: &Retained<UIView>, query: &str, mtm: MainThreadMarker) -> SearchBar {
    // 框两边的空白不挡列表：透明浮层只把落在框和 ✕ 上的触摸留下。
    let row = Overlay::alloc(mtm).set_ivars(OverlayState {
        pages: None,
        capture: Cell::new(false),
        scrub: Cell::new(None),
    });
    let row: Retained<Overlay> = unsafe { msg_send![super(row), init] };
    row.setTranslatesAutoresizingMaskIntoConstraints(false);
    sheet.addSubview(&row);
    let keyboard = sheet.keyboardLayoutGuide();
    keyboard.setUsesBottomSafeArea(false);
    let resting = row
        .bottomAnchor()
        .constraintEqualToAnchor_constant(&sheet.bottomAnchor(), -SEARCH_INSET);
    resting.setPriority(250.0);
    NSLayoutConstraint::activateConstraints(
        &NSArray::from_retained_slice(&[
            row.leadingAnchor()
                .constraintEqualToAnchor(&sheet.leadingAnchor()),
            row.trailingAnchor()
                .constraintEqualToAnchor(&sheet.trailingAnchor()),
            row.heightAnchor().constraintEqualToConstant(SEARCH_BAR),
            row.bottomAnchor()
                .constraintLessThanOrEqualToAnchor_constant(&keyboard.topAnchor(), -ABOVE_KEYBOARD),
            row.bottomAnchor()
                .constraintLessThanOrEqualToAnchor_constant(&sheet.bottomAnchor(), -SEARCH_INSET),
            resting,
        ]),
        mtm,
    );

    let glass = UIVisualEffectView::initWithEffect(
        UIVisualEffectView::alloc(mtm),
        Some(&UIGlassEffect::effectWithStyle(
            UIGlassEffectStyle::Regular,
            mtm,
        )),
    );
    glass.setCornerConfiguration(&UICornerConfiguration::capsuleConfiguration());
    // 框里的东西先按 100 宽摆好，之后随框伸缩。
    glass.setFrame(CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(100.0, SEARCH_BAR),
    ));
    let content = glass.contentView();
    let icon = |name: &str, center_x: f64, mask: UIViewAutoresizing| {
        let image =
            UIImageView::initWithImage(UIImageView::alloc(mtm), symbol(name, 17.0).as_deref());
        // SAFETY: 系统颜色。
        unsafe { image.setTintColor(Some(&UIColor::labelColor())) };
        image.setCenter(CGPoint::new(center_x, SEARCH_BAR / 2.0));
        image.setAutoresizingMask(mask);
        image
    };
    content.addSubview(&icon(
        "magnifyingglass",
        21.0,
        UIViewAutoresizing::FlexibleRightMargin,
    ));

    let field = UITextField::new(mtm);
    field.setFrame(CGRect::new(
        CGPoint::new(SEARCH_TEXT_X, 0.0),
        CGSize::new(100.0 - SEARCH_TEXT_X - 44.0, SEARCH_BAR),
    ));
    field.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth);
    field.setAttributedPlaceholder(Some(&styled(
        &tr("In this book"),
        &UIFont::systemFontOfSize(17.0),
        &UIColor::secondaryLabelColor(),
    )));
    field.setText(Some(&NSString::from_str(query)));
    field.setFont(Some(&UIFont::systemFontOfSize(17.0)));
    unsafe {
        set_text_input_trait(&field, sel!(setReturnKeyType:), 6_isize);
        set_text_input_trait(&field, sel!(setEnablesReturnKeyAutomatically:), Bool::YES);
    }
    content.addSubview(&field);

    let trailing = |name: &str, from_right: f64, handler: Box<dyn Fn()>| {
        let configuration = UIButtonConfiguration::plainButtonConfiguration(mtm);
        configuration.setImage(symbol(name, 17.0).as_deref());
        configuration.setBaseForegroundColor(Some(&UIColor::labelColor()));
        let button = UIButton::buttonWithConfiguration_primaryAction(
            &configuration,
            Some(&action(handler, mtm)),
        );
        button.setFrame(CGRect::new(
            CGPoint::new(100.0 - from_right - 20.0, SEARCH_BAR / 2.0 - 20.0),
            CGSize::new(40.0, 40.0),
        ));
        button.setAutoresizingMask(UIViewAutoresizing::FlexibleLeftMargin);
        content.addSubview(&button);
        button
    };
    // 麦克风：Apple 图书点它直接听写；UIKit 没有开始听写的公开接口，这里点它只是聚焦，听写用键盘上的麦克风。
    let mic = trailing(
        "mic",
        29.0,
        Box::new(|| {
            if let Some(bar) = search_bar() {
                bar.field.becomeFirstResponder();
            }
        }),
    );
    let clear = trailing(
        "xmark.circle.fill",
        24.0,
        Box::new(|| {
            if let Some(bar) = search_bar() {
                bar.field.setText(None);
                lay_out_search_bar(&bar);
                emit(Event::Search(SharedString::default()));
            }
        }),
    );
    row.addSubview(&glass);

    let close = UIButton::buttonWithConfiguration_primaryAction(
        &glass_configuration(symbol("xmark", BUTTON_SYMBOL).as_deref(), mtm),
        Some(&action(|| emit(Event::CloseSheet), mtm)),
    );
    highlights::accessibility_label(&close, "Close");
    row.addSubview(&close);

    let relayout = |field: &UITextField, events: UIControlEvents| {
        field.addAction_forControlEvents(
            &action(
                || {
                    if let Some(bar) = search_bar() {
                        lay_out_search_bar(&bar);
                    }
                },
                mtm,
            ),
            events,
        );
    };
    relayout(
        &field,
        UIControlEvents::EditingDidBegin | UIControlEvents::EditingDidEnd,
    );
    // 拼音组字时框里已经有字，⊗ 就换下麦克风（录屏第 41 秒），但选好字之前不算改了查询。
    field.addAction_forControlEvents(
        &action(
            || {
                let Some(bar) = search_bar() else {
                    return;
                };
                lay_out_search_bar(&bar);
                if bar.field.markedTextRange().is_none() && field_text(&bar.field).is_empty() {
                    emit(Event::Search(SharedString::default()));
                }
            },
            mtm,
        ),
        UIControlEvents::EditingChanged,
    );
    // 按键盘上的搜索键：键盘收起，开始搜（录屏第 43.5 秒）。
    field.addAction_forControlEvents(
        &action(
            || {
                let Some(bar) = search_bar() else {
                    return;
                };
                let text = field_text(&bar.field);
                if bar.field.markedTextRange().is_none() && !text.is_empty() {
                    emit(Event::Search(text.into()));
                }
            },
            mtm,
        ),
        UIControlEvents::EditingDidEndOnExit,
    );

    let bar = SearchBar {
        sheet: sheet.clone(),
        glass,
        field,
        mic,
        clear,
        close,
    };
    lay_out_search_bar_now(&bar);
    bar
}

// UITextField forwards these setters to its traits object, so objc2's debug lookup can't see them.
pub(crate) unsafe fn set_text_input_trait<T: objc2::encode::Encode>(
    field: &UITextField,
    selector: Sel,
    value: T,
) {
    let send: unsafe extern "C" fn(*const AnyObject, Sel, T) =
        unsafe { std::mem::transmute(objc_msgSend as unsafe extern "C" fn()) };
    unsafe { send((field as *const UITextField).cast(), selector, value) };
}

pub(crate) fn field_text(field: &UITextField) -> String {
    field
        .text()
        .map(|text| text.to_string())
        .unwrap_or_default()
}

/// 开着的搜索面板的搜索框。只短暂借用 SHEET：框上的回调可能在别处改 SHEET 的途中进来。
fn search_bar() -> Option<SearchBar> {
    SHEET.with(|slot| match &slot.borrow().as_ref()?.content {
        SheetContent::Search { bar, .. } => Some(bar.clone()),
        _ => None,
    })
}

/// 按框里有没有字、在不在输入，摆框、✕、麦克风和 ⊗，带一点动画。
fn lay_out_search_bar(bar: &SearchBar) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let bar = bar.clone();
    let animations = RcBlock::new(move || lay_out_search_bar_now(&bar));
    UIView::animateWithDuration_animations(0.25, &animations, mtm);
}

fn lay_out_search_bar_now(bar: &SearchBar) {
    let editing = bar.field.isFirstResponder();
    let has_text = !field_text(&bar.field).is_empty();
    let width = bar.sheet.bounds().size.width;
    let inset = if editing {
        SEARCH_EDITING_INSET
    } else {
        SEARCH_INSET
    };
    let show_close = editing || has_text;
    let field_right = if show_close {
        width - inset - SEARCH_BAR - SEARCH_GAP
    } else {
        width - inset
    };
    bar.glass.setFrame(CGRect::new(
        CGPoint::new(inset, 0.0),
        CGSize::new(field_right - inset, SEARCH_BAR),
    ));
    bar.close.setFrame(CGRect::new(
        CGPoint::new(width - inset - SEARCH_BAR, 0.0),
        CGSize::new(SEARCH_BAR, SEARCH_BAR),
    ));
    bar.close.setAlpha(if show_close { 1.0 } else { 0.0 });
    bar.mic.setHidden(has_text);
    bar.clear.setHidden(!has_text);
}

/// 面板开着时每帧调用；和上次显示的一样就什么都不做。同一个查询的结果陆续到达时只把新的几行插到末尾，
/// 不动滚动位置；别的变化整张表重来。
pub fn update_search(search: &Search) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some((controller, list, table)) = SHEET.with(|slot| {
        let slot = slot.borrow();
        let sheet = slot.as_ref()?;
        let SheetContent::Search { list, table, .. } = &sheet.content else {
            return None;
        };
        Some((sheet.controller.clone(), list.clone(), table.clone()))
    }) else {
        return;
    };
    let previous = {
        let mut shown = list.ivars().borrow_mut();
        if *shown == *search {
            return;
        }
        std::mem::replace(&mut *shown, search.clone())
    };
    if previous.dark != search.dark {
        set_sheet_appearance(&controller, search.dark);
    }
    let appended = previous.query == search.query
        && previous.searching == search.searching
        && previous.recent == search.recent
        && search.results.starts_with(&previous.results);
    if appended && !search.query.is_empty() {
        let rows: Vec<Retained<NSIndexPath>> = (previous.results.len()..search.results.len())
            .map(|row| NSIndexPath::indexPathForRow_inSection(row as NSInteger, 0))
            .collect();
        table.insertRowsAtIndexPaths_withRowAnimation(
            &NSArray::from_retained_slice(&rows),
            UITableViewRowAnimation::None,
        );
        return;
    }
    reload_search(&list, &table, mtm);
    if previous.query != search.query {
        table.setContentOffset(CGPoint::new(0.0, 0.0));
    }
}

/// 没有查询时列表顶上是“Recent Searches”和 Clear（录屏第 48.3 秒）；一次都没搜过时什么都没有（第 38.5 秒）。
fn reload_search(list: &SearchList, table: &UITableView, mtm: MainThreadMarker) {
    let recent_header = {
        let search = list.ivars().borrow();
        search.query.is_empty() && !search.recent.is_empty()
    };
    let header = recent_header.then(|| {
        let width = table.bounds().size.width;
        let header = UIView::initWithFrame(
            UIView::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, RECENT_HEADER)),
        );
        let title = UILabel::new(mtm);
        title.setText(Some(&NSString::from_str(&tr("Recent Searches"))));
        unsafe {
            title.setFont(Some(&serif_font(22.0, UIFontWeightBold)));
            title.setTextColor(Some(&UIColor::labelColor()));
        }
        title.setFrame(CGRect::new(
            CGPoint::new(RESULT_INSET, RECENT_HEADER / 2.0 - 14.0),
            CGSize::new(width - 2.0 * RESULT_INSET - 60.0, 28.0),
        ));
        header.addSubview(&title);
        let configuration = UIButtonConfiguration::plainButtonConfiguration(mtm);
        configuration.setTitle(Some(&NSString::from_str(&tr("Clear"))));
        configuration.setBaseForegroundColor(Some(&UIColor::secondaryLabelColor()));
        let clear = UIButton::buttonWithConfiguration_primaryAction(
            &configuration,
            Some(&action(|| emit(Event::ClearRecentSearches), mtm)),
        );
        clear.sizeToFit();
        let size = clear.bounds().size;
        clear.setFrame(CGRect::new(
            CGPoint::new(
                width - RESULT_INSET + 12.0 - size.width,
                RECENT_HEADER / 2.0 - size.height / 2.0,
            ),
            size,
        ));
        header.addSubview(&clear);
        header
    });
    table.setTableHeaderView(header.as_deref());
    table.reloadData();
}

/// 一条结果：章名和页码一行，下面是命中所在的句子，命中加粗。不复用，每行按表宽摆好。
fn result_cell(
    result: &SearchResult,
    width: CGFloat,
    mtm: MainThreadMarker,
) -> Retained<UITableViewCell> {
    let cell = UITableViewCell::initWithStyle_reuseIdentifier(
        UITableViewCell::alloc(mtm),
        UITableViewCellStyle::Default,
        None,
    );
    cell.setBackgroundConfiguration(Some(&UIBackgroundConfiguration::clearConfiguration(mtm)));
    let content = cell.contentView();
    let page = label(
        &result.page.map(|page| page.to_string()).unwrap_or_default(),
        15.0,
        unsafe { UIFontWeightRegular },
        &UIColor::tertiaryLabelColor(),
        mtm,
    );
    page.sizeToFit();
    let page_width = page.bounds().size.width;
    let page_x = width - RESULT_PAGE_TRAILING - page_width;
    page.setFrame(CGRect::new(
        CGPoint::new(page_x, RESULT_TITLE_TOP),
        CGSize::new(page_width, 20.0),
    ));
    let title = label(
        &result.chapter,
        15.0,
        unsafe { UIFontWeightSemibold },
        &UIColor::labelColor(),
        mtm,
    );
    title.setFrame(CGRect::new(
        CGPoint::new(RESULT_INSET, RESULT_TITLE_TOP),
        CGSize::new(page_x - 8.0 - RESULT_INSET, 20.0),
    ));
    let sentence = sentence_label(result, mtm);
    let sentence_width = width - 2.0 * RESULT_INSET;
    let height = sentence
        .sizeThatFits(CGSize::new(sentence_width, CGFloat::MAX))
        .height;
    sentence.setFrame(CGRect::new(
        CGPoint::new(RESULT_INSET, RESULT_SENTENCE_TOP),
        CGSize::new(sentence_width, height),
    ));
    content.addSubview(&title);
    content.addSubview(&page);
    content.addSubview(&sentence);
    cell
}

fn sentence_height(result: &SearchResult, width: CGFloat, mtm: MainThreadMarker) -> CGFloat {
    sentence_label(result, mtm)
        .sizeThatFits(CGSize::new(width - 2.0 * RESULT_INSET, CGFloat::MAX))
        .height
}

fn sentence_label(result: &SearchResult, mtm: MainThreadMarker) -> Retained<UILabel> {
    let text = styled(
        &result.sentence,
        &UIFont::systemFontOfSize(15.0),
        &UIColor::labelColor(),
    );
    let before = result.sentence[..result.hit.start].encode_utf16().count();
    let hit = result.sentence[result.hit.clone()].encode_utf16().count();
    // 录屏第 46 秒，句子折行的行距是 20pt，比系统 15pt 字默认的 18pt 宽。
    let paragraph = NSMutableParagraphStyle::new();
    paragraph.setLineSpacing(2.0);
    // SAFETY: 字体属性的值是 UIFont，段落属性的值是 NSParagraphStyle。
    unsafe {
        text.addAttribute_value_range(
            NSFontAttributeName,
            &UIFont::systemFontOfSize_weight(15.0, UIFontWeightSemibold),
            NSRange::new(before, hit),
        );
        text.addAttribute_value_range(
            NSParagraphStyleAttributeName,
            &paragraph,
            NSRange::new(0, text.length()),
        );
    }
    let label = UILabel::new(mtm);
    label.setNumberOfLines(0);
    label.setAttributedText(Some(&text));
    label
}

/// 列表末尾的状态行：还在搜时转圈加“Searching...”（录屏第 43.9 秒），搜完一条都没有时是“No Results”。
fn status_cell(
    searching: bool,
    width: CGFloat,
    mtm: MainThreadMarker,
) -> Retained<UITableViewCell> {
    let cell = UITableViewCell::initWithStyle_reuseIdentifier(
        UITableViewCell::alloc(mtm),
        UITableViewCellStyle::Default,
        None,
    );
    cell.setBackgroundConfiguration(Some(&UIBackgroundConfiguration::clearConfiguration(mtm)));
    cell.setSelectionStyle(UITableViewCellSelectionStyle::None);
    cell.setSeparatorInset(UIEdgeInsets {
        top: 0.0,
        left: width,
        bottom: 0.0,
        right: 0.0,
    });
    let content = cell.contentView();
    let text = label(
        &tr(if searching {
            "Searching..."
        } else {
            "No Results"
        }),
        17.0,
        unsafe { UIFontWeightRegular },
        &*if searching {
            UIColor::labelColor()
        } else {
            UIColor::secondaryLabelColor()
        },
        mtm,
    );
    text.sizeToFit();
    let text_width = text.bounds().size.width;
    let spinner_width = if searching { 28.0 } else { 0.0 };
    let x = (width - spinner_width - text_width) / 2.0;
    text.setFrame(CGRect::new(
        CGPoint::new(x + spinner_width, STATUS_ROW / 2.0 - 11.0),
        CGSize::new(text_width, 22.0),
    ));
    content.addSubview(&text);
    if searching {
        let spinner = UIActivityIndicatorView::initWithActivityIndicatorStyle(
            UIActivityIndicatorView::alloc(mtm),
            UIActivityIndicatorViewStyle::Medium,
        );
        spinner.setCenter(CGPoint::new(x + 10.0, STATUS_ROW / 2.0));
        spinner.startAnimating();
        content.addSubview(&spinner);
    }
    cell
}

/// 一条最近搜索：放大镜加查询。
fn recent_cell(query: &str, mtm: MainThreadMarker) -> Retained<UITableViewCell> {
    let cell = UITableViewCell::initWithStyle_reuseIdentifier(
        UITableViewCell::alloc(mtm),
        UITableViewCellStyle::Default,
        None,
    );
    cell.setBackgroundConfiguration(Some(&UIBackgroundConfiguration::clearConfiguration(mtm)));
    let content = cell.contentView();
    let icon = UIImageView::initWithImage(
        UIImageView::alloc(mtm),
        symbol("magnifyingglass", 15.0).as_deref(),
    );
    // SAFETY: 系统颜色。
    unsafe { icon.setTintColor(Some(&UIColor::secondaryLabelColor())) };
    icon.setCenter(CGPoint::new(RESULT_INSET + 8.0, RECENT_ROW / 2.0));
    content.addSubview(&icon);
    let text = label(
        query,
        17.0,
        unsafe { UIFontWeightRegular },
        &UIColor::labelColor(),
        mtm,
    );
    text.setFrame(CGRect::new(
        CGPoint::new(RESULT_INSET + 28.0, RECENT_ROW / 2.0 - 11.0),
        CGSize::new(300.0, 22.0),
    ));
    content.addSubview(&text);
    cell
}

#[link(name = "objc")]
unsafe extern "C" {
    fn objc_msgSend();
}

// 设置面板，量自录屏第 52、72 秒（t072、sheet_02）：浮在底部的玻璃面板，左右各缩进 8pt，底边离屏幕 9pt，
// 顶边在 y=466。iOS 26 的浮动面板按整屏宽 440 排版、再整体缩到 424 宽显示，所以下面的数都是录屏上
// 量的乘以 440/424，相对面板左上角：
// ✕ 圆心 (41.5, 40.5)，标题左缘 x=77；
// A/A 胶囊 x 31–268.5、y 74.5–122.5，刻度点在它下面 8pt、间距 10，第一点左缘 x=71.5（录屏 x 77–212，crops/font_dots_after）；
// 翻页和外观胶囊 x 281–409.5，两个图标的中心在胶囊里 x=36、88；
// 亮度条中心 y=149.5，轨道 x 57–381；
// 主题色块 117.5×90.5、圆角 18.5，三列左缘 31、161、291.5，两行上缘 193、301；
// Customize y 408–454.5。
const SETTINGS_HEIGHT: f64 = 480.0;
const SETTINGS_CLOSE: (f64, f64) = (41.5, 40.5);
const SETTINGS_TITLE_X: f64 = 77.0;
const PILL_TOP: f64 = 74.5;
const PILL_HEIGHT: f64 = 48.0;
const FONT_PILL: (f64, f64) = (31.0, 237.5);
const TURN_PILL: (f64, f64) = (281.0, 128.5);
const TURN_ICONS: [f64; 2] = [36.0, 88.0];
const DOT: f64 = 3.5;
const DOT_GAP: f64 = 6.5;
const DOTS_LEFT: f64 = 71.5;
const BRIGHTNESS_Y: f64 = 149.5;
const TRACK: (f64, f64) = (57.0, 381.0);
const SUN_X: (f64, f64) = (39.5, 399.5);
const TILE: (f64, f64) = (117.5, 90.5);
const TILE_X: [f64; 3] = [31.0, 160.5, 291.5];
const TILE_Y: [f64; 2] = [192.0, 300.0];
const STAR_INSET: f64 = 14.5;
const CUSTOMIZE_TOP: f64 = 408.0;
const CUSTOMIZE_HEIGHT: f64 = 46.5;

fn brightness_slider(root: &UIView, frame: CGRect, mtm: MainThreadMarker) -> Retained<UISlider> {
    let slider = UISlider::initWithFrame(UISlider::alloc(mtm), frame);
    slider.setMinimumTrackTintColor(Some(&UIColor::labelColor()));
    slider.setAccessibilityLabel(Some(&NSString::from_str(&tr("Brightness"))), mtm);
    if let Some(screen) = screen(root) {
        slider.setValue(screen.brightness() as f32);
    }
    let weak = Weak::from_retained(&slider);
    slider.addAction_forControlEvents(
        &action(
            move || {
                let Some(slider) = weak.load() else { return };
                if let Some(screen) = screen(&slider) {
                    screen.setBrightness(CGFloat::from(slider.value()));
                    // App 自己改亮度时系统不发 UIScreenBrightnessDidChangeNotification。
                    emit(Event::Brightness(slider.value()));
                }
            },
            mtm,
        ),
        UIControlEvents::ValueChanged,
    );
    slider
}

/// 设置面板上随 Reader 的值变化的视图。
#[derive(Clone)]
struct SettingsViews {
    smaller: Retained<UIButton>,
    larger: Retained<UIButton>,
    dots: Retained<UIView>,
    dot_views: Vec<Retained<UIView>>,
    turn: Retained<UIButton>,
    appearance: Retained<UIButton>,
    tiles: Vec<Retained<UIButton>>,
    stars: Vec<Retained<UILabel>>,
}

/// 从底部弹出设置面板：字号、翻页和外观、亮度、主题、自定义。
pub fn open_settings(settings: Settings) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(root) = root_controller() else {
        return;
    };
    let Some(root_view) = root.view() else {
        return;
    };
    let controller = UIViewController::new(mtm);
    let Some(view) = controller.view() else {
        return;
    };
    let width = root_view.bounds().size.width;
    // UIKit scales the floating sheet into 8pt side insets. The detent is in unscaled points.
    let height = SETTINGS_HEIGHT * width / (width - 16.0);
    view.setFrame(CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(width, height),
    ));

    let close = UIButton::buttonWithConfiguration_primaryAction(
        &glass_configuration(symbol("xmark", BUTTON_SYMBOL).as_deref(), mtm),
        Some(&action(|| emit(Event::CloseSheet), mtm)),
    );
    highlights::accessibility_label(&close, "Close");
    close.setFrame(CGRect::new(
        CGPoint::new(SETTINGS_CLOSE.0 - 22.0, SETTINGS_CLOSE.1 - 22.0),
        CGSize::new(44.0, 44.0),
    ));
    view.addSubview(&close);
    let title = label(
        &tr("Themes & Settings"),
        17.0,
        unsafe { UIFontWeightSemibold },
        &UIColor::labelColor(),
        mtm,
    );
    title.setFrame(CGRect::new(
        CGPoint::new(SETTINGS_TITLE_X, SETTINGS_CLOSE.1 - 12.0),
        CGSize::new(width - SETTINGS_TITLE_X - 20.0, 24.0),
    ));
    view.addSubview(&title);

    let font_pill = capsule(
        CGRect::new(
            CGPoint::new(FONT_PILL.0, PILL_TOP),
            CGSize::new(FONT_PILL.1, PILL_HEIGHT),
        ),
        mtm,
    );
    let font_button = |size: f64, x: f64, event: Event| {
        let configuration = UIButtonConfiguration::plainButtonConfiguration(mtm);
        configuration.setAttributedTitle(Some(&styled(
            &tr("A"),
            &UIFont::systemFontOfSize_weight(size, unsafe { UIFontWeightSemibold }),
            &UIColor::labelColor(),
        )));
        configuration.setBaseForegroundColor(Some(&UIColor::labelColor()));
        let button = UIButton::buttonWithConfiguration_primaryAction(
            &configuration,
            Some(&action(move || emit(event.clone()), mtm)),
        );
        button.setFrame(CGRect::new(
            CGPoint::new(x, 0.0),
            CGSize::new(FONT_PILL.1 / 2.0, PILL_HEIGHT),
        ));
        highlights::accessibility_label(
            &button,
            if size < 20.0 {
                "Decrease Text Size"
            } else {
                "Increase Text Size"
            },
        );
        font_pill.addSubview(&button);
        button
    };
    let smaller = font_button(17.0, 0.0, Event::FontSmaller);
    let larger = font_button(23.0, FONT_PILL.1 / 2.0, Event::FontLarger);
    let divider = UIView::initWithFrame(
        UIView::alloc(mtm),
        CGRect::new(
            CGPoint::new(FONT_PILL.1 / 2.0, (PILL_HEIGHT - 35.0) / 2.0),
            CGSize::new(1.0, 35.0),
        ),
    );
    divider.setBackgroundColor(Some(&UIColor::separatorColor()));
    font_pill.addSubview(&divider);
    view.addSubview(&font_pill);

    let dots = UIView::initWithFrame(
        UIView::alloc(mtm),
        CGRect::new(
            CGPoint::new(FONT_PILL.0, PILL_TOP + PILL_HEIGHT + 8.0),
            CGSize::new(FONT_PILL.1, DOT),
        ),
    );
    let dot_views: Vec<Retained<UIView>> = (0..settings.font_steps)
        .map(|step| {
            let dot = UIView::initWithFrame(
                UIView::alloc(mtm),
                CGRect::new(
                    CGPoint::new(DOTS_LEFT - FONT_PILL.0 + step as f64 * (DOT + DOT_GAP), 0.0),
                    CGSize::new(DOT, DOT),
                ),
            );
            dot.setCornerConfiguration(&UICornerConfiguration::capsuleConfiguration());
            dots.addSubview(&dot);
            dot
        })
        .collect();
    view.addSubview(&dots);

    let turn_pill = capsule(
        CGRect::new(
            CGPoint::new(TURN_PILL.0, PILL_TOP),
            CGSize::new(TURN_PILL.1, PILL_HEIGHT),
        ),
        mtm,
    );
    let pill_button = |center_x: f64| {
        let button = UIButton::buttonWithConfiguration_primaryAction(
            &UIButtonConfiguration::plainButtonConfiguration(mtm),
            None,
        );
        button.setFrame(CGRect::new(
            CGPoint::new(center_x - 26.0, 0.0),
            CGSize::new(52.0, PILL_HEIGHT),
        ));
        button.setShowsMenuAsPrimaryAction(true);
        // 菜单往上长，默认会把第一项翻到离按钮最近处；录屏里 Slide 在最上面。
        button.setPreferredMenuElementOrder(UIContextMenuConfigurationElementOrder::Fixed);
        turn_pill.addSubview(&button);
        button
    };
    // 两个按钮的图标和菜单跟着当前的翻页方式、外观变，由 `apply_settings` 设。
    let turn = pill_button(TURN_ICONS[0]);
    let appearance = pill_button(TURN_ICONS[1]);
    view.addSubview(&turn_pill);

    for (name, center_x) in [("sun.min.fill", SUN_X.0), ("sun.max.fill", SUN_X.1)] {
        let sun =
            UIImageView::initWithImage(UIImageView::alloc(mtm), symbol(name, 17.0).as_deref());
        // SAFETY: 颜色是系统给的现成对象。
        unsafe { sun.setTintColor(Some(&UIColor::labelColor())) };
        sun.setCenter(CGPoint::new(center_x, BRIGHTNESS_Y));
        view.addSubview(&sun);
    }
    let slider = brightness_slider(
        &root_view,
        CGRect::new(
            CGPoint::new(TRACK.0, BRIGHTNESS_Y - 15.0),
            CGSize::new(TRACK.1 - TRACK.0, 30.0),
        ),
        mtm,
    );
    view.addSubview(&slider);

    let tiles: Vec<Retained<UIButton>> = (0..settings.themes.len())
        .map(|index| {
            // 样子由 `apply_settings` 设。
            let tile = UIButton::buttonWithConfiguration_primaryAction(
                &UIButtonConfiguration::plainButtonConfiguration(mtm),
                Some(&action(move || emit(Event::Theme(index)), mtm)),
            );
            tile.setFrame(CGRect::new(
                CGPoint::new(TILE_X[index % 3], TILE_Y[index / 3]),
                CGSize::new(TILE.0, TILE.1),
            ));
            view.addSubview(&tile);
            tile
        })
        .collect();
    // 改过的主题右上角的星号：中心离色块的上边和右边各约 14.5（录屏第 82.5 秒，crops/tiles_star）。
    let stars: Vec<Retained<UILabel>> = tiles
        .iter()
        .map(|tile| {
            let star = label(
                "*",
                21.0,
                unsafe { UIFontWeightRegular },
                &UIColor::labelColor(),
                mtm,
            );
            star.setTextAlignment(NSTextAlignment::Center);
            star.setFrame(CGRect::new(
                CGPoint::new(TILE.0 - STAR_INSET - 10.0, STAR_INSET - 7.0),
                CGSize::new(20.0, 20.0),
            ));
            star.setUserInteractionEnabled(false);
            tile.addSubview(&star);
            star
        })
        .collect();

    let customize = UIButtonConfiguration::grayButtonConfiguration(mtm);
    customize.setImage(symbol("gear", 14.0).as_deref());
    customize.setImagePadding(8.0);
    customize.setAttributedTitle(Some(&styled(
        &tr("Customize"),
        &UIFont::systemFontOfSize_weight(17.0, unsafe { UIFontWeightSemibold }),
        &UIColor::labelColor(),
    )));
    customize.setBaseForegroundColor(Some(&UIColor::labelColor()));
    customize.setCornerStyle(UIButtonConfigurationCornerStyle::Capsule);
    let customize = UIButton::buttonWithConfiguration_primaryAction(
        &customize,
        Some(&action(|| emit(Event::OpenCustomize), mtm)),
    );
    customize.setFrame(CGRect::new(
        CGPoint::new(FONT_PILL.0, CUSTOMIZE_TOP),
        CGSize::new(TURN_PILL.0 + TURN_PILL.1 - FONT_PILL.0, CUSTOMIZE_HEIGHT),
    ));
    view.addSubview(&customize);

    if let Some(sheet) = controller.sheetPresentationController() {
        // detent 量的是底部安全区以上的那段，面板自己会往下再伸出安全区那么高。
        let bottom = root_view.safeAreaInsets().bottom;
        let height = RcBlock::new(move |_| height - bottom);
        let detent = UISheetPresentationControllerDetent::customDetentWithIdentifier_resolver(
            None, &height, mtm,
        );
        sheet.setDetents(&NSArray::from_retained_slice(&[detent]));
    }
    let views = SettingsViews {
        smaller,
        larger,
        dots,
        dot_views,
        turn,
        appearance,
        tiles,
        stars,
    };
    apply_settings(&controller, &views, settings, None, mtm);
    present(
        &root,
        &controller,
        SheetContent::Settings {
            views,
            shown: settings,
        },
        mtm,
    );
}

/// 面板开着时每帧调用；和上次显示的一样就什么都不做。
pub fn update_settings(settings: Settings) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some((controller, views, previous)) = SHEET.with(|slot| {
        let mut slot = slot.borrow_mut();
        let sheet = slot.as_mut()?;
        let SheetContent::Settings { views, shown } = &mut sheet.content else {
            return None;
        };
        if *shown == settings {
            return None;
        }
        let previous = std::mem::replace(shown, settings);
        Some((sheet.controller.clone(), views.clone(), previous))
    }) else {
        return;
    };
    apply_settings(&controller, &views, settings, Some(previous), mtm);
}

/// 把 `settings` 里和 `previous` 不同的部分画上去；`previous` 为 None 时全画。
fn apply_settings(
    controller: &UIViewController,
    views: &SettingsViews,
    settings: Settings,
    previous: Option<Settings>,
    mtm: MainThreadMarker,
) {
    if previous.is_none_or(|previous| previous.font_step != settings.font_step) {
        views.smaller.setEnabled(settings.font_step > 0);
        views
            .larger
            .setEnabled(settings.font_step + 1 < settings.font_steps);
        for (step, dot) in views.dot_views.iter().enumerate() {
            let color = if step <= settings.font_step {
                UIColor::labelColor()
            } else {
                UIColor::tertiaryLabelColor()
            };
            dot.setBackgroundColor(Some(&color));
        }
    }
    if previous.is_none_or(|previous| previous.dots != settings.dots) {
        views.dots.setAlpha(CGFloat::from(settings.dots));
        views.dots.setHidden(settings.dots == 0.0);
    }
    if previous.is_none_or(|previous| previous.page_turn != settings.page_turn) {
        let configuration = UIButtonConfiguration::plainButtonConfiguration(mtm);
        configuration.setImage(Some(&turn_icon(settings.page_turn, PILL_ICON_SCALE)));
        configuration.setBaseForegroundColor(Some(&UIColor::labelColor()));
        views.turn.setConfiguration(Some(&configuration));
        views
            .turn
            .setMenu(Some(&turn_menu(settings.page_turn, mtm)));
    }
    if previous.is_none_or(|previous| previous.appearance != settings.appearance) {
        let configuration = UIButtonConfiguration::plainButtonConfiguration(mtm);
        configuration.setImage(symbol(appearance_symbol(settings.appearance), 17.0).as_deref());
        configuration.setBaseForegroundColor(Some(&UIColor::labelColor()));
        views.appearance.setConfiguration(Some(&configuration));
        views
            .appearance
            .setMenu(Some(&appearance_menu(settings.appearance, mtm)));
    }
    if previous.is_none_or(|previous| {
        previous.theme != settings.theme
            || previous.themes != settings.themes
            || previous.starred != settings.starred
    }) {
        for (index, (tile, theme)) in views.tiles.iter().zip(settings.themes).enumerate() {
            tile.setConfiguration(Some(&tile_configuration(
                theme,
                index == settings.theme,
                mtm,
            )));
            let star = &views.stars[index];
            star.setHidden(!settings.starred[index]);
            // SAFETY: 颜色是刚建好的 UIColor。
            unsafe { star.setTextColor(Some(&rgb(theme.muted))) };
        }
    }
    if previous.is_none_or(|previous| previous.dark != settings.dark) {
        set_sheet_appearance(controller, settings.dark);
    }
}

/// 主题色块：上面一个大“大”配一个小“小”，下面是主题名，都用这个主题的字色、字重和底色。
fn tile_configuration(
    theme: &Theme,
    selected: bool,
    mtm: MainThreadMarker,
) -> Retained<UIButtonConfiguration> {
    let text = rgb(theme.text);
    let configuration = UIButtonConfiguration::plainButtonConfiguration(mtm);
    let weight = ui_weight(theme.heading_weight);
    let face = |size| {
        if theme.serif && customize::font_installed("Songti SC") {
            customize::family_font("Songti SC", size, weight)
        } else {
            UIFont::systemFontOfSize_weight(size, weight)
        }
    };
    let glyphs = customize::glyph_pair(&face(28.0), &face(14.0), &text);
    configuration.setAttributedTitle(Some(&glyphs));
    let name_weight = if theme.weight.0 <= FontWeight::NORMAL.0 {
        unsafe { UIFontWeightMedium }
    } else {
        ui_weight(theme.heading_weight)
    };
    let name_font = if theme.serif {
        serif_font(15.0, name_weight)
    } else {
        UIFont::systemFontOfSize_weight(15.0, name_weight)
    };
    configuration.setAttributedSubtitle(Some(&styled(&tr(theme.name), &name_font, &text)));
    configuration.setTitleAlignment(UIButtonConfigurationTitleAlignment::Center);
    configuration.setTitlePadding(0.0);
    configuration.setBaseForegroundColor(Some(&text));
    let background = configuration.background();
    background.setBackgroundColor(Some(&rgb(theme.background)));
    background.setCornerRadius(18.5);
    if selected {
        background.setStrokeColor(Some(&UIColor::labelColor()));
        background.setStrokeWidth(2.5);
    } else {
        background.setStrokeColor(Some(&UIColor::colorWithWhite_alpha(0.0, 0.06)));
        background.setStrokeWidth(1.0);
    }
    configuration.setBackground(&background);
    configuration
}

/// 翻页方式菜单，照录屏第 77.5 秒：Slide、Curl、Fast Fade、Scroll 从上到下，当前那项打勾。
fn turn_menu(current: PageTurn, mtm: MainThreadMarker) -> Retained<UIMenu> {
    let items: Vec<Retained<UIMenuElement>> = [
        (PageTurn::Slide, "Slide"),
        (PageTurn::Curl, "Curl"),
        (PageTurn::FastFade, "Fast Fade"),
        (PageTurn::Scroll, "Scroll"),
    ]
    .into_iter()
    .map(|(turn, title)| {
        let handler = RcBlock::new(move |_: NonNull<UIAction>| emit(Event::PageTurn(turn)));
        let item = unsafe {
            UIAction::actionWithTitle_image_identifier_handler(
                &NSString::from_str(&tr(title)),
                Some(&turn_icon(turn, 1.0)),
                None,
                RcBlock::as_ptr(&handler),
                mtm,
            )
        };
        if turn == current {
            item.setState(UIMenuElementState::On);
        }
        Retained::into_super(item)
    })
    .collect();
    UIMenu::menuWithChildren(&NSArray::from_retained_slice(&items), mtm)
}

/// 胶囊里的翻页图标比菜单里的大：录屏第 72 秒 Curl 图标高约 21pt，菜单里约 17pt。
const PILL_ICON_SCALE: f64 = 1.25;

/// 翻页方式的图标。Apple 图书用的是自己的私有图标，系统符号里没有，所以照录屏第 77.5 秒的菜单
/// （crops/turn_menu.png，3 像素一点）描出来：一张 14×17.3pt 的圆角页，线宽 1.33pt；
/// Slide 页里一个左箭头、右边露出后一页的边，Curl 右下角折起，Fast Fade 页里一道闪电，
/// Scroll 页里五行字、右边一条滚动条。画成模板图，颜色跟着按钮和菜单走。
fn turn_icon(turn: PageTurn, scale: f64) -> Retained<UIImage> {
    const PAGE: (f64, f64) = (14.0, 17.33);
    const LINE: f64 = 1.33;
    let width = match turn {
        PageTurn::Slide => 18.0,
        PageTurn::Scroll => 17.2,
        PageTurn::Curl | PageTurn::FastFade => PAGE.0,
    };
    let at = move |x: f64, y: f64| CGPoint::new(x * scale, y * scale);
    let draw = RcBlock::new(move |_: NonNull<UIGraphicsImageRendererContext>| {
        UIColor::blackColor().setStroke();
        UIColor::blackColor().setFill();
        let stroke = |path: &UIBezierPath, width: f64| {
            path.setLineWidth(width * scale);
            path.setLineCapStyle(CGLineCap::Round);
            path.setLineJoinStyle(CGLineJoin::Round);
            path.stroke();
        };
        let inset = LINE / 2.0;
        let page = || {
            UIBezierPath::bezierPathWithRoundedRect_cornerRadius(
                CGRect::new(
                    at(inset, inset),
                    CGSize::new((PAGE.0 - LINE) * scale, (PAGE.1 - LINE) * scale),
                ),
                2.0 * scale,
            )
        };
        let polyline = |points: &[(f64, f64)]| {
            let path = UIBezierPath::bezierPath();
            for (index, &(x, y)) in points.iter().enumerate() {
                if index == 0 {
                    path.moveToPoint(at(x, y));
                } else {
                    path.addLineToPoint(at(x, y));
                }
            }
            path
        };
        match turn {
            PageTurn::Slide => {
                stroke(&page(), LINE);
                stroke(&polyline(&[(2.9, 8.8), (11.3, 8.8)]), 1.1);
                stroke(&polyline(&[(6.6, 5.3), (2.9, 8.8), (6.6, 12.3)]), 1.1);
                // 后一页只露出右边的一条，上下两端圆角。
                let behind = UIBezierPath::bezierPath();
                behind.moveToPoint(at(15.6, inset));
                behind.addArcWithCenter_radius_startAngle_endAngle_clockwise(
                    at(15.6, inset + 1.7),
                    1.7 * scale,
                    -std::f64::consts::FRAC_PI_2,
                    0.0,
                    true,
                );
                behind.addLineToPoint(at(17.3, PAGE.1 - inset - 1.7));
                behind.addArcWithCenter_radius_startAngle_endAngle_clockwise(
                    at(15.6, PAGE.1 - inset - 1.7),
                    1.7 * scale,
                    0.0,
                    std::f64::consts::FRAC_PI_2,
                    true,
                );
                stroke(&behind, LINE);
            }
            PageTurn::Curl => {
                let right = PAGE.0 - inset;
                let bottom = PAGE.1 - inset;
                let outline = UIBezierPath::bezierPath();
                outline.moveToPoint(at(inset, inset + 2.0));
                outline.addQuadCurveToPoint_controlPoint(at(inset + 2.0, inset), at(inset, inset));
                outline.addLineToPoint(at(right - 2.0, inset));
                outline.addQuadCurveToPoint_controlPoint(at(right, inset + 2.0), at(right, inset));
                outline.addLineToPoint(at(right, 9.0));
                outline.addLineToPoint(at(7.0, bottom));
                outline.addLineToPoint(at(inset + 2.0, bottom));
                outline
                    .addQuadCurveToPoint_controlPoint(at(inset, bottom - 2.0), at(inset, bottom));
                outline.closePath();
                stroke(&outline, LINE);
                stroke(&polyline(&[(12.6, 9.67), (6.3, 9.67), (6.3, 15.6)]), LINE);
            }
            PageTurn::FastFade => {
                stroke(&page(), LINE);
                let bolt = polyline(&[
                    (6.0, 4.5),
                    (8.83, 4.5),
                    (7.17, 7.67),
                    (10.0, 7.67),
                    (5.0, 13.83),
                    (6.5, 9.17),
                    (4.17, 9.17),
                ]);
                bolt.closePath();
                bolt.setLineJoinStyle(CGLineJoin::Round);
                bolt.fill();
            }
            PageTurn::Scroll => {
                stroke(&page(), LINE);
                for row in 0..5 {
                    let y = 3.67 + f64::from(row) * 2.3;
                    stroke(&polyline(&[(3.5, y), (10.3, y)]), 0.7);
                }
                stroke(&polyline(&[(16.4, 2.9), (16.4, 5.0)]), 1.5);
                stroke(&polyline(&[(16.4, 5.0), (16.4, 13.8)]), 1.0);
            }
        }
    });
    let renderer = UIGraphicsImageRenderer::initWithSize(
        UIGraphicsImageRenderer::alloc(),
        CGSize::new(width * scale, PAGE.1 * scale),
    );
    // SAFETY: 绘制块只在这次调用里同步执行。
    let image = unsafe { renderer.imageWithActions(RcBlock::as_ptr(&draw)) };
    image.imageWithRenderingMode(UIImageRenderingMode::AlwaysTemplate)
}

/// 外观菜单，照录屏第 80.5 秒（crops/appearance_menu.png）：Light、Dark、Match Device、Match Surroundings
/// 从上到下，当前那项打勾。Match Surroundings 太长，折成两行。
fn appearance_menu(current: Appearance, mtm: MainThreadMarker) -> Retained<UIMenu> {
    let items: Vec<Retained<UIMenuElement>> = [
        (Appearance::Light, "Light"),
        (Appearance::Dark, "Dark"),
        (Appearance::MatchDevice, "Match Device"),
        (Appearance::MatchSurroundings, "Match Surroundings"),
    ]
    .into_iter()
    .map(|(appearance, title)| {
        let handler = RcBlock::new(move |_: NonNull<UIAction>| emit(Event::Appearance(appearance)));
        let item = unsafe {
            UIAction::actionWithTitle_image_identifier_handler(
                &NSString::from_str(&tr(title)),
                symbol(appearance_symbol(appearance), MENU_SYMBOL).as_deref(),
                None,
                RcBlock::as_ptr(&handler),
                mtm,
            )
        };
        if appearance == current {
            item.setState(UIMenuElementState::On);
        }
        Retained::into_super(item)
    })
    .collect();
    UIMenu::menuWithChildren(&NSArray::from_retained_slice(&items), mtm)
}

/// 外观的图标：日出、月亮和星星、半边实心的圆、带一圈光点的半边实心圆。
fn appearance_symbol(appearance: Appearance) -> &'static str {
    match appearance {
        Appearance::Light => "sun.horizon.fill",
        Appearance::Dark => "moon.stars.fill",
        Appearance::MatchDevice => "circle.lefthalf.filled",
        Appearance::MatchSurroundings => "sun.lefthalf.filled",
    }
}

/// 胶囊形的底，上面放按钮。
fn capsule(frame: CGRect, mtm: MainThreadMarker) -> Retained<UIView> {
    let view = UIView::initWithFrame(UIView::alloc(mtm), frame);
    view.setBackgroundColor(Some(&UIColor::tertiarySystemFillColor()));
    view.setCornerConfiguration(&UICornerConfiguration::capsuleConfiguration());
    view
}

fn screen(view: &UIView) -> Option<Retained<UIScreen>> {
    Some(view.window()?.windowScene()?.screen())
}

pub(crate) fn rgb(color: u32) -> Retained<UIColor> {
    let channel = |shift: u32| CGFloat::from(((color >> shift) & 0xFF) as u8) / 255.0;
    UIColor::colorWithRed_green_blue_alpha(channel(16), channel(8), channel(0), 1.0)
}

fn ui_weight(weight: FontWeight) -> UIFontWeight {
    // SAFETY: 这些都是 UIKit 导出的常量。
    unsafe {
        if weight.0 >= FontWeight::BOLD.0 {
            UIFontWeightBold
        } else if weight.0 >= FontWeight::SEMIBOLD.0 {
            UIFontWeightSemibold
        } else if weight.0 >= FontWeight::MEDIUM.0 {
            UIFontWeightMedium
        } else {
            UIFontWeightRegular
        }
    }
}

/// 系统的衬线体（New York），Apple 图书的空状态标题和 Paper 主题名都用它。
pub(crate) fn serif_font(size: CGFloat, weight: UIFontWeight) -> Retained<UIFont> {
    let system = UIFont::systemFontOfSize_weight(size, weight);
    let serif = unsafe { system.fontDescriptor() }
        .fontDescriptorWithDesign(unsafe { UIFontDescriptorSystemDesignSerif });
    match serif {
        Some(serif) => UIFont::fontWithDescriptor_size(&serif, size),
        None => system,
    }
}

/// 整段同一种字体和颜色的文字。
pub(crate) fn styled(
    text: &str,
    font: &UIFont,
    color: &UIColor,
) -> Retained<NSMutableAttributedString> {
    let string = NSString::from_str(text);
    let range = NSRange::new(0, string.length());
    let styled =
        NSMutableAttributedString::initWithString(NSMutableAttributedString::alloc(), &string);
    // SAFETY: 字体、前景色属性的值分别是 UIFont、UIColor。
    unsafe {
        styled.addAttribute_value_range(NSFontAttributeName, font, range);
        styled.addAttribute_value_range(NSForegroundColorAttributeName, color, range);
    }
    styled
}

/// 按当前页签刷新列表：行高、分隔线、空状态，再重新要一遍行。
fn reload(list: &ContentsList, table: &UITableView, mtm: MainThreadMarker) {
    let tab = list.ivars().tab.get();
    let empty = {
        let contents = list.ivars().contents.borrow();
        match tab {
            Tab::Bookmarks if contents.bookmarks.is_empty() => {
                Some(Retained::into_super(empty_state(
                    "No Bookmarks",
                    "Tap the bookmark button while reading to mark a page.",
                    mtm,
                )))
            }
            Tab::Highlights if contents.highlights.is_empty() => {
                Some(Retained::into_super(empty_state(
                    "No Highlights or Notes",
                    "Touch and hold a word to start a selection, drag to take in a whole passage, then choose Highlight or Note. You can add a note to any highlight later.",
                    mtm,
                )))
            }
            _ => None,
        }
    };
    table.setRowHeight(if tab == Tab::Chapters {
        ROW
    } else {
        CARD + CARD_INSET
    });
    table.setSeparatorStyle(if tab == Tab::Chapters {
        UITableViewCellSeparatorStyle::SingleLine
    } else {
        UITableViewCellSeparatorStyle::None
    });
    table.setEstimatedRowHeight(if tab == Tab::Highlights { 126.0 } else { 0.0 });
    table.setBackgroundView(empty.as_deref());
    let selected = table
        .isEditing()
        .then(|| table.indexPathsForSelectedRows())
        .flatten();
    table.reloadData();
    if let Some(selected) = selected {
        let rows = table.numberOfRowsInSection(0);
        for path in selected {
            if path.row() < rows {
                table.selectRowAtIndexPath_animated_scrollPosition(
                    Some(&path),
                    false,
                    UITableViewScrollPosition::None,
                );
            }
        }
    }
    update_contents_actions(list, table);
}

fn set_contents_editing(list: &ContentsList, table: &UITableView, editing: bool) {
    let mtm = list.mtm();
    if let Some(button) = list.ivars().multiselect.load() {
        button.setHidden(list.ivars().tab.get() == Tab::Chapters);
        let icon = if editing { "checkmark" } else { "checklist" };
        button.setConfiguration(Some(&glass_configuration(
            symbol(icon, BUTTON_SYMBOL).as_deref(),
            mtm,
        )));
        highlights::accessibility_label(&button, if editing { "Done" } else { "Select Multiple" });
    }
    table.setEditing_animated(editing, true);
    let mut insets = table.contentInset();
    insets.bottom = if editing {
        LIST_BOTTOM + 48.0
    } else {
        LIST_BOTTOM
    };
    table.setContentInset(insets);
    table.setVerticalScrollIndicatorInsets(insets);
    reload(list, table, mtm);
}

fn update_contents_actions(list: &ContentsList, table: &UITableView) {
    let editing = table.isEditing();
    let selected = table
        .indexPathsForSelectedRows()
        .is_some_and(|paths| paths.count() > 0);
    for button in [&list.ivars().delete, &list.ivars().share] {
        if let Some(button) = button.load() {
            button.setHidden(!editing);
            button.setEnabled(editing && selected);
        }
    }
}

fn share_contents_selection(list: &ContentsList, table: &UITableView) {
    let Some(paths) = table.indexPathsForSelectedRows() else {
        return;
    };
    let mut rows: Vec<_> = paths.iter().map(|path| path.row() as usize).collect();
    rows.sort_unstable();
    let contents = list.ivars().contents.borrow();
    let items: Vec<_> = match list.ivars().tab.get() {
        Tab::Chapters => return,
        Tab::Bookmarks => rows
            .iter()
            .filter_map(|&row| contents.bookmarks.get(row))
            .map(|card| {
                let location = card.page.map_or_else(
                    || card.title.to_string(),
                    |page| format!("{} (Page {page})", card.title),
                );
                format!("{location}\n{}", card.date)
            })
            .collect(),
        Tab::Highlights => rows
            .iter()
            .filter_map(|&row| contents.highlights.get(row))
            .map(|card| {
                let mut excerpt = format!("{}\n{}", card.location.title, card.text);
                if let Some(note) = &card.note {
                    excerpt.push_str("\n\n");
                    excerpt.push_str(note);
                }
                excerpt
            })
            .collect(),
    };
    if !items.is_empty() {
        share(&format!("{}\n\n{}", contents.title, items.join("\n\n")));
    }
}

fn delete_contents_selection(list: &ContentsList, table: &UITableView) {
    let Some(paths) = table.indexPathsForSelectedRows() else {
        return;
    };
    let rows = paths.iter().map(|path| path.row() as usize);
    let event = {
        let contents = list.ivars().contents.borrow();
        match list.ivars().tab.get() {
            Tab::Bookmarks => Event::DeleteBookmarks(
                rows.filter_map(|row| contents.bookmarks.get(row).map(|card| card.target))
                    .collect(),
            ),
            Tab::Highlights => Event::DeleteHighlights(
                rows.filter_map(|row| contents.highlights.get(row).map(|card| card.selection))
                    .collect(),
            ),
            Tab::Chapters => return,
        }
    };
    set_contents_editing(list, table, false);
    emit(event);
}

/// 目录让当前章停在第三行，上面露出前两章；书签和高亮从头显示。
fn scroll_home(list: &ContentsList, table: &UITableView) {
    let (rows, rows_above) = {
        let contents = list.ivars().contents.borrow();
        match list.ivars().tab.get() {
            Tab::Chapters => (
                contents.chapters.len(),
                contents.current_chapter.unwrap_or(0).saturating_sub(2),
            ),
            Tab::Bookmarks => (contents.bookmarks.len(), 0),
            Tab::Highlights => (contents.highlights.len(), 0),
        }
    };
    let end =
        (rows as CGFloat * table.rowHeight() + LIST_BOTTOM - table.bounds().size.height).max(0.0);
    let y = (rows_above as CGFloat * table.rowHeight()).min(end);
    table.setContentOffset(CGPoint::new(0.0, y));
}

/// 目录的一行。和书签卡片一样不复用，两个标签按位置摆好：系统的列表配置按安全区排版，
/// 伸到主屏指示条底下的几行文字会被往上挤。
fn chapter_cell(
    chapter: &Chapter,
    current: bool,
    mtm: MainThreadMarker,
) -> Retained<UITableViewCell> {
    let cell = UITableViewCell::initWithStyle_reuseIdentifier(
        UITableViewCell::alloc(mtm),
        UITableViewCellStyle::Default,
        None,
    );
    let background = UIBackgroundConfiguration::clearConfiguration(mtm);
    if current {
        background.setBackgroundColor(Some(&UIColor::tertiarySystemFillColor()));
        background.setCornerRadius(14.0);
        background.setBackgroundInsets(NSDirectionalEdgeInsets {
            top: 0.0,
            leading: 12.0,
            bottom: 0.0,
            trailing: 12.0,
        });
    }
    cell.setBackgroundConfiguration(Some(&background));
    let content = cell.contentView();
    let width = content.bounds().size.width;
    let page = label(
        &chapter
            .page
            .map(|page| page.to_string())
            .unwrap_or_default(),
        15.0,
        unsafe { UIFontWeightRegular },
        &UIColor::tertiaryLabelColor(),
        mtm,
    );
    page.sizeToFit();
    let page_width = page.bounds().size.width;
    let page_x = width - PAGE_TRAILING - page_width;
    page.setFrame(CGRect::new(
        CGPoint::new(page_x, ROW / 2.0 - 10.0),
        CGSize::new(page_width, 20.0),
    ));
    page.setAutoresizingMask(UIViewAutoresizing::FlexibleLeftMargin);
    let title = label(
        &chapter.title,
        15.0,
        unsafe { UIFontWeightSemibold },
        &UIColor::labelColor(),
        mtm,
    );
    let leading = LIST_INSET + 16.0 * chapter.depth.min(5) as f64;
    title.setFrame(CGRect::new(
        CGPoint::new(leading, ROW / 2.0 - 10.0),
        CGSize::new((page_x - 8.0 - leading).max(0.0), 20.0),
    ));
    title.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth);
    content.addSubview(&title);
    content.addSubview(&page);
    cell
}

/// 书签卡片。卡片只有几张，不复用：每张新建，三个标签按位置摆好，跟着卡片宽度伸缩。
fn bookmark_cell(card: &BookmarkCard, mtm: MainThreadMarker) -> Retained<UITableViewCell> {
    let cell = UITableViewCell::initWithStyle_reuseIdentifier(
        UITableViewCell::alloc(mtm),
        UITableViewCellStyle::Default,
        None,
    );
    let background = UIBackgroundConfiguration::clearConfiguration(mtm);
    background.setBackgroundColor(Some(&UIColor::secondarySystemFillColor()));
    background.setCornerRadius(20.0);
    background.setBackgroundInsets(NSDirectionalEdgeInsets {
        top: 0.0,
        leading: CARD_INSET,
        bottom: CARD_INSET,
        trailing: CARD_INSET,
    });
    cell.setBackgroundConfiguration(Some(&background));
    let content = cell.contentView();
    let width = content.bounds().size.width;
    let regular = unsafe { UIFontWeightRegular };
    let page = label(
        &card.page.map(|page| page.to_string()).unwrap_or_default(),
        17.0,
        regular,
        &UIColor::secondaryLabelColor(),
        mtm,
    );
    page.sizeToFit();
    let page_width = page.bounds().size.width;
    let page_x = width - CARD_INSET - 19.0 - page_width;
    page.setFrame(CGRect::new(
        CGPoint::new(page_x, 27.0 - 11.0),
        CGSize::new(page_width, 22.0),
    ));
    page.setAutoresizingMask(UIViewAutoresizing::FlexibleLeftMargin);
    let title = label(&card.title, 17.0, regular, &UIColor::labelColor(), mtm);
    title.setFrame(CGRect::new(
        CGPoint::new(LIST_INSET, 27.0 - 11.0),
        CGSize::new(page_x - 8.0 - LIST_INSET, 22.0),
    ));
    title.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth);
    let date = label(
        &card.date,
        15.0,
        regular,
        &UIColor::secondaryLabelColor(),
        mtm,
    );
    date.setFrame(CGRect::new(
        CGPoint::new(LIST_INSET, 49.0 - 10.0),
        CGSize::new(width - 2.0 * LIST_INSET, 20.0),
    ));
    date.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth);
    for label in [&page, &title, &date] {
        content.addSubview(label);
    }
    cell
}

/// 空列表的提示，放在面板正中。标题是衬线体：Apple 图书用的是 New York（录屏第 34 秒）。
fn empty_state(
    title: &str,
    detail: &str,
    mtm: MainThreadMarker,
) -> Retained<UIContentUnavailableView> {
    let configuration = UIContentUnavailableConfiguration::emptyConfiguration(mtm);
    configuration.setText(Some(&NSString::from_str(&tr(title))));
    configuration
        .textProperties()
        .setFont(&serif_font(22.0, unsafe { UIFontWeightRegular }));
    configuration.setSecondaryText(Some(&NSString::from_str(&tr(detail))));
    configuration.setDirectionalLayoutMargins(NSDirectionalEdgeInsets {
        top: 0.0,
        leading: 32.0,
        bottom: 0.0,
        trailing: 32.0,
    });
    let secondary = configuration.secondaryTextProperties();
    secondary.setFont(&UIFont::systemFontOfSize_weight(15.0, unsafe {
        UIFontWeightRegular
    }));
    secondary.setColor(&UIColor::secondaryLabelColor());
    UIContentUnavailableView::initWithConfiguration(
        UIContentUnavailableView::alloc(mtm),
        &configuration,
    )
}

/// “Page 5 of 702”：“Page”是次要的灰色，页码是正文色（录屏第 30 秒）。
fn set_position(label: &UILabel, position: Option<(usize, usize)>) {
    let Some((number, total)) = position else {
        label.setAttributedText(None);
        return;
    };
    let key = "Page {0} of {1}";
    let prefix = tr(key);
    let prefix = prefix.split('{').next().unwrap_or("").trim_end();
    let text = NSMutableAttributedString::initWithString(
        NSMutableAttributedString::alloc(),
        &NSString::from_str(&tr_numbers(key, &[number, total])),
    );
    // SAFETY: 前景色属性的值就是 UIColor。
    if !prefix.is_empty() {
        unsafe {
            text.addAttribute_value_range(
                NSForegroundColorAttributeName,
                &UIColor::secondaryLabelColor(),
                NSRange::new(0, prefix.encode_utf16().count()),
            );
        }
    }
    label.setAttributedText(Some(&text));
}

pub(crate) fn label(
    text: &str,
    size: CGFloat,
    weight: UIFontWeight,
    color: &UIColor,
    mtm: MainThreadMarker,
) -> Retained<UILabel> {
    let label = UILabel::new(mtm);
    label.setText(Some(&NSString::from_str(text)));
    // SAFETY: 字体和颜色都是系统给的现成对象。
    unsafe {
        label.setFont(Some(&UIFont::systemFontOfSize_weight(size, weight)));
        label.setTextColor(Some(color));
    }
    label
}

/// GPUI 窗口的根控制器，原生面板都从它弹出。只短暂借用 `VIEWS`：弹出面板时 UIKit 可能回调进来。
pub(crate) fn root_controller() -> Option<Retained<UIViewController>> {
    let metal = VIEWS.with(|views| Some(views.borrow().as_ref()?.metal.clone()))?;
    metal.window()?.rootViewController()
}

fn cg_rect(bounds: Bounds<Pixels>) -> CGRect {
    CGRect::new(
        CGPoint::new(
            f64::from(f32::from(bounds.origin.x)),
            f64::from(f32::from(bounds.origin.y)),
        ),
        CGSize::new(
            f64::from(f32::from(bounds.size.width)),
            f64::from(f32::from(bounds.size.height)),
        ),
    )
}
