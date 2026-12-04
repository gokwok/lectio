//! 原生 UIKit 视图层。GPUI 画不到原生视图上面，所以玻璃按钮和按钮上的图标、菜单、分享面板、
//! 目录面板都用 UIKit。Reader 是唯一的状态持有者：它把要显示的值交给这里，这里只留 UIKit 自己必须持有的东西；
//! 用户的操作作为 `Event` 交回 Reader。

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;

use block2::RcBlock;
use gpui::{AsyncApp, Bounds, Context, Pixels, SharedString, WeakEntity, Window};
use lectio_core::flow::Locator;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{
    AllocAnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSIndexPath, NSInteger, NSLocale, NSMutableAttributedString, NSRange, NSString,
};
use objc2_ui_kit::{
    NSDirectionalEdgeInsets, NSForegroundColorAttributeName, NSIndexPathUIKitAdditions,
    NSTextAlignment, UIAction, UIActivityViewController, UIAdaptivePresentationControllerDelegate,
    UIBackgroundConfiguration, UIButton, UIButtonConfiguration, UIColor,
    UIContentUnavailableConfiguration, UIContentUnavailableView,
    UIContextMenuConfigurationElementOrder, UIControlEvents, UIEdgeInsets, UIEvent, UIFont,
    UIFontDescriptorSystemDesignSerif, UIFontWeight, UIFontWeightRegular, UIFontWeightSemibold,
    UIImage, UIImageRenderingMode, UIImageSymbolConfiguration, UIImageSymbolWeight,
    UIImpactFeedbackGenerator, UIImpactFeedbackStyle, UILabel, UIMenu, UIMenuElement,
    UIMenuElementAttributes, UIMenuElementSize, UIMenuOptions, UIPresentationController,
    UIScrollViewContentInsetAdjustmentBehavior, UIScrollViewDelegate, UISegmentedControl,
    UITableView, UITableViewCell, UITableViewCellSeparatorStyle, UITableViewCellStyle,
    UITableViewDataSource, UITableViewDelegate, UITableViewStyle, UIUserInterfaceStyle, UIView,
    UIViewAutoresizing, UIViewController,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::reader::Reader;

#[derive(Clone, Copy, Debug)]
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
    static CONTENTS: RefCell<Option<ContentsSheet>> = const { RefCell::new(None) };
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
    more.setMenu(Some(&more_menu(mtm)));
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
/// Line Guide 和搜索还没做，先灰着。
fn more_menu(mtm: MainThreadMarker) -> Retained<UIMenu> {
    let row = UIMenu::menuWithTitle_image_identifier_options_children(
        &NSString::new(),
        None,
        None,
        UIMenuOptions::DisplayInline,
        &NSArray::from_retained_slice(&[
            menu_item("Line Guide", "text.line.magnify", None, mtm),
            menu_item("Share", "square.and.arrow.up", Some(Event::Share), mtm),
        ]),
        mtm,
    );
    row.setPreferredElementSize(UIMenuElementSize::Medium);
    UIMenu::menuWithChildren(
        &NSArray::from_retained_slice(&[
            Retained::into_super(row),
            menu_item(
                "Contents",
                "list.bullet.rectangle.portrait",
                Some(Event::OpenContents),
                mtm,
            ),
            menu_item("Search Book", "magnifyingglass", None, mtm),
            menu_item(
                "Themes & Settings",
                "textformat.size",
                Some(Event::OpenSettings),
                mtm,
            ),
        ]),
        mtm,
    )
}

/// `event` 为 None 的项是还没做的功能，显示成禁用。
fn menu_item(
    title: &str,
    symbol: &str,
    event: Option<Event>,
    mtm: MainThreadMarker,
) -> Retained<UIMenuElement> {
    let handler = RcBlock::new(move |_: NonNull<UIAction>| {
        if let Some(event) = event {
            emit(event);
        }
    });
    let image = self::symbol(symbol, MENU_SYMBOL);
    let item = unsafe {
        UIAction::actionWithTitle_image_identifier_handler(
            &NSString::from_str(title),
            image.as_deref(),
            None,
            RcBlock::as_ptr(&handler),
            mtm,
        )
    };
    if event.is_none() {
        item.setAttributes(UIMenuElementAttributes::Disabled);
    }
    Retained::into_super(item)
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

/// 弹出着的目录面板。关面板时从这里取出来，只关它自己。
struct ContentsSheet {
    controller: Retained<UIViewController>,
    // 展示代理、数据源都是 UIKit 的弱引用，得有人拿着。
    _delegate: Retained<SheetDelegate>,
    list: Retained<ContentsList>,
    table: Retained<UITableView>,
    position: Retained<UILabel>,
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
    // SAFETY: `list` 由 CONTENTS 拿着，活得比面板长。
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

    let delegate: Retained<SheetDelegate> = unsafe { msg_send![SheetDelegate::alloc(mtm), init] };
    if let Some(presentation) = controller.presentationController() {
        // SAFETY: `delegate` 由 CONTENTS 拿着，活得比面板长。
        unsafe { presentation.setDelegate(Some(ProtocolObject::from_ref(&*delegate))) };
    }
    CONTENTS.with(|slot| {
        *slot.borrow_mut() = Some(ContentsSheet {
            controller: controller.clone(),
            _delegate: delegate,
            list,
            table,
            position: position_label,
        });
    });
    root.presentViewController_animated_completion(&controller, true, None);
}

/// 面板开着时每帧调用；和上次显示的一样就什么都不做。只刷新内容，不动滚动位置和页签。
pub fn update_contents(contents: &Contents) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some((controller, list, table, position)) = CONTENTS.with(|slot| {
        let slot = slot.borrow();
        let sheet = slot.as_ref()?;
        Some((
            sheet.controller.clone(),
            sheet.list.clone(),
            sheet.table.clone(),
            sheet.position.clone(),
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

/// 关掉目录面板。两次关（先点 ✕ 再收到拖下去的通知，或者反过来）时第二次什么都不做；
/// 面板已经被拖下去时它不再有 presenting，也什么都不做。只关它自己，不碰别的弹出层。
pub fn close_contents() {
    let Some(sheet) = CONTENTS.with(|slot| slot.borrow_mut().take()) else {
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
    let system = UIFont::systemFontOfSize_weight(22.0, unsafe { UIFontWeightRegular });
    let serif = unsafe { system.fontDescriptor() }
        .fontDescriptorWithDesign(unsafe { UIFontDescriptorSystemDesignSerif });
    if let Some(serif) = serif {
        configuration
            .textProperties()
            .setFont(&UIFont::fontWithDescriptor_size(&serif, 22.0));
    }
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
