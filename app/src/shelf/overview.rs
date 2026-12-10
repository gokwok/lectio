use std::ptr::NonNull;

use block2::RcBlock;
use lectio_core::library::{Book, Collection};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, ProtocolObject};
use objc2::{ClassType, MainThreadMarker, MainThreadOnly, msg_send};
use objc2_core_foundation::{CGAffineTransform, CGFloat, CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSString};
use objc2_quartz_core::kCACornerCurveContinuous;
use objc2_ui_kit::{
    NSDirectionalEdgeInsets, NSLineBreakMode, NSObjectUIAccessibility, UIAccessibilityTraitHeader,
    UIButton, UIButtonConfiguration, UIButtonConfigurationCornerStyle,
    UIButtonConfigurationTitleAlignment, UICollectionView, UIColor,
    UIControlContentHorizontalAlignment, UIFont, UIFontMetrics, UIFontTextStyleBody,
    UIFontTextStyleLargeTitle, UIFontTextStyleSubheadline, UIFontWeightBold, UIImageView, UILabel,
    UITraitCollection, UITraitEnvironment, UITraitPreferredContentSizeCategory, UIView,
    UIViewContentMode,
};

use crate::localization::tr;
use crate::native::{action, rgb, serif_font, symbol};
use crate::shell::{appearance_color, localized_decimal, localized_fields};
use crate::tabs::{open_book_from_cover, pick_books};

const ART_WIDTH: CGFloat = 220.0;

pub(super) struct CollectionOverview {
    pub(super) view: Retained<UIView>,
    art: Retained<UIView>,
    art_height: CGFloat,
    title: Retained<UILabel>,
    summary: Retained<UILabel>,
    description: Option<Retained<UILabel>>,
    empty_message: Option<Retained<UILabel>>,
    primary: Option<Retained<UIButton>>,
    manage: Retained<UIButton>,
}

impl CollectionOverview {
    pub(super) fn new(
        collection: &Collection,
        books: &[Book],
        library_has_books: bool,
        manage: impl Fn() + 'static,
        mtm: MainThreadMarker,
    ) -> Self {
        let view = UIView::new(mtm);
        view.setBackgroundColor(Some(&appearance_color(rgb(0xf5eee2), rgb(0x2c261f))));
        view.layer()
            .setCornerCurve(unsafe { kCACornerCurveContinuous });
        view.layer().setCornerRadius(26.0);
        let accent = appearance_color(rgb(0x793f2c), rgb(0xf2bc97));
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

        let available = || books.iter().filter(|book| book.file.is_some());
        let resume = available()
            .filter(|book| book.finished_at.is_none())
            .filter_map(|book| book.last_opened_at.map(|opened| (opened, book)))
            .max_by_key(|(opened, _)| *opened)
            .map(|(_, book)| book);
        let read = resume.or_else(|| available().next());

        let title = text(&collection.name, &UIColor::labelColor());
        title.setAccessibilityTraits(
            title.accessibilityTraits(mtm) | unsafe { UIAccessibilityTraitHeader },
            mtm,
        );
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
        let summary = if finished > 0 {
            let finished = localized_decimal(finished as f64, 0, 0);
            localized_fields("{0} · {1} finished", &[&count, &finished])
        } else if let Some(author) = shared_author {
            localized_fields("{0} · {1}", &[&count, author])
        } else {
            count
        };
        let summary = text(&summary, &accent);
        let description = collection.description.trim();
        let description =
            (!description.is_empty()).then(|| text(description, &UIColor::secondaryLabelColor()));
        let empty_message = books.is_empty().then(|| {
            text(
                &tr(if library_has_books {
                    "Books you add to this collection appear here."
                } else {
                    "Import books into your library to add them here."
                }),
                &UIColor::secondaryLabelColor(),
            )
        });

        let art = UIView::new(mtm);
        art.setAccessibilityElementsHidden(true, mtm);
        view.addSubview(&art);
        let halo = UIView::new(mtm);
        halo.setBackgroundColor(Some(&appearance_color(rgb(0xe9dac0), rgb(0x41352a))));
        art.addSubview(&halo);
        let art_height;
        let mut lead_cover = None;
        if books.is_empty() {
            art_height = 56.0;
            halo.setFrame(rect((ART_WIDTH - 56.0) / 2.0, 0.0, 56.0, 56.0));
            halo.layer().setCornerRadius(28.0);
            let icon = UIImageView::initWithImage(
                UIImageView::alloc(mtm),
                symbol("books.vertical", 22.0).as_deref(),
            );
            icon.setFrame(halo.bounds());
            icon.setContentMode(UIViewContentMode::Center);
            unsafe { icon.setTintColor(Some(&accent)) };
            halo.addSubview(&icon);
        } else {
            art_height = 150.0;
            halo.setFrame(rect(19.0, 15.0, ART_WIDTH - 38.0, 120.0));
            halo.layer().setCornerRadius(60.0);
            let lead = read.unwrap_or(&books[0]);
            let supporting = books.iter().filter(|book| book.id != lead.id);
            let supporting = supporting
                .clone()
                .filter(|book| book.cover.is_some())
                .chain(supporting.filter(|book| book.cover.is_none()));
            for (book, (x, angle)) in supporting.zip([(58.0, -0.16), (162.0, 0.16)]) {
                let cover = super::cover_view(book, rect(0.0, 0.0, 76.0, 109.0), mtm);
                cover.setCenter(CGPoint::new(x, 83.0));
                let (sin, cos) = f64::sin_cos(angle);
                cover.setTransform(CGAffineTransform {
                    a: cos,
                    b: sin,
                    c: -sin,
                    d: cos,
                    tx: 0.0,
                    ty: 0.0,
                });
                art.addSubview(&cover);
            }
            let cover = super::cover_view(lead, rect(0.0, 0.0, 95.0, 132.0), mtm);
            cover.setCenter(CGPoint::new(ART_WIDTH / 2.0, 73.0));
            art.addSubview(&cover);
            lead_cover = Some(Weak::from_retained(&cover));
        }

        let filled_button = || {
            let config = UIButtonConfiguration::filledButtonConfiguration(mtm);
            config.setBaseForegroundColor(Some(&appearance_color(
                UIColor::whiteColor(),
                rgb(0x2c261f),
            )));
            config.setBaseBackgroundColor(Some(&accent));
            config
        };
        let primary = if !library_has_books {
            Some(overview_button(
                &filled_button(),
                &tr("Import Books"),
                "plus",
                pick_books,
                mtm,
            ))
        } else {
            read.zip(lead_cover).map(|(book, cover)| {
                let title = if resume.is_some() {
                    tr("Continue")
                } else if book.finished_at.is_some() {
                    tr("Read Again")
                } else {
                    tr("Start Reading")
                };
                let config = filled_button();
                config.setTitleAlignment(UIButtonConfigurationTitleAlignment::Leading);
                config.setSubtitle(Some(&NSString::from_str(&book.title)));
                config.setSubtitleLineBreakMode(NSLineBreakMode::ByTruncatingTail);
                let id = book.id.clone();
                let button = overview_button(
                    &config,
                    &title,
                    "book",
                    move || {
                        if let Some(cover) = cover.load() {
                            open_book_from_cover(&id, &cover);
                        }
                    },
                    mtm,
                );
                let accessibility = localized_fields("{0}, {1}", &[&title, &book.title]);
                button.setAccessibilityLabel(Some(&NSString::from_str(&accessibility)), mtm);
                button
            })
        };
        if let Some(primary) = &primary {
            view.addSubview(primary);
        }
        let (manage_title, manage_icon) = if !library_has_books {
            ("Edit Collection", "pencil")
        } else if books.is_empty() {
            ("Add Books", "plus")
        } else {
            ("Manage Books", "slider.horizontal.3")
        };
        let manage_config = if primary.is_none() {
            filled_button()
        } else {
            let config = UIButtonConfiguration::tintedButtonConfiguration(mtm);
            config.setBaseBackgroundColor(Some(&accent));
            config.setBaseForegroundColor(Some(&accent));
            config
        };
        let manage_button =
            overview_button(&manage_config, &tr(manage_title), manage_icon, manage, mtm);
        view.addSubview(&manage_button);

        Self {
            view,
            art,
            art_height,
            title,
            summary,
            description,
            empty_message,
            primary,
            manage: manage_button,
        }
    }

    pub(super) fn set_actions_enabled(&self, enabled: bool) {
        if let Some(primary) = &self.primary {
            primary.setEnabled(enabled);
        }
        self.manage.setEnabled(enabled);
    }

    pub(super) fn layout(&self, width: CGFloat, traits: &UITraitCollection) -> CGSize {
        let margin = (width * 0.065).clamp(12.0, 32.0);
        let card_width = (width - margin * 2.0).clamp(1.0, 820.0);
        let padding = (card_width * 0.07).clamp(12.0, 26.0);
        let inner = (card_width - 2.0 * padding).max(1.0);
        let side_by_side = inner >= 515.0;
        let (text_x, text_width) = if side_by_side {
            (padding + ART_WIDTH + 26.0, inner - ART_WIDTH - 26.0)
        } else {
            (padding, inner)
        };

        let art_scale = (inner / ART_WIDTH).min(1.0);
        let art_height = self.art_height * art_scale;
        let art_x = if side_by_side {
            padding + ART_WIDTH / 2.0
        } else {
            card_width / 2.0
        };
        self.art
            .setBounds(rect(0.0, 0.0, ART_WIDTH, self.art_height));
        self.art.setTransform(CGAffineTransform {
            a: art_scale,
            b: 0.0,
            c: 0.0,
            d: art_scale,
            tx: 0.0,
            ty: 0.0,
        });

        let title_font = UIFontMetrics::metricsForTextStyle(unsafe { UIFontTextStyleLargeTitle })
            .scaledFontForFont_compatibleWithTraitCollection(
                &serif_font(if side_by_side { 39.0 } else { 34.0 }, unsafe {
                    UIFontWeightBold
                }),
                Some(traits),
            );
        let small_font = UIFont::preferredFontForTextStyle_compatibleWithTraitCollection(
            unsafe { UIFontTextStyleSubheadline },
            Some(traits),
        );
        let body_font = UIFont::preferredFontForTextStyle_compatibleWithTraitCollection(
            unsafe { UIFontTextStyleBody },
            Some(traits),
        );
        let mut y = padding + if side_by_side { 0.0 } else { art_height + 14.0 };
        for (label, font, space) in [
            (Some(&self.title), &title_font, 0.0),
            (Some(&self.summary), &small_font, 5.0),
            (self.description.as_ref(), &body_font, 10.0),
            (self.empty_message.as_ref(), &body_font, 10.0),
        ] {
            let Some(label) = label else { continue };
            unsafe { label.setFont(Some(font)) };
            y += space;
            let height = label
                .sizeThatFits(CGSize::new(text_width, CGFloat::MAX))
                .height
                .ceil();
            label.setFrame(rect(text_x, y, text_width, height));
            y += height;
        }
        y += 17.0;

        let button_size = |button: &UIButton| {
            let size = button.sizeThatFits(CGSize::new(text_width, CGFloat::MAX));
            CGSize::new(
                size.width.ceil().min(text_width),
                size.height.ceil().max(44.0),
            )
        };
        let manage = button_size(&self.manage);
        if let Some(primary) = &self.primary {
            let size = button_size(primary);
            let gap = 9.0;
            if size.width + manage.width + gap <= text_width {
                let height = size.height.max(manage.height);
                primary.setFrame(rect(text_x, y, size.width, height));
                self.manage
                    .setFrame(rect(text_x + size.width + gap, y, manage.width, height));
                y += height;
            } else {
                primary.setFrame(rect(text_x, y, text_width, size.height));
                y += size.height + gap;
                self.manage
                    .setFrame(rect(text_x, y, manage.width, manage.height));
                y += manage.height;
            }
        } else {
            self.manage
                .setFrame(rect(text_x, y, manage.width, manage.height));
            y += manage.height;
        }
        let height = (y + padding).max(art_height + 2.0 * padding);
        let art_y = if side_by_side {
            height / 2.0
        } else {
            padding + art_height / 2.0
        };
        self.art.setCenter(CGPoint::new(art_x, art_y));
        let top = 10.0;
        self.view
            .setFrame(rect((width - card_width) / 2.0, top, card_width, height));
        CGSize::new(width, top + height + 4.0)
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

fn overview_button(
    config: &UIButtonConfiguration,
    title: &str,
    icon: &str,
    on_tap: impl Fn() + 'static,
    mtm: MainThreadMarker,
) -> Retained<UIButton> {
    config.setTitle(Some(&NSString::from_str(title)));
    config.setTitleLineBreakMode(NSLineBreakMode::ByWordWrapping);
    config.setImage(symbol(icon, 15.0).as_deref());
    config.setImagePadding(7.0);
    config.setCornerStyle(UIButtonConfigurationCornerStyle::Large);
    config.setContentInsets(NSDirectionalEdgeInsets {
        top: 8.0,
        leading: 12.0,
        bottom: 8.0,
        trailing: 12.0,
    });
    let button =
        UIButton::buttonWithConfiguration_primaryAction(config, Some(&action(on_tap, mtm)));
    button.setContentHorizontalAlignment(UIControlContentHorizontalAlignment::Leading);
    button
}

fn rect(x: CGFloat, y: CGFloat, width: CGFloat, height: CGFloat) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(width, height))
}
