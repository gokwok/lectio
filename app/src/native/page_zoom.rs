use std::cell::Cell;
use std::path::Path;
use std::sync::OnceLock;

use dispatch2::{DispatchQueue, DispatchRetained, MainThreadBound};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_core_foundation::{CFData, CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;
use objc2_foundation::NSString;
use objc2_ui_kit::{
    NSObjectUIAccessibility, NSTextAlignment, UIButton, UIButtonConfigurationCornerStyle, UIColor,
    UIContentSizeCategoryAdjusting, UIControlEvents, UIFont, UIFontTextStyleBody, UIImage,
    UIImageView, UILabel, UIModalPresentationStyle, UIModalTransitionStyle, UIScrollView,
    UIScrollViewContentInsetAdjustmentBehavior, UIScrollViewDelegate, UITapGestureRecognizer,
    UITraitEnvironment, UIUserInterfaceStyle, UIView, UIViewController,
};

use crate::localization::tr;

const BITMAP_EDGE: u32 = 4_608;
const BITMAP_PIXELS: usize = 10_000_000;

pub(crate) fn open_image(load: impl FnOnce() -> Option<Vec<u8>> + Send + 'static) -> bool {
    present(move || {
        let bytes = load()?;
        let data = CFData::from_bytes(&bytes);
        drop(bytes);
        crate::raster_image::thumbnail(&data, BITMAP_EDGE as i32, BITMAP_PIXELS)
    })
}

pub(crate) fn open_pdf(path: &Path, page: usize) -> bool {
    let path = path.to_owned();
    present(move || {
        crate::pdf::zoom_page_image(&path, page, BITMAP_EDGE, BITMAP_PIXELS as f64).ok()
    })
}

struct PageZoomViews {
    scroll: Retained<UIScrollView>,
    image: Retained<UIImageView>,
    done: Retained<UIButton>,
    status: Retained<UILabel>,
    fitted_to: Cell<CGSize>,
}

define_class!(
    #[unsafe(super(UIViewController))]
    #[name = "LectioPageZoomController"]
    #[thread_kind = MainThreadOnly]
    #[ivars = PageZoomViews]
    struct PageZoomController;

    unsafe impl NSObjectProtocol for PageZoomController {}

    unsafe impl UIScrollViewDelegate for PageZoomController {
        #[unsafe(method_id(viewForZoomingInScrollView:))]
        fn zoom_view(&self, _scroll: &UIScrollView) -> Retained<UIView> {
            Retained::into_super(self.ivars().image.clone())
        }

        #[unsafe(method(scrollViewDidZoom:))]
        fn did_zoom(&self, _scroll: &UIScrollView) {
            self.center_image();
        }
    }

    impl PageZoomController {
        #[unsafe(method(viewDidLayoutSubviews))]
        fn layout(&self) {
            unsafe { let _: () = msg_send![super(self), viewDidLayoutSubviews]; }
            self.layout_page();
        }

        #[unsafe(method(prefersStatusBarHidden))]
        fn hides_status_bar(&self) -> bool {
            true
        }

        #[unsafe(method(accessibilityPerformEscape))]
        fn escape(&self) -> bool {
            self.dismissViewControllerAnimated_completion(true, None);
            true
        }

        #[unsafe(method(doubleTap:))]
        fn double_tap(&self, gesture: &UITapGestureRecognizer) {
            let views = self.ivars();
            if views.image.image().is_none() {
                return;
            }
            let scroll = &views.scroll;
            let fit = scroll.minimumZoomScale();
            if scroll.zoomScale() > fit * 1.02 {
                scroll.setZoomScale_animated(fit, true);
                return;
            }
            let viewport = scroll.bounds().size;
            let page = views.image.bounds().size;
            let zoom = (fit * 2.5).max(viewport.width / page.width).min(scroll.maximumZoomScale());
            let target = CGSize::new(viewport.width / zoom, viewport.height / zoom);
            let tap = gesture.locationInView(Some(&views.image));
            scroll.zoomToRect_animated(
                CGRect::new(
                    CGPoint::new(
                        tap.x.clamp(0.0, page.width) - target.width * 0.5,
                        tap.y.clamp(0.0, page.height) - target.height * 0.5,
                    ),
                    target,
                ),
                true,
            );
        }
    }
);

impl PageZoomController {
    fn center_image(&self) {
        let views = self.ivars();
        let image = views.image.frame().size;
        let viewport = views.scroll.bounds().size;
        views.image.setCenter(CGPoint::new(
            image.width.max(viewport.width) * 0.5,
            image.height.max(viewport.height) * 0.5,
        ));
    }

    fn layout_page(&self) {
        let Some(view) = self.view() else { return };
        let views = self.ivars();
        let bounds = view.bounds().size;
        let safe = view.safeAreaInsets();
        let width = (bounds.width - safe.left - safe.right).max(0.0);
        let button_width = views
            .done
            .sizeThatFits(CGSize::new(width, 44.0))
            .width
            .max(64.0);
        views.done.setFrame(CGRect::new(
            CGPoint::new(
                (bounds.width - safe.right - 12.0 - button_width).max(safe.left),
                safe.top + 4.0,
            ),
            CGSize::new(button_width, 44.0),
        ));
        let top = safe.top + 52.0;
        let viewport = CGSize::new(width, (bounds.height - top - safe.bottom).max(0.0));
        let origin = CGPoint::new(safe.left, top);
        views.scroll.setFrame(CGRect::new(origin, viewport));
        views.status.setFrame(CGRect::new(
            CGPoint::new(origin.x + 16.0, origin.y),
            CGSize::new((width - 32.0).max(0.0), viewport.height),
        ));
        let Some(image) = views.image.image() else {
            return;
        };
        if viewport.width <= 0.0 || viewport.height <= 0.0 || viewport == views.fitted_to.get() {
            return;
        }
        views.fitted_to.set(viewport);
        let page = unsafe { image.size() };
        let fit_width = viewport.width / page.width;
        let fit = fit_width.min(viewport.height / page.height);
        let display_scale = unsafe { view.traitCollection().displayScale() }.max(1.0);
        let max = (1.5 / display_scale)
            .max(fit_width)
            .clamp(fit * 2.0, fit * 4.0);
        let scroll = &views.scroll;
        scroll.setMaximumZoomScale(max.max(scroll.minimumZoomScale()));
        scroll.setMinimumZoomScale(fit);
        scroll.setMaximumZoomScale(max);
        scroll.setZoomScale(fit);
        scroll.setContentOffset(CGPoint::ZERO);
        self.center_image();
    }
}

fn present(load: impl FnOnce() -> Option<CFRetained<CGImage>> + Send + 'static) -> bool {
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(root) = super::root_controller() else {
        return false;
    };
    if root.presentedViewController().is_some() {
        return false;
    }

    let view = UIView::new(mtm);
    view.setBackgroundColor(Some(&UIColor::blackColor()));
    view.setAccessibilityViewIsModal(true, mtm);
    let scroll = UIScrollView::new(mtm);
    scroll.setContentInsetAdjustmentBehavior(UIScrollViewContentInsetAdjustmentBehavior::Never);
    scroll.setShowsHorizontalScrollIndicator(false);
    scroll.setShowsVerticalScrollIndicator(false);
    let image = UIImageView::new(mtm);
    image.setBackgroundColor(Some(&UIColor::whiteColor()));
    scroll.addSubview(&image);
    view.addSubview(&scroll);

    let status = UILabel::new(mtm);
    status.setText(Some(&NSString::from_str(&tr("Loading…"))));
    unsafe {
        status.setTextColor(Some(&UIColor::whiteColor()));
        status.setFont(Some(&UIFont::preferredFontForTextStyle(
            UIFontTextStyleBody,
        )));
    }
    status.setAdjustsFontForContentSizeCategory(true);
    status.setTextAlignment(NSTextAlignment::Center);
    status.setNumberOfLines(0);
    view.addSubview(&status);

    let configuration = super::glass_configuration(None, mtm);
    configuration.setCornerStyle(UIButtonConfigurationCornerStyle::Capsule);
    configuration.setTitle(Some(&NSString::from_str(&tr("Done"))));
    let done = UIButton::buttonWithConfiguration_primaryAction(&configuration, None);
    view.addSubview(&done);

    let controller = PageZoomController::alloc(mtm).set_ivars(PageZoomViews {
        scroll: scroll.clone(),
        image,
        done: done.clone(),
        status,
        fitted_to: Cell::new(CGSize::ZERO),
    });
    let controller: Retained<PageZoomController> = unsafe { msg_send![super(controller), init] };
    controller.setView(Some(&view));
    controller.setOverrideUserInterfaceStyle(UIUserInterfaceStyle::Dark);
    controller.setModalPresentationStyle(UIModalPresentationStyle::OverFullScreen);
    controller.setModalPresentationCapturesStatusBarAppearance(true);
    controller.setModalTransitionStyle(UIModalTransitionStyle::CrossDissolve);
    unsafe { scroll.setDelegate(Some(ProtocolObject::from_ref(&*controller))) };
    let tap = unsafe {
        UITapGestureRecognizer::initWithTarget_action(
            UITapGestureRecognizer::alloc(mtm),
            Some(&controller),
            Some(sel!(doubleTap:)),
        )
    };
    tap.setNumberOfTapsRequired(2);
    scroll.addGestureRecognizer(&tap);
    let weak = Weak::from_retained(&controller);
    done.addAction_forControlEvents(
        &super::action(
            move || {
                if let Some(controller) = weak.load() {
                    controller.dismissViewControllerAnimated_completion(true, None);
                }
            },
            mtm,
        ),
        UIControlEvents::TouchUpInside,
    );
    root.presentViewController_animated_completion(&controller, true, None);

    static DECODE_QUEUE: OnceLock<DispatchRetained<DispatchQueue>> = OnceLock::new();
    let weak = MainThreadBound::new(Weak::from_retained(&controller), mtm);
    DECODE_QUEUE
        .get_or_init(|| DispatchQueue::new("com.gokwok.lectio.page-zoom", None))
        .exec_async(move || {
            let image = objc2::rc::autoreleasepool(|_| load());
            DispatchQueue::main().exec_async(move || {
                let Some(mtm) = MainThreadMarker::new() else {
                    return;
                };
                let Some(controller) = weak.get(mtm).load() else {
                    return;
                };
                if controller.isBeingDismissed() || controller.presentingViewController().is_none()
                {
                    return;
                }
                let views = controller.ivars();
                let Some(image) = image else {
                    views.status.setText(Some(&NSString::from_str(&tr(
                        "This page couldn’t be displayed.",
                    ))));
                    return;
                };
                let image = UIImage::imageWithCGImage(&image);
                let size = unsafe { image.size() };
                views.image.setImage(Some(&image));
                views.image.setFrame(CGRect::new(CGPoint::ZERO, size));
                views.scroll.setContentSize(size);
                views.status.setHidden(true);
                controller.layout_page();
            });
        });
    true
}
