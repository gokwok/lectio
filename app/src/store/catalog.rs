use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, define_class, msg_send};
use objc2_ui_kit::{
    NSDirectionalRectEdge, UIAction, UIImageRenderingMode, UIMenu, UIScrollViewDelegate,
};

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

#[derive(Clone, Copy)]
struct FeedTitle {
    feed: Feed,
    collapsed: bool,
}

define_class!(
    #[unsafe(super(UIViewController))]
    #[name = "LectioStoreFeedController"]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<Option<FeedTitle>>]
    struct FeedController;

    unsafe impl NSObjectProtocol for FeedController {}

    unsafe impl UIScrollViewDelegate for FeedController {
        #[unsafe(method(scrollViewDidScroll:))]
        fn did_scroll(&self, scroll: &UIScrollView) {
            let Some(mut title) = self.ivars().get() else {
                return;
            };
            let collapsed = scroll.contentOffset().y + scroll.adjustedContentInset().top >= 53.0;
            if title.collapsed != collapsed {
                title.collapsed = collapsed;
                self.ivars().set(Some(title));
                let label = collapsed.then(|| NSString::from_str(title.feed.title()));
                self.navigationItem().setTitle(label.as_deref());
            }
        }
    }
);

impl Store {
    pub(crate) fn storefront(self: &Rc<Self>, mtm: MainThreadMarker) -> Retained<UIViewController> {
        let controller = UIViewController::new(mtm);
        let (_, content) = page(
            &controller,
            "Book Store",
            29.0,
            insets(22.0, 0.0, 28.0, 0.0),
        );
        tab_title(&controller, "Book Store");
        let nav = navigation(&controller, true);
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
        let section = vertical(12.0, mtm);
        let header = vertical(2.0, mtm);
        let config = UIButtonConfiguration::plainButtonConfiguration(mtm);
        let title = styled(
            feed.title(),
            &serif_font(26.0, unsafe { UIFontWeightBold }),
            &UIColor::labelColor(),
        );
        config.setAttributedTitle(Some(&title));
        let chevron = symbol("chevron.right", 10.0).map(|image| {
            image.imageWithTintColor_renderingMode(
                &UIColor::tertiaryLabelColor(),
                UIImageRenderingMode::AlwaysOriginal,
            )
        });
        config.setImage(chevron.as_deref());
        config.setImagePlacement(NSDirectionalRectEdge::Trailing);
        config.setImagePadding(5.0);
        config.setContentInsets(insets(0.0, 0.0, 0.0, 0.0));
        let owner = Weak::from(controller);
        let open_store = store.clone();
        let open = UIButton::buttonWithConfiguration_primaryAction(
            &config,
            Some(&action(
                move || {
                    if let Some(owner) = owner.load() {
                        push_feed(&open_store, &owner, feed);
                    }
                },
                mtm,
            )),
        );
        open.setContentHorizontalAlignment(UIControlContentHorizontalAlignment::Leading);
        header.addArrangedSubview(&open);
        if feed == Feed::Popular {
            header.addArrangedSubview(&secondary("Popular books on Z-Library", 15.0, mtm));
        }
        section.addArrangedSubview(&padded(&header, insets(0.0, 32.0, 0.0, 32.0)));
        let books = vertical(16.0, mtm);
        section.addArrangedSubview(&books);
        content.addArrangedSubview(&section);
        load_feed(store, controller, &books, feed, None);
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
    let controller: Retained<FeedController> = unsafe {
        msg_send![
            super(FeedController::alloc(mtm).set_ivars(Cell::new(None))),
            init
        ]
    };
    let (scroll, content) = page(&controller, "", 40.0, insets(7.0, 0.0, 32.0, 0.0));
    controller
        .navigationItem()
        .setLargeTitleDisplayMode(UINavigationItemLargeTitleDisplayMode::Never);
    unsafe { scroll.setDelegate(Some(ProtocolObject::from_ref(&*controller))) };
    nav.pushViewController_animated(&controller, true);
    load_feed(store, &controller, &content, feed, Some(&scroll));
}

fn load_feed(
    store: &Rc<Store>,
    controller: &UIViewController,
    content: &UIStackView,
    feed: Feed,
    section_scroll: Option<&UIScrollView>,
) {
    let mtm = controller.mtm();
    remove_content(content);
    if let Some(scroll) = section_scroll {
        page_loading(scroll, content);
    } else {
        content.addArrangedSubview(&padded(&loading(mtm), insets(24.0, 0.0, 24.0, 0.0)));
    }
    let domain = store.domain.clone();
    let session = store.session();
    let owner = Weak::from(controller);
    let target = Weak::from(content);
    let section_scroll = section_scroll.map(Weak::from);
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
                    let empty = secondary("No books available.", 16.0, mtm);
                    content.addArrangedSubview(&padded(&empty, insets(0.0, 32.0, 0.0, 32.0)));
                }
                Ok(books) if section_scroll.is_none() => {
                    content.addArrangedSubview(&shelf(
                        &screen_store,
                        &owner,
                        &books[..books.len().min(10)],
                        180.0,
                    ));
                }
                Ok(books) => {
                    let title = padded(
                        &heading(feed.title(), 38.0, mtm),
                        insets(0.0, 32.0, 0.0, 32.0),
                    );
                    content.addArrangedSubview(&title);
                    content.setCustomSpacing_afterView(28.0, &title);
                    if let Some(controller) = owner.downcast_ref::<FeedController>() {
                        controller.ivars().set(Some(FeedTitle {
                            feed,
                            collapsed: false,
                        }));
                    }
                    Rc::new(FeedPage {
                        store: screen_store,
                        owner: Weak::from(&*owner),
                        content: Weak::from(&*content),
                        books,
                        feed,
                        displayed: Cell::new(0),
                    })
                    .append();
                }
                Err(_) => {
                    let error = vertical(10.0, mtm);
                    error.addArrangedSubview(&secondary("This section couldn’t load.", 16.0, mtm));
                    let owner = Weak::from(&*owner);
                    let content_weak = Weak::from(&*content);
                    error.addArrangedSubview(&button(
                        "Try Again",
                        false,
                        move || {
                            if let (Some(owner), Some(content)) =
                                (owner.load(), content_weak.load())
                            {
                                let scroll = section_scroll.as_ref().and_then(Weak::load);
                                load_feed(&screen_store, &owner, &content, feed, scroll.as_deref());
                            }
                        },
                        mtm,
                    ));
                    content.addArrangedSubview(&padded(&error, insets(0.0, 32.0, 0.0, 32.0)));
                }
            }
        },
    );
}

struct FeedPage {
    store: Rc<Store>,
    owner: Weak<UIViewController>,
    content: Weak<UIStackView>,
    books: Vec<BookSummary>,
    feed: Feed,
    displayed: Cell<usize>,
}

impl FeedPage {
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
        for (index, books) in self.books[first..end].chunks(12).enumerate() {
            let start = first + index * 12;
            let label = match self.feed {
                Feed::Popular => format!("Ranks {}–{}", start + 1, start + books.len()),
                Feed::Recommended => format!("Books {}–{}", start + 1, start + books.len()),
            };
            let section = vertical(15.0, mtm);
            section.addArrangedSubview(&padded(
                &heading(&label, 21.0, mtm),
                insets(0.0, 32.0, 0.0, 32.0),
            ));
            section.addArrangedSubview(&shelf(&self.store, &owner, books, 180.0));
            content.addArrangedSubview(&section);
        }
        self.displayed.set(end);
        if end < self.books.len() {
            let page = self.clone();
            content.addArrangedSubview(&button("Show More", false, move || page.append(), mtm));
        }
    }
}
