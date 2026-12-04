//! 原生 UIKit 视图层。GPUI 画不到原生视图上面，所以玻璃按钮和按钮上的图标、菜单、分享面板、
//! 目录、搜索和设置三个面板都用 UIKit。Reader 是唯一的状态持有者：它把要显示的值交给这里，这里只留 UIKit 自己必须持有的东西；
//! 用户的操作作为 `Event` 交回 Reader。

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::ptr::NonNull;

use block2::RcBlock;
use gpui::{AsyncApp, Bounds, Context, FontWeight, Pixels, SharedString, WeakEntity, Window};
use lectio_core::flow::Locator;
use lectio_core::library::PageTurn;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{
    AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGLineCap, CGLineJoin};
use objc2_foundation::{
    NSArray, NSIndexPath, NSInteger, NSLocale, NSMutableAttributedString, NSRange, NSString,
};
use objc2_ui_kit::{
    NSDirectionalEdgeInsets, NSFontAttributeName, NSForegroundColorAttributeName,
    NSIndexPathUIKitAdditions, NSLayoutConstraint, NSMutableParagraphStyle,
    NSParagraphStyleAttributeName, NSTextAlignment, UIAction, UIActivityIndicatorView,
    UIActivityIndicatorViewStyle, UIActivityViewController,
    UIAdaptivePresentationControllerDelegate, UIBackgroundConfiguration, UIBezierPath, UIButton,
    UIButtonConfiguration, UIButtonConfigurationCornerStyle, UIButtonConfigurationTitleAlignment,
    UIColor, UIContentUnavailableConfiguration, UIContentUnavailableView,
    UIContextMenuConfigurationElementOrder, UIControlEvents, UICornerConfiguration, UIEdgeInsets,
    UIEvent, UIFont, UIFontDescriptorSystemDesignSerif, UIFontWeight, UIFontWeightBold,
    UIFontWeightMedium, UIFontWeightRegular, UIFontWeightSemibold, UIGlassEffect,
    UIGlassEffectStyle, UIGraphicsImageRenderer, UIGraphicsImageRendererContext, UIImage,
    UIImageRenderingMode, UIImageSymbolConfiguration, UIImageSymbolWeight, UIImageView,
    UIImpactFeedbackGenerator, UIImpactFeedbackStyle, UILabel, UIMenu, UIMenuElement,
    UIMenuElementAttributes, UIMenuElementSize, UIMenuElementState, UIMenuOptions, UIMutableTraits,
    UIPresentationController, UIScreen, UIScrollViewContentInsetAdjustmentBehavior,
    UIScrollViewDelegate, UIScrollViewKeyboardDismissMode, UISegmentedControl,
    UISheetPresentationControllerDetent, UISlider, UITableView, UITableViewCell,
    UITableViewCellSelectionStyle, UITableViewCellSeparatorStyle, UITableViewCellStyle,
    UITableViewDataSource, UITableViewDelegate, UITableViewRowAnimation, UITableViewStyle,
    UITextField, UITextInput, UIUserInterfaceStyle, UIView, UIViewAutoresizing, UIViewController,
    UIVisualEffectView,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::reader::{Dimming, Reader};
use crate::theme::Theme;

#[derive(Clone, Debug)]
pub enum Event {
    ToggleBookmark,
    Share,
    OpenContents,
    OpenSettings,
    /// 面板上的 ✕。
    CloseSheet,
    /// 用户把面板拖下去关掉了。代码关面板时不发。
    SheetDismissed,
    /// 点了目录里的一章或一张书签卡片。
    Jump(Locator),
    FontSmaller,
    FontLarger,
    /// 点了设置面板里的一个主题色块，值是它在主题表里的序号。
    Theme(usize),
    PageTurn(PageTurn),
    LineGuideOn,
    Dimming(Dimming),
    LineGuideOff,
    OpenSearch,
    /// 在搜索框里按了搜索键或点了一条最近搜索。空串表示框被清空了，列表回到最近搜索。
    Search(SharedString),
    ClearRecentSearches,
    /// 点了一条搜索结果：命中从 `Locator` 起，到章内偏移 `end` 止。
    OpenHit(Locator, usize),
}

/// 界面栏上的三个玻璃按钮。位置用 GPUI 的逻辑点，和 UIKit 的点是同一个单位。
#[derive(Clone, Copy, PartialEq)]
pub struct Chrome {
    pub close: Bounds<Pixels>,
    pub bookmark: Bounds<Pixels>,
    pub more: Bounds<Pixels>,
    /// ✕ 和“…”的不透明度。书签另给，设置面板打开时只有它留着。
    pub opacity: f32,
    pub bookmark_opacity: f32,
    pub bookmarked: bool,
    pub dark: bool,
    /// Line Guide 开着时的压暗档位，决定“…”菜单里 Line Guide 那一项的样子。
    pub line_guide: Option<Dimming>,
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
    pub page_turn: PageTurn,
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

struct Views {
    metal: Retained<UIView>,
    overlay: Retained<Overlay>,
    _controller: Retained<UIViewController>,
    close: Retained<UIButton>,
    bookmark: Retained<UIButton>,
    more: Retained<UIButton>,
    chrome: Option<Chrome>,
}

/// 原生事件送往哪里。
struct Sink {
    reader: WeakEntity<Reader>,
    cx: AsyncApp,
}

thread_local! {
    static SINK: RefCell<Option<Sink>> = const { RefCell::new(None) };
    static VIEWS: RefCell<Option<Views>> = const { RefCell::new(None) };
    static SHEET: RefCell<Option<Sheet>> = const { RefCell::new(None) };
}

pub fn listen(cx: &mut Context<Reader>) {
    let sink = Sink {
        reader: cx.entity().downgrade(),
        cx: cx.to_async(),
    };
    SINK.with(|slot| *slot.borrow_mut() = Some(sink));
}

/// UIKit 的回调可能正好落在 GPUI 更新 Reader 的中途，所以排进前台队列，下一轮再交给 Reader。
fn emit(event: Event) {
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
            let _ = reader.update(&mut cx, |reader, cx| reader.on_native(event, cx));
        })
        .detach();
}

/// 每帧调用。第一次调用时建好浮层和按钮，之后只在值变了时改 UIKit。
pub fn chrome(window: &Window, chrome: Chrome) {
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
        if previous == Some(chrome) {
            return;
        }
        for (button, frame, opacity) in [
            (&views.close, chrome.close, chrome.opacity),
            (&views.bookmark, chrome.bookmark, chrome.bookmark_opacity),
            (&views.more, chrome.more, chrome.opacity),
        ] {
            button.setFrame(cg_rect(frame));
            button.setAlpha(f64::from(opacity));
            // 完全淡出后藏起来：合成器跳过它，玻璃也不再采样下面的页面。
            button.setHidden(opacity == 0.0);
        }
        if previous.is_none_or(|previous| previous.bookmarked != chrome.bookmarked) {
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
            views
                .overlay
                .setOverrideUserInterfaceStyle(interface_style(chrome.dark));
        }
        if previous.is_none_or(|previous| previous.line_guide != chrome.line_guide) {
            views.more.setMenu(Some(&more_menu(chrome.line_guide, mtm)));
        }
    });
}

fn interface_style(dark: bool) -> UIUserInterfaceStyle {
    if dark {
        UIUserInterfaceStyle::Dark
    } else {
        UIUserInterfaceStyle::Light
    }
}

define_class!(
    /// 盖在 Metal 视图上的透明浮层：点到空白处时 `hitTest` 返回 nil，触摸落回下面的 GPUI。
    #[unsafe(super(UIView))]
    #[thread_kind = MainThreadOnly]
    #[name = "LectioOverlay"]
    struct Overlay;

    impl Overlay {
        #[unsafe(method_id(hitTest:withEvent:))]
        fn hit_test(&self, point: CGPoint, event: Option<&UIEvent>) -> Option<Retained<UIView>> {
            let hit: Option<Retained<UIView>> =
                unsafe { msg_send![super(self), hitTest: point, withEvent: event] };
            hit.filter(|view| !std::ptr::eq(&**view, &**self))
        }
    }
);

fn attach(window: &Window, mtm: MainThreadMarker) -> Option<Views> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::UiKit(handle) = handle.as_raw() else {
        return None;
    };
    // SAFETY: gpui-pre-ios 交出来的窗口句柄就是它的 Metal 视图，窗口在它就在。
    let metal = unsafe { Retained::retain(handle.ui_view.as_ptr().cast::<UIView>()) }?;
    let superview = metal.superview()?;
    let overlay: Retained<Overlay> =
        unsafe { msg_send![Overlay::alloc(mtm), initWithFrame: metal.frame()] };
    overlay.setAutoresizingMask(
        UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight,
    );
    // 按钮的下拉菜单沿响应链找视图控制器来弹出。浮层是 Metal 视图的兄弟，不在 GPUI 控制器的视图里，
    // 没有自己的控制器时菜单根本不出来（原型实测）。也不挂成 GPUI 控制器的子控制器：那样子视图会落在父视图外面。
    let controller = UIViewController::new(mtm);
    controller.setView(Some(&overlay));
    superview.insertSubview_aboveSubview(&overlay, &metal);

    let glass_button = |name: &str| {
        UIButton::buttonWithConfiguration_primaryAction(
            &glass_configuration(symbol(name, BUTTON_SYMBOL).as_deref(), mtm),
            None,
        )
    };
    let close = glass_button("xmark");
    let bookmark = glass_button("bookmark");
    let haptic_view = metal.clone();
    bookmark.addAction_forControlEvents(
        &action(
            move || {
                let generator = UIImpactFeedbackGenerator::feedbackGeneratorWithStyle_forView(
                    UIImpactFeedbackStyle::Light,
                    &haptic_view,
                );
                generator.impactOccurred();
                emit(Event::ToggleBookmark);
            },
            mtm,
        ),
        UIControlEvents::PrimaryActionTriggered,
    );
    let more = glass_button("ellipsis");
    more.setMenu(Some(&more_menu(None, mtm)));
    more.setShowsMenuAsPrimaryAction(true);
    // 菜单从底部的按钮往上长。默认顺序会把第一项翻到离按钮最近处，Apple 图书是 Line Guide 一排在最上面。
    more.setPreferredMenuElementOrder(UIContextMenuConfigurationElementOrder::Fixed);
    for button in [&close, &bookmark, &more] {
        button.setHidden(true);
        overlay.addSubview(button);
    }
    Some(Views {
        metal,
        overlay,
        _controller: controller,
        close,
        bookmark,
        more,
        chrome: None,
    })
}

/// “…”菜单，照录屏第 16 秒：上面一排 Line Guide、Share，下面 Contents、Search Book、Themes & Settings。
/// Line Guide 开着时那一项展开成子菜单（录屏第 24 秒）：压暗档位和 Turn Off Line Guide。
fn more_menu(line_guide: Option<Dimming>, mtm: MainThreadMarker) -> Retained<UIMenu> {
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
                    &NSString::from_str(title),
                    None,
                    None,
                    UIMenuOptions::DisplayInline,
                    &NSArray::from_retained_slice(children),
                    mtm,
                ))
            };
            let turn_off = menu_item("Turn Off Line Guide", "", Event::LineGuideOff, mtm);
            Retained::into_super(UIMenu::menuWithTitle_image_identifier_options_children(
                &NSString::from_str("Line Guide"),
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
    UIMenu::menuWithChildren(
        &NSArray::from_retained_slice(&[
            Retained::into_super(row),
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
                "Themes & Settings",
                "textformat.size",
                Event::OpenSettings,
                mtm,
            )),
        ]),
        mtm,
    )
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
            &NSString::from_str(title),
            image.as_deref(),
            None,
            RcBlock::as_ptr(&handler),
            mtm,
        )
    }
}

fn action(handler: impl Fn() + 'static, mtm: MainThreadMarker) -> Retained<UIAction> {
    let block = RcBlock::new(move |_: NonNull<UIAction>| handler());
    unsafe { UIAction::actionWithHandler(RcBlock::as_ptr(&block), mtm) }
}

/// 界面栏按钮上的图标，量自 t010：✕ 宽约 17pt，书签高约 23pt。
const BUTTON_SYMBOL: f64 = 18.0;
/// 菜单里的图标跟着菜单字号走，交给系统定。
const MENU_SYMBOL: f64 = 0.0;

/// SF Symbol。按英文取图：App 的开发语言是中文，不指定时 textformat.size 会变成“大小”，录屏里是“AA”。
/// `point_size` 为 0 时用系统默认大小。
fn symbol(name: &str, point_size: f64) -> Option<Retained<UIImage>> {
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

fn glass_configuration(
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
    let Some(root) = root_controller() else {
        return;
    };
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
    root.presentViewController_animated_completion(&sheet, true, None);
}

// 目录面板，量自录屏第 30、34 秒（t030、t034）。面板顶边在 y≈63，以下坐标都相对面板左上角：
// ✕ 圆心 (41, 41)；书名中心 y=34，“Page 5 of 702”中心 y=50；分段控件 x 25–415、中心 y=89、高 31；
// 列表从 y=117 起，滚上去的行在这里齐齐切掉，没有渐隐也没有分隔线；行高 52，文字左缘 25，页码右缘 x=407，分隔线 x 25–415，当前章的底色左右各缩进 12、圆角 14。
// 书签卡片高 71、左右缩进 8、彼此隔 8、圆角 20；标题 17pt、中心离卡片顶 27；日期 15pt、中心离卡片顶 49；
// 页码右缘离卡片右边 19。
const SHEET_TOP: f64 = 63.0;
const SHEET_CLOSE: f64 = 41.0;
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
                Tab::Highlights => 0,
            };
            rows as NSInteger
        }

        #[unsafe(method_id(tableView:cellForRowAtIndexPath:))]
        fn cell(
            &self,
            _table: &UITableView,
            index_path: &NSIndexPath,
        ) -> Retained<UITableViewCell> {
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
                Tab::Highlights => None,
            };
            cell.unwrap_or_else(|| UITableViewCell::new(mtm))
        }
    }

    unsafe impl UIScrollViewDelegate for ContentsList {}

    unsafe impl UITableViewDelegate for ContentsList {
        #[unsafe(method(tableView:didSelectRowAtIndexPath:))]
        fn select(&self, table: &UITableView, index_path: &NSIndexPath) {
            table.deselectRowAtIndexPath_animated(index_path, true);
            let row = index_path.row() as usize;
            let target = {
                let contents = self.ivars().contents.borrow();
                match self.ivars().tab.get() {
                    Tab::Chapters => contents.chapters.get(row).map(|chapter| chapter.target),
                    Tab::Bookmarks => contents.bookmarks.get(row).map(|card| card.target),
                    Tab::Highlights => None,
                }
            };
            if let Some(target) = target {
                emit(Event::Jump(target));
            }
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
    controller.setOverrideUserInterfaceStyle(interface_style(contents.dark));
    // 面板自带的底色跟着弹出它的那一侧（浅色），深色主题下得自己铺一层，不然白底白字。
    view.setBackgroundColor(Some(&UIColor::systemBackgroundColor()));

    let table = UITableView::initWithFrame_style(
        UITableView::alloc(mtm),
        CGRect::new(
            CGPoint::new(0.0, LIST_TOP),
            CGSize::new(width, view.bounds().size.height - LIST_TOP),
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
    table.topEdgeEffect().setHidden(true);
    table.setSeparatorInset(UIEdgeInsets {
        top: 0.0,
        left: LIST_INSET,
        bottom: 0.0,
        right: LIST_INSET,
    });
    let title = contents.title.clone();
    let position = contents.position;
    let list = ContentsList::alloc(mtm).set_ivars(ListState {
        contents: RefCell::new(contents),
        tab: Cell::new(Tab::Chapters),
    });
    let list: Retained<ContentsList> = unsafe { msg_send![super(list), init] };
    table.setDataSource(Some(ProtocolObject::from_ref(&*list)));
    // SAFETY: `list` 由 SHEET 拿着，活得比面板长。
    unsafe { table.setDelegate(Some(ProtocolObject::from_ref(&*list))) };
    view.addSubview(&table);

    let header = UIView::initWithFrame(
        UIView::alloc(mtm),
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, LIST_TOP)),
    );
    header.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth);

    let close = UIButton::buttonWithConfiguration_primaryAction(
        &glass_configuration(symbol("xmark", BUTTON_SYMBOL).as_deref(), mtm),
        Some(&action(|| emit(Event::CloseSheet), mtm)),
    );
    close.setFrame(CGRect::new(
        CGPoint::new(SHEET_CLOSE - 22.0, SHEET_CLOSE - 22.0),
        CGSize::new(44.0, 44.0),
    ));
    header.addSubview(&close);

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
                reload(&list, &table, mtm);
                scroll_home(&list, &table);
            });
            unsafe {
                UIAction::actionWithTitle_image_identifier_handler(
                    &NSString::from_str(title),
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
    header.addSubview(&segments);
    view.addSubview(&header);

    reload(&list, &table, mtm);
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
        controller.setOverrideUserInterfaceStyle(interface_style(contents.dark));
    }
    if previous.chapters != contents.chapters
        || previous.current_chapter != contents.current_chapter
        || previous.bookmarks != contents.bookmarks
    {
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
    controller.setOverrideUserInterfaceStyle(interface_style(search.dark));
    view.setBackgroundColor(Some(&UIColor::systemBackgroundColor()));

    let title = label(
        "Search Book",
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
    let row: Retained<Overlay> = unsafe { msg_send![Overlay::alloc(mtm), init] };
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
    field.setPlaceholder(Some(&NSString::from_str("In this book")));
    field.setText(Some(&NSString::from_str(query)));
    field.setFont(Some(&UIFont::systemFontOfSize(17.0)));
    // UITextField 把 UITextInputTraits 的 setter 转发给内部对象，类上查不到这个方法，objc2 的调试检查会 panic，
    // 只能不经检查直接发（原型分支实测）。6 是 UIReturnKeySearch；框里没字时搜索键是灰的（录屏第 40 秒）。
    unsafe {
        let send: unsafe extern "C" fn(*const AnyObject, Sel, isize) =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        send(Retained::as_ptr(&field).cast(), sel!(setReturnKeyType:), 6);
        let send: unsafe extern "C" fn(*const AnyObject, Sel, bool) =
            std::mem::transmute(objc_msgSend as unsafe extern "C" fn());
        send(
            Retained::as_ptr(&field).cast(),
            sel!(setEnablesReturnKeyAutomatically:),
            true,
        );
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

fn field_text(field: &UITextField) -> String {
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
        controller.setOverrideUserInterfaceStyle(interface_style(search.dark));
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
        title.setText(Some(&NSString::from_str("Recent Searches")));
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
        configuration.setTitle(Some(&NSString::from_str("Clear")));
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
        if searching {
            "Searching..."
        } else {
            "No Results"
        },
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
// A/A 胶囊 x 31–268.5、y 74.5–122.5，刻度点在它下面 8pt、间距 10；
// 翻页和外观胶囊 x 281–409.5，两个图标的中心在胶囊里 x=36、88；
// 亮度条中心 y=149.5，轨道 x 57–381；
// 主题色块 117.5×90.5、圆角 18.5，三列左缘 31、161、291.5，两行上缘 193、301；
// Customize y 408–454.5。
const SETTINGS_HEIGHT: f64 = 500.0;
const SETTINGS_CLOSE: (f64, f64) = (41.5, 40.5);
const SETTINGS_TITLE_X: f64 = 77.0;
const PILL_TOP: f64 = 74.5;
const PILL_HEIGHT: f64 = 48.0;
const FONT_PILL: (f64, f64) = (31.0, 237.5);
const TURN_PILL: (f64, f64) = (281.0, 128.5);
const TURN_ICONS: [f64; 2] = [36.0, 88.0];
const DOT: f64 = 3.5;
const DOT_GAP: f64 = 6.5;
const BRIGHTNESS_Y: f64 = 149.5;
const TRACK: (f64, f64) = (57.0, 381.0);
const SUN_X: (f64, f64) = (39.5, 399.5);
const TILE: (f64, f64) = (117.5, 90.5);
const TILE_X: [f64; 3] = [31.0, 161.0, 291.5];
const TILE_Y: [f64; 2] = [193.0, 301.0];
const CUSTOMIZE_TOP: f64 = 408.0;
const CUSTOMIZE_HEIGHT: f64 = 46.5;

/// 设置面板上随 Reader 的值变化的视图。
#[derive(Clone)]
struct SettingsViews {
    smaller: Retained<UIButton>,
    larger: Retained<UIButton>,
    dots: Retained<UIView>,
    dot_views: Vec<Retained<UIView>>,
    turn: Retained<UIButton>,
    tiles: Vec<Retained<UIButton>>,
    themes: &'static [Theme],
}

/// 从底部弹出设置面板：字号、翻页和外观、亮度、主题、自定义。
pub fn open_settings(settings: Settings, themes: &'static [Theme]) {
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
        CGSize::new(width, SETTINGS_HEIGHT),
    ));

    let close = UIButton::buttonWithConfiguration_primaryAction(
        &glass_configuration(symbol("xmark", BUTTON_SYMBOL).as_deref(), mtm),
        Some(&action(|| emit(Event::CloseSheet), mtm)),
    );
    close.setFrame(CGRect::new(
        CGPoint::new(SETTINGS_CLOSE.0 - 22.0, SETTINGS_CLOSE.1 - 22.0),
        CGSize::new(44.0, 44.0),
    ));
    view.addSubview(&close);
    let title = label(
        "Themes & Settings",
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
            "A",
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
    let row = settings.font_steps as f64 * (DOT + DOT_GAP) - DOT_GAP;
    let dot_views: Vec<Retained<UIView>> = (0..settings.font_steps)
        .map(|step| {
            let dot = UIView::initWithFrame(
                UIView::alloc(mtm),
                CGRect::new(
                    CGPoint::new(
                        (FONT_PILL.1 - row) / 2.0 + step as f64 * (DOT + DOT_GAP),
                        0.0,
                    ),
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
    // 菜单和按钮上的图标跟着当前方式变，由 `apply_settings` 设。
    let turn = pill_button(TURN_ICONS[0]);
    // 外观只做了 Light，菜单里其余几项灰着。
    let appearance = pill_button(TURN_ICONS[1]);
    let configuration = UIButtonConfiguration::plainButtonConfiguration(mtm);
    configuration.setImage(symbol("sun.horizon.fill", 17.0).as_deref());
    configuration.setBaseForegroundColor(Some(&UIColor::labelColor()));
    appearance.setConfiguration(Some(&configuration));
    appearance.setMenu(Some(&choice_menu(&["Light", "Dark", "Match System"], mtm)));
    view.addSubview(&turn_pill);

    for (name, center_x) in [("sun.min.fill", SUN_X.0), ("sun.max.fill", SUN_X.1)] {
        let sun =
            UIImageView::initWithImage(UIImageView::alloc(mtm), symbol(name, 17.0).as_deref());
        // SAFETY: 颜色是系统给的现成对象。
        unsafe { sun.setTintColor(Some(&UIColor::labelColor())) };
        sun.setCenter(CGPoint::new(center_x, BRIGHTNESS_Y));
        view.addSubview(&sun);
    }
    let slider = UISlider::initWithFrame(
        UISlider::alloc(mtm),
        CGRect::new(
            CGPoint::new(TRACK.0, BRIGHTNESS_Y - 15.0),
            CGSize::new(TRACK.1 - TRACK.0, 30.0),
        ),
    );
    slider.setMinimumTrackTintColor(Some(&UIColor::labelColor()));
    // 亮度是系统的状态，不归 Reader 管：滑块直接读写屏幕亮度。
    if let Some(screen) = screen(&root_view) {
        slider.setValue(screen.brightness() as f32);
    }
    let weak = Weak::from_retained(&slider);
    slider.addAction_forControlEvents(
        &action(
            move || {
                let Some(slider) = weak.load() else {
                    return;
                };
                if let Some(screen) = screen(&slider) {
                    screen.setBrightness(CGFloat::from(slider.value()));
                }
            },
            mtm,
        ),
        UIControlEvents::ValueChanged,
    );
    view.addSubview(&slider);

    let tiles: Vec<Retained<UIButton>> = themes
        .iter()
        .enumerate()
        .map(|(index, theme)| {
            let tile = UIButton::buttonWithConfiguration_primaryAction(
                &tile_configuration(theme, false, mtm),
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

    // 自定义主题还没做：按钮在，点了没反应。
    let customize = UIButtonConfiguration::grayButtonConfiguration(mtm);
    customize.setImage(symbol("gear", 14.0).as_deref());
    customize.setImagePadding(8.0);
    customize.setAttributedTitle(Some(&styled(
        "Customize",
        &UIFont::systemFontOfSize_weight(17.0, unsafe { UIFontWeightSemibold }),
        &UIColor::labelColor(),
    )));
    customize.setBaseForegroundColor(Some(&UIColor::labelColor()));
    customize.setCornerStyle(UIButtonConfigurationCornerStyle::Capsule);
    let customize = UIButton::buttonWithConfiguration_primaryAction(&customize, None);
    customize.setFrame(CGRect::new(
        CGPoint::new(FONT_PILL.0, CUSTOMIZE_TOP),
        CGSize::new(TURN_PILL.0 + TURN_PILL.1 - FONT_PILL.0, CUSTOMIZE_HEIGHT),
    ));
    view.addSubview(&customize);

    if let Some(sheet) = controller.sheetPresentationController() {
        // detent 量的是底部安全区以上的那段，面板自己会往下再伸出安全区那么高。
        let bottom = root_view.safeAreaInsets().bottom;
        let height = RcBlock::new(move |_| SETTINGS_HEIGHT - bottom);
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
        tiles,
        themes,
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
    if previous.is_none_or(|previous| previous.theme != settings.theme) {
        for (index, (tile, theme)) in views.tiles.iter().zip(views.themes).enumerate() {
            tile.setConfiguration(Some(&tile_configuration(
                theme,
                index == settings.theme,
                mtm,
            )));
        }
    }
    if previous.is_none_or(|previous| previous.dark != settings.dark) {
        let style = interface_style(settings.dark);
        controller.setOverrideUserInterfaceStyle(style);
        // 面板的玻璃跟着弹出它的那一侧取深浅，只改控制器的话深色主题下是浅色玻璃配白字。
        if let Some(presentation) = controller.presentationController() {
            presentation.traitOverrides().setUserInterfaceStyle(style);
        }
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
    let glyphs = styled(
        "大小",
        &UIFont::systemFontOfSize_weight(28.0, ui_weight(theme.heading_weight)),
        &text,
    );
    // SAFETY: 字体属性的值就是 UIFont。
    unsafe {
        glyphs.addAttribute_value_range(
            NSFontAttributeName,
            &UIFont::systemFontOfSize_weight(14.0, ui_weight(theme.heading_weight)),
            NSRange::new(1, 1),
        );
    }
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
    configuration.setAttributedSubtitle(Some(&styled(theme.name, &name_font, &text)));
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

/// 翻页方式菜单，照录屏第 77.5 秒：Slide、Curl、Fast Fade、Scroll 从上到下，当前那项打勾。还没做的方式灰着。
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
                &NSString::from_str(title),
                Some(&turn_icon(turn, 1.0)),
                None,
                RcBlock::as_ptr(&handler),
                mtm,
            )
        };
        if turn == current {
            item.setState(UIMenuElementState::On);
        }
        if turn != PageTurn::Slide {
            item.setAttributes(UIMenuElementAttributes::Disabled);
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

/// 菜单里只有第一项做好了：打着勾，其余灰着。
fn choice_menu(choices: &[&str], mtm: MainThreadMarker) -> Retained<UIMenu> {
    let items: Vec<Retained<UIMenuElement>> = choices
        .iter()
        .enumerate()
        .map(|(index, title)| {
            let handler = RcBlock::new(|_: NonNull<UIAction>| {});
            let item = unsafe {
                UIAction::actionWithTitle_image_identifier_handler(
                    &NSString::from_str(title),
                    None,
                    None,
                    RcBlock::as_ptr(&handler),
                    mtm,
                )
            };
            if index == 0 {
                item.setState(UIMenuElementState::On);
            } else {
                item.setAttributes(UIMenuElementAttributes::Disabled);
            }
            Retained::into_super(item)
        })
        .collect();
    UIMenu::menuWithChildren(&NSArray::from_retained_slice(&items), mtm)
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

fn rgb(color: u32) -> Retained<UIColor> {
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
fn serif_font(size: CGFloat, weight: UIFontWeight) -> Retained<UIFont> {
    let system = UIFont::systemFontOfSize_weight(size, weight);
    let serif = unsafe { system.fontDescriptor() }
        .fontDescriptorWithDesign(unsafe { UIFontDescriptorSystemDesignSerif });
    match serif {
        Some(serif) => UIFont::fontWithDescriptor_size(&serif, size),
        None => system,
    }
}

/// 整段同一种字体和颜色的文字。
fn styled(text: &str, font: &UIFont, color: &UIColor) -> Retained<NSMutableAttributedString> {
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
            Tab::Chapters => None,
            Tab::Bookmarks if !contents.bookmarks.is_empty() => None,
            Tab::Bookmarks => Some((
                "No Bookmarks",
                "Tap the bookmark button while reading to mark a page.",
            )),
            Tab::Highlights => Some((
                "No Highlights or Notes",
                "Touch and hold a word to start a selection, drag to take in a whole passage, \
                 then choose Highlight or Note. You can add a note to any highlight later.",
            )),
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
    let empty = empty.map(|(title, detail)| empty_state(title, detail, mtm));
    table.setBackgroundView(empty.as_deref().map(|view| &**view));
    table.reloadData();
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
            Tab::Highlights => (0, 0),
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
    title.setFrame(CGRect::new(
        CGPoint::new(LIST_INSET, ROW / 2.0 - 10.0),
        CGSize::new(page_x - 8.0 - LIST_INSET, 20.0),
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
    background.setBackgroundColor(Some(&UIColor::tertiarySystemFillColor()));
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
        &UIColor::tertiaryLabelColor(),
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
        &UIColor::tertiaryLabelColor(),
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
    configuration.setText(Some(&NSString::from_str(title)));
    configuration
        .textProperties()
        .setFont(&serif_font(22.0, unsafe { UIFontWeightRegular }));
    configuration.setSecondaryText(Some(&NSString::from_str(detail)));
    configuration.setDirectionalLayoutMargins(NSDirectionalEdgeInsets {
        top: 0.0,
        leading: 38.0,
        bottom: 0.0,
        trailing: 38.0,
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
    let text = NSMutableAttributedString::initWithString(
        NSMutableAttributedString::alloc(),
        &NSString::from_str(&format!("Page {number} of {total}")),
    );
    // SAFETY: 前景色属性的值就是 UIColor。
    unsafe {
        text.addAttribute_value_range(
            NSForegroundColorAttributeName,
            &UIColor::secondaryLabelColor(),
            NSRange::new(0, 4),
        );
    }
    label.setAttributedText(Some(&text));
}

fn label(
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
fn root_controller() -> Option<Retained<UIViewController>> {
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
