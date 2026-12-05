use std::cell::{Cell, RefCell};
use std::f64::consts::{PI, TAU};
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::OnceLock;

use block2::RcBlock;
use dispatch2::{DispatchQueue, DispatchRetained};
use lectio_core::library::{Book, ReadingGoalSettings, ReadingGoals};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, Bool, NSObjectProtocol, ProtocolObject};
use objc2::{
    ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message, class, define_class,
    msg_send,
};
use objc2_core_foundation::{CGAffineTransform, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext,
    CGInterpolationQuality,
};
use objc2_foundation::{
    NSArray, NSDate, NSDateComponents, NSError, NSNumber, NSOperationQueue, NSRange, NSString,
    NSURL,
};
use objc2_quartz_core::{
    CABasicAnimation, CAMediaTiming, CAShapeLayer, CATransition, kCALineCapRound,
};
use objc2_ui_kit::{
    NSDirectionalEdgeInsets, NSDirectionalRectEdge, NSLineBreakMode, NSMutableParagraphStyle,
    NSObjectUIAccessibility, NSParagraphStyleAttributeName, NSTextAlignment,
    UIAccessibilityIsReduceMotionEnabled, UIAlertAction, UIAlertActionStyle, UIAlertController,
    UIAlertControllerStyle, UIApplication, UIApplicationOpenSettingsURLString, UIBarButtonItem,
    UIBarButtonSystemItem, UIBezierPath, UIButton, UIButtonConfiguration, UIButtonType, UIColor,
    UIControlContentHorizontalAlignment, UIControlEvents, UIControlState, UIFont, UIFontWeightBold,
    UIFontWeightMedium, UIFontWeightRegular, UIFontWeightSemibold, UIImage, UIImageView, UILabel,
    UILayoutPriorityFittingSizeLevel, UILayoutPriorityRequired, UIModalPresentationStyle,
    UIPickerView, UIPickerViewDataSource, UIPickerViewDelegate, UIScrollView,
    UIScrollViewContentInsetAdjustmentBehavior, UIScrollViewDelegate,
    UISheetPresentationControllerDetent, UIStackView, UITraitCollection, UITraitEnvironment,
    UITraitUserInterfaceStyle, UIView, UIViewAnimationOptions, UIViewAutoresizing,
    UIViewController,
};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNCalendarNotificationTrigger, UNMutableNotificationContent,
    UNNotificationRequest, UNNotificationSound, UNUserNotificationCenter,
};

use crate::localization::{tr, tr_numbers};
use crate::native::{action, label, serif_font, styled, symbol};
use crate::reader::unix_now;
use crate::shelf::{book_menu, cover_image, cover_view, press_feedback};
use crate::shell::{Shelf, ShellEvent, appearance_color, local_calendar, localized_fields};
use crate::store::Store;
use crate::tabs::{collapse_inline_title, emit, navigation, open_book_from_cover, top_controller};

// 量自 Apple 图书主页：卡片左缘 32pt，分区标题 22pt，卡片之间隔 16pt。
const INSET: f64 = 32.0;
const CARD_GAP: f64 = 16.0;
const RAIL_HEIGHT: f64 = 80.0;
const RAIL_GAP: f64 = 14.0;
const CLOCK_DURATION: f64 = 0.4;

struct Clock {
    digits: Vec<(Retained<UILabel>, Retained<UILabel>)>,
    arc: Retained<CAShapeLayer>,
    fraction: f64,
}

impl Clock {
    fn animate(&self, mtm: MainThreadMarker) {
        let reduce_motion = UIAccessibilityIsReduceMotionEnabled();
        self.arc.setStrokeEnd(self.fraction);
        if !reduce_motion && self.fraction > 0.0 {
            let key = NSString::from_str("strokeEnd");
            let animation = CABasicAnimation::animationWithKeyPath(Some(&key));
            animation.setDuration(CLOCK_DURATION);
            unsafe {
                animation.setFromValue(Some(&NSNumber::numberWithDouble(0.0)));
                animation.setToValue(Some(&NSNumber::numberWithDouble(self.fraction)));
            }
            self.arc.addAnimation_forKey(&animation, Some(&key));
        }
        for (old, new) in &self.digits {
            let mut from = old.frame();
            let mut to = new.frame();
            from.origin.y = 0.0;
            to.origin.y = to.size.height;
            old.setFrame(from);
            new.setFrame(to);
            from.origin.y = -from.size.height;
            to.origin.y = 0.0;
            let old = old.clone();
            let new = new.clone();
            let roll = RcBlock::new(move || {
                old.setFrame(from);
                new.setFrame(to);
            });
            UIView::animateWithDuration_animations(
                if reduce_motion { 0.0 } else { CLOCK_DURATION },
                &roll,
                mtm,
            );
        }
    }
}

const BADGE_SIZE: f64 = 35.0;

struct GoalBadge {
    button: Retained<UIButton>,
    progress: Retained<CAShapeLayer>,
    minutes: Retained<UILabel>,
    goal: Retained<UILabel>,
}

pub(crate) struct HomeState {
    scroll: Retained<UIScrollView>,
    badge: GoalBadge,
    shelf: RefCell<Option<Rc<Shelf>>>,
    size: Cell<CGSize>,
    goals_y: Cell<f64>,
    clock: RefCell<Option<Clock>>,
    goal_visible: Cell<bool>,
    rails: RefCell<Vec<Rail>>,
    covers: RefCell<Vec<(String, Weak<UIView>)>>,
    store: Rc<Store>,
    catalog: RefCell<Option<Retained<UIStackView>>>,
    catalog_y: Cell<f64>,
}

define_class!(
    #[unsafe(super(UIViewController))]
    #[thread_kind = MainThreadOnly]
    #[name = "LectioHomeController"]
    #[ivars = HomeState]
    pub(crate) struct HomeController;

    unsafe impl NSObjectProtocol for HomeController {}

    impl HomeController {
        #[unsafe(method(viewDidLayoutSubviews))]
        fn did_layout(&self) {
            unsafe { let _: () = msg_send![super(self), viewDidLayoutSubviews]; }
            let scroll = &self.ivars().scroll;
            let size = scroll.bounds().size;
            if self.ivars().size.replace(size) != size && size.width > 0.0 {
                self.layout_home();
            }
        }
    }

    unsafe impl UIScrollViewDelegate for HomeController {
        #[unsafe(method(scrollViewDidScroll:))]
        fn did_scroll(&self, scroll: &UIScrollView) {
            collapse_inline_title(self, scroll);
            self.animate_goal_if_visible(scroll);
        }
    }
);

impl HomeController {
    pub(crate) fn new(store: Rc<Store>, mtm: MainThreadMarker) -> Retained<Self> {
        let scroll = UIScrollView::new(mtm);
        scroll.setBackgroundColor(Some(&UIColor::systemBackgroundColor()));
        scroll.setAlwaysBounceVertical(true);
        let badge = UIButton::buttonWithType(UIButtonType::Custom, mtm);
        badge.setFrame(rect(0.0, 0.0, BADGE_SIZE, BADGE_SIZE));
        // 量自 Apple 图书 iPhone 主页的截图：环外径约 37.7pt、线宽 4pt，和玻璃底同心，底部开口约 90°；
        // 分钟数约 16pt 圆体粗体居中，目标分钟数约 8pt 粗体落在开口里。颜色取自同一张截图。
        let accent = appearance_color(
            UIColor::colorWithRed_green_blue_alpha(0.30, 0.68, 0.83, 1.0),
            UIColor::colorWithRed_green_blue_alpha(0.35, 0.78, 0.95, 1.0),
        );
        // 导航栏给 35pt 的视图配的玻璃底宽约 44.3pt，视图落在它正中偏左 0.5pt（真机截图量得），内容整体右移补回。
        let nudge = 0.5;
        let center = BADGE_SIZE / 2.0;
        let ring = UIBezierPath::bezierPathWithArcCenter_radius_startAngle_endAngle_clockwise(
            CGPoint::new(center + nudge, center),
            16.85,
            PI * 0.75,
            PI * 2.25,
            true,
        )
        .CGPath();
        add_arc(&badge, &ring, 4.0, &UIColor::systemFillColor(), 1.0);
        let progress = add_arc(&badge, &ring, 4.0, &accent, 0.0);
        let minutes = label("0", 16.0, unsafe { UIFontWeightBold }, &accent, mtm);
        // 等宽数字："1" 的笔画落在字框正中，不会看着偏右。
        let bold =
            UIFont::monospacedDigitSystemFontOfSize_weight(16.0, unsafe { UIFontWeightBold });
        if let Some(rounded) = unsafe { bold.fontDescriptor() }
            .fontDescriptorWithDesign(unsafe { objc2_ui_kit::UIFontDescriptorSystemDesignRounded })
        {
            // SAFETY: 系统字体。
            unsafe { minutes.setFont(Some(&UIFont::fontWithDescriptor_size(&rounded, 16.0))) };
        }
        minutes.setTextAlignment(NSTextAlignment::Center);
        place(
            &badge,
            &minutes,
            rect(nudge, center - 10.0, BADGE_SIZE, 20.0),
        );
        let goal = label(
            "",
            8.0,
            unsafe { UIFontWeightBold },
            &UIColor::labelColor(),
            mtm,
        );
        goal.setTextAlignment(NSTextAlignment::Center);
        place(
            &badge,
            &goal,
            rect(nudge, center + 16.2 - 6.0, BADGE_SIZE, 12.0),
        );
        let allocated = Self::alloc(mtm).set_ivars(HomeState {
            scroll: scroll.clone(),
            badge: GoalBadge {
                button: badge.clone(),
                progress,
                minutes,
                goal,
            },
            shelf: RefCell::new(None),
            size: Cell::new(CGSize::ZERO),
            goals_y: Cell::new(f64::INFINITY),
            clock: RefCell::new(None),
            goal_visible: Cell::new(false),
            rails: RefCell::new(Vec::new()),
            covers: RefCell::new(Vec::new()),
            store,
            catalog: RefCell::new(None),
            catalog_y: Cell::new(0.0),
        });
        let controller: Retained<Self> = unsafe { msg_send![super(allocated), init] };
        controller.setView(Some(&scroll));
        let owner = Weak::from_retained(&controller);
        badge.addAction_forControlEvents(
            &action(
                move || {
                    let Some(owner) = owner.load() else { return };
                    let state = owner.ivars();
                    state.goal_visible.set(false);
                    state.scroll.setContentOffset_animated(
                        CGPoint::new(0.0, owner.goals_offset()),
                        !UIAccessibilityIsReduceMotionEnabled(),
                    );
                },
                mtm,
            ),
            UIControlEvents::TouchUpInside,
        );
        // 只给 frame 时，iOS 26 的导航栏按自己估的尺寸摆玻璃底，环会偏到右下、右边被裁（录屏 19-50-55）。
        // 导航栏在自定义视图四周各加约 4.5pt，35pt 见方时玻璃底才是和账户按钮一样的 44pt 正圆，环和它同心。
        objc2_ui_kit::NSLayoutConstraint::activateConstraints(
            &NSArray::from_retained_slice(&[
                badge.widthAnchor().constraintEqualToConstant(BADGE_SIZE),
                badge.heightAnchor().constraintEqualToConstant(BADGE_SIZE),
            ]),
            mtm,
        );
        let ring = UIBarButtonItem::initWithCustomView(UIBarButtonItem::alloc(mtm), &badge);
        let account = UIBarButtonItem::initWithImage_menu(
            UIBarButtonItem::alloc(mtm),
            symbol("person.fill", 0.0).as_deref(),
            None,
        );
        let owner = Weak::from_retained(&controller);
        account.setPrimaryAction(Some(&action(
            move || {
                if let Some(owner) = owner.load() {
                    owner.ivars().store.present_account(&owner);
                }
            },
            mtm,
        )));
        account.setAccessibilityLabel(Some(&NSString::from_str(&tr("Account"))), mtm);
        controller
            .navigationItem()
            .setRightBarButtonItems(Some(&NSArray::from_retained_slice(&[
                account,
                UIBarButtonItem::fixedSpaceItem(mtm),
                ring,
            ])));
        // UIScrollView only weakly holds its delegate.
        unsafe { scroll.setDelegate(Some(ProtocolObject::from_ref(&*controller))) };
        controller
    }

    pub(crate) fn show(&self, shelf: Rc<Shelf>) {
        let Some(home) = &shelf.home else {
            return;
        };
        let same = self.ivars().shelf.borrow().as_ref().is_some_and(|before| {
            before.home.as_ref() == Some(home)
                && before.collections == shelf.collections
                && before.want_to_read == shelf.want_to_read
        });
        if same {
            return;
        }
        self.ivars().shelf.replace(Some(shelf));
        self.layout_home();
    }

    pub(crate) fn cover_views(&self, id: &str) -> Vec<Retained<UIView>> {
        self.ivars()
            .covers
            .borrow()
            .iter()
            .filter(|(book, _)| book == id)
            .filter_map(|(_, view)| view.load())
            .collect()
    }

    fn goals_offset(&self) -> f64 {
        let bar_bottom = self.navigationController().map_or(0.0, |navigation| {
            navigation.navigationBar().frame().min().y + 52.0
        });
        self.ivars().goals_y.get() - bar_bottom - 6.0
    }

    fn animate_goal_if_visible(&self, scroll: &UIScrollView) {
        let distance = self.ivars().goals_y.get() - scroll.contentOffset().y;
        let visible = (-170.0..143.0).contains(&distance);
        if visible && !self.ivars().goal_visible.replace(true) {
            if let Some(clock) = self.ivars().clock.borrow().as_ref() {
                clock.animate(self.mtm());
            }
        } else if !visible {
            self.ivars().goal_visible.set(false);
        }
    }

    fn layout_home(&self) {
        let mtm = self.mtm();
        let state = self.ivars();
        let scroll = &state.scroll;
        let width = scroll.bounds().size.width;
        let Some(shelf) = state.shelf.borrow().clone() else {
            return;
        };
        let Some(home) = &shelf.home else { return };
        if width < 2.0 * INSET {
            return;
        }
        let offset = scroll.contentOffset();
        let old_rails = state.rails.take();
        let was_visible = state.goal_visible.replace(false);
        state.goals_y.set(f64::INFINITY);
        state.clock.take();
        state.covers.borrow_mut().clear();
        for view in scroll.subviews().iter() {
            view.removeFromSuperview();
        }
        let inner = width - 2.0 * INSET;
        let goals = &home.goals;
        let settings = goals.settings;
        let today = goals.week_seconds[goals.weekday];
        let target = i64::from(settings.daily_minutes) * 60;
        let fraction = (today as f64 / target as f64).clamp(0.0, 1.0);
        let accent = UIColor::systemBlueColor();
        let ink = UIColor::labelColor();
        let secondary = UIColor::secondaryLabelColor();
        let regular = unsafe { UIFontWeightRegular };
        let semibold = unsafe { UIFontWeightSemibold };
        let bold = unsafe { UIFontWeightBold };
        let center = NSTextAlignment::Center;

        state.badge.progress.setStrokeEnd(fraction);
        state
            .badge
            .minutes
            .setText(Some(&NSString::from_str(&(today / 60).to_string())));
        state.badge.goal.setText(Some(&NSString::from_str(
            &settings.daily_minutes.to_string(),
        )));
        accessible(
            &state.badge.button,
            &tr_numbers(
                if settings.daily_minutes == 1 {
                    "Reading Goals, {0} of {1} minute"
                } else {
                    "Reading Goals, {0} of {1} minutes"
                },
                &[(today / 60) as usize, usize::from(settings.daily_minutes)],
            ),
        );

        let animate = scroll.window().is_some()
            && !old_rails.is_empty()
            && !UIAccessibilityIsReduceMotionEnabled();
        let headings: Vec<&str> = [("Continue", &home.continuing), ("Previous", &home.previous)]
            .into_iter()
            .filter(|(_, books)| !books.is_empty())
            .map(|(heading, _)| heading)
            .collect();
        // 一整排出现或清空时，下面的内容要整体挪 152pt，卡片级的弹簧接不上，整页交叉淡入淡出。
        if animate && old_rails.iter().map(|rail| rail.heading).ne(headings) {
            let fade = CATransition::animation();
            fade.setDuration(0.3);
            scroll.layer().addAnimation_forKey(&fade, None);
        }
        let mut y = 24.0;
        for (index, (heading, books)) in
            [("Continue", &home.continuing), ("Previous", &home.previous)]
                .into_iter()
                .enumerate()
        {
            if books.is_empty() {
                continue;
            }
            if index == 1 {
                let books = books.clone();
                let previous = disclosure(
                    &tr("Previous"),
                    &serif_font(22.0, bold),
                    &ink,
                    UIControlContentHorizontalAlignment::Leading,
                    move || show_previous(&books, mtm),
                    mtm,
                );
                place(scroll, &previous, rect(INSET, y, inner, 36.0));
            } else {
                let title = serif(&tr(heading), 22.0, bold, mtm);
                place(scroll, &title, rect(INSET, y, inner, 36.0));
            }
            let rail = horizontal(rect(0.0, y + 45.5, width, RAIL_HEIGHT), mtm);
            let card_width = (width * 0.632).clamp(220.0, 300.0);
            let mut cards = Vec::new();
            for (index, book) in books.iter().enumerate() {
                let x = INSET + index as f64 * (card_width + CARD_GAP);
                let (card, cover) = book_card(
                    book,
                    Some((&shelf, heading == "Continue")),
                    rect(x, 0.0, card_width, RAIL_HEIGHT),
                    mtm,
                );
                state
                    .covers
                    .borrow_mut()
                    .push((book.id.clone(), Weak::from_retained(&cover)));
                rail.addSubview(&card);
                cards.push((book.id.clone(), card));
            }
            let rail_width = 2.0 * INSET + books.len() as f64 * (card_width + CARD_GAP) - CARD_GAP;
            rail.setContentSize(CGSize::new(rail_width, RAIL_HEIGHT));
            let old = old_rails.iter().find(|old| old.heading == heading);
            if let Some(old) = old {
                rail.setContentOffset(CGPoint::new(
                    old.view
                        .contentOffset()
                        .x
                        .clamp(0.0, (rail_width - width).max(0.0)),
                    0.0,
                ));
            }
            scroll.addSubview(&rail);
            if let Some(old) = old.filter(|_| animate) {
                settle_cards(&rail, &old.cards, &cards);
            }
            state.rails.borrow_mut().push(Rail {
                heading,
                view: rail,
                cards,
            });
            y += 152.0;
        }

        let goals_y = y;
        let title = serif(&tr("Reading Goals"), 26.0, bold, mtm);
        place(scroll, &title, rect(INSET, y, inner, 36.0));
        let intro = label(
            &tr("Read every day, see your stats soar, and finish more books."),
            16.0,
            regular,
            &secondary,
            mtm,
        );
        intro.setNumberOfLines(0);
        let intro_height = intro
            .sizeThatFits(CGSize::new(inner, f64::MAX))
            .height
            .ceil()
            .max(44.0);
        place(scroll, &intro, rect(INSET, y + 37.0, inner, intro_height));
        y += 58.0 + intro_height;

        let current = home.continuing.first();
        let panel_height = if current.is_some() { 292.0 } else { 223.0 };
        let panel = rounded(
            rect(INSET, y, inner, panel_height),
            25.0,
            &UIColor::secondarySystemBackgroundColor(),
            mtm,
        );
        scroll.addSubview(&panel);
        let timer = button(
            rect(8.0, 7.0, inner - 16.0, 212.0),
            move || show_picker(settings, GoalField::Daily, mtm),
            mtm,
        );
        let timer_width = inner - 16.0;
        let minutes = (today / 60) as usize;
        let seconds = (today % 60) as usize;
        let time_label = match (minutes == 1, seconds == 1) {
            (true, true) => "Today’s Reading, {0} minute {1} second, {2}-minute goal",
            (true, false) => "Today’s Reading, {0} minute {1} seconds, {2}-minute goal",
            (false, true) => "Today’s Reading, {0} minutes {1} second, {2}-minute goal",
            (false, false) => "Today’s Reading, {0} minutes {1} seconds, {2}-minute goal",
        };
        accessible(
            &timer,
            &tr_numbers(
                time_label,
                &[minutes, seconds, usize::from(settings.daily_minutes)],
            ),
        );
        panel.addSubview(&timer);
        let radius = (timer_width * 0.36).min(143.0);
        let path = UIBezierPath::bezierPathWithArcCenter_radius_startAngle_endAngle_clockwise(
            CGPoint::new(timer_width / 2.0, 22.0 + radius),
            radius,
            PI,
            TAU,
            true,
        )
        .CGPath();
        add_arc(&timer, &path, 7.0, &UIColor::systemFillColor(), 1.0);
        let arc = add_arc(&timer, &path, 7.0, &accent, fraction);
        let caption = serif(&tr("Today’s Reading"), 20.0, semibold, mtm);
        caption.setTextAlignment(center);
        place(&timer, &caption, rect(0.0, 69.0, timer_width, 28.0));
        let display = format!("{}:{:02}", today / 3600, today / 60 % 60);
        let digit_width: f64 = 38.0;
        let colon_width = 19.0;
        let display_width = (display.len() - 1) as f64 * digit_width + colon_width;
        let mut x = (timer_width - display_width) / 2.0;
        let mut digits = Vec::new();
        for character in display.chars() {
            let cell_width = if character == ':' {
                colon_width
            } else {
                digit_width
            };
            let cell = UIView::initWithFrame(UIView::alloc(mtm), rect(x, 95.0, cell_width, 70.0));
            cell.setClipsToBounds(true);
            cell.setUserInteractionEnabled(false);
            let digit = serif(&character.to_string(), 62.0, regular, mtm);
            digit.setTextAlignment(center);
            place(&cell, &digit, rect(0.0, 0.0, cell_width, 70.0));
            if character != ':' && character != '0' {
                let old = serif("0", 62.0, regular, mtm);
                old.setTextAlignment(center);
                place(&cell, &old, rect(0.0, -70.0, cell_width, 70.0));
                digits.push((old, digit));
            }
            timer.addSubview(&cell);
            x += cell_width;
        }
        let detail = disclosure(
            &tr_numbers(
                "of your {0}-minute goal",
                &[usize::from(settings.daily_minutes)],
            ),
            &UIFont::systemFontOfSize_weight(16.0, semibold),
            &accent,
            UIControlContentHorizontalAlignment::Center,
            move || show_picker(settings, GoalField::Daily, mtm),
            mtm,
        );
        detail.setIsAccessibilityElement(false, mtm);
        place(&timer, &detail, rect(0.0, 172.0, timer_width, 34.0));

        if let Some(book) = current {
            let keep = button(
                rect(20.0, 222.0, inner - 40.0, 50.0),
                open_action(book),
                mtm,
            );
            keep.setBackgroundColor(Some(&ink));
            keep.layer().setCornerRadius(14.0);
            let reverse = UIColor::systemBackgroundColor();
            let title = label(&tr("Keep Reading"), 16.0, bold, &reverse, mtm);
            title.setTextAlignment(center);
            place(&keep, &title, rect(0.0, 5.0, inner - 40.0, 22.0));
            let name = label(&book.title, 12.0, medium(), &reverse, mtm);
            name.setTextAlignment(center);
            place(&keep, &name, rect(9.0, 26.0, inner - 58.0, 18.0));
            accessible(
                &keep,
                &localized_fields("Keep Reading, {0}", &[&book.title]),
            );
            panel.addSubview(&keep);
        }
        y += panel_height + 28.0;

        let formatter: Retained<AnyObject> = unsafe { msg_send![class!(NSDateFormatter), new] };
        let names: Retained<NSArray<NSString>> = unsafe { msg_send![&*formatter, weekdaySymbols] };
        let short_names: Retained<NSArray<NSString>> =
            unsafe { msg_send![&*formatter, veryShortStandaloneWeekdaySymbols] };
        let (goal_fill, goal_ink) = goal_colors();
        let spacing = (inner - 38.0) / 6.0;
        for (index, (name, short_name)) in names.iter().zip(short_names.iter()).enumerate() {
            let seconds = goals.week_seconds[index];
            let complete = seconds >= target;
            let today = index == goals.weekday;
            let fill = if complete {
                goal_fill.clone()
            } else {
                UIColor::secondarySystemFillColor()
            };
            let dot = rounded(
                rect(INSET + index as f64 * spacing, y, 38.0, 38.0),
                19.0,
                &fill,
                mtm,
            );
            scroll.addSubview(&dot);
            let text_color = if complete { &goal_ink } else { &ink };
            let letter = label(&short_name.to_string(), 15.0, semibold, text_color, mtm);
            letter.setTextAlignment(center);
            place(&dot, &letter, rect(0.0, 0.0, 38.0, 38.0));
            if today && !complete {
                let path =
                    UIBezierPath::bezierPathWithArcCenter_radius_startAngle_endAngle_clockwise(
                        CGPoint::new(19.0, 19.0),
                        17.0,
                        -PI / 2.0,
                        3.0 * PI / 2.0,
                        true,
                    )
                    .CGPath();
                add_arc(&dot, &path, 2.0, &UIColor::systemFillColor(), 1.0);
                add_arc(&dot, &path, 2.0, &accent, fraction);
            }
            let minutes = seconds / 60;
            let day_label = match (complete, minutes == 1) {
                (true, true) => "{0}, {1} minute, goal reached",
                (true, false) => "{0}, {1} minutes, goal reached",
                (false, true) => "{0}, {1} minute",
                (false, false) => "{0}, {1} minutes",
            };
            accessible(
                &dot,
                &localized_fields(day_label, &[&name.to_string(), &minutes.to_string()]),
            );
        }
        let streak_text = if today < target && goals.streak <= 1 {
            tr("Start a new streak")
        } else {
            tr_numbers("{0}-day streak", &[goals.streak])
        };
        let record = streak_record(goals.record);
        let stats = goals.clone();
        let streak = disclosure(
            &streak_text,
            &UIFont::systemFontOfSize_weight(17.0, semibold),
            &ink,
            UIControlContentHorizontalAlignment::Center,
            move || show_streak(&stats),
            mtm,
        );
        place(scroll, &streak, rect(INSET, y + 41.0, inner, 36.0));
        let record = label(&record, 15.0, regular, &secondary, mtm);
        record.setTextAlignment(center);
        place(scroll, &record, rect(INSET, y + 73.0, inner, 22.0));
        y += 121.0;

        if !settings.coaching_dismissed {
            let coaching = rounded(
                rect(INSET, y, inner, 129.0),
                20.0,
                &UIColor::secondarySystemBackgroundColor(),
                mtm,
            );
            scroll.addSubview(&coaching);
            let mark = UIImageView::initWithImage(
                UIImageView::alloc(mtm),
                symbol("checkmark.circle.fill", 29.0).as_deref(),
            );
            unsafe { mark.setTintColor(Some(&accent)) };
            place(&coaching, &mark, rect(17.0, 19.0, 29.0, 29.0));
            let heading = serif(&tr("Coaching"), 19.0, bold, mtm);
            place(&coaching, &heading, rect(59.0, 12.0, inner - 119.0, 26.0));
            let detail = label(
                &tr("Get reminders about your daily progress and streaks."),
                14.0,
                regular,
                &secondary,
                mtm,
            );
            detail.setNumberOfLines(2);
            place(&coaching, &detail, rect(59.0, 39.0, inner - 118.0, 36.0));
            let dismiss = button(
                rect(inner - 47.0, 3.0, 44.0, 44.0),
                move || {
                    emit(ShellEvent::SetReadingGoals(ReadingGoalSettings {
                        coaching_dismissed: true,
                        ..settings
                    }));
                },
                mtm,
            );
            dismiss.setImage_forState(
                symbol("xmark.circle.fill", 17.0).as_deref(),
                UIControlState::Normal,
            );
            unsafe { dismiss.setTintColor(Some(&secondary)) };
            accessible(&dismiss, &tr("Dismiss Coaching"));
            coaching.addSubview(&dismiss);
            let title = if settings.coaching_time.is_some() {
                "Coaching Settings"
            } else {
                "Turn On in Settings"
            };
            let configure = text_button(
                &tr(title),
                &accent,
                move || show_picker(settings, GoalField::Coaching, mtm),
                mtm,
            );
            configure.layer().setCornerRadius(11.0);
            configure.setBackgroundColor(Some(&UIColor::tertiarySystemFillColor()));
            place(&coaching, &configure, rect(13.0, 82.0, inner - 26.0, 36.0));
            y += 158.0;
        }

        let title = serif(&tr("Books Read This Year"), 23.0, bold, mtm);
        place(scroll, &title, rect(INSET, y, inner, 36.0));
        let book_count = home.finished.len();
        let slots = usize::from(settings.yearly_books).max(book_count);
        let book_width = (inner - RAIL_GAP * 2.0) / 3.0;
        let book_height = book_width * 1.48;
        let rail = horizontal(rect(0.0, y + 48.0, width, book_height + 4.0), mtm);
        for index in 0..slots {
            let x = INSET + index as f64 * (book_width + RAIL_GAP);
            let frame = rect(x, 0.0, book_width, book_height);
            let slot = if let Some(book) = home.finished.get(index) {
                let cover = cover_view(book, rect(0.0, 0.0, book_width, book_height), mtm);
                center_cover(&cover, book_width);
                cover.setUserInteractionEnabled(false);
                let slot = button(frame, open_cover_action(book, &cover), mtm);
                slot.addSubview(&cover);
                accessible(&slot, &localized_fields("{0}, finished", &[&book.title]));
                state
                    .covers
                    .borrow_mut()
                    .push((book.id.clone(), Weak::from_retained(&cover)));
                slot
            } else {
                let slot = button(
                    frame,
                    move || show_picker(settings, GoalField::Yearly, mtm),
                    mtm,
                );
                slot.setBackgroundColor(Some(&UIColor::secondarySystemBackgroundColor()));
                slot.layer().setCornerRadius(7.0);
                let number = serif(&(index + 1).to_string(), 33.0, regular, mtm);
                unsafe { number.setTextColor(Some(&secondary)) };
                number.setTextAlignment(center);
                place(&slot, &number, rect(0.0, 0.0, book_width, book_height));
                accessible(
                    &slot,
                    &tr_numbers("Book {0}, adjust yearly goal", &[index + 1]),
                );
                slot
            };
            rail.addSubview(&slot);
        }
        rail.setContentSize(CGSize::new(
            2.0 * INSET + slots as f64 * (book_width + RAIL_GAP) - RAIL_GAP,
            book_height + 4.0,
        ));
        scroll.addSubview(&rail);
        y += 56.0 + book_height;
        let remaining = usize::from(settings.yearly_books).saturating_sub(book_count);
        let progress = match remaining {
            0 => tr("You reached your goal!"),
            1 => tr_numbers("{0} more book to reach your goal", &[remaining]),
            _ => tr_numbers("{0} more books to reach your goal", &[remaining]),
        };
        let count = disclosure(
            &progress,
            &UIFont::systemFontOfSize_weight(17.0, regular),
            &ink,
            UIControlContentHorizontalAlignment::Center,
            move || show_picker(settings, GoalField::Yearly, mtm),
            mtm,
        );
        place(scroll, &count, rect(INSET, y, inner, 40.0));
        let encouragement = label(&tr("Keep reading!"), 15.0, regular, &secondary, mtm);
        encouragement.setTextAlignment(center);
        if remaining > 0 {
            place(scroll, &encouragement, rect(INSET, y + 33.0, inner, 21.0));
        }
        if settings.coaching_dismissed {
            let coaching = text_button(
                &tr("Coaching Settings"),
                &accent,
                move || show_picker(settings, GoalField::Coaching, mtm),
                mtm,
            );
            place(scroll, &coaching, rect(INSET, y + 60.0, inner, 38.0));
        }
        state.catalog_y.set(
            y + if settings.coaching_dismissed {
                124.0
            } else {
                92.0
            },
        );
        if state.catalog.borrow().is_none() {
            let owner = Weak::from(self);
            let catalog = state.store.home_shelves(self, move || {
                if let Some(owner) = owner.load() {
                    owner.layout_catalog();
                }
            });
            state.catalog.replace(Some(catalog));
        }
        if let Some(catalog) = state.catalog.borrow().as_ref() {
            scroll.addSubview(catalog);
        }
        state.goals_y.set(goals_y);
        self.layout_catalog();
        let insets = scroll.adjustedContentInset();
        let max_offset = scroll.contentSize().height + insets.bottom - scroll.bounds().size.height;
        scroll.setContentOffset(CGPoint::new(
            0.0,
            offset.y.clamp(-insets.top, max_offset.max(-insets.top)),
        ));
        state.clock.replace(Some(Clock {
            digits,
            arc,
            fraction,
        }));
        if was_visible {
            state.goal_visible.set(true);
        } else {
            self.animate_goal_if_visible(scroll);
        }
    }

    fn layout_catalog(&self) {
        let state = self.ivars();
        let scroll = &state.scroll;
        let Some(catalog) = state.catalog.borrow().clone() else {
            return;
        };
        let viewport = scroll.bounds().size;
        let y = state.catalog_y.get();
        let fitting = catalog
            .systemLayoutSizeFittingSize_withHorizontalFittingPriority_verticalFittingPriority(
                CGSize::new(viewport.width, 0.0),
                UILayoutPriorityRequired,
                UILayoutPriorityFittingSizeLevel,
            );
        catalog.setFrame(rect(0.0, y, viewport.width, fitting.height));
        let bottom = scroll.adjustedContentInset().bottom;
        let height =
            (y + fitting.height + 25.0).max(self.goals_offset() + viewport.height - bottom);
        scroll.setContentSize(CGSize::new(viewport.width, height));
    }
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(width, height))
}

fn medium() -> f64 {
    unsafe { UIFontWeightMedium }
}

fn place(parent: &UIView, view: &UIView, frame: CGRect) {
    view.setFrame(frame);
    parent.addSubview(view);
}

fn rounded(frame: CGRect, radius: f64, fill: &UIColor, mtm: MainThreadMarker) -> Retained<UIView> {
    let view = UIView::initWithFrame(UIView::alloc(mtm), frame);
    view.setBackgroundColor(Some(fill));
    view.layer().setCornerRadius(radius);
    view
}

fn serif(text: &str, size: f64, weight: f64, mtm: MainThreadMarker) -> Retained<UILabel> {
    let title = label(text, size, weight, &UIColor::labelColor(), mtm);
    unsafe { title.setFont(Some(&serif_font(size, weight))) };
    title
}

fn interactive(handler: impl Fn() + 'static, mtm: MainThreadMarker) -> Retained<UIButton> {
    UIButton::buttonWithType_primaryAction(UIButtonType::System, Some(&action(handler, mtm)), mtm)
}

fn button(
    frame: CGRect,
    handler: impl Fn() + 'static,
    mtm: MainThreadMarker,
) -> Retained<UIButton> {
    let button = interactive(handler, mtm);
    button.setFrame(frame);
    button
}

fn text_button(
    text: &str,
    color: &UIColor,
    handler: impl Fn() + 'static,
    mtm: MainThreadMarker,
) -> Retained<UIButton> {
    let button = interactive(handler, mtm);
    button.setTitle_forState(Some(&NSString::from_str(text)), UIControlState::Normal);
    button.setTitleColor_forState(Some(color), UIControlState::Normal);
    button
}

fn disclosure(
    title: &str,
    font: &UIFont,
    color: &UIColor,
    alignment: UIControlContentHorizontalAlignment,
    handler: impl Fn() + 'static,
    mtm: MainThreadMarker,
) -> Retained<UIButton> {
    let config = UIButtonConfiguration::plainButtonConfiguration(mtm);
    config.setContentInsets(NSDirectionalEdgeInsets {
        top: 0.0,
        leading: 0.0,
        bottom: 0.0,
        trailing: 0.0,
    });
    config.setAttributedTitle(Some(&styled(title, font, color)));
    config.setTitleLineBreakMode(NSLineBreakMode::ByWordWrapping);
    config.setImagePlacement(NSDirectionalRectEdge::Trailing);
    config.setImagePadding(6.0);
    config.setImage(symbol("chevron.forward", 10.0).as_deref());
    config.setBaseForegroundColor(Some(color));
    let button =
        UIButton::buttonWithConfiguration_primaryAction(&config, Some(&action(handler, mtm)));
    button.setContentHorizontalAlignment(alignment);
    if let Some(label) = button.titleLabel() {
        label.setNumberOfLines(2);
    }
    button
}

fn goal_colors() -> (Retained<UIColor>, Retained<UIColor>) {
    (
        appearance_color(
            UIColor::colorWithRed_green_blue_alpha(0.0, 0.36, 0.79, 1.0),
            UIColor::colorWithRed_green_blue_alpha(0.04, 0.52, 1.0, 1.0),
        ),
        appearance_color(UIColor::whiteColor(), UIColor::blackColor()),
    )
}

struct Rail {
    heading: &'static str,
    view: Retained<UIScrollView>,
    cards: Vec<(String, Retained<UIView>)>,
}

/// 一排卡片重排时不整排闪换：留下的卡从旧位置滑到新位置，移走的缩小淡出，新来的放大淡入。
/// 弹簧取系统默认的 0.5 秒、不回弹，与 `UICollectionView` 增删格子的手感一致。
fn settle_cards(
    rail: &UIScrollView,
    before: &[(String, Retained<UIView>)],
    after: &[(String, Retained<UIView>)],
) {
    let mtm = rail.mtm();
    let shrunk = |scale: CGFloat| CGAffineTransform {
        a: scale,
        b: 0.0,
        c: 0.0,
        d: scale,
        tx: 0.0,
        ty: 0.0,
    };
    let mut moving = Vec::new();
    let mut arriving = Vec::new();
    for (id, card) in after {
        let Some((_, old)) = before.iter().find(|(old_id, _)| old_id == id) else {
            card.setAlpha(0.0);
            card.setTransform(shrunk(0.8));
            arriving.push(card.clone());
            continue;
        };
        moving.push((card.clone(), card.frame()));
        card.setFrame(old.frame());
    }
    let leaving: Vec<Retained<UIView>> = before
        .iter()
        .filter(|(id, _)| !after.iter().any(|(new_id, _)| new_id == id))
        .map(|(_, card)| card.clone())
        .collect();
    if leaving.is_empty()
        && arriving.is_empty()
        && moving.iter().all(|(card, frame)| card.frame() == *frame)
    {
        return;
    }
    for card in &leaving {
        card.setUserInteractionEnabled(false);
        rail.addSubview(card);
    }
    let gone = leaving.clone();
    let animations = RcBlock::new(move || {
        for (card, frame) in &moving {
            card.setFrame(*frame);
        }
        for card in &arriving {
            card.setAlpha(1.0);
            card.setTransform(shrunk(1.0));
        }
        for card in &leaving {
            card.setAlpha(0.0);
            card.setTransform(shrunk(0.8));
        }
    });
    let finish = RcBlock::new(move |_: Bool| {
        for card in &gone {
            card.removeFromSuperview();
        }
    });
    UIView::animateWithSpringDuration_bounce_initialSpringVelocity_delay_options_animations_completion(
        0.5,
        0.0,
        0.0,
        0.0,
        UIViewAnimationOptions::AllowUserInteraction,
        &animations,
        Some(&finish),
        mtm,
    );
}

fn horizontal(frame: CGRect, mtm: MainThreadMarker) -> Retained<UIScrollView> {
    let rail = UIScrollView::initWithFrame(UIScrollView::alloc(mtm), frame);
    rail.setContentInsetAdjustmentBehavior(UIScrollViewContentInsetAdjustmentBehavior::Never);
    rail.setShowsHorizontalScrollIndicator(false);
    rail.setScrollsToTop(false);
    rail.setDirectionalLockEnabled(true);
    rail
}

fn accessible(view: &UIView, text: &str) {
    unsafe {
        let _: () = msg_send![view, setIsAccessibilityElement: true];
        let _: () = msg_send![view, setAccessibilityLabel: &*NSString::from_str(text)];
    }
}

fn add_arc(
    view: &UIView,
    path: &objc2_core_graphics::CGPath,
    width: f64,
    color: &UIColor,
    fraction: f64,
) -> Retained<CAShapeLayer> {
    let arc = CAShapeLayer::new();
    arc.setFrame(view.bounds());
    arc.setPath(Some(path));
    arc.setFillColor(None);
    let update_stroke = {
        let color = color.retain();
        let arc = arc.clone();
        move |traits: &UITraitCollection| {
            let resolved = color.resolvedColorWithTraitCollection(traits);
            let stroke = unsafe { resolved.CGColor() };
            arc.setStrokeColor(Some(&stroke));
        }
    };
    update_stroke(&view.traitCollection());
    let handler = RcBlock::new(
        move |environment: NonNull<ProtocolObject<dyn UITraitEnvironment>>,
              _: NonNull<UITraitCollection>| {
            update_stroke(&unsafe { environment.as_ref() }.traitCollection());
        },
    );
    let style =
        unsafe { &*(UITraitUserInterfaceStyle::class() as *const AnyClass).cast::<AnyObject>() };
    let traits = NSArray::from_slice(&[style]);
    let _registration: Retained<AnyObject> =
        unsafe { msg_send![view, registerForTraitChanges: &*traits, withHandler: &*handler] };
    arc.setLineWidth(width);
    arc.setLineCap(unsafe { kCALineCapRound });
    arc.setStrokeEnd(fraction);
    view.layer().addSublayer(&arc);
    arc
}

fn open_action(book: &Book) -> impl Fn() + 'static {
    let id = book.id.clone();
    move || emit(ShellEvent::OpenBook(id.clone()))
}

fn open_cover_action(book: &Book, cover: &UIView) -> impl Fn() + 'static {
    let id = book.id.clone();
    let cover = Weak::from(cover);
    move || {
        if let Some(cover) = cover.load() {
            open_book_from_cover(&id, &cover);
        }
    }
}

fn center_cover(cover: &UIView, width: f64) {
    let mut frame = cover.frame();
    frame.origin.x += (width - frame.size.width) / 2.0;
    cover.setFrame(frame);
}

fn book_card(
    book: &Book,
    menu_source: Option<(&Shelf, bool)>,
    frame: CGRect,
    mtm: MainThreadMarker,
) -> (Retained<UIView>, Retained<UIView>) {
    // 量自 Apple 图书主页：278×80pt，圆角约 10.5pt。底色是封面本身，色相不变、亮度压到封面的约 0.62 倍
    // （封面平均亮度 0.58 的卡片是 0.36，0.66 的是 0.43），所以卡片上的字一律用白色。
    let card = rounded(
        frame,
        10.5,
        &UIColor::colorWithRed_green_blue_alpha(0.36, 0.37, 0.40, 1.0),
        mtm,
    );
    card.setClipsToBounds(true);
    if let Some(image) = book.cover.as_ref().and_then(cover_image)
        && let Some(cg) = unsafe { image.CGImage() }
    {
        // 封面缩成 4×2 个色块，拉伸铺满卡片：双线性插值把色块抹成平滑的渐变，代替模糊。
        let mut rgba = [0_u8; 4 * 2 * 4];
        let context = unsafe {
            CGBitmapContextCreate(
                rgba.as_mut_ptr().cast(),
                4,
                2,
                8,
                4 * 4,
                CGColorSpace::new_device_rgb().as_deref(),
                1,
            )
        };
        if let Some(context) = context {
            CGContext::set_interpolation_quality(Some(&context), CGInterpolationQuality::High);
            CGContext::draw_image(Some(&context), rect(0.0, 0.0, 4.0, 2.0), Some(&cg));
            // 每块往封面平均色拉一半：只留轻微的明暗起伏，不出现一条条色带。
            let mean = [0, 1, 2].map(|channel| {
                rgba.as_chunks::<4>()
                    .0
                    .iter()
                    .map(|pixel| f64::from(pixel[channel]))
                    .sum::<f64>()
                    / (8.0 * 255.0)
            });
            for pixel in rgba.as_chunks_mut::<4>().0 {
                let [red, green, blue] = [0, 1, 2]
                    .map(|channel| (f64::from(pixel[channel]) / 255.0 + mean[channel]) / 2.0);
                let high = red.max(green).max(blue);
                let low = red.min(green).min(blue);
                let lightness = (high + low) / 2.0;
                let target = (lightness * 0.62).clamp(0.22, 0.46);
                // 鲜艳的封面也只留一点颜色，白字才压得住。
                let keep = (0.22 / (high - low).max(1e-6)).min(1.0);
                for (slot, value) in pixel[..3].iter_mut().zip([red, green, blue]) {
                    let value = target + (value - lightness) * keep;
                    *slot = (value.clamp(0.0, 1.0) * 255.0).round() as u8;
                }
            }
            if let Some(wash) = CGBitmapContextCreateImage(Some(&context)) {
                let wash = UIImage::imageWithCGImage(&wash);
                let view = UIImageView::initWithImage(UIImageView::alloc(mtm), Some(&wash));
                view.setFrame(card.bounds());
                card.addSubview(&view);
            }
        }
    }
    let width = frame.size.width;
    let reserved = if menu_source.is_some() { 43.0 } else { 0.0 };
    let cover = cover_view(book, rect(10.0, 9.5, 41.0, 61.0), mtm);
    center_cover(&cover, 41.0);
    cover.setUserInteractionEnabled(false);
    // 深色底上阴影看不见，Apple 给封面描了一圈很淡的亮边。
    // SAFETY: 现做的颜色对象，取它的 CGColor 只是读。
    let edge = unsafe { UIColor::colorWithWhite_alpha(1.0, 0.25).CGColor() };
    cover.layer().setBorderColor(Some(&edge));
    cover.layer().setBorderWidth(0.5);
    let open = button(
        rect(0.0, 0.0, width - reserved, RAIL_HEIGHT),
        open_cover_action(book, &cover),
        mtm,
    );
    open.addSubview(&cover);
    press_feedback(&open, &cover);

    let byline = book.author.as_deref().unwrap_or("");
    let progress = if book.finished_at.is_some() {
        tr("Book · Finished")
    } else {
        tr_numbers(
            "Book · {0}%",
            &[(100.0 * book.progress).clamp(0.0, 100.0).round() as usize],
        )
    };
    // 三行字都是 13pt：书名半粗、最多两行、行距 15pt，作者和进度各隔 19pt。字是白色的三档透明度。
    let text_x = 59.0;
    let text_width = width - text_x - 50.0;
    let lines = NSMutableParagraphStyle::new();
    lines.setMinimumLineHeight(15.0);
    lines.setMaximumLineHeight(15.0);
    let title_text = styled(
        &book.title,
        &UIFont::systemFontOfSize_weight(13.0, unsafe { UIFontWeightSemibold }),
        &UIColor::colorWithWhite_alpha(1.0, 1.0),
    );
    // SAFETY: 段落属性的值是 NSParagraphStyle。
    unsafe {
        title_text.addAttribute_value_range(
            NSParagraphStyleAttributeName,
            &lines,
            NSRange::new(0, title_text.length()),
        );
    }
    let title = UILabel::new(mtm);
    title.setAttributedText(Some(&title_text));
    title.setNumberOfLines(2);
    title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    let title_height = title
        .sizeThatFits(CGSize::new(text_width, f64::MAX))
        .height
        .ceil()
        .clamp(15.0, 30.0);
    let rows = if byline.is_empty() { 1.0 } else { 2.0 };
    let top = (RAIL_HEIGHT - (title_height + rows * 19.0)) / 2.0 + 1.0;
    place(&open, &title, rect(text_x, top, text_width, title_height));
    let mut y = top + title_height + 3.0;
    if !byline.is_empty() {
        let author = label(
            byline,
            13.0,
            unsafe { UIFontWeightRegular },
            &UIColor::colorWithWhite_alpha(1.0, 0.75),
            mtm,
        );
        place(&open, &author, rect(text_x, y, text_width, 17.0));
        y += 19.0;
    }
    let kind = label(
        &progress,
        13.0,
        unsafe { UIFontWeightRegular },
        &UIColor::colorWithWhite_alpha(1.0, 0.6),
        mtm,
    );
    place(&open, &kind, rect(text_x, y, text_width, 17.0));
    let description = if byline.is_empty() {
        localized_fields("{0}, {1}", &[&book.title, &progress])
    } else {
        localized_fields("{0}, {1}, {2}", &[&book.title, byline, &progress])
    };
    accessible(&open, &description);
    card.addSubview(&open);

    let Some((shelf, in_continue)) = menu_source else {
        return (card, cover);
    };
    let menu = book_menu(book, shelf, None, in_continue, mtm);
    open.setContextMenuInteractionEnabled(true);
    open.setMenu(Some(&menu));
    open.setShowsMenuAsPrimaryAction(false);
    let more = UIButton::buttonWithType(UIButtonType::System, mtm);
    more.setImage_forState(symbol("ellipsis", 15.0).as_deref(), UIControlState::Normal);
    unsafe { more.setTintColor(Some(&UIColor::colorWithWhite_alpha(1.0, 0.85))) };
    more.setMenu(Some(&menu));
    more.setShowsMenuAsPrimaryAction(true);
    accessible(&more, &localized_fields("More for {0}", &[&book.title]));
    place(
        &card,
        &more,
        rect(width - 46.0, (RAIL_HEIGHT - 48.0) / 2.0, 44.0, 48.0),
    );
    (card, cover)
}

fn show_previous(books: &[Book], mtm: MainThreadMarker) {
    let Some(top) = top_controller() else { return };
    let sheet = UIViewController::new(mtm);
    sheet.setTitle(Some(&NSString::from_str(&tr("Previous"))));
    let Some(root) = sheet.view() else { return };
    root.setBackgroundColor(Some(&UIColor::systemBackgroundColor()));
    let scroll = UIScrollView::new(mtm);
    scroll.setFrame(root.bounds());
    scroll.setAutoresizingMask(
        UIViewAutoresizing::FlexibleHeight | UIViewAutoresizing::FlexibleWidth,
    );
    root.addSubview(&scroll);
    let width = top.view().map_or(390.0, |view| view.bounds().size.width);
    for (index, book) in books.iter().enumerate() {
        let (card, _) = book_card(
            book,
            None,
            rect(
                INSET,
                12.0 + index as f64 * 92.0,
                width - 2.0 * INSET,
                RAIL_HEIGHT,
            ),
            mtm,
        );
        scroll.addSubview(&card);
    }
    scroll.setContentSize(CGSize::new(width, books.len() as f64 * 92.0 + 20.0));
    let weak = Weak::from_retained(&sheet);
    let close = action(
        move || {
            if let Some(sheet) = weak.load() {
                sheet.dismissViewControllerAnimated_completion(true, None);
            }
        },
        mtm,
    );
    let close = UIBarButtonItem::initWithBarButtonSystemItem_primaryAction(
        UIBarButtonItem::alloc(mtm),
        UIBarButtonSystemItem::Close,
        Some(&close),
    );
    sheet.navigationItem().setRightBarButtonItem(Some(&close));
    let nav = navigation(&sheet, mtm);
    nav.setModalPresentationStyle(UIModalPresentationStyle::PageSheet);
    top.presentViewController_animated_completion(&nav, true, None);
}

fn streak_record(record: usize) -> String {
    let key = if record == 1 {
        "Your record is {0} day."
    } else {
        "Your record is {0} days."
    };
    tr_numbers(key, &[record])
}

fn show_streak(goals: &ReadingGoals) {
    let key = if goals.streak == 1 {
        "Current streak: {0} day"
    } else {
        "Current streak: {0} days"
    };
    let streak = tr_numbers(key, &[goals.streak]);
    let record = streak_record(goals.record);
    crate::tabs::alert(&tr("Reading Streak"), &format!("{streak}\n{record}"));
}

#[derive(Clone, Copy)]
enum GoalField {
    Daily,
    Yearly,
    Coaching,
}

impl GoalField {
    fn title(self) -> &'static str {
        match self {
            Self::Daily => "Daily Reading Goal",
            Self::Yearly => "Books Read This Year",
            Self::Coaching => "Coaching",
        }
    }
}

define_class!(
    #[unsafe(super(objc2::runtime::NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LectioGoalPicker"]
    #[ivars = GoalField]
    struct GoalPicker;

    unsafe impl NSObjectProtocol for GoalPicker {}

    unsafe impl UIPickerViewDataSource for GoalPicker {
        #[unsafe(method(numberOfComponentsInPickerView:))]
        fn components(&self, _picker: &UIPickerView) -> isize {
            if matches!(self.ivars(), GoalField::Coaching) {
                2
            } else {
                1
            }
        }

        #[unsafe(method(pickerView:numberOfRowsInComponent:))]
        fn rows(&self, _picker: &UIPickerView, component: isize) -> isize {
            match self.ivars() {
                GoalField::Daily => 1440,
                GoalField::Yearly => 365,
                GoalField::Coaching if component == 0 => 25,
                GoalField::Coaching => 60,
            }
        }
    }

    unsafe impl UIPickerViewDelegate for GoalPicker {
        #[unsafe(method_id(pickerView:titleForRow:forComponent:))]
        fn row(
            &self,
            _picker: &UIPickerView,
            row: isize,
            component: isize,
        ) -> Option<Retained<NSString>> {
            let value = row as usize + 1;
            let text = match self.ivars() {
                GoalField::Daily => tr_numbers(
                    if value == 1 {
                        "{0} minute per day"
                    } else {
                        "{0} minutes per day"
                    },
                    &[value],
                ),
                GoalField::Yearly => tr_numbers(
                    if value == 1 {
                        "{0} book per year"
                    } else {
                        "{0} books per year"
                    },
                    &[value],
                ),
                GoalField::Coaching if component == 1 => coaching_time_component(row, "mm"),
                GoalField::Coaching if row == 0 => tr("Off"),
                GoalField::Coaching => coaching_time_component((row - 1) * 60, "HH"),
            };
            Some(NSString::from_str(&text))
        }
    }
);

fn coaching_time_component(minutes: isize, format: &str) -> String {
    let formatter: Retained<AnyObject> = unsafe { msg_send![class!(NSDateFormatter), new] };
    let date = NSDate::dateWithTimeIntervalSince1970((minutes * 60) as f64);
    let zone: Retained<AnyObject> =
        unsafe { msg_send![class!(NSTimeZone), timeZoneForSecondsFromGMT: 0_isize] };
    let format = NSString::from_str(format);
    unsafe {
        let _: () = msg_send![&*formatter, setTimeZone: &*zone];
        let _: () = msg_send![&*formatter, setLocalizedDateFormatFromTemplate: &*format];
        let text: Retained<NSString> = msg_send![&*formatter, stringFromDate: &*date];
        text.to_string()
    }
}

fn show_picker(settings: ReadingGoalSettings, field: GoalField, mtm: MainThreadMarker) {
    let Some(top) = top_controller() else { return };
    let width = top.view().map_or(390.0, |view| view.bounds().size.width);
    let allocated = GoalPicker::alloc(mtm).set_ivars(field);
    let source: Retained<GoalPicker> = unsafe { msg_send![super(allocated), init] };
    let sheet = UIViewController::new(mtm);
    let Some(root) = sheet.view() else { return };
    root.setBackgroundColor(Some(&UIColor::systemBackgroundColor()));
    let title = serif(&tr(field.title()), 24.0, unsafe { UIFontWeightBold }, mtm);
    title.setTextAlignment(NSTextAlignment::Center);
    place(&root, &title, rect(INSET, 28.0, width - 2.0 * INSET, 38.0));
    let picker = UIPickerView::initWithFrame(
        UIPickerView::alloc(mtm),
        rect(INSET, 91.0, width - 2.0 * INSET, 159.0),
    );
    picker.setDataSource(Some(ProtocolObject::from_ref(&*source)));
    picker.setDelegate(Some(ProtocolObject::from_ref(&*source)));
    match field {
        GoalField::Daily => {
            picker.selectRow_inComponent_animated(settings.daily_minutes as isize - 1, 0, false)
        }
        GoalField::Yearly => {
            picker.selectRow_inComponent_animated(settings.yearly_books as isize - 1, 0, false)
        }
        GoalField::Coaching => {
            let (hour, minute) = settings.coaching_time.unwrap_or_else(|| {
                let local = local_calendar(unix_now());
                (local.tm_hour as u8, local.tm_min as u8)
            });
            picker.selectRow_inComponent_animated(isize::from(hour) + 1, 0, false);
            picker.selectRow_inComponent_animated(isize::from(minute), 1, false);
        }
    }
    root.addSubview(&picker);

    let weak = Weak::from_retained(&sheet);
    let (fill, ink) = goal_colors();
    let done = text_button(
        &tr(if matches!(field, GoalField::Coaching) {
            "Done"
        } else {
            "Adjust Goal"
        }),
        &ink,
        move || {
            let _keep_delegate_alive = &source;
            let row = picker.selectedRowInComponent(0);
            let mut settings = settings;
            match field {
                GoalField::Daily => settings.daily_minutes = (row + 1) as u16,
                GoalField::Yearly => settings.yearly_books = (row + 1) as u16,
                GoalField::Coaching => {
                    settings.coaching_time = (row > 0)
                        .then(|| ((row - 1) as u8, picker.selectedRowInComponent(1) as u8));
                }
            }
            let saved = move || {
                if matches!(field, GoalField::Coaching) && settings.coaching_time.is_some() {
                    authorize_coaching(settings);
                } else {
                    emit(ShellEvent::SetReadingGoals(settings));
                }
            };
            if let Some(sheet) = weak.load() {
                let completion = RcBlock::new(saved);
                sheet.dismissViewControllerAnimated_completion(true, Some(&completion));
            }
        },
        mtm,
    );
    done.setBackgroundColor(Some(&fill));
    done.layer().setCornerRadius(13.0);
    place(&root, &done, rect(INSET, 268.0, width - 2.0 * INSET, 46.0));
    sheet.setModalPresentationStyle(UIModalPresentationStyle::PageSheet);
    if let Some(presentation) = sheet.sheetPresentationController() {
        presentation.setDetents(&NSArray::from_retained_slice(&[
            UISheetPresentationControllerDetent::mediumDetent(mtm),
        ]));
        presentation.setPrefersGrabberVisible(true);
    }
    top.presentViewController_animated_completion(&sheet, true, None);
}

fn authorize_coaching(settings: ReadingGoalSettings) {
    let center = UNUserNotificationCenter::currentNotificationCenter();
    let authorized = RcBlock::new(move |granted: objc2::runtime::Bool, _: *mut NSError| {
        let main = RcBlock::new(move || {
            if granted.as_bool() {
                emit(ShellEvent::SetReadingGoals(settings));
                return;
            }
            let (Some(mtm), Some(top)) = (MainThreadMarker::new(), top_controller()) else {
                return;
            };
            let alert = UIAlertController::alertControllerWithTitle_message_preferredStyle(
                Some(&NSString::from_str(&tr("Coaching"))),
                Some(&NSString::from_str(&tr(
                    "Allow notifications in Settings to receive reading reminders.",
                ))),
                UIAlertControllerStyle::Alert,
                mtm,
            );
            let handler = RcBlock::new(move |_: NonNull<UIAlertAction>| {
                if let Some(url) =
                    NSURL::URLWithString(unsafe { UIApplicationOpenSettingsURLString })
                {
                    unsafe {
                        UIApplication::sharedApplication(mtm).openURL_options_completionHandler(
                            &url,
                            &objc2_foundation::NSDictionary::new(),
                            None,
                        )
                    };
                }
            });
            alert.addAction(&UIAlertAction::actionWithTitle_style_handler(
                Some(&NSString::from_str(&tr("Open Settings"))),
                UIAlertActionStyle::Default,
                Some(&handler),
                mtm,
            ));
            alert.addAction(&UIAlertAction::actionWithTitle_style_handler(
                Some(&NSString::from_str(&tr("Cancel"))),
                UIAlertActionStyle::Cancel,
                None,
                mtm,
            ));
            top.presentViewController_animated_completion(&alert, true, None);
        });
        unsafe { NSOperationQueue::mainQueue().addOperationWithBlock(&main) };
    });
    center.requestAuthorizationWithOptions_completionHandler(
        UNAuthorizationOptions::Alert | UNAuthorizationOptions::Sound,
        &authorized,
    );
}

pub(crate) fn schedule_coaching(goals: &ReadingGoals) {
    let title = tr("Reading Goals");
    let daily = goals.settings.coaching_time.map(|(hour, minute)| {
        let body = tr("Make time for your daily reading goal.");
        (hour, minute, body)
    });
    let streak = goals.settings.coaching_time.and_then(|(hour, minute)| {
        let now = unix_now();
        let target = i64::from(goals.settings.daily_minutes) * 60;
        let mut date = local_calendar(now);
        let completed_today = goals.week_seconds[goals.weekday] >= target;
        date.tm_mday += i32::from(completed_today);
        date.tm_hour = i32::from((hour + 23) % 24);
        date.tm_min = i32::from(minute);
        date.tm_sec = 0;
        date.tm_isdst = -1;
        let reminder = unsafe { libc::mktime(&mut date) };
        if goals.streak == 0 || reminder <= now {
            return None;
        }
        let body = tr_numbers("Keep your {0}-day reading streak going.", &[goals.streak]);
        let day = (
            date.tm_year as isize + 1900,
            date.tm_mon as isize + 1,
            date.tm_mday as isize,
            date.tm_hour as isize,
            date.tm_min as isize,
        );
        Some((day, body))
    });
    // 移除待发通知是同步 XPC。模拟器刚开机时通知服务还没起来，放在主线程上会卡住第一帧几十秒，
    // 画面一直是黑的。通知中心可以在任何线程调用；串行队列保证先后两次安排不会乱序。
    static QUEUE: OnceLock<DispatchRetained<DispatchQueue>> = OnceLock::new();
    let queue = QUEUE.get_or_init(|| DispatchQueue::new("com.gokwok.lectio.coaching", None));
    queue.exec_async(move || {
        let center = UNUserNotificationCenter::currentNotificationCenter();
        let daily_id = NSString::from_str("reading-goal");
        let streak_id = NSString::from_str("reading-streak");
        let schedule = |id: &NSString, body: &str, date: &NSDateComponents, repeats| {
            let trigger = UNCalendarNotificationTrigger::triggerWithDateMatchingComponents_repeats(
                date, repeats,
            );
            let content = UNMutableNotificationContent::new();
            content.setTitle(&NSString::from_str(&title));
            content.setBody(&NSString::from_str(body));
            content.setSound(Some(&UNNotificationSound::defaultSound()));
            let request = UNNotificationRequest::requestWithIdentifier_content_trigger(
                id,
                &content,
                Some(&trigger),
            );
            let completion = RcBlock::new(move |error: *mut NSError| {
                if let Some(error) = unsafe { error.as_ref() } {
                    eprintln!("lectio: {error:?}");
                }
            });
            center.addNotificationRequest_withCompletionHandler(&request, Some(&completion));
        };
        let Some((hour, minute, body)) = daily else {
            center.removePendingNotificationRequestsWithIdentifiers(&NSArray::from_retained_slice(
                &[daily_id, streak_id],
            ));
            return;
        };
        let daily_time = NSDateComponents::new();
        daily_time.setHour(hour.into());
        daily_time.setMinute(minute.into());
        daily_time.setSecond(0);
        schedule(&daily_id, &body, &daily_time, true);

        let Some(((year, month, day, hour, minute), body)) = streak else {
            center.removePendingNotificationRequestsWithIdentifiers(&NSArray::from_retained_slice(
                &[streak_id],
            ));
            return;
        };
        let date_time = NSDateComponents::new();
        date_time.setYear(year);
        date_time.setMonth(month);
        date_time.setDay(day);
        date_time.setHour(hour);
        date_time.setMinute(minute);
        date_time.setSecond(0);
        schedule(&streak_id, &body, &date_time, false);
    });
}
