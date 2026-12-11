use std::ptr::NonNull;

use block2::RcBlock;
use lectio_core::library::{Book, Collection};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, ProtocolObject};
use objc2::{ClassType, MainThreadMarker, msg_send};
use objc2_core_foundation::{CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSString};
use objc2_ui_kit::{
    NSDirectionalEdgeInsets, NSLineBreakMode, NSObjectUIAccessibility, UIButton,
    UIButtonConfiguration, UIButtonConfigurationCornerStyle, UIButtonConfigurationTitleAlignment,
    UICollectionView, UIColor, UIControlContentHorizontalAlignment, UIFont, UIFontTextStyleBody,
    UIFontTextStyleSubheadline, UILabel, UITraitCollection, UITraitEnvironment,
    UITraitPreferredContentSizeCategory, UIView,
};

use crate::localization::tr;
use crate::native::{action, symbol};
use crate::shell::{localized_decimal, localized_fields};

pub(super) struct CollectionOverview {
    pub(super) view: Retained<UIView>,
    summary: Retained<UILabel>,
    description: Option<Retained<UILabel>>,
    primary: Option<Retained<UIButton>>,
    manage: Retained<UIButton>,
    separator: Retained<UIView>,
}

impl CollectionOverview {
    pub(super) fn new(
        collection: &Collection,
        books: &[Book],
        open_book: impl Fn(&str) + 'static,
        manage: impl Fn() + 'static,
        mtm: MainThreadMarker,
    ) -> Self {
        let view = UIView::new(mtm);
        let text = |value: &str, color: &UIColor| {
            let label = UILabel::new(mtm);
            label.setText(Some(&NSString::from_str(value)));
            label.setNumberOfLines(0);
            label.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
            label.setIsAccessibilityElement(true, mtm);
            unsafe { label.setTextColor(Some(color)) };
            view.addSubview(&label);
            label
        };

        let count = localized_decimal(books.len() as f64, 0, 0);
        let count = localized_fields(
            if books.len() == 1 {
                "{0} book"
            } else {
                "{0} books"
            },
            &[&count],
        );
        let finished = books
            .iter()
            .filter(|book| book.finished_at.is_some())
            .count();
        let shared_author = books
            .first()
            .and_then(|book| book.author.as_deref())
            .filter(|author| {
                !author.trim().is_empty()
                    && books
                        .iter()
                        .all(|book| book.author.as_deref() == Some(*author))
            });
        let summary_text = if finished > 0 {
            let finished = localized_decimal(finished as f64, 0, 0);
            localized_fields("{0} · {1} finished", &[&count, &finished])
        } else if let Some(author) = shared_author {
            localized_fields("{0} · {1}", &[&count, author])
        } else {
            count
        };
        let summary = text(&summary_text, &UIColor::secondaryLabelColor());
        let description = collection.description.trim();
        let description =
            (!description.is_empty()).then(|| text(description, &UIColor::secondaryLabelColor()));

        let available = || books.iter().filter(|book| book.file.is_some());
        let resume = available()
            .filter(|book| book.finished_at.is_none())
            .filter_map(|book| book.last_opened_at.map(|opened| (opened, book)))
            .max_by_key(|(opened, _)| *opened)
            .map(|(_, book)| book);
        let read = resume.or_else(|| available().next());

        let primary = read.map(|book| {
            let title = if resume.is_some() {
                tr("Continue")
            } else if book.finished_at.is_some() {
                tr("Read Again")
            } else {
                tr("Start Reading")
            };
            let config = UIButtonConfiguration::filledButtonConfiguration(mtm);
            config.setBaseBackgroundColor(Some(&UIColor::labelColor()));
            config.setBaseForegroundColor(Some(&UIColor::systemBackgroundColor()));
            config.setTitleAlignment(UIButtonConfigurationTitleAlignment::Leading);
            config.setSubtitle(Some(&NSString::from_str(&book.title)));
            config.setSubtitleLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            let id = book.id.clone();
            let button = capsule_button(&config, &title, "book", move || open_book(&id), mtm);
            let accessibility = localized_fields("{0}, {1}", &[&title, &book.title]);
            button.setAccessibilityLabel(Some(&NSString::from_str(&accessibility)), mtm);
            view.addSubview(&button);
            button
        });

        let manage_config = UIButtonConfiguration::glassButtonConfiguration(mtm);
        manage_config.setBaseForegroundColor(Some(&UIColor::labelColor()));
        let manage_button = capsule_button(
            &manage_config,
            &tr("Manage Books"),
            "slider.horizontal.3",
            manage,
            mtm,
        );
        view.addSubview(&manage_button);

        let separator = UIView::new(mtm);
        separator.setBackgroundColor(Some(&UIColor::separatorColor()));
        view.addSubview(&separator);

        Self {
            view,
            summary,
            description,
            primary,
            manage: manage_button,
            separator,
        }
    }

    pub(super) fn set_actions_enabled(&self, enabled: bool) {
        if let Some(primary) = &self.primary {
            primary.setEnabled(enabled);
        }
        self.manage.setEnabled(enabled);
    }

    pub(super) fn layout(&self, width: CGFloat, traits: &UITraitCollection) -> CGSize {
        let inset = super::INSET_X;
        let content_width = (width - inset * 2.0).max(1.0);
        let small_font = UIFont::preferredFontForTextStyle_compatibleWithTraitCollection(
            unsafe { UIFontTextStyleSubheadline },
            Some(traits),
        );
        let body_font = UIFont::preferredFontForTextStyle_compatibleWithTraitCollection(
            unsafe { UIFontTextStyleBody },
            Some(traits),
        );

        let mut y = 4.0;
        for (label, font, space) in [
            (Some(&self.summary), &small_font, 0.0),
            (self.description.as_ref(), &body_font, 8.0),
        ] {
            let Some(label) = label else { continue };
            unsafe { label.setFont(Some(font)) };
            y += space;
            let height = label
                .sizeThatFits(CGSize::new(content_width, CGFloat::MAX))
                .height
                .ceil();
            label.setFrame(rect(inset, y, content_width, height));
            y += height;
        }
        y += 16.0;

        let button_size = |button: &UIButton| {
            let size = button.sizeThatFits(CGSize::new(content_width, CGFloat::MAX));
            CGSize::new(
                size.width.ceil().min(content_width),
                size.height.ceil().max(40.0),
            )
        };
        let manage = button_size(&self.manage);
        if let Some(primary) = &self.primary {
            let size = button_size(primary);
            let gap = 10.0;
            if size.width + manage.width + gap <= content_width {
                let height = size.height.max(manage.height);
                primary.setFrame(rect(inset, y, size.width, height));
                self.manage
                    .setFrame(rect(inset + size.width + gap, y, manage.width, height));
                y += height;
            } else {
                primary.setFrame(rect(inset, y, content_width, size.height));
                y += size.height + gap;
                self.manage
                    .setFrame(rect(inset, y, manage.width, manage.height));
                y += manage.height;
            }
        } else {
            self.manage
                .setFrame(rect(inset, y, manage.width, manage.height));
            y += manage.height;
        }

        y += 20.0;
        self.separator.setFrame(rect(inset, y, content_width, 0.5));
        let height = y + 0.5;
        self.view.setFrame(rect(0.0, 0.0, width, height));
        CGSize::new(width, height)
    }
}

pub(super) fn watch_content_size(grid: &Retained<UICollectionView>) {
    let weak = Weak::from_retained(grid);
    let handler = RcBlock::new(
        move |_: NonNull<ProtocolObject<dyn UITraitEnvironment>>, _: NonNull<UITraitCollection>| {
            if let Some(grid) = weak.load() {
                grid.collectionViewLayout().invalidateLayout();
            }
        },
    );
    let trait_class = unsafe {
        &*(UITraitPreferredContentSizeCategory::class() as *const AnyClass).cast::<AnyObject>()
    };
    let traits = NSArray::from_slice(&[trait_class]);
    let _registration: Retained<AnyObject> =
        unsafe { msg_send![&**grid, registerForTraitChanges: &*traits, withHandler: &*handler] };
}

fn capsule_button(
    config: &UIButtonConfiguration,
    title: &str,
    icon: &str,
    on_tap: impl Fn() + 'static,
    mtm: MainThreadMarker,
) -> Retained<UIButton> {
    config.setTitle(Some(&NSString::from_str(title)));
    config.setTitleLineBreakMode(NSLineBreakMode::ByWordWrapping);
    config.setImage(symbol(icon, 14.0).as_deref());
    config.setImagePadding(7.0);
    config.setCornerStyle(UIButtonConfigurationCornerStyle::Capsule);
    config.setContentInsets(NSDirectionalEdgeInsets {
        top: 8.0,
        leading: 16.0,
        bottom: 8.0,
        trailing: 16.0,
    });
    let button =
        UIButton::buttonWithConfiguration_primaryAction(config, Some(&action(on_tap, mtm)));
    button.setContentHorizontalAlignment(UIControlContentHorizontalAlignment::Leading);
    button
}

fn rect(x: CGFloat, y: CGFloat, width: CGFloat, height: CGFloat) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(width, height))
}
