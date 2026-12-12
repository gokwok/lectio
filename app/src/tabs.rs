//! 外壳的 UIKit 部分：Liquid Glass 标签栏和五个标签页、导入用的文件选择器、提示框。
//! 标签栏控制器从 GPUI 窗口的根控制器全屏弹出（overFullScreen），盖住下面的 GPUI 视图；打开书时收起，
//! 露出 GPUI 画的阅读器，关书时再弹出来。这样标签栏、导航栏、菜单和面板都在正常的控制器层级里，
//! 不用像阅读器的按钮那样挂在脱离层级的控制器上。

use std::cell::RefCell;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::rc::Rc;
use std::time::{Duration, Instant};

use block2::RcBlock;

use gpui::{AsyncApp, Context, WeakEntity, Window};
use lectio_core::library::{Collection, Tab};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, ClassType, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSDictionary, NSNotification, NSNotificationCenter, NSString, NSURL,
};
use objc2_ui_kit::{
    NSFontAttributeName, NSMutableParagraphStyle, NSParagraphStyleAttributeName,
    UIAccessibilityIsReduceMotionEnabled, UIAlertAction, UIAlertActionStyle, UIAlertController,
    UIAlertControllerStyle, UIApplication, UIApplicationDidBecomeActiveNotification,
    UIApplicationSignificantTimeChangeNotification, UIApplicationState,
    UIApplicationWillResignActiveNotification, UIButton, UIColor, UIDocumentPickerDelegate,
    UIDocumentPickerViewController, UIFontWeightBold, UIGraphicsImageRenderer,
    UIGraphicsImageRendererContext, UIImageView, UIModalPresentationStyle, UIModalTransitionStyle,
    UINavigationController, UINavigationControllerDelegate, UINavigationItemLargeTitleDisplayMode,
    UIScrollView, UITabBarController, UITabBarControllerDelegate, UITabBarItem, UIView,
    UIViewAnimationOptions, UIViewController, UIViewControllerTransition, UIWindow,
    UIZoomTransitionSourceViewProviderContext,
};
use objc2_uniform_type_identifiers::UTType;
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::collections::{CollectionsSheet, collection_title};
use crate::home::HomeController;
use crate::localization::tr;
use crate::native::{serif_font, symbol};
use crate::radio::{Snapshot as RadioSnapshot, views as fm};
use crate::shelf::LibraryList;
use crate::shell::{Shelf, Shell, ShellEvent};
use crate::store::{SearchScreen, Store};

/// 标签栏的五项，按显示顺序：名字、SF Symbol、对应的 `Tab`（新录屏 `crops/tabbar.png`）。
const TABS: [(&str, &str, Tab); 5] = [
    ("Home", "house.fill", Tab::Home),
    ("Library", "books.vertical.fill", Tab::Library),
    ("Book Store", "bag.fill", Tab::BookStore),
    ("FM", "dot.radiowaves.left.and.right", Tab::Radio),
    ("Search", "magnifyingglass", Tab::Search),
];

/// 大标题：衬线粗体，约 34pt（新录屏 `crops/lib_header.png`）；收进导航栏后 17pt。
const LARGE_TITLE: f64 = 34.0;
const INLINE_TITLE: f64 = 17.0;
const TITLE_INSET: f64 = 33.0;

struct Sink {
    shell: WeakEntity<Shell>,
    cx: AsyncApp,
    store: Rc<Store>,
}

struct Views {
    root: Retained<UIViewController>,
    tabs: Retained<UITabBarController>,
    radio: Rc<fm::Views>,
    /// 电台标签页的导航控制器：换样式时换掉它的根页面。
    radio_navigation: Retained<UINavigationController>,
    _delegate: Retained<TabsDelegate>,
    library: LibraryList,
    home: Retained<HomeController>,
    search: Rc<SearchScreen>,
    /// Library 标签页的导航控制器：分类页推在它上面。
    navigation: Retained<UINavigationController>,
    _navigation_delegate: Retained<NavigationDelegate>,
    /// 最近一次弹出的 Collections 面板（可能已经关了）。
    sheet: Option<CollectionsSheet>,
    /// 推在书库上面的分类页。
    page: Option<LibraryList>,
    presented: bool,
    shelf: Rc<Shelf>,
    cover: Option<CoverOrigin>,
    /// 读书时阅读页上封面图的位置：关书时封面从这里缩回书架。
    reading_cover: Option<CGRect>,
}

struct CoverOrigin {
    book: String,
    frame: CGRect,
    snapshot: Option<Retained<UIView>>,
    tapped: Instant,
}

/// 开书的封面过渡落在哪里。阅读器排好第一页之前是 `Pending`；停在封面页（只有一张图）时是那张图在窗口里的位置，
/// 停在别处是 `Elsewhere`，这时封面照旧放大到屏幕中间再淡出。
pub enum CoverLanding {
    Pending,
    Page(CGRect),
    Elsewhere,
}

/// 点开封面后最多等阅读器这么久排好第一页，再晚就不等了，照旧放大到屏幕中间。
const LANDING_WAIT: Duration = Duration::from_millis(150);

thread_local! {
    static SINK: RefCell<Option<Sink>> = const { RefCell::new(None) };
    static VIEWS: RefCell<Option<Views>> = const { RefCell::new(None) };
    // 文件选择器的代理：选择器只弱引用它。
    static PICKER: RefCell<Option<Retained<PickerDelegate>>> = const { RefCell::new(None) };
}

pub fn listen(store: Rc<Store>, cx: &mut Context<Shell>) {
    let sink = Sink {
        shell: cx.entity().downgrade(),
        cx: cx.to_async(),
        store,
    };
    SINK.with(|slot| *slot.borrow_mut() = Some(sink));
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    // UIKit 发出这几个通知的线程就是 App 主线程，观察者跟着 App 活。
    for (name, event) in unsafe {
        [
            (
                UIApplicationDidBecomeActiveNotification,
                ShellEvent::Foreground(true),
            ),
            (
                UIApplicationWillResignActiveNotification,
                ShellEvent::Foreground(false),
            ),
            (
                UIApplicationSignificantTimeChangeNotification,
                ShellEvent::ReadingDateChanged,
            ),
        ]
    } {
        let handler = RcBlock::new(move |_: NonNull<NSNotification>| emit(event.clone()));
        let _observer = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                Some(name),
                None,
                None,
                &handler,
            )
        };
    }
    if UIApplication::sharedApplication(mtm).applicationState() == UIApplicationState::Active {
        emit(ShellEvent::Foreground(true));
    }
}

/// 和阅读器那边一样排进前台队列：UIKit 的回调可能正落在 GPUI 更新 Shell 的中途。
pub(crate) fn emit(event: ShellEvent) {
    let Some((shell, mut cx)) = SINK.with(|sink| {
        let sink = sink.borrow();
        let sink = sink.as_ref()?;
        Some((sink.shell.clone(), sink.cx.clone()))
    }) else {
        return;
    };
    cx.foreground_executor()
        .clone()
        .spawn(async move {
            let _ = shell.update(&mut cx, |shell, cx| shell.on_native(event, cx));
        })
        .detach();
}

pub(crate) fn store_download_finished(
    edition: &lectio_core::library::StoreEdition,
    result: &anyhow::Result<String>,
) {
    if let Some(store) = SINK.with(|sink| Some(sink.borrow().as_ref()?.store.clone())) {
        store.download_imported(edition, result);
    }
}

pub(crate) fn redownload(edition: lectio_core::library::StoreEdition) {
    if let (Some(store), Some(owner)) = (
        SINK.with(|sink| Some(sink.borrow().as_ref()?.store.clone())),
        top_controller(),
    ) {
        store.download_edition(&owner, edition);
    }
}

pub(crate) fn watch_download_badge(
    edition: &lectio_core::library::StoreEdition,
    button: &UIButton,
) {
    if let Some(store) = SINK.with(|sink| Some(sink.borrow().as_ref()?.store.clone())) {
        store.watch_download_badge(edition, button);
    }
}

pub(crate) fn open_book_from_cover(book: &str, cover: &UIView) {
    let origin = if UIAccessibilityIsReduceMotionEnabled() {
        None
    } else {
        cover.window().and_then(|window| {
            let frame = visible_cover_frame(cover, &window)?;
            let snapshot = cover.snapshotViewAfterScreenUpdates(false)?;
            snapshot.setFrame(frame);
            Some(CoverOrigin {
                book: book.to_owned(),
                frame,
                snapshot: Some(snapshot),
                tapped: Instant::now(),
            })
        })
    };
    VIEWS.with(|views| {
        if let Some(views) = views.borrow_mut().as_mut() {
            views.cover = origin;
        }
    });
    emit(ShellEvent::OpenBook(book.to_owned()));
}

pub(crate) fn cancel_cover_open() {
    VIEWS.with(|views| {
        if let Some(views) = views.borrow_mut().as_mut() {
            views.cover = None;
        }
    });
}

/// 每帧调用。第一次调用时建好标签栏；书库变了刷新列表；在读书时收起标签栏，没在读时弹出来。
pub fn sync(
    window: &mut Window,
    reading: Option<&str>,
    landing: CoverLanding,
    shelf: &Rc<Shelf>,
    radio: &crate::radio::Radio,
) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let built = VIEWS.with(|views| views.borrow().is_some());
    if !built {
        // 窗口还没接上场景时没有根控制器，下一帧再来。
        let Some(root) = root_controller(window) else {
            window.request_animation_frame();
            return;
        };
        let Some(store) = SINK.with(|sink| Some(sink.borrow().as_ref()?.store.clone())) else {
            return;
        };
        store.update_library(&shelf.books);
        let views = build(root, shelf, &store, radio, mtm);
        VIEWS.with(|slot| *slot.borrow_mut() = Some(views));
        if let Some(radio) = radio.snapshot() {
            update_radio(radio);
        }
    }
    // 只短暂借用 VIEWS：下面调 UIKit 时它可能回调进来。
    let Some((root, tabs, presented, changed, waiting)) = VIEWS.with(|views| {
        let mut views = views.borrow_mut();
        let views = views.as_mut()?;
        let changed = !Rc::ptr_eq(&views.shelf, shelf);
        views.shelf = shelf.clone();
        let presented = views.presented;
        // 从书架点开一本书：书架先留着，等阅读器排好第一页，封面才知道落在哪里。
        let waiting = presented
            && matches!(landing, CoverLanding::Pending)
            && views.cover.as_ref().is_some_and(|origin| {
                Some(origin.book.as_str()) == reading
                    && origin.snapshot.is_some()
                    && origin.tapped.elapsed() < LANDING_WAIT
            });
        views.presented = reading.is_none() || waiting;
        if reading.is_some() {
            views.reading_cover = match landing {
                CoverLanding::Page(rect) => Some(rect),
                _ => None,
            };
        }
        Some((
            views.root.clone(),
            views.tabs.clone(),
            presented && !waiting,
            changed,
            waiting,
        ))
    }) else {
        return;
    };
    if waiting {
        window.request_animation_frame();
    }
    if changed {
        if let Some(store) = SINK.with(|sink| Some(sink.borrow().as_ref()?.store.clone())) {
            store.update_library(&shelf.books);
        }
        let search = VIEWS.with(|views| Some(views.borrow().as_ref()?.search.clone()));
        if let Some(search) = search {
            search.show_library(shelf.clone());
        }
        VIEWS.with(|views| {
            if let Some(views) = views.borrow().as_ref() {
                views.library.show(shelf.clone());
                views.home.show(shelf.clone());
                if let Some(sheet) = &views.sheet {
                    sheet.show(shelf.clone());
                }
                if let Some(page) = &views.page {
                    page.show(shelf.clone());
                }
            }
        });
    }
    match (reading, presented) {
        // 动画的模态退场在整段过渡里吞掉触摸，书已经露出来了第一下点按却没反应。
        // 改成立刻退场，再让一张不接触摸的快照淡出。
        (Some(book), true) => {
            let snapshot = top_controller().and_then(|controller| {
                let view = controller.view()?;
                let snapshot = view.snapshotViewAfterScreenUpdates(false)?;
                snapshot.setFrame(view.convertRect_toView(
                    view.bounds(),
                    view.window().as_deref().map(|window| &**window),
                ));
                Some(snapshot)
            });
            let cover = VIEWS.with(|views| {
                let mut views = views.borrow_mut();
                let views = views.as_mut()?;
                let mut origin = views.cover.take().filter(|origin| origin.book == book)?;
                let snapshot = origin.snapshot.take();
                views.cover = Some(origin);
                snapshot
            });
            root.dismissViewControllerAnimated_completion(false, None);
            let Some(window) = root.view().and_then(|view| view.window()) else {
                return;
            };
            let zoom = cover.map(|cover| {
                let destination = match landing {
                    CoverLanding::Page(rect) => rect,
                    _ => screen_cover_rect(&window, cover.bounds().size),
                };
                (cover, destination)
            });
            animate_cover(&window, snapshot, zoom, None);
        }
        (None, false) => {
            let (origin, reading_cover) = VIEWS
                .with(|views| {
                    let mut views = views.borrow_mut();
                    let views = views.as_mut()?;
                    Some((views.cover.take(), views.reading_cover.take()))
                })
                .unwrap_or((None, None));
            let origin = origin.filter(|_| !UIAccessibilityIsReduceMotionEnabled());
            let window = root.view().and_then(|view| view.window());
            let Some((origin, window)) = origin.zip(window) else {
                root.presentViewController_animated_completion(&tabs, built, None);
                return;
            };
            let frame = window.bounds();
            let renderer =
                UIGraphicsImageRenderer::initWithSize(UIGraphicsImageRenderer::alloc(), frame.size);
            let surface = window.clone();
            let draw = RcBlock::new(move |_: NonNull<UIGraphicsImageRendererContext>| {
                surface.drawViewHierarchyInRect_afterScreenUpdates(frame, false);
            });
            let image = unsafe { renderer.imageWithActions(RcBlock::as_ptr(&draw)) };
            let snapshot = UIImageView::initWithImage(UIImageView::alloc(mtm), Some(&image));
            snapshot.setFrame(frame);
            snapshot.setUserInteractionEnabled(false);
            // 下面无动画地弹出标签页时，系统把它的过渡视图加在窗口最上面；不压住的话书库会先露出几帧。
            snapshot.layer().setZPosition(1.0);
            window.addSubview(&snapshot);
            let tab = shelf.tab;
            let shown = RcBlock::new(move || {
                window.layoutIfNeeded();
                let destination = VIEWS.with(|views| {
                    let views = views.borrow();
                    let views = views.as_ref()?;
                    let cover = match tab {
                        Tab::Home => views
                            .home
                            .cover_views(&origin.book)
                            .into_iter()
                            .filter_map(|cover| {
                                let frame = visible_cover_frame(&cover, &window)?;
                                Some((cover, frame))
                            })
                            .min_by(|(_, a), (_, b)| {
                                let previous = origin.frame.mid();
                                let distance = |frame: &CGRect| {
                                    let center = frame.mid();
                                    (center.x - previous.x).hypot(center.y - previous.y)
                                };
                                distance(a).total_cmp(&distance(b))
                            }),
                        Tab::Library => views
                            .page
                            .as_ref()
                            .unwrap_or(&views.library)
                            .cover(&origin.book)
                            .and_then(|cover| {
                                let frame = visible_cover_frame(&cover, &window)?;
                                Some((cover, frame))
                            }),
                        _ => None,
                    }?;
                    Some(cover)
                });
                // 关书是开书倒放：封面从铺满屏幕缩回书架上的位置，阅读页的快照同时淡出。
                // 压扁整页快照塞进封面框会变形，所以缩回去的是封面自己的快照。
                let moving = destination.and_then(|(cover, frame)| {
                    let moving = cover.snapshotViewAfterScreenUpdates(true)?;
                    // 停在封面页上关书：从阅读页上那张封面的位置缩回去。
                    moving.setFrame(
                        reading_cover.unwrap_or_else(|| screen_cover_rect(&window, frame.size)),
                    );
                    Some((moving, frame, cover))
                });
                let backdrop = Retained::into_super(snapshot.clone());
                backdrop.layer().setZPosition(0.0);
                match moving {
                    Some((moving, frame, cover)) => {
                        animate_cover(&window, Some(backdrop), Some((moving, frame)), Some(cover))
                    }
                    None => animate_cover(&window, Some(backdrop), None, None),
                }
            });
            root.presentViewController_animated_completion(&tabs, false, Some(&shown));
        }
        _ => {}
    }
}

fn visible_cover_frame(cover: &UIView, window: &UIWindow) -> Option<CGRect> {
    let frame = cover.convertRect_toView(cover.bounds(), Some(window));
    if frame.is_empty() {
        return None;
    }
    let mut surface = cover.superview();
    while let Some(view) = surface {
        let bounds = view.convertRect_toView(view.bounds(), Some(window));
        if view.isHidden()
            || (view.clipsToBounds() || std::ptr::eq(&*view, &**window))
                && (frame.max().x <= bounds.min().x
                    || frame.min().x >= bounds.max().x
                    || frame.max().y <= bounds.min().y
                    || frame.min().y >= bounds.max().y)
        {
            return None;
        }
        surface = view.superview();
    }
    cover.window().map(|_| frame)
}

/// 封面在屏幕中间按比例铺满时的位置（让开状态栏），开书放大到这里，关书从这里缩回。
fn screen_cover_rect(window: &UIWindow, size: CGSize) -> CGRect {
    let screen = window.bounds();
    let scale = (screen.size.width / size.width)
        .min((screen.size.height - window.safeAreaInsets().top) / size.height);
    let size = CGSize::new(size.width * scale, size.height * scale);
    let center = screen.mid();
    CGRect::new(
        CGPoint::new(center.x - size.width * 0.5, center.y - size.height * 0.5),
        size,
    )
}

/// 开书和关书的封面过渡。`backdrop` 是要淡出的整屏快照，`zoom` 是移动的封面和它的终点，
/// `landing` 是关书时终点上那本真封面：过渡期间先藏起来，免得书架上同时有两本。
/// 开书时封面放大后才淡出，露出阅读页；关书时封面一直不透明，落到书架上正好接上。
/// 录屏里没有开书，时长参照书店封面放大成商品页（新录屏 78.08–78.3 秒，约 250–350ms），用系统弹簧。
fn animate_cover(
    window: &UIWindow,
    backdrop: Option<Retained<UIView>>,
    zoom: Option<(Retained<UIView>, CGRect)>,
    landing: Option<Retained<UIView>>,
) {
    if backdrop.is_none() && zoom.is_none() {
        return;
    }
    let mtm = window.mtm();
    let reduced = UIAccessibilityIsReduceMotionEnabled();
    let overlay = UIView::initWithFrame(UIView::alloc(mtm), window.bounds());
    overlay.setUserInteractionEnabled(false);
    if let Some(backdrop) = &backdrop {
        overlay.addSubview(backdrop);
    }
    let opening = landing.is_none();
    let moving = zoom.as_ref().map(|(moving, _)| moving.clone());
    if let Some(moving) = &moving {
        overlay.addSubview(moving);
    }
    let landing_alpha = landing.as_ref().map_or(1.0, |cover| cover.alpha());
    if let Some(cover) = &landing {
        cover.setAlpha(0.0);
    }
    window.addSubview(&overlay);
    let transition = RcBlock::new(move || {
        if let Some(backdrop) = &backdrop {
            backdrop.setAlpha(0.0);
        }
        if let Some((moving, destination)) = &zoom {
            moving.setFrame(*destination);
        }
    });
    let finish = RcBlock::new(move |_: Bool| {
        overlay.removeFromSuperview();
        if let Some(cover) = &landing {
            cover.setAlpha(landing_alpha);
        }
    });
    let options = UIViewAnimationOptions::AllowUserInteraction;
    UIView::animateWithSpringDuration_bounce_initialSpringVelocity_delay_options_animations_completion(
        if reduced { 0.15 } else { 0.45 },
        0.0,
        0.0,
        0.0,
        options,
        &transition,
        Some(&finish),
        mtm,
    );
    if let Some(moving) = moving.filter(|_| opening) {
        let fade = RcBlock::new(move || moving.setAlpha(0.0));
        UIView::animateWithDuration_delay_options_animations_completion(
            0.18,
            if reduced { 0.0 } else { 0.25 },
            options | UIViewAnimationOptions::CurveEaseOut,
            &fade,
            None,
            mtm,
        );
    }
}

fn root_controller(window: &Window) -> Option<Retained<UIViewController>> {
    let handle = HasWindowHandle::window_handle(window).ok()?;
    let RawWindowHandle::UiKit(handle) = handle.as_raw() else {
        return None;
    };
    // SAFETY: gpui-pre-ios 交出来的窗口句柄就是它的 Metal 视图，窗口在它就在。
    let metal = unsafe { Retained::retain(handle.ui_view.as_ptr().cast::<UIView>()) }?;
    metal.window()?.rootViewController()
}

fn build(
    root: Retained<UIViewController>,
    shelf: &Rc<Shelf>,
    store: &Rc<Store>,
    playback: &crate::radio::Radio,
    mtm: MainThreadMarker,
) -> Views {
    let radio = Rc::new(fm::Views::new());
    let library = LibraryList::new(None, mtm);
    library.show(shelf.clone());
    let home = HomeController::new(store.clone(), mtm);
    home.show(shelf.clone());
    let (search_controller, search) = store.search_controller(Some(shelf.clone()), mtm);
    let mut library_navigation = None;
    let mut radio_navigation = None;
    let controllers: Vec<Retained<UIViewController>> = TABS
        .iter()
        .map(|&(title, image, tab)| {
            let title = NSString::from_str(&tr(title));
            // 书店和搜索自带导航控制器和大标题（store/catalog.rs、store/search.rs）。
            let ready = match tab {
                Tab::BookStore => Some(store.storefront(mtm)),
                Tab::Search => Some(search_controller.clone()),
                _ => None,
            };
            if let Some(controller) = ready {
                let item = UITabBarItem::initWithTitle_image_tag(
                    UITabBarItem::alloc(mtm),
                    Some(&title),
                    symbol(image, 0.0).as_deref(),
                    0,
                );
                // SAFETY: 标签项是刚建的，交给控制器持有。
                unsafe { controller.setTabBarItem(Some(&item)) };
                return controller;
            }
            let content = match tab {
                Tab::Home => Retained::into_super(home.clone()),
                Tab::Library => library.controller.clone(),
                Tab::Radio => radio.page(playback, mtm),
                Tab::BookStore | Tab::Search => unreachable!("书店和搜索在上面已经返回"),
            };
            content.setTitle(Some(&title));
            content
                .navigationItem()
                .setLargeTitleDisplayMode(UINavigationItemLargeTitleDisplayMode::Inline);
            let navigation = navigation(&content, mtm);
            let item = UITabBarItem::initWithTitle_image_tag(
                UITabBarItem::alloc(mtm),
                Some(&title),
                symbol(image, 0.0).as_deref(),
                0,
            );
            // SAFETY: 标签项是刚建的，交给控制器持有。
            unsafe { navigation.setTabBarItem(Some(&item)) };
            match tab {
                Tab::Library => library_navigation = Some(navigation.clone()),
                Tab::Radio => {
                    navigation.setNavigationBarHidden_animated(radio.is_tuner(), false);
                    radio_navigation = Some(navigation.clone());
                }
                _ => {}
            }
            Retained::into_super(navigation)
        })
        .collect();
    let tabs = UITabBarController::new(mtm);
    // 选中项是深色的，不是系统蓝（新录屏 `crops/tabbar.png`）。
    // SAFETY: 系统颜色。
    unsafe { tabs.tabBar().setTintColor(Some(&UIColor::labelColor())) };
    tabs.setViewControllers(Some(&NSArray::from_retained_slice(&controllers)));
    tabs.setSelectedIndex(
        TABS.iter()
            .position(|&(_, _, tab)| tab == shelf.tab)
            .unwrap_or(1),
    );
    let delegate: Retained<TabsDelegate> = unsafe { msg_send![TabsDelegate::alloc(mtm), init] };
    tabs.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    // 盖在 GPUI 视图上面而不是换掉它：收起时阅读器原样留在下面。状态栏由标签栏这边决定。
    tabs.setModalPresentationStyle(UIModalPresentationStyle::OverFullScreen);
    tabs.setModalTransitionStyle(UIModalTransitionStyle::CrossDissolve);
    tabs.setModalPresentationCapturesStatusBarAppearance(true);
    let navigation = library_navigation.expect("TABS 里有 Library");
    let navigation_delegate: Retained<NavigationDelegate> =
        unsafe { msg_send![NavigationDelegate::alloc(mtm), init] };
    // SAFETY: 代理由 Views 持有，活得和导航控制器一样长。
    unsafe { navigation.setDelegate(Some(ProtocolObject::from_ref(&*navigation_delegate))) };
    Views {
        root,
        tabs,
        radio,
        radio_navigation: radio_navigation.expect("TABS 里有 FM"),
        _delegate: delegate,
        library,
        home,
        search,
        navigation,
        _navigation_delegate: navigation_delegate,
        sheet: None,
        page: None,
        presented: false,
        shelf: shelf.clone(),
        cover: None,
        reading_cover: None,
    }
}

pub(crate) fn collapse_inline_title(controller: &UIViewController, scroll: &UIScrollView) {
    let item = controller.navigationItem();
    if controller.navigationController().is_none() {
        return;
    }
    // Inline 和 Never 共用一行，切换标题时不会改变滚动视图的顶部边距。
    let distance = scroll.contentOffset().y + scroll.adjustedContentInset().top;
    let mode = if distance >= 36.0 {
        UINavigationItemLargeTitleDisplayMode::Never
    } else {
        UINavigationItemLargeTitleDisplayMode::Inline
    };
    if mode != item.largeTitleDisplayMode() {
        item.setLargeTitleDisplayMode(mode);
    }
}

/// 带衬线大标题的导航控制器。
pub(crate) fn navigation(
    content: &UIViewController,
    mtm: MainThreadMarker,
) -> Retained<UINavigationController> {
    let navigation = UINavigationController::initWithRootViewController(
        UINavigationController::alloc(mtm),
        content,
    );
    let bar = navigation.navigationBar();
    bar.setPrefersLargeTitles(true);
    // 大标题左缘在 x≈33，比系统的 20 靠里（新录屏 `crops/lib_header.png`）；右边的按钮仍贴着 20。
    let bold = unsafe { UIFontWeightBold };
    let font = |size: f64| serif_font(size, bold);
    // 大标题左缘在 x≈33，比导航栏的边距 20 靠里（新录屏 `crops/lib_header.png`）。iOS 26 的导航栏不理会
    // 改过的边距，只能用段落缩进把字往里推。
    let indent = NSMutableParagraphStyle::new();
    indent.setFirstLineHeadIndent(TITLE_INSET - 20.0);
    let large_font = font(LARGE_TITLE);
    let inline_font = font(INLINE_TITLE);
    // SAFETY: 字体属性的值是 UIFont，段落属性的值是 NSParagraphStyle。
    unsafe {
        bar.setTintColor(Some(&UIColor::labelColor()));
        let large: [&AnyObject; 2] = [&large_font, &indent];
        bar.setLargeTitleTextAttributes(Some(&NSDictionary::from_slices(
            &[NSFontAttributeName, NSParagraphStyleAttributeName],
            &large,
        )));
        let inline: [&AnyObject; 1] = [&inline_font];
        bar.setTitleTextAttributes(Some(&NSDictionary::from_slices(
            &[NSFontAttributeName],
            &inline,
        )));
    }
    navigation
}

pub(crate) fn update_radio(snapshot: &RadioSnapshot) {
    let views = VIEWS.with(|views| {
        let views = views.borrow();
        let views = views.as_ref()?;
        Some((views.tabs.clone(), views.radio.clone()))
    });
    if let Some((tabs, radio)) = views {
        radio.update(&tabs, snapshot);
    }
}

/// 设置里换了电台样式：电台标签页当场换成新样式的页面，下次露面时完整播一次入场。
pub(crate) fn restyle_radio(playback: &crate::radio::Radio) {
    let Some((navigation, radio)) = VIEWS.with(|views| {
        let views = views.borrow();
        let views = views.as_ref()?;
        Some((views.radio_navigation.clone(), views.radio.clone()))
    }) else {
        return;
    };
    let content = radio.page(playback, navigation.mtm());
    navigation.setNavigationBarHidden_animated(radio.is_tuner(), false);
    content.setTitle(Some(&NSString::from_str(&tr("FM"))));
    content
        .navigationItem()
        .setLargeTitleDisplayMode(UINavigationItemLargeTitleDisplayMode::Inline);
    navigation.setViewControllers_animated(&NSArray::from_retained_slice(&[content]), false);
}

pub(crate) fn close_radio() {
    let views = VIEWS.with(|views| {
        let views = views.borrow();
        let views = views.as_ref()?;
        Some((views.tabs.clone(), views.radio.clone()))
    });
    if let Some((tabs, radio)) = views {
        radio.close(&tabs);
    }
}

pub(crate) fn show_radio(snapshot: &RadioSnapshot) {
    let radio = VIEWS.with(|views| {
        let views = views.borrow();
        let views = views.as_ref()?;
        views.presented.then(|| views.radio.clone())
    });
    if let Some((owner, radio)) = top_controller().zip(radio) {
        radio.show_sheet(&owner, snapshot);
    }
}

/// 书库右上 ≡ 钮：Collections 面板从钮的位置放大出来，关的时候缩回去（O1、O7）。
pub(crate) fn show_collections() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some((shelf, button)) = VIEWS.with(|views| {
        let views = views.borrow();
        let views = views.as_ref()?;
        Some((views.shelf.clone(), views.library.collections_button()?))
    }) else {
        return;
    };
    let Some(top) = top_controller() else {
        return;
    };
    let sheet = CollectionsSheet::new(shelf, mtm);
    let source = RcBlock::new(
        move |_: NonNull<UIZoomTransitionSourceViewProviderContext>| {
            Retained::as_ptr(&button).cast_mut()
        },
    );
    // SAFETY: 块返回的钮由块自己持有。
    let zoom = unsafe {
        UIViewControllerTransition::zoomWithOptions_sourceBarButtonItemProvider(None, &source)
    };
    sheet.navigation.setPreferredTransition(Some(&zoom));
    // 是面板，不是全屏：上沿下面露出变暗的书库（新录屏 `f013000.png`）。
    sheet
        .navigation
        .setModalPresentationStyle(UIModalPresentationStyle::PageSheet);
    top.presentViewController_animated_completion(&sheet.navigation, true, None);
    VIEWS.with(|views| {
        if let Some(views) = views.borrow_mut().as_mut() {
            views.sheet = Some(sheet);
        }
    });
}

/// 在书库上面推入一个分类的书目页（I38）。返回书库时导航代理发 CloseCollection。
pub(crate) fn open_collection(collection: &Collection) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some((navigation, shelf)) = VIEWS.with(|views| {
        let views = views.borrow();
        let views = views.as_ref()?;
        Some((views.navigation.clone(), views.shelf.clone()))
    }) else {
        return;
    };
    let page = LibraryList::new(Some(collection.id), mtm);
    page.controller
        .setTitle(Some(&NSString::from_str(&collection_title(collection))));
    page.controller
        .navigationItem()
        .setLargeTitleDisplayMode(UINavigationItemLargeTitleDisplayMode::Inline);
    page.show(shelf);
    navigation.pushViewController_animated(&page.controller, true);
    VIEWS.with(|views| {
        if let Some(views) = views.borrow_mut().as_mut() {
            views.page = Some(page);
        }
    });
    emit(ShellEvent::OpenCollection(collection.id));
}

pub(crate) fn library_shelf() -> Option<Rc<Shelf>> {
    VIEWS.with(|views| Some(views.borrow().as_ref()?.shelf.clone()))
}

/// 此刻最上面的控制器：标签栏上又弹了面板时是那个面板。提示框和文件选择器从它弹出。
pub(crate) fn top_controller() -> Option<Retained<UIViewController>> {
    let mut top =
        VIEWS.with(|views| Some(Retained::into_super(views.borrow().as_ref()?.tabs.clone())))?;
    while let Some(presented) = top.presentedViewController() {
        top = presented;
    }
    Some(top)
}

pub fn alert(title: &str, message: &str) {
    let _ = try_alert(title, message, None);
}

fn modal_presenter() -> Option<(MainThreadMarker, Retained<UIViewController>)> {
    let mtm = MainThreadMarker::new()?;
    let mut top = VIEWS.with(|views| Some(views.borrow().as_ref()?.root.clone()))?;
    loop {
        if top.isBeingPresented() || top.isBeingDismissed() {
            return None;
        }
        let Some(presented) = top.presentedViewController() else {
            break;
        };
        top = presented;
    }
    if top.isKindOfClass(UIAlertController::class())
        || top.isKindOfClass(UIDocumentPickerViewController::class())
        || top.viewIfLoaded().and_then(|view| view.window()).is_none()
    {
        return None;
    }
    Some((mtm, top))
}

pub(crate) fn try_alert(title: &str, message: &str, action: Option<(&str, fn())>) -> bool {
    let Some((mtm, top)) = modal_presenter() else {
        return false;
    };
    let alert = UIAlertController::alertControllerWithTitle_message_preferredStyle(
        Some(&NSString::from_str(title)),
        Some(&NSString::from_str(message)),
        UIAlertControllerStyle::Alert,
        mtm,
    );
    alert.addAction(&UIAlertAction::actionWithTitle_style_handler(
        Some(&NSString::from_str(&tr("OK"))),
        if action.is_some() {
            UIAlertActionStyle::Cancel
        } else {
            UIAlertActionStyle::Default
        },
        None,
        mtm,
    ));
    if let Some((label, run)) = action {
        let handler = RcBlock::new(move |_: NonNull<UIAlertAction>| run());
        alert.addAction(&UIAlertAction::actionWithTitle_style_handler(
            Some(&NSString::from_str(label)),
            UIAlertActionStyle::Default,
            Some(&handler),
            mtm,
        ));
    }
    top.presentViewController_animated_completion(&alert, true, None);
    true
}

pub(crate) fn pick_books() {
    emit(ShellEvent::PickBooks);
}

/// 系统的文件选择器，可以多选图书。选的是副本（asCopy），不用申请安全作用域访问原文件。
pub(crate) fn try_pick_books() -> bool {
    let Some((mtm, top)) = modal_presenter() else {
        return false;
    };
    let types: Vec<_> = [
        "org.idpf.epub-container",
        "com.adobe.pdf",
        "com.amazon.mobi",
        "com.amazon.azw",
        "com.amazon.azw3",
        "com.amazon.kfx",
    ]
    .into_iter()
    .filter_map(|id| UTType::typeWithIdentifier(&NSString::from_str(id)))
    .collect();
    let picker = UIDocumentPickerViewController::initForOpeningContentTypes_asCopy(
        UIDocumentPickerViewController::alloc(mtm),
        &NSArray::from_retained_slice(&types),
        true,
    );
    picker.setAllowsMultipleSelection(true);
    let delegate: Retained<PickerDelegate> = unsafe { msg_send![PickerDelegate::alloc(mtm), init] };
    picker.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    PICKER.with(|slot| *slot.borrow_mut() = Some(delegate));
    top.presentViewController_animated_completion(&picker, true, None);
    true
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LectioTabsDelegate"]
    struct TabsDelegate;

    unsafe impl NSObjectProtocol for TabsDelegate {}

    unsafe impl UITabBarControllerDelegate for TabsDelegate {
        #[unsafe(method(tabBarController:didSelectViewController:))]
        fn did_select(&self, tabs: &UITabBarController, _controller: &UIViewController) {
            if let Some(&(_, _, tab)) = TABS.get(tabs.selectedIndex()) {
                if let Some(radio) = VIEWS.with(|v| Some(v.borrow().as_ref()?.radio.clone())) {
                    radio.accessory(tabs, tab == Tab::Radio);
                }
                emit(ShellEvent::SelectTab(tab));
            }
        }
    }
);

define_class!(
    /// 从分类页返回书库时（返回钮或侧滑）丢掉分类页。
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LectioNavigationDelegate"]
    struct NavigationDelegate;

    unsafe impl NSObjectProtocol for NavigationDelegate {}

    unsafe impl UINavigationControllerDelegate for NavigationDelegate {
        #[unsafe(method(navigationController:didShowViewController:animated:))]
        fn did_show(
            &self,
            _navigation: &UINavigationController,
            shown: &UIViewController,
            _animated: bool,
        ) {
            let closed = VIEWS.with(|views| {
                let mut views = views.borrow_mut();
                let views = views.as_mut()?;
                if views.page.is_none() || !std::ptr::eq(shown, &*views.library.controller) {
                    return None;
                }
                views.page.take()
            });
            // 分类页在 VIEWS 的借用结束后才释放：释放时 UIKit 可能回调进来。
            if closed.is_some() {
                emit(ShellEvent::CloseCollection);
            }
        }
    }
);

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LectioPickerDelegate"]
    struct PickerDelegate;

    unsafe impl NSObjectProtocol for PickerDelegate {}

    unsafe impl UIDocumentPickerDelegate for PickerDelegate {
        #[unsafe(method(documentPicker:didPickDocumentsAtURLs:))]
        fn did_pick(&self, _picker: &UIDocumentPickerViewController, urls: &NSArray<NSURL>) {
            let paths: Vec<PathBuf> = urls
                .iter()
                .filter_map(|url| url.path().map(|path| PathBuf::from(path.to_string())))
                .collect();
            emit(ShellEvent::Import(paths));
        }
    }
);
