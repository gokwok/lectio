use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, define_class, msg_send};
use objc2_core_foundation::CGAffineTransform;
use objc2_ui_kit::{
    NSDirectionalRectEdge, NSLineBreakMode, UIAction, UIImageRenderingMode, UIMenu, UIMenuElement,
    UIScrollViewDelegate,
};

use super::*;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Feed {
    Popular,
    RecentlyAdded,
    Chinese,
    History,
    ScienceFiction,
    Recommended,
    Favorites,
    HorrorManga,
    Fiction,
    Mysteries,
}

const PUBLIC_FEEDS: [Feed; 5] = [
    Feed::RecentlyAdded,
    Feed::Popular,
    Feed::Chinese,
    Feed::History,
    Feed::ScienceFiction,
];

#[derive(Clone, Copy)]
struct HomeFeed {
    feed: Feed,
    title: &'static str,
    subtitle: Option<&'static str>,
    cover_width: f64,
}

const HOME_FEEDS: [HomeFeed; 7] = [
    HomeFeed {
        feed: Feed::Popular,
        title: "Current Bestsellers",
        subtitle: Some("See what’s popular right now."),
        cover_width: 180.0,
    },
    HomeFeed {
        feed: Feed::Recommended,
        title: "Recommended",
        subtitle: None,
        cover_width: 84.0,
    },
    HomeFeed {
        feed: Feed::RecentlyAdded,
        title: "Start Reading for Free",
        subtitle: None,
        cover_width: 180.0,
    },
    HomeFeed {
        feed: Feed::Favorites,
        title: "Customer Favorites",
        subtitle: None,
        cover_width: 180.0,
    },
    HomeFeed {
        feed: Feed::HorrorManga,
        title: "Horror Manga",
        subtitle: Some("Explore best-selling books in this genre."),
        cover_width: 84.0,
    },
    HomeFeed {
        feed: Feed::Fiction,
        title: "Read Fiction Bestsellers",
        subtitle: None,
        cover_width: 180.0,
    },
    HomeFeed {
        feed: Feed::Mysteries,
        title: "Read Popular Mysteries & Thrillers",
        subtitle: None,
        cover_width: 180.0,
    },
];

impl Feed {
    fn title(self) -> &'static str {
        match self {
            Self::Popular => "Most Popular",
            Self::RecentlyAdded => "Recently Added",
            Self::Chinese => "Popular in Chinese",
            Self::History => "History",
            Self::ScienceFiction => "Science Fiction",
            Self::Recommended => "Recommended",
            Self::Favorites => "Customer Favorites",
            Self::HorrorManga => "Horror Manga",
            Self::Fiction => "Read Fiction Bestsellers",
            Self::Mysteries => "Read Popular Mysteries & Thrillers",
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Self::Popular => "Popular books on Z-Library",
            Self::RecentlyAdded => "Newly added EPUBs on Z-Library",
            Self::Chinese => "Popular Chinese-language books",
            Self::History => "Popular results for “history”",
            Self::ScienceFiction => "Popular results for “science fiction”",
            Self::Recommended => "Suggestions from your Z-Library account",
            Self::Favorites => "Popular EPUBs on Z-Library",
            Self::HorrorManga => "Explore popular books in this genre.",
            Self::Fiction => "Popular fiction EPUBs on Z-Library",
            Self::Mysteries => "Popular mysteries and thrillers on Z-Library",
        }
    }

    fn fetch(self, domain: &str, session: Option<&Session>) -> anyhow::Result<Vec<BookSummary>> {
        use store::SearchOrder::{Date, Popular};

        let (query, languages, extensions, order): (&str, &[&str], &[&str], _) = match self {
            Self::Popular => return store::most_popular(domain, None),
            Self::Recommended => {
                return store::recommended(
                    domain,
                    session.ok_or_else(|| anyhow::anyhow!("Sign in required"))?,
                );
            }
            // The anonymous /eapi/book/recently response omits books. Date sorting
            // returns additions with a format filter, including an empty query.
            Self::RecentlyAdded => ("", &[], &["epub"], Date),
            Self::Chinese => ("", &["chinese"], &[], Popular),
            Self::History => ("history", &[], &[], Popular),
            Self::ScienceFiction => ("science fiction", &[], &[], Popular),
            Self::Favorites => ("", &[], &["epub"], Popular),
            Self::HorrorManga => ("Junji Ito", &["english"], &["epub"], Popular),
            Self::Fiction => ("bestselling novel", &["english"], &["epub"], Popular),
            Self::Mysteries => ("mystery thriller", &[], &["epub"], Popular),
        };
        store::search(
            domain,
            None,
            &store::SearchRequest {
                query,
                exact: false,
                languages,
                extensions,
                year_from: None,
                year_to: None,
                order,
                page: 1,
                limit: 48,
            },
        )
        .map(|page| page.books)
    }
}

pub(super) type FeedResult = Result<Rc<[BookSummary]>, ()>;
type FeedListener = Box<dyn FnOnce(FeedResult)>;

enum FeedState {
    Loading(Vec<FeedListener>),
    Ready(Rc<[BookSummary]>),
}

pub(super) struct Catalog {
    feeds: RefCell<HashMap<Feed, FeedState>>,
    recommendation_revision: Cell<u64>,
}

impl Catalog {
    pub(super) fn new() -> Self {
        Self {
            feeds: RefCell::new(HashMap::new()),
            recommendation_revision: Cell::new(0),
        }
    }

    pub(super) fn forget_recommendations(&self) {
        self.recommendation_revision
            .set(self.recommendation_revision.get() + 1);
        self.feeds.borrow_mut().remove(&Feed::Recommended);
    }
}

#[derive(Clone, Copy)]
struct FeedTitle {
    title: &'static str,
    collapsed: bool,
}

define_class!(
    #[unsafe(super(UIViewController))]
    #[name = "LectioStoreFeedController"]
    #[thread_kind = MainThreadOnly]
    #[ivars = Cell<Option<FeedTitle>>]
    struct FeedController;

    unsafe impl NSObjectProtocol for FeedController {}

    impl FeedController {
        #[unsafe(method(viewWillAppear:))]
        fn will_appear(&self, animated: bool) {
            unsafe { let _: () = msg_send![super(self), viewWillAppear: animated]; }
            if let Some(nav) = self.navigationController() {
                nav.setNavigationBarHidden_animated(false, animated);
            }
        }
    }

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
                let label = collapsed.then(|| NSString::from_str(title.title));
                self.navigationItem().setTitle(label.as_deref());
            }
        }
    }
);

impl Store {
    pub(super) fn load_feed(self: &Rc<Self>, feed: Feed, done: impl FnOnce(FeedResult) + 'static) {
        let session = if feed == Feed::Recommended {
            let Some(session) = self.session() else {
                done(Err(()));
                return;
            };
            Some(session)
        } else {
            None
        };
        let mut feeds = self.catalog.feeds.borrow_mut();
        match feeds.get_mut(&feed) {
            Some(FeedState::Ready(books)) => {
                let books = books.clone();
                drop(feeds);
                done(Ok(books));
                return;
            }
            Some(FeedState::Loading(listeners)) => {
                listeners.push(Box::new(done));
                return;
            }
            None => {
                feeds.insert(feed, FeedState::Loading(vec![Box::new(done)]));
            }
        }
        drop(feeds);

        let domain = self.domain.clone();
        let store = Rc::downgrade(self);
        let revision = self.catalog.recommendation_revision.get();
        self.run(
            move || feed.fetch(&domain, session.as_ref()),
            move |result| {
                let Some(store) = store.upgrade() else {
                    return;
                };
                if feed == Feed::Recommended
                    && store.catalog.recommendation_revision.get() != revision
                {
                    return;
                }
                let result: FeedResult = result.map(Rc::from).map_err(|_| ());
                let mut feeds = store.catalog.feeds.borrow_mut();
                let Some(FeedState::Loading(listeners)) = feeds.remove(&feed) else {
                    return;
                };
                if let Ok(books) = &result {
                    feeds.insert(feed, FeedState::Ready(books.clone()));
                }
                drop(feeds);
                for listener in listeners {
                    listener(result.clone());
                }
            },
        );
    }

    pub(crate) fn storefront(self: &Rc<Self>, mtm: MainThreadMarker) -> Retained<UIViewController> {
        let controller = UIViewController::new(mtm);
        let (scroll, content) = page(&controller, "Book Store", 0.0, insets(36.0, 0.0, 28.0, 0.0));
        tab_title(&controller, "Book Store");
        let nav = navigation(&controller, true);
        let indicator = page_loading(&scroll, &content);
        let overview = vertical(40.0, mtm);
        overview.setHidden(true);
        content.addSubview(&overview);
        let (hero, [popular_artwork, chinese_artwork]) = hero_rail(self, &controller);
        overview.addArrangedSubview(&hero);
        overview.setCustomSpacing_afterView(58.0, &hero);
        for feed in PUBLIC_FEEDS {
            let spacing = if feed == Feed::RecentlyAdded {
                22.0
            } else {
                12.0
            };
            let section = vertical(spacing, mtm);
            overview.addArrangedSubview(&section);
            let artwork = match feed {
                Feed::Popular => Some(Weak::from(&*popular_artwork)),
                Feed::Chinese => Some(Weak::from(&*chinese_artwork)),
                _ => None,
            };
            preview(self, &controller, &section, feed, artwork);
        }
        for feed in [Feed::Popular, Feed::RecentlyAdded] {
            let indicator = Weak::from(&*indicator);
            let overview = Weak::from(&*overview);
            let content = Weak::from(&*content);
            self.load_feed(feed, move |_| {
                if let (Some(indicator), Some(overview), Some(content)) =
                    (indicator.load(), overview.load(), content.load())
                    && indicator.superview().is_some()
                {
                    indicator.removeFromSuperview();
                    overview.setHidden(false);
                    content.addArrangedSubview(&overview);
                }
            });
        }

        let recommendations = vertical(12.0, mtm);
        overview.addArrangedSubview(&recommendations);
        let update = |store: &Rc<Self>, owner: &UIViewController, section: &UIStackView| {
            let signed_in = store.session().is_some();
            sections_menu(store, owner, signed_in);
            section.setHidden(!signed_in);
            remove_content(section);
            if signed_in {
                preview(store, owner, section, Feed::Recommended, None);
            }
        };
        update(self, &controller, &recommendations);
        let revision = Cell::new(self.catalog.recommendation_revision.get());
        let owner = Weak::from(&*controller);
        let recommendations = Weak::from(&*recommendations);
        let store = Rc::downgrade(self);
        self.observe_account(&controller, move || {
            let (Some(store), Some(owner), Some(recommendations)) =
                (store.upgrade(), owner.load(), recommendations.load())
            else {
                return;
            };
            let current = store.catalog.recommendation_revision.get();
            if revision.replace(current) != current {
                update(&store, &owner, &recommendations);
            }
        });
        nav.into_super()
    }

    pub(crate) fn home_shelves(
        self: &Rc<Self>,
        controller: &UIViewController,
        relayout: impl Fn() + 'static,
    ) -> Retained<UIStackView> {
        let mtm = controller.mtm();
        let shelves = vertical(49.0, mtm);
        let relayout: Rc<dyn Fn()> = Rc::new(relayout);
        for shelf in HOME_FEEDS {
            let section = vertical(18.0, mtm);
            shelves.addArrangedSubview(&section);
            home_shelf(self, controller, &section, shelf, &relayout);
            if shelf.feed != Feed::Recommended {
                continue;
            }
            let revision = Cell::new(self.catalog.recommendation_revision.get());
            let controller_ref = Weak::from(controller);
            let section = Weak::from(&*section);
            let store = Rc::downgrade(self);
            let relayout = relayout.clone();
            self.observe_account(controller, move || {
                let (Some(store), Some(controller), Some(section)) =
                    (store.upgrade(), controller_ref.load(), section.load())
                else {
                    return;
                };
                let current = store.catalog.recommendation_revision.get();
                if revision.replace(current) != current {
                    home_shelf(&store, &controller, &section, shelf, &relayout);
                }
            });
        }
        shelves
    }
}

fn home_shelf(
    store: &Rc<Store>,
    controller: &UIViewController,
    section: &UIStackView,
    shelf: HomeFeed,
    relayout: &Rc<dyn Fn()>,
) {
    remove_content(section);
    let available = shelf.feed != Feed::Recommended || store.session().is_some();
    section.setHidden(!available);
    if !available {
        relayout();
        return;
    }
    let mtm = controller.mtm();
    let header = vertical(2.0, mtm);
    let heading = feed_heading(store, controller, shelf.feed, shelf.title);
    heading
        .heightAnchor()
        .constraintEqualToConstant(if shelf.feed == Feed::Mysteries {
            62.0
        } else {
            31.0
        })
        .setActive(true);
    header.addArrangedSubview(&heading);
    if let Some(subtitle) = shelf.subtitle {
        let subtitle = secondary(subtitle, 15.0, mtm);
        subtitle
            .heightAnchor()
            .constraintEqualToConstant(20.0)
            .setActive(true);
        header.addArrangedSubview(&subtitle);
    }
    let right = if shelf.feed == Feed::Mysteries {
        115.0
    } else {
        32.0
    };
    section.addArrangedSubview(&padded(&header, insets(0.0, 32.0, 0.0, right)));
    let pending = padded(&loading(mtm), insets(16.0, 0.0, 16.0, 0.0));
    section.addArrangedSubview(&pending);
    relayout();
    let owner = Weak::from(controller);
    let target = Weak::from(section);
    let pending = Weak::from(&*pending);
    let screen_store = Rc::downgrade(store);
    let relayout = relayout.clone();
    store.load_feed(shelf.feed, move |result| {
        let (Some(store), Some(controller), Some(section), Some(pending)) = (
            screen_store.upgrade(),
            owner.load(),
            target.load(),
            pending.load(),
        ) else {
            return;
        };
        pending.removeFromSuperview();
        match result {
            Ok(books) if !books.is_empty() => {
                let width = shelf.cover_width;
                let height = (width * 1.5).round();
                let (rail, row) = cover_rail(height, 16.0, mtm);
                rail.setClipsToBounds(true);
                rail.setContentInsetAdjustmentBehavior(
                    objc2_ui_kit::UIScrollViewContentInsetAdjustmentBehavior::Never,
                );
                rail.setScrollsToTop(false);
                for book in books
                    .iter()
                    .filter(|book| book.cover_url.is_some())
                    .take(12)
                {
                    let tile = vertical(0.0, mtm);
                    let cover = cover_view(&store, book, width, height, CoverStyle::Fill, mtm);
                    tile.addArrangedSubview(&cover);
                    book_hit_area(&store, &controller, book, &cover, &tile);
                    row.addArrangedSubview(&tile);
                }
                section.addArrangedSubview(&rail);
            }
            Ok(_) => section.setHidden(true),
            Err(()) => {
                let retry = relayout.clone();
                feed_status(
                    &section,
                    "This section couldn’t load.",
                    Some(Box::new(move || {
                        if let (Some(owner), Some(section)) = (owner.load(), target.load()) {
                            home_shelf(&store, &owner, &section, shelf, &retry);
                        }
                    })),
                );
            }
        }
        relayout();
    });
}

fn sections_menu(store: &Rc<Store>, controller: &UIViewController, signed_in: bool) {
    let mtm = controller.mtm();
    let items: Vec<Retained<UIMenuElement>> = PUBLIC_FEEDS
        .into_iter()
        .chain(signed_in.then_some(Feed::Recommended))
        .map(|feed| {
            let store = store.clone();
            let owner = Weak::from(controller);
            let handler = block2::RcBlock::new(move |_: std::ptr::NonNull<UIAction>| {
                if let Some(owner) = owner.load() {
                    push_feed(&store, &owner, feed, feed.title());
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
}

fn hero_rail(
    store: &Rc<Store>,
    controller: &UIViewController,
) -> (Retained<UIScrollView>, [Retained<UIView>; 2]) {
    let mtm = controller.mtm();
    let (scroll, row) = cover_rail(346.0, 16.0, mtm);
    let cards = [
        (Feed::Popular, "SEE THE LIST", (0.19, 0.15, 0.27)),
        (Feed::Chinese, "LANGUAGE COLLECTION", (0.28, 0.15, 0.15)),
    ];
    let artwork = cards.map(|(feed, eyebrow, (r, g, b))| {
        let card = UIButton::new(mtm);
        card.setBackgroundColor(Some(&UIColor::colorWithRed_green_blue_alpha(r, g, b, 1.0)));
        card.layer().setCornerRadius(18.0);
        card.setClipsToBounds(true);
        card.setAccessibilityLabel(Some(&NSString::from_str(feed.title())), mtm);
        let owner = Weak::from(controller);
        let open_store = store.clone();
        card.addAction_forControlEvents(
            &action(
                move || {
                    if let Some(owner) = owner.load() {
                        push_feed(&open_store, &owner, feed, feed.title());
                    }
                },
                mtm,
            ),
            UIControlEvents::PrimaryActionTriggered,
        );
        row.addArrangedSubview(&card);

        let artwork = UIView::new(mtm);
        artwork.setUserInteractionEnabled(false);
        artwork.setTranslatesAutoresizingMaskIntoConstraints(false);
        card.addSubview(&artwork);

        let copy = vertical(9.0, mtm);
        copy.setTranslatesAutoresizingMaskIntoConstraints(false);
        copy.setUserInteractionEnabled(false);
        let muted = UIColor::colorWithWhite_alpha(1.0, 0.76);
        let eyebrow = label(eyebrow, 11.0, unsafe { UIFontWeightSemibold }, &muted, mtm);
        let title = heading(feed.title(), 35.0, mtm);
        unsafe { title.setTextColor(Some(&UIColor::whiteColor())) };
        copy.addArrangedSubview(&eyebrow);
        copy.addArrangedSubview(&title);
        card.addSubview(&copy);
        activate(
            &[
                card.widthAnchor().constraintEqualToAnchor_constant(
                    &scroll.frameLayoutGuide().widthAnchor(),
                    -64.0,
                ),
                card.heightAnchor()
                    .constraintEqualToAnchor(&row.heightAnchor()),
                artwork
                    .topAnchor()
                    .constraintEqualToAnchor(&card.topAnchor()),
                artwork
                    .bottomAnchor()
                    .constraintEqualToAnchor(&card.bottomAnchor()),
                artwork
                    .leadingAnchor()
                    .constraintEqualToAnchor(&card.leadingAnchor()),
                artwork
                    .trailingAnchor()
                    .constraintEqualToAnchor(&card.trailingAnchor()),
                copy.leadingAnchor()
                    .constraintEqualToAnchor_constant(&card.leadingAnchor(), 25.0),
                copy.bottomAnchor()
                    .constraintEqualToAnchor_constant(&card.bottomAnchor(), -34.0),
                copy.widthAnchor()
                    .constraintEqualToAnchor_multiplier(&card.widthAnchor(), 0.48),
            ],
            mtm,
        );

        artwork
    });
    (scroll, artwork)
}

fn fill_hero(store: &Rc<Store>, artwork: &UIView, books: &[BookSummary]) {
    let mtm = artwork.mtm();
    for (book, (trailing, top, angle, opacity)) in
        books.iter().filter(|book| book.cover_url.is_some()).zip([
            (98.0, 32.0, -0.20_f64, 0.85),
            (8.0, 13.0, 0.18, 0.78),
            (32.0, 151.0, 0.11, 1.0),
        ])
    {
        let cover = cover_view(store, book, 116.0, 172.0, CoverStyle::Fill, mtm);
        cover.setAlpha(opacity);
        cover.setTranslatesAutoresizingMaskIntoConstraints(false);
        artwork.addSubview(&cover);
        activate(
            &[
                cover
                    .trailingAnchor()
                    .constraintEqualToAnchor_constant(&artwork.trailingAnchor(), -trailing),
                cover
                    .topAnchor()
                    .constraintEqualToAnchor_constant(&artwork.topAnchor(), top),
            ],
            mtm,
        );
        let (sin, cos) = angle.sin_cos();
        cover.setTransform(CGAffineTransform {
            a: cos,
            b: sin,
            c: -sin,
            d: cos,
            tx: 0.0,
            ty: 0.0,
        });
    }
}

fn cover_grid(
    store: &Rc<Store>,
    controller: &UIViewController,
    books: &[BookSummary],
) -> Retained<UIScrollView> {
    let mtm = controller.mtm();
    let (scroll, columns) = cover_rail(254.0, 14.0, mtm);
    for pair in books.chunks(2) {
        let column = vertical(14.0, mtm);
        for book in pair {
            let tile = vertical(0.0, mtm);
            let cover = cover_view(store, book, 84.0, 120.0, CoverStyle::Fill, mtm);
            tile.addArrangedSubview(&cover);
            book_hit_area(store, controller, book, &cover, &tile);
            column.addArrangedSubview(&tile);
        }
        columns.addArrangedSubview(&column);
    }
    scroll
}

fn preview(
    store: &Rc<Store>,
    controller: &UIViewController,
    section: &UIStackView,
    feed: Feed,
    artwork: Option<Weak<UIView>>,
) {
    let mtm = controller.mtm();
    let header = vertical(2.0, mtm);
    header.addArrangedSubview(&feed_heading(store, controller, feed, feed.title()));
    header.addArrangedSubview(&secondary(feed.subtitle(), 15.0, mtm));
    section.addArrangedSubview(&padded(&header, insets(0.0, 32.0, 0.0, 32.0)));
    let books = vertical(0.0, mtm);
    section.addArrangedSubview(&books);
    load_preview(store, controller, &books, feed, artwork);
}

fn feed_heading(
    store: &Rc<Store>,
    controller: &UIViewController,
    feed: Feed,
    name: &'static str,
) -> Retained<UIButton> {
    let mtm = controller.mtm();
    let config = UIButtonConfiguration::plainButtonConfiguration(mtm);
    let display_name = if feed == Feed::Mysteries {
        "Read Popular\nMysteries & Thrillers"
    } else {
        name
    };
    let title = styled(
        display_name,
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
    config.setTitleLineBreakMode(NSLineBreakMode::ByWordWrapping);
    config.setContentInsets(insets(0.0, 0.0, 0.0, 0.0));
    let owner = Weak::from(controller);
    let open_store = store.clone();
    let open = UIButton::buttonWithConfiguration_primaryAction(
        &config,
        Some(&action(
            move || {
                if let Some(owner) = owner.load() {
                    push_feed(&open_store, &owner, feed, name);
                }
            },
            mtm,
        )),
    );
    if feed == Feed::Mysteries
        && let Some(label) = open.titleLabel()
    {
        label.setNumberOfLines(2);
    }
    open.setContentHorizontalAlignment(UIControlContentHorizontalAlignment::Leading);
    open.setAccessibilityLabel(Some(&NSString::from_str(name)), mtm);
    open.setAccessibilityHint(Some(&NSString::from_str("See all books")), mtm);
    open
}

fn load_preview(
    store: &Rc<Store>,
    controller: &UIViewController,
    content: &UIStackView,
    feed: Feed,
    artwork: Option<Weak<UIView>>,
) {
    remove_content(content);
    let mtm = controller.mtm();
    content.addArrangedSubview(&padded(&loading(mtm), insets(12.0, 0.0, 12.0, 0.0)));
    let source = Weak::from(controller);
    let target = Weak::from(content);
    let screen_store = Rc::downgrade(store);
    store.load_feed(feed, move |result| {
        let (Some(owner), Some(content), Some(store)) =
            (source.load(), target.load(), screen_store.upgrade())
        else {
            return;
        };
        remove_content(&content);
        match result {
            Ok(books) if !books.is_empty() && feed == Feed::RecentlyAdded => {
                content.addArrangedSubview(&cover_grid(
                    &store,
                    &owner,
                    &books[..books.len().min(16)],
                ));
            }
            Ok(books) if !books.is_empty() => {
                if let Some(artwork) = artwork.as_ref().and_then(Weak::load) {
                    fill_hero(&store, &artwork, &books);
                }
                content.addArrangedSubview(&shelf(
                    &store,
                    &owner,
                    &books[..books.len().min(10)],
                    180.0,
                ));
            }
            Ok(_) => feed_status(&content, "No books available.", None),
            Err(()) => feed_status(
                &content,
                "This section couldn’t load.",
                Some(Box::new(move || {
                    if let (Some(owner), Some(content)) = (source.load(), target.load()) {
                        load_preview(&store, &owner, &content, feed, artwork.clone());
                    }
                })),
            ),
        }
    });
}

fn feed_status(content: &UIStackView, message: &str, retry: Option<Box<dyn Fn()>>) {
    let mtm = content.mtm();
    let status = vertical(10.0, mtm);
    status.addArrangedSubview(&secondary(message, 16.0, mtm));
    if let Some(retry) = retry {
        status.addArrangedSubview(&button("Try Again", false, retry, mtm));
    }
    content.addArrangedSubview(&padded(&status, insets(0.0, 32.0, 0.0, 32.0)));
}

#[cfg(debug_assertions)]
pub(super) fn show_popular(store: &Rc<Store>, nav: &UIViewController) {
    if let Some(controller) = nav
        .downcast_ref::<UINavigationController>()
        .and_then(|nav| nav.topViewController())
    {
        push_feed(store, &controller, Feed::Popular, Feed::Popular.title());
    }
}

fn push_feed(store: &Rc<Store>, from: &UIViewController, feed: Feed, title: &'static str) {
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
    load_feed_page(store, &controller, &scroll, &content, feed, title);

    if feed == Feed::Recommended {
        let revision = Cell::new(store.catalog.recommendation_revision.get());
        let owner = Weak::from(&*controller);
        let scroller = Weak::from(&*scroll);
        let target = Weak::from(&*content);
        let screen_store = Rc::downgrade(store);
        store.observe_account(&controller, move || {
            let (Some(store), Some(owner), Some(scroll), Some(content)) = (
                screen_store.upgrade(),
                owner.load(),
                scroller.load(),
                target.load(),
            ) else {
                return;
            };
            let current = store.catalog.recommendation_revision.get();
            if revision.replace(current) != current {
                load_feed_page(&store, &owner, &scroll, &content, feed, title);
            }
        });
    }
}

fn load_feed_page(
    store: &Rc<Store>,
    controller: &FeedController,
    scroll: &UIScrollView,
    content: &UIStackView,
    feed: Feed,
    name: &'static str,
) {
    remove_content(content);
    controller.ivars().set(None);
    controller.navigationItem().setTitle(None);
    page_loading(scroll, content);
    let source = Weak::from(controller);
    let target = Weak::from(content);
    let scroller = Weak::from(scroll);
    let screen_store = Rc::downgrade(store);
    store.load_feed(feed, move |result| {
        let (Some(owner), Some(content), Some(store)) =
            (source.load(), target.load(), screen_store.upgrade())
        else {
            return;
        };
        let mtm = owner.mtm();
        remove_content(&content);
        let title = padded(&heading(name, 38.0, mtm), insets(0.0, 32.0, 0.0, 32.0));
        content.addArrangedSubview(&title);
        content.setCustomSpacing_afterView(28.0, &title);
        owner.ivars().set(Some(FeedTitle {
            title: name,
            collapsed: false,
        }));
        match result {
            Ok(books) if !books.is_empty() => {
                Rc::new(FeedPage {
                    store,
                    owner: Weak::from(&**owner),
                    content: Weak::from(&*content),
                    books,
                    feed,
                    displayed: Cell::new(0),
                })
                .append();
            }
            Ok(_) => feed_status(&content, "No books available.", None),
            Err(()) if feed == Feed::Recommended && store.session().is_none() => {
                feed_status(&content, "Sign in to see recommendations.", None);
            }
            Err(()) => feed_status(
                &content,
                "This section couldn’t load.",
                Some(Box::new(move || {
                    if let (Some(owner), Some(content), Some(scroll)) =
                        (source.load(), target.load(), scroller.load())
                    {
                        load_feed_page(&store, &owner, &scroll, &content, feed, name);
                    }
                })),
            ),
        }
    });
}

struct FeedPage {
    store: Rc<Store>,
    owner: Weak<UIViewController>,
    content: Weak<UIStackView>,
    books: Rc<[BookSummary]>,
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
            let row = shelf(&self.store, &owner, books, 180.0);
            if self.feed == Feed::Popular {
                let start = first + index * 12;
                let label = format!("Ranks {}–{}", start + 1, start + books.len());
                let section = vertical(15.0, mtm);
                section.addArrangedSubview(&padded(
                    &heading(&label, 21.0, mtm),
                    insets(0.0, 32.0, 0.0, 32.0),
                ));
                section.addArrangedSubview(&row);
                content.addArrangedSubview(&section);
            } else {
                content.addArrangedSubview(&row);
            }
        }
        self.displayed.set(end);
        if end < self.books.len() {
            let page = self.clone();
            content.addArrangedSubview(&button("Show More", false, move || page.append(), mtm));
        }
    }
}
