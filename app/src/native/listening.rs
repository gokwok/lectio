use std::cell::{Cell, RefCell};
use std::rc::Rc;

use block2::RcBlock;
use lectio_core::dubbing::Failure;
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::NSString;
use objc2_ui_kit::{
    NSObjectUIAccessibility, UIAccessibilityIsReduceMotionEnabled, UIActivityIndicatorView,
    UIActivityIndicatorViewStyle, UIButton, UIButtonConfiguration, UIColor, UICornerConfiguration,
    UIFontWeightMedium, UIGlassEffect, UIGlassEffectStyle, UILabel, UIView, UIViewAnimationOptions,
    UIVisualEffectView,
};

use super::{Event, action, capsule, emit, label, overlay_view, symbol};
use crate::localization::tr;

#[derive(Clone, Copy, Debug)]
pub(crate) enum Command {
    Open,
    Play,
    Pause,
    Stop,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Status {
    Preparing,
    Playing,
    Paused,
    Buffering,
    Setup,
    InvalidKey,
    NetworkError,
    Busy,
    AlignmentError,
    PlaybackError,
}

impl Status {
    pub(crate) fn from_failure(error: &Failure) -> Self {
        match error {
            Failure::InvalidKey => Self::InvalidKey,
            Failure::Busy => Self::Busy,
            Failure::Unreachable => Self::NetworkError,
            Failure::Malformed => Self::AlignmentError,
            Failure::Rejected(_) => Self::PlaybackError,
        }
    }

    fn content(
        self,
    ) -> (
        Option<&'static str>,
        Command,
        Option<&'static str>,
        &'static str,
    ) {
        match self {
            Self::Preparing => (
                Some("Preparing audio…"),
                Command::Pause,
                None,
                "Pause Listening",
            ),
            Self::Buffering => (Some("Buffering…"), Command::Pause, None, "Pause Listening"),
            Self::Playing => (None, Command::Pause, Some("pause.fill"), "Pause Listening"),
            Self::Paused => (None, Command::Play, Some("play.fill"), "Continue Listening"),
            Self::Setup | Self::InvalidKey => (
                Some("Set Up Voice"),
                Command::Settings,
                Some("gearshape"),
                "Set Up Voice",
            ),
            Self::NetworkError => (
                Some("Connection Lost"),
                Command::Play,
                Some("arrow.clockwise"),
                "Retry Listening",
            ),
            Self::Busy => (
                Some("Voice Service Busy"),
                Command::Play,
                Some("arrow.clockwise"),
                "Retry Listening",
            ),
            Self::AlignmentError => (
                Some("Couldn’t Sync Audio"),
                Command::Play,
                Some("arrow.clockwise"),
                "Retry Listening",
            ),
            Self::PlaybackError => (
                Some("Couldn’t Play Audio"),
                Command::Play,
                Some("arrow.clockwise"),
                "Retry Listening",
            ),
        }
    }
}

struct Bar {
    glass: Retained<UIVisualEffectView>,
    status: Retained<UILabel>,
    status_width: f64,
    toggle_background: Retained<UIView>,
    toggle: Retained<UIButton>,
    spinner: Retained<UIActivityIndicatorView>,
    stop: Retained<UIButton>,
    command: Rc<Cell<Command>>,
    shown: Option<Status>,
}

thread_local! {
    static BAR: RefCell<Option<Bar>> = const { RefCell::new(None) };
}

pub(super) const TITLE: &str = "Listen to Book";

pub(crate) fn sync(status: Option<Status>, chrome: bool) {
    let Some(status) = status else {
        close();
        return;
    };
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    BAR.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.is_none() {
            *slot = Bar::new(mtm);
        }
        if let Some(bar) = slot.as_mut() {
            bar.update(status, chrome, mtm);
        }
    });
}

pub(crate) fn close() {
    if let Some(bar) = BAR.with(|slot| slot.borrow_mut().take()) {
        bar.glass.removeFromSuperview();
        bar.toggle_background.removeFromSuperview();
        bar.toggle.removeFromSuperview();
        bar.stop.removeFromSuperview();
    }
}

impl Bar {
    fn new(mtm: MainThreadMarker) -> Option<Self> {
        let overlay = overlay_view()?;
        let glass = UIVisualEffectView::initWithEffect(
            UIVisualEffectView::alloc(mtm),
            Some(&UIGlassEffect::effectWithStyle(
                UIGlassEffectStyle::Regular,
                mtm,
            )),
        );
        glass.setCornerConfiguration(&UICornerConfiguration::capsuleConfiguration());
        glass.setUserInteractionEnabled(false);
        let status = label(
            "",
            13.0,
            unsafe { UIFontWeightMedium },
            &UIColor::secondaryLabelColor(),
            mtm,
        );
        status.setAdjustsFontSizeToFitWidth(true);
        status.setMinimumScaleFactor(0.8);
        let content = glass.contentView();
        content.setClipsToBounds(true);
        content.addSubview(&status);
        let toggle_background = capsule(CGRect::ZERO, mtm);
        toggle_background.setUserInteractionEnabled(false);
        let command = Rc::new(Cell::new(Command::Pause));
        let config = UIButtonConfiguration::plainButtonConfiguration(mtm);
        let toggle = UIButton::buttonWithConfiguration_primaryAction(
            &config,
            Some(&action(
                {
                    let command = command.clone();
                    move || emit(Event::Listening(command.get()))
                },
                mtm,
            )),
        );
        let spinner = UIActivityIndicatorView::initWithActivityIndicatorStyle(
            UIActivityIndicatorView::alloc(mtm),
            UIActivityIndicatorViewStyle::Medium,
        );
        spinner.setHidesWhenStopped(true);
        spinner.setUserInteractionEnabled(false);
        spinner.setIsAccessibilityElement(false, mtm);
        toggle.addSubview(&spinner);
        config.setImage(symbol("xmark", 12.0).as_deref());
        config.setBaseForegroundColor(Some(&UIColor::secondaryLabelColor()));
        let stop = UIButton::buttonWithConfiguration_primaryAction(
            &config,
            Some(&action(|| emit(Event::Listening(Command::Stop)), mtm)),
        );
        stop.setAccessibilityLabel(Some(&NSString::from_str(&tr("End Listening"))), mtm);
        // Keep the controls in the overlay's coordinate space while the glass animates.
        overlay.addSubview(&glass);
        overlay.addSubview(&toggle_background);
        overlay.addSubview(&toggle);
        overlay.addSubview(&stop);
        Some(Self {
            glass,
            status,
            status_width: 0.0,
            toggle_background,
            toggle,
            spinner,
            stop,
            command,
            shown: None,
        })
    }

    fn update(&mut self, status: Status, chrome: bool, mtm: MainThreadMarker) {
        const HEIGHT: f64 = 48.0;
        const CONTROL: f64 = 44.0;
        const GAP: f64 = 8.0;
        const WIDTH: f64 = 2.0 * CONTROL + 3.0 * GAP;
        const STATUS_INSET: f64 = 16.0;
        let Some(overlay) = self.glass.superview() else {
            return;
        };
        let safe = overlay.safeAreaInsets();
        let bounds = overlay.bounds().size;
        let x = ((bounds.width + safe.left - safe.right - WIDTH) / 2.0).round();
        let y = bounds.height - safe.bottom - HEIGHT - if chrome { 66.0 } else { 4.0 };
        let status_changed = self.shown != Some(status);
        let was_shown = self.shown.is_some();
        if status_changed {
            self.shown = Some(status);
            let (text, command, icon, accessibility) = status.content();
            let loading = icon.is_none();
            let text = text.map(|text| NSString::from_str(&tr(text)));
            let detail = text.as_deref().filter(|_| !loading);
            self.status.setText(detail);
            self.status_width = if detail.is_some() {
                self.status
                    .sizeThatFits(CGSize::new(f64::MAX, HEIGHT))
                    .width
                    .ceil()
                    + STATUS_INSET
            } else {
                0.0
            };
            self.command.set(command);
            let config = UIButtonConfiguration::plainButtonConfiguration(mtm);
            config.setImage(icon.and_then(|icon| symbol(icon, 15.0)).as_deref());
            config.setBaseForegroundColor(Some(&UIColor::labelColor()));
            self.toggle.setConfiguration(Some(&config));
            self.toggle
                .setAccessibilityLabel(Some(&NSString::from_str(&tr(accessibility))), mtm);
            self.toggle
                .setAccessibilityValue(text.as_deref().filter(|_| loading), mtm);
            if loading {
                self.spinner.startAnimating();
            } else {
                self.spinner.stopAnimating();
            }
        }
        let extra = self.status_width.min((x - safe.left - 12.0).max(0.0));
        let rect = |x, y, w, h| CGRect::new(CGPoint::new(x, y), CGSize::new(w, h));
        let frame = rect(x - extra, y, WIDTH + extra, HEIGHT);
        let previous = self.glass.frame();
        if !status_changed && previous == frame {
            return;
        }
        let toggle_x = x + GAP;
        let toggle_frame = rect(toggle_x, y + (HEIGHT - CONTROL) / 2.0, CONTROL, CONTROL);
        let controls_moved = self.toggle.frame() != toggle_frame;
        self.toggle.setFrame(toggle_frame);
        self.spinner
            .setCenter(CGPoint::new(CONTROL / 2.0, CONTROL / 2.0));
        self.stop.setFrame(rect(
            toggle_x + CONTROL + GAP,
            toggle_frame.origin.y,
            CONTROL,
            CONTROL,
        ));
        self.toggle_background
            .setFrame(rect(toggle_x + 6.0, y + 8.0, 32.0, 32.0));
        let text_width = (extra - STATUS_INSET).max(0.0);
        self.status.setHidden(text_width == 0.0);
        let text_frame = rect(STATUS_INSET, 0.0, text_width, HEIGHT);
        if was_shown
            && !controls_moved
            && previous != frame
            && !UIAccessibilityIsReduceMotionEnabled()
        {
            // Reveal the text at the left edge without sliding it across the controls.
            self.status.setFrame(rect(
                STATUS_INSET + frame.origin.x - previous.origin.x,
                0.0,
                text_width,
                HEIGHT,
            ));
            let glass = self.glass.clone();
            let status_label = self.status.clone();
            let animation = RcBlock::new(move || {
                glass.setFrame(frame);
                status_label.setFrame(text_frame);
            });
            UIView::animateWithDuration_delay_options_animations_completion(
                0.2,
                0.0,
                UIViewAnimationOptions::BeginFromCurrentState
                    | UIViewAnimationOptions::AllowUserInteraction,
                &animation,
                None,
                mtm,
            );
        } else {
            self.glass.setFrame(frame);
            self.status.setFrame(text_frame);
        }
    }
}
