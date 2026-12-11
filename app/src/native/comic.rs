use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained, MainThreadBound};
use lectio_core::epub::{Epub, PageDirection};
use lectio_core::flow::Locator;
use lectio_core::library::PageTurn;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_core_foundation::{CFData, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;
use objc2_foundation::{NSArray, NSCache, NSIndexPath, NSInteger, NSString};
use objc2_ui_kit::{
    NSIndexPathUIKitAdditions, NSObjectUIAccessibility, NSTextAlignment,
    UIAccessibilityTraitButton, UIAccessibilityTraitSelected, UIButton, UIButtonConfiguration,
    UICollectionView, UICollectionViewCell, UICollectionViewDataSource, UICollectionViewDelegate,
    UICollectionViewFlowLayout, UICollectionViewScrollPosition, UIColor, UIContentUnavailableView,
    UIControlEvents, UIEdgeInsets, UIFontWeightMedium, UIFontWeightRegular, UIFontWeightSemibold,
    UIImage, UIImageView, UIModalPresentationStyle, UIScrollViewContentInsetAdjustmentBehavior,
    UIScrollViewDelegate, UISegmentedControl, UISemanticContentAttribute,
    UISheetPresentationControllerDetent, UISwitch, UIView, UIViewAutoresizing, UIViewContentMode,
    UIViewController,
};

use super::{
    BUTTON_SYMBOL, Event, SHEET, SheetContent, action, brightness_slider, direction_menu, emit,
    empty_state, glass_configuration, highlights, label, present, root_controller,
    set_sheet_appearance, symbol,
};
use crate::localization::{tr, tr_numbers};

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ComicPage {
    pub locator: Locator,
    pub href: Option<String>,
}

pub(crate) struct Thumbnails {
    source: Arc<Mutex<Epub>>,
    images: Retained<NSCache<NSString, UIImage>>,
    active: RefCell<Option<Request>>,
    waiting: RefCell<VecDeque<Request>>,
}

struct Request {
    href: String,
    views: Vec<Weak<UIImageView>>,
}

impl Thumbnails {
    pub(crate) fn new(source: Arc<Mutex<Epub>>) -> Self {
        let images = unsafe {
            let cache = NSCache::new();
            cache.setTotalCostLimit(24 * 1024 * 1024);
            cache.setCountLimit(128);
            cache
        };
        Self {
            source,
            images,
            active: RefCell::new(None),
            waiting: RefCell::new(VecDeque::new()),
        }
    }

    fn show(self: &Rc<Self>, href: Option<&str>, view: &UIImageView, priority: bool) {
        let Some(href) = href else { return };
        if let Some(image) = unsafe { self.images.objectForKey(&NSString::from_str(href)) } {
            view.setImage(Some(&image));
            return;
        }
        if let Some(active) = self.active.borrow_mut().as_mut()
            && active.href == href
        {
            active.views.push(Weak::new(view));
            return;
        }
        {
            let mut waiting = self.waiting.borrow_mut();
            let mut request =
                if let Some(index) = waiting.iter().position(|request| request.href == href) {
                    waiting.remove(index).expect("queued thumbnail")
                } else {
                    Request {
                        href: href.to_owned(),
                        views: Vec::new(),
                    }
                };
            request.views.push(Weak::new(view));
            if priority {
                waiting.push_front(request);
            } else {
                waiting.push_back(request);
            }
        }
        self.decode_next(view.mtm());
    }

    fn decode_next(self: &Rc<Self>, mtm: MainThreadMarker) {
        if self.active.borrow().is_some() {
            return;
        }
        let next = {
            let mut waiting = self.waiting.borrow_mut();
            waiting.retain_mut(|request| {
                request.views.retain(|view| view.load().is_some());
                !request.views.is_empty()
            });
            waiting.pop_front()
        };
        let Some(request) = next else { return };
        let href = request.href.clone();
        *self.active.borrow_mut() = Some(request);
        let source = self.source.clone();
        let owner = MainThreadBound::new(Rc::downgrade(self), mtm);
        static QUEUE: OnceLock<DispatchRetained<DispatchQueue>> = OnceLock::new();
        QUEUE
            .get_or_init(|| DispatchQueue::new("com.gokwok.lectio.comic-thumbnails", None))
            .exec_async(move || {
                let bitmap = objc2::rc::autoreleasepool(|_| {
                    let bytes = source.lock().ok()?.read(&href).ok()?;
                    let data = CFData::from_bytes(&bytes);
                    crate::raster_image::thumbnail(&data, 400, 400 * 400)
                });
                DispatchQueue::main().exec_async(move || {
                    let Some(mtm) = MainThreadMarker::new() else {
                        return;
                    };
                    let Some(thumbnails) = owner.get(mtm).upgrade() else {
                        return;
                    };
                    let Some(request) = thumbnails.active.borrow_mut().take() else {
                        return;
                    };
                    let (image, cost) = bitmap.map_or_else(
                        || (UIImage::new(), 0),
                        |bitmap| {
                            let cost = CGImage::bytes_per_row(Some(&bitmap))
                                * CGImage::height(Some(&bitmap));
                            (UIImage::imageWithCGImage(&bitmap), cost)
                        },
                    );
                    unsafe {
                        thumbnails.images.setObject_forKey_cost(
                            &image,
                            &NSString::from_str(&href),
                            cost,
                        );
                    }
                    for view in request.views.into_iter().filter_map(|view| view.load()) {
                        view.setImage(Some(&image));
                    }
                    thumbnails.decode_next(mtm);
                });
            });
    }
}

const GRID_CELL: &str = "LectioComicPage";
const GRID_INSET: f64 = 16.0;
const GRID_GAP: f64 = 10.0;
const CAPTION: f64 = 26.0;

struct GridState {
    thumbnails: Rc<Thumbnails>,
    pages: Rc<[ComicPage]>,
    current: usize,
    bookmarks: Vec<usize>,
    showing_bookmarks: Cell<bool>,
    initial_scroll: Cell<bool>,
    layout: Retained<ComicGridLayout>,
    grid: Retained<UICollectionView>,
    close: Retained<UIButton>,
    segments: Retained<UISegmentedControl>,
    empty: Retained<UIContentUnavailableView>,
}

define_class!(
    #[unsafe(super(UICollectionViewFlowLayout))]
    #[name = "LectioComicGridLayout"]
    #[thread_kind = MainThreadOnly]
    struct ComicGridLayout;

    impl ComicGridLayout {
        #[unsafe(method(flipsHorizontallyInOppositeLayoutDirection))]
        fn mirrors(&self) -> bool { true }
    }
);

define_class!(
    #[unsafe(super(UIViewController))]
    #[name = "LectioComicGrid"]
    #[thread_kind = MainThreadOnly]
    #[ivars = GridState]
    struct ComicGrid;

    unsafe impl NSObjectProtocol for ComicGrid {}

    impl ComicGrid {
        #[unsafe(method(viewDidLayoutSubviews))]
        fn layout(&self) {
            unsafe { let _: () = msg_send![super(self), viewDidLayoutSubviews]; }
            self.layout_grid();
        }

        #[unsafe(method(viewDidAppear:))]
        fn appeared(&self, animated: bool) {
            unsafe { let _: () = msg_send![super(self), viewDidAppear: objc2::runtime::Bool::new(animated)]; }
            self.layout_grid();
        }

        #[unsafe(method(accessibilityPerformEscape))]
        fn escape(&self) -> bool {
            emit(Event::CloseSheet);
            true
        }
    }

    unsafe impl UICollectionViewDataSource for ComicGrid {
        #[unsafe(method(collectionView:numberOfItemsInSection:))]
        fn items(&self, _grid: &UICollectionView, _section: NSInteger) -> NSInteger {
            let state = self.ivars();
            if state.showing_bookmarks.get() {
                state.bookmarks.len() as NSInteger
            } else {
                state.pages.len() as NSInteger
            }
        }

        #[unsafe(method_id(collectionView:cellForItemAtIndexPath:))]
        fn cell(&self, grid: &UICollectionView, index: &NSIndexPath) -> Retained<UICollectionViewCell> {
            let cell = grid.dequeueReusableCellWithReuseIdentifier_forIndexPath(
                &NSString::from_str(GRID_CELL),
                index,
            );
            self.fill_cell(&cell, index);
            cell
        }
    }

    unsafe impl UIScrollViewDelegate for ComicGrid {}

    unsafe impl UICollectionViewDelegate for ComicGrid {
        #[unsafe(method(collectionView:didSelectItemAtIndexPath:))]
        fn select(&self, grid: &UICollectionView, index: &NSIndexPath) {
            grid.deselectItemAtIndexPath_animated(index, false);
            if let Some((_, page)) = self.page(index) {
                emit(Event::Jump(page.locator));
            }
        }
    }
);

impl ComicGrid {
    fn fill_cell(&self, cell: &UICollectionViewCell, index: &NSIndexPath) {
        let Some((number, page)) = self.page(index) else {
            return;
        };
        let state = self.ivars();
        let mtm = self.mtm();
        let content = cell.contentView();
        for child in content.subviews() {
            child.removeFromSuperview();
        }
        let size = state.layout.itemSize();
        let image = image_tile(8.0, mtm);
        image.setFrame(rect(0.0, 0.0, size.width, size.height - CAPTION));
        image.setAutoresizingMask(
            UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight,
        );
        content.addSubview(&image);
        state.thumbnails.show(page.href.as_deref(), &image, false);

        let active = number == state.current;
        let caption_color = if active {
            UIColor::labelColor()
        } else {
            UIColor::secondaryLabelColor()
        };
        if active {
            outline(&image, &caption_color, 2.0);
        }
        let caption = label(
            &(number + 1).to_string(),
            12.0,
            unsafe {
                if active {
                    UIFontWeightSemibold
                } else {
                    UIFontWeightMedium
                }
            },
            &caption_color,
            mtm,
        );
        caption.setTextAlignment(NSTextAlignment::Center);
        caption.setFrame(rect(0.0, size.height - CAPTION, size.width, CAPTION));
        caption.setAutoresizingMask(
            UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleTopMargin,
        );
        content.addSubview(&caption);

        if state.bookmarks.binary_search(&number).is_ok() {
            let badge = UIImageView::initWithImage(
                UIImageView::alloc(mtm),
                symbol("bookmark.fill", 14.0).as_deref(),
            );
            unsafe {
                badge.setTintColor(Some(&UIColor::systemRedColor()));
            }
            badge.setContentMode(UIViewContentMode::Center);
            badge.setFrame(rect(size.width - 24.0, 4.0, 20.0, 20.0));
            badge.setAutoresizingMask(UIViewAutoresizing::FlexibleLeftMargin);
            content.addSubview(&badge);
        }

        cell.setIsAccessibilityElement(true, mtm);
        cell.setAccessibilityLabel(
            Some(&NSString::from_str(&tr_numbers(
                "Page {0} of {1}",
                &[number + 1, state.pages.len()],
            ))),
            mtm,
        );
        cell.setAccessibilityTraits(
            unsafe {
                UIAccessibilityTraitButton
                    | if active {
                        UIAccessibilityTraitSelected
                    } else {
                        0
                    }
            },
            mtm,
        );
    }

    fn page(&self, index: &NSIndexPath) -> Option<(usize, &ComicPage)> {
        let state = self.ivars();
        let index = index.item() as usize;
        let number = if state.showing_bookmarks.get() {
            *state.bookmarks.get(index)?
        } else {
            index
        };
        Some((number, state.pages.get(number)?))
    }

    fn layout_grid(&self) {
        let Some(view) = self.view() else { return };
        let state = self.ivars();
        let size = view.bounds().size;
        let safe = view.safeAreaInsets();
        let width = (size.width - safe.left - safe.right).max(1.0);
        let header_top = safe.top + 10.0;
        state
            .close
            .setFrame(rect(safe.left + 16.0, header_top, 44.0, 44.0));
        let segments_width = (width - 152.0).clamp(100.0, 310.0);
        state.segments.setFrame(rect(
            safe.left + (width - segments_width) / 2.0 + 18.0,
            header_top + 5.0,
            segments_width,
            34.0,
        ));
        let y = header_top + 56.0;
        let height = (size.height - y).max(0.0);
        state.grid.setFrame(rect(safe.left, y, width, height));
        state
            .empty
            .setFrame(rect(safe.left, y, width, (height - safe.bottom).max(0.0)));
        let columns = (width / 125.0).floor().clamp(2.0, 8.0);
        let item_width = ((width - 2.0 * GRID_INSET - (columns - 1.0) * GRID_GAP) / columns)
            .floor()
            .max(1.0);
        let item = CGSize::new(item_width, item_width * 1.47 + CAPTION);
        if state.layout.itemSize() != item {
            state.layout.setItemSize(item);
        }
        let insets = UIEdgeInsets {
            top: 8.0,
            left: GRID_INSET,
            bottom: safe.bottom + 12.0,
            right: GRID_INSET,
        };
        if state.layout.sectionInset() != insets {
            state.layout.setSectionInset(insets);
        }
        if width > 0.0
            && height > 0.0
            && state.grid.window().is_some()
            && state.initial_scroll.replace(false)
        {
            self.scroll_to_current();
        }
    }

    fn scroll_to_current(&self) {
        let state = self.ivars();
        let target = if state.showing_bookmarks.get() {
            state.bookmarks.binary_search(&state.current).ok()
        } else {
            Some(state.current)
        };
        state.grid.layoutIfNeeded();
        if let Some(index) = target {
            let path = NSIndexPath::indexPathForItem_inSection(index as NSInteger, 0);
            state
                .grid
                .scrollToItemAtIndexPath_atScrollPosition_animated(
                    &path,
                    UICollectionViewScrollPosition::CenteredVertically,
                    false,
                );
        } else {
            state.grid.setContentOffset(CGPoint::ZERO);
        }
    }
}

pub(crate) fn open(
    thumbnails: Rc<Thumbnails>,
    pages: Rc<[ComicPage]>,
    current: usize,
    mut bookmarks: Vec<usize>,
    rtl: bool,
) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(root) = super::root_controller() else {
        return false;
    };
    if root.presentedViewController().is_some() || current >= pages.len() {
        return false;
    }
    bookmarks.retain(|number| *number < pages.len());
    bookmarks.sort_unstable();
    bookmarks.dedup();

    let view = UIView::new(mtm);
    view.setBackgroundColor(Some(&UIColor::systemBackgroundColor()));
    let layout: Retained<ComicGridLayout> = unsafe { msg_send![ComicGridLayout::alloc(mtm), init] };
    layout.setMinimumInteritemSpacing(GRID_GAP);
    layout.setMinimumLineSpacing(GRID_GAP);
    let grid = UICollectionView::initWithFrame_collectionViewLayout(
        UICollectionView::alloc(mtm),
        CGRect::ZERO,
        &layout,
    );
    grid.setSemanticContentAttribute(if rtl {
        UISemanticContentAttribute::ForceRightToLeft
    } else {
        UISemanticContentAttribute::ForceLeftToRight
    });
    grid.setBackgroundColor(Some(&UIColor::clearColor()));
    grid.setContentInsetAdjustmentBehavior(UIScrollViewContentInsetAdjustmentBehavior::Never);
    grid.setAlwaysBounceVertical(true);
    grid.setAllowsSelection(true);
    unsafe {
        grid.registerClass_forCellWithReuseIdentifier(
            Some(UICollectionViewCell::class()),
            &NSString::from_str(GRID_CELL),
        );
    }
    view.addSubview(&grid);

    let empty = empty_state(
        "No Bookmarks",
        "Tap the bookmark button while reading to mark a page.",
        mtm,
    );
    empty.setHidden(true);
    view.addSubview(&empty);

    let close = UIButton::buttonWithConfiguration_primaryAction(
        &glass_configuration(symbol("xmark", 17.0).as_deref(), mtm),
        Some(&action(|| emit(Event::CloseSheet), mtm)),
    );
    super::highlights::accessibility_label(&close, "Close");
    view.addSubview(&close);
    let titles: Retained<NSArray<AnyObject>> = NSArray::from_retained_slice(
        &["Pages", "Bookmarks"]
            .map(|name| Retained::into_super(Retained::into_super(NSString::from_str(&tr(name))))),
    );
    let segments =
        unsafe { UISegmentedControl::initWithItems(UISegmentedControl::alloc(mtm), Some(&titles)) };
    segments.setSelectedSegmentIndex(0);
    view.addSubview(&segments);
    let controller = ComicGrid::alloc(mtm).set_ivars(GridState {
        thumbnails,
        pages,
        current,
        bookmarks,
        showing_bookmarks: Cell::new(false),
        initial_scroll: Cell::new(true),
        layout,
        grid,
        close,
        segments,
        empty,
    });
    let controller: Retained<ComicGrid> = unsafe { msg_send![super(controller), init] };
    controller.setView(Some(&view));
    controller.setModalPresentationStyle(UIModalPresentationStyle::PageSheet);
    super::set_sheet_appearance(&controller, true);
    let state = controller.ivars();
    let weak = Weak::from_retained(&controller);
    state.segments.addAction_forControlEvents(
        &action(
            move || {
                let Some(controller) = weak.load() else {
                    return;
                };
                let state = controller.ivars();
                let bookmarks = state.segments.selectedSegmentIndex() == 1;
                if state.showing_bookmarks.replace(bookmarks) != bookmarks {
                    let empty = bookmarks && state.bookmarks.is_empty();
                    state.empty.setHidden(!empty);
                    state.grid.setHidden(empty);
                    state.grid.reloadData();
                    controller.scroll_to_current();
                }
            },
            mtm,
        ),
        UIControlEvents::ValueChanged,
    );
    unsafe {
        state
            .grid
            .setDataSource(Some(ProtocolObject::from_ref(&*controller)));
        state
            .grid
            .setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    }
    let presenter = Retained::into_super(controller);
    super::present(&root, &presenter, SheetContent::Comic, mtm);
    true
}

pub(super) struct Strip {
    bar: Retained<UIView>,
    pages: Retained<UIView>,
    marker: Retained<UIView>,
    preview: Retained<UIView>,
    shown: RefCell<Option<StripPages>>,
    preview_page: Cell<Option<usize>>,
}

struct StripPages {
    pages: std::rc::Weak<[ComicPage]>,
    width: f64,
    height: f64,
    rtl: bool,
}

pub(crate) struct StripState<'a> {
    pub thumbnails: &'a Rc<Thumbnails>,
    pub pages: &'a Rc<[ComicPage]>,
    pub current: usize,
    pub preview: Option<usize>,
    pub rtl: bool,
    pub frame: CGRect,
    pub opacity: f32,
}

impl Strip {
    pub(super) fn new(overlay: &UIView, mtm: MainThreadMarker) -> Self {
        let bar = UIView::new(mtm);
        let pages = UIView::new(mtm);
        let marker = UIView::new(mtm);
        let preview = UIView::new(mtm);
        for (view, radius) in [(&bar, 12.0), (&marker, 4.0), (&preview, 12.0)] {
            view.layer().setCornerRadius(radius);
            view.setUserInteractionEnabled(false);
        }
        bar.setBackgroundColor(Some(&UIColor::colorWithWhite_alpha(0.14, 0.94)));
        outline(&bar, &UIColor::colorWithWhite_alpha(1.0, 0.13), 1.0);
        bar.addSubview(&pages);
        marker.setBackgroundColor(Some(&UIColor::colorWithWhite_alpha(1.0, 0.14)));
        outline(&marker, &UIColor::colorWithWhite_alpha(1.0, 0.88), 1.5);
        bar.addSubview(&marker);
        preview.setBackgroundColor(Some(&UIColor::colorWithWhite_alpha(0.12, 0.98)));
        outline(&preview, &UIColor::colorWithWhite_alpha(1.0, 0.16), 1.0);
        for view in [&bar, &preview] {
            view.setHidden(true);
            overlay.addSubview(view);
        }
        Self {
            bar,
            pages,
            marker,
            preview,
            shown: RefCell::new(None),
            preview_page: Cell::new(None),
        }
    }

    pub(super) fn reset(&self) {
        self.sync(None);
        self.shown.borrow_mut().take();
        for child in self.pages.subviews() {
            child.removeFromSuperview();
        }
    }

    pub(super) fn sync(&self, state: Option<StripState<'_>>) {
        let Some(state) = state.filter(|state| !state.pages.is_empty() && state.opacity > 0.0)
        else {
            if !self.bar.isHidden() {
                self.bar.setHidden(true);
                self.preview.setHidden(true);
                self.clear_preview();
            }
            return;
        };
        let mtm = self.bar.mtm();
        let StripState {
            thumbnails,
            pages,
            current,
            preview,
            rtl,
            frame,
            opacity,
        } = state;
        let width = frame.size.width;
        let height = frame.size.height;
        self.bar.setFrame(frame);
        self.bar.setAlpha(f64::from(opacity));
        self.bar.setHidden(false);

        let changed = self.shown.borrow().as_ref().is_none_or(|shown| {
            !shown.pages.ptr_eq(&Rc::downgrade(pages))
                || shown.width != width
                || shown.height != height
                || shown.rtl != rtl
        });
        let count = pages.len();
        if changed {
            self.pages.setFrame(rect(0.0, 0.0, width, height));
            for child in self.pages.subviews() {
                child.removeFromSuperview();
            }
            let samples = count.min((width / 12.0).floor().clamp(1.0, 30.0) as usize);
            let slot = width / samples as f64;
            let thumb_width = (slot - 4.0).clamp(1.0, height * 0.7);
            for sample in 0..samples {
                let mut index = (sample * (count - 1) + (samples - 1) / 2) / (samples - 1).max(1);
                if rtl {
                    index = count - 1 - index;
                }
                let thumb = image_tile(2.0, mtm);
                thumb.setContentMode(UIViewContentMode::ScaleAspectFill);
                thumb.setFrame(rect(
                    (sample as f64 + 0.5) * slot - thumb_width / 2.0,
                    6.0,
                    thumb_width,
                    (height - 12.0).max(1.0),
                ));
                self.pages.addSubview(&thumb);
                thumbnails.show(pages[index].href.as_deref(), &thumb, false);
            }
            *self.shown.borrow_mut() = Some(StripPages {
                pages: Rc::downgrade(pages),
                width,
                height,
                rtl,
            });
            self.clear_preview();
        }

        let number = preview.unwrap_or(current).min(count - 1);
        let slot = if rtl { count - 1 - number } else { number };
        let fraction = (slot as f64 + 0.5) / count as f64;
        let marker_width = (width / count as f64).clamp(10.0, height * 0.7 + 6.0);
        let marker_x = (fraction * width - marker_width / 2.0)
            .clamp(2.0, (width - marker_width - 2.0).max(2.0));
        self.marker
            .setFrame(rect(marker_x, 3.0, marker_width, (height - 6.0).max(1.0)));

        self.preview.setHidden(preview.is_none());
        if preview.is_none() {
            self.clear_preview();
            return;
        }
        let w = width.min(112.0);
        let h = 158.0;
        let preview_x = (fraction * width - w / 2.0).clamp(0.0, width - w);
        self.preview.setFrame(rect(
            frame.origin.x + preview_x,
            frame.origin.y - h - 10.0,
            w,
            h,
        ));
        self.preview.setAlpha(f64::from(opacity));
        if self.preview_page.replace(Some(number)) != Some(number) {
            for child in self.preview.subviews() {
                child.removeFromSuperview();
            }
            let art = image_tile(6.0, mtm);
            art.setFrame(rect(6.0, 6.0, (w - 12.0).max(1.0), h - 32.0));
            self.preview.addSubview(&art);
            thumbnails.show(pages[number].href.as_deref(), &art, true);

            let position = label(
                &tr_numbers("{0} of {1}", &[number + 1, count]),
                12.0,
                unsafe { UIFontWeightSemibold },
                &UIColor::whiteColor(),
                mtm,
            );
            position.setTextAlignment(NSTextAlignment::Center);
            position.setFrame(rect(0.0, h - 25.0, w, 22.0));
            self.preview.addSubview(&position);
        }
    }

    fn clear_preview(&self) {
        if self.preview_page.replace(None).is_some() {
            for child in self.preview.subviews() {
                child.removeFromSuperview();
            }
        }
    }
}

pub(crate) fn open_settings(scrolling: bool, direction: Option<PageDirection>) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(root) = root_controller() else {
        return false;
    };
    if root.presentedViewController().is_some() {
        return false;
    }
    let Some(root_view) = root.view() else {
        return false;
    };
    let controller = UIViewController::new(mtm);
    let Some(view) = controller.view() else {
        return false;
    };
    let width = root_view.bounds().size.width;
    let height = 238.0;
    view.setFrame(rect(0.0, 0.0, width, height));
    set_sheet_appearance(&controller, true);

    let close = UIButton::buttonWithConfiguration_primaryAction(
        &glass_configuration(symbol("xmark", BUTTON_SYMBOL).as_deref(), mtm),
        Some(&action(|| emit(Event::CloseSheet), mtm)),
    );
    highlights::accessibility_label(&close, "Close");
    close.setFrame(rect(width - 64.0, 16.0, 44.0, 44.0));
    close.setAutoresizingMask(UIViewAutoresizing::FlexibleLeftMargin);
    view.addSubview(&close);

    let heading = label(
        &tr("Reading Settings"),
        19.0,
        unsafe { UIFontWeightSemibold },
        &UIColor::labelColor(),
        mtm,
    );
    heading.setFrame(rect(24.0, 16.0, width - 96.0, 44.0));
    heading.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth);
    view.addSubview(&heading);

    let sun =
        UIImageView::initWithImage(UIImageView::alloc(mtm), symbol("sun.max", 20.0).as_deref());
    unsafe { sun.setTintColor(Some(&UIColor::labelColor())) };
    sun.setFrame(rect(24.0, 76.0, 22.0, 22.0));
    view.addSubview(&sun);
    let slider = brightness_slider(&root_view, rect(58.0, 70.0, width - 86.0, 34.0), mtm);
    slider.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth);
    view.addSubview(&slider);

    let scroll_text = label(
        &tr("Vertical Scrolling"),
        16.0,
        unsafe { UIFontWeightRegular },
        &UIColor::labelColor(),
        mtm,
    );
    scroll_text.setFrame(rect(24.0, 113.0, width - 116.0, 44.0));
    scroll_text.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth);
    view.addSubview(&scroll_text);
    let scroll = UISwitch::new(mtm);
    let size = scroll.intrinsicContentSize();
    scroll.setFrame(rect(
        width - 24.0 - size.width,
        135.0 - size.height * 0.5,
        size.width,
        size.height,
    ));
    scroll.setAutoresizingMask(UIViewAutoresizing::FlexibleLeftMargin);
    scroll.setOn(scrolling);
    scroll.setAccessibilityLabel(Some(&NSString::from_str(&tr("Vertical Scrolling"))), mtm);
    let weak = Weak::from_retained(&scroll);
    scroll.addAction_forControlEvents(
        &action(
            move || {
                if let Some(scroll) = weak.load() {
                    emit(Event::PageTurn(if scroll.isOn() {
                        PageTurn::Scroll
                    } else {
                        PageTurn::Slide
                    }));
                }
            },
            mtm,
        ),
        UIControlEvents::ValueChanged,
    );
    view.addSubview(&scroll);

    let direction_button_config = UIButtonConfiguration::plainButtonConfiguration(mtm);
    direction_button_config.setTitle(Some(&NSString::from_str(&tr("Page Direction"))));
    direction_button_config.setBaseForegroundColor(Some(&UIColor::labelColor()));
    let direction_button =
        UIButton::buttonWithConfiguration_primaryAction(&direction_button_config, None);
    direction_button.setMenu(Some(&direction_menu(direction, mtm)));
    direction_button.setShowsMenuAsPrimaryAction(true);
    let fitted = direction_button.sizeThatFits(CGSize::new(width - 96.0, 44.0));
    direction_button.setFrame(rect(12.0, 160.0, fitted.width, 44.0));
    view.addSubview(&direction_button);
    let share = UIButton::buttonWithConfiguration_primaryAction(
        &glass_configuration(symbol("square.and.arrow.up", BUTTON_SYMBOL).as_deref(), mtm),
        Some(&action(|| emit(Event::Share), mtm)),
    );
    highlights::accessibility_label(&share, "Share");
    share.setFrame(rect(width - 64.0, 160.0, 44.0, 44.0));
    share.setAutoresizingMask(UIViewAutoresizing::FlexibleLeftMargin);
    view.addSubview(&share);
    if let Some(sheet) = controller.sheetPresentationController() {
        let detent_height = RcBlock::new(move |_| height);
        let detent = UISheetPresentationControllerDetent::customDetentWithIdentifier_resolver(
            None,
            &detent_height,
            mtm,
        );
        sheet.setDetents(&NSArray::from_retained_slice(&[detent]));
    }
    present(
        &root,
        &controller,
        SheetContent::ComicSettings { direction_button },
        mtm,
    );
    true
}

pub(crate) fn update_direction(direction: Option<PageDirection>) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    SHEET.with(|sheet| {
        if let Some(SheetContent::ComicSettings { direction_button }) =
            sheet.borrow().as_ref().map(|sheet| &sheet.content)
        {
            direction_button.setMenu(Some(&direction_menu(direction, mtm)));
        }
    });
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(width, height))
}

fn image_tile(radius: f64, mtm: MainThreadMarker) -> Retained<UIImageView> {
    let view = UIImageView::new(mtm);
    view.setContentMode(UIViewContentMode::ScaleAspectFit);
    view.setBackgroundColor(Some(&UIColor::colorWithWhite_alpha(0.22, 1.0)));
    view.layer().setCornerRadius(radius);
    view.setClipsToBounds(true);
    view
}

fn outline(view: &UIView, color: &UIColor, width: f64) {
    let layer = view.layer();
    layer.setBorderWidth(width);
    let edge = unsafe { color.CGColor() };
    layer.setBorderColor(Some(&edge));
}
