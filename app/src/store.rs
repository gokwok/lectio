use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use block2::RcBlock;
use gpui::{BackgroundExecutor, ForegroundExecutor};
use lectio_core::library::{Book, StoreEdition};
use lectio_core::store::{self, BookSummary, Session};
use objc2::rc::{Retained, Weak};
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly, Message};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage,
    CGInterpolationQuality, CGLineCap,
};
use objc2_foundation::{NSArray, NSCache, NSData, NSDictionary, NSString};
use objc2_ui_kit::{
    NSDirectionalEdgeInsets, NSFontAttributeName, NSLayoutConstraint, NSObjectUIAccessibility,
    UIActivityIndicatorView, UIActivityIndicatorViewStyle, UIAlertAction, UIAlertActionStyle,
    UIAlertController, UIAlertControllerStyle, UIBarButtonItem, UIBezierPath, UIButton,
    UIButtonConfiguration, UIColor, UIControlContentHorizontalAlignment, UIControlEvents, UIFont,
    UIFontWeightBold, UIFontWeightRegular, UIFontWeightSemibold, UIGraphicsImageRenderer,
    UIGraphicsImageRendererContext, UIImage, UIImageRenderingMode, UIImageView, UILabel,
    UILayoutConstraintAxis, UINavigationController, UINavigationItemBackButtonDisplayMode,
    UINavigationItemLargeTitleDisplayMode, UIScrollView, UIScrollViewKeyboardDismissMode,
    UIStackView, UIStackViewAlignment, UIView, UIViewContentMode, UIViewController,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::localization::{tr, tr_numbers};
use crate::native::{action, label, serif_font, styled, symbol};
use crate::shelf::{finished_cover, press_feedback, shade_cover};
use crate::shell::{ShellEvent, appearance_color, localized_decimal, localized_fields};
use crate::tabs;

mod account;
mod catalog;
mod product;
mod search;

pub(crate) use account::{
    Tone, action_row, caption, ink, menu_item, nav_row, page_color, read_secret, remove_secret,
    rgb, section, subpage, value_row, write_secret,
};
pub(crate) use catalog::{HERO_BAND_HEIGHT, HomeShelf, band_backdrop};
use product::Siblings;
pub(crate) use search::SearchScreen;

#[cfg(debug_assertions)]
pub(crate) mod debug;

pub(crate) enum Event {
    Downloaded {
        path: Rc<tempfile::TempPath>,
        edition: StoreEdition,
        filename: Option<String>,
    },
}

pub(crate) struct Store {
    domain: String,
    library: PathBuf,
    cache_dir: PathBuf,
    feed_dir: PathBuf,
    history_file: PathBuf,
    history: RefCell<History>,
    session: RefCell<anyhow::Result<Option<Session>>>,
    /// 上次从接口拿到的账号资料：再打开账户页先画它，接口回来没变就不重画。
    account: RefCell<Option<(Session, store::Account)>>,
    signing_in: Cell<bool>,
    account_observers: RefCell<Vec<AccountObserver>>,
    catalog: catalog::Catalog,
    downloads: RefCell<HashMap<StoreEdition, ActiveDownload>>,
    library_books: RefCell<HashMap<StoreEdition, String>>,
    download_buttons: RefCell<HashMap<StoreEdition, Vec<DownloadButton>>>,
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

struct DownloadButton {
    button: Weak<UIButton>,
    style: DownloadButtonStyle,
    supported: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DownloadButtonStyle {
    Compact,
    Large,
    Cloud,
}

struct ActiveDownload {
    owner: Weak<UIViewController>,
    progress: Arc<Mutex<TransferProgress>>,
    phase: DownloadPhase,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TransferProgress {
    Percent(u8),
    Kilobytes(u64),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DownloadPhase {
    Transferring(TransferProgress),
    Importing,
}

enum DownloadFailure {
    Request,
    Staging,
    Import,
    DrmProtected,
}

fn download_ring(size: f64, percent: u8) -> Retained<UIImage> {
    use std::f64::consts::{FRAC_PI_2, TAU};

    let renderer = UIGraphicsImageRenderer::initWithSize(
        UIGraphicsImageRenderer::alloc(),
        CGSize::new(size, size),
    );
    let draw = RcBlock::new(move |_: NonNull<UIGraphicsImageRendererContext>| {
        let center = CGPoint::new(size / 2.0, size / 2.0);
        let line = 2.0;
        let start = -FRAC_PI_2;
        let arc = |fraction: f64| {
            let path = UIBezierPath::bezierPathWithArcCenter_radius_startAngle_endAngle_clockwise(
                center,
                (size - line) / 2.0,
                start,
                start + TAU * fraction,
                true,
            );
            path.setLineWidth(line);
            path.setLineCapStyle(CGLineCap::Round);
            path.stroke();
        };
        UIColor::colorWithWhite_alpha(0.0, 0.24).setStroke();
        arc(1.0);
        if percent > 0 {
            UIColor::blackColor().setStroke();
            arc(f64::from(percent) / 100.0);
        }
    });
    // The renderer executes the drawing block synchronously.
    let image = unsafe { renderer.imageWithActions(RcBlock::as_ptr(&draw)) };
    image.imageWithRenderingMode(UIImageRenderingMode::AlwaysTemplate)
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
        let store = Rc::new(Self {
            session: RefCell::new(if crate::simulator_guest() {
                Ok(None)
            } else {
                account::read_session(&domain)
            }),
            account: RefCell::new(None),
            domain,
            library,
            cache_dir: home.join("Library/Caches/Lectio/StoreCovers"),
            feed_dir: home.join("Library/Caches/Lectio/StoreFeeds"),
            history_file,
            history: RefCell::new(history),
            signing_in: Cell::new(false),
            account_observers: RefCell::new(Vec::new()),
            catalog: catalog::Catalog::new(),
            downloads: RefCell::new(HashMap::new()),
            library_books: RefCell::new(HashMap::new()),
            download_buttons: RefCell::new(HashMap::new()),
            covers: cache,
            cover_queue: RefCell::new(VecDeque::new()),
            cover_waiters: RefCell::new(HashMap::new()),
            covers_in_flight: Cell::new(0),
            background: cx.background_executor().clone(),
            foreground: cx.foreground_executor().clone(),
            emit: Box::new(emit),
        });
        // 书单缓存 7 天、封面 30 天没用到就删掉；封面每次读到都会刷新修改时间。
        let feeds = store.feed_dir.clone();
        let covers = store.cache_dir.clone();
        store.run(
            move || {
                for (dir, days) in [(feeds, 7), (covers, 30)] {
                    let Ok(entries) = std::fs::read_dir(&dir) else {
                        continue;
                    };
                    let limit = Duration::from_secs(days * 24 * 3600);
                    for entry in entries.flatten() {
                        let old = entry
                            .metadata()
                            .and_then(|metadata| metadata.modified())
                            .is_ok_and(|modified| modified.elapsed().is_ok_and(|age| age > limit));
                        if old {
                            let _ = std::fs::remove_file(entry.path());
                        }
                    }
                }
            },
            |()| {},
        );
        store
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

    fn update_session(&self, result: anyhow::Result<Option<Session>>) {
        let changed = self.session.borrow().as_ref().ok().and_then(Option::as_ref)
            != result.as_ref().ok().and_then(Option::as_ref);
        *self.session.borrow_mut() = result;
        if changed {
            self.catalog.forget_recommendations();
            let _ = std::fs::remove_file(self.feed_dir.join("recommended.json"));
        }
        self.account_changed();
    }

    pub(crate) fn observe_account(&self, owner: &UIViewController, refresh: impl Fn() + 'static) {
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

    pub(crate) fn update_library(&self, books: &[Book]) {
        let editions: HashMap<_, _> = books
            .iter()
            .filter(|book| book.file.is_some())
            .filter_map(|book| Some((book.store_edition.clone()?, book.id.clone())))
            .collect();
        let mut previous = self.library_books.borrow_mut();
        let changed: Vec<_> = previous
            .keys()
            .chain(
                editions
                    .keys()
                    .filter(|edition| !previous.contains_key(*edition)),
            )
            .filter(|edition| previous.get(*edition) != editions.get(*edition))
            .cloned()
            .collect();
        *previous = editions;
        drop(previous);
        for edition in changed {
            self.refresh_download_buttons(&edition);
        }
    }

    fn refresh_download_buttons(&self, edition: &StoreEdition) {
        let reading = self.library_books.borrow().contains_key(edition);
        let phase = self
            .downloads
            .borrow()
            .get(edition)
            .map(|download| download.phase);
        let percent = match phase {
            Some(DownloadPhase::Transferring(TransferProgress::Percent(percent))) => Some(percent),
            Some(DownloadPhase::Importing) => Some(100),
            _ => None,
        };
        let mut value = percent.map(|percent| tr_numbers("{0}%", &[usize::from(percent)]));
        if let Some(DownloadPhase::Transferring(TransferProgress::Kilobytes(kilobytes))) = phase
            && kilobytes > 0
        {
            value = Some(tr_numbers("{0} KB", &[kilobytes as usize]));
        }
        let mut buttons = self.download_buttons.borrow_mut();
        let Some(watchers) = buttons.get_mut(edition) else {
            return;
        };
        watchers.retain(|watcher| {
            let Some(button) = watcher.button.load() else {
                return false;
            };
            let Some(config) = button.configuration() else {
                return false;
            };
            let title = match (phase, watcher.style) {
                (Some(DownloadPhase::Importing), DownloadButtonStyle::Large) => tr("Importing…"),
                (Some(DownloadPhase::Transferring(_)), DownloadButtonStyle::Large) => {
                    value.clone().unwrap_or_default()
                }
                (Some(_), _) | (None, DownloadButtonStyle::Cloud) => String::new(),
                (None, _) if reading => tr("Read"),
                (None, DownloadButtonStyle::Compact) => tr("GET"),
                (None, DownloadButtonStyle::Large) => tr("Get"),
            };
            let color = UIColor::labelColor();
            if watcher.style == DownloadButtonStyle::Compact {
                let font = UIFont::systemFontOfSize_weight(11.0, unsafe { UIFontWeightSemibold });
                config.setAttributedTitle(Some(&styled(&title, &font, &color)));
            } else {
                config.setTitle(Some(&NSString::from_str(&title)));
            }
            let image = if let Some(percent) = percent {
                let size = if watcher.style == DownloadButtonStyle::Large {
                    19.0
                } else {
                    15.0
                };
                Some(download_ring(size, percent))
            } else if phase.is_none() && watcher.style == DownloadButtonStyle::Cloud {
                symbol("icloud.and.arrow.down", 15.0)
            } else {
                None
            };
            config.setImage(image.as_deref());
            config.setImagePadding(7.0);
            config.setShowsActivityIndicator(phase.is_some() && percent.is_none());
            button.setConfiguration(Some(&config));
            let accessibility_title = match phase {
                Some(DownloadPhase::Transferring(_)) => tr("Downloading"),
                Some(DownloadPhase::Importing) => tr("Importing…"),
                None => title,
            };
            button.setAccessibilityLabel(
                Some(&NSString::from_str(&accessibility_title)),
                button.mtm(),
            );
            let accessibility_value = value.as_deref().map(NSString::from_str);
            button.setAccessibilityValue(accessibility_value.as_deref(), button.mtm());
            if watcher.style == DownloadButtonStyle::Cloud {
                button.setIsAccessibilityElement(phase.is_some(), button.mtm());
            }
            button.setUserInteractionEnabled(
                phase.is_none() && watcher.style != DownloadButtonStyle::Cloud,
            );
            button.setHidden(if watcher.style == DownloadButtonStyle::Cloud {
                reading
            } else {
                !watcher.supported && !reading && phase.is_none()
            });
            true
        });
        if watchers.is_empty() {
            buttons.remove(edition);
        }
    }

    fn watch_download_button(
        &self,
        edition: &StoreEdition,
        button: &UIButton,
        style: DownloadButtonStyle,
        supported: bool,
    ) {
        let mut download_buttons = self.download_buttons.borrow_mut();
        let watchers = download_buttons.entry(edition.clone()).or_default();
        watchers.retain(|watcher| watcher.button.load().is_some());
        watchers.push(DownloadButton {
            button: Weak::from(button),
            style,
            supported,
        });
        drop(download_buttons);
        self.refresh_download_buttons(edition);
    }

    pub(crate) fn watch_download_badge(&self, edition: &StoreEdition, button: &UIButton) {
        self.watch_download_button(edition, button, DownloadButtonStyle::Cloud, true);
    }

    fn request_download(self: &Rc<Self>, owner: &UIViewController, book: &BookSummary) {
        self.download_edition(
            owner,
            StoreEdition {
                id: book.id,
                hash: book.hash.clone(),
            },
        );
    }

    pub(crate) fn download_edition(
        self: &Rc<Self>,
        owner: &UIViewController,
        edition: StoreEdition,
    ) {
        if self.downloads.borrow().contains_key(&edition)
            || self.library_books.borrow().contains_key(&edition)
        {
            return;
        }
        #[cfg(all(debug_assertions, target_abi = "sim"))]
        let fixture = debug::download_fixture(&edition);
        #[cfg(not(all(debug_assertions, target_abi = "sim")))]
        let fixture: Option<PathBuf> = None;
        let session = self.session();
        if session.is_none() && fixture.is_none() {
            if self.session.borrow().is_err() {
                alert(
                    owner,
                    &tr("Account Unavailable"),
                    &tr("Open Account to retry loading your session from Keychain."),
                );
            } else {
                let source = Weak::from(owner);
                let store = self.clone();
                self.present_sign_in(
                    owner,
                    Some(Rc::new(move || {
                        if let Some(owner) = source.load() {
                            store.download_edition(&owner, edition.clone());
                        }
                    })),
                );
            }
            return;
        }
        let initial = TransferProgress::Kilobytes(0);
        let progress = Arc::new(Mutex::new(initial));
        self.downloads.borrow_mut().insert(
            edition.clone(),
            ActiveDownload {
                owner: Weak::from(owner),
                progress: progress.clone(),
                phase: DownloadPhase::Transferring(initial),
            },
        );
        self.refresh_download_buttons(&edition);
        let store = self.clone();
        let requested = edition.clone();
        let transfer = progress.clone();
        self.foreground
            .spawn(async move {
                loop {
                    store.background.timer(Duration::from_millis(100)).await;
                    let progress = *transfer.lock().expect("download progress");
                    let mut active = store.downloads.borrow_mut();
                    let Some(download) = active.get_mut(&requested).filter(|download| {
                        Arc::ptr_eq(&download.progress, &transfer)
                            && matches!(download.phase, DownloadPhase::Transferring(_))
                    }) else {
                        break;
                    };
                    let phase = DownloadPhase::Transferring(progress);
                    if download.phase != phase {
                        download.phase = phase;
                        drop(active);
                        store.refresh_download_buttons(&requested);
                    }
                }
            })
            .detach();
        let domain = self.domain.clone();
        let requested = edition.clone();
        let store = self.clone();
        self.run(
            move || {
                let update = |transfer: store::DownloadProgress| {
                    *progress.lock().expect("download progress") = transfer
                        .percent()
                        .map(TransferProgress::Percent)
                        .unwrap_or_else(|| TransferProgress::Kilobytes(transfer.received / 1024));
                };
                if let Some(fixture) = fixture {
                    let file =
                        std::fs::File::open(&fixture).map_err(|_| DownloadFailure::Staging)?;
                    let total = file.metadata().map_err(|_| DownloadFailure::Staging)?.len();
                    let bytes = store::read_download(file, Some(total), |progress| {
                        update(progress);
                        std::thread::sleep(Duration::from_millis(90));
                    })
                    .map_err(|_| DownloadFailure::Staging)?;
                    let path = stage_download(
                        &bytes,
                        fixture.extension().and_then(|ext| ext.to_str()),
                        &std::env::temp_dir(),
                    )?;
                    let filename = fixture
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned());
                    return Ok((path, filename));
                }
                let session = session.ok_or(DownloadFailure::Request)?;
                let download =
                    store::download(&domain, &session, requested.id, &requested.hash, update)
                        .map_err(|_| DownloadFailure::Request)?;
                let path = stage_download(
                    &download.bytes,
                    download.extension.as_deref(),
                    &std::env::temp_dir(),
                )?;
                Ok((path, download.filename))
            },
            move |result| match result {
                Ok((path, filename)) => {
                    if let Some(download) = store.downloads.borrow_mut().get_mut(&edition) {
                        download.phase = DownloadPhase::Importing;
                    }
                    store.refresh_download_buttons(&edition);
                    (store.emit)(Event::Downloaded {
                        path: Rc::new(path),
                        edition,
                        filename,
                    });
                }
                Err(failure) => store.download_finished(&edition, Err(failure)),
            },
        );
    }

    pub(crate) fn download_imported(
        &self,
        edition: &StoreEdition,
        result: &anyhow::Result<String>,
    ) {
        self.download_finished(
            edition,
            result.as_ref().cloned().map_err(|error| {
                if error.is::<lectio_core::mobi::DrmProtected>() {
                    DownloadFailure::DrmProtected
                } else {
                    DownloadFailure::Import
                }
            }),
        );
    }

    fn download_finished(&self, edition: &StoreEdition, result: Result<String, DownloadFailure>) {
        let owner = self.downloads.borrow_mut().remove(edition);
        match result {
            Ok(id) => {
                self.library_books.borrow_mut().insert(edition.clone(), id);
            }
            Err(failure) => {
                if let Some(owner) = owner.and_then(|download| download.owner.load()) {
                    download_error(&owner, failure);
                }
            }
        }
        self.refresh_download_buttons(edition);
        self.account_changed();
    }

    /// 缓存里存的是已经做好圆角和书脊的封面，按网址和格子大小分开存：主线程上只剩贴图。
    fn cover(self: &Rc<Self>, book: &BookSummary, view: &UIImageView) {
        let Some(url) = book.cover_url.as_ref() else {
            return;
        };
        let slot = view.bounds().size;
        let key = finished_key(url, slot);
        if let Some(finished) = unsafe { self.covers.objectForKey(&key) } {
            show_cover(view, &finished);
            return;
        }
        // 下载过、只是没按这个大小做过（比如点开商品页）：当场做，免得过渡时封面先空一下。
        if let Some(art) = unsafe { self.covers.objectForKey(&NSString::from_str(url)) } {
            let finished = finished_cover(&art, fitted(&art, slot));
            unsafe { self.covers.setObject_forKey(&finished, &key) };
            show_cover(view, &finished);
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

    /// 读文件、解码、缩小和画书脊都在后台线程做：启动时书店一下要摆几十本封面，放在主线程上一本 1–5ms。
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
            let mut slots: Vec<CGSize> = Vec::new();
            for view in waiters.iter().filter_map(|view| view.load()) {
                let slot = view.bounds().size;
                if !slots.contains(&slot) {
                    slots.push(slot);
                }
            }
            drop(pending);
            self.covers_in_flight.set(self.covers_in_flight.get() + 1);
            let remote = url.clone();
            let dir = self.cache_dir.clone();
            let store = Rc::downgrade(self);
            self.run(
                move || {
                    let bytes = cover_bytes(&dir, &remote).ok()?;
                    let art = UIImage::imageWithData(&NSData::with_bytes(&bytes))?;
                    let finished: Vec<(CGSize, Retained<UIImage>)> = slots
                        .into_iter()
                        .map(|slot| (slot, finished_cover(&art, fitted(&art, slot))))
                        .collect();
                    Some((art, finished))
                },
                move |finished| {
                    let Some(store) = store.upgrade() else {
                        return;
                    };
                    store.covers_in_flight.set(store.covers_in_flight.get() - 1);
                    let waiters = store.cover_waiters.borrow_mut().remove(&url);
                    if let (Some((art, finished)), Some(waiters)) = (finished, waiters) {
                        unsafe {
                            store
                                .covers
                                .setObject_forKey(&art, &NSString::from_str(&url))
                        };
                        for (slot, image) in &finished {
                            unsafe {
                                store
                                    .covers
                                    .setObject_forKey(image, &finished_key(&url, *slot))
                            };
                        }
                        // 后台开工以后才排进来、格子大小又不一样的（同一本书出现在另一排），再排一轮按它的大小做：
                        // 这时它们还没有封面，晚一点出来不算跳。
                        let mut late = Vec::new();
                        for view in waiters {
                            let Some(loaded) = view.load() else {
                                continue;
                            };
                            let slot = loaded.bounds().size;
                            match finished.iter().find(|(size, _)| *size == slot) {
                                Some((_, image)) => show_cover(&loaded, image),
                                None => late.push(view),
                            }
                        }
                        if !late.is_empty() {
                            store.cover_waiters.borrow_mut().insert(url.clone(), late);
                            store.cover_queue.borrow_mut().push_back(url);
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
        let _ = file.set_modified(std::time::SystemTime::now());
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

/// 书店和主页只摆封面像一本书的书：封面下载得到、比例在 0.58–0.78 之间（横版套装、方形图不要）、
/// 不是一片纯色的占位图。按原顺序返回合格的书，封面顺带进了磁盘缓存，界面能一次摆齐。
fn presentable(books: Vec<BookSummary>, covers: &Path) -> Vec<BookSummary> {
    let workers = 12;
    let per_worker = books.len().div_ceil(workers).max(1);
    let verdicts: Vec<bool> = std::thread::scope(|scope| {
        let handles: Vec<_> = books
            .chunks(per_worker)
            .map(|chunk| {
                let checks = scope.spawn(move || {
                    chunk
                        .iter()
                        .map(|book| {
                            book.cover_url.as_deref().is_some_and(|url| {
                                cover_bytes(covers, url).is_ok_and(|bytes| book_like(&bytes))
                            })
                        })
                        .collect::<Vec<_>>()
                });
                (chunk.len(), checks)
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|(len, checks)| checks.join().unwrap_or_else(|_| vec![false; len]))
            .collect()
    });
    books
        .into_iter()
        .zip(verdicts)
        .filter_map(|(book, keep)| keep.then_some(book))
        .collect()
}

fn book_like(bytes: &[u8]) -> bool {
    let Some(art) = UIImage::imageWithData(&NSData::with_bytes(bytes)) else {
        return false;
    };
    // SAFETY: 刚解码好的图片，尺寸和 CGImage 随时可读。
    let size = unsafe { art.size() };
    if size.height <= 0.0 || !(0.58..=0.78).contains(&(size.width / size.height)) {
        return false;
    }
    let Some(cg) = (unsafe { art.CGImage() }) else {
        return false;
    };
    const W: usize = 60;
    const H: usize = 90;
    let mut gray = [0_u8; W * H];
    // SAFETY: 缓冲区活得比上下文久，上下文在读缓冲区之前就释放了。
    let context = unsafe {
        CGBitmapContextCreate(
            gray.as_mut_ptr().cast(),
            W,
            H,
            8,
            W,
            CGColorSpace::new_device_gray().as_deref(),
            0,
        )
    };
    let Some(context) = context else {
        return false;
    };
    CGContext::draw_image(
        Some(&context),
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(W as f64, H as f64)),
        Some(&cg),
    );
    drop(context);
    let (low, high) = gray.iter().fold((u8::MAX, 0), |(low, high), &value| {
        (low.min(value), high.max(value))
    });
    if high - low <= 12 {
        return false;
    }
    // 立体效果图、套装和实物照：书放在纯白底上，至少三个角是纯白，往里几格就是书。
    // 只要两个角会把白底的漫画和带白边的平面封面也筛掉，602 张封面实测三个角误伤最少。
    let pixel = |x: usize, y: usize| u32::from(gray[y * W + x]);
    let background_corners = [(0, 0), (W - 1, 0), (0, H - 1), (W - 1, H - 1)]
        .into_iter()
        .filter(|&(cx, cy)| {
            let step = |origin: usize, offset: usize| {
                if origin == 0 { offset } else { origin - offset }
            };
            let corner: Vec<u32> = (0..2)
                .flat_map(|i| (0..2).map(move |j| (i, j)))
                .map(|(i, j)| pixel(step(cx, i), step(cy, j)))
                .collect();
            let inward: u32 = (6..9)
                .flat_map(|i| (6..9).map(move |j| (i, j)))
                .map(|(i, j)| pixel(step(cx, i), step(cy, j)))
                .sum::<u32>()
                / 9;
            let mean = corner.iter().sum::<u32>() / 4;
            corner.iter().all(|&value| value >= 244) && mean >= inward + 50
        })
        .count();
    background_corners < 3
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

pub(crate) fn vertical(spacing: f64, mtm: MainThreadMarker) -> Retained<UIStackView> {
    let stack = UIStackView::new(mtm);
    stack.setAxis(UILayoutConstraintAxis::Vertical);
    stack.setSpacing(spacing);
    stack
}

pub(crate) fn horizontal(spacing: f64, mtm: MainThreadMarker) -> Retained<UIStackView> {
    let stack = UIStackView::new(mtm);
    stack.setAlignment(UIStackViewAlignment::Center);
    stack.setSpacing(spacing);
    stack
}

pub(crate) fn insets(top: f64, left: f64, bottom: f64, right: f64) -> NSDirectionalEdgeInsets {
    NSDirectionalEdgeInsets {
        top,
        leading: left,
        bottom,
        trailing: right,
    }
}

pub(crate) fn activate(constraints: &[Retained<NSLayoutConstraint>], mtm: MainThreadMarker) {
    NSLayoutConstraint::activateConstraints(&NSArray::from_retained_slice(constraints), mtm);
}

pub(crate) fn page(
    controller: &UIViewController,
    title: &str,
    spacing: f64,
    padding: NSDirectionalEdgeInsets,
) -> (Retained<UIScrollView>, Retained<UIStackView>) {
    let mtm = controller.mtm();
    let root = controller.view().expect("UIKit controller view");
    root.setBackgroundColor(Some(&UIColor::systemBackgroundColor()));
    controller.setTitle(Some(&NSString::from_str(title)));
    let item = controller.navigationItem();
    item.setLargeTitleDisplayMode(UINavigationItemLargeTitleDisplayMode::Always);
    item.setBackButtonDisplayMode(UINavigationItemBackButtonDisplayMode::Minimal);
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

pub(crate) fn navigation(
    controller: &UIViewController,
    large_titles: bool,
) -> Retained<UINavigationController> {
    let mtm = controller.mtm();
    if large_titles {
        return tabs::navigation(controller, mtm);
    }
    let nav = UINavigationController::initWithRootViewController(
        UINavigationController::alloc(mtm),
        controller,
    );
    let bar = nav.navigationBar();
    unsafe {
        bar.setTintColor(Some(&UIColor::labelColor()));
        let title = serif_font(18.0, UIFontWeightBold);
        bar.setTitleTextAttributes(Some(&NSDictionary::from_slices(
            &[NSFontAttributeName],
            &[title.as_ref()],
        )));
    }
    nav
}

fn tab_title(controller: &UIViewController, title: &str) {
    controller.setTitle(Some(&NSString::from_str(title)));
    controller
        .navigationItem()
        .setLargeTitleDisplayMode(UINavigationItemLargeTitleDisplayMode::Inline);
}

pub(crate) fn remove_content(stack: &UIStackView) {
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

pub(crate) fn padded(view: &UIView, padding: NSDirectionalEdgeInsets) -> Retained<UIStackView> {
    let wrapper = vertical(0.0, view.mtm());
    wrapper.setDirectionalLayoutMargins(padding);
    wrapper.setLayoutMarginsRelativeArrangement(true);
    wrapper.addArrangedSubview(view);
    wrapper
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
        UIButtonConfiguration::plainButtonConfiguration(mtm)
    };
    configuration.setTitle(Some(&NSString::from_str(title)));
    configuration.setCornerStyle(objc2_ui_kit::UIButtonConfigurationCornerStyle::Capsule);
    if prominent {
        configuration.setBaseBackgroundColor(Some(&UIColor::labelColor()));
        configuration.setBaseForegroundColor(Some(&UIColor::systemBackgroundColor()));
    } else {
        configuration.setBaseForegroundColor(Some(&UIColor::labelColor()));
    }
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

pub(crate) fn close_item(controller: &UIViewController) -> Retained<UIBarButtonItem> {
    let weak = Weak::from(controller);
    bar_item(
        &tr("Close"),
        "xmark",
        move || {
            if let Some(controller) = weak.load() {
                controller.dismissViewControllerAnimated_completion(true, None);
            }
        },
        controller.mtm(),
    )
}

pub(crate) fn modal(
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

pub(crate) fn alert(controller: &UIViewController, title: &str, message: &str) {
    let mtm = controller.mtm();
    let dialog = UIAlertController::alertControllerWithTitle_message_preferredStyle(
        Some(&NSString::from_str(title)),
        Some(&NSString::from_str(message)),
        UIAlertControllerStyle::Alert,
        mtm,
    );
    let ok = UIAlertAction::actionWithTitle_style_handler(
        Some(&NSString::from_str(&tr("OK"))),
        UIAlertActionStyle::Default,
        None,
        mtm,
    );
    dialog.addAction(&ok);
    modal(controller, &dialog, None);
}

fn loading(mtm: MainThreadMarker) -> Retained<UIStackView> {
    let view = vertical(6.0, mtm);
    view.setAlignment(UIStackViewAlignment::Center);
    let spinner = UIActivityIndicatorView::initWithActivityIndicatorStyle(
        UIActivityIndicatorView::alloc(mtm),
        UIActivityIndicatorViewStyle::Medium,
    );
    spinner.startAnimating();
    view.addArrangedSubview(&spinner);
    view.addArrangedSubview(&secondary(&tr("Loading…"), 15.0, mtm));
    view
}

fn page_loading(scroll: &UIScrollView, content: &UIStackView) -> Retained<UIView> {
    let mtm = scroll.mtm();
    let holder = UIView::new(mtm);
    let indicator = loading(mtm);
    indicator.setTranslatesAutoresizingMaskIntoConstraints(false);
    holder.addSubview(&indicator);
    content.addArrangedSubview(&holder);
    activate(
        &[
            holder.heightAnchor().constraintEqualToAnchor_multiplier(
                &scroll.frameLayoutGuide().heightAnchor(),
                0.76,
            ),
            indicator
                .centerXAnchor()
                .constraintEqualToAnchor(&holder.centerXAnchor()),
            indicator
                .centerYAnchor()
                .constraintEqualToAnchor(&holder.centerYAnchor()),
        ],
        mtm,
    );
    holder
}

/// 一本书的封面格子，`width`×`height` 是格子；封面到了以后按原比例底边对齐、左右居中，
/// 和书库用同一套做法（`shelf::finished_cover`）。
fn cover_view(
    store: &Rc<Store>,
    book: &BookSummary,
    width: f64,
    height: f64,
    mtm: MainThreadMarker,
) -> Retained<UIImageView> {
    // 先给出格子大小：缓存里有封面时马上就要按它排，等不到 Auto Layout。
    let view = UIImageView::initWithFrame(
        UIImageView::alloc(mtm),
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, height)),
    );
    view.setBackgroundColor(Some(&UIColor::tertiarySystemFillColor()));
    view.layer().setCornerRadius(2.0);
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

fn finished_key(url: &str, slot: CGSize) -> Retained<NSString> {
    NSString::from_str(&format!("{}x{} {url}", slot.width, slot.height))
}

/// 封面在格子里按比例放得下的最大尺寸。
fn fitted(art: &UIImage, slot: CGSize) -> CGSize {
    // SAFETY: 解码好的图片，尺寸随时可读。
    let natural = unsafe { art.size() };
    let scale = (slot.width / natural.width).min(slot.height / natural.height);
    CGSize::new(natural.width * scale, natural.height * scale)
}

/// `finished` 是 `finished_cover` 按格子做好的封面，底边对齐格子底边、左右居中。
fn show_cover(view: &UIImageView, finished: &UIImage) {
    let slot = view.bounds().size;
    // SAFETY: 同上。
    let size = unsafe { finished.size() };
    view.setImage(Some(finished));
    view.setContentMode(UIViewContentMode::Bottom);
    view.setBackgroundColor(None);
    shade_cover(
        view,
        CGRect::new(
            CGPoint::new((slot.width - size.width) / 2.0, slot.height - size.height),
            size,
        ),
    );
}

fn book_button(
    book: &BookSummary,
    handler: impl Fn() + 'static,
    mtm: MainThreadMarker,
) -> Retained<UIButton> {
    let button = UIButton::new(mtm);
    let title = match &book.author {
        Some(author) if !author.is_empty() => {
            localized_fields("{0} by {1}", &[&book.title, author])
        }
        _ => book.title.clone(),
    };
    button.setAccessibilityLabel(Some(&NSString::from_str(&title)), mtm);
    button.addAction_forControlEvents(
        &action(handler, mtm),
        UIControlEvents::PrimaryActionTriggered,
    );
    button
}

fn book_action(
    store: &Rc<Store>,
    controller: &UIViewController,
    book: &BookSummary,
    compact: bool,
) -> Retained<UIButton> {
    let mtm = controller.mtm();
    let configuration = if compact {
        UIButtonConfiguration::plainButtonConfiguration(mtm)
    } else {
        UIButtonConfiguration::filledButtonConfiguration(mtm)
    };
    configuration.setCornerStyle(objc2_ui_kit::UIButtonConfigurationCornerStyle::Capsule);
    if compact {
        configuration.setContentInsets(insets(0.0, 8.0, 0.0, 8.0));
        let color = UIColor::labelColor();
        configuration.setBaseForegroundColor(Some(&color));
        let background = configuration.background();
        background.setStrokeWidth(1.0);
        background.setStrokeColor(Some(&color));
        configuration.setBackground(&background);
    } else {
        configuration.setBaseBackgroundColor(Some(&appearance_color(
            UIColor::whiteColor(),
            UIColor::colorWithWhite_alpha(0.33, 1.0),
        )));
        configuration.setBaseForegroundColor(Some(&appearance_color(
            UIColor::blackColor(),
            UIColor::whiteColor(),
        )));
    }
    let from = Weak::from(controller);
    let screen_store = store.clone();
    let edition = StoreEdition {
        id: book.id,
        hash: book.hash.clone(),
    };
    let selected = edition.clone();
    let book = book.clone();
    let supported = book
        .extension
        .as_deref()
        .is_none_or(|ext| lectio_core::mobi::import_extension(ext).is_some());
    let get = UIButton::buttonWithConfiguration_primaryAction(
        &configuration,
        Some(&action(
            move || {
                let Some(from) = from.load() else { return };
                let id = screen_store.library_books.borrow().get(&selected).cloned();
                if let Some(id) = id {
                    tabs::emit(ShellEvent::OpenBook(id));
                } else if supported {
                    screen_store.request_download(&from, &book);
                }
            },
            mtm,
        )),
    );
    let height = get
        .heightAnchor()
        .constraintEqualToConstant(if compact { 22.0 } else { 48.0 });
    height.setPriority(999.0);
    height.setActive(true);
    let style = if compact {
        DownloadButtonStyle::Compact
    } else {
        DownloadButtonStyle::Large
    };
    store.watch_download_button(&edition, &get, style, supported);
    get
}

fn rating_text(rating: f32) -> String {
    localized_fields("★ {0}", &[&localized_decimal(rating.into(), 1, 1)])
}

fn book_row(
    store: &Rc<Store>,
    controller: &UIViewController,
    siblings: &Rc<Siblings>,
    book: &BookSummary,
) -> Retained<UIStackView> {
    let mtm = controller.mtm();
    let cover = cover_view(store, book, 52.0, 76.0, mtm);
    let text_block = vertical(2.0, mtm);
    let title = label(
        &book.title,
        14.0,
        unsafe { UIFontWeightSemibold },
        &UIColor::labelColor(),
        mtm,
    );
    title.setNumberOfLines(2);
    text_block.addArrangedSubview(&title);
    if let Some(author) = &book.author {
        let author = secondary(author, 13.0, mtm);
        author.setNumberOfLines(1);
        text_block.addArrangedSubview(&author);
    }
    let caption = match (book.extension.as_deref(), book.rating) {
        (Some(extension), Some(rating)) => localized_fields(
            "{0} · ★ {1}",
            &[
                &extension.to_ascii_uppercase(),
                &localized_decimal(rating.into(), 1, 1),
            ],
        ),
        (Some(extension), None) => extension.to_ascii_uppercase(),
        (None, Some(rating)) => rating_text(rating),
        (None, None) => tr("Book"),
    };
    text_block.addArrangedSubview(&secondary(&caption, 11.0, mtm));
    let info = horizontal(16.0, mtm);
    info.addArrangedSubview(&cover);
    info.addArrangedSubview(&text_block);
    book_hit_area(store, controller, siblings, book, &cover, &info);

    let row = horizontal(16.0, mtm);
    row.addArrangedSubview(&info);
    let get = book_action(store, controller, book, true);
    let width = get.widthAnchor().constraintEqualToConstant(58.0);
    width.setPriority(999.0);
    width.setActive(true);
    row.addArrangedSubview(&get);
    row
}

fn book_hit_area(
    store: &Rc<Store>,
    controller: &UIViewController,
    siblings: &Rc<Siblings>,
    book: &BookSummary,
    cover: &UIImageView,
    tile: &UIStackView,
) {
    let mtm = controller.mtm();
    let from = Weak::from(controller);
    let index = siblings.add(book, Some(cover));
    let siblings = siblings.clone();
    let store = store.clone();
    let tap = book_button(
        book,
        move || {
            if let Some(from) = from.load() {
                product::open(&store, &from, siblings.clone(), index);
            }
        },
        mtm,
    );
    press_feedback(&tap, cover);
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
    let height = (width * 1.5).round();
    let (scroll, row) = cover_rail(height + 85.0, 16.0, mtm);
    let siblings = Siblings::new();
    for book in books {
        let tile = vertical(5.0, mtm);
        tile.setAlignment(UIStackViewAlignment::Leading);
        let cover = cover_view(store, book, width, height, mtm);
        let info = vertical(6.0, mtm);
        info.addArrangedSubview(&cover);
        let labels = vertical(2.0, mtm);
        let title = text(&book.title, 14.0, mtm);
        title.setNumberOfLines(1);
        labels.addArrangedSubview(&title);
        if let Some(author) = &book.author {
            let author = secondary(author, 13.0, mtm);
            author.setNumberOfLines(1);
            labels.addArrangedSubview(&author);
        }
        info.addArrangedSubview(&labels);
        book_hit_area(store, controller, &siblings, book, &cover, &info);
        tile.addArrangedSubview(&info);
        tile.addArrangedSubview(&book_action(store, controller, book, true));
        row.addArrangedSubview(&tile);
    }
    scroll
}

fn cover_rail(
    height: f64,
    spacing: f64,
    mtm: MainThreadMarker,
) -> (Retained<UIScrollView>, Retained<UIStackView>) {
    let scroll = UIScrollView::new(mtm);
    scroll.setShowsHorizontalScrollIndicator(false);
    scroll.setDirectionalLockEnabled(true);
    let row = horizontal(spacing, mtm);
    row.setAlignment(UIStackViewAlignment::Top);
    row.setDirectionalLayoutMargins(insets(0.0, 32.0, 0.0, 32.0));
    row.setLayoutMarginsRelativeArrangement(true);
    row.setTranslatesAutoresizingMaskIntoConstraints(false);
    scroll.addSubview(&row);
    let content = scroll.contentLayoutGuide();
    activate(
        &[
            scroll.heightAnchor().constraintEqualToConstant(height),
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
    (scroll, row)
}

fn stage_download(
    bytes: &[u8],
    extension: Option<&str>,
    dir: &Path,
) -> Result<tempfile::TempPath, DownloadFailure> {
    let extension = if bytes.starts_with(b"%PDF-") {
        Some("pdf")
    } else {
        extension.and_then(lectio_core::mobi::import_extension)
    };
    let suffix = extension.map_or_else(String::new, |ext| format!(".{ext}"));
    let mut temp = tempfile::Builder::new()
        .prefix("lectio-store-")
        .suffix(&suffix)
        .tempfile_in(dir)
        .map_err(|_| DownloadFailure::Staging)?;
    temp.write_all(bytes)
        .map_err(|_| DownloadFailure::Staging)?;
    Ok(temp.into_temp_path())
}

fn download_error(owner: &UIViewController, failure: DownloadFailure) {
    let message = match failure {
        DownloadFailure::Request => {
            "Check your connection and daily download quota, then try again."
        }
        DownloadFailure::Staging => {
            "The book couldn’t be saved on this iPhone. Check your available storage."
        }
        DownloadFailure::Import => "The downloaded file couldn’t be added to your library.",
        DownloadFailure::DrmProtected => lectio_core::mobi::DRM_MESSAGE,
    };
    alert(owner, &tr("Couldn’t Download"), &tr(message));
}

/// 卡片的封面取色：封面缩成 4×2 个色块，每块往封面平均色拉一半，只留轻微的明暗起伏。
/// 亮度压到封面的 `scale` 倍、夹在 `low..=high`；鲜艳的封面也只留 0.22 的彩度，白字才压得住。
/// 只算像素不碰 UIKit，可以在后台线程算。
pub(crate) fn cover_wash(cg: &CGImage, scale: f64, low: f64, high: f64) -> Option<[u8; 32]> {
    let mut rgba = [0_u8; 4 * 2 * 4];
    // SAFETY: 缓冲区活得比上下文久，上下文在读缓冲区之前就释放了。
    let context = unsafe {
        CGBitmapContextCreate(
            rgba.as_mut_ptr().cast(),
            4,
            2,
            8,
            4 * 4,
            CGColorSpace::new_device_rgb().as_deref(),
            1,
        )
    }?;
    CGContext::set_interpolation_quality(Some(&context), CGInterpolationQuality::High);
    CGContext::draw_image(
        Some(&context),
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(4.0, 2.0)),
        Some(cg),
    );
    drop(context);
    let mean = [0, 1, 2].map(|channel| {
        rgba.as_chunks::<4>()
            .0
            .iter()
            .map(|pixel| f64::from(pixel[channel]))
            .sum::<f64>()
            / (8.0 * 255.0)
    });
    for pixel in rgba.as_chunks_mut::<4>().0 {
        let [red, green, blue] =
            [0, 1, 2].map(|channel| (f64::from(pixel[channel]) / 255.0 + mean[channel]) / 2.0);
        let brightest = red.max(green).max(blue);
        let darkest = red.min(green).min(blue);
        let lightness = (brightest + darkest) / 2.0;
        let target = (lightness * scale).clamp(low, high);
        let keep = (0.22 / (brightest - darkest).max(1e-6)).min(1.0);
        for (slot, value) in pixel[..3].iter_mut().zip([red, green, blue]) {
            let value = target + (value - lightness) * keep;
            *slot = (value.clamp(0.0, 1.0) * 255.0).round() as u8;
        }
        pixel[3] = 255;
    }
    Some(rgba)
}

/// 把 `cover_wash` 的色块拉伸铺满：双线性插值把色块抹成平滑的渐变，代替模糊。
pub(crate) fn wash_view(
    pixels: &[u8; 32],
    frame: CGRect,
    mtm: MainThreadMarker,
) -> Retained<UIImageView> {
    let mut pixels = *pixels;
    let view = UIImageView::initWithFrame(UIImageView::alloc(mtm), frame);
    // SAFETY: 缓冲区活得比上下文久。
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            4,
            2,
            8,
            4 * 4,
            CGColorSpace::new_device_rgb().as_deref(),
            1,
        )
    };
    if let Some(image) = context
        .as_deref()
        .and_then(|context| CGBitmapContextCreateImage(Some(context)))
    {
        view.setImage(Some(&UIImage::imageWithCGImage(&image)));
    }
    view
}
