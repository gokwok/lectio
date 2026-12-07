use std::cell::{Cell, RefCell};
use std::rc::Rc;

use lectio_core::dubbing::Failure;
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::NSString;
use objc2_ui_kit::{
    NSObjectUIAccessibility, UIButton, UIButtonConfiguration, UIColor, UICornerConfiguration,
    UIFontWeightMedium, UIFontWeightSemibold, UIGlassEffect, UIGlassEffectStyle, UILabel,
    UIVisualEffectView,
};

use super::{Event, action, emit, label, overlay_view, symbol};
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

    fn content(self) -> (&'static str, Command, &'static str, &'static str) {
        match self {
            Self::Preparing => (
                "Preparing audio…",
                Command::Pause,
                "pause.fill",
                "Pause Listening",
            ),
            Self::Buffering => (
                "Buffering…",
                Command::Pause,
                "pause.fill",
                "Pause Listening",
            ),
            Self::Playing => ("", Command::Pause, "pause.fill", "Pause Listening"),
            Self::Paused => ("Paused", Command::Play, "play.fill", "Continue Listening"),
            Self::Setup | Self::InvalidKey => (
                "Set Up Voice",
                Command::Settings,
                "gearshape",
                "Set Up Voice",
            ),
            Self::NetworkError => (
                "Connection Lost",
                Command::Play,
                "arrow.clockwise",
                "Retry Listening",
            ),
            Self::Busy => (
                "Voice Service Busy",
                Command::Play,
                "arrow.clockwise",
                "Retry Listening",
            ),
            Self::AlignmentError => (
                "Couldn’t Sync Audio",
                Command::Play,
                "arrow.clockwise",
                "Retry Listening",
            ),
            Self::PlaybackError => (
                "Couldn’t Play Audio",
                Command::Play,
                "arrow.clockwise",
                "Retry Listening",
            ),
        }
    }
}

struct Bar {
    glass: Retained<UIVisualEffectView>,
    title: Retained<UILabel>,
    status: Retained<UILabel>,
    toggle: Retained<UIButton>,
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
        let content = glass.contentView();
        let title = label(
            &tr("Listening"),
            15.0,
            unsafe { UIFontWeightSemibold },
            &UIColor::labelColor(),
            mtm,
        );
        let status = label(
            "",
            12.0,
            unsafe { UIFontWeightMedium },
            &UIColor::secondaryLabelColor(),
            mtm,
        );
        content.addSubview(&title);
        content.addSubview(&status);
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
        content.addSubview(&toggle);
        config.setImage(symbol("xmark", 15.0).as_deref());
        config.setBaseForegroundColor(Some(&UIColor::labelColor()));
        let stop = UIButton::buttonWithConfiguration_primaryAction(
            &config,
            Some(&action(|| emit(Event::Listening(Command::Stop)), mtm)),
        );
        stop.setAccessibilityLabel(Some(&NSString::from_str(&tr("End Listening"))), mtm);
        content.addSubview(&stop);
        overlay.addSubview(&glass);
        Some(Self {
            glass,
            title,
            status,
            toggle,
            stop,
            command,
            shown: None,
        })
    }

    fn update(&mut self, status: Status, chrome: bool, mtm: MainThreadMarker) {
        let Some(overlay) = self.glass.superview() else {
            return;
        };
        let safe = overlay.safeAreaInsets();
        let bounds = overlay.bounds().size;
        let width = (bounds.width - safe.left - safe.right - 24.0).clamp(96.0, 268.0);
        let frame = CGRect::new(
            CGPoint::new(
                (bounds.width + safe.left - safe.right - width) / 2.0,
                bounds.height - safe.bottom - 48.0 - if chrome { 66.0 } else { 4.0 },
            ),
            CGSize::new(width, 48.0),
        );
        let layout = self.glass.frame() != frame || self.shown != Some(status);
        if self.shown != Some(status) {
            self.shown = Some(status);
            let (text, command, icon, accessibility) = status.content();
            self.status.setText(Some(&NSString::from_str(&tr(text))));
            self.command.set(command);
            let config = UIButtonConfiguration::plainButtonConfiguration(mtm);
            config.setImage(symbol(icon, 17.0).as_deref());
            config.setBaseForegroundColor(Some(&UIColor::labelColor()));
            self.toggle.setConfiguration(Some(&config));
            self.toggle
                .setAccessibilityLabel(Some(&NSString::from_str(&tr(accessibility))), mtm);
        }
        if layout {
            self.glass.setFrame(frame);
            let rect = |x, y, w, h| CGRect::new(CGPoint::new(x, y), CGSize::new(w, h));
            let text_width = (width - 112.0).max(0.0);
            let detail = status != Status::Playing;
            self.title.setFrame(rect(
                17.0,
                if detail { 6.0 } else { 14.0 },
                text_width,
                20.0,
            ));
            self.status.setFrame(rect(17.0, 25.0, text_width, 16.0));
            self.status.setHidden(!detail);
            self.toggle.setFrame(rect(width - 94.0, 2.0, 44.0, 44.0));
            self.stop.setFrame(rect(width - 48.0, 2.0, 44.0, 44.0));
        }
    }
}
