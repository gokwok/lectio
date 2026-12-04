use std::cell::RefCell;

use lectio_core::library::{Highlight, HighlightStyle};
use lectio_core::typeset::Rect;
use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_avf_audio::{
    AVSpeechBoundary, AVSpeechSynthesisVoice, AVSpeechSynthesizer, AVSpeechUtterance,
};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSRange, NSString};
use objc2_ui_kit::{
    NSLayoutConstraint, NSMutableParagraphStyle, NSParagraphStyleAttributeName, NSTextAlignment,
    UIButton, UIButtonConfiguration, UIColor, UICornerConfiguration, UIFont, UIFontWeightRegular,
    UIFontWeightSemibold, UIGlassEffect, UIGlassEffectStyle, UIImageRenderingMode, UILabel,
    UIPasteboard, UIReferenceLibraryViewController, UITableView, UITableViewCell, UITextView,
    UIView, UIViewAutoresizing, UIViewController, UIVisualEffectView,
};

use super::{
    BUTTON_SYMBOL, CARD_INSET, Event, HighlightCard, LIST_INSET, LIST_TOP, SHEET_TOP, SheetContent,
    VIEWS, action, bookmark_cell, capsule, emit, glass_configuration, interface_style, label,
    present, root_controller, serif_font, styled, symbol,
};
use crate::reader::SelectionAction;

thread_local! {
    static PALETTE: RefCell<Option<Retained<UIView>>> = const { RefCell::new(None) };
    static SPEECH: RefCell<Option<Retained<AVSpeechSynthesizer>>> = const { RefCell::new(None) };
}

fn style_color(style: HighlightStyle) -> Retained<UIColor> {
    match style {
        HighlightStyle::Yellow => UIColor::systemYellowColor(),
        HighlightStyle::Green => UIColor::systemGreenColor(),
        HighlightStyle::Blue => UIColor::systemBlueColor(),
        HighlightStyle::Pink => UIColor::systemPinkColor(),
        HighlightStyle::Purple => UIColor::systemPurpleColor(),
        HighlightStyle::Underline => UIColor::systemRedColor(),
    }
}

fn highlight_cell_width(table: &UITableView) -> CGFloat {
    table.bounds().size.width - if table.isEditing() { 44.0 } else { 0.0 }
}

fn highlight_details(
    card: &HighlightCard,
    width: CGFloat,
    mtm: MainThreadMarker,
) -> (Retained<UILabel>, Option<Retained<UILabel>>, CGFloat) {
    let inset = LIST_INSET + 13.0;
    let text_width = width - inset - LIST_INSET;
    let weight = unsafe { UIFontWeightRegular };
    let quote = label(&card.text, 16.0, weight, &UIColor::labelColor(), mtm);
    quote.setNumberOfLines(3);
    let quote_height = quote
        .sizeThatFits(CGSize::new(text_width, f64::MAX))
        .height
        .ceil();
    quote.setFrame(CGRect::new(
        CGPoint::new(inset, 66.0),
        CGSize::new(text_width, quote_height),
    ));
    let mut bottom = 66.0 + quote_height;
    let note = card.note.as_deref().map(|text| {
        let note = label(text, 15.0, weight, &UIColor::secondaryLabelColor(), mtm);
        note.setNumberOfLines(2);
        let height = note
            .sizeThatFits(CGSize::new(text_width, f64::MAX))
            .height
            .ceil();
        note.setFrame(CGRect::new(
            CGPoint::new(inset, bottom + 7.0),
            CGSize::new(text_width, height),
        ));
        bottom += 7.0 + height;
        note
    });
    (quote, note, bottom + 14.0 + CARD_INSET)
}

pub(super) fn highlight_cell(
    card: &HighlightCard,
    table: &UITableView,
    mtm: MainThreadMarker,
) -> Retained<UITableViewCell> {
    let cell = bookmark_cell(&card.location, mtm);
    let content = cell.contentView();
    let (quote, note, _) = highlight_details(card, highlight_cell_width(table), mtm);
    let quote_frame = quote.frame();
    let accent = capsule(
        CGRect::new(
            CGPoint::new(LIST_INSET, quote_frame.origin.y),
            CGSize::new(3.0, quote_frame.size.height),
        ),
        mtm,
    );
    accent.setBackgroundColor(Some(&style_color(card.style)));
    content.addSubview(&accent);
    for label in std::iter::once(quote).chain(note) {
        let mut frame = label.frame();
        frame.size.width = content.bounds().size.width - frame.origin.x - LIST_INSET;
        label.setFrame(frame);
        label.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth);
        content.addSubview(&label);
    }
    cell
}

pub(super) fn highlight_row_height(
    card: &HighlightCard,
    table: &UITableView,
    mtm: MainThreadMarker,
) -> CGFloat {
    highlight_details(card, highlight_cell_width(table), mtm).2
}

pub(super) fn empty_highlights(table: &UITableView, mtm: MainThreadMarker) -> Retained<UIView> {
    let size = table.bounds().size;
    let view = UIView::initWithFrame(UIView::alloc(mtm), CGRect::new(CGPoint::ZERO, size));
    let title_center = (size.height - LIST_TOP) / 2.0 + 1.0;
    let card_width = size.width - 32.0;
    let card = UIView::initWithFrame(
        UIView::alloc(mtm),
        CGRect::new(
            CGPoint::new(16.0, title_center - 35.0),
            CGSize::new(card_width, 150.0),
        ),
    );
    card.setCornerConfiguration(
        &UICornerConfiguration::capsuleConfigurationWithMaximumRadius(24.0),
    );
    card.setBackgroundColor(Some(&UIColor::secondarySystemFillColor()));
    card.setAutoresizingMask(
        UIViewAutoresizing::FlexibleWidth
            | UIViewAutoresizing::FlexibleTopMargin
            | UIViewAutoresizing::FlexibleBottomMargin,
    );
    view.addSubview(&card);
    let weight = unsafe { UIFontWeightRegular };
    let title = label(
        "No Highlights or Notes",
        22.0,
        weight,
        &UIColor::labelColor(),
        mtm,
    );
    unsafe { title.setFont(Some(&serif_font(22.0, weight))) };
    title.setTextAlignment(NSTextAlignment::Center);
    title.setFrame(CGRect::new(
        CGPoint::new(0.0, 20.0),
        CGSize::new(card_width, 30.0),
    ));

    let detail = label("", 15.0, weight, &UIColor::secondaryLabelColor(), mtm);
    let copy = concat!(
        "Tap and hold on a word. You can extend the selection\n",
        "to include an entire passage. Then tap “Highlight” or\n",
        "“Note”. You can add notes to highlighted passages\n",
        "later by tapping the highlight and then “Note”.",
    );
    let text = styled(
        copy,
        &UIFont::systemFontOfSize_weight(15.0, weight),
        &UIColor::secondaryLabelColor(),
    );
    let paragraph = NSMutableParagraphStyle::new();
    paragraph.setAlignment(NSTextAlignment::Center);
    paragraph.setMinimumLineHeight(20.0);
    paragraph.setMaximumLineHeight(20.0);
    unsafe {
        text.addAttribute_value_range(
            NSParagraphStyleAttributeName,
            &paragraph,
            NSRange::new(0, text.length()),
        );
    }
    detail.setAttributedText(Some(&text));
    detail.setNumberOfLines(4);
    detail.setFrame(CGRect::new(
        CGPoint::new(8.0, 49.5),
        CGSize::new(card_width - 16.0, 80.0),
    ));
    for label in [&title, &detail] {
        label.setAutoresizingMask(UIViewAutoresizing::FlexibleWidth);
        card.addSubview(label);
    }
    view
}

pub fn open_palette(highlight: &Highlight, anchor: Rect) -> bool {
    close_palette();
    let Some(mtm) = MainThreadMarker::new() else {
        return false;
    };
    let Some(overlay) = VIEWS.with(|views| Some(views.borrow().as_ref()?.overlay.clone())) else {
        return false;
    };
    let bounds = overlay.bounds();
    let veil = UIView::initWithFrame(UIView::alloc(mtm), bounds);
    let dismiss = UIButton::buttonWithConfiguration_primaryAction(
        &UIButtonConfiguration::plainButtonConfiguration(mtm),
        Some(&action(close_palette, mtm)),
    );
    dismiss.setFrame(bounds);
    veil.addSubview(&dismiss);

    let width = (bounds.size.width - 24.0).min(396.0);
    let button_width = width / 9.0;
    let height = 48.0;
    let center = f64::from(anchor.x + anchor.width / 2.0);
    let right = (bounds.size.width - width - 12.0).max(12.0);
    let x = (center - width / 2.0).clamp(12.0, right);
    let above = f64::from(anchor.y) - height - 8.0;
    let y = if above >= overlay.safeAreaInsets().top {
        above
    } else {
        f64::from(anchor.y + anchor.height) + 8.0
    };
    let glass = UIVisualEffectView::initWithEffect(
        UIVisualEffectView::alloc(mtm),
        Some(&UIGlassEffect::effectWithStyle(
            UIGlassEffectStyle::Regular,
            mtm,
        )),
    );
    glass.setCornerConfiguration(&UICornerConfiguration::capsuleConfiguration());
    glass.setFrame(CGRect::new(CGPoint::new(x, y), CGSize::new(width, height)));
    let content = glass.contentView();
    let selection = highlight.selection;
    let styles = [
        (HighlightStyle::Yellow, "Yellow"),
        (HighlightStyle::Green, "Green"),
        (HighlightStyle::Blue, "Blue"),
        (HighlightStyle::Pink, "Pink"),
        (HighlightStyle::Purple, "Purple"),
        (HighlightStyle::Underline, "Underline"),
    ];
    let items = styles
        .into_iter()
        .map(|(style, title)| {
            let image = match (style, highlight.style == style) {
                (HighlightStyle::Underline, _) => "underline",
                (_, true) => "checkmark.circle.fill",
                (_, false) => "circle.fill",
            };
            (
                title,
                image,
                style_color(style),
                Event::HighlightStyle(selection, style),
            )
        })
        .chain([
            (
                if highlight.note.is_some() {
                    "Edit Note"
                } else {
                    "Add Note"
                },
                "note.text",
                UIColor::labelColor(),
                Event::SelectionAction(selection, SelectionAction::AddNote),
            ),
            (
                "Share",
                "square.and.arrow.up",
                UIColor::labelColor(),
                Event::SelectionAction(selection, SelectionAction::Share),
            ),
            (
                "Remove Highlight",
                "trash",
                UIColor::systemRedColor(),
                Event::DeleteHighlights(vec![selection]),
            ),
        ]);
    for (index, (title, name, color, event)) in items.enumerate() {
        let selected =
            matches!(&event, Event::HighlightStyle(_, style) if *style == highlight.style);
        let config = UIButtonConfiguration::plainButtonConfiguration(mtm);
        if let Some(image) = symbol(name, 19.0) {
            config.setImage(Some(&image.imageWithTintColor_renderingMode(
                &color,
                UIImageRenderingMode::AlwaysOriginal,
            )));
        }
        let button = UIButton::buttonWithConfiguration_primaryAction(
            &config,
            Some(&action(
                move || {
                    close_palette();
                    emit(event.clone());
                },
                mtm,
            )),
        );
        button.setSelected(selected);
        accessibility_label(&button, title);
        button.setFrame(CGRect::new(
            CGPoint::new(index as f64 * button_width, 0.0),
            CGSize::new(button_width, height),
        ));
        content.addSubview(&button);
    }
    veil.addSubview(&glass);
    overlay.addSubview(&veil);
    PALETTE.with(|slot| *slot.borrow_mut() = Some(veil));
    true
}

fn close_palette() {
    if let Some(veil) = PALETTE.with(|slot| slot.borrow_mut().take()) {
        veil.removeFromSuperview();
    }
}

pub(super) fn accessibility_label(button: &UIButton, title: &str) {
    // UIButton implements UIKit's informal UIAccessibility protocol.
    unsafe { objc2::msg_send![button, setAccessibilityLabel: &*NSString::from_str(title)] }
}

pub fn open_note(highlight: &Highlight, quote: &str, dark: bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(root) = root_controller() else {
        return;
    };
    let Some(root_view) = root.view() else {
        return;
    };
    let controller = UIViewController::new(mtm);
    let Some(view) = controller.view() else {
        return;
    };
    let width = root_view.bounds().size.width;
    view.setFrame(CGRect::new(
        CGPoint::new(0.0, 0.0),
        CGSize::new(width, root_view.bounds().size.height - SHEET_TOP),
    ));
    controller.setOverrideUserInterfaceStyle(interface_style(dark));
    view.setBackgroundColor(Some(&UIColor::systemBackgroundColor()));

    let title = label(
        "Note",
        17.0,
        unsafe { UIFontWeightSemibold },
        &UIColor::labelColor(),
        mtm,
    );
    title.setTextAlignment(NSTextAlignment::Center);
    title.setFrame(CGRect::new(
        CGPoint::new(78.0, 30.0),
        CGSize::new(width - 156.0, 22.0),
    ));
    view.addSubview(&title);

    let excerpt = label(
        quote,
        16.0,
        unsafe { UIFontWeightRegular },
        &UIColor::secondaryLabelColor(),
        mtm,
    );
    excerpt.setNumberOfLines(3);
    let excerpt_width = width - 48.0;
    let excerpt_height = excerpt
        .sizeThatFits(CGSize::new(excerpt_width, f64::MAX))
        .height;
    excerpt.setFrame(CGRect::new(
        CGPoint::new(24.0, 79.0),
        CGSize::new(excerpt_width, excerpt_height),
    ));
    view.addSubview(&excerpt);

    let text = UITextView::new(mtm);
    text.setTranslatesAutoresizingMaskIntoConstraints(false);
    text.setFont(Some(&UIFont::systemFontOfSize(17.0)));
    text.setTextColor(Some(&UIColor::labelColor()));
    text.setBackgroundColor(Some(&UIColor::clearColor()));
    text.setText(highlight.note.as_deref().map(NSString::from_str).as_deref());
    view.addSubview(&text);
    NSLayoutConstraint::activateConstraints(
        &NSArray::from_retained_slice(&[
            text.topAnchor()
                .constraintEqualToAnchor_constant(&view.topAnchor(), 95.0 + excerpt_height),
            text.leadingAnchor()
                .constraintEqualToAnchor_constant(&view.leadingAnchor(), 19.0),
            text.trailingAnchor()
                .constraintEqualToAnchor_constant(&view.trailingAnchor(), -19.0),
            text.bottomAnchor()
                .constraintEqualToAnchor_constant(&view.keyboardLayoutGuide().topAnchor(), -12.0),
        ]),
        mtm,
    );
    let selection = highlight.selection;
    let editor = text.clone();
    let done = UIButton::buttonWithConfiguration_primaryAction(
        &glass_configuration(symbol("checkmark", BUTTON_SYMBOL).as_deref(), mtm),
        Some(&action(
            move || {
                let note = editor.text().to_string();
                emit(Event::SaveNote(selection, note));
            },
            mtm,
        )),
    );
    accessibility_label(&done, "Done");
    done.setFrame(CGRect::new(
        CGPoint::new(width - 64.0, 19.0),
        CGSize::new(44.0, 44.0),
    ));
    view.addSubview(&done);
    let cancel = UIButton::buttonWithConfiguration_primaryAction(
        &glass_configuration(symbol("xmark", BUTTON_SYMBOL).as_deref(), mtm),
        Some(&action(|| emit(Event::CloseSheet), mtm)),
    );
    accessibility_label(&cancel, "Cancel");
    cancel.setFrame(CGRect::new(
        CGPoint::new(20.0, 19.0),
        CGSize::new(44.0, 44.0),
    ));
    view.addSubview(&cancel);

    present(&root, &controller, SheetContent::Note, mtm);
    let _ = text.becomeFirstResponder();
}

pub fn copy(text: &str) {
    // The general pasteboard accepts an owned NSString and copies its contents.
    unsafe { UIPasteboard::generalPasteboard().setString(Some(&NSString::from_str(text))) };
}

pub fn look_up(text: &str) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(root) = root_controller() else {
        return;
    };
    let controller = UIReferenceLibraryViewController::initWithTerm(
        UIReferenceLibraryViewController::alloc(mtm),
        &NSString::from_str(text),
    );
    root.presentViewController_animated_completion(&controller, true, None);
}

pub fn stop_speaking() -> bool {
    SPEECH.with(|slot| {
        let slot = slot.borrow();
        let Some(synth) = slot.as_ref() else {
            return false;
        };
        // AVSpeechSynthesizer is retained and called on the reader's main thread.
        let stopped = unsafe {
            synth.isSpeaking() && synth.stopSpeakingAtBoundary(AVSpeechBoundary::Immediate)
        };
        #[cfg(debug_assertions)]
        if stopped {
            eprintln!("lectio: stopped selected text speech");
        }
        stopped
    })
}

pub fn speak(text: &str, language: Option<&str>) {
    SPEECH.with(|slot| {
        let mut slot = slot.borrow_mut();
        // Keep the synthesizer alive until the utterance finishes or the reader stops it.
        unsafe {
            let synth = slot.get_or_insert_with(|| {
                let synth = AVSpeechSynthesizer::new();
                synth.setUsesApplicationAudioSession(false);
                synth
            });
            let utterance = AVSpeechUtterance::speechUtteranceWithString(&NSString::from_str(text));
            if let Some(language) = language {
                let voice =
                    AVSpeechSynthesisVoice::voiceWithLanguage(Some(&NSString::from_str(language)));
                utterance.setVoice(voice.as_deref());
            }
            synth.speakUtterance(&utterance);
            #[cfg(debug_assertions)]
            eprintln!("lectio: queued selected text speech");
        }
    });
}
