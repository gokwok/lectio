use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{ClassType, define_class, msg_send};
use objc2::{DefinedClass, MainThreadOnly};
use objc2_core_foundation::CGAffineTransform;
use objc2_foundation::NSNumber;
use objc2_ui_kit::{
    NSTextAlignment, UIEdgeInsets, UIModalPresentationStyle, UIPageViewController,
    UIPageViewControllerDataSource, UIPageViewControllerDelegate,
    UIPageViewControllerNavigationDirection, UIPageViewControllerNavigationOrientation,
    UIPageViewControllerOptionInterPageSpacingKey, UIPageViewControllerTransitionStyle,
    UIScrollViewContentInsetAdjustmentBehavior, UIScrollViewDelegate, UIViewAnimationOptions,
};
use quick_xml::{Reader, events::Event as XmlEvent};

use super::*;

define_class!(
    #[unsafe(super(UIViewController))]
    #[name = "LectioStoreProductController"]
    #[thread_kind = MainThreadOnly]
    struct ProductController;
);

/// 同一排的书。点开一本时整排一起交给详情页，可以左右滑到同一排的上一本、下一本；
/// 封面按顺序登记，关掉时缩回当前那本的封面，那一排也滚到它。
pub(crate) struct Siblings {
    books: RefCell<Vec<BookSummary>>,
    covers: RefCell<Vec<Weak<UIImageView>>>,
}

impl Siblings {
    pub(crate) fn new() -> Rc<Self> {
        Rc::new(Self {
            books: RefCell::new(Vec::new()),
            covers: RefCell::new(Vec::new()),
        })
    }

    pub(crate) fn add(&self, book: &BookSummary, cover: Option<&UIImageView>) -> usize {
        let mut books = self.books.borrow_mut();
        books.push(book.clone());
        self.covers
            .borrow_mut()
            .push(cover.map(Weak::from).unwrap_or_default());
        books.len() - 1
    }
}

/// 一张卡片。内容先藏在转圈后面，底色和书的详情都到了再一起淡入（录屏 22-05-05 第 0.7 秒），不露半成品。
/// 滑过去还没停下的邻页不等详情，底色好了就显示。
struct Page {
    controller: Retained<ProductController>,
    scroll: Retained<UIScrollView>,
    spinner: Retained<UIView>,
    hero: Retained<UIStackView>,
    description: Retained<UIStackView>,
    related: Retained<UIStackView>,
    opened: Cell<bool>,
    wash_ready: Cell<bool>,
    detail_ready: Cell<bool>,
    revealed: Cell<bool>,
    after_reveal: RefCell<Option<Box<dyn FnOnce()>>>,
}

fn reveal(page: &Page) {
    if page.revealed.get()
        || !page.wash_ready.get()
        || (page.opened.get() && !page.detail_ready.get())
    {
        return;
    }
    page.revealed.set(true);
    let mtm = page.controller.mtm();
    let (scroll, spinner) = (page.scroll.clone(), page.spinner.clone());
    let fade = block2::RcBlock::new(move || {
        scroll.setAlpha(1.0);
        spinner.setAlpha(0.0);
    });
    let spinner = page.spinner.clone();
    let done = block2::RcBlock::new(move |_: objc2::runtime::Bool| spinner.removeFromSuperview());
    UIView::animateWithDuration_delay_options_animations_completion(
        0.2,
        0.0,
        UIViewAnimationOptions::AllowUserInteraction,
        &fade,
        Some(&done),
        mtm,
    );
    if let Some(then) = page.after_reveal.take() {
        then();
    }
}

struct Carousel {
    store: Rc<Store>,
    siblings: Rc<Siblings>,
    pages: RefCell<Vec<Option<Rc<Page>>>>,
    current: Cell<usize>,
    card: RefCell<Option<Retained<UIView>>>,
    swipe: RefCell<Option<Retained<UIScrollView>>>,
    close: RefCell<Option<Retained<UIButton>>>,
    lift: Cell<f64>,
}

/// 卡片停着时左右各缩进 16、顶在 68（量自 Apple 图书 iPhone 版，440pt 宽）。
const CARD_INSET: f64 = 16.0;
const CARD_TOP: f64 = 68.0;
const CARD_RADIUS: f64 = 38.0;
/// 往上滚时卡片先展开成全屏，顶边走的速度约是手指的 0.58，剩下的才是内容在卡片里滚
/// （录屏 22-05-05 第 2.2 秒，60 帧逐帧量：卡片顶边走 66pt 时封面走了 114pt）。
const LIFT_RATE: f64 = 0.58;

define_class!(
    #[unsafe(super(UIViewController))]
    #[name = "LectioStoreCarouselController"]
    #[thread_kind = MainThreadOnly]
    #[ivars = Carousel]
    struct CarouselController;

    unsafe impl NSObjectProtocol for CarouselController {}

    unsafe impl UIPageViewControllerDataSource for CarouselController {
        #[unsafe(method_id(pageViewController:viewControllerBeforeViewController:))]
        fn before(
            &self,
            _pager: &UIPageViewController,
            page: &UIViewController,
        ) -> Option<Retained<UIViewController>> {
            self.neighbour(page, -1)
        }

        #[unsafe(method_id(pageViewController:viewControllerAfterViewController:))]
        fn after(
            &self,
            _pager: &UIPageViewController,
            page: &UIViewController,
        ) -> Option<Retained<UIViewController>> {
            self.neighbour(page, 1)
        }
    }

    unsafe impl UIPageViewControllerDelegate for CarouselController {
        #[unsafe(method(pageViewController:didFinishAnimating:previousViewControllers:transitionCompleted:))]
        fn settled(
            &self,
            pager: &UIPageViewController,
            _finished: bool,
            _previous: &NSArray<UIViewController>,
            completed: bool,
        ) {
            if !completed {
                return;
            }
            let Some(index) = pager
                .viewControllers()
                .and_then(|pages| pages.firstObject())
                .and_then(|page| self.index_of(&page))
            else {
                return;
            };
            self.show(index);
        }
    }

    unsafe impl UIScrollViewDelegate for CarouselController {
        #[unsafe(method(scrollViewDidScroll:))]
        fn did_scroll(&self, scroll: &UIScrollView) {
            self.track(scroll);
        }
    }
);

impl CarouselController {
    fn neighbour(
        &self,
        page: &UIViewController,
        step: isize,
    ) -> Option<Retained<UIViewController>> {
        let index = self.index_of(page)?.checked_add_signed(step)?;
        Some(self.page(index)?.controller.clone().into_super())
    }

    fn index_of(&self, page: &UIViewController) -> Option<usize> {
        self.ivars().pages.borrow().iter().position(|built| {
            built
                .as_ref()
                .is_some_and(|built| std::ptr::eq(built.controller.as_super(), page))
        })
    }

    /// 只在用到时才做页面：一排十几本，打开时只做当前和左右两页。
    fn page(&self, index: usize) -> Option<Rc<Page>> {
        let state = self.ivars();
        let book = state.siblings.books.borrow().get(index)?.clone();
        if let Some(Some(page)) = state.pages.borrow().get(index) {
            return Some(page.clone());
        }
        let page = build_page(&state.store, &book, self.mtm());
        // SAFETY: 滚动视图只弱引用代理；轮播控制器活得比它的每一页都长。
        unsafe {
            page.scroll
                .setDelegate(Some(ProtocolObject::from_ref(self)))
        };
        let mut pages = state.pages.borrow_mut();
        if pages.len() <= index {
            pages.resize(index + 1, None);
        }
        pages[index] = Some(page.clone());
        Some(page)
    }

    /// 停在某一本上：这时才记进"最近看过"、拉简介和相关图书，滑过去的书不发请求。
    /// 来源那一排也跟着滚到这本，关掉时封面缩回看得见的位置。
    fn show(&self, index: usize) {
        let state = self.ivars();
        state.current.set(index);
        let Some(page) = self.page(index) else {
            return;
        };
        if let Some(cover) = state
            .siblings
            .covers
            .borrow()
            .get(index)
            .and_then(|cover| cover.load())
        {
            reveal_in_rail(&cover);
        }
        if page.opened.replace(true) {
            return;
        }
        let book = state.siblings.books.borrow()[index].clone();
        let _ = state.store.update_history(|history| {
            history
                .viewed
                .retain(|item| item.id != book.id || item.hash != book.hash);
            history.viewed.insert(
                0,
                RecentBook {
                    id: book.id,
                    hash: book.hash.clone(),
                    title: book.title.clone(),
                    author: book.author.clone(),
                    cover_url: book.cover_url.clone(),
                },
            );
            history.viewed.truncate(15);
        });
        // 详情接口慢时最多等 3 秒，之后先用书单里的信息显示，详情到了再补。
        let late = Rc::downgrade(&page);
        let timer = state.store.background.timer(Duration::from_secs(3));
        state
            .store
            .foreground
            .spawn(async move {
                timer.await;
                if let Some(page) = late.upgrade() {
                    page.detail_ready.set(true);
                    reveal(&page);
                }
            })
            .detach();
        let ready = Rc::downgrade(&page);
        load_description(
            &state.store,
            &page.controller,
            &page.hero,
            &page.description,
            &page.related,
            &book,
            Rc::new(move || {
                if let Some(page) = ready.upgrade() {
                    page.detail_ready.set(true);
                    reveal(&page);
                }
            }),
        );
    }

    /// 当前卡片往上滚：先把卡片推成全屏（左右缩进、顶边、圆角一起收掉），再让内容在里面滚；
    /// 滚回顶上时反过来收回。手指走过的距离 = 卡片顶边走的 + 内容在卡片里滚的，所以内容始终跟手。
    fn track(&self, scroll: &UIScrollView) {
        let state = self.ivars();
        let Some(page) = state
            .pages
            .borrow()
            .get(state.current.get())
            .cloned()
            .flatten()
        else {
            return;
        };
        if !std::ptr::eq(&*page.scroll, scroll) {
            return;
        }
        let offset = scroll.contentOffset();
        let travel = offset.y + state.lift.get();
        let lift = (travel * LIFT_RATE).clamp(0.0, CARD_TOP);
        if lift == state.lift.get() {
            return;
        }
        state.lift.set(lift);
        scroll.setContentOffset(CGPoint::new(offset.x, travel - lift));
        self.place();
    }

    fn place(&self) {
        let state = self.ivars();
        let (Some(root), Some(card), Some(close)) = (
            self.view(),
            state.card.borrow().clone(),
            state.close.borrow().clone(),
        ) else {
            return;
        };
        let rest = 1.0 - state.lift.get() / CARD_TOP;
        let bounds = root.bounds();
        card.setFrame(CGRect::new(
            CGPoint::new(CARD_INSET * rest, CARD_TOP * rest),
            CGSize::new(
                bounds.size.width - 2.0 * CARD_INSET * rest,
                bounds.size.height - CARD_TOP * rest,
            ),
        ));
        // 关闭按钮跟着卡片的左上角走，展开后停在状态栏下面一点（录屏里圆心从 106 走到 77）。
        let resting = CARD_TOP + 18.0;
        let expanded = root.safeAreaInsets().top - 5.0;
        close.setFrame(CGRect::new(
            CGPoint::new(26.0 + 8.0 * rest, expanded + (resting - expanded) * rest),
            CGSize::new(40.0, 40.0),
        ));
        if let Some(Some(page)) = state.pages.borrow().get(state.current.get())
            && let Some(view) = page.controller.view()
        {
            view.layer().setCornerRadius(CARD_RADIUS * rest);
        }
        // 展开后不能再左右换书，收回到顶上才可以。
        if let Some(swipe) = state.swipe.borrow().as_ref() {
            swipe.setScrollEnabled(rest >= 1.0);
        }
    }

    /// 从底部弹上来，背后压暗（录屏 22-05-05 第 0.55 秒起，约 0.2 秒到位）。
    fn rise(&self) {
        let (Some(root), Some(card)) = (self.view(), self.ivars().card.borrow().clone()) else {
            return;
        };
        let height = root.bounds().size.height;
        card.setTransform(shifted(height));
        root.setBackgroundColor(Some(&UIColor::colorWithWhite_alpha(0.0, 0.0)));
        let animations = block2::RcBlock::new(move || {
            card.setTransform(shifted(0.0));
            root.setBackgroundColor(Some(&UIColor::colorWithWhite_alpha(0.0, 0.35)));
        });
        UIView::animateWithSpringDuration_bounce_initialSpringVelocity_delay_options_animations_completion(
            0.4,
            0.0,
            0.0,
            0.0,
            UIViewAnimationOptions::AllowUserInteraction,
            &animations,
            None,
            self.mtm(),
        );
    }

    /// 关掉时卡片滑回底部再撤掉。Apple 两段录屏都没拍到关闭，先按弹上来的反方向做。
    fn sink(&self) {
        let state = self.ivars();
        let (Some(root), Some(card)) = (self.view(), state.card.borrow().clone()) else {
            return;
        };
        if let Some(close) = state.close.borrow().as_ref() {
            close.setAlpha(0.0);
        }
        let height = root.bounds().size.height;
        let animations = block2::RcBlock::new(move || {
            card.setTransform(shifted(height));
            root.setBackgroundColor(Some(&UIColor::colorWithWhite_alpha(0.0, 0.0)));
        });
        let weak = Weak::from(self);
        let done = block2::RcBlock::new(move |_: objc2::runtime::Bool| {
            if let Some(carousel) = weak.load() {
                carousel.dismissViewControllerAnimated_completion(false, None);
            }
        });
        UIView::animateWithDuration_delay_options_animations_completion(
            0.3,
            0.0,
            UIViewAnimationOptions::CurveEaseIn,
            &animations,
            Some(&done),
            self.mtm(),
        );
    }
}

fn shifted(down: f64) -> CGAffineTransform {
    CGAffineTransform {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        tx: 0.0,
        ty: down,
    }
}

/// 来源封面所在的那一排横向滚动到能看见它。
fn reveal_in_rail(cover: &UIView) {
    let mut view = cover.superview();
    while let Some(current) = view {
        if let Some(rail) = current.downcast_ref::<UIScrollView>()
            && rail.contentSize().width > rail.bounds().size.width + 1.0
        {
            let frame = cover.convertRect_toView(cover.bounds(), Some(rail));
            let padded = CGRect::new(
                CGPoint::new(frame.origin.x - 32.0, frame.origin.y),
                CGSize::new(frame.size.width + 64.0, frame.size.height),
            );
            rail.scrollRectToVisible_animated(padded, false);
            return;
        }
        view = current.superview();
    }
}

/// 详情页做成 Apple 图书那样的卡片轮播：上半截底色取自封面；左右滑动换到同一排的上一本、下一本，
/// 卡片之间隔 8。卡片放在当前标签页里弹出，底部标签栏浮在卡片上面。
pub(super) fn open(
    store: &Rc<Store>,
    from: &UIViewController,
    siblings: Rc<Siblings>,
    index: usize,
) -> Retained<UIViewController> {
    let mtm = from.mtm();
    let carousel = CarouselController::alloc(mtm).set_ivars(Carousel {
        store: store.clone(),
        siblings: siblings.clone(),
        pages: RefCell::new(Vec::new()),
        current: Cell::new(index),
        card: RefCell::new(None),
        swipe: RefCell::new(None),
        close: RefCell::new(None),
        lift: Cell::new(0.0),
    });
    let carousel: Retained<CarouselController> = unsafe { msg_send![super(carousel), init] };
    let root = carousel.view().expect("UIKit controller view");
    root.setBackgroundColor(Some(&UIColor::colorWithWhite_alpha(0.0, 0.35)));
    // SAFETY: 选项字典的值是 NSNumber，正是这个键要的类型。
    let pager = unsafe {
        let spacing = NSNumber::numberWithDouble(8.0);
        let options = NSDictionary::from_slices(
            &[UIPageViewControllerOptionInterPageSpacingKey],
            &[spacing.as_ref() as &AnyObject],
        );
        UIPageViewController::initWithTransitionStyle_navigationOrientation_options(
            UIPageViewController::alloc(mtm),
            UIPageViewControllerTransitionStyle::Scroll,
            UIPageViewControllerNavigationOrientation::Horizontal,
            Some(&options),
        )
    };
    pager.setDataSource(Some(ProtocolObject::from_ref(&*carousel)));
    pager.setDelegate(Some(ProtocolObject::from_ref(&*carousel)));
    carousel.addChildViewController(&pager);
    let pager_view = pager.view().expect("UIKit controller view");
    // 滑动时相邻的卡片从两侧的空隙里露出来。
    pager_view.setClipsToBounds(false);
    for inner in pager_view.subviews().iter() {
        inner.setClipsToBounds(false);
        if let Ok(swipe) = inner.downcast::<UIScrollView>() {
            // 卡片展开到状态栏下面时，系统会在顶边加一层模糊；Apple 的卡片没有。
            swipe.topEdgeEffect().setHidden(true);
            *carousel.ivars().swipe.borrow_mut() = Some(swipe);
        }
    }
    root.addSubview(&pager_view);
    pager.didMoveToParentViewController(Some(&carousel));
    let first = carousel.page(index).expect("tapped book is in its row");
    pager.setViewControllers_direction_animated_completion(
        Some(&NSArray::from_slice(&[first.controller.as_super()])),
        UIPageViewControllerNavigationDirection::Forward,
        false,
        None,
    );

    let weak = Weak::from(&*carousel);
    // 玻璃底：停在有底色的头部上和滚到白色正文上都看得清，和 Apple 的一样。
    let style = crate::native::glass_configuration(symbol("xmark", 15.0).as_deref(), mtm);
    style.setCornerStyle(objc2_ui_kit::UIButtonConfigurationCornerStyle::Capsule);
    let close = UIButton::buttonWithConfiguration_primaryAction(
        &style,
        Some(&action(
            move || {
                if let Some(carousel) = weak.load() {
                    carousel.sink();
                }
            },
            mtm,
        )),
    );
    close.setAccessibilityLabel(Some(&NSString::from_str(&tr("Close"))), mtm);
    // 按钮等内容出来后再淡入，比内容晚一拍（录屏 22-05-05 第 1.3 秒）。
    close.setAlpha(0.0);
    root.addSubview(&close);
    *carousel.ivars().card.borrow_mut() = Some(pager_view);
    *carousel.ivars().close.borrow_mut() = Some(close.clone());
    carousel.place();
    *first.after_reveal.borrow_mut() = Some(Box::new(move || {
        let mtm = close.mtm();
        let fade = block2::RcBlock::new(move || close.setAlpha(1.0));
        UIView::animateWithDuration_delay_options_animations_completion(
            0.25,
            0.3,
            UIViewAnimationOptions::AllowUserInteraction,
            &fade,
            None,
            mtm,
        );
    }));

    let presented = if from.downcast_ref::<ProductController>().is_some()
        && let Some(nav) = from.navigationController()
    {
        nav.setViewControllers_animated(&NSArray::from_slice(&[carousel.as_super()]), false);
        true
    } else {
        let nav = navigation(&carousel, false);
        nav.setNavigationBarHidden(true);
        // 盖在当前标签页上而不是整个窗口上，标签栏才留在卡片上面。
        if let Some(tab) = from.navigationController() {
            tab.setDefinesPresentationContext(true);
        }
        nav.setModalPresentationStyle(UIModalPresentationStyle::OverCurrentContext);
        if let Some(view) = nav.view() {
            view.setBackgroundColor(Some(&UIColor::clearColor()));
        }
        carousel.rise();
        present_still(from, &nav)
    };
    let owner: Retained<UIViewController> = first.controller.clone().into_super();
    if presented {
        carousel.show(index);
    }
    owner
}

/// 不带系统动画地弹出，动画由卡片自己做。
/// 优先从标签页的导航控制器弹：它管的范围包括导航栏，搜索框激活时也在导航栏里，这样卡片能盖住搜索框，
/// 又仍在标签页里，标签栏浮在上面。导航控制器已经弹着别的东西（比如表单）时，就弹在最上面那层上。
fn present_still(from: &UIViewController, sheet: &UIViewController) -> bool {
    let mut presenter = match from.navigationController() {
        Some(tab) if tab.presentedViewController().is_none() => tab.into_super(),
        _ => from.retain(),
    };
    while let Some(presented) = presenter.presentedViewController() {
        if presented.isBeingDismissed() || presented.isBeingPresented() {
            return false;
        }
        presenter = presented;
    }
    if presenter.view().and_then(|view| view.window()).is_none() {
        return false;
    }
    presenter.presentViewController_animated_completion(sheet, false, None);
    true
}

/// 一本书的详情页，做成轮播里的一张卡片。简介和相关图书等停在这一页时才拉（见 `CarouselController::show`）。
fn build_page(store: &Rc<Store>, book: &BookSummary, mtm: MainThreadMarker) -> Rc<Page> {
    let controller: Retained<ProductController> =
        unsafe { msg_send![ProductController::alloc(mtm), init] };
    let (scroll, content) = page(&controller, "", 0.0, insets(0.0, 0.0, 32.0, 0.0));
    // 卡片展开到屏幕顶上时安全区会变，系统自动调的内边距会让内容跳一下；底部留出浮着的标签栏。
    scroll.setContentInsetAdjustmentBehavior(UIScrollViewContentInsetAdjustmentBehavior::Never);
    scroll.setContentInset(UIEdgeInsets {
        top: 0.0,
        left: 0.0,
        bottom: 90.0,
        right: 0.0,
    });
    scroll.topEdgeEffect().setHidden(true);
    scroll.setShowsVerticalScrollIndicator(false);
    scroll.setAlpha(0.0);
    let root = controller.view().expect("UIKit controller view");
    root.layer().setCornerRadius(CARD_RADIUS);
    root.layer().setMasksToBounds(true);
    let spinner = loading(mtm);
    spinner.setTranslatesAutoresizingMaskIntoConstraints(false);
    root.addSubview(&spinner);
    activate(
        &[
            spinner
                .centerXAnchor()
                .constraintEqualToAnchor(&root.centerXAnchor()),
            spinner
                .centerYAnchor()
                .constraintEqualToAnchor_constant(&root.centerYAnchor(), -60.0),
        ],
        mtm,
    );
    let hero = vertical(26.0, mtm);
    hero.setDirectionalLayoutMargins(insets(74.0, 32.0, 28.0, 32.0));
    hero.setLayoutMarginsRelativeArrangement(true);
    content.addArrangedSubview(&hero);
    let backdrop = UIView::new(mtm);
    backdrop.setBackgroundColor(Some(&appearance_color(
        UIColor::colorWithWhite_alpha(0.25, 1.0),
        UIColor::colorWithWhite_alpha(0.10, 1.0),
    )));
    backdrop.setClipsToBounds(true);
    backdrop.setTranslatesAutoresizingMaskIntoConstraints(false);
    content.insertSubview_atIndex(&backdrop, 0);
    activate(
        &[
            backdrop
                .topAnchor()
                .constraintEqualToAnchor_constant(&hero.topAnchor(), -400.0),
            backdrop
                .bottomAnchor()
                .constraintEqualToAnchor(&hero.bottomAnchor()),
            backdrop
                .leadingAnchor()
                .constraintEqualToAnchor(&hero.leadingAnchor()),
            backdrop
                .trailingAnchor()
                .constraintEqualToAnchor(&hero.trailingAnchor()),
        ],
        mtm,
    );
    product_header(store, &controller, &hero, book);
    let description = vertical(8.0, mtm);
    description.setDirectionalLayoutMargins(insets(28.0, 32.0, 30.0, 32.0));
    description.setLayoutMarginsRelativeArrangement(true);
    content.addArrangedSubview(&description);
    let related = vertical(18.0, mtm);
    content.addArrangedSubview(&related);
    let page = Rc::new(Page {
        controller,
        scroll,
        spinner: Retained::into_super(spinner),
        hero,
        description,
        related,
        opened: Cell::new(false),
        wash_ready: Cell::new(book.cover_url.is_none()),
        detail_ready: Cell::new(false),
        revealed: Cell::new(false),
        after_reveal: RefCell::new(None),
    });
    // 底色取自封面，和主页精选卡片同一套算法，亮一些、留更多颜色。封面在列书单时已经下载过。
    if let Some(url) = book.cover_url.clone() {
        let dir = store.cache_dir.clone();
        let target = Weak::from(&*backdrop);
        let ready = Rc::downgrade(&page);
        store.run(
            move || {
                let bytes = cover_bytes(&dir, &url).ok()?;
                let art = UIImage::imageWithData(&NSData::with_bytes(&bytes))?;
                let cg = unsafe { art.CGImage() }?;
                cover_wash(&cg, 0.85, 0.28, 0.5)
            },
            move |pixels| {
                if let (Some(pixels), Some(backdrop)) = (pixels, target.load()) {
                    let mtm = backdrop.mtm();
                    let wash = wash_view(&pixels, backdrop.bounds(), mtm);
                    wash.setTranslatesAutoresizingMaskIntoConstraints(false);
                    backdrop.addSubview(&wash);
                    activate(
                        &[
                            wash.topAnchor()
                                .constraintEqualToAnchor(&backdrop.topAnchor()),
                            wash.bottomAnchor()
                                .constraintEqualToAnchor(&backdrop.bottomAnchor()),
                            wash.leadingAnchor()
                                .constraintEqualToAnchor(&backdrop.leadingAnchor()),
                            wash.trailingAnchor()
                                .constraintEqualToAnchor(&backdrop.trailingAnchor()),
                        ],
                        mtm,
                    );
                }
                if let Some(page) = ready.upgrade() {
                    page.wash_ready.set(true);
                    reveal(&page);
                }
            },
        );
    }
    page
}

fn product_header(
    store: &Rc<Store>,
    controller: &UIViewController,
    hero: &UIStackView,
    book: &BookSummary,
) {
    let mtm = controller.mtm();
    let color = UIColor::whiteColor();
    let muted = color.colorWithAlphaComponent(0.74);
    let top = vertical(8.0, mtm);
    top.setAlignment(UIStackViewAlignment::Center);
    let cover = cover_view(store, book, 232.0, 306.0, mtm);
    top.addArrangedSubview(&cover);
    top.setCustomSpacing_afterView(28.0, &cover);
    if let Some(series) = &book.series {
        let series = secondary(&series.to_uppercase(), 11.0, mtm);
        unsafe { series.setTextColor(Some(&muted)) };
        series.setTextAlignment(NSTextAlignment::Center);
        top.addArrangedSubview(&series);
    }
    let title = heading(&book.title, 24.0, mtm);
    unsafe { title.setTextColor(Some(&color)) };
    title.setTextAlignment(NSTextAlignment::Center);
    top.addArrangedSubview(&title);
    if let Some(author) = &book.author {
        let author = text(author, 17.0, mtm);
        author.setNumberOfLines(2);
        unsafe { author.setTextColor(Some(&muted)) };
        author.setTextAlignment(NSTextAlignment::Center);
        top.addArrangedSubview(&author);
    }
    if let Some(rating) = book.rating {
        let score = secondary(&rating_text(rating), 13.0, mtm);
        unsafe { score.setTextColor(Some(&muted)) };
        top.setCustomSpacing_afterView(
            14.0,
            &top.arrangedSubviews().lastObject().expect("book title"),
        );
        top.addArrangedSubview(&score);
    }

    let card = vertical(8.0, mtm);
    card.setDirectionalLayoutMargins(insets(13.0, 13.0, 13.0, 13.0));
    card.setLayoutMarginsRelativeArrangement(true);
    card.setBackgroundColor(Some(&appearance_color(
        UIColor::colorWithWhite_alpha(0.35, 1.0),
        UIColor::colorWithWhite_alpha(0.17, 1.0),
    )));
    card.layer().setCornerRadius(21.0);
    let metadata: Vec<_> = [
        book.extension
            .as_ref()
            .map(|format| format.to_ascii_uppercase()),
        book.language.clone(),
        book.year.map(|year| year.to_string()),
    ]
    .into_iter()
    .flatten()
    .collect();
    let full_metadata: Vec<_> = metadata
        .iter()
        .cloned()
        .chain(book.publisher.clone())
        .chain(book.file_size.map(|size| {
            if size >= 1024 * 1024 {
                localized_fields(
                    "{0} MB",
                    &[&localized_decimal(size as f64 / (1024.0 * 1024.0), 1, 1)],
                )
            } else {
                localized_fields("{0} KB", &[&localized_decimal(size as f64 / 1024.0, 0, 0)])
            }
        }))
        .collect();
    if full_metadata.is_empty() {
        let kind = text(&tr("Book"), 17.0, mtm);
        unsafe { kind.setTextColor(Some(&color)) };
        card.addArrangedSubview(&kind);
    } else {
        let config = UIButtonConfiguration::plainButtonConfiguration(mtm);
        config.setTitle(Some(&NSString::from_str(&tr("Book"))));
        config.setImage(symbol("info.circle", 12.0).as_deref());
        config.setImagePlacement(objc2_ui_kit::NSDirectionalRectEdge::Trailing);
        config.setImagePadding(4.0);
        config.setBaseForegroundColor(Some(&color));
        config.setContentInsets(insets(0.0, 0.0, 0.0, 0.0));
        let owner = Weak::from(controller);
        let info = UIButton::buttonWithConfiguration_primaryAction(
            &config,
            Some(&action(
                move || {
                    if let Some(owner) = owner.load() {
                        alert(&owner, &tr("Book Information"), &full_metadata.join("\n"));
                    }
                },
                mtm,
            )),
        );
        info.setContentHorizontalAlignment(UIControlContentHorizontalAlignment::Leading);
        card.addArrangedSubview(&info);
    }
    if !metadata.is_empty() {
        let metadata = secondary(&metadata.join(" · "), 13.0, mtm);
        unsafe { metadata.setTextColor(Some(&muted)) };
        card.addArrangedSubview(&metadata);
    }

    let get = book_action(store, controller, book, false);
    let actions = horizontal(0.0, mtm);
    actions.setAlignment(UIStackViewAlignment::Center);
    actions.addArrangedSubview(&UIView::new(mtm));
    actions.addArrangedSubview(&get);
    card.addArrangedSubview(&actions);
    let width = get
        .widthAnchor()
        .constraintEqualToAnchor_multiplier(&card.layoutMarginsGuide().widthAnchor(), 0.48);
    width.setPriority(999.0);
    width.setActive(true);

    remove_content(hero);
    hero.addArrangedSubview(&top);
    hero.addArrangedSubview(&card);
}

fn load_description(
    store: &Rc<Store>,
    controller: &UIViewController,
    hero: &UIStackView,
    content: &UIStackView,
    related: &UIStackView,
    book: &BookSummary,
    loaded: Rc<dyn Fn()>,
) {
    remove_content(content);
    content.setHidden(false);
    content.addArrangedSubview(&loading(controller.mtm()));
    let book = book.clone();
    let (id, hash) = (book.id, book.hash.clone());
    let domain = store.domain.clone();
    let session = store.session();
    let owner = Weak::from(controller);
    let target = Weak::from(content);
    let hero = Weak::from(hero);
    let related = Weak::from(related);
    let screen_store = store.clone();
    store.run(
        move || {
            let detail = store::book_detail(&domain, session.as_ref(), id, &hash)?;
            let description = detail.description.as_deref().map(plain_description);
            Ok::<_, anyhow::Error>((detail.summary, description))
        },
        move |result| {
            let (Some(owner), Some(content), Some(hero), Some(related)) =
                (owner.load(), target.load(), hero.load(), related.load())
            else {
                return;
            };
            let mtm = owner.mtm();
            remove_content(&content);
            // 淡入和下面换上的详情在同一轮主线程里，画出来的第一帧已经是完整内容。
            loaded();
            match result {
                Ok((book, description)) => {
                    // 详情超过 3 秒才到时卡片已经用书单信息显示了，换头部用淡入淡出，不硬跳。
                    let refresh = {
                        let (store, owner, target, book) = (
                            screen_store.clone(),
                            owner.clone(),
                            hero.clone(),
                            book.clone(),
                        );
                        block2::RcBlock::new(move || product_header(&store, &owner, &target, &book))
                    };
                    UIView::transitionWithView_duration_options_animations_completion(
                        &hero,
                        0.2,
                        UIViewAnimationOptions::TransitionCrossDissolve,
                        Some(&refresh),
                        None,
                    );
                    let description = description.filter(|text| !text.is_empty());
                    content.setHidden(description.is_none());
                    related.setLayoutMarginsRelativeArrangement(true);
                    let top = if description.is_none() { 28.0 } else { 0.0 };
                    related.setDirectionalLayoutMargins(insets(top, 0.0, 0.0, 0.0));
                    load_related(&screen_store, &owner, &related, &book);
                    let Some(description) = description else {
                        return;
                    };
                    content.addArrangedSubview(&heading(&tr("From the Publisher"), 22.0, mtm));
                    let body = text(&description, 16.0, mtm);
                    let width = owner
                        .view()
                        .map_or(0.0, |view| view.bounds().size.width - 64.0);
                    let needs_more = width > 0.0
                        && body.font().is_some_and(|font| {
                            let fitting = body
                                .sizeThatFits(objc2_core_foundation::CGSize::new(width, f64::MAX));
                            fitting.height > unsafe { font.lineHeight() } * 4.0 + 1.0
                        });
                    if needs_more {
                        body.setNumberOfLines(4);
                        body.setLineBreakMode(objc2_ui_kit::NSLineBreakMode::ByTruncatingTail);
                    }
                    content.addArrangedSubview(&body);
                    if needs_more {
                        let body = Weak::from(&*body);
                        let more = Rc::new(RefCell::new(Weak::<UIButton>::default()));
                        let action_button = more.clone();
                        let toggle = button(
                            &tr("More"),
                            false,
                            move || {
                                if let (Some(body), Some(toggle)) =
                                    (body.load(), action_button.borrow().load())
                                {
                                    let expand = body.numberOfLines() != 0;
                                    body.setNumberOfLines(if expand { 0 } else { 4 });
                                    if let Some(config) = toggle.configuration() {
                                        config.setTitle(Some(&NSString::from_str(&tr(
                                            if expand { "Less" } else { "More" },
                                        ))));
                                        toggle.setConfiguration(Some(&config));
                                    }
                                }
                            },
                            mtm,
                        );
                        *more.borrow_mut() = Weak::from(&*toggle);
                        let actions = horizontal(0.0, mtm);
                        actions.addArrangedSubview(&UIView::new(mtm));
                        actions.addArrangedSubview(&toggle);
                        content.addArrangedSubview(&actions);
                    }
                }
                Err(_) => {
                    content.addArrangedSubview(&secondary(
                        &tr("Book details couldn’t load."),
                        15.0,
                        mtm,
                    ));
                    let target = Weak::from(&*content);
                    let hero = Weak::from(&*hero);
                    let related = Weak::from(&*related);
                    let owner = Weak::from(&*owner);
                    content.addArrangedSubview(&button(
                        &tr("Try Again"),
                        false,
                        move || {
                            if let (Some(owner), Some(hero), Some(content), Some(related)) =
                                (owner.load(), hero.load(), target.load(), related.load())
                            {
                                load_description(
                                    &screen_store,
                                    &owner,
                                    &hero,
                                    &content,
                                    &related,
                                    &book,
                                    loaded.clone(),
                                );
                            }
                        },
                        mtm,
                    ));
                }
            }
        },
    );
}

fn plain_description(raw: &str) -> String {
    let mut reader = Reader::from_str(raw);
    reader.config_mut().check_end_names = false;
    let mut result = String::new();
    loop {
        match reader.read_event() {
            Ok(XmlEvent::Text(text)) => {
                if let Ok(text) = text.unescape_with(|name| match name {
                    "nbsp" => Some(" "),
                    "mdash" => Some("—"),
                    "ndash" => Some("–"),
                    "rsquo" => Some("’"),
                    "ldquo" => Some("“"),
                    "rdquo" => Some("”"),
                    "hellip" => Some("…"),
                    _ => quick_xml::escape::resolve_xml_entity(name),
                }) {
                    result.push_str(&text);
                } else {
                    result.push_str(&String::from_utf8_lossy(text.as_ref()));
                }
            }
            Ok(XmlEvent::Empty(tag) | XmlEvent::Start(tag)) if tag.name().as_ref() == b"br" => {
                result.push('\n')
            }
            Ok(XmlEvent::End(tag)) if matches!(tag.name().as_ref(), b"p" | b"div" | b"li") => {
                result.push_str("\n\n")
            }
            Ok(XmlEvent::Eof) | Err(_) => break,
            _ => {}
        }
    }
    result.trim().to_owned()
}

fn load_related(
    store: &Rc<Store>,
    owner: &UIViewController,
    content: &UIStackView,
    book: &BookSummary,
) {
    remove_content(content);
    content.setHidden(true);
    let domain = store.domain.clone();
    let session = store.session();
    let owner = Weak::from(owner);
    let target = Weak::from(content);
    let screen_store = store.clone();
    let requested = book.clone();
    let book = book.clone();
    store.run(
        move || {
            let book = requested;
            let mut books = store::similar_books(&domain, session.as_ref(), book.id, &book.hash)?;
            books.retain(|candidate| candidate.id != book.id || candidate.hash != book.hash);
            Ok::<_, anyhow::Error>(books)
        },
        move |result| {
            let (Some(owner), Some(content)) = (owner.load(), target.load()) else {
                return;
            };
            let mtm = owner.mtm();
            match result {
                Ok(books) if !books.is_empty() => {
                    content.setHidden(false);
                    let (series, similar): (Vec<_>, Vec<_>) =
                        books.into_iter().partition(|other| {
                            book.series
                                .as_ref()
                                .is_some_and(|name| other.series.as_ref() == Some(name))
                        });
                    if !series.is_empty() {
                        content.addArrangedSubview(&padded(
                            &heading(&tr("Other Books in This Series"), 22.0, mtm),
                            insets(0.0, 32.0, 0.0, 32.0),
                        ));
                        let shelf = shelf(&screen_store, &owner, &series, 180.0);
                        content.addArrangedSubview(&shelf);
                        content.setCustomSpacing_afterView(35.0, &shelf);
                    }
                    if !similar.is_empty() {
                        content.addArrangedSubview(&padded(
                            &heading(&tr("Similar Books"), 22.0, mtm),
                            insets(0.0, 32.0, 0.0, 32.0),
                        ));
                        content.addArrangedSubview(&shelf(&screen_store, &owner, &similar, 180.0));
                    }
                }
                Err(_) => {
                    content.setHidden(false);
                    content.addArrangedSubview(&secondary(
                        &tr("Similar books couldn’t load."),
                        15.0,
                        mtm,
                    ));
                    let owner = Weak::from(&*owner);
                    let target = Weak::from(&*content);
                    content.addArrangedSubview(&button(
                        &tr("Retry Similar Books"),
                        false,
                        move || {
                            if let (Some(owner), Some(content)) = (owner.load(), target.load()) {
                                load_related(&screen_store, &owner, &content, &book);
                            }
                        },
                        mtm,
                    ));
                }
                Ok(_) => {}
            }
        },
    );
}
