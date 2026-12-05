use std::cell::{Cell, RefCell};
use std::f64::consts::{PI, TAU};
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use lectio_core::library::{Book, ReadingGoalSettings, ReadingGoals};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGBitmapContextCreate, CGColorSpace, CGContext, CGInterpolationQuality};
use objc2_foundation::{
    NSArray, NSDateComponents, NSError, NSNumber, NSOperationQueue, NSString, NSURL,
};
use objc2_quartz_core::{CABasicAnimation, CAMediaTiming, CAShapeLayer, kCALineCapRound};
use objc2_ui_kit::{
    NSLineBreakMode, NSObjectUIAccessibility, NSTextAlignment,
    UIAccessibilityIsReduceMotionEnabled, UIAlertAction, UIAlertActionStyle, UIAlertController,
    UIAlertControllerStyle, UIApplication, UIApplicationOpenSettingsURLString, UIBarButtonItem,
    UIBarButtonSystemItem, UIBezierPath, UIButton, UIButtonType, UIColor, UIControlEvents,
    UIControlState, UIFontWeightBold, UIFontWeightMedium, UIFontWeightRegular,
    UIFontWeightSemibold, UIImageView, UILabel, UILayoutPriorityFittingSizeLevel,
    UILayoutPriorityRequired, UIModalPresentationStyle, UIPickerView, UIPickerViewDataSource,
    UIPickerViewDelegate, UIScrollView, UIScrollViewContentInsetAdjustmentBehavior,
    UIScrollViewDelegate, UISheetPresentationControllerDetent, UIStackView, UIView,
    UIViewAutoresizing, UIViewController,
};
use objc2_user_notifications::{
    UNAuthorizationOptions, UNCalendarNotificationTrigger, UNMutableNotificationContent,
    UNNotificationRequest, UNNotificationSound, UNUserNotificationCenter,
};

use crate::native::{action, label, serif_font, symbol};
use crate::reader::unix_now;
use crate::shelf::{book_menu, cover_image, cover_view};
use crate::shell::{Shelf, ShellEvent, local_calendar};
use crate::store::Store;
use crate::tabs::{collapse_inline_title, emit, navigation, open_book_from_cover, top_controller};

const INSET: f64 = 28.0;
const RAIL_HEIGHT: f64 = 92.0;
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
    rails: RefCell<Vec<Retained<UIScrollView>>>,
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
        badge.setFrame(rect(0.0, 0.0, 44.0, 44.0));
        let accent = UIColor::systemBlueColor();
        let ring = UIBezierPath::bezierPathWithArcCenter_radius_startAngle_endAngle_clockwise(
            CGPoint::new(22.0, 21.0),
            17.0,
            PI * 0.80,
            PI * 2.20,
            true,
        )
        .CGPath();
        add_arc(&badge, &ring, 3.0, &UIColor::systemFillColor(), 1.0);
        let progress = add_arc(&badge, &ring, 3.0, &accent, 0.0);
        let minutes = label("0", 14.0, unsafe { UIFontWeightBold }, &accent, mtm);
        minutes.setTextAlignment(NSTextAlignment::Center);
        place(&badge, &minutes, rect(0.0, 7.0, 44.0, 20.0));
        let goal = label(
            "",
            9.0,
            unsafe { UIFontWeightSemibold },
            &UIColor::labelColor(),
            mtm,
        );
        goal.setTextAlignment(NSTextAlignment::Center);
        place(&badge, &goal, rect(0.0, 23.0, 44.0, 13.0));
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
        account.setAccessibilityLabel(Some(&NSString::from_str("Account")), mtm);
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
            &format!(
                "Reading Goals, {} of {} minutes",
                today / 60,
                settings.daily_minutes
            ),
        );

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
                let previous =
                    text_button("Previous  ›", &ink, move || show_previous(&books, mtm), mtm);
                previous.setContentHorizontalAlignment(
                    objc2_ui_kit::UIControlContentHorizontalAlignment::Left,
                );
                if let Some(label) = previous.titleLabel() {
                    unsafe { label.setFont(Some(&serif_font(24.0, bold))) };
                }
                place(scroll, &previous, rect(INSET, y, inner, 36.0));
            } else {
                let title = serif(heading, 24.0, bold, mtm);
                place(scroll, &title, rect(INSET, y, inner, 36.0));
            }
            let rail = horizontal(rect(0.0, y + 43.0, width, RAIL_HEIGHT), mtm);
            let card_width = (width * 0.67).clamp(220.0, 310.0);
            for (index, book) in books.iter().enumerate() {
                let x = INSET + index as f64 * (card_width + RAIL_GAP);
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
            }
            let rail_width = 2.0 * INSET + books.len() as f64 * (card_width + RAIL_GAP) - RAIL_GAP;
            rail.setContentSize(CGSize::new(rail_width, RAIL_HEIGHT));
            if let Some(old) = old_rails.get(index) {
                rail.setContentOffset(CGPoint::new(
                    old.contentOffset()
                        .x
                        .clamp(0.0, (rail_width - width).max(0.0)),
                    0.0,
                ));
            }
            scroll.addSubview(&rail);
            state.rails.borrow_mut().push(rail);
            y += 169.0;
        }

        let goals_y = y;
        let title = serif("Reading Goals", 26.0, bold, mtm);
        place(scroll, &title, rect(INSET, y, inner, 36.0));
        let intro = label(
            "Read every day, see your stats soar, and finish more books.",
            16.0,
            regular,
            &secondary,
            mtm,
        );
        intro.setNumberOfLines(2);
        place(scroll, &intro, rect(INSET, y + 37.0, inner, 44.0));
        y += 102.0;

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
        accessible(
            &timer,
            &format!(
                "Today’s Reading, {} minutes {} seconds, {}-minute goal",
                today / 60,
                today % 60,
                settings.daily_minutes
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
        let caption = serif("Today’s Reading", 20.0, semibold, mtm);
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
        let detail = label(
            &format!("of your {}-minute goal  ›", settings.daily_minutes),
            16.0,
            semibold,
            &accent,
            mtm,
        );
        detail.setTextAlignment(center);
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
            let title = label("Keep Reading", 16.0, bold, &reverse, mtm);
            title.setTextAlignment(center);
            place(&keep, &title, rect(0.0, 5.0, inner - 40.0, 22.0));
            let name = label(&book.title, 12.0, medium(), &reverse, mtm);
            name.setTextAlignment(center);
            place(&keep, &name, rect(9.0, 26.0, inner - 58.0, 18.0));
            accessible(&keep, &format!("Keep Reading, {}", book.title));
            panel.addSubview(&keep);
        }
        y += panel_height + 28.0;

        let names = [
            "Sunday",
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
        ];
        let spacing = (inner - 38.0) / 6.0;
        for (index, name) in names.iter().enumerate() {
            let seconds = goals.week_seconds[index];
            let complete = seconds >= target;
            let today = index == goals.weekday;
            let fill = if complete {
                accent.clone()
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
            let text_color = if complete {
                UIColor::whiteColor()
            } else {
                ink.clone()
            };
            let letter = label(&name[..1], 15.0, semibold, &text_color, mtm);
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
            accessible(
                &dot,
                &format!(
                    "{name}, {} minutes{}",
                    seconds / 60,
                    if complete { ", goal reached" } else { "" }
                ),
            );
        }
        let streak_text = if today < target && goals.streak <= 1 {
            "Start a new streak".to_string()
        } else {
            format!("{}-day streak", goals.streak)
        };
        let record = format!(
            "Your record is {} {}.",
            goals.record,
            if goals.record == 1 { "day" } else { "days" }
        );
        let stats = goals.clone();
        let streak = text_button(
            &format!("{streak_text}  ›"),
            &ink,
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
            let heading = serif("Coaching", 19.0, bold, mtm);
            place(&coaching, &heading, rect(59.0, 12.0, inner - 119.0, 26.0));
            let detail = label(
                "Get reminders about your daily progress and streaks.",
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
            accessible(&dismiss, "Dismiss Coaching");
            coaching.addSubview(&dismiss);
            let title = if settings.coaching_time.is_some() {
                "Coaching Settings"
            } else {
                "Turn On in Settings"
            };
            let configure = text_button(
                title,
                &accent,
                move || show_picker(settings, GoalField::Coaching, mtm),
                mtm,
            );
            configure.layer().setCornerRadius(11.0);
            configure.setBackgroundColor(Some(&UIColor::tertiarySystemFillColor()));
            place(&coaching, &configure, rect(13.0, 82.0, inner - 26.0, 36.0));
            y += 158.0;
        }

        let title = serif("Books Read This Year", 23.0, bold, mtm);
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
                accessible(&slot, &format!("{}, finished", book.title));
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
                unsafe { number.setTextColor(Some(&UIColor::tertiaryLabelColor())) };
                number.setTextAlignment(center);
                place(&slot, &number, rect(0.0, 0.0, book_width, book_height));
                accessible(&slot, &format!("Book {}, adjust yearly goal", index + 1));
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
            0 => "You reached your goal!".to_string(),
            1 => "1 more book to reach your goal".to_string(),
            _ => format!("{remaining} more books to reach your goal"),
        };
        let count = text_button(
            &format!("{progress}  ›"),
            &ink,
            move || show_picker(settings, GoalField::Yearly, mtm),
            mtm,
        );
        place(scroll, &count, rect(INSET, y, inner, 40.0));
        let encouragement = label("Keep reading!", 15.0, regular, &secondary, mtm);
        encouragement.setTextAlignment(center);
        if remaining > 0 {
            place(scroll, &encouragement, rect(INSET, y + 33.0, inner, 21.0));
        }
        if settings.coaching_dismissed {
            let coaching = text_button(
                "Coaching Settings",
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
    let stroke = unsafe { color.CGColor() };
    arc.setStrokeColor(Some(&stroke));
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
    let card = rounded(frame, 15.0, &UIColor::secondarySystemBackgroundColor(), mtm);
    if let Some(image) = book.cover.as_ref().and_then(cover_image)
        && let Some(cg) = unsafe { image.CGImage() }
    {
        let mut rgba = [0_u8; 4];
        // The context is dropped before reading the one-pixel buffer it borrows.
        let context = unsafe {
            CGBitmapContextCreate(
                rgba.as_mut_ptr().cast(),
                1,
                1,
                8,
                4,
                CGColorSpace::new_device_rgb().as_deref(),
                1,
            )
        };
        if let Some(context) = context {
            CGContext::set_interpolation_quality(Some(&context), CGInterpolationQuality::High);
            CGContext::draw_image(Some(&context), rect(0.0, 0.0, 1.0, 1.0), Some(&cg));
            drop(context);
            let [red, green, blue, _] = rgba.map(|value| f64::from(value) / 255.0);
            let tint = UIColor::colorWithRed_green_blue_alpha(red, green, blue, 0.20);
            card.setBackgroundColor(Some(&tint));
        }
    }
    let width = frame.size.width;
    let reserved = if menu_source.is_some() { 43.0 } else { 0.0 };
    let cover = cover_view(book, rect(11.0, 11.0, 47.0, 70.0), mtm);
    center_cover(&cover, 47.0);
    cover.setUserInteractionEnabled(false);
    let open = button(
        rect(0.0, 0.0, width - reserved, RAIL_HEIGHT),
        open_cover_action(book, &cover),
        mtm,
    );
    open.addSubview(&cover);

    let byline = book.author.as_deref().unwrap_or("");
    let progress = if book.finished_at.is_some() {
        "Book · Finished".to_string()
    } else {
        format!("Book · {:.0}%", (100.0 * book.progress).clamp(0.0, 100.0))
    };
    let title = label(
        &book.title,
        15.0,
        unsafe { UIFontWeightSemibold },
        &UIColor::labelColor(),
        mtm,
    );
    title.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    place(
        &open,
        &title,
        rect(
            69.0,
            if byline.is_empty() { 23.0 } else { 15.0 },
            width - 115.0,
            20.0,
        ),
    );
    if !byline.is_empty() {
        let author = label(byline, 13.0, medium(), &UIColor::secondaryLabelColor(), mtm);
        place(&open, &author, rect(69.0, 36.0, width - 115.0, 18.0));
    }
    let kind = label(
        &progress,
        12.0,
        unsafe { UIFontWeightRegular },
        &UIColor::secondaryLabelColor(),
        mtm,
    );
    place(&open, &kind, rect(69.0, 57.0, width - 115.0, 18.0));
    accessible(&open, &format!("{}, {byline}, {progress}", book.title));
    card.addSubview(&open);

    let Some((shelf, in_continue)) = menu_source else {
        return (card, cover);
    };
    let menu = book_menu(book, shelf, None, in_continue, mtm);
    open.setContextMenuInteractionEnabled(true);
    open.setMenu(Some(&menu));
    open.setShowsMenuAsPrimaryAction(false);
    let more = UIButton::buttonWithType(UIButtonType::System, mtm);
    more.setImage_forState(symbol("ellipsis", 17.0).as_deref(), UIControlState::Normal);
    unsafe { more.setTintColor(Some(&UIColor::labelColor())) };
    more.setMenu(Some(&menu));
    more.setShowsMenuAsPrimaryAction(true);
    accessible(&more, &format!("More for {}", book.title));
    place(&card, &more, rect(width - 46.0, 22.0, 44.0, 48.0));
    (card, cover)
}

fn show_previous(books: &[Book], mtm: MainThreadMarker) {
    let Some(top) = top_controller() else { return };
    let sheet = UIViewController::new(mtm);
    sheet.setTitle(Some(&NSString::from_str("Previous")));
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
                12.0 + index as f64 * 104.0,
                width - 2.0 * INSET,
                RAIL_HEIGHT,
            ),
            mtm,
        );
        scroll.addSubview(&card);
    }
    scroll.setContentSize(CGSize::new(width, books.len() as f64 * 104.0 + 20.0));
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

fn show_streak(goals: &ReadingGoals) {
    let days = if goals.streak == 1 { "day" } else { "days" };
    crate::tabs::alert(
        "Reading Streak",
        &format!(
            "Current streak: {} {days}\nYour record is {} {}.",
            goals.streak,
            goals.record,
            if goals.record == 1 { "day" } else { "days" }
        ),
    );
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
            let value = row + 1;
            let text = match self.ivars() {
                GoalField::Daily => format!(
                    "{value} {} per day",
                    if value == 1 { "minute" } else { "minutes" }
                ),
                GoalField::Yearly => format!(
                    "{value} {} per year",
                    if value == 1 { "book" } else { "books" }
                ),
                GoalField::Coaching if component == 1 => format!("{row:02}"),
                GoalField::Coaching if row == 0 => "Off".to_string(),
                GoalField::Coaching => format!("{:02}:", row - 1),
            };
            Some(NSString::from_str(&text))
        }
    }
);

fn show_picker(settings: ReadingGoalSettings, field: GoalField, mtm: MainThreadMarker) {
    let Some(top) = top_controller() else { return };
    let width = top.view().map_or(390.0, |view| view.bounds().size.width);
    let allocated = GoalPicker::alloc(mtm).set_ivars(field);
    let source: Retained<GoalPicker> = unsafe { msg_send![super(allocated), init] };
    let sheet = UIViewController::new(mtm);
    let Some(root) = sheet.view() else { return };
    root.setBackgroundColor(Some(&UIColor::systemBackgroundColor()));
    let title = serif(field.title(), 24.0, unsafe { UIFontWeightBold }, mtm);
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
    let done = text_button(
        if matches!(field, GoalField::Coaching) {
            "Done"
        } else {
            "Adjust Goal"
        },
        &UIColor::whiteColor(),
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
    done.setBackgroundColor(Some(&UIColor::systemBlueColor()));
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
                Some(&NSString::from_str("Coaching")),
                Some(&NSString::from_str(
                    "Allow notifications in Settings to receive reading reminders.",
                )),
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
                Some(&NSString::from_str("Open Settings")),
                UIAlertActionStyle::Default,
                Some(&handler),
                mtm,
            ));
            alert.addAction(&UIAlertAction::actionWithTitle_style_handler(
                Some(&NSString::from_str("Cancel")),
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
    let center = UNUserNotificationCenter::currentNotificationCenter();
    let daily = NSString::from_str("reading-goal");
    let streak = NSString::from_str("reading-streak");
    let Some((hour, minute)) = goals.settings.coaching_time else {
        center.removePendingNotificationRequestsWithIdentifiers(&NSArray::from_retained_slice(&[
            daily, streak,
        ]));
        return;
    };
    let schedule = |id: &NSString, body: &str, date: &NSDateComponents, repeats| {
        let trigger =
            UNCalendarNotificationTrigger::triggerWithDateMatchingComponents_repeats(date, repeats);
        let content = UNMutableNotificationContent::new();
        content.setTitle(&NSString::from_str("Reading Goals"));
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
    let daily_time = NSDateComponents::new();
    daily_time.setHour(hour.into());
    daily_time.setMinute(minute.into());
    daily_time.setSecond(0);
    schedule(
        &daily,
        "Make time for your daily reading goal.",
        &daily_time,
        true,
    );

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
        center.removePendingNotificationRequestsWithIdentifiers(&NSArray::from_retained_slice(&[
            streak,
        ]));
        return;
    }
    let date_time = NSDateComponents::new();
    date_time.setYear(date.tm_year as isize + 1900);
    date_time.setMonth(date.tm_mon as isize + 1);
    date_time.setDay(date.tm_mday as isize);
    date_time.setHour(date.tm_hour as isize);
    date_time.setMinute(date.tm_min as isize);
    date_time.setSecond(0);
    schedule(
        &streak,
        &format!("Keep your {}-day reading streak going.", goals.streak),
        &date_time,
        false,
    );
}
