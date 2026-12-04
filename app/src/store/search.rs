use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{ClassType, DefinedClass, define_class, msg_send};
use objc2_ui_kit::{
    UIBarPositioningDelegate, UINavigationItemSearchBarPlacement, UISearchBar, UISearchBarDelegate,
    UISearchController, UISearchControllerDelegate, UITextField, UITextInput,
};

use super::*;
use crate::native::field_text;

struct SearchScreen {
    store: Rc<Store>,
    owner: Weak<UIViewController>,
    field: Weak<UITextField>,
    search: Weak<UISearchController>,
    scroll: Weak<UIScrollView>,
    content: Weak<UIStackView>,
    active: Cell<bool>,
    generation: Cell<u64>,
    query: RefCell<String>,
    discovery: RefCell<Option<anyhow::Result<Vec<BookSummary>>>>,
}

define_class!(
    #[unsafe(super(UIViewController))]
    #[name = "LectioStoreSearchController"]
    #[thread_kind = MainThreadOnly]
    #[ivars = RefCell<Option<Rc<SearchScreen>>>]
    struct SearchController;

    unsafe impl NSObjectProtocol for SearchController {}

    unsafe impl UISearchControllerDelegate for SearchController {
        #[unsafe(method(willPresentSearchController:))]
        fn will_present(&self, _search: &UISearchController) {
            if let Some(screen) = self.ivars().borrow().clone() {
                screen.active.set(true);
                screen.show_history();
            }
        }

        #[unsafe(method(willDismissSearchController:))]
        fn will_dismiss(&self, _search: &UISearchController) {
            if let Some(screen) = self.ivars().borrow().clone() {
                screen.active.set(false);
                screen.invalidate();
                if let Some(field) = screen.field.load() {
                    field.setText(None);
                }
                screen.show_discovery();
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
            if let Some(screen) = self.ivars().borrow().as_ref()
                && let Some(search) = screen.search.load()
            {
                search.setActive(false);
            }
        }
    }

);

impl Store {
    pub(crate) fn search_controller(
        self: &Rc<Self>,
        mtm: MainThreadMarker,
    ) -> Retained<UIViewController> {
        let (nav, _) = search_controller(self, mtm);
        nav.into_super()
    }
}

fn search_controller(
    store: &Rc<Store>,
    mtm: MainThreadMarker,
) -> (Retained<UINavigationController>, Rc<SearchScreen>) {
    let controller: Retained<SearchController> = unsafe {
        msg_send![
            super(SearchController::alloc(mtm).set_ivars(RefCell::new(None))),
            init
        ]
    };
    let (scroll, content) = page(&controller, "Search", 17.0, insets(17.0, 24.0, 24.0, 24.0));
    controller.setDefinesPresentationContext(true);
    let search =
        UISearchController::initWithSearchResultsController(UISearchController::alloc(mtm), None);
    search.setObscuresBackgroundDuringPresentation(false);
    search.setHidesNavigationBarDuringPresentation(true);
    search.setAutomaticallyShowsCancelButton(true);
    search.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    search
        .searchBar()
        .setPlaceholder(Some(&NSString::from_str("Titles and authors")));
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
        owner: Weak::from(controller.as_super()),
        field: Weak::from(field.as_super()),
        search: Weak::from(&*search),
        scroll: Weak::from(&*scroll),
        content: Weak::from(&*content),
        active: Cell::new(false),
        generation: Cell::new(0),
        query: RefCell::new(String::new()),
        discovery: RefCell::new(None),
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
                if screen.active.get()
                    && field.markedTextRange().is_none()
                    && field_text(&field).trim().is_empty()
                {
                    screen.invalidate();
                    screen.show_history();
                }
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
    (navigation(&controller, true), screen)
}

impl SearchScreen {
    fn invalidate(&self) {
        self.generation.set(self.generation.get().wrapping_add(1));
        self.query.borrow_mut().clear();
    }

    fn submit(self: &Rc<Self>, query: String) {
        let query = query.trim().to_owned();
        if query.is_empty() {
            return;
        }
        if let Some(search) = self.search.load()
            && !search.isActive()
        {
            search.setActive(true);
        }
        self.active.set(true);
        if let Some(field) = self.field.load() {
            field.setText(Some(&NSString::from_str(&query)));
            field.resignFirstResponder();
        }
        self.invalidate();
        self.query.borrow_mut().clone_from(&query);
        let _ = self.store.update_history(|history| {
            history.queries.retain(|entry| entry != &query);
            history.queries.insert(0, query.clone());
            history.queries.truncate(15);
        });
        self.fetch(1);
    }

    fn fetch(self: &Rc<Self>, page: u32) {
        let Some(content) = self.content.load() else {
            return;
        };
        let mtm = content.mtm();
        if page == 1 {
            remove_content(&content);
            if let Some(scroll) = self.scroll.load() {
                scroll.scrollRectToVisible_animated(
                    objc2_core_foundation::CGRect::new(
                        objc2_core_foundation::CGPoint::ZERO,
                        objc2_core_foundation::CGSize::new(1.0, 1.0),
                    ),
                    false,
                );
            }
        } else if let Some(more) = content.arrangedSubviews().lastObject() {
            content.removeArrangedSubview(&more);
            more.removeFromSuperview();
        }
        let pending = loading(mtm);
        content.addArrangedSubview(&pending);
        let pending = Weak::from(&*pending);
        let generation = self.generation.get();
        let query = self.query.borrow().clone();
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
                if generation != screen.generation.get() || !screen.active.get() {
                    return;
                }
                let (Some(owner), Some(content)) = (screen.owner.load(), screen.content.load())
                else {
                    return;
                };
                if let Some(pending) = pending.load() {
                    content.removeArrangedSubview(&pending);
                    pending.removeFromSuperview();
                }
                match result {
                    Ok(results) if results.books.is_empty() && page == 1 => {
                        content.addArrangedSubview(&heading("No Results", 25.0, mtm));
                        content.addArrangedSubview(&secondary(
                            "Try a different title or author.",
                            16.0,
                            mtm,
                        ));
                    }
                    Ok(results) => {
                        if page == 1 {
                            content.addArrangedSubview(&heading("Books", 25.0, mtm));
                        }
                        for book in &results.books {
                            content.addArrangedSubview(&book_row(&screen.store, &owner, book));
                        }
                        if let Some(next) = results.pagination.next_page.filter(|&next| next > page)
                        {
                            let weak = Rc::downgrade(&screen);
                            content.addArrangedSubview(&button(
                                "Show More",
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
                            "Search couldn’t connect to the Book Store.",
                            16.0,
                            mtm,
                        ));
                        let weak = Rc::downgrade(&screen);
                        error.addArrangedSubview(&button(
                            "Try Again",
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
            let section = vertical(12.0, mtm);
            let header = horizontal(10.0, mtm);
            header.addArrangedSubview(&heading(title, 24.0, mtm));
            section.addArrangedSubview(&header);
            if empty {
                let message = if viewed {
                    "No books viewed yet."
                } else {
                    "No searches yet."
                };
                section.addArrangedSubview(&secondary(message, 15.0, mtm));
            } else {
                let weak = Rc::downgrade(self);
                let clear = button(
                    "Clear",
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
                            alert(&owner, "Couldn’t Clear History", "Please try again.");
                        }
                    },
                    mtm,
                );
                clear
                    .widthAnchor()
                    .constraintEqualToConstant(66.0)
                    .setActive(true);
                header.addArrangedSubview(&clear);
                if viewed {
                    for book in &history.viewed {
                        section.addArrangedSubview(&book_row(&self.store, &owner, &book.summary()));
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
        configuration.setImage(symbol("magnifyingglass", 14.0).as_deref());
        configuration.setImagePadding(9.0);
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
        button.setContentHorizontalAlignment(
            objc2_ui_kit::UIControlContentHorizontalAlignment::Leading,
        );
        button
    }

    fn load_discovery(self: &Rc<Self>) {
        *self.discovery.borrow_mut() = None;
        self.show_discovery();
        let domain = self.store.domain.clone();
        let weak = Rc::downgrade(self);
        self.store.run(
            move || store::most_popular(&domain, None),
            move |result| {
                if let Some(screen) = weak.upgrade() {
                    *screen.discovery.borrow_mut() = Some(result);
                    if !screen.active.get() {
                        screen.show_discovery();
                    }
                }
            },
        );
    }

    fn show_discovery(self: &Rc<Self>) {
        let (Some(owner), Some(content)) = (self.owner.load(), self.content.load()) else {
            return;
        };
        let mtm = owner.mtm();
        remove_content(&content);
        content.addArrangedSubview(&heading("Discover", 28.0, mtm));
        match self.discovery.borrow().as_ref() {
            None => content.addArrangedSubview(&loading(mtm)),
            Some(Err(_)) => {
                content.addArrangedSubview(&secondary(
                    "Discovery couldn’t load. You can still search for a book.",
                    15.0,
                    mtm,
                ));
                let weak = Rc::downgrade(self);
                content.addArrangedSubview(&button(
                    "Try Again",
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
                    content.addArrangedSubview(&secondary("No books available.", 15.0, mtm));
                    return;
                }
                let count = books.len().min(10);
                content.addArrangedSubview(&shelf(&self.store, &owner, &books[..count], 106.0));
                let authors = vertical(4.0, mtm);
                let mut seen = HashSet::new();
                for author in books
                    .iter()
                    .filter_map(|book| book.author.as_deref())
                    .filter(|&author| seen.insert(author))
                    .take(5)
                {
                    authors.addArrangedSubview(&self.query_button(author, mtm));
                }
                if authors.arrangedSubviews().count() > 0 {
                    content.addArrangedSubview(&heading("Popular Authors", 24.0, mtm));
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
    let (nav, screen) = search_controller(store, mtm);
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
    (nav.into_super(), activate)
}
