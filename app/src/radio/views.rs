use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;

use lectio_core::radio::{Group, STATIONS, Station};
use objc2::rc::{Retained, Weak};
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_core_foundation::CGSize;
use objc2_foundation::{NSArray, NSNumber, NSString};
use objc2_quartz_core::{
    CABasicAnimation, CAMediaTiming, CAMediaTimingFunction, kCAMediaTimingFunctionEaseInEaseOut,
};
use objc2_ui_kit::{
    NSLineBreakMode, NSObjectUIAccessibility, NSTextAlignment,
    UIAccessibilityIsReduceMotionEnabled, UIAction, UIButton, UIColor,
    UIControlContentHorizontalAlignment, UIControlEvents, UIControlState, UIFontWeightBold,
    UIFontWeightRegular, UIFontWeightSemibold, UILabel, UILayoutPriorityDefaultHigh, UIMenu,
    UIModalPresentationStyle, UIScrollView, UIScrollViewContentInsetAdjustmentBehavior,
    UIStackViewAlignment, UITabAccessory, UITabBarController, UIView, UIViewController,
};

use crate::appearance::RadioMotion;
use crate::localization::tr;
use crate::native::{action, label, symbol};
use crate::store::{activate, horizontal, insets, padded, page, rgb, vertical};

use super::{Event, Snapshot, Status, emit};

pub fn station_list(mtm: MainThreadMarker) -> Retained<UIViewController> {
    let controller = UIViewController::new(mtm);
    let (_, content) = page(&controller, &tr("FM"), 23.0, insets(9.0, 0.0, 26.0, 0.0));
    for (group, name) in [
        (Group::Ambient, "Atmosphere"),
        (Group::Night, "Night"),
        (Group::Signal, "Signals"),
    ] {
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

        for station in STATIONS.iter().filter(|station| station.group == group) {
            let button = UIButton::new(mtm);
            let description = tr(station.description);
            button.setAccessibilityLabel(Some(&NSString::from_str(&tr(station.name))), mtm);
            button.setAccessibilityHint(Some(&NSString::from_str(&description)), mtm);
            button.addAction_forControlEvents(
                &action(move || emit(Event::Select(station)), mtm),
                UIControlEvents::TouchUpInside,
            );

            let card = vertical(3.0, mtm);
            card.setUserInteractionEnabled(false);
            card.setTranslatesAutoresizingMaskIntoConstraints(false);
            let cover = station_cover(station, false, mtm);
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

fn station_cover(station: &Station, large: bool, mtm: MainThreadMarker) -> Retained<UIView> {
    let color = rgb(match station.id {
        "doomed" => 0x403652,
        "sf1033" => 0x215C63,
        "missioncontrol" => 0x3A4F79,
        "sanctuary" => 0x663A57,
        "horror" => 0x803845,
        "radcap" => 0x45463D,
        "buzzer" => 0x753A34,
        "numbers" => 0x355653,
        "conet" => 0x775332,
        _ => 0x3F4851,
    });
    let cover = UIView::new(mtm);
    let layer = cover.layer();
    layer.setCornerRadius(if large { 27.0 } else { 15.0 });
    layer.setCornerCurve(unsafe { objc2_quartz_core::kCACornerCurveContinuous });
    cover.setBackgroundColor(Some(&color));
    if large {
        let glow = unsafe { color.CGColor() };
        layer.setShadowColor(Some(&glow));
        layer.setShadowOffset(CGSize::new(0.0, 0.0));
        layer.setShadowRadius(31.0);
    }

    let padding = if large { 25.0 } else { 12.0 };
    let title = label(
        &tr(station.name),
        if large { 35.0 } else { 18.0 },
        unsafe { UIFontWeightBold },
        &UIColor::whiteColor(),
        mtm,
    );
    title.setTextAlignment(NSTextAlignment::Center);
    title.setNumberOfLines(0);
    title.setTranslatesAutoresizingMaskIntoConstraints(false);
    cover.addSubview(&title);
    activate(
        &[
            title
                .centerYAnchor()
                .constraintEqualToAnchor(&cover.centerYAnchor()),
            title
                .leadingAnchor()
                .constraintEqualToAnchor_constant(&cover.leadingAnchor(), padding),
            title
                .trailingAnchor()
                .constraintEqualToAnchor_constant(&cover.trailingAnchor(), -padding),
        ],
        mtm,
    );
    cover
}

struct MiniPlayer {
    accessory: Retained<UITabAccessory>,
    title: Retained<UIButton>,
    toggle: Retained<UIButton>,
}

impl MiniPlayer {
    fn new(mtm: MainThreadMarker) -> Self {
        let root = UIView::new(mtm);
        let title = UIButton::new(mtm);
        title.setContentHorizontalAlignment(UIControlContentHorizontalAlignment::Leading);
        title.setTitleColor_forState(Some(&UIColor::labelColor()), UIControlState::Normal);
        if let Some(label) = title.titleLabel() {
            label.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        }
        title.setTranslatesAutoresizingMaskIntoConstraints(false);
        title.addAction_forControlEvents(
            &action(|| emit(Event::ShowPlayer), mtm),
            UIControlEvents::TouchUpInside,
        );
        // 照 Apple 图书：点迷你条打开播放页，长按出菜单关掉播放器。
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
        let menu = UIMenu::menuWithChildren(
            &NSArray::from_retained_slice(&[Retained::into_super(close)]),
            mtm,
        );
        title.setMenu(Some(&menu));
        title.setShowsMenuAsPrimaryAction(false);
        let toggle = UIButton::new(mtm);
        unsafe { toggle.setTintColor(Some(&UIColor::labelColor())) };
        toggle.setTranslatesAutoresizingMaskIntoConstraints(false);
        toggle.addAction_forControlEvents(
            &action(|| emit(Event::Toggle), mtm),
            UIControlEvents::TouchUpInside,
        );
        root.addSubview(&title);
        root.addSubview(&toggle);
        activate(
            &[
                title
                    .leadingAnchor()
                    .constraintEqualToAnchor_constant(&root.leadingAnchor(), 17.0),
                title
                    .trailingAnchor()
                    .constraintEqualToAnchor(&toggle.leadingAnchor()),
                title.topAnchor().constraintEqualToAnchor(&root.topAnchor()),
                title
                    .bottomAnchor()
                    .constraintEqualToAnchor(&root.bottomAnchor()),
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
            title,
            toggle,
        }
    }

    fn update(&self, snapshot: &Snapshot) {
        self.title.setTitle_forState(
            Some(&NSString::from_str(&tr(snapshot.station.name))),
            UIControlState::Normal,
        );
        update_toggle(&self.toggle, snapshot.wants_play, 18.0);
    }
}

struct NowPlaying {
    controller: Retained<UIViewController>,
    cover: Retained<UIView>,
    subtitle: Retained<UILabel>,
    status: Retained<UILabel>,
    toggle: Retained<UIButton>,
    presented: Cell<bool>,
    wants_breathing: Cell<bool>,
}

impl NowPlaying {
    fn new(station: &Station, mtm: MainThreadMarker) -> Self {
        let controller = UIViewController::new(mtm);
        controller.setModalPresentationStyle(UIModalPresentationStyle::PageSheet);
        if let Some(sheet) = controller.sheetPresentationController() {
            sheet.setPrefersGrabberVisible(true);
        }
        let root = controller.view().expect("FM player view");
        root.setBackgroundColor(Some(&UIColor::systemBackgroundColor()));
        let scroll = UIScrollView::new(mtm);
        scroll.setTranslatesAutoresizingMaskIntoConstraints(false);
        let content = vertical(8.0, mtm);
        content.setAlignment(UIStackViewAlignment::Center);
        content.setTranslatesAutoresizingMaskIntoConstraints(false);
        root.addSubview(&scroll);
        scroll.addSubview(&content);

        let close = UIButton::new(mtm);
        unsafe { close.setTintColor(Some(&UIColor::secondaryLabelColor())) };
        close.setImage_forState(
            symbol("xmark.circle.fill", 27.0).as_deref(),
            UIControlState::Normal,
        );
        close.setAccessibilityLabel(Some(&NSString::from_str(&tr("Done"))), mtm);
        close.setTranslatesAutoresizingMaskIntoConstraints(false);
        let owner = Weak::from(&*controller);
        close.addAction_forControlEvents(
            &action(
                move || {
                    if let Some(owner) = owner.load() {
                        owner.dismissViewControllerAnimated_completion(true, None);
                    }
                },
                mtm,
            ),
            UIControlEvents::TouchUpInside,
        );
        root.addSubview(&close);

        let cover = station_cover(station, true, mtm);
        let title = label(
            &tr(station.name),
            28.0,
            unsafe { UIFontWeightBold },
            &UIColor::labelColor(),
            mtm,
        );
        title.setTextAlignment(NSTextAlignment::Center);
        title.setNumberOfLines(0);
        let subtitle = label(
            "",
            16.0,
            unsafe { UIFontWeightRegular },
            &UIColor::secondaryLabelColor(),
            mtm,
        );
        subtitle.setTextAlignment(NSTextAlignment::Center);
        subtitle.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
        let status = label(
            "",
            14.0,
            unsafe { UIFontWeightSemibold },
            &UIColor::secondaryLabelColor(),
            mtm,
        );
        status.setTextAlignment(NSTextAlignment::Center);
        status.setNumberOfLines(0);
        let toggle = UIButton::new(mtm);
        toggle.setBackgroundColor(Some(&UIColor::labelColor()));
        unsafe { toggle.setTintColor(Some(&UIColor::systemBackgroundColor())) };
        toggle.layer().setCornerRadius(34.0);
        toggle.addAction_forControlEvents(
            &action(|| emit(Event::Toggle), mtm),
            UIControlEvents::TouchUpInside,
        );
        content.addArrangedSubview(&cover);
        content.setCustomSpacing_afterView(26.0, &cover);
        content.addArrangedSubview(&title);
        content.addArrangedSubview(&subtitle);
        content.addArrangedSubview(&status);
        let controls = padded(&toggle, insets(13.0, 0.0, 0.0, 0.0));
        content.addArrangedSubview(&controls);

        let safe = root.safeAreaLayoutGuide();
        let guide = scroll.contentLayoutGuide();
        let frame = scroll.frameLayoutGuide();
        let cover_width = cover.widthAnchor().constraintEqualToConstant(328.0);
        cover_width.setPriority(UILayoutPriorityDefaultHigh);
        activate(
            &[
                close
                    .topAnchor()
                    .constraintEqualToAnchor_constant(&safe.topAnchor(), 13.0),
                close
                    .trailingAnchor()
                    .constraintEqualToAnchor_constant(&safe.trailingAnchor(), -17.0),
                close.widthAnchor().constraintEqualToConstant(44.0),
                close.heightAnchor().constraintEqualToConstant(44.0),
                scroll
                    .topAnchor()
                    .constraintEqualToAnchor(&close.bottomAnchor()),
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
                    .constraintEqualToAnchor_constant(&guide.topAnchor(), 31.0),
                content
                    .bottomAnchor()
                    .constraintEqualToAnchor_constant(&guide.bottomAnchor(), -26.0),
                content
                    .leadingAnchor()
                    .constraintEqualToAnchor_constant(&guide.leadingAnchor(), 28.0),
                content
                    .trailingAnchor()
                    .constraintEqualToAnchor_constant(&guide.trailingAnchor(), -28.0),
                content
                    .widthAnchor()
                    .constraintEqualToAnchor_constant(&frame.widthAnchor(), -56.0),
                cover_width,
                cover
                    .widthAnchor()
                    .constraintLessThanOrEqualToAnchor(&content.widthAnchor()),
                cover
                    .heightAnchor()
                    .constraintEqualToAnchor(&cover.widthAnchor()),
                title
                    .widthAnchor()
                    .constraintLessThanOrEqualToAnchor(&content.widthAnchor()),
                subtitle
                    .widthAnchor()
                    .constraintLessThanOrEqualToAnchor(&content.widthAnchor()),
                status
                    .widthAnchor()
                    .constraintLessThanOrEqualToAnchor(&content.widthAnchor()),
                toggle.widthAnchor().constraintEqualToConstant(68.0),
                toggle.heightAnchor().constraintEqualToConstant(68.0),
            ],
            mtm,
        );

        Self {
            controller,
            cover,
            subtitle,
            status,
            toggle,
            presented: Cell::new(false),
            wants_breathing: Cell::new(false),
        }
    }

    fn update(&self, snapshot: &Snapshot) {
        let subtitle = snapshot
            .title
            .clone()
            .unwrap_or_else(|| tr(snapshot.station.description));
        self.subtitle.setText(Some(&NSString::from_str(&subtitle)));
        let message = match snapshot.status {
            Status::Connecting => Some("Connecting…"),
            Status::Interrupted => Some("Signal interrupted"),
            _ => None,
        };
        self.status.setText(
            message
                .map(|message| NSString::from_str(&tr(message)))
                .as_deref(),
        );
        self.status.setHidden(message.is_none());
        update_toggle(&self.toggle, snapshot.wants_play, 27.0);

        self.wants_breathing.set(
            snapshot.status == Status::Playing
                && RadioMotion::stored() == RadioMotion::Breathe
                && !UIAccessibilityIsReduceMotionEnabled(),
        );
        self.update_motion();
    }

    fn update_motion(&self) {
        if !self.presented.get() {
            return;
        }
        let layer = self.cover.layer();
        let breathe = self.wants_breathing.get();
        let scaling =
            unsafe { layer.animationForKey(&NSString::from_str("transform.scale")) }.is_some();
        if scaling == breathe {
            return;
        }
        for (property, from, to) in [
            ("transform.scale", 1.0, 1.045),
            ("shadowOpacity", 0.18, 0.55),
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

fn update_toggle(button: &UIButton, playing: bool, size: f64) {
    let image = if playing { "pause.fill" } else { "play.fill" };
    button.setImage_forState(symbol(image, size).as_deref(), UIControlState::Normal);
    button.setAccessibilityLabel(
        Some(&NSString::from_str(&tr(if playing {
            "Pause"
        } else {
            "Play"
        }))),
        button.mtm(),
    );
}

pub struct Views {
    mini: RefCell<Option<MiniPlayer>>,
    sheet: RefCell<Option<Rc<NowPlaying>>>,
}

impl Views {
    pub fn new() -> Self {
        Self {
            mini: RefCell::new(None),
            sheet: RefCell::new(None),
        }
    }

    pub fn update(&self, tabs: &UITabBarController, snapshot: &Snapshot) {
        let mut mini = self.mini.borrow_mut();
        let mini = mini.get_or_insert_with(|| MiniPlayer::new(tabs.mtm()));
        mini.update(snapshot);
        if tabs.bottomAccessory().is_none() {
            tabs.setBottomAccessory_animated(Some(&mini.accessory), true);
        }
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
