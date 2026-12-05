use std::ptr::{NonNull, null_mut};

use objc2::{ClassType, define_class, msg_send};
use objc2_ui_kit::{
    NSTextAlignment, UIModalPresentationStyle, UIViewControllerTransition,
    UIZoomTransitionSourceViewProviderContext,
};
use quick_xml::{Reader, events::Event as XmlEvent};

use super::*;

define_class!(
    #[unsafe(super(UIViewController))]
    #[name = "LectioStoreProductController"]
    #[thread_kind = MainThreadOnly]
    struct ProductController;
);

pub(super) fn open(
    store: &Rc<Store>,
    from: &UIViewController,
    book: BookSummary,
    source: Option<&UIImageView>,
) -> Retained<UIViewController> {
    let mtm = from.mtm();
    let controller: Retained<ProductController> =
        unsafe { msg_send![ProductController::alloc(mtm), init] };
    let (_, content) = page(&controller, "", 0.0, insets(0.0, 0.0, 32.0, 0.0));
    controller
        .navigationItem()
        .setLeftBarButtonItem(Some(&close_item(&controller)));
    let hero = vertical(26.0, mtm);
    hero.setDirectionalLayoutMargins(insets(9.0, 32.0, 28.0, 32.0));
    hero.setLayoutMarginsRelativeArrangement(true);
    content.addArrangedSubview(&hero);
    let backdrop = UIView::new(mtm);
    backdrop.setBackgroundColor(Some(&appearance_color(
        UIColor::colorWithWhite_alpha(0.25, 1.0),
        UIColor::colorWithWhite_alpha(0.10, 1.0),
    )));
    backdrop.setTranslatesAutoresizingMaskIntoConstraints(false);
    content.insertSubview_atIndex(&backdrop, 0);
    activate(
        &[
            backdrop
                .topAnchor()
                .constraintEqualToAnchor_constant(&hero.topAnchor(), -160.0),
            backdrop
                .bottomAnchor()
                .constraintEqualToAnchor(&hero.bottomAnchor()),
            backdrop
                .leadingAnchor()
                .constraintEqualToAnchor(&hero.leadingAnchor()),
            backdrop
                .trailingAnchor()
                .constraintEqualToAnchor(&hero.trailingAnchor()),
        ],
        mtm,
    );
    product_header(store, &controller, &hero, &book);
    let description = vertical(8.0, mtm);
    description.setDirectionalLayoutMargins(insets(28.0, 32.0, 30.0, 32.0));
    description.setLayoutMarginsRelativeArrangement(true);
    content.addArrangedSubview(&description);
    let related = vertical(18.0, mtm);
    content.addArrangedSubview(&related);

    let presented = if from.downcast_ref::<ProductController>().is_some()
        && let Some(nav) = from.navigationController()
    {
        nav.setViewControllers_animated(&NSArray::from_slice(&[controller.as_super()]), false);
        true
    } else {
        let nav = navigation(&controller, false);
        nav.setModalPresentationStyle(UIModalPresentationStyle::PageSheet);
        if let Some(source) = source {
            let cover_source = Weak::from(source);
            let provider = block2::RcBlock::new(
                move |_: NonNull<UIZoomTransitionSourceViewProviderContext>| {
                    cover_source
                        .load()
                        .filter(|view| view.window().is_some())
                        .map(|view| Retained::as_ptr(&view).cast_mut().cast::<UIView>())
                        .unwrap_or(null_mut())
                },
            );
            let zoom = unsafe {
                UIViewControllerTransition::zoomWithOptions_sourceViewProvider(None, &provider)
            };
            nav.setPreferredTransition(Some(&zoom));
        }
        modal(from, &nav, None)
    };
    let owner: Retained<UIViewController> = controller.into_super();
    if !presented {
        return owner;
    }

    let _ = store.update_history(|history| {
        history
            .viewed
            .retain(|item| item.id != book.id || item.hash != book.hash);
        history.viewed.insert(
            0,
            RecentBook {
                id: book.id,
                hash: book.hash.clone(),
                title: book.title.clone(),
                author: book.author.clone(),
                cover_url: book.cover_url.clone(),
            },
        );
        history.viewed.truncate(15);
    });
    load_description(store, &owner, &hero, &description, &related, &book);

    owner
}

fn product_header(
    store: &Rc<Store>,
    controller: &UIViewController,
    hero: &UIStackView,
    book: &BookSummary,
) {
    let mtm = controller.mtm();
    let color = UIColor::whiteColor();
    let muted = color.colorWithAlphaComponent(0.74);
    let top = vertical(8.0, mtm);
    top.setAlignment(UIStackViewAlignment::Center);
    let cover = cover_view(store, book, 232.0, 306.0, CoverStyle::Fit, mtm);
    top.addArrangedSubview(&cover);
    top.setCustomSpacing_afterView(28.0, &cover);
    if let Some(series) = &book.series {
        let series = secondary(&series.to_uppercase(), 11.0, mtm);
        unsafe { series.setTextColor(Some(&muted)) };
        series.setTextAlignment(NSTextAlignment::Center);
        top.addArrangedSubview(&series);
    }
    let title = heading(&book.title, 24.0, mtm);
    unsafe { title.setTextColor(Some(&color)) };
    title.setTextAlignment(NSTextAlignment::Center);
    top.addArrangedSubview(&title);
    if let Some(author) = &book.author {
        let author = text(author, 17.0, mtm);
        unsafe { author.setTextColor(Some(&muted)) };
        author.setTextAlignment(NSTextAlignment::Center);
        top.addArrangedSubview(&author);
    }
    if let Some(rating) = book.rating {
        let score = secondary(&rating_text(rating), 13.0, mtm);
        unsafe { score.setTextColor(Some(&muted)) };
        top.setCustomSpacing_afterView(
            14.0,
            &top.arrangedSubviews().lastObject().expect("book title"),
        );
        top.addArrangedSubview(&score);
    }

    let card = vertical(8.0, mtm);
    card.setDirectionalLayoutMargins(insets(13.0, 13.0, 13.0, 13.0));
    card.setLayoutMarginsRelativeArrangement(true);
    card.setBackgroundColor(Some(&appearance_color(
        UIColor::colorWithWhite_alpha(0.35, 1.0),
        UIColor::colorWithWhite_alpha(0.17, 1.0),
    )));
    card.layer().setCornerRadius(21.0);
    let metadata: Vec<_> = [
        book.extension
            .as_ref()
            .map(|format| format.to_ascii_uppercase()),
        book.language.clone(),
        book.year.map(|year| year.to_string()),
    ]
    .into_iter()
    .flatten()
    .collect();
    let full_metadata: Vec<_> = metadata
        .iter()
        .cloned()
        .chain(book.publisher.clone())
        .chain(book.file_size.map(|size| {
            if size >= 1024 * 1024 {
                localized_fields(
                    "{0} MB",
                    &[&localized_decimal(size as f64 / (1024.0 * 1024.0), 1, 1)],
                )
            } else {
                localized_fields("{0} KB", &[&localized_decimal(size as f64 / 1024.0, 0, 0)])
            }
        }))
        .collect();
    if full_metadata.is_empty() {
        let kind = text(&tr("Book"), 17.0, mtm);
        unsafe { kind.setTextColor(Some(&color)) };
        card.addArrangedSubview(&kind);
    } else {
        let config = UIButtonConfiguration::plainButtonConfiguration(mtm);
        config.setTitle(Some(&NSString::from_str(&tr("Book"))));
        config.setImage(symbol("info.circle", 12.0).as_deref());
        config.setImagePlacement(objc2_ui_kit::NSDirectionalRectEdge::Trailing);
        config.setImagePadding(4.0);
        config.setBaseForegroundColor(Some(&color));
        config.setContentInsets(insets(0.0, 0.0, 0.0, 0.0));
        let owner = Weak::from(controller);
        let info = UIButton::buttonWithConfiguration_primaryAction(
            &config,
            Some(&action(
                move || {
                    if let Some(owner) = owner.load() {
                        alert(&owner, &tr("Book Information"), &full_metadata.join("\n"));
                    }
                },
                mtm,
            )),
        );
        info.setContentHorizontalAlignment(UIControlContentHorizontalAlignment::Leading);
        card.addArrangedSubview(&info);
    }
    if !metadata.is_empty() {
        let metadata = secondary(&metadata.join(" · "), 13.0, mtm);
        unsafe { metadata.setTextColor(Some(&muted)) };
        card.addArrangedSubview(&metadata);
    }

    let get = book_action(store, controller, book, false);
    let actions = horizontal(0.0, mtm);
    actions.setAlignment(UIStackViewAlignment::Center);
    actions.addArrangedSubview(&UIView::new(mtm));
    actions.addArrangedSubview(&get);
    card.addArrangedSubview(&actions);
    let width = get
        .widthAnchor()
        .constraintEqualToAnchor_multiplier(&card.layoutMarginsGuide().widthAnchor(), 0.48);
    width.setPriority(999.0);
    width.setActive(true);

    remove_content(hero);
    hero.addArrangedSubview(&top);
    hero.addArrangedSubview(&card);
}

fn load_description(
    store: &Rc<Store>,
    controller: &UIViewController,
    hero: &UIStackView,
    content: &UIStackView,
    related: &UIStackView,
    book: &BookSummary,
) {
    remove_content(content);
    content.setHidden(false);
    content.addArrangedSubview(&loading(controller.mtm()));
    let book = book.clone();
    let (id, hash) = (book.id, book.hash.clone());
    let domain = store.domain.clone();
    let session = store.session();
    let owner = Weak::from(controller);
    let target = Weak::from(content);
    let hero = Weak::from(hero);
    let related = Weak::from(related);
    let screen_store = store.clone();
    store.run(
        move || {
            let detail = store::book_detail(&domain, session.as_ref(), id, &hash)?;
            let description = detail.description.as_deref().map(plain_description);
            Ok::<_, anyhow::Error>((detail.summary, description))
        },
        move |result| {
            let (Some(owner), Some(content), Some(hero), Some(related)) =
                (owner.load(), target.load(), hero.load(), related.load())
            else {
                return;
            };
            let mtm = owner.mtm();
            remove_content(&content);
            match result {
                Ok((book, description)) => {
                    product_header(&screen_store, &owner, &hero, &book);
                    let description = description.filter(|text| !text.is_empty());
                    content.setHidden(description.is_none());
                    related.setLayoutMarginsRelativeArrangement(true);
                    let top = if description.is_none() { 28.0 } else { 0.0 };
                    related.setDirectionalLayoutMargins(insets(top, 0.0, 0.0, 0.0));
                    load_related(&screen_store, &owner, &related, &book);
                    let Some(description) = description else {
                        return;
                    };
                    content.addArrangedSubview(&heading(&tr("From the Publisher"), 22.0, mtm));
                    let body = text(&description, 16.0, mtm);
                    let width = owner
                        .view()
                        .map_or(0.0, |view| view.bounds().size.width - 64.0);
                    let needs_more = width > 0.0
                        && body.font().is_some_and(|font| {
                            let fitting = body
                                .sizeThatFits(objc2_core_foundation::CGSize::new(width, f64::MAX));
                            fitting.height > unsafe { font.lineHeight() } * 4.0 + 1.0
                        });
                    if needs_more {
                        body.setNumberOfLines(4);
                        body.setLineBreakMode(objc2_ui_kit::NSLineBreakMode::ByTruncatingTail);
                    }
                    content.addArrangedSubview(&body);
                    if needs_more {
                        let body = Weak::from(&*body);
                        let more = Rc::new(RefCell::new(Weak::<UIButton>::default()));
                        let action_button = more.clone();
                        let toggle = button(
                            &tr("More"),
                            false,
                            move || {
                                if let (Some(body), Some(toggle)) =
                                    (body.load(), action_button.borrow().load())
                                {
                                    let expand = body.numberOfLines() != 0;
                                    body.setNumberOfLines(if expand { 0 } else { 4 });
                                    if let Some(config) = toggle.configuration() {
                                        config.setTitle(Some(&NSString::from_str(&tr(
                                            if expand { "Less" } else { "More" },
                                        ))));
                                        toggle.setConfiguration(Some(&config));
                                    }
                                }
                            },
                            mtm,
                        );
                        *more.borrow_mut() = Weak::from(&*toggle);
                        let actions = horizontal(0.0, mtm);
                        actions.addArrangedSubview(&UIView::new(mtm));
                        actions.addArrangedSubview(&toggle);
                        content.addArrangedSubview(&actions);
                    }
                }
                Err(_) => {
                    content.addArrangedSubview(&secondary(
                        &tr("Book details couldn’t load."),
                        15.0,
                        mtm,
                    ));
                    let target = Weak::from(&*content);
                    let hero = Weak::from(&*hero);
                    let related = Weak::from(&*related);
                    let owner = Weak::from(&*owner);
                    content.addArrangedSubview(&button(
                        &tr("Try Again"),
                        false,
                        move || {
                            if let (Some(owner), Some(hero), Some(content), Some(related)) =
                                (owner.load(), hero.load(), target.load(), related.load())
                            {
                                load_description(
                                    &screen_store,
                                    &owner,
                                    &hero,
                                    &content,
                                    &related,
                                    &book,
                                );
                            }
                        },
                        mtm,
                    ));
                }
            }
        },
    );
}

fn plain_description(raw: &str) -> String {
    let mut reader = Reader::from_str(raw);
    reader.config_mut().check_end_names = false;
    let mut result = String::new();
    loop {
        match reader.read_event() {
            Ok(XmlEvent::Text(text)) => {
                if let Ok(text) = text.unescape_with(|name| match name {
                    "nbsp" => Some(" "),
                    "mdash" => Some("—"),
                    "ndash" => Some("–"),
                    "rsquo" => Some("’"),
                    "ldquo" => Some("“"),
                    "rdquo" => Some("”"),
                    "hellip" => Some("…"),
                    _ => quick_xml::escape::resolve_xml_entity(name),
                }) {
                    result.push_str(&text);
                } else {
                    result.push_str(&String::from_utf8_lossy(text.as_ref()));
                }
            }
            Ok(XmlEvent::Empty(tag) | XmlEvent::Start(tag)) if tag.name().as_ref() == b"br" => {
                result.push('\n')
            }
            Ok(XmlEvent::End(tag)) if matches!(tag.name().as_ref(), b"p" | b"div" | b"li") => {
                result.push_str("\n\n")
            }
            Ok(XmlEvent::Eof) | Err(_) => break,
            _ => {}
        }
    }
    result.trim().to_owned()
}

fn load_related(
    store: &Rc<Store>,
    owner: &UIViewController,
    content: &UIStackView,
    book: &BookSummary,
) {
    remove_content(content);
    content.setHidden(true);
    let domain = store.domain.clone();
    let session = store.session();
    let owner = Weak::from(owner);
    let target = Weak::from(content);
    let screen_store = store.clone();
    let requested = book.clone();
    let book = book.clone();
    store.run(
        move || {
            let book = requested;
            let mut books = store::similar_books(&domain, session.as_ref(), book.id, &book.hash)?;
            books.retain(|candidate| candidate.id != book.id || candidate.hash != book.hash);
            Ok::<_, anyhow::Error>(books)
        },
        move |result| {
            let (Some(owner), Some(content)) = (owner.load(), target.load()) else {
                return;
            };
            let mtm = owner.mtm();
            match result {
                Ok(books) if !books.is_empty() => {
                    content.setHidden(false);
                    let (series, similar): (Vec<_>, Vec<_>) =
                        books.into_iter().partition(|other| {
                            book.series
                                .as_ref()
                                .is_some_and(|name| other.series.as_ref() == Some(name))
                        });
                    if !series.is_empty() {
                        content.addArrangedSubview(&padded(
                            &heading(&tr("Other Books in This Series"), 22.0, mtm),
                            insets(0.0, 32.0, 0.0, 32.0),
                        ));
                        let shelf = shelf(&screen_store, &owner, &series, 180.0);
                        content.addArrangedSubview(&shelf);
                        content.setCustomSpacing_afterView(35.0, &shelf);
                    }
                    if !similar.is_empty() {
                        content.addArrangedSubview(&padded(
                            &heading(&tr("Similar Books"), 22.0, mtm),
                            insets(0.0, 32.0, 0.0, 32.0),
                        ));
                        content.addArrangedSubview(&shelf(&screen_store, &owner, &similar, 180.0));
                    }
                }
                Err(_) => {
                    content.setHidden(false);
                    content.addArrangedSubview(&secondary(
                        &tr("Similar books couldn’t load."),
                        15.0,
                        mtm,
                    ));
                    let owner = Weak::from(&*owner);
                    let target = Weak::from(&*content);
                    content.addArrangedSubview(&button(
                        &tr("Retry Similar Books"),
                        false,
                        move || {
                            if let (Some(owner), Some(content)) = (owner.load(), target.load()) {
                                load_related(&screen_store, &owner, &content, &book);
                            }
                        },
                        mtm,
                    ));
                }
                Ok(_) => {}
            }
        },
    );
}
