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
    subtitle: &'static str,
    large: bool,
}

impl HomeFeed {
    /// 封面格子的宽高，量自 Apple 图书主页：大封面 180×275、小封面 82×125，格子留出一点余量。
    fn slot(self) -> (f64, f64) {
        if self.large {
            (180.0, 278.0)
        } else {
            (82.0, 125.0)
        }
    }
}

// 主页只放图书，不放有声书。大小封面交替，学 Apple 的节奏。
const HOME_FEEDS: [HomeFeed; 7] = [
    HomeFeed {
        feed: Feed::Popular,
        title: "Current Bestsellers",
        subtitle: "See what’s popular right now.",
        large: true,
    },
    HomeFeed {
        feed: Feed::Recommended,
        title: "Recommended",
        subtitle: "Picked for you from your reading.",
        large: false,
    },
    HomeFeed {
        feed: Feed::RecentlyAdded,
        title: "Start Reading for Free",
        subtitle: "New books you can start today.",
        large: true,
    },
    HomeFeed {
        feed: Feed::Favorites,
        title: "Customer Favorites",
        subtitle: "Explore the books readers love.",
        large: true,
    },
    HomeFeed {
        feed: Feed::HorrorManga,
        title: "Horror Manga",
        subtitle: "Explore best-selling books in this genre.",
        large: false,
    },
    HomeFeed {
        feed: Feed::Fiction,
        title: "Read Fiction Bestsellers",
        subtitle: "Find your next great novel.",
        large: true,
    },
    HomeFeed {
        feed: Feed::Mysteries,
        title: "Read Popular Mysteries & Thrillers",
        subtitle: "Twists you won’t see coming.",
        large: true,
    },
];

pub(crate) struct HomeShelf {
    feed: HomeFeed,
    books: Rc<[BookSummary]>,
}

impl HomeShelf {
    /// 一条色带的高度：封面格子顶在 +92，封面底到色带底还有 33。
    pub(crate) fn height(&self) -> f64 {
        92.0 + self.feed.slot().1 + 33.0
    }

    /// 精选推荐从"推荐"（登录后才有）里取前几本，没有就取"当前畅销书"；取走的书不再在原来的书架里重复出现。
    pub(crate) fn split_hero(shelves: &[HomeShelf]) -> (Option<HomeShelf>, Vec<HomeShelf>) {
        let source = shelves
            .iter()
            .position(|shelf| shelf.feed.feed == Feed::Recommended)
            .or_else(|| {
                shelves
                    .iter()
                    .position(|shelf| shelf.feed.feed == Feed::Popular)
            });
        let Some(source) = source else {
            return (None, shelves.iter().map(HomeShelf::copy).collect());
        };
        let books = &shelves[source].books;
        let hero = HomeShelf {
            feed: shelves[source].feed,
            books: books.iter().take(HERO_COUNT).cloned().collect(),
        };
        let rest = shelves
            .iter()
            .enumerate()
            .map(|(index, shelf)| {
                if index == source {
                    HomeShelf {
                        feed: shelf.feed,
                        books: books.iter().skip(HERO_COUNT).cloned().collect(),
                    }
                } else {
                    shelf.copy()
                }
            })
            .filter(|shelf| !shelf.books.is_empty())
            .collect();
        (Some(hero), rest)
    }

    fn copy(&self) -> HomeShelf {
        HomeShelf {
            feed: self.feed,
            books: self.books.clone(),
        }
    }
}

/// 精选推荐色带的高度：卡片顶在 +68.7，卡片底到色带底 31。
pub(crate) const HERO_BAND_HEIGHT: f64 = 68.7 + 370.0 + 31.3;

impl Feed {
    fn cache_name(self) -> &'static str {
        match self {
            Self::Popular => "popular.json",
            Self::RecentlyAdded => "recently-added.json",
            Self::Chinese => "chinese.json",
            Self::History => "history.json",
            Self::ScienceFiction => "science-fiction.json",
            Self::Recommended => "recommended.json",
            Self::Favorites => "favorites.json",
            Self::HorrorManga => "horror-manga.json",
            Self::Fiction => "fiction.json",
            Self::Mysteries => "mysteries.json",
        }
    }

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

const FEED_FRESH: u64 = 24 * 3600;
/// `book_like` 的规则改了就加一，按旧规则筛过的书单整份作废、重新拉。
const COVER_RULE: u32 = 3;

#[derive(Serialize, Deserialize)]
struct CachedFeed {
    fetched_at: u64,
    books: Vec<BookSummary>,
    /// 还没检查封面的书。先查够一屏交给界面，剩下的在后台查完再并进 `books`。
    #[serde(default)]
    unchecked: Vec<BookSummary>,
    #[serde(default)]
    cover_rule: u32,
}

fn unix_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

/// 联网拉书单，从头检查封面（见 `presentable`），凑够 16 本合格的就停：主页一排摆 12 本、书店预览最多 16 本，
/// 这一批就够界面一次摆齐。剩下的书记在 `unchecked` 里，交给 `check_rest` 在后台查完。
fn fetch_presentable(
    feed: Feed,
    domain: &str,
    session: Option<&Session>,
    covers: &Path,
    file: &Path,
) -> anyhow::Result<CachedFeed> {
    let books = feed.fetch(domain, session)?;
    let mut checked = 0;
    let mut good = Vec::new();
    while good.len() < 16 && checked < books.len() {
        let batch = &books[checked..(checked + 12).min(books.len())];
        good.extend(presentable(batch.to_vec(), covers));
        checked += batch.len();
    }
    let cached = CachedFeed {
        fetched_at: unix_seconds(),
        books: good,
        unchecked: books[checked..].to_vec(),
        cover_rule: COVER_RULE,
    };
    write_feed(file, &cached);
    Ok(cached)
}

fn write_feed(file: &Path, cached: &CachedFeed) {
    if let Some(dir) = file.parent()
        && std::fs::create_dir_all(dir).is_ok()
        && let Ok(json) = serde_json::to_vec(cached)
        && let Ok(mut temp) = tempfile::NamedTempFile::new_in(dir)
        && temp.write_all(&json).is_ok()
    {
        let _ = temp.persist(file);
    }
}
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
                let label = collapsed.then(|| NSString::from_str(&tr(title.title)));
                self.navigationItem().setTitle(label.as_deref());
            }
        }
    }
);

impl Store {
    /// 书单先看内存，再看磁盘：24 小时内的缓存直接用；更旧的先拿来显示，同时在后台换新，
    /// 新书单下次进来才用上，免得内容在眼前跳动。都没有才联网。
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
        let covers = self.cache_dir.clone();
        let file = self.feed_dir.join(feed.cache_name());
        let store = Rc::downgrade(self);
        let revision = self.catalog.recommendation_revision.get();
        self.run(
            move || {
                let cached = std::fs::read(&file)
                    .ok()
                    .and_then(|json| serde_json::from_slice::<CachedFeed>(&json).ok())
                    .filter(|cached| cached.cover_rule == COVER_RULE);
                match cached {
                    Some(cached) => {
                        let stale = unix_seconds().saturating_sub(cached.fetched_at) > FEED_FRESH;
                        (Ok(cached), stale)
                    }
                    None => (
                        fetch_presentable(feed, &domain, session.as_ref(), &covers, &file),
                        false,
                    ),
                }
            },
            move |(result, stale)| {
                let Some(store) = store.upgrade() else {
                    return;
                };
                if feed == Feed::Recommended
                    && store.catalog.recommendation_revision.get() != revision
                {
                    return;
                }
                let unchecked = result
                    .as_ref()
                    .is_ok_and(|cached| !cached.unchecked.is_empty());
                let result: FeedResult =
                    result.map(|cached| Rc::from(cached.books)).map_err(|_| ());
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
                if stale {
                    store.refresh_feed(feed, |_| {});
                } else if unchecked {
                    store.check_rest(feed);
                }
            },
        );
    }

    /// 把缓存里还没检查的书查完，合格的接在后面，写回磁盘，内存里的书单也换成完整的。
    fn check_rest(self: &Rc<Self>, feed: Feed) {
        let covers = self.cache_dir.clone();
        let file = self.feed_dir.join(feed.cache_name());
        let store = Rc::downgrade(self);
        self.run(
            move || {
                let mut cached: CachedFeed =
                    serde_json::from_slice(&std::fs::read(&file).ok()?).ok()?;
                let rest = std::mem::take(&mut cached.unchecked);
                cached.books.extend(presentable(rest, &covers));
                write_feed(&file, &cached);
                Some(cached.books)
            },
            move |books| {
                let (Some(store), Some(books)) = (store.upgrade(), books) else {
                    return;
                };
                let mut feeds = store.catalog.feeds.borrow_mut();
                if !matches!(feeds.get(&feed), Some(FeedState::Loading(_))) {
                    feeds.insert(feed, FeedState::Ready(Rc::from(books)));
                }
            },
        );
    }

    /// 不管缓存，联网重拉一遍并写回磁盘。失败时内存和磁盘里的旧书单都不动。
    pub(super) fn refresh_feed(
        self: &Rc<Self>,
        feed: Feed,
        done: impl FnOnce(FeedResult) + 'static,
    ) {
        let session = self.session();
        if feed == Feed::Recommended && session.is_none() {
            done(Err(()));
            return;
        }
        let domain = self.domain.clone();
        let covers = self.cache_dir.clone();
        let file = self.feed_dir.join(feed.cache_name());
        let store = Rc::downgrade(self);
        let revision = self.catalog.recommendation_revision.get();
        self.run(
            move || fetch_presentable(feed, &domain, session.as_ref(), &covers, &file),
            move |result| {
                let Some(store) = store.upgrade() else {
                    return;
                };
                if feed == Feed::Recommended
                    && store.catalog.recommendation_revision.get() != revision
                {
                    return;
                }
                let unchecked = result
                    .as_ref()
                    .is_ok_and(|cached| !cached.unchecked.is_empty());
                let result: FeedResult =
                    result.map(|cached| Rc::from(cached.books)).map_err(|_| ());
                if let Ok(books) = &result {
                    let mut feeds = store.catalog.feeds.borrow_mut();
                    if !matches!(feeds.get(&feed), Some(FeedState::Loading(_))) {
                        feeds.insert(feed, FeedState::Ready(books.clone()));
                    }
                }
                done(result);
                if unchecked {
                    store.check_rest(feed);
                }
            },
        );
    }

    pub(crate) fn storefront(self: &Rc<Self>, mtm: MainThreadMarker) -> Retained<UIViewController> {
        let controller = UIViewController::new(mtm);
        let (scroll, content) = page(
            &controller,
            &tr("Book Store"),
            0.0,
            insets(36.0, 0.0, 28.0, 0.0),
        );
        tab_title(&controller, &tr("Book Store"));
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
        // 和主页一样：每个分区的书单都到了（成功或失败）才整页一起出现，最多等 8 秒。
        // 分区自己的监听先登记，所以这里收到回调时，分区已经摆好了。
        let reveal: Rc<dyn Fn()> = {
            let indicator = Weak::from(&*indicator);
            let overview = Weak::from(&*overview);
            let content = Weak::from(&*content);
            Rc::new(move || {
                if let (Some(indicator), Some(overview), Some(content)) =
                    (indicator.load(), overview.load(), content.load())
                    && indicator.superview().is_some()
                {
                    indicator.removeFromSuperview();
                    overview.setHidden(false);
                    content.addArrangedSubview(&overview);
                }
            })
        };
        let mut waiting: Vec<Feed> = PUBLIC_FEEDS.to_vec();
        if self.session().is_some() {
            waiting.push(Feed::Recommended);
        }
        let remaining = Rc::new(Cell::new(waiting.len()));
        let timer = self.background.timer(Duration::from_secs(8));
        let late = reveal.clone();
        self.foreground
            .spawn(async move {
                timer.await;
                late();
            })
            .detach();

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
        for feed in waiting {
            let remaining = remaining.clone();
            let reveal = reveal.clone();
            self.load_feed(feed, move |_| {
                remaining.set(remaining.get() - 1);
                if remaining.get() == 0 {
                    reveal();
                }
            });
        }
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

    /// 主页的书架一次拿齐：每排都到了（成功或失败）再一起交出去，最多等 8 秒，没到的那排这次不摆。
    /// `refresh` 为真时先联网重拉，拉不到就用手上的旧书单。
    pub(crate) fn load_home(
        self: &Rc<Self>,
        refresh: bool,
        done: impl FnOnce(Rc<[HomeShelf]>) + 'static,
    ) {
        let signed_in = self.session().is_some();
        let feeds: Rc<[HomeFeed]> = HOME_FEEDS
            .into_iter()
            .filter(|shelf| shelf.feed != Feed::Recommended || signed_in)
            .collect();
        let results = Rc::new(RefCell::new(vec![None; feeds.len()]));
        let remaining = Rc::new(Cell::new(feeds.len()));
        let done = RefCell::new(Some(done));
        let finish: Rc<dyn Fn()> = {
            let feeds = feeds.clone();
            let results = results.clone();
            Rc::new(move || {
                let Some(done) = done.borrow_mut().take() else {
                    return;
                };
                let shelves: Rc<[HomeShelf]> = feeds
                    .iter()
                    .zip(results.borrow().iter())
                    .filter_map(|(feed, books): (_, &Option<Rc<[BookSummary]>>)| {
                        let books = books.clone()?;
                        (!books.is_empty()).then_some(HomeShelf { feed: *feed, books })
                    })
                    .collect();
                done(shelves);
            })
        };
        if feeds.is_empty() {
            finish();
            return;
        }
        for (index, shelf) in feeds.iter().enumerate() {
            let results = results.clone();
            let remaining = remaining.clone();
            let finish = finish.clone();
            let arrive = move |result: FeedResult| {
                results.borrow_mut()[index] = result.ok();
                remaining.set(remaining.get() - 1);
                if remaining.get() == 0 {
                    finish();
                }
            };
            let feed = shelf.feed;
            if refresh {
                let store = Rc::downgrade(self);
                self.refresh_feed(feed, move |result| match (result, store.upgrade()) {
                    (Err(()), Some(store)) => store.load_feed(feed, arrive),
                    (result, _) => arrive(result),
                });
            } else {
                self.load_feed(feed, arrive);
            }
        }
        let timer = self.background.timer(Duration::from_secs(8));
        self.foreground
            .spawn(async move {
                timer.await;
                finish();
            })
            .detach();
    }

    /// 主页上的一条书架色带，量自 Apple 图书主页（440pt 宽）：标题字形顶在 +30.7，副标题 +59，
    /// 封面格子 +92。色带顶上白、往下压到约 240 灰，下一条又从白开始。
    pub(crate) fn home_band(
        self: &Rc<Self>,
        controller: &UIViewController,
        shelf: &HomeShelf,
        frame: CGRect,
    ) -> Retained<UIView> {
        let mtm = controller.mtm();
        let band = band_backdrop(frame, mtm);
        let width = frame.size.width;

        let heading = feed_heading(
            self,
            controller,
            shelf.feed.feed,
            shelf.feed.title,
            &UIFont::systemFontOfSize_weight(22.0, unsafe { UIFontWeightBold }),
        );
        heading.setFrame(CGRect::new(
            CGPoint::new(32.0, 23.0),
            CGSize::new(width - 64.0, 30.0),
        ));
        band.addSubview(&heading);
        let subtitle = secondary(&tr(shelf.feed.subtitle), 15.0, mtm);
        subtitle.setFrame(CGRect::new(
            CGPoint::new(32.0, 55.5),
            CGSize::new(width - 64.0, 20.0),
        ));
        band.addSubview(&subtitle);

        let (cover_width, cover_height) = shelf.feed.slot();
        let (rail, row) = cover_rail(cover_height, 16.0, mtm);
        rail.setFrame(CGRect::new(
            CGPoint::new(0.0, 92.0),
            CGSize::new(width, cover_height),
        ));
        rail.setContentInsetAdjustmentBehavior(
            objc2_ui_kit::UIScrollViewContentInsetAdjustmentBehavior::Never,
        );
        rail.setScrollsToTop(false);
        let siblings = Siblings::new();
        for book in shelf.books.iter().take(12) {
            let tile = vertical(0.0, mtm);
            let cover = cover_view(self, book, cover_width, cover_height, mtm);
            tile.addArrangedSubview(&cover);
            book_hit_area(self, controller, &siblings, book, &cover, &tile);
            row.addArrangedSubview(&tile);
        }
        band.addSubview(&rail);
        band
    }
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
                    &NSString::from_str(&tr(feed.title())),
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
            Some(&NSString::from_str(&tr("Sections"))),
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
        card.setAccessibilityLabel(Some(&NSString::from_str(&tr(feed.title()))), mtm);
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
        let eyebrow = label(
            &tr(eyebrow),
            11.0,
            unsafe { UIFontWeightSemibold },
            &muted,
            mtm,
        );
        let title = heading(&tr(feed.title()), 35.0, mtm);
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
        let cover = cover_view(store, book, 116.0, 172.0, mtm);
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
    let siblings = Siblings::new();
    for pair in books.chunks(2) {
        let column = vertical(14.0, mtm);
        for book in pair {
            let tile = vertical(0.0, mtm);
            let cover = cover_view(store, book, 84.0, 120.0, mtm);
            tile.addArrangedSubview(&cover);
            book_hit_area(store, controller, &siblings, book, &cover, &tile);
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
    header.addArrangedSubview(&feed_heading(
        store,
        controller,
        feed,
        feed.title(),
        &serif_font(26.0, unsafe { UIFontWeightBold }),
    ));
    header.addArrangedSubview(&secondary(&tr(feed.subtitle()), 15.0, mtm));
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
    font: &UIFont,
) -> Retained<UIButton> {
    let mtm = controller.mtm();
    let config = UIButtonConfiguration::plainButtonConfiguration(mtm);
    let name_text = tr(name);
    let title = styled(&name_text, font, &UIColor::labelColor());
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
    if let Some(label) = open.titleLabel() {
        label.setNumberOfLines(0);
    }
    open.setContentHorizontalAlignment(UIControlContentHorizontalAlignment::Leading);
    open.setAccessibilityLabel(Some(&NSString::from_str(&name_text)), mtm);
    open.setAccessibilityHint(Some(&NSString::from_str(&tr("See all books"))), mtm);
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
            Ok(_) => feed_status(&content, &tr("No books available."), None),
            Err(()) => feed_status(
                &content,
                &tr("This section couldn’t load."),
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
        status.addArrangedSubview(&button(&tr("Try Again"), false, retry, mtm));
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
        let title = padded(&heading(&tr(name), 38.0, mtm), insets(0.0, 32.0, 0.0, 32.0));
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
            Ok(_) => feed_status(&content, &tr("No books available."), None),
            Err(()) if feed == Feed::Recommended && store.session().is_none() => {
                feed_status(&content, &tr("Sign in to see recommendations."), None);
            }
            Err(()) => feed_status(
                &content,
                &tr("This section couldn’t load."),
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
                let label = tr_numbers("Ranks {0}–{1}", &[start + 1, start + books.len()]);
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
            content.addArrangedSubview(&button(
                &tr("Show More"),
                false,
                move || page.append(),
                mtm,
            ));
        }
    }
}

impl Store {
    /// 主页"精选推荐"色带，量自 Apple 图书主页（440pt 宽）：标题和书架色带一样，没有副标题；
    /// 278×370 的大卡片顶在 +68.7，卡片底到色带底 31，整条高 470。
    pub(crate) fn home_hero(
        self: &Rc<Self>,
        controller: &UIViewController,
        shelf: &HomeShelf,
        frame: CGRect,
    ) -> Retained<UIView> {
        let mtm = controller.mtm();
        let band = band_backdrop(frame, mtm);
        let width = frame.size.width;
        let heading = label(
            &tr("Featured"),
            22.0,
            unsafe { UIFontWeightBold },
            &UIColor::labelColor(),
            mtm,
        );
        heading.setFrame(CGRect::new(
            CGPoint::new(32.0, 23.0),
            CGSize::new(width - 64.0, 30.0),
        ));
        band.addSubview(&heading);
        let rail = UIScrollView::new(mtm);
        rail.setFrame(CGRect::new(
            CGPoint::new(0.0, 68.7),
            CGSize::new(width, HERO_SIZE.height),
        ));
        rail.setShowsHorizontalScrollIndicator(false);
        rail.setScrollsToTop(false);
        rail.setClipsToBounds(false);
        let books: Vec<&BookSummary> = shelf.books.iter().take(HERO_COUNT).collect();
        let siblings = Siblings::new();
        for (index, book) in books.iter().enumerate() {
            let x = 32.0 + index as f64 * (HERO_SIZE.width + 16.0);
            let card = self.hero_card(controller, &siblings, book, shelf.feed.subtitle, x);
            rail.addSubview(&card);
        }
        rail.setContentSize(CGSize::new(
            64.0 + books.len() as f64 * (HERO_SIZE.width + 16.0) - 16.0,
            HERO_SIZE.height,
        ));
        band.addSubview(&rail);
        band
    }

    /// 一张精选大卡片：封面居中靠上，底色取自封面（比继续阅读的卡片亮一些），
    /// 下面是"图书推荐"、书名、作者，最底下一条压暗的说明栏。
    fn hero_card(
        self: &Rc<Self>,
        controller: &UIViewController,
        siblings: &Rc<Siblings>,
        book: &BookSummary,
        reason: &str,
        x: f64,
    ) -> Retained<UIView> {
        let mtm = controller.mtm();
        let card = UIView::initWithFrame(
            UIView::alloc(mtm),
            CGRect::new(CGPoint::new(x, 0.0), HERO_SIZE),
        );
        card.setBackgroundColor(Some(&UIColor::colorWithRed_green_blue_alpha(
            0.36, 0.40, 0.45, 1.0,
        )));
        card.layer().setCornerRadius(18.0);
        card.setClipsToBounds(true);
        let place = |view: &UIView, x: f64, y: f64, width: f64, height: f64| {
            view.setFrame(CGRect::new(CGPoint::new(x, y), CGSize::new(width, height)));
            card.addSubview(view);
        };
        let cover = cover_view(self, book, 145.0, 222.0, mtm);
        place(&cover, 66.5, 34.7, 145.0, 222.0);
        let text_width = HERO_SIZE.width - 32.0;
        let white = |alpha: f64| UIColor::colorWithWhite_alpha(1.0, alpha);
        let semibold = unsafe { UIFontWeightSemibold };
        let regular = unsafe { UIFontWeightRegular };
        let caption = label(&tr("Book Recommendation"), 13.0, semibold, &white(0.7), mtm);
        place(&caption, 16.0, 284.0, text_width, 17.0);
        let title = label(&book.title, 17.0, semibold, &white(1.0), mtm);
        place(&title, 16.0, 298.5, text_width, 21.0);
        if let Some(author) = book.author.as_deref().filter(|author| !author.is_empty()) {
            let author = label(author, 15.0, regular, &white(0.7), mtm);
            place(&author, 16.0, 319.0, text_width, 19.0);
        }
        let footer = UIView::new(mtm);
        footer.setBackgroundColor(Some(&UIColor::colorWithWhite_alpha(0.0, 0.12)));
        place(&footer, 0.0, 342.0, HERO_SIZE.width, 28.0);
        let note = label(&tr(reason), 13.0, regular, &white(0.85), mtm);
        note.setFrame(CGRect::new(
            CGPoint::new(16.0, 5.5),
            CGSize::new(text_width, 17.0),
        ));
        footer.addSubview(&note);

        let from = Weak::from(controller);
        let index = siblings.add(book, Some(&cover));
        let siblings = siblings.clone();
        let store = self.clone();
        let tap = book_button(
            book,
            move || {
                if let Some(from) = from.load() {
                    product::open(&store, &from, siblings.clone(), index);
                }
            },
            mtm,
        );
        press_feedback(&tap, &card);
        place(&tap, 0.0, 0.0, HERO_SIZE.width, HERO_SIZE.height);

        // 封面在检查书单时已经下载过，取色放到后台：解码一张封面要几毫秒。
        if let Some(url) = book.cover_url.clone() {
            let dir = self.cache_dir.clone();
            let target = Weak::from(&*card);
            self.run(
                move || {
                    let bytes = cover_bytes(&dir, &url).ok()?;
                    let art = UIImage::imageWithData(&NSData::with_bytes(&bytes))?;
                    let cg = unsafe { art.CGImage() }?;
                    cover_wash(&cg, 0.85, 0.28, 0.52)
                },
                move |pixels| {
                    if let (Some(pixels), Some(card)) = (pixels, target.load()) {
                        let wash = wash_view(&pixels, card.bounds(), card.mtm());
                        card.insertSubview_atIndex(&wash, 0);
                    }
                },
            );
        }
        card
    }
}

const HERO_SIZE: CGSize = CGSize::new(278.0, 370.0);
const HERO_COUNT: usize = 5;

/// Apple 主页每个分区的底：一条从白渐到约 240 灰的色带，下一条又从白开始，交界是硬边。
/// 黑色从全透明渐到 6%：浅色模式 255 压到 240，深色模式不用另配颜色。
pub(crate) fn band_backdrop(frame: CGRect, mtm: MainThreadMarker) -> Retained<UIView> {
    let band = UIView::initWithFrame(UIView::alloc(mtm), frame);
    let mut pixels = [0_u8; 32 * 4];
    for (row, pixel) in pixels.as_chunks_mut::<4>().0.iter_mut().enumerate() {
        pixel[3] = (row as f64 / 31.0 * 0.06 * 255.0).round() as u8;
    }
    // SAFETY: 缓冲区活得比上下文久。
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            1,
            32,
            8,
            4,
            CGColorSpace::new_device_rgb().as_deref(),
            1,
        )
    };
    if let Some(image) = context
        .as_deref()
        .and_then(|context| CGBitmapContextCreateImage(Some(context)))
    {
        let shade = UIImageView::initWithImage(
            UIImageView::alloc(mtm),
            Some(&UIImage::imageWithCGImage(&image)),
        );
        shade.setFrame(band.bounds());
        band.addSubview(&shade);
    }
    band
}
