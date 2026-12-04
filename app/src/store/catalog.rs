use std::cell::Cell;

use objc2_ui_kit::{UIAction, UIMenu};

use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Feed {
    Popular,
    Recommended,
}

impl Feed {
    fn title(self) -> &'static str {
        match self {
            Self::Popular => "Most Popular",
            Self::Recommended => "Recommended",
        }
    }

    fn fetch(self, domain: &str, session: Option<&Session>) -> anyhow::Result<Vec<BookSummary>> {
        match self {
            Self::Popular => store::most_popular(domain, None),
            Self::Recommended => store::recommended(
                domain,
                session.ok_or_else(|| anyhow::anyhow!("Sign in required"))?,
            ),
        }
    }
}

impl Store {
    pub(crate) fn storefront(self: &Rc<Self>, mtm: MainThreadMarker) -> Retained<UIViewController> {
        let controller = UIViewController::new(mtm);
        let (_, content) = page(
            &controller,
            "Book Store",
            29.0,
            insets(15.0, 24.0, 28.0, 24.0),
        );
        let nav = navigation(&controller, true);
        let owner = Weak::from(&*controller);
        let store = self.clone();
        controller
            .navigationItem()
            .setLeftBarButtonItem(Some(&bar_item(
                "Account",
                "person.crop.circle",
                move || {
                    if let Some(owner) = owner.load() {
                        store.present_account(&owner);
                    }
                },
                mtm,
            )));

        storefront(self, &controller, &content);
        let signed_in = Cell::new(self.session().is_some());
        let owner = Weak::from(&*controller);
        let content = Weak::from(&*content);
        let store = Rc::downgrade(self);
        self.observe_account(&controller, move || {
            if let (Some(store), Some(owner), Some(content)) =
                (store.upgrade(), owner.load(), content.load())
            {
                let current = store.session().is_some();
                if signed_in.replace(current) != current {
                    storefront(&store, &owner, &content);
                }
            }
        });
        nav.into_super()
    }
}

fn storefront(store: &Rc<Store>, controller: &UIViewController, content: &UIStackView) {
    let mtm = controller.mtm();
    remove_content(content);
    let mut feeds = vec![Feed::Popular];
    if store.session().is_some() {
        feeds.push(Feed::Recommended);
    }

    let items: Vec<Retained<objc2_ui_kit::UIMenuElement>> = feeds
        .iter()
        .map(|&feed| {
            let store = store.clone();
            let owner = Weak::from(controller);
            let handler = block2::RcBlock::new(move |_: std::ptr::NonNull<UIAction>| {
                if let Some(owner) = owner.load() {
                    push_feed(&store, &owner, feed);
                }
            });
            let item = unsafe {
                UIAction::actionWithTitle_image_identifier_handler(
                    &NSString::from_str(feed.title()),
                    None,
                    None,
                    block2::RcBlock::as_ptr(&handler),
                    mtm,
                )
            };
            item.into_super()
        })
        .collect();
    let menu = UIMenu::menuWithChildren(&NSArray::from_retained_slice(&items), mtm);
    controller
        .navigationItem()
        .setRightBarButtonItem(Some(&UIBarButtonItem::initWithTitle_menu(
            UIBarButtonItem::alloc(mtm),
            Some(&NSString::from_str("Sections")),
            Some(&menu),
        )));

    for feed in feeds {
        let section = vertical(11.0, mtm);
        let header = horizontal(12.0, mtm);
        header.addArrangedSubview(&heading(feed.title(), 28.0, mtm));
        let owner = Weak::from(controller);
        let open_store = store.clone();
        let see_all = button(
            "See All",
            false,
            move || {
                if let Some(owner) = owner.load() {
                    push_feed(&open_store, &owner, feed);
                }
            },
            mtm,
        );
        see_all
            .widthAnchor()
            .constraintEqualToConstant(87.0)
            .setActive(true);
        header.addArrangedSubview(&see_all);
        section.addArrangedSubview(&header);
        let books = vertical(16.0, mtm);
        section.addArrangedSubview(&books);
        content.addArrangedSubview(&section);
        load_feed(store, controller, &books, feed, true);
    }
}

#[cfg(debug_assertions)]
pub(super) fn show_popular(store: &Rc<Store>, nav: &UIViewController) {
    if let Some(controller) = nav
        .downcast_ref::<UINavigationController>()
        .and_then(|nav| nav.topViewController())
    {
        push_feed(store, &controller, Feed::Popular);
    }
}

fn push_feed(store: &Rc<Store>, from: &UIViewController, feed: Feed) {
    let mtm = from.mtm();
    let Some(nav) = from.navigationController() else {
        return;
    };
    let controller = UIViewController::new(mtm);
    let (_, content) = page(
        &controller,
        feed.title(),
        15.0,
        insets(16.0, 24.0, 28.0, 24.0),
    );
    nav.pushViewController_animated(&controller, true);
    load_feed(store, &controller, &content, feed, false);
}

fn load_feed(
    store: &Rc<Store>,
    controller: &UIViewController,
    content: &UIStackView,
    feed: Feed,
    preview: bool,
) {
    remove_content(content);
    content.addArrangedSubview(&loading(controller.mtm()));
    let domain = store.domain.clone();
    let session = store.session();
    let owner = Weak::from(controller);
    let target = Weak::from(content);
    let screen_store = store.clone();
    store.run(
        move || feed.fetch(&domain, session.as_ref()),
        move |result| {
            let (Some(owner), Some(content)) = (owner.load(), target.load()) else {
                return;
            };
            let mtm = owner.mtm();
            remove_content(&content);
            match result {
                Ok(books) if books.is_empty() => {
                    content.addArrangedSubview(&secondary("No books available.", 16.0, mtm));
                }
                Ok(books) if preview => {
                    content.addArrangedSubview(&shelf(
                        &screen_store,
                        &owner,
                        &books[..books.len().min(10)],
                        118.0,
                    ));
                    if feed == Feed::Popular {
                        let next = vertical(14.0, mtm);
                        next.addArrangedSubview(&heading("From the charts", 23.0, mtm));
                        for book in books.iter().skip(1).take(4) {
                            next.addArrangedSubview(&book_row(&screen_store, &owner, book));
                        }
                        content.addArrangedSubview(&next);
                    }
                }
                Ok(books) => {
                    let list = FeedList {
                        store: screen_store,
                        owner: Weak::from(&*owner),
                        content: Weak::from(&*content),
                        books,
                        displayed: Cell::new(0),
                    };
                    Rc::new(list).append();
                }
                Err(_) => {
                    content.addArrangedSubview(&secondary(
                        "This section couldn’t load.",
                        16.0,
                        mtm,
                    ));
                    let owner = Weak::from(&*owner);
                    let content_weak = Weak::from(&*content);
                    content.addArrangedSubview(&button(
                        "Try Again",
                        false,
                        move || {
                            if let (Some(owner), Some(content)) =
                                (owner.load(), content_weak.load())
                            {
                                load_feed(&screen_store, &owner, &content, feed, preview);
                            }
                        },
                        mtm,
                    ));
                }
            }
        },
    );
}

struct FeedList {
    store: Rc<Store>,
    owner: Weak<UIViewController>,
    content: Weak<UIStackView>,
    books: Vec<BookSummary>,
    displayed: Cell<usize>,
}

impl FeedList {
    fn append(self: &Rc<Self>) {
        let (Some(owner), Some(content)) = (self.owner.load(), self.content.load()) else {
            return;
        };
        let mtm = owner.mtm();
        let first = self.displayed.get();
        if first != 0
            && let Some(more) = content.arrangedSubviews().lastObject()
        {
            content.removeArrangedSubview(&more);
            more.removeFromSuperview();
        }
        let end = (first + 24).min(self.books.len());
        for book in &self.books[first..end] {
            content.addArrangedSubview(&book_row(&self.store, &owner, book));
        }
        self.displayed.set(end);
        if end < self.books.len() {
            let list = self.clone();
            content.addArrangedSubview(&button("Show More", false, move || list.append(), mtm));
        }
    }
}
