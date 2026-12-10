use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{ClassType, DefinedClass, define_class, msg_send};
use objc2_ui_kit::{
    NSLineBreakMode, UIBarPositioningDelegate, UIButtonConfigurationTitleAlignment,
    UINavigationItemSearchBarPlacement, UISearchBar, UISearchBarDelegate, UISearchController,
    UISearchControllerDelegate, UITextField, UITextInput,
};

use super::*;
use crate::native::field_text;
use crate::shell::Shelf;

const LIBRARY_PAGE_SIZE: usize = 20;

enum SearchState {
    Discovery,
    History,
    Editing(String),
    Submitted(String),
}

impl SearchState {
    fn query(&self) -> Option<&str> {
        match self {
            Self::Editing(query) | Self::Submitted(query) => Some(query),
            Self::Discovery | Self::History => None,
        }
    }
}

pub(crate) struct SearchScreen {
    store: Rc<Store>,
    shelf: RefCell<Option<Rc<Shelf>>>,
    owner: Weak<UIViewController>,
    field: Weak<UITextField>,
    search: Weak<UISearchController>,
    scroll: Weak<UIScrollView>,
    content: Weak<UIStackView>,
    library_results: Retained<UIStackView>,
    store_results: Retained<UIStackView>,
    library_limit: Cell<usize>,
    state: RefCell<SearchState>,
    generation: Cell<u64>,
    discovery: RefCell<Option<catalog::FeedResult>>,
    /// 已经列出来的书名和作者。同一本书常有好几个格式和上传，Apple 的搜索每本书只列一次。
    listed: RefCell<HashSet<String>>,
}

define_class!(
    #[unsafe(super(UIViewController))]
    #[name = "LectioStoreSearchController"]
    #[thread_kind = MainThreadOnly]
    #[ivars = RefCell<Option<Rc<SearchScreen>>>]
    struct SearchController;

    unsafe impl NSObjectProtocol for SearchController {}

    impl SearchController {
        #[unsafe(method(viewWillAppear:))]
        fn will_appear(&self, animated: bool) {
            unsafe { let _: () = msg_send![super(self), viewWillAppear: animated]; }
            if let Some(screen) = self.ivars().borrow().clone() {
                screen.restore_text();
            }
        }
    }

    unsafe impl UISearchControllerDelegate for SearchController {
        #[unsafe(method(willPresentSearchController:))]
        fn will_present(&self, _search: &UISearchController) {
            if let Some(screen) = self.ivars().borrow().clone()
                && matches!(*screen.state.borrow(), SearchState::Discovery)
            {
                *screen.state.borrow_mut() = SearchState::History;
                screen.show_history();
                screen.scroll_to_top();
            }
        }

        #[unsafe(method(didDismissSearchController:))]
        fn did_dismiss(&self, _search: &UISearchController) {
            if let Some(screen) = self.ivars().borrow().clone() {
                screen.restore_text();
            }
        }
    }

    unsafe impl UIBarPositioningDelegate for SearchController {}

    unsafe impl UISearchBarDelegate for SearchController {
        #[unsafe(method(searchBarSearchButtonClicked:))]
        fn search_pressed(&self, bar: &UISearchBar) {
            let field = bar.searchTextField();
            if field.markedTextRange().is_none() && let Some(screen) = self.ivars().borrow().clone() {
                screen.submit(field_text(&field));
            }
        }

        #[unsafe(method(searchBarCancelButtonClicked:))]
        fn cancel_pressed(&self, _bar: &UISearchBar) {
            if let Some(screen) = self.ivars().borrow().clone() {
                screen.cancel();
            }
        }
    }

);

impl Store {
    pub(crate) fn search_controller(
        self: &Rc<Self>,
        shelf: Option<Rc<Shelf>>,
        mtm: MainThreadMarker,
    ) -> (Retained<UIViewController>, Rc<SearchScreen>) {
        search_controller(self, shelf, mtm)
    }
}

fn search_controller(
    store: &Rc<Store>,
    shelf: Option<Rc<Shelf>>,
    mtm: MainThreadMarker,
) -> (Retained<UIViewController>, Rc<SearchScreen>) {
    let controller: Retained<SearchController> = unsafe {
        msg_send![
            super(SearchController::alloc(mtm).set_ivars(RefCell::new(None))),
            init
        ]
    };
    let (scroll, content) = page(
        &controller,
        &tr("Search"),
        23.0,
        insets(24.0, 32.0, 24.0, 32.0),
    );
    tab_title(&controller, &tr("Search"));
    controller.setDefinesPresentationContext(true);
    let search =
        UISearchController::initWithSearchResultsController(UISearchController::alloc(mtm), None);
    search.setObscuresBackgroundDuringPresentation(false);
    search.setHidesNavigationBarDuringPresentation(true);
    search.setAutomaticallyShowsCancelButton(true);
    search.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    search
        .searchBar()
        .setPlaceholder(Some(&NSString::from_str(&tr("Title or Author"))));
    let bar = search.searchBar();
    bar.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    let field = bar.searchTextField();
    let item = controller.navigationItem();
    item.setPreferredSearchBarPlacement(UINavigationItemSearchBarPlacement::Stacked);
    item.setSearchBarPlacementAllowsExternalIntegration(false);
    item.setHidesSearchBarWhenScrolling(false);
    item.setSearchController(Some(&search));

    let screen = Rc::new(SearchScreen {
        store: store.clone(),
        shelf: RefCell::new(shelf),
        owner: Weak::from(controller.as_super()),
        field: Weak::from(field.as_super()),
        search: Weak::from(&*search),
        scroll: Weak::from(&*scroll),
        content: Weak::from(&*content),
        library_results: vertical(8.0, mtm),
        store_results: vertical(12.0, mtm),
        library_limit: Cell::new(LIBRARY_PAGE_SIZE),
        state: RefCell::new(SearchState::Discovery),
        generation: Cell::new(0),
        discovery: RefCell::new(None),
        listed: RefCell::new(HashSet::new()),
    });
    *controller.ivars().borrow_mut() = Some(screen.clone());
    let weak = Rc::downgrade(&screen);
    field.addAction_forControlEvents(
        &action(
            move || {
                let Some(screen) = weak.upgrade() else {
                    return;
                };
                let Some(field) = screen.field.load() else {
                    return;
                };
                screen.edit(&field);
            },
            mtm,
        ),
        UIControlEvents::EditingChanged,
    );
    let weak = Rc::downgrade(&screen);
    field.addAction_forControlEvents(
        &action(
            move || {
                if let Some(screen) = weak.upgrade()
                    && let Some(search) = screen.search.load()
                    && !search.isActive()
                {
                    search.setActive(true);
                }
            },
            mtm,
        ),
        UIControlEvents::EditingDidBegin,
    );
    screen.load_discovery();
    (navigation(&controller, true).into_super(), screen)
}

impl SearchScreen {
    pub(crate) fn show_library(self: &Rc<Self>, shelf: Rc<Shelf>) {
        *self.shelf.borrow_mut() = Some(shelf);
        self.show_library_results();
    }

    fn scroll_to_top(&self) {
        if let Some(scroll) = self.scroll.load() {
            scroll.layoutIfNeeded();
            let inset = scroll.adjustedContentInset();
            scroll.setContentOffset(objc2_core_foundation::CGPoint::new(-inset.left, -inset.top));
        }
    }

    fn invalidate(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
    }

    fn restore_text(&self) {
        let Some(field) = self.field.load() else {
            return;
        };
        if field.isFirstResponder() {
            return;
        }
        let query = self.state.borrow().query().map(NSString::from_str);
        if field.text().as_deref() != query.as_deref() {
            field.setText(query.as_deref());
        }
    }

    fn cancel(self: &Rc<Self>) {
        self.invalidate();
        *self.state.borrow_mut() = SearchState::Discovery;
        if let Some(field) = self.field.load() {
            field.setText(None);
        }
        if let Some(search) = self.search.load() {
            search.setActive(false);
        }
        remove_content(&self.library_results);
        remove_content(&self.store_results);
        self.show_discovery();
        self.scroll_to_top();
    }

    fn edit(self: &Rc<Self>, field: &UITextField) {
        if field.markedTextRange().is_some() {
            return;
        }
        let text = field_text(field);
        let query = text.trim();
        let state = self.state.borrow();
        if matches!(*state, SearchState::Discovery) || query == state.query().unwrap_or("") {
            return;
        }
        drop(state);
        self.invalidate();
        if query.is_empty() {
            *self.state.borrow_mut() = SearchState::History;
            remove_content(&self.library_results);
            remove_content(&self.store_results);
            self.show_history();
        } else {
            *self.state.borrow_mut() = SearchState::Editing(query.to_owned());
            self.library_limit.set(LIBRARY_PAGE_SIZE);
            self.show_results();
        }
        self.scroll_to_top();
    }

    fn submit(self: &Rc<Self>, query: String) {
        let query = query.trim().to_owned();
        if query.is_empty() {
            return;
        }
        self.invalidate();
        if self.state.borrow().query() != Some(query.as_str()) {
            self.library_limit.set(LIBRARY_PAGE_SIZE);
        }
        *self.state.borrow_mut() = SearchState::Submitted(query.clone());
        if let Some(search) = self.search.load()
            && !search.isActive()
        {
            search.setActive(true);
        }
        if let Some(field) = self.field.load() {
            field.setText(Some(&NSString::from_str(&query)));
            field.resignFirstResponder();
        }
        let _ = self.store.update_history(|history| {
            history.queries.retain(|entry| entry != &query);
            history.queries.insert(0, query.clone());
            history.queries.truncate(15);
        });
        self.show_results();
        self.fetch(1);
        self.scroll_to_top();
    }

    fn show_results(self: &Rc<Self>) {
        let Some(content) = self.content.load() else {
            return;
        };
        remove_content(&content);
        remove_content(&self.store_results);
        self.show_library_results();
        content.addArrangedSubview(&self.library_results);
        if matches!(*self.state.borrow(), SearchState::Submitted(_)) {
            content.addArrangedSubview(&self.store_results);
        }
    }

    fn show_library_results(self: &Rc<Self>) {
        let Some(query) = self.state.borrow().query().map(NSString::from_str) else {
            return;
        };
        let shelf = self.shelf.borrow().clone();
        let section = &self.library_results;
        let mtm = section.mtm();
        remove_content(section);
        section.addArrangedSubview(&heading(&tr("Library"), 24.0, mtm));
        let mut matches = shelf
            .iter()
            .flat_map(|shelf| &shelf.books)
            .filter(|book| {
                book.file.is_some()
                    && (NSString::from_str(&book.title).localizedStandardContainsString(&query)
                        || book.author.as_deref().is_some_and(|author| {
                            NSString::from_str(author).localizedStandardContainsString(&query)
                        }))
            })
            .peekable();
        if matches.peek().is_none() {
            section.addArrangedSubview(&secondary(
                &tr("No matching books on this device."),
                15.0,
                mtm,
            ));
            return;
        }
        for book in matches.by_ref().take(self.library_limit.get()) {
            let thumbnail = crate::shelf::LIST_THUMBNAIL;
            let cover = crate::shelf::cover_view(book, CGRect::new(CGPoint::ZERO, thumbnail), mtm);
            let config = UIButtonConfiguration::plainButtonConfiguration(mtm);
            config.setContentInsets(insets(6.0, thumbnail.width + 16.0, 6.0, 0.0));
            config.setTitleAlignment(UIButtonConfigurationTitleAlignment::Leading);
            config.setTitleLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            config.setSubtitleLineBreakMode(NSLineBreakMode::ByTruncatingTail);
            config.setAttributedTitle(Some(&styled(
                &book.title,
                &UIFont::systemFontOfSize_weight(16.0, unsafe { UIFontWeightSemibold }),
                &UIColor::labelColor(),
            )));
            if let Some(author) = &book.author {
                config.setAttributedSubtitle(Some(&styled(
                    author,
                    &UIFont::systemFontOfSize(13.0),
                    &UIColor::secondaryLabelColor(),
                )));
            }
            let id = book.id.clone();
            let field = self.field.clone();
            let row = UIButton::buttonWithConfiguration_primaryAction(
                &config,
                Some(&action(
                    move || {
                        if let Some(field) = field.load() {
                            field.resignFirstResponder();
                        }
                        tabs::emit(ShellEvent::OpenBook(id.clone()));
                    },
                    mtm,
                )),
            );
            row.setContentHorizontalAlignment(UIControlContentHorizontalAlignment::Leading);
            row.heightAnchor()
                .constraintGreaterThanOrEqualToConstant(thumbnail.height)
                .setActive(true);
            cover.setUserInteractionEnabled(false);
            cover.setTranslatesAutoresizingMaskIntoConstraints(false);
            row.addSubview(&cover);
            let size = cover.frame().size;
            NSLayoutConstraint::activateConstraints(
                &NSArray::from_retained_slice(&[
                    cover.leadingAnchor().constraintEqualToAnchor_constant(
                        &row.leadingAnchor(),
                        (thumbnail.width - size.width) / 2.0,
                    ),
                    cover
                        .centerYAnchor()
                        .constraintEqualToAnchor(&row.centerYAnchor()),
                    cover.widthAnchor().constraintEqualToConstant(size.width),
                    cover.heightAnchor().constraintEqualToConstant(size.height),
                ]),
                mtm,
            );
            section.addArrangedSubview(&row);
        }
        if matches.next().is_some() {
            let weak = Rc::downgrade(self);
            section.addArrangedSubview(&button(
                &tr("Show More"),
                false,
                move || {
                    if let Some(screen) = weak.upgrade() {
                        screen
                            .library_limit
                            .set(screen.library_limit.get() + LIBRARY_PAGE_SIZE);
                        screen.show_library_results();
                    }
                },
                mtm,
            ));
        }
    }

    fn fetch(self: &Rc<Self>, page: u32) {
        let query = match &*self.state.borrow() {
            SearchState::Submitted(query) => query.clone(),
            _ => return,
        };
        let content = &self.store_results;
        let mtm = content.mtm();
        if page == 1 {
            self.listed.borrow_mut().clear();
            remove_content(content);
            content.addArrangedSubview(&heading(&tr("Book Store"), 24.0, mtm));
        } else if let Some(more) = content.arrangedSubviews().lastObject() {
            content.removeArrangedSubview(&more);
            more.removeFromSuperview();
        }
        let pending = padded(&loading(mtm), insets(16.0, 0.0, 16.0, 0.0));
        content.addArrangedSubview(&pending);
        let pending = Weak::from(pending.as_super());
        let generation = self.generation.get();
        let session = self.store.session();
        let domain = self.store.domain.clone();
        let screen = Rc::downgrade(self);
        self.store.run(
            move || {
                store::search(
                    &domain,
                    session.as_ref(),
                    &store::SearchRequest {
                        query: &query,
                        exact: false,
                        languages: &[],
                        extensions: &[],
                        year_from: None,
                        year_to: None,
                        order: store::SearchOrder::BestMatch,
                        page,
                        limit: 20,
                    },
                )
            },
            move |result| {
                let Some(screen) = screen.upgrade() else {
                    return;
                };
                if generation != screen.generation.get() {
                    return;
                }
                let Some(owner) = screen.owner.load() else {
                    return;
                };
                let content = &screen.store_results;
                if let Some(pending) = pending.load() {
                    content.removeArrangedSubview(&pending);
                    pending.removeFromSuperview();
                }
                match result {
                    Ok(results) if results.books.is_empty() && page == 1 => {
                        content.addArrangedSubview(&heading(&tr("No Results"), 25.0, mtm));
                        content.addArrangedSubview(&secondary(
                            &tr("Try a different title or author."),
                            16.0,
                            mtm,
                        ));
                    }
                    Ok(results) => {
                        let rows = vertical(12.0, mtm);
                        let siblings = Siblings::new();
                        for book in &results.books {
                            let key = format!(
                                "{}\n{}",
                                book.title.trim().to_lowercase(),
                                book.author.as_deref().unwrap_or("").trim().to_lowercase()
                            );
                            if !screen.listed.borrow_mut().insert(key) {
                                continue;
                            }
                            if rows.arrangedSubviews().count() > 0 {
                                rows.addArrangedSubview(&row_separator(mtm));
                            }
                            rows.addArrangedSubview(&book_row(
                                &screen.store,
                                &owner,
                                &siblings,
                                book,
                            ));
                        }
                        content.addArrangedSubview(&rows);
                        if let Some(next) = results.pagination.next_page.filter(|&next| next > page)
                        {
                            let weak = Rc::downgrade(&screen);
                            content.addArrangedSubview(&button(
                                &tr("Show More"),
                                false,
                                move || {
                                    if let Some(screen) = weak.upgrade() {
                                        screen.fetch(next);
                                    }
                                },
                                mtm,
                            ));
                        }
                    }
                    Err(_) => {
                        let error = vertical(10.0, mtm);
                        error.addArrangedSubview(&secondary(
                            &tr("Search couldn’t connect to the Book Store."),
                            16.0,
                            mtm,
                        ));
                        let weak = Rc::downgrade(&screen);
                        error.addArrangedSubview(&button(
                            &tr("Try Again"),
                            false,
                            move || {
                                if let Some(screen) = weak.upgrade() {
                                    screen.fetch(page);
                                }
                            },
                            mtm,
                        ));
                        content.addArrangedSubview(&error);
                    }
                }
            },
        );
    }

    fn show_history(self: &Rc<Self>) {
        let (Some(owner), Some(content)) = (self.owner.load(), self.content.load()) else {
            return;
        };
        let mtm = owner.mtm();
        remove_content(&content);
        let history = self.store.history.borrow();
        for (title, viewed, empty) in [
            ("Recently Searched", false, history.queries.is_empty()),
            ("Recently Viewed", true, history.viewed.is_empty()),
        ] {
            let section = vertical(13.0, mtm);
            let header = horizontal(10.0, mtm);
            header.addArrangedSubview(&heading(&tr(title), 24.0, mtm));
            section.addArrangedSubview(&header);
            if empty {
                let message = if viewed {
                    "No books viewed yet."
                } else {
                    "No searches yet."
                };
                section.addArrangedSubview(&secondary(&tr(message), 15.0, mtm));
            } else {
                let weak = Rc::downgrade(self);
                let clear = button(
                    &tr("Clear"),
                    false,
                    move || {
                        let Some(screen) = weak.upgrade() else {
                            return;
                        };
                        let result = screen.store.update_history(|history| {
                            if viewed {
                                history.viewed.clear();
                            } else {
                                history.queries.clear();
                            }
                        });
                        if result.is_ok() {
                            screen.show_history();
                        } else if let Some(owner) = screen.owner.load() {
                            alert(
                                &owner,
                                &tr("Couldn’t Clear History"),
                                &tr("Please try again."),
                            );
                        }
                    },
                    mtm,
                );
                if let Some(config) = clear.configuration() {
                    config.setContentInsets(insets(0.0, 0.0, 0.0, 0.0));
                    let font =
                        UIFont::systemFontOfSize_weight(15.0, unsafe { UIFontWeightRegular });
                    config.setAttributedTitle(Some(&styled(
                        &tr("Clear"),
                        &font,
                        &UIColor::labelColor(),
                    )));
                    clear.setConfiguration(Some(&config));
                }
                clear.setContentHorizontalAlignment(UIControlContentHorizontalAlignment::Trailing);
                clear
                    .widthAnchor()
                    .constraintEqualToConstant(52.0)
                    .setActive(true);
                clear
                    .heightAnchor()
                    .constraintEqualToConstant(36.0)
                    .setActive(true);
                header.addArrangedSubview(&clear);
                if viewed {
                    let siblings = Siblings::new();
                    for book in &history.viewed {
                        section.addArrangedSubview(&book_row(
                            &self.store,
                            &owner,
                            &siblings,
                            &book.summary(),
                        ));
                    }
                } else {
                    for query in &history.queries {
                        section.addArrangedSubview(&self.query_button(query, mtm));
                    }
                }
            }
            content.addArrangedSubview(&section);
        }
    }

    fn query_button(self: &Rc<Self>, query: &str, mtm: MainThreadMarker) -> Retained<UIButton> {
        let text = query.to_owned();
        let weak = Rc::downgrade(self);
        let configuration = UIButtonConfiguration::plainButtonConfiguration(mtm);
        let icon = symbol("magnifyingglass", 15.0).map(|image| {
            image.imageWithTintColor_renderingMode(
                &UIColor::secondaryLabelColor(),
                objc2_ui_kit::UIImageRenderingMode::AlwaysOriginal,
            )
        });
        configuration.setImage(icon.as_deref());
        configuration.setImagePadding(8.0);
        configuration.setContentInsets(insets(0.0, 5.0, 0.0, 0.0));
        configuration.setBaseForegroundColor(Some(&UIColor::labelColor()));
        configuration.setTitle(Some(&NSString::from_str(query)));
        let button = UIButton::buttonWithConfiguration_primaryAction(
            &configuration,
            Some(&action(
                move || {
                    if let Some(screen) = weak.upgrade() {
                        screen.submit(text.clone());
                    }
                },
                mtm,
            )),
        );
        button.setContentHorizontalAlignment(UIControlContentHorizontalAlignment::Leading);
        button
            .heightAnchor()
            .constraintEqualToConstant(42.0)
            .setActive(true);
        button
    }

    fn load_discovery(self: &Rc<Self>) {
        *self.discovery.borrow_mut() = None;
        self.show_discovery();
        let weak = Rc::downgrade(self);
        self.store.load_feed(catalog::Feed::Popular, move |result| {
            if let Some(screen) = weak.upgrade() {
                *screen.discovery.borrow_mut() = Some(result);
                if matches!(*screen.state.borrow(), SearchState::Discovery) {
                    screen.show_discovery();
                }
            }
        });
    }

    fn show_discovery(self: &Rc<Self>) {
        let (Some(owner), Some(content)) = (self.owner.load(), self.content.load()) else {
            return;
        };
        let mtm = owner.mtm();
        remove_content(&content);
        match self.discovery.borrow().as_ref() {
            None => {
                content.addArrangedSubview(&padded(&loading(mtm), insets(20.0, 0.0, 20.0, 0.0)))
            }
            Some(Err(_)) => {
                content.addArrangedSubview(&secondary(
                    &tr("Discovery couldn’t load. You can still search for a book."),
                    15.0,
                    mtm,
                ));
                let weak = Rc::downgrade(self);
                content.addArrangedSubview(&button(
                    &tr("Try Again"),
                    false,
                    move || {
                        if let Some(screen) = weak.upgrade() {
                            screen.load_discovery();
                        }
                    },
                    mtm,
                ));
            }
            Some(Ok(books)) => {
                if books.is_empty() {
                    content.addArrangedSubview(&secondary(&tr("No books available."), 15.0, mtm));
                    return;
                }
                let featured = vertical(10.0, mtm);
                featured.setDirectionalLayoutMargins(insets(14.0, 16.0, 16.0, 16.0));
                featured.setLayoutMarginsRelativeArrangement(true);
                featured.setBackgroundColor(Some(&UIColor::secondarySystemBackgroundColor()));
                featured.layer().setCornerRadius(18.0);
                featured.addArrangedSubview(&heading(&tr("Most Popular"), 23.0, mtm));
                let covers = horizontal(10.0, mtm);
                covers.setDistribution(objc2_ui_kit::UIStackViewDistribution::FillEqually);
                let siblings = Siblings::new();
                for book in books.iter().take(3) {
                    let tile = vertical(0.0, mtm);
                    let cover = cover_view(&self.store, book, 99.0, 119.0, mtm);
                    tile.setAlignment(UIStackViewAlignment::Center);
                    tile.addArrangedSubview(&cover);
                    book_hit_area(&self.store, &owner, &siblings, book, &cover, &tile);
                    covers.addArrangedSubview(&tile);
                }
                featured.addArrangedSubview(&covers);
                content.addArrangedSubview(&featured);
                if books.len() > 3 {
                    let discovery = vertical(13.0, mtm);
                    discovery.addArrangedSubview(&heading(&tr("Discover"), 26.0, mtm));
                    let siblings = Siblings::new();
                    for book in books.iter().skip(3).take(3) {
                        discovery.addArrangedSubview(&book_row(
                            &self.store,
                            &owner,
                            &siblings,
                            book,
                        ));
                    }
                    content.addArrangedSubview(&discovery);
                }
                let authors = vertical(7.0, mtm);
                authors.addArrangedSubview(&heading(&tr("Authors in Most Popular"), 24.0, mtm));
                let mut seen = HashSet::new();
                for author in books
                    .iter()
                    .filter_map(|book| book.author.as_deref())
                    .filter(|&author| seen.insert(author))
                    .take(5)
                {
                    authors.addArrangedSubview(&self.query_button(author, mtm));
                }
                if !seen.is_empty() {
                    content.addArrangedSubview(&authors);
                }
            }
        }
    }
}

#[cfg(debug_assertions)]
pub(super) fn debug_search(
    store: &Rc<Store>,
    query: &str,
    mtm: MainThreadMarker,
) -> (Retained<UIViewController>, impl FnOnce() + use<>) {
    let (nav, screen) = store.search_controller(None, mtm);
    let query = query.to_owned();
    let activate = move || {
        if query.is_empty() {
            if let Some(search) = screen.search.load() {
                search.setActive(true);
                search.searchBar().searchTextField().becomeFirstResponder();
            }
        } else {
            screen.submit(query);
        }
    };
    (nav, activate)
}

/// 两行之间的细线，从文字左缘开始（封面 52 + 间距 16），和 Apple 图书的搜索结果一样。
fn row_separator(mtm: MainThreadMarker) -> Retained<UIStackView> {
    let line = UIView::new(mtm);
    line.setBackgroundColor(Some(&UIColor::separatorColor()));
    line.heightAnchor()
        .constraintEqualToConstant(1.0 / 3.0)
        .setActive(true);
    padded(&line, insets(0.0, 68.0, 0.0, 0.0))
}
