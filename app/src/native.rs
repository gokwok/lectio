//! 原生 UIKit 视图层。GPUI 画不到原生视图上面，所以玻璃按钮和按钮上的图标、菜单、分享面板都用 UIKit。
//! Reader 是唯一的状态持有者：它把要显示的值交给这里，这里只留 UIKit 自己必须持有的东西；
//! 用户的操作作为 `Event` 交回 Reader。

use std::cell::RefCell;
use std::ptr::NonNull;

use block2::RcBlock;
use gpui::{AsyncApp, Bounds, Context, Pixels, WeakEntity, Window};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSLocale, NSString};
use objc2_ui_kit::{
    UIAction, UIActivityViewController, UIButton, UIButtonConfiguration, UIColor,
    UIContextMenuConfigurationElementOrder, UIControlEvents, UIEvent, UIImage,
    UIImageRenderingMode, UIImageSymbolConfiguration, UIImageSymbolWeight,
    UIImpactFeedbackGenerator, UIImpactFeedbackStyle, UIMenu, UIMenuElement,
    UIMenuElementAttributes, UIMenuElementSize, UIMenuOptions, UIUserInterfaceStyle, UIView,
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
            views.overlay.setOverrideUserInterfaceStyle(if chrome.dark {
                UIUserInterfaceStyle::Dark
            } else {
                UIUserInterfaceStyle::Light
            });
        }
    });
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
