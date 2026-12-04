use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui::{BackgroundExecutor, ForegroundExecutor};
use lectio_core::store::{self, BookSummary, Session};
use objc2::rc::{Retained, Weak};
use objc2::{MainThreadMarker, MainThreadOnly, Message};
use objc2_foundation::{NSArray, NSCache, NSData, NSString};
use objc2_ui_kit::{
    NSDirectionalEdgeInsets, NSLayoutConstraint, NSObjectUIAccessibility, UIActivityIndicatorView,
    UIActivityIndicatorViewStyle, UIAlertAction, UIAlertActionStyle, UIAlertController,
    UIAlertControllerStyle, UIBarButtonItem, UIButton, UIButtonConfiguration, UIColor,
    UIControlEvents, UIFontWeightBold, UIFontWeightRegular, UIFontWeightSemibold, UIImage,
    UIImageView, UILabel, UILayoutConstraintAxis, UINavigationController,
    UINavigationItemLargeTitleDisplayMode, UIScrollView, UIScrollViewKeyboardDismissMode,
    UIStackView, UIStackViewAlignment, UIView, UIViewContentMode, UIViewController,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::native::{action, glass_configuration, label, rgb, serif_font, symbol};

mod account;
mod catalog;
mod product;
mod search;

#[cfg(debug_assertions)]
pub(crate) mod debug;

pub(crate) enum Event {
    Downloaded {
        path: PathBuf,
        filename: Option<String>,
        book: BookSummary,
    },
}

pub(crate) struct Store {
    domain: String,
    library: PathBuf,
    cache_dir: PathBuf,
    history_file: PathBuf,
    history: RefCell<History>,
    session: RefCell<anyhow::Result<Option<Session>>>,
    signing_in: Cell<bool>,
    account_observers: RefCell<Vec<AccountObserver>>,
    downloads: RefCell<HashSet<(u64, String)>>,
    covers: Retained<NSCache<NSString, UIImage>>,
    cover_queue: RefCell<VecDeque<String>>,
    cover_waiters: RefCell<HashMap<String, Vec<Weak<UIImageView>>>>,
    covers_in_flight: Cell<usize>,
    background: BackgroundExecutor,
    foreground: ForegroundExecutor,
    emit: Box<dyn Fn(Event)>,
}

struct AccountObserver {
    owner: Weak<UIViewController>,
    refresh: Rc<dyn Fn()>,
}

impl Store {
    pub(crate) fn new(
        domain: String,
        home: &Path,
        library: PathBuf,
        cx: &gpui::App,
        emit: impl Fn(Event) + 'static,
    ) -> Rc<Self> {
        let history_file = home.join("Library/Application Support/Lectio/store-history.json");
        let history = std::fs::read(&history_file)
            .ok()
            .and_then(|json| serde_json::from_slice(&json).ok())
            .unwrap_or_else(|| History {
                queries: Vec::new(),
                viewed: Vec::new(),
            });
        let cache = unsafe {
            let cache = NSCache::new();
            cache.setCountLimit(128);
            cache
        };
        Rc::new(Self {
            session: RefCell::new(account::read_session(&domain)),
            domain,
            library,
            cache_dir: home.join("Library/Caches/Lectio/StoreCovers"),
            history_file,
            history: RefCell::new(history),
            signing_in: Cell::new(false),
            account_observers: RefCell::new(Vec::new()),
            downloads: RefCell::new(HashSet::new()),
            covers: cache,
            cover_queue: RefCell::new(VecDeque::new()),
            cover_waiters: RefCell::new(HashMap::new()),
            covers_in_flight: Cell::new(0),
            background: cx.background_executor().clone(),
            foreground: cx.foreground_executor().clone(),
            emit: Box::new(emit),
        })
    }

    fn run<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(T) + 'static,
    ) {
        let task = self.background.spawn(async move { work() });
        self.foreground
            .spawn(async move { done(task.await) })
            .detach();
    }

    fn session(&self) -> Option<Session> {
        self.session.borrow().as_ref().ok()?.clone()
    }

    fn observe_account(&self, owner: &UIViewController, refresh: impl Fn() + 'static) {
        let mut observers = self.account_observers.borrow_mut();
        observers.retain(|observer| observer.owner.load().is_some());
        observers.push(AccountObserver {
            owner: Weak::from(owner),
            refresh: Rc::new(refresh),
        });
    }

    fn account_changed(&self) {
        let refresh: Vec<_> = self
            .account_observers
            .borrow()
            .iter()
            .filter(|observer| observer.owner.load().is_some())
            .map(|observer| observer.refresh.clone())
            .collect();
        for refresh in refresh {
            refresh();
        }
    }

    fn cover(self: &Rc<Self>, book: &BookSummary, view: &UIImageView) {
        let Some(url) = book.cover_url.as_ref() else {
            return;
        };
        if let Some(image) = unsafe { self.covers.objectForKey(&NSString::from_str(url)) } {
            view.setImage(Some(&image));
            return;
        }
        let mut waiters = self.cover_waiters.borrow_mut();
        let is_queued = waiters.contains_key(url);
        waiters
            .entry(url.clone())
            .or_default()
            .push(Weak::from(view));
        drop(waiters);
        if !is_queued {
            self.cover_queue.borrow_mut().push_back(url.clone());
            self.load_covers();
        }
    }

    fn load_covers(self: &Rc<Self>) {
        while self.covers_in_flight.get() < 5 {
            let Some(url) = self.cover_queue.borrow_mut().pop_front() else {
                return;
            };
            let mut pending = self.cover_waiters.borrow_mut();
            let Some(waiters) = pending.get_mut(&url) else {
                continue;
            };
            waiters.retain(|view| view.load().is_some());
            if waiters.is_empty() {
                pending.remove(&url);
                continue;
            }
            drop(pending);
            self.covers_in_flight.set(self.covers_in_flight.get() + 1);
            let remote = url.clone();
            let dir = self.cache_dir.clone();
            let store = Rc::downgrade(self);
            self.run(
                move || cover_bytes(&dir, &remote),
                move |bytes| {
                    let Some(store) = store.upgrade() else {
                        return;
                    };
                    store.covers_in_flight.set(store.covers_in_flight.get() - 1);
                    let waiters = store.cover_waiters.borrow_mut().remove(&url);
                    if let (Ok(bytes), Some(waiters)) = (bytes, waiters)
                        && let Some(image) = UIImage::imageWithData(&NSData::with_bytes(&bytes))
                    {
                        unsafe {
                            store
                                .covers
                                .setObject_forKey(&image, &NSString::from_str(&url))
                        };
                        for view in waiters.into_iter().filter_map(|view| view.load()) {
                            view.setImage(Some(&image));
                        }
                    }
                    store.load_covers();
                },
            );
        }
    }

    fn update_history(&self, change: impl FnOnce(&mut History)) -> anyhow::Result<()> {
        let mut history = self.history.borrow_mut();
        let mut changed = history.clone();
        change(&mut changed);
        let dir = self.history_file.parent().expect("store history directory");
        std::fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut file, &changed)?;
        file.persist(&self.history_file)?;
        *history = changed;
        Ok(())
    }
}

fn cover_bytes(dir: &Path, url: &str) -> anyhow::Result<Vec<u8>> {
    const MAX_COVER_BYTES: usize = 2 * 1024 * 1024;
    let url = url::Url::parse(url)?;
    anyhow::ensure!(url.scheme() == "https");
    let cache_file = dir.join(format!("{:x}", Sha256::digest(url.as_str())));
    if let Ok(mut file) = std::fs::File::open(&cache_file)
        && file.metadata()?.len() <= MAX_COVER_BYTES as u64
    {
        let mut bytes = Vec::new();
        file.read_to_end(&mut bytes)?;
        return Ok(bytes);
    }
    let agent = ureq::Agent::config_builder()
        .timeout_global(Some(Duration::from_secs(12)))
        .max_redirects(0)
        .build()
        .new_agent();
    let mut response = agent.get(url.as_str()).call()?;
    anyhow::ensure!(
        response
            .headers()
            .get("content-type")
            .is_some_and(|value| value.as_bytes().starts_with(b"image/"))
    );
    let bytes = response
        .body_mut()
        .with_config()
        .limit(MAX_COVER_BYTES as u64)
        .read_to_vec()?;
    if std::fs::create_dir_all(dir).is_ok()
        && let Ok(mut temp) = tempfile::NamedTempFile::new_in(dir)
        && temp.write_all(&bytes).is_ok()
    {
        let _ = temp.persist(cache_file);
    }
    Ok(bytes)
}

#[derive(Clone, Serialize, Deserialize)]
struct History {
    queries: Vec<String>,
    viewed: Vec<RecentBook>,
}

#[derive(Clone, Serialize, Deserialize)]
struct RecentBook {
    id: u64,
    hash: String,
    title: String,
    author: Option<String>,
    cover_url: Option<String>,
}

impl RecentBook {
    fn summary(&self) -> BookSummary {
        BookSummary {
            id: self.id,
            hash: self.hash.clone(),
            title: self.title.clone(),
            author: self.author.clone(),
            cover_url: self.cover_url.clone(),
            year: None,
            language: None,
            extension: None,
            file_size: None,
            publisher: None,
            series: None,
            rating: None,
        }
    }
}

fn tint() -> Retained<UIColor> {
    adaptive_color(rgb(0x185e57), rgb(0x61ccc0))
}

fn background() -> Retained<UIColor> {
    adaptive_color(rgb(0xf9f6ee), UIColor::systemBackgroundColor())
}

fn adaptive_color(light: Retained<UIColor>, dark: Retained<UIColor>) -> Retained<UIColor> {
    let provider = block2::RcBlock::new(
        move |traits: std::ptr::NonNull<objc2_ui_kit::UITraitCollection>| {
            let color = if unsafe { traits.as_ref().userInterfaceStyle() }
                == objc2_ui_kit::UIUserInterfaceStyle::Dark
            {
                &dark
            } else {
                &light
            };
            std::ptr::NonNull::from(&**color)
        },
    );
    unsafe { UIColor::colorWithDynamicProvider(&provider) }
}

fn vertical(spacing: f64, mtm: MainThreadMarker) -> Retained<UIStackView> {
    let stack = UIStackView::new(mtm);
    stack.setAxis(UILayoutConstraintAxis::Vertical);
    stack.setSpacing(spacing);
    stack
}

fn horizontal(spacing: f64, mtm: MainThreadMarker) -> Retained<UIStackView> {
    let stack = UIStackView::new(mtm);
    stack.setAlignment(UIStackViewAlignment::Center);
    stack.setSpacing(spacing);
    stack
}

fn insets(top: f64, left: f64, bottom: f64, right: f64) -> NSDirectionalEdgeInsets {
    NSDirectionalEdgeInsets {
        top,
        leading: left,
        bottom,
        trailing: right,
    }
}

fn activate(constraints: &[Retained<NSLayoutConstraint>], mtm: MainThreadMarker) {
    NSLayoutConstraint::activateConstraints(&NSArray::from_retained_slice(constraints), mtm);
}

fn page(
    controller: &UIViewController,
    title: &str,
    spacing: f64,
    padding: NSDirectionalEdgeInsets,
) -> (Retained<UIScrollView>, Retained<UIStackView>) {
    let mtm = controller.mtm();
    let root = controller.view().expect("UIKit controller view");
    root.setBackgroundColor(Some(&background()));
    unsafe { root.setTintColor(Some(&tint())) };
    controller.setTitle(Some(&NSString::from_str(title)));
    controller
        .navigationItem()
        .setLargeTitleDisplayMode(UINavigationItemLargeTitleDisplayMode::Always);
    let scroll = UIScrollView::new(mtm);
    scroll.setAlwaysBounceVertical(true);
    scroll.setKeyboardDismissMode(UIScrollViewKeyboardDismissMode::OnDrag);
    scroll.setTranslatesAutoresizingMaskIntoConstraints(false);
    root.addSubview(&scroll);

    let stack = vertical(spacing, mtm);
    stack.setDirectionalLayoutMargins(padding);
    stack.setLayoutMarginsRelativeArrangement(true);
    stack.setTranslatesAutoresizingMaskIntoConstraints(false);
    scroll.addSubview(&stack);
    let layout = scroll.contentLayoutGuide();
    activate(
        &[
            scroll
                .topAnchor()
                .constraintEqualToAnchor(&root.topAnchor()),
            scroll
                .bottomAnchor()
                .constraintEqualToAnchor(&root.keyboardLayoutGuide().topAnchor()),
            scroll
                .leadingAnchor()
                .constraintEqualToAnchor(&root.leadingAnchor()),
            scroll
                .trailingAnchor()
                .constraintEqualToAnchor(&root.trailingAnchor()),
            stack
                .topAnchor()
                .constraintEqualToAnchor(&layout.topAnchor()),
            stack
                .bottomAnchor()
                .constraintEqualToAnchor(&layout.bottomAnchor()),
            stack
                .leadingAnchor()
                .constraintEqualToAnchor(&layout.leadingAnchor()),
            stack
                .trailingAnchor()
                .constraintEqualToAnchor(&layout.trailingAnchor()),
            stack
                .widthAnchor()
                .constraintEqualToAnchor(&scroll.frameLayoutGuide().widthAnchor()),
        ],
        mtm,
    );
    (scroll, stack)
}

fn navigation(
    controller: &UIViewController,
    large_titles: bool,
) -> Retained<UINavigationController> {
    let mtm = controller.mtm();
    let nav = UINavigationController::initWithRootViewController(
        UINavigationController::alloc(mtm),
        controller,
    );
    nav.navigationBar().setPrefersLargeTitles(large_titles);
    unsafe { nav.navigationBar().setTintColor(Some(&tint())) };
    nav
}

fn remove_content(stack: &UIStackView) {
    for view in stack.arrangedSubviews().iter() {
        stack.removeArrangedSubview(&view);
        view.removeFromSuperview();
    }
}

fn text(text: &str, size: f64, mtm: MainThreadMarker) -> Retained<UILabel> {
    let text = label(
        text,
        size,
        unsafe { UIFontWeightRegular },
        &UIColor::labelColor(),
        mtm,
    );
    text.setNumberOfLines(0);
    text
}

fn secondary(text: &str, size: f64, mtm: MainThreadMarker) -> Retained<UILabel> {
    let text = label(
        text,
        size,
        unsafe { UIFontWeightRegular },
        &UIColor::secondaryLabelColor(),
        mtm,
    );
    text.setNumberOfLines(0);
    text
}

fn heading(title: &str, size: f64, mtm: MainThreadMarker) -> Retained<UILabel> {
    let title = text(title, size, mtm);
    unsafe { title.setFont(Some(&serif_font(size, UIFontWeightBold))) };
    title
}

fn button(
    title: &str,
    prominent: bool,
    handler: impl Fn() + 'static,
    mtm: MainThreadMarker,
) -> Retained<UIButton> {
    let configuration = if prominent {
        UIButtonConfiguration::filledButtonConfiguration(mtm)
    } else {
        UIButtonConfiguration::tintedButtonConfiguration(mtm)
    };
    configuration.setTitle(Some(&NSString::from_str(title)));
    configuration.setCornerStyle(objc2_ui_kit::UIButtonConfigurationCornerStyle::Capsule);
    configuration.setBaseBackgroundColor(Some(&tint()));
    let foreground = if prominent {
        adaptive_color(UIColor::whiteColor(), rgb(0x112e2b))
    } else {
        tint()
    };
    configuration.setBaseForegroundColor(Some(&foreground));
    UIButton::buttonWithConfiguration_primaryAction(&configuration, Some(&action(handler, mtm)))
}

fn bar_item(
    title: &str,
    icon: &str,
    handler: impl Fn() + 'static,
    mtm: MainThreadMarker,
) -> Retained<UIBarButtonItem> {
    let action = action(handler, mtm);
    action.setImage(symbol(icon, 18.0).as_deref());
    let item = UIBarButtonItem::initWithPrimaryAction(UIBarButtonItem::alloc(mtm), Some(&action));
    item.setAccessibilityLabel(Some(&NSString::from_str(title)), mtm);
    item
}

fn close_item(controller: &UIViewController) -> Retained<UIBarButtonItem> {
    let weak = Weak::from(controller);
    bar_item(
        "Close",
        "xmark",
        move || {
            if let Some(controller) = weak.load() {
                controller.dismissViewControllerAnimated_completion(true, None);
            }
        },
        controller.mtm(),
    )
}

fn modal(
    presenter: &UIViewController,
    sheet: &UIViewController,
    completion: Option<&block2::DynBlock<dyn Fn()>>,
) -> bool {
    let mut presenter = presenter.retain();
    while let Some(presented) = presenter.presentedViewController() {
        if presented.isBeingDismissed() || presented.isBeingPresented() {
            return false;
        }
        presenter = presented;
    }
    if presenter.view().and_then(|view| view.window()).is_none() {
        return false;
    }
    presenter.presentViewController_animated_completion(sheet, true, completion);
    true
}

fn alert(controller: &UIViewController, title: &str, message: &str) {
    let mtm = controller.mtm();
    let dialog = UIAlertController::alertControllerWithTitle_message_preferredStyle(
        Some(&NSString::from_str(title)),
        Some(&NSString::from_str(message)),
        UIAlertControllerStyle::Alert,
        mtm,
    );
    let ok = UIAlertAction::actionWithTitle_style_handler(
        Some(&NSString::from_str("OK")),
        UIAlertActionStyle::Default,
        None,
        mtm,
    );
    dialog.addAction(&ok);
    modal(controller, &dialog, None);
}

fn loading(mtm: MainThreadMarker) -> Retained<UIStackView> {
    let view = vertical(9.0, mtm);
    view.setAlignment(UIStackViewAlignment::Center);
    view.setDirectionalLayoutMargins(insets(32.0, 0.0, 22.0, 0.0));
    view.setLayoutMarginsRelativeArrangement(true);
    let spinner = UIActivityIndicatorView::initWithActivityIndicatorStyle(
        UIActivityIndicatorView::alloc(mtm),
        UIActivityIndicatorViewStyle::Medium,
    );
    spinner.startAnimating();
    view.addArrangedSubview(&spinner);
    view.addArrangedSubview(&secondary("Loading…", 15.0, mtm));
    view
}

fn cover_view(
    store: &Rc<Store>,
    book: &BookSummary,
    width: f64,
    height: f64,
    mtm: MainThreadMarker,
) -> Retained<UIImageView> {
    let view = UIImageView::initWithImage(
        UIImageView::alloc(mtm),
        symbol("book.closed.fill", width.min(28.0) * 0.7).as_deref(),
    );
    unsafe { view.setTintColor(Some(&UIColor::tertiaryLabelColor())) };
    view.setBackgroundColor(Some(&UIColor::tertiarySystemFillColor()));
    view.setContentMode(UIViewContentMode::ScaleAspectFit);
    view.setClipsToBounds(true);
    view.layer().setCornerRadius(5.0);
    activate(
        &[
            view.widthAnchor().constraintEqualToConstant(width),
            view.heightAnchor().constraintEqualToConstant(height),
        ],
        mtm,
    );
    store.cover(book, &view);
    view
}

fn book_button(
    book: &BookSummary,
    handler: impl Fn() + 'static,
    mtm: MainThreadMarker,
) -> Retained<UIButton> {
    let button = UIButton::new(mtm);
    let title = match &book.author {
        Some(author) => format!("{} by {author}", book.title),
        None => book.title.clone(),
    };
    button.setAccessibilityLabel(Some(&NSString::from_str(&title)), mtm);
    button.addAction_forControlEvents(
        &action(handler, mtm),
        UIControlEvents::PrimaryActionTriggered,
    );
    button
}

fn book_row(
    store: &Rc<Store>,
    controller: &UIViewController,
    book: &BookSummary,
) -> Retained<UIStackView> {
    let mtm = controller.mtm();
    let cover = cover_view(store, book, 44.0, 63.0, mtm);
    let text_block = vertical(3.0, mtm);
    let title = label(
        &book.title,
        16.0,
        unsafe { UIFontWeightSemibold },
        &UIColor::labelColor(),
        mtm,
    );
    title.setNumberOfLines(2);
    text_block.addArrangedSubview(&title);
    if let Some(author) = &book.author {
        let author = secondary(author, 14.0, mtm);
        author.setNumberOfLines(1);
        text_block.addArrangedSubview(&author);
    }
    if let Some(format) = &book.extension {
        text_block.addArrangedSubview(&secondary(&format.to_ascii_uppercase(), 11.0, mtm));
    }
    let info = horizontal(12.0, mtm);
    info.addArrangedSubview(&cover);
    info.addArrangedSubview(&text_block);
    book_hit_area(store, controller, book, &cover, &info);

    let row = horizontal(10.0, mtm);
    row.addArrangedSubview(&info);
    let from = Weak::from(controller);
    let source = Weak::from(&*cover);
    let get_store = store.clone();
    let selected = book.clone();
    let get = button(
        "Get",
        false,
        move || {
            if let Some(from) = from.load() {
                product::open(
                    &get_store,
                    &from,
                    selected.clone(),
                    source.load().as_deref(),
                    true,
                );
            }
        },
        mtm,
    );
    get.widthAnchor()
        .constraintEqualToConstant(74.0)
        .setActive(true);
    get.heightAnchor()
        .constraintGreaterThanOrEqualToConstant(38.0)
        .setActive(true);
    row.addArrangedSubview(&get);
    row
}

fn book_hit_area(
    store: &Rc<Store>,
    controller: &UIViewController,
    book: &BookSummary,
    cover: &UIImageView,
    tile: &UIStackView,
) {
    let mtm = controller.mtm();
    let from = Weak::from(controller);
    let source = Weak::from(cover);
    let store = store.clone();
    let selected = book.clone();
    let tap = book_button(
        book,
        move || {
            if let Some(from) = from.load() {
                product::open(
                    &store,
                    &from,
                    selected.clone(),
                    source.load().as_deref(),
                    false,
                );
            }
        },
        mtm,
    );
    tap.setTranslatesAutoresizingMaskIntoConstraints(false);
    tile.addSubview(&tap);
    activate(
        &[
            tap.topAnchor().constraintEqualToAnchor(&tile.topAnchor()),
            tap.bottomAnchor()
                .constraintEqualToAnchor(&tile.bottomAnchor()),
            tap.leadingAnchor()
                .constraintEqualToAnchor(&tile.leadingAnchor()),
            tap.trailingAnchor()
                .constraintEqualToAnchor(&tile.trailingAnchor()),
        ],
        mtm,
    );
}

fn shelf(
    store: &Rc<Store>,
    controller: &UIViewController,
    books: &[BookSummary],
    width: f64,
) -> Retained<UIScrollView> {
    let mtm = controller.mtm();
    let scroll = UIScrollView::new(mtm);
    scroll.setShowsHorizontalScrollIndicator(false);
    scroll.setDirectionalLockEnabled(true);
    let row = horizontal(13.0, mtm);
    row.setAlignment(UIStackViewAlignment::Top);
    row.setTranslatesAutoresizingMaskIntoConstraints(false);
    scroll.addSubview(&row);
    let content = scroll.contentLayoutGuide();
    let height = width * 1.46;
    activate(
        &[
            scroll
                .heightAnchor()
                .constraintEqualToConstant(height + 48.0),
            row.topAnchor()
                .constraintEqualToAnchor(&content.topAnchor()),
            row.bottomAnchor()
                .constraintEqualToAnchor(&content.bottomAnchor()),
            row.leadingAnchor()
                .constraintEqualToAnchor(&content.leadingAnchor()),
            row.trailingAnchor()
                .constraintEqualToAnchor(&content.trailingAnchor()),
            row.heightAnchor()
                .constraintEqualToAnchor(&scroll.frameLayoutGuide().heightAnchor()),
        ],
        mtm,
    );
    for book in books {
        let tile = vertical(6.0, mtm);
        let cover = cover_view(store, book, width, height, mtm);
        tile.addArrangedSubview(&cover);
        let title = label(
            &book.title,
            14.0,
            unsafe { UIFontWeightSemibold },
            &UIColor::labelColor(),
            mtm,
        );
        title.setNumberOfLines(2);
        let labels = vertical(0.0, mtm);
        labels.addArrangedSubview(&title);
        labels.addArrangedSubview(&UIView::new(mtm));
        tile.addArrangedSubview(&labels);
        book_hit_area(store, controller, book, &cover, &tile);
        row.addArrangedSubview(&tile);
    }
    scroll
}
