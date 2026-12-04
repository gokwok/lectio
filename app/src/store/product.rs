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
    get: bool,
) -> Retained<UIViewController> {
    let mtm = from.mtm();
    let controller: Retained<ProductController> =
        unsafe { msg_send![ProductController::alloc(mtm), init] };
    let (_, content) = page(&controller, "", 0.0, insets(0.0, 0.0, 32.0, 0.0));
    controller
        .navigationItem()
        .setLeftBarButtonItem(Some(&close_item(&controller)));
    let resolved = Rc::new(RefCell::new(book.clone()));
    let hero = vertical(26.0, mtm);
    hero.setDirectionalLayoutMargins(insets(9.0, 32.0, 28.0, 32.0));
    hero.setLayoutMarginsRelativeArrangement(true);
    content.addArrangedSubview(&hero);
    let backdrop = UIView::new(mtm);
    backdrop.setBackgroundColor(Some(&UIColor::colorWithWhite_alpha(0.25, 1.0)));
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
    let download_status = vertical(8.0, mtm);
    download_status.setHidden(true);
    product_header(store, &controller, &hero, &resolved, &download_status);
    hero.addArrangedSubview(&download_status);
    let description = vertical(8.0, mtm);
    description.setDirectionalLayoutMargins(insets(28.0, 32.0, 30.0, 32.0));
    description.setLayoutMarginsRelativeArrangement(true);
    content.addArrangedSubview(&description);
    let related = vertical(18.0, mtm);
    content.addArrangedSubview(&related);

    let get_after_presentation = get.then(|| {
        let owner = Weak::from(controller.as_super());
        let status = Weak::from(&*download_status);
        let screen_store = store.clone();
        let resolved = resolved.clone();
        block2::RcBlock::new(move || {
            if let (Some(owner), Some(status)) = (owner.load(), status.load()) {
                start_download(&screen_store, &owner, resolved.borrow().clone(), &status);
            }
        })
    });
    let presented = if from.downcast_ref::<ProductController>().is_some()
        && let Some(nav) = from.navigationController()
    {
        nav.setViewControllers_animated(&NSArray::from_slice(&[controller.as_super()]), false);
        if let Some(get) = &get_after_presentation {
            get.call(());
        }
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
        modal(from, &nav, get_after_presentation.as_deref())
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
    load_description(
        store,
        &owner,
        &hero,
        &description,
        &download_status,
        &related,
        &resolved,
    );

    owner
}

fn product_header(
    store: &Rc<Store>,
    controller: &UIViewController,
    hero: &UIStackView,
    resolved: &Rc<RefCell<BookSummary>>,
    status: &UIStackView,
) {
    let mtm = controller.mtm();
    let color = UIColor::whiteColor();
    let muted = color.colorWithAlphaComponent(0.74);
    let book = resolved.borrow();
    let top = vertical(8.0, mtm);
    top.setAlignment(UIStackViewAlignment::Center);
    let cover = cover_view(store, &book, 232.0, 306.0, CoverStyle::Fit, mtm);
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
        let score = secondary(&format!("★ {rating:.1}"), 13.0, mtm);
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
    card.setBackgroundColor(Some(&color.colorWithAlphaComponent(0.14)));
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
                format!("{:.1} MB", size as f64 / (1024.0 * 1024.0))
            } else {
                format!("{:.0} KB", size as f64 / 1024.0)
            }
        }))
        .collect();
    if full_metadata.is_empty() {
        let kind = text("Book", 17.0, mtm);
        unsafe { kind.setTextColor(Some(&color)) };
        card.addArrangedSubview(&kind);
    } else {
        let config = UIButtonConfiguration::plainButtonConfiguration(mtm);
        config.setTitle(Some(&NSString::from_str("Book")));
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
                        alert(
                            &owner,
                            "Book Information",
                            &full_metadata.join(
                                "
",
                            ),
                        );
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

    let owner = Weak::from(controller);
    let download_status = Weak::from(status);
    let get_store = store.clone();
    let resolved = resolved.clone();
    let config = UIButtonConfiguration::filledButtonConfiguration(mtm);
    config.setTitle(Some(&NSString::from_str("Get")));
    config.setCornerStyle(objc2_ui_kit::UIButtonConfigurationCornerStyle::Capsule);
    config.setBaseBackgroundColor(Some(&color));
    config.setBaseForegroundColor(Some(&UIColor::blackColor()));
    let get = UIButton::buttonWithConfiguration_primaryAction(
        &config,
        Some(&action(
            move || {
                if let (Some(owner), Some(status)) = (owner.load(), download_status.load()) {
                    start_download(&get_store, &owner, resolved.borrow().clone(), &status);
                }
            },
            mtm,
        )),
    );
    get.heightAnchor()
        .constraintEqualToConstant(48.0)
        .setActive(true);
    let actions = horizontal(0.0, mtm);
    actions.addArrangedSubview(&UIView::new(mtm));
    actions.addArrangedSubview(&get);
    card.addArrangedSubview(&actions);
    get.widthAnchor()
        .constraintEqualToAnchor_multiplier(&card.layoutMarginsGuide().widthAnchor(), 0.48)
        .setActive(true);

    for view in hero
        .arrangedSubviews()
        .iter()
        .filter(|view| &**view != status.as_super())
    {
        hero.removeArrangedSubview(&view);
        view.removeFromSuperview();
    }
    hero.insertArrangedSubview_atIndex(&top, 0);
    hero.insertArrangedSubview_atIndex(&card, 1);
}

fn load_description(
    store: &Rc<Store>,
    controller: &UIViewController,
    hero: &UIStackView,
    content: &UIStackView,
    status: &UIStackView,
    related: &UIStackView,
    resolved: &Rc<RefCell<BookSummary>>,
) {
    remove_content(content);
    content.setHidden(false);
    content.addArrangedSubview(&loading(controller.mtm()));
    let book = resolved.borrow().clone();
    let domain = store.domain.clone();
    let session = store.session();
    let owner = Weak::from(controller);
    let target = Weak::from(content);
    let hero = Weak::from(hero);
    let status = Weak::from(status);
    let related = Weak::from(related);
    let resolved = resolved.clone();
    let screen_store = store.clone();
    store.run(
        move || {
            let detail = store::book_detail(&domain, session.as_ref(), book.id, &book.hash)?;
            let description = detail.description.as_deref().map(plain_description);
            Ok::<_, anyhow::Error>((detail.summary, description))
        },
        move |result| {
            let (Some(owner), Some(content), Some(hero), Some(status), Some(related)) = (
                owner.load(),
                target.load(),
                hero.load(),
                status.load(),
                related.load(),
            ) else {
                return;
            };
            let mtm = owner.mtm();
            remove_content(&content);
            match result {
                Ok((book, description)) => {
                    *resolved.borrow_mut() = book;
                    product_header(&screen_store, &owner, &hero, &resolved, &status);
                    let description = description.filter(|text| !text.is_empty());
                    content.setHidden(description.is_none());
                    related.setLayoutMarginsRelativeArrangement(true);
                    let top = if description.is_none() { 28.0 } else { 0.0 };
                    related.setDirectionalLayoutMargins(insets(top, 0.0, 0.0, 0.0));
                    load_related(&screen_store, &owner, &related, &resolved);
                    let Some(description) = description else {
                        return;
                    };
                    content.addArrangedSubview(&heading("From the Publisher", 22.0, mtm));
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
                            "More",
                            false,
                            move || {
                                if let (Some(body), Some(toggle)) =
                                    (body.load(), action_button.borrow().load())
                                {
                                    let expand = body.numberOfLines() != 0;
                                    body.setNumberOfLines(if expand { 0 } else { 4 });
                                    if let Some(config) = toggle.configuration() {
                                        config.setTitle(Some(&NSString::from_str(if expand {
                                            "Less"
                                        } else {
                                            "More"
                                        })));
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
                        "Book details couldn’t load.",
                        15.0,
                        mtm,
                    ));
                    let target = Weak::from(&*content);
                    let hero = Weak::from(&*hero);
                    let status = Weak::from(&*status);
                    let related = Weak::from(&*related);
                    let owner = Weak::from(&*owner);
                    content.addArrangedSubview(&button(
                        "Try Again",
                        false,
                        move || {
                            if let (
                                Some(owner),
                                Some(hero),
                                Some(content),
                                Some(status),
                                Some(related),
                            ) = (
                                owner.load(),
                                hero.load(),
                                target.load(),
                                status.load(),
                                related.load(),
                            ) {
                                load_description(
                                    &screen_store,
                                    &owner,
                                    &hero,
                                    &content,
                                    &status,
                                    &related,
                                    &resolved,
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
    book: &Rc<RefCell<BookSummary>>,
) {
    remove_content(content);
    content.setHidden(true);
    let domain = store.domain.clone();
    let session = store.session();
    let owner = Weak::from(owner);
    let target = Weak::from(content);
    let screen_store = store.clone();
    let requested = book.borrow().clone();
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
                    let book = book.borrow();
                    let (series, similar): (Vec<_>, Vec<_>) =
                        books.into_iter().partition(|other| {
                            book.series
                                .as_ref()
                                .is_some_and(|name| other.series.as_ref() == Some(name))
                        });
                    if !series.is_empty() {
                        content.addArrangedSubview(&padded(
                            &heading("Other Books in This Series", 22.0, mtm),
                            insets(0.0, 32.0, 0.0, 32.0),
                        ));
                        let shelf = shelf(&screen_store, &owner, &series, 180.0);
                        content.addArrangedSubview(&shelf);
                        content.setCustomSpacing_afterView(35.0, &shelf);
                    }
                    if !similar.is_empty() {
                        content.addArrangedSubview(&padded(
                            &heading("Similar Books", 22.0, mtm),
                            insets(0.0, 32.0, 0.0, 32.0),
                        ));
                        content.addArrangedSubview(&shelf(&screen_store, &owner, &similar, 180.0));
                    }
                }
                Err(_) => {
                    content.setHidden(false);
                    content.addArrangedSubview(&secondary(
                        "Similar books couldn’t load.",
                        15.0,
                        mtm,
                    ));
                    let owner = Weak::from(&*owner);
                    let target = Weak::from(&*content);
                    content.addArrangedSubview(&button(
                        "Retry Similar Books",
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

fn start_download(
    store: &Rc<Store>,
    owner: &UIViewController,
    book: BookSummary,
    status: &UIStackView,
) {
    let Some(session) = store.session() else {
        if store.session.borrow().is_err() {
            alert(
                owner,
                "Account Unavailable",
                "Open Account to retry loading your session from Keychain.",
            );
        } else {
            store.present_sign_in(owner);
        }
        return;
    };
    let edition = (book.id, book.hash.clone());
    if !store.downloads.borrow_mut().insert(edition.clone()) {
        return;
    }
    remove_content(status);
    status.setHidden(false);
    let message = text("Downloading…", 15.0, owner.mtm());
    unsafe { message.setTextColor(Some(&UIColor::whiteColor())) };
    status.addArrangedSubview(&message);
    let domain = store.domain.clone();
    let pending_store = store.clone();
    let owner = Weak::from(owner);
    let status = Weak::from(status);
    store.run(
        move || {
            let download = store::download(&domain, &session, book.id, &book.hash)
                .map_err(|_| DownloadFailure::Request)?;
            stage_download(download, book, &std::env::temp_dir())
                .map_err(|_| DownloadFailure::Staging)
        },
        move |result| {
            pending_store.downloads.borrow_mut().remove(&edition);
            if let Some(status) = status.load() {
                remove_content(&status);
            }
            match result {
                Ok(event) => {
                    (pending_store.emit)(event);
                    if let Some(status) = status.load() {
                        let message = text("Download complete", 15.0, status.mtm());
                        unsafe { message.setTextColor(Some(&UIColor::whiteColor())) };
                        status.addArrangedSubview(&message);
                    }
                }
                Err(failure) => {
                    if let Some(status) = status.load() {
                        status.setHidden(true);
                    }
                    if let Some(owner) = owner.load() {
                        download_error(&owner, failure);
                    }
                }
            }
            pending_store.account_changed();
        },
    );
}

pub(super) fn stage_download(
    download: store::Download,
    book: BookSummary,
    dir: &Path,
) -> anyhow::Result<Event> {
    let extension = download.extension.as_deref().or(book.extension.as_deref());
    let extension = extension
        .filter(|ext| ext.len() <= 12 && ext.bytes().all(|byte| byte.is_ascii_alphanumeric()));
    let suffix = extension.map(|ext| format!(".{ext}")).unwrap_or_default();
    let mut temp = tempfile::Builder::new()
        .prefix("lectio-store-")
        .suffix(&suffix)
        .tempfile_in(dir)?;
    temp.write_all(&download.bytes)?;
    let (_, path) = temp.keep()?;
    Ok(Event::Downloaded {
        path,
        filename: download.filename,
        book,
    })
}

pub(super) enum DownloadFailure {
    Request,
    Staging,
}

pub(super) fn download_error(owner: &UIViewController, failure: DownloadFailure) {
    let message = match failure {
        DownloadFailure::Request => {
            "Check your connection and daily download quota, then try again."
        }
        DownloadFailure::Staging => {
            "The book couldn’t be saved on this iPhone. Check your available storage."
        }
    };
    alert(owner, "Couldn’t Download", message);
}
