use std::cell::{Cell, RefCell};
use std::ffi::CStr;
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;

use lectio_core::radio::{Group, STATIONS, Station};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, Bool, NSObjectProtocol, ProtocolObject};
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, Message, msg_send};
use objc2_avf_audio::{AVAudioSession, AVAudioSessionRouteChangeNotification};
use objc2_core_foundation::{CGAffineTransform, CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSNotification, NSNotificationCenter, NSNumber, NSOperationQueue, NSString,
};
use objc2_quartz_core::{
    CABasicAnimation, CAMediaTiming, CAMediaTimingFunction, kCAMediaTimingFunctionEaseInEaseOut,
};
use objc2_ui_kit::{
    NSLineBreakMode, NSObjectUIAccessibility, NSTextAlignment,
    UIAccessibilityIsReduceMotionEnabled, UIAction, UIBezierPath, UIButton, UIColor,
    UIControlEvents, UIControlState, UIFontWeightBold, UIFontWeightRegular, UIFontWeightSemibold,
    UIGraphicsImageRenderer, UIGraphicsImageRendererContext, UIImageView, UILabel,
    UILayoutConstraintAxis, UILayoutPriorityDefaultHigh, UIMenu, UIModalPresentationStyle,
    UIScrollView, UIScrollViewContentInsetAdjustmentBehavior, UISlider, UIStackViewAlignment,
    UITabAccessory, UITabBarController, UIUserInterfaceStyle, UIView, UIViewAnimationOptions,
    UIViewContentMode, UIViewController,
};

use crate::appearance::{RadioMotion, RadioStyle};
use crate::localization::tr;
use crate::native::{action, label, symbol};
use crate::store::{activate, horizontal, insets, padded, page, vertical};

use super::disc::DiscStage;
use super::{Event, Snapshot, Status, emit};

pub(super) fn group_name(group: Group) -> &'static str {
    match group {
        Group::Ambient => "Atmosphere",
        Group::Night => "Night",
        Group::Signal => "Signals",
        Group::Focus => "Focus",
        Group::Classical => "Classical",
        Group::Jazz => "Jazz",
        Group::Beats => "Electronic",
        Group::Roots => "Roots",
        Group::Scores => "Soundtracks",
        Group::Vintage => "Vintage",
        Group::Independent => "Independent",
    }
}

fn station_list(mtm: MainThreadMarker) -> Retained<UIViewController> {
    let controller = UIViewController::new(mtm);
    let (_, content) = page(&controller, &tr("FM"), 23.0, insets(9.0, 0.0, 26.0, 0.0));
    for stations in STATIONS.chunk_by(|a, b| a.group == b.group) {
        let name = group_name(stations[0].group);
        let section = vertical(10.0, mtm);
        let heading = label(
            &tr(name),
            22.0,
            unsafe { UIFontWeightBold },
            &UIColor::labelColor(),
            mtm,
        );
        section.addArrangedSubview(&padded(&heading, insets(0.0, 32.0, 0.0, 32.0)));

        let rail = UIScrollView::new(mtm);
        rail.setContentInsetAdjustmentBehavior(UIScrollViewContentInsetAdjustmentBehavior::Never);
        rail.setShowsHorizontalScrollIndicator(false);
        rail.setScrollsToTop(false);
        rail.setDirectionalLockEnabled(true);
        section.addArrangedSubview(&rail);
        let cards = horizontal(14.0, mtm);
        cards.setAlignment(UIStackViewAlignment::Top);
        cards.setDirectionalLayoutMargins(insets(0.0, 32.0, 0.0, 32.0));
        cards.setLayoutMarginsRelativeArrangement(true);
        cards.setTranslatesAutoresizingMaskIntoConstraints(false);
        rail.addSubview(&cards);
        let guide = rail.contentLayoutGuide();
        activate(
            &[
                cards
                    .topAnchor()
                    .constraintEqualToAnchor(&guide.topAnchor()),
                cards
                    .bottomAnchor()
                    .constraintEqualToAnchor(&guide.bottomAnchor()),
                cards
                    .leadingAnchor()
                    .constraintEqualToAnchor(&guide.leadingAnchor()),
                cards
                    .trailingAnchor()
                    .constraintEqualToAnchor(&guide.trailingAnchor()),
                cards
                    .heightAnchor()
                    .constraintEqualToAnchor(&rail.frameLayoutGuide().heightAnchor()),
            ],
            mtm,
        );

        for station in stations {
            let button = UIButton::new(mtm);
            let description = tr(station.description);
            button.setAccessibilityLabel(Some(&NSString::from_str(&tr(station.name))), mtm);
            button.setAccessibilityHint(Some(&NSString::from_str(&description)), mtm);
            button.addAction_forControlEvents(
                &action(move || emit(Event::Select(station)), mtm),
                UIControlEvents::TouchUpInside,
            );
            for (events, scale, bounce) in [
                (
                    UIControlEvents::TouchDown | UIControlEvents::TouchDragEnter,
                    0.95,
                    0.0,
                ),
                (
                    UIControlEvents::TouchUpInside
                        | UIControlEvents::TouchUpOutside
                        | UIControlEvents::TouchCancel
                        | UIControlEvents::TouchDragExit,
                    1.0,
                    0.28,
                ),
            ] {
                let pressed = Weak::from(&*button);
                button.addAction_forControlEvents(
                    &action(
                        move || {
                            if let Some(pressed) = pressed.load()
                                && !UIAccessibilityIsReduceMotionEnabled()
                            {
                                spring(&pressed, scale, bounce);
                            }
                        },
                        mtm,
                    ),
                    events,
                );
            }

            let card = vertical(3.0, mtm);
            card.setUserInteractionEnabled(false);
            card.setTranslatesAutoresizingMaskIntoConstraints(false);
            let cover = station_cover(station, mtm);
            let name = label(
                &tr(station.name),
                15.0,
                unsafe { UIFontWeightSemibold },
                &UIColor::labelColor(),
                mtm,
            );
            let detail = label(
                &description,
                13.0,
                unsafe { UIFontWeightRegular },
                &UIColor::secondaryLabelColor(),
                mtm,
            );
            name.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            detail.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            card.addArrangedSubview(&cover);
            card.setCustomSpacing_afterView(7.0, &cover);
            card.addArrangedSubview(&name);
            card.addArrangedSubview(&detail);
            button.addSubview(&card);
            cards.addArrangedSubview(&button);
            activate(
                &[
                    button.widthAnchor().constraintEqualToConstant(148.0),
                    card.topAnchor()
                        .constraintEqualToAnchor(&button.topAnchor()),
                    card.bottomAnchor()
                        .constraintEqualToAnchor(&button.bottomAnchor()),
                    card.leadingAnchor()
                        .constraintEqualToAnchor(&button.leadingAnchor()),
                    card.trailingAnchor()
                        .constraintEqualToAnchor(&button.trailingAnchor()),
                    cover
                        .heightAnchor()
                        .constraintEqualToAnchor(&cover.widthAnchor()),
                ],
                mtm,
            );
        }
        content.addArrangedSubview(&section);
    }
    controller
}

fn station_cover(station: &'static Station, mtm: MainThreadMarker) -> Retained<UIView> {
    let cover = UIView::new(mtm);
    let shadow = cover.layer();
    shadow.setShadowColor(Some(&*unsafe { UIColor::blackColor().CGColor() }));
    shadow.setShadowOpacity(0.18);
    shadow.setShadowOffset(CGSize::new(0.0, 6.0));
    shadow.setShadowRadius(12.0);
    let image = art(station, 15.0, mtm);
    image.layer().setBorderWidth(0.5);
    image
        .layer()
        .setBorderColor(Some(&*unsafe { white(0.14).CGColor() }));
    pin(&image, &cover);
    cover
}

fn art(station: &'static Station, radius: f64, mtm: MainThreadMarker) -> Retained<UIImageView> {
    let image = super::cover::cover_image(station, mtm);
    let layer = image.layer();
    layer.setCornerRadius(radius);
    layer.setCornerCurve(unsafe { objc2_quartz_core::kCACornerCurveContinuous });
    image
}

fn pin(view: &UIView, to: &UIView) {
    view.setTranslatesAutoresizingMaskIntoConstraints(false);
    to.addSubview(view);
    activate(
        &[
            view.topAnchor().constraintEqualToAnchor(&to.topAnchor()),
            view.bottomAnchor()
                .constraintEqualToAnchor(&to.bottomAnchor()),
            view.leadingAnchor()
                .constraintEqualToAnchor(&to.leadingAnchor()),
            view.trailingAnchor()
                .constraintEqualToAnchor(&to.trailingAnchor()),
        ],
        view.mtm(),
    );
}

/// 换台时新的一层盖上来淡入，淡完再拿掉旧的。淡入淡出不算动起来，减弱动态效果时也照做。
fn crossfade(container: &UIView, view: &UIView, animated: bool) {
    let old = container.subviews().to_vec();
    pin(view, container);
    if !animated {
        for view in &old {
            view.removeFromSuperview();
        }
        return;
    }
    view.setAlpha(0.0);
    let shown = view.retain();
    let animations = RcBlock::new(move || shown.setAlpha(1.0));
    let finish = RcBlock::new(move |_: Bool| {
        for view in &old {
            view.removeFromSuperview();
        }
    });
    UIView::animateWithDuration_delay_options_animations_completion(
        0.45,
        0.0,
        UIViewAnimationOptions::CurveEaseInOut,
        &animations,
        Some(&finish),
        view.mtm(),
    );
}

/// 播放页的底色：上面是这台的中间色叠一团柔和纸色微光，往下顺滑沉到深邃墨色。画 160×160 的柔光渐变贴图拉伸铺满面板。
fn backdrop(station: &'static Station, mtm: MainThreadMarker) -> Retained<UIImageView> {
    let (ink, mid, paper) = (station.cover.ink, station.cover.mid, station.cover.paper);
    let size = 128;
    let renderer = UIGraphicsImageRenderer::initWithSize(
        UIGraphicsImageRenderer::alloc(),
        CGSize::new(f64::from(size), f64::from(size)),
    );
    let draw = RcBlock::new(move |_: NonNull<UIGraphicsImageRendererContext>| {
        let ch = |rgb: u32, shift: u32| f64::from((rgb >> shift) & 0xFF) / 255.0;
        let (ir, ig, ib) = (ch(ink, 16), ch(ink, 8), ch(ink, 0));
        let (mr, mg, mb) = (ch(mid, 16), ch(mid, 8), ch(mid, 0));
        let (pr, pg, pb) = (ch(paper, 16), ch(paper, 8), ch(paper, 0));
        for row in 0..size {
            let y = f64::from(row) / f64::from(size - 1);
            // S 曲线纵向过渡，底部稳稳沉入墨色托住白色的播放按钮和音量条
            let v = (1.0 - y).powf(1.35);
            for col in 0..size {
                let x = f64::from(col) / f64::from(size - 1);
                let halo = (-(((x - 0.5) / 0.52).powi(2) + ((y - 0.24) / 0.34).powi(2))).exp();
                let r = ir + (mr - ir) * v * 0.88 + (pr - mr).max(0.0) * halo * 0.22;
                let g = ig + (mg - ig) * v * 0.88 + (pg - mg).max(0.0) * halo * 0.22;
                let b = ib + (mb - ib) * v * 0.88 + (pb - mb).max(0.0) * halo * 0.22;
                UIColor::colorWithRed_green_blue_alpha(
                    r.clamp(0.0, 1.0),
                    g.clamp(0.0, 1.0),
                    b.clamp(0.0, 1.0),
                    1.0,
                )
                .setFill();
                UIBezierPath::bezierPathWithRect(CGRect::new(
                    CGPoint::new(f64::from(col), f64::from(row)),
                    CGSize::new(1.0, 1.0),
                ))
                .fill();
            }
        }
    });
    // SAFETY: 画图的块在这次调用里同步跑完。
    let image = unsafe { renderer.imageWithActions(RcBlock::as_ptr(&draw)) };
    let view = UIImageView::initWithImage(UIImageView::alloc(mtm), Some(&image));
    view.setContentMode(UIViewContentMode::ScaleToFill);
    view
}

fn white(alpha: f64) -> Retained<UIColor> {
    UIColor::colorWithWhite_alpha(1.0, alpha)
}

pub(super) fn status_message(status: Status) -> Option<&'static str> {
    match status {
        Status::Connecting => Some("Connecting…"),
        Status::Interrupted => Some("Signal interrupted"),
        Status::Playing | Status::Paused => None,
    }
}

fn subtitle(snapshot: &Snapshot) -> String {
    snapshot
        .title
        .clone()
        .unwrap_or_else(|| tr(snapshot.station.description))
}

/// 照 Apple 图书：长按迷你条、或点播放页的「…」，菜单里关掉播放器。
fn close_menu(mtm: MainThreadMarker) -> Retained<UIMenu> {
    let close = RcBlock::new(|_: NonNull<UIAction>| emit(Event::Close));
    let close = unsafe {
        UIAction::actionWithTitle_image_identifier_handler(
            &NSString::from_str(&tr("Close Audio Player")),
            symbol("xmark.circle", 0.0).as_deref(),
            None,
            RcBlock::as_ptr(&close),
            mtm,
        )
    };
    UIMenu::menuWithChildren(
        &NSArray::from_retained_slice(&[Retained::into_super(close)]),
        mtm,
    )
}

#[link(name = "AVKit", kind = "framework")]
unsafe extern "C" {}

/// `MPVolumeView` 和 AVKit 的 `AVRoutePickerView` 在 objc2 里没有绑定，按类名从运行时取。
fn system_view(class: &CStr) -> Retained<UIView> {
    let class = AnyClass::get(class).expect("system view class");
    unsafe { msg_send![class, new] }
}

fn output_name() -> Option<String> {
    let outputs = unsafe { AVAudioSession::sharedInstance().currentRoute().outputs() };
    outputs
        .firstObject()
        .map(|port| unsafe { port.portName() }.to_string())
}

/// 喇叭图标相对音量整块中线的偏移，见 `NowPlaying::align_speakers`。
const SPEAKER_LIFT: f64 = -8.0;

fn lifted(offset: f64) -> CGAffineTransform {
    CGAffineTransform {
        a: 1.0,
        b: 0.0,
        c: 0.0,
        d: 1.0,
        tx: 0.0,
        ty: offset,
    }
}

fn scaled(scale: f64) -> CGAffineTransform {
    CGAffineTransform {
        a: scale,
        b: 0.0,
        c: 0.0,
        d: scale,
        tx: 0.0,
        ty: 0.0,
    }
}

pub(super) fn spring(view: &UIView, scale: f64, bounce: f64) {
    let target = view.retain();
    let animations = RcBlock::new(move || target.setTransform(scaled(scale)));
    UIView::animateWithSpringDuration_bounce_initialSpringVelocity_delay_options_animations_completion(
        0.5,
        bounce,
        0.0,
        0.0,
        UIViewAnimationOptions::AllowUserInteraction | UIViewAnimationOptions::BeginFromCurrentState,
        &animations,
        None,
        view.mtm(),
    );
}

struct MiniPlayer {
    accessory: Retained<UITabAccessory>,
    body: Retained<UIButton>,
    thumbnail: Retained<UIView>,
    name: Retained<UILabel>,
    detail: Retained<UILabel>,
    toggle: Retained<UIButton>,
    station: Cell<Option<&'static Station>>,
}

impl MiniPlayer {
    fn new(mtm: MainThreadMarker) -> Self {
        let root = UIView::new(mtm);
        let body = UIButton::new(mtm);
        body.setTranslatesAutoresizingMaskIntoConstraints(false);
        body.addAction_forControlEvents(
            &action(|| emit(Event::ShowPlayer), mtm),
            UIControlEvents::TouchUpInside,
        );
        body.setMenu(Some(&close_menu(mtm)));
        body.setShowsMenuAsPrimaryAction(false);

        let row = horizontal(10.0, mtm);
        row.setUserInteractionEnabled(false);
        row.setTranslatesAutoresizingMaskIntoConstraints(false);
        let thumbnail = UIView::new(mtm);
        let lines = vertical(1.0, mtm);
        let name = label(
            "",
            15.0,
            unsafe { UIFontWeightSemibold },
            &UIColor::labelColor(),
            mtm,
        );
        let detail = label(
            "",
            12.0,
            unsafe { UIFontWeightRegular },
            &UIColor::secondaryLabelColor(),
            mtm,
        );
        name.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        detail.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        lines.addArrangedSubview(&name);
        lines.addArrangedSubview(&detail);
        row.addArrangedSubview(&thumbnail);
        row.addArrangedSubview(&lines);
        body.addSubview(&row);

        let toggle = UIButton::new(mtm);
        unsafe { toggle.setTintColor(Some(&UIColor::labelColor())) };
        toggle.setTranslatesAutoresizingMaskIntoConstraints(false);
        toggle.addAction_forControlEvents(
            &action(|| emit(Event::Toggle), mtm),
            UIControlEvents::TouchUpInside,
        );
        root.addSubview(&body);
        root.addSubview(&toggle);
        activate(
            &[
                body.leadingAnchor()
                    .constraintEqualToAnchor(&root.leadingAnchor()),
                body.trailingAnchor()
                    .constraintEqualToAnchor(&toggle.leadingAnchor()),
                body.topAnchor().constraintEqualToAnchor(&root.topAnchor()),
                body.bottomAnchor()
                    .constraintEqualToAnchor(&root.bottomAnchor()),
                row.leadingAnchor()
                    .constraintEqualToAnchor_constant(&body.leadingAnchor(), 9.0),
                row.trailingAnchor()
                    .constraintLessThanOrEqualToAnchor(&body.trailingAnchor()),
                row.centerYAnchor()
                    .constraintEqualToAnchor(&body.centerYAnchor()),
                thumbnail.widthAnchor().constraintEqualToConstant(34.0),
                thumbnail.heightAnchor().constraintEqualToConstant(34.0),
                toggle
                    .topAnchor()
                    .constraintEqualToAnchor(&root.topAnchor()),
                toggle
                    .bottomAnchor()
                    .constraintEqualToAnchor(&root.bottomAnchor()),
                toggle
                    .trailingAnchor()
                    .constraintEqualToAnchor_constant(&root.trailingAnchor(), -5.0),
                toggle.widthAnchor().constraintEqualToConstant(48.0),
            ],
            mtm,
        );
        Self {
            accessory: UITabAccessory::initWithContentView(UITabAccessory::alloc(mtm), &root),
            body,
            thumbnail,
            name,
            detail,
            toggle,
            station: Cell::new(None),
        }
    }

    fn update(&self, snapshot: &Snapshot) {
        let station = snapshot.station;
        let previous = self.station.replace(Some(station));
        if previous.is_none_or(|previous| previous.id != station.id) {
            let mtm = self.thumbnail.mtm();
            let thumb = art(station, 8.0, mtm);
            thumb.layer().setBorderWidth(0.5);
            thumb
                .layer()
                .setBorderColor(Some(&*unsafe { white(0.16).CGColor() }));
            crossfade(&self.thumbnail, &thumb, previous.is_some());
            let name = NSString::from_str(&tr(station.name));
            self.name.setText(Some(&name));
            self.body.setAccessibilityLabel(Some(&name), mtm);
        }
        let detail = status_message(snapshot.status).map_or_else(|| subtitle(snapshot), tr);
        self.detail.setText(Some(&NSString::from_str(&detail)));
        update_toggle(&self.toggle, snapshot.wants_play, 18.0);
    }
}

struct NowPlaying {
    controller: Retained<UIViewController>,
    background: Retained<UIView>,
    cover: Retained<UIView>,
    art: Retained<UIView>,
    title: Retained<UILabel>,
    subtitle: Retained<UILabel>,
    live: Retained<UILabel>,
    toggle: Retained<UIButton>,
    output: Retained<UILabel>,
    volume_view: Retained<UIView>,
    speakers: [Retained<UIImageView>; 2],
    route_observer: Retained<ProtocolObject<dyn NSObjectProtocol>>,
    station: Cell<&'static Station>,
    presented: Cell<bool>,
    paused: Cell<bool>,
    wants_breathing: Cell<bool>,
}

/// 暂停时封面缩到的比例，照 Apple Music 的电台播放页。
const PAUSED_SCALE: f64 = 0.82;

impl NowPlaying {
    fn new(station: &'static Station, mtm: MainThreadMarker) -> Self {
        let controller = UIViewController::new(mtm);
        controller.setModalPresentationStyle(UIModalPresentationStyle::PageSheet);
        // 底色总是这台的深色，抓手、菜单、音量条和隔空播放按钮都按深色画，浅色模式下也一样。
        controller.setOverrideUserInterfaceStyle(UIUserInterfaceStyle::Dark);
        if let Some(sheet) = controller.sheetPresentationController() {
            sheet.setPrefersGrabberVisible(true);
        }
        let root = controller.view().expect("FM player view");
        let background = UIView::new(mtm);
        pin(&background, &root);
        crossfade(&background, &backdrop(station, mtm), false);

        let scroll = UIScrollView::new(mtm);
        let content = vertical(0.0, mtm);
        content.setAlignment(UIStackViewAlignment::Center);
        content.setTranslatesAutoresizingMaskIntoConstraints(false);
        scroll.setTranslatesAutoresizingMaskIntoConstraints(false);
        root.addSubview(&scroll);
        scroll.addSubview(&content);

        // 外层随播放和暂停缩放，内层留给呼吸动画，两个动画不抢同一个 transform。
        let cover = UIView::new(mtm);
        let shadow = cover.layer();
        shadow.setShadowColor(Some(&*unsafe { UIColor::blackColor().CGColor() }));
        shadow.setShadowOpacity(0.42);
        shadow.setShadowOffset(CGSize::new(0.0, 18.0));
        shadow.setShadowRadius(30.0);
        let art = UIView::new(mtm);
        pin(&art, &cover);
        let initial_art = self::art(station, 16.0, mtm);
        initial_art.layer().setBorderWidth(0.5);
        initial_art
            .layer()
            .setBorderColor(Some(&*unsafe { white(0.18).CGColor() }));
        crossfade(&art, &initial_art, false);

        let title = label(
            &tr(station.name),
            21.0,
            unsafe { UIFontWeightBold },
            &white(1.0),
            mtm,
        );
        let subtitle = label("", 17.0, unsafe { UIFontWeightRegular }, &white(0.62), mtm);
        title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        subtitle.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        let names = vertical(2.0, mtm);
        names.addArrangedSubview(&title);
        names.addArrangedSubview(&subtitle);
        let more = UIButton::new(mtm);
        more.setBackgroundColor(Some(&white(0.14)));
        more.layer().setCornerRadius(15.0);
        unsafe { more.setTintColor(Some(&white(1.0))) };
        more.setImage_forState(symbol("ellipsis", 15.0).as_deref(), UIControlState::Normal);
        more.setAccessibilityLabel(Some(&NSString::from_str(&tr("More"))), mtm);
        more.setMenu(Some(&close_menu(mtm)));
        more.setShowsMenuAsPrimaryAction(true);
        let info = horizontal(12.0, mtm);
        info.addArrangedSubview(&names);
        info.addArrangedSubview(&more);

        let track = UIView::new(mtm);
        track.setBackgroundColor(Some(&white(0.22)));
        track.layer().setCornerRadius(2.5);
        let live = label("", 12.0, unsafe { UIFontWeightSemibold }, &white(0.62), mtm);
        live.setTextAlignment(NSTextAlignment::Center);
        let progress = vertical(8.0, mtm);
        progress.addArrangedSubview(&track);
        progress.addArrangedSubview(&live);

        let toggle = UIButton::new(mtm);
        unsafe { toggle.setTintColor(Some(&white(1.0))) };
        toggle.addAction_forControlEvents(
            &action(|| emit(Event::Toggle), mtm),
            UIControlEvents::TouchUpInside,
        );
        // 按下时缩一下、松手弹回来，和系统播放器的主按钮一样。
        for (events, scale) in [
            (
                UIControlEvents::TouchDown | UIControlEvents::TouchDragEnter,
                0.85,
            ),
            (
                UIControlEvents::TouchUpInside
                    | UIControlEvents::TouchUpOutside
                    | UIControlEvents::TouchCancel
                    | UIControlEvents::TouchDragExit,
                1.0,
            ),
        ] {
            let pressed = Weak::from(&*toggle);
            toggle.addAction_forControlEvents(
                &action(
                    move || {
                        if let Some(pressed) = pressed.load()
                            && !UIAccessibilityIsReduceMotionEnabled()
                        {
                            spring(&pressed, scale, 0.3);
                        }
                    },
                    mtm,
                ),
                events,
            );
        }

        let speaker = |name: &str| {
            let icon =
                UIImageView::initWithImage(UIImageView::alloc(mtm), symbol(name, 12.0).as_deref());
            unsafe { icon.setTintColor(Some(&white(0.62))) };
            icon
        };
        let volume_view = system_view(c"MPVolumeView");
        unsafe { volume_view.setTintColor(Some(&white(1.0))) };
        volume_view.setContentHuggingPriority_forAxis(1.0, UILayoutConstraintAxis::Horizontal);
        let volume_height = volume_view.heightAnchor().constraintEqualToConstant(34.0);
        let volume = horizontal(10.0, mtm);
        let speakers = [speaker("speaker.fill"), speaker("speaker.wave.3.fill")];
        for speaker in &speakers {
            speaker.setTransform(lifted(SPEAKER_LIFT));
        }
        volume.addArrangedSubview(&speakers[0]);
        volume.addArrangedSubview(&volume_view);
        volume.addArrangedSubview(&speakers[1]);

        let picker = system_view(c"AVRoutePickerView");
        unsafe {
            picker.setTintColor(Some(&white(0.62)));
            let _: () = msg_send![&picker, setActiveTintColor: &*white(1.0)];
        }
        let output = label("", 12.0, unsafe { UIFontWeightSemibold }, &white(0.62), mtm);
        let route = vertical(0.0, mtm);
        route.setAlignment(UIStackViewAlignment::Center);
        route.addArrangedSubview(&picker);
        route.addArrangedSubview(&output);
        let shown = Weak::from(&*output);
        let refresh = RcBlock::new(move |_: NonNull<NSNotification>| {
            if let Some(output) = shown.load() {
                show_output(&output);
            }
        });
        let route_observer = unsafe {
            NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
                AVAudioSessionRouteChangeNotification,
                None,
                Some(&NSOperationQueue::mainQueue()),
                &refresh,
            )
        };
        show_output(&output);

        let above = UIView::new(mtm);
        let below = UIView::new(mtm);
        for (view, after) in [
            (&*cover, 32.0),
            (&info, 26.0),
            (&progress, 0.0),
            (&above, 0.0),
            (&toggle, 0.0),
            (&below, 0.0),
            (&volume, 24.0),
        ] {
            content.addArrangedSubview(view);
            content.setCustomSpacing_afterView(after, view);
        }
        content.addArrangedSubview(&route);

        let safe = root.safeAreaLayoutGuide();
        let guide = scroll.contentLayoutGuide();
        let frame = scroll.frameLayoutGuide();
        let (top, bottom, side) = (40.0, 10.0, 26.0);
        let fill_height = content
            .heightAnchor()
            .constraintEqualToAnchor_constant(&frame.heightAnchor(), -(top + bottom));
        fill_height.setPriority(UILayoutPriorityDefaultHigh - 1.0);
        let cover_width = cover
            .widthAnchor()
            .constraintEqualToAnchor(&content.widthAnchor());
        cover_width.setPriority(UILayoutPriorityDefaultHigh);
        let mut constraints = vec![
            scroll
                .topAnchor()
                .constraintEqualToAnchor(&safe.topAnchor()),
            scroll
                .bottomAnchor()
                .constraintEqualToAnchor(&safe.bottomAnchor()),
            scroll
                .leadingAnchor()
                .constraintEqualToAnchor(&safe.leadingAnchor()),
            scroll
                .trailingAnchor()
                .constraintEqualToAnchor(&safe.trailingAnchor()),
            content
                .topAnchor()
                .constraintEqualToAnchor_constant(&guide.topAnchor(), top),
            content
                .bottomAnchor()
                .constraintEqualToAnchor_constant(&guide.bottomAnchor(), -bottom),
            content
                .leadingAnchor()
                .constraintEqualToAnchor_constant(&guide.leadingAnchor(), side),
            content
                .trailingAnchor()
                .constraintEqualToAnchor_constant(&guide.trailingAnchor(), -side),
            content
                .widthAnchor()
                .constraintEqualToAnchor_constant(&frame.widthAnchor(), -2.0 * side),
            fill_height,
            cover_width,
            cover
                .widthAnchor()
                .constraintLessThanOrEqualToAnchor(&content.widthAnchor()),
            cover
                .widthAnchor()
                .constraintLessThanOrEqualToAnchor_multiplier(&frame.heightAnchor(), 0.48),
            cover
                .heightAnchor()
                .constraintEqualToAnchor(&cover.widthAnchor()),
            more.widthAnchor().constraintEqualToConstant(30.0),
            more.heightAnchor().constraintEqualToConstant(30.0),
            track.heightAnchor().constraintEqualToConstant(5.0),
            above
                .heightAnchor()
                .constraintGreaterThanOrEqualToConstant(20.0),
            below
                .heightAnchor()
                .constraintEqualToAnchor(&above.heightAnchor()),
            toggle.widthAnchor().constraintEqualToConstant(80.0),
            toggle.heightAnchor().constraintEqualToConstant(80.0),
            volume_height,
            picker.widthAnchor().constraintEqualToConstant(44.0),
            picker.heightAnchor().constraintEqualToConstant(44.0),
        ];
        for row in [&*info, &*progress, &*above, &*below, &*volume] {
            constraints.push(
                row.widthAnchor()
                    .constraintEqualToAnchor(&content.widthAnchor()),
            );
        }
        activate(&constraints, mtm);

        Self {
            controller,
            background,
            cover,
            art,
            title,
            subtitle,
            live,
            toggle,
            output,
            volume_view,
            speakers,
            route_observer,
            station: Cell::new(station),
            presented: Cell::new(false),
            paused: Cell::new(false),
            wants_breathing: Cell::new(false),
        }
    }

    fn update(&self, snapshot: &Snapshot) {
        let station = snapshot.station;
        let mtm = self.controller.mtm();
        if self.station.replace(station).id != station.id {
            crossfade(&self.background, &backdrop(station, mtm), true);
            let next_art = art(station, 16.0, mtm);
            next_art.layer().setBorderWidth(0.5);
            next_art
                .layer()
                .setBorderColor(Some(&*unsafe { white(0.18).CGColor() }));
            crossfade(&self.art, &next_art, true);
            self.title
                .setText(Some(&NSString::from_str(&tr(station.name))));
        }
        self.subtitle
            .setText(Some(&NSString::from_str(&subtitle(snapshot))));
        let live = match snapshot.status {
            Status::Playing => format!("●  {}", tr("LIVE")),
            Status::Paused => tr("PAUSED"),
            other => tr(status_message(other).unwrap_or("LIVE")).to_uppercase(),
        };
        self.live.setText(Some(&NSString::from_str(&live)));
        let live_color = if snapshot.status == Status::Playing {
            super::cover::color(station.cover.paper)
        } else {
            white(0.62)
        };
        unsafe { self.live.setTextColor(Some(&live_color)) };
        update_toggle(&self.toggle, snapshot.wants_play, 42.0);
        show_output(&self.output);
        self.align_speakers();

        let paused = !snapshot.wants_play;
        let reduce_motion = UIAccessibilityIsReduceMotionEnabled();
        if self.paused.replace(paused) != paused || !self.presented.get() {
            let scale = if paused { PAUSED_SCALE } else { 1.0 };
            if self.presented.get() && !reduce_motion {
                spring(&self.cover, scale, 0.2);
            } else {
                self.cover.setTransform(scaled(scale));
            }
        }
        self.wants_breathing.set(
            snapshot.status == Status::Playing
                && RadioMotion::stored() == RadioMotion::Breathe
                && !reduce_motion,
        );
        self.update_motion();
    }

    /// MPVolumeView 不把滑块放在自己的中线上：iOS 27 真机实测，34pt 高的整块里滑块从 -5 排起，
    /// 轨道中线在 9，喇叭按整块居中在 17。喇叭跟着轨道中线挪。整块的高度不去动它，动了滑块会跟着重排、来回跳。
    /// 滑块要等整块进了窗口才建出来，在那之前喇叭先用实测的 `SPEAKER_LIFT`。
    fn align_speakers(&self) {
        let Some(slider) = self
            .volume_view
            .subviews()
            .iter()
            .find_map(|view| view.downcast::<UISlider>().ok())
        else {
            return;
        };
        let track = slider.trackRectForBounds(slider.bounds());
        let middle = slider.frame().origin.y + track.origin.y + track.size.height / 2.0;
        let offset = middle - self.volume_view.bounds().size.height / 2.0;
        for speaker in &self.speakers {
            speaker.setTransform(lifted(offset));
        }
    }

    fn update_motion(&self) {
        if !self.presented.get() {
            return;
        }
        let breathe = self.wants_breathing.get();
        let scale = NSString::from_str("transform.scale");
        let scaling = unsafe { self.art.layer().animationForKey(&scale) }.is_some();
        if scaling == breathe {
            return;
        }
        for (layer, property, from, to) in [
            (self.art.layer(), "transform.scale", 1.0, 1.045),
            (self.cover.layer(), "shadowOpacity", 0.18, 0.5),
        ] {
            let key = NSString::from_str(property);
            layer.removeAnimationForKey(&key);
            if breathe {
                let animation = CABasicAnimation::animationWithKeyPath(Some(&key));
                animation.setDuration(3.3);
                animation.setAutoreverses(true);
                animation.setRepeatCount(f32::INFINITY);
                animation.setTimingFunction(Some(&CAMediaTimingFunction::functionWithName(
                    unsafe { kCAMediaTimingFunctionEaseInEaseOut },
                )));
                unsafe {
                    animation.setFromValue(Some(&NSNumber::new_f64(from)));
                    animation.setToValue(Some(&NSNumber::new_f64(to)));
                }
                layer.addAnimation_forKey(&animation, Some(&key));
            }
        }
    }
}

impl Drop for NowPlaying {
    fn drop(&mut self) {
        unsafe {
            NSNotificationCenter::defaultCenter().removeObserver(self.route_observer.as_ref())
        };
    }
}

fn show_output(output: &UILabel) {
    let name = output_name();
    output.setText(name.as_deref().map(NSString::from_str).as_deref());
    output.setHidden(name.is_none());
}

fn update_toggle(button: &UIButton, playing: bool, size: f64) {
    let image = if playing { "stop.fill" } else { "play.fill" };
    button.setImage_forState(symbol(image, size).as_deref(), UIControlState::Normal);
    button.setAccessibilityLabel(
        Some(&NSString::from_str(&tr(if playing {
            "Stop"
        } else {
            "Play"
        }))),
        button.mtm(),
    );
}

pub struct Views {
    mini: RefCell<Option<MiniPlayer>>,
    sheet: RefCell<Option<Rc<NowPlaying>>>,
    discs: RefCell<Option<Retained<DiscStage>>>,
    tuner: RefCell<Option<Retained<UIViewController>>>,
}

impl Views {
    pub fn new() -> Self {
        Self {
            mini: RefCell::new(None),
            sheet: RefCell::new(None),
            discs: RefCell::new(None),
            tuner: RefCell::new(None),
        }
    }

    /// 电台标签页的根页面，按设置里的样式建。
    pub fn page(
        &self,
        playback: &super::Radio,
        mtm: MainThreadMarker,
    ) -> Retained<UIViewController> {
        self.discs.take();
        self.tuner.take();
        let snapshot = playback.snapshot();
        match RadioStyle::stored() {
            RadioStyle::Grid => station_list(mtm),
            RadioStyle::Tuner => {
                let controller = super::tuner::page(playback, mtm);
                self.tuner.replace(Some(controller.clone()));
                controller
            }
            RadioStyle::CdPlayer => {
                let stations = STATIONS.iter().collect();
                let (controller, stage) = super::disc::page(stations, snapshot, mtm);
                self.discs.replace(Some(stage));
                controller
            }
        }
    }

    pub fn is_tuner(&self) -> bool {
        self.tuner.borrow().is_some()
    }

    pub fn accessory(&self, tabs: &UITabBarController, on_radio: bool) {
        let hide = self.is_tuner() && on_radio;
        let mini = self.mini.borrow();
        let accessory = mini.as_ref().filter(|_| !hide).map(|mini| &*mini.accessory);
        if tabs.bottomAccessory().is_some() != accessory.is_some() {
            tabs.setBottomAccessory_animated(accessory, !on_radio);
        }
    }

    pub fn update(&self, tabs: &UITabBarController, snapshot: &Snapshot) {
        let mut on_radio = false;
        if let Some(controller) = self.tuner.borrow().as_ref() {
            super::tuner::update(controller, Some(snapshot));
            on_radio = controller.navigationController().is_some_and(|nav| {
                unsafe { tabs.selectedViewController() }.as_deref() == Some(&**nav)
            });
        }
        if let Some(stage) = self.discs.borrow().as_ref() {
            stage.update(Some(snapshot));
        }
        self.mini
            .borrow_mut()
            .get_or_insert_with(|| MiniPlayer::new(tabs.mtm()))
            .update(snapshot);
        self.accessory(tabs, on_radio);
        let mut sheet = self.sheet.borrow_mut();
        if let Some(player) = sheet.as_ref() {
            if player.controller.presentingViewController().is_some() {
                player.update(snapshot);
            } else {
                *sheet = None;
            }
        }
    }

    pub fn close(&self, tabs: &UITabBarController) {
        if let Some(stage) = self.discs.borrow().as_ref() {
            stage.update(None);
        }
        if let Some(controller) = self.tuner.borrow().as_ref() {
            super::tuner::update(controller, None);
        }
        self.mini.take();
        tabs.setBottomAccessory_animated(None, true);
        if let Some(player) = self.sheet.borrow_mut().take()
            && player.controller.presentingViewController().is_some()
        {
            player
                .controller
                .dismissViewControllerAnimated_completion(true, None);
        }
    }

    pub fn show_sheet(&self, owner: &UIViewController, snapshot: &Snapshot) {
        let mut sheet = self.sheet.borrow_mut();
        if sheet
            .as_ref()
            .is_some_and(|player| player.controller.presentingViewController().is_some())
        {
            return;
        }
        let player = Rc::new(NowPlaying::new(snapshot.station, owner.mtm()));
        player.update(snapshot);
        let appeared = player.clone();
        // UIKit 布置新面板时会移除封面层的动画，进场之后再开始呼吸。
        let completion = RcBlock::new(move || {
            appeared.presented.set(true);
            appeared.align_speakers();
            appeared.update_motion();
        });
        owner.presentViewController_animated_completion(
            &player.controller,
            true,
            Some(&completion),
        );
        *sheet = Some(player);
    }
}
