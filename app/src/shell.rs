//! App 外壳：底部五个标签页和书库，书从这里打开进阅读器，关书回到这里。
//! Shell 是外壳唯一的状态持有者：它握着书库，把要显示的内容整理成 `Shelf` 交给 UIKit（tabs.rs、shelf.rs），
//! 用户的操作作为 `ShellEvent` 交回来。阅读器开着时 Shell 只是把它画出来。

use std::collections::HashMap;
#[cfg(target_os = "ios")]
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

#[cfg(any(target_os = "ios", target_os = "macos"))]
use crate::pdf::{self, PdfReader};
use anyhow::Result;
use gpui::{
    AppContext as _, Context, Entity, IntoElement, PlatformTextSystem, Render, SharedString,
    Subscription, Task, Window, WindowAppearance, div, prelude::*, px, rgb,
};
use lectio_core::library::{
    Book, Collection, CollectionKind, Library, LibraryView, ReadingDay, ReadingGoalSettings,
    ReadingGoals, ShellState, Sort, Tab,
};
#[cfg(any(target_os = "ios", target_os = "macos"))]
use lectio_core::library::{BookFormat, PdfImport, StoreEdition};

#[cfg(target_os = "ios")]
use lectio_core::mobi::DrmProtected;

use crate::localization::tr;
#[cfg(target_os = "ios")]
use crate::localization::tr_numbers;
use crate::reader::{CloseBook, Reader, unix_now};

/// 交给 UIKit 显示的书库快照。每次书库变了整份换掉，UIKit 那边按指针是否相同判断要不要刷新。
#[derive(Debug)]
pub struct Shelf {
    pub tab: Tab,
    pub view: LibraryView,
    pub sort: Sort,
    pub remove_downloads_when_finished: bool,
    pub books: Vec<Book>,
    pub collections: Vec<Collection>,
    pub user_memberships: HashMap<String, Vec<i64>>,
    /// 在 Want to Read 里的书。
    pub want_to_read: Vec<String>,
    /// 从 Collections 面板点开的那个分类和它的书。
    pub collection: Option<(Collection, Vec<Book>)>,
    pub home: Option<HomeShelf>,
}

#[derive(Debug, PartialEq)]
pub struct HomeShelf {
    pub continuing: Vec<Book>,
    pub previous: Vec<Book>,
    pub finished: Vec<Book>,
    pub goals: ReadingGoals,
}

impl Shelf {
    pub fn want_to_read_id(&self) -> Option<i64> {
        self.collections
            .iter()
            .find(|collection| collection.kind == CollectionKind::WantToRead)
            .map(|collection| collection.id)
    }
}

#[derive(Clone, Debug)]
pub enum ShellEvent {
    SelectTab(Tab),
    OpenBook(String),
    /// 从文件选择器或"用 Lectio 打开"来的图书。
    Import(Vec<PathBuf>),
    #[cfg(target_os = "ios")]
    PickBooks,
    /// 书店下载到临时文件的书：导入后删掉临时文件。
    #[cfg(target_os = "ios")]
    Downloaded {
        path: Rc<tempfile::TempPath>,
        edition: StoreEdition,
        filename: Option<String>,
    },
    SetView(LibraryView),
    SetSort(Sort),
    RemoveBooks(Vec<String>),
    RemoveDownloads(Vec<String>),
    SetRemoveDownloadsWhenFinished(bool),
    AddToCollection(i64, Vec<String>),
    RemoveFromCollection(i64, Vec<String>),
    SaveCollection {
        #[cfg(target_os = "ios")]
        editor: objc2::rc::Retained<objc2_ui_kit::UIViewController>,
        id: Option<i64>,
        name: String,
        description: String,
        added: Vec<String>,
        removed: Vec<String>,
    },
    /// 用户分类删掉，系统分类藏起来。
    RemoveCollection(i64),
    /// 藏起来的系统分类放回来。
    ShowCollection(i64),
    ReorderCollections(Vec<i64>),
    OpenCollection(i64),
    /// 从分类页返回了书库。
    CloseCollection,
    SetFinished(Vec<String>, bool),
    /// 手动排序时拖动换了位置：书库里全部书的新顺序。
    Reorder(Vec<String>),
    RenameBook(String, String),
    HideFromContinue(String),
    SetReadingGoals(ReadingGoalSettings),
    Foreground(bool),
    ReadingActivity,
    ReadingDateChanged,
    #[cfg(target_os = "ios")]
    Radio(crate::radio::Event),
    #[cfg(target_os = "ios")]
    PlayDub(objc2::rc::Retained<objc2_avf_audio::AVAudioPlayer>),
    #[cfg(target_os = "ios")]
    DubChanged,
    #[cfg(target_os = "ios")]
    PlayListening(objc2::rc::Retained<objc2_avf_audio::AVAudioPlayer>),
    #[cfg(target_os = "ios")]
    ListeningChanged,
    #[cfg(target_os = "ios")]
    AdvanceListening,
    #[cfg(target_os = "ios")]
    ListeningBackgroundExpired(objc2_ui_kit::UIBackgroundTaskIdentifier),
    #[cfg(target_os = "ios")]
    MediaCommand(u64, crate::now_playing::Command),
}

const READING_IDLE: Duration = Duration::from_secs(5 * 60);

struct ReadingSession {
    id: i64,
    started: Instant,
    started_at: Duration,
    recorded_until: i64,
    active_until: Instant,
    _checkpoint: Task<()>,
}

enum OpenReader {
    Epub {
        view: Entity<Reader>,
        _closed: Subscription,
        #[cfg(target_os = "ios")]
        media: BookMedia,
    },
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    Pdf {
        view: Entity<PdfReader>,
        _closed: Subscription,
    },
}

#[cfg(target_os = "ios")]
struct BookMedia {
    title: String,
    author: Option<String>,
    cover: Option<PathBuf>,
}

#[cfg(target_os = "ios")]
struct ImportBatch {
    total: usize,
    failures: Vec<(usize, String, &'static str)>,
}

#[cfg(target_os = "ios")]
impl ImportBatch {
    fn record_failure(&mut self, index: usize, path: &Path, error: &anyhow::Error) {
        use std::io::ErrorKind;

        let fresh_copy = "The file couldn’t be read as a book. Download or export a fresh copy.";
        let filename = path
            .file_name()
            .unwrap_or(path.as_os_str())
            .to_string_lossy();
        let reason = if error.is::<DrmProtected>() {
            "This book is protected by DRM. Choose a DRM-free copy."
        } else if error.is::<pdf::PasswordRequired>() {
            "This PDF requires a password. Choose an unlocked copy."
        } else if let Some(error) = error.downcast_ref::<std::io::Error>() {
            match error.kind() {
                ErrorKind::NotFound | ErrorKind::PermissionDenied => {
                    "The file couldn’t be accessed. Save a fresh copy in Files and try again."
                }
                ErrorKind::StorageFull | ErrorKind::QuotaExceeded => {
                    "Free up storage on this device and try again."
                }
                _ => fresh_copy,
            }
        } else if path
            .extension()
            .and_then(|ext| lectio_core::mobi::import_extension(ext.to_str()?))
            .is_none()
        {
            "This format isn’t supported. Choose an EPUB, PDF, or DRM-free Kindle book."
        } else {
            fresh_copy
        };
        self.failures.push((index, filename.into_owned(), reason));
    }
}

#[cfg(target_os = "ios")]
enum ImportPresentation {
    Report(String),
    FilePicker,
}

pub struct Shell {
    library: Library,
    library_path: PathBuf,
    text_system: Arc<dyn PlatformTextSystem>,
    state: ShellState,
    shelf: Rc<Shelf>,
    collection: Option<i64>,
    reader: Option<OpenReader>,
    foreground: bool,
    page_active_until: Option<Instant>,
    reading: Option<ReadingSession>,
    /// LECTIO_PROBE 打开时给第一次打开的书用的探针日志。
    probe_log: Option<PathBuf>,
    /// 书库本身打不开时显示的说明。
    error: Option<SharedString>,
    #[cfg(target_os = "ios")]
    import_presentations: VecDeque<ImportPresentation>,
    #[cfg(target_os = "ios")]
    radio: crate::radio::Radio,
    #[cfg(target_os = "ios")]
    now_playing: crate::now_playing::NowPlaying,
    #[cfg(target_os = "ios")]
    listening_requests: crate::reader::ListeningRequests,
}

impl Shell {
    pub fn new(
        library_path: PathBuf,
        imports: Vec<PathBuf>,
        text_system: Arc<dyn PlatformTextSystem>,
        probe_log: Option<PathBuf>,
        cx: &mut Context<Shell>,
    ) -> Result<Shell> {
        let library = Library::open(&library_path)?;
        let state = library.shell_state(ShellState {
            tab: Tab::Library,
            view: LibraryView::Grid,
            sort: Sort::Recent,
            open_book: None,
        })?;
        let mut shell = Shell {
            library,
            library_path,
            text_system,
            state,
            shelf: Rc::new(Shelf {
                tab: Tab::Library,
                view: LibraryView::Grid,
                sort: Sort::Recent,
                remove_downloads_when_finished: false,
                books: Vec::new(),
                collections: Vec::new(),
                user_memberships: HashMap::new(),
                want_to_read: Vec::new(),
                collection: None,
                home: None,
            }),
            collection: None,
            reader: None,
            foreground: false,
            page_active_until: None,
            reading: None,
            probe_log,
            error: None,
            #[cfg(target_os = "ios")]
            import_presentations: VecDeque::new(),
            #[cfg(target_os = "ios")]
            radio: crate::radio::Radio::new(
                objc2::MainThreadMarker::new().expect("UIKit main thread"),
            ),
            #[cfg(target_os = "ios")]
            now_playing: crate::now_playing::NowPlaying::new(),
            #[cfg(target_os = "ios")]
            listening_requests: crate::reader::ListeningRequests::new(),
        };
        shell.import(imports, cx);
        shell.refresh();
        // 关 App 时正在读书，重开直接回到那本书（G2）。在 Mac 上调试时没有书库界面，直接开最近读的那本。
        let reopen = shell.state.open_book.clone();
        #[cfg(not(target_os = "ios"))]
        let reopen = reopen.or_else(|| shell.shelf.books.first().map(|book| book.id.clone()));
        if let Some(id) = reopen {
            shell.open_book(&id, cx);
        }
        Ok(shell)
    }

    pub fn on_native(&mut self, event: ShellEvent, cx: &mut Context<Self>) {
        #[cfg(target_os = "ios")]
        let update_coaching = matches!(
            event,
            ShellEvent::SetReadingGoals(_)
                | ShellEvent::Foreground(true)
                | ShellEvent::ReadingDateChanged
        );
        let result = match event {
            #[cfg(target_os = "ios")]
            ShellEvent::Radio(event) => {
                use crate::radio::Event;
                let show = matches!(event, Event::Select(_) | Event::ShowPlayer);
                let motion = matches!(event, Event::MotionChanged);
                if matches!(event, Event::StyleChanged) {
                    self.radio.style_changed();
                    crate::tabs::restyle_radio(&self.radio);
                    return;
                }
                let before = self.radio.snapshot().cloned();
                let plays = matches!(
                    event,
                    Event::Select(_) | Event::Play(_) | Event::SetPlaying(true)
                ) || matches!(event, Event::Toggle)
                    && before.as_ref().is_some_and(|radio| !radio.wants_play);
                if plays && let Some(view) = self.epub_reader().cloned() {
                    view.update(cx, |reader, cx| {
                        reader.end_listening();
                        cx.notify();
                    });
                    self.radio.set_dubbing(crate::dubbing::is_playing());
                }
                self.radio.handle(event, cx);
                if self.now_playing.is_book() && plays {
                    self.sync_reader_audio(cx);
                }
                self.radio_updated(before.as_ref());
                if before.is_some() && self.radio.snapshot().is_none() {
                    crate::tabs::close_radio();
                }
                if let Some(snapshot) = self.radio.snapshot() {
                    if show {
                        crate::tabs::show_radio(snapshot);
                    }
                    if motion {
                        crate::tabs::update_radio(snapshot);
                    }
                }
                return;
            }
            #[cfg(target_os = "ios")]
            ShellEvent::PlayDub(audio) => {
                let before = self.radio.snapshot().cloned();
                let view = self.epub_reader().cloned();
                crate::dubbing::start_if_current(&audio, || {
                    if let Some(view) = view {
                        view.update(cx, |reader, cx| {
                            reader.end_listening();
                            cx.notify();
                        });
                    }
                    self.radio.set_dubbing(true);
                });
                self.sync_reader_audio(cx);
                self.radio_updated(before.as_ref());
                return;
            }
            #[cfg(target_os = "ios")]
            ShellEvent::DubChanged | ShellEvent::ListeningChanged => {
                let before = self.radio.snapshot().cloned();
                self.sync_reader_audio(cx);
                self.radio_updated(before.as_ref());
                return;
            }
            #[cfg(target_os = "ios")]
            ShellEvent::PlayListening(audio) => {
                let Some(view) = self.epub_reader().cloned() else {
                    return;
                };
                if !view.read(cx).can_start_listening(&audio) {
                    return;
                }
                let before = self.radio.snapshot().cloned();
                self.radio.set_dubbing(true);
                crate::dubbing::stop_preview();
                crate::dubbing::close();
                view.update(cx, |reader, cx| reader.play_listening(&audio, cx));
                self.sync_reader_audio(cx);
                self.radio_updated(before.as_ref());
                return;
            }
            #[cfg(target_os = "ios")]
            ShellEvent::AdvanceListening => {
                if let Some(view) = self.epub_reader().cloned() {
                    view.update(cx, |reader, cx| reader.drive_listening(cx));
                }
                return;
            }
            #[cfg(target_os = "ios")]
            ShellEvent::ListeningBackgroundExpired(id) => {
                if let Some(view) = self.epub_reader().cloned() {
                    view.update(cx, |reader, cx| reader.listening_background_expired(id, cx));
                }
                return;
            }
            #[cfg(target_os = "ios")]
            ShellEvent::MediaCommand(generation, command) => {
                use crate::now_playing::{Command, Source};
                match self.now_playing.command_source(generation) {
                    Some(Source::Book(_)) => {
                        if let Some(view) = self.epub_reader().cloned() {
                            view.update(cx, |reader, cx| reader.listening_remote(command, cx));
                        }
                    }
                    Some(Source::Radio(_)) => {
                        use crate::radio::Event;
                        let event = match command {
                            Command::Play => Event::SetPlaying(true),
                            Command::Pause | Command::Stop => Event::SetPlaying(false),
                            Command::Toggle => Event::Toggle,
                        };
                        self.on_native(ShellEvent::Radio(event), cx);
                    }
                    None => {}
                }
                return;
            }
            ShellEvent::SelectTab(tab) => {
                self.state.tab = tab;
                self.save_state()
            }
            ShellEvent::OpenBook(id) => {
                self.open_book(&id, cx);
                #[cfg(target_os = "ios")]
                if self.reader.is_none() {
                    crate::tabs::cancel_cover_open();
                }
                Ok(())
            }
            ShellEvent::Import(paths) => {
                self.import(paths, cx);
                Ok(())
            }
            #[cfg(target_os = "ios")]
            ShellEvent::PickBooks => {
                self.import_presentations
                    .push_front(ImportPresentation::FilePicker);
                cx.notify();
                return;
            }
            #[cfg(target_os = "ios")]
            ShellEvent::Downloaded {
                path,
                edition,
                filename,
            } => {
                if pdf::is_pdf_path(path.as_ref()) {
                    self.import_store_pdf(path, edition, filename, cx);
                    return;
                }
                let result = self
                    .library
                    .import_store(path.as_ref(), unix_now(), &edition);
                crate::tabs::store_download_finished(&edition, &result);
                result.map(|_| ())
            }
            ShellEvent::SetView(view) => {
                self.state.view = view;
                self.save_state()
            }
            ShellEvent::SetSort(sort) => {
                self.state.sort = sort;
                self.save_state()
            }
            ShellEvent::RemoveBooks(ids) => self.library.remove_books(&ids),
            ShellEvent::RemoveDownloads(ids) => self.library.remove_downloads(&ids),
            ShellEvent::SetRemoveDownloadsWhenFinished(on) => {
                self.library.set_remove_downloads_when_finished(on)
            }
            ShellEvent::AddToCollection(collection, ids) => {
                self.library.add_to_collection(collection, &ids, unix_now())
            }
            ShellEvent::RemoveFromCollection(collection, ids) => {
                self.library.remove_from_collection(collection, &ids)
            }
            ShellEvent::SaveCollection {
                #[cfg(target_os = "ios")]
                editor,
                id,
                name,
                description,
                added,
                removed,
            } => {
                let result = self.library.save_collection(
                    id,
                    &name,
                    &description,
                    &added,
                    &removed,
                    unix_now(),
                );
                #[cfg(target_os = "ios")]
                crate::collections::finish_save(&editor, result.is_ok());
                result.map(|_| ())
            }
            ShellEvent::RemoveCollection(id) => self.library.remove_collection(id),
            ShellEvent::ShowCollection(id) => self.library.show_collection(id),
            ShellEvent::ReorderCollections(ids) => self.library.set_collection_order(&ids),
            ShellEvent::OpenCollection(id) => {
                self.collection = Some(id);
                Ok(())
            }
            ShellEvent::CloseCollection => {
                self.collection = None;
                Ok(())
            }
            ShellEvent::Reorder(ids) => self.library.set_manual_order(&ids),
            ShellEvent::SetFinished(ids, finished) => {
                self.library.set_finished(&ids, finished.then(unix_now))
            }
            ShellEvent::RenameBook(id, title) => self.library.rename_book(&id, &title),
            ShellEvent::HideFromContinue(id) => self.library.hide_from_continue(&id),
            ShellEvent::SetReadingGoals(settings) => self.library.save_reading_goals(settings),
            ShellEvent::Foreground(active) => {
                self.foreground = active;
                #[cfg(target_os = "ios")]
                if let Some(view) = self.epub_reader().cloned() {
                    view.update(cx, |reader, cx| reader.listening_foreground(active, cx));
                }
                if active {
                    self.reading_activity(cx);
                } else {
                    let now = Instant::now();
                    self.page_active_until = None;
                    self.checkpoint_reading(now, false);
                    self.update_reading(now, cx);
                    #[cfg(target_os = "ios")]
                    if self.reader.is_some() {
                        self.schedule_coaching();
                    }
                    return;
                }
                Ok(())
            }
            ShellEvent::ReadingActivity => {
                self.reading_activity(cx);
                return;
            }
            ShellEvent::ReadingDateChanged => {
                let now = Instant::now();
                self.checkpoint_reading(now, true);
                self.update_reading(now, cx);
                Ok(())
            }
        };
        if let Err(error) = result {
            eprintln!("lectio: {error:#}");
        }
        self.refresh();
        #[cfg(target_os = "ios")]
        if update_coaching {
            self.schedule_coaching();
        }
        cx.notify();
    }

    #[cfg(target_os = "ios")]
    pub(crate) fn radio_resolved(&mut self, selection: u64, urls: Result<Vec<url::Url>>) {
        let before = self.radio.snapshot().cloned();
        self.radio.resolved(selection, urls);
        self.radio_updated(before.as_ref());
    }

    #[cfg(target_os = "ios")]
    pub(crate) fn radio_tick(&mut self) -> bool {
        let before = self.radio.snapshot().cloned();
        #[cfg(debug_assertions)]
        let location = {
            let mut location = match &self.reader {
                Some(OpenReader::Epub { .. }) => "EPUB".to_owned(),
                Some(OpenReader::Pdf { .. }) => "PDF".to_owned(),
                None => format!("{:?}", self.state.tab),
            };
            if !self.foreground {
                location.push_str("/background");
            }
            location
        };
        self.radio.tick(
            #[cfg(debug_assertions)]
            &location,
        );
        self.radio_updated(before.as_ref());
        self.radio
            .snapshot()
            .is_some_and(|s| s.status == crate::radio::Status::Connecting)
    }

    #[cfg(target_os = "ios")]
    fn radio_updated(&mut self, before: Option<&crate::radio::Snapshot>) {
        if self.radio.snapshot() != before && !self.now_playing.is_book() {
            self.radio.update_now_playing(&mut self.now_playing);
        }
        if let Some(snapshot) = self
            .radio
            .snapshot()
            .filter(|snapshot| Some(*snapshot) != before)
        {
            crate::tabs::update_radio(snapshot);
        }
    }

    /// 导入失败的文件跳过，其余照常导入。系统交来的副本导入后删掉：文件选择器拷到 tmp/<包名>-Inbox，
    /// "用 Lectio 打开"拷到 Documents/Inbox。
    fn import(
        &mut self,
        paths: Vec<PathBuf>,
        #[cfg_attr(
            not(any(target_os = "ios", target_os = "macos")),
            expect(unused_variables)
        )]
        cx: &mut Context<Self>,
    ) {
        let now = unix_now();
        #[cfg(target_os = "ios")]
        let mut batch = ImportBatch {
            total: paths.len(),
            failures: Vec::new(),
        };
        #[cfg(any(target_os = "ios", target_os = "macos"))]
        let mut pdf_paths = Vec::new();
        for (_index, path) in paths.into_iter().enumerate() {
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            if pdf::is_pdf_path(&path) {
                pdf_paths.push((_index, path));
                continue;
            }
            if let Err(error) = self.library.import(&path, now) {
                eprintln!("lectio: 导入 {} 失败：{error:#}", path.display());
                #[cfg(target_os = "ios")]
                batch.record_failure(_index, &path, &error);
            }
            remove_inbox_copy(&path);
        }
        #[cfg(any(target_os = "ios", target_os = "macos"))]
        {
            if pdf_paths.is_empty() {
                #[cfg(target_os = "ios")]
                self.finish_import(batch);
                return;
            }
            let library_path = self.library_path.clone();
            let task = cx.background_spawn(async move {
                pdf_paths
                    .into_iter()
                    .map(|(index, path)| {
                        let result = import_pdf(&library_path, &path, None, None);
                        remove_inbox_copy(&path);
                        (index, path, result)
                    })
                    .collect::<Vec<_>>()
            });
            cx.spawn(async move |shell, cx| {
                let results = task.await;
                let _ = shell.update(cx, |shell, cx| {
                    for (_index, path, result) in results {
                        if let Err(error) = &result {
                            eprintln!("lectio: 导入 {} 失败：{error:#}", path.display());
                            #[cfg(target_os = "ios")]
                            batch.record_failure(_index, &path, error);
                        }
                        #[cfg(target_os = "macos")]
                        if shell.reader.is_none()
                            && let Ok(id) = result
                        {
                            shell.open_book(&id, cx);
                        }
                    }
                    #[cfg(target_os = "ios")]
                    shell.finish_import(batch);
                    shell.refresh();
                    cx.notify();
                });
            })
            .detach();
        }
    }

    #[cfg(target_os = "ios")]
    fn finish_import(&mut self, mut batch: ImportBatch) {
        if batch.failures.is_empty() {
            return;
        }
        let failed = batch.failures.len();
        let mut message = tr_numbers("{0} imported, {1} failed.", &[batch.total - failed, failed]);
        batch.failures.sort_unstable_by_key(|(index, _, _)| *index);
        for (_, filename, reason) in batch.failures {
            message.push_str("\n\n");
            message.push_str(&filename);
            message.push('\n');
            message.push_str(&tr(reason));
        }
        self.import_presentations
            .push_back(ImportPresentation::Report(message));
    }

    #[cfg(target_os = "ios")]
    fn import_store_pdf(
        &self,
        path: Rc<tempfile::TempPath>,
        edition: StoreEdition,
        filename: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let source = path.to_path_buf();
        let library_path = self.library_path.clone();
        let task = cx.background_spawn({
            let edition = edition.clone();
            async move { import_pdf(&library_path, &source, filename.as_deref(), Some(&edition)) }
        });
        cx.spawn(async move |shell, cx| {
            let result = task.await;
            let _ = shell.update(cx, |shell, cx| {
                if let Err(error) = &result {
                    eprintln!("lectio: 导入 {} 失败：{error:#}", path.display());
                }
                crate::tabs::store_download_finished(&edition, &result);
                remove_inbox_copy(path.as_ref());
                shell.refresh();
                cx.notify();
            });
        })
        .detach();
    }

    fn open_book(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(book) = self
            .library
            .books(Sort::Recent, None)
            .ok()
            .and_then(|books| books.into_iter().find(|book| book.id == id))
        else {
            self.state.open_book = None;
            let _ = self.save_state();
            return;
        };
        let Some(file) = book.file.as_ref() else {
            #[cfg(target_os = "ios")]
            if let Some(edition) = book.store_edition {
                crate::tabs::redownload(edition);
            }
            return;
        };
        let reader = match self.make_reader(&book, file, cx) {
            Ok(reader) => reader,
            Err(error) => {
                eprintln!("lectio: 打不开 {}：{error:#}", book.title);
                #[cfg(target_os = "ios")]
                crate::tabs::alert(
                    &tr("Can't Open “{0}”").replace("{0}", &book.title),
                    &tr("This book couldn’t be opened."),
                );
                return;
            }
        };
        self.checkpoint_reading(Instant::now(), true);
        // 开着一本书时又打开另一本，旧的阅读界面不经过关书就换掉了：它的配音也要停。
        #[cfg(target_os = "ios")]
        {
            if let Some(view) = self.epub_reader().cloned() {
                view.update(cx, |reader, _| reader.end_listening());
            }
            crate::dubbing::close();
        }
        self.reader = Some(reader);
        self.state.open_book = Some(book.id);
        #[cfg(target_os = "ios")]
        self.sync_reader_audio(cx);
        self.reading_activity(cx);
        if let Err(error) = self.save_state() {
            eprintln!("lectio: {error:#}");
        }
        self.refresh();
        cx.notify();
    }

    fn make_reader(
        &mut self,
        book: &Book,
        file: &std::path::Path,
        cx: &mut Context<Self>,
    ) -> Result<OpenReader> {
        #[cfg(any(target_os = "ios", target_os = "macos"))]
        match book.format {
            BookFormat::Pdf { pages } => {
                let reader = PdfReader::open(book, file, &self.library_path, pages)?;
                let view = cx.new(
                    #[cfg_attr(not(target_os = "ios"), expect(unused_variables))]
                    |cx| {
                        #[cfg(target_os = "ios")]
                        {
                            crate::native::hide_curl();
                            crate::native::listen_pdf(cx);
                            reader.start(cx);
                        }
                        reader
                    },
                );
                let closed =
                    cx.subscribe(&view, |shell, _, _: &CloseBook, cx| shell.close_book(cx));
                return Ok(OpenReader::Pdf {
                    view,
                    _closed: closed,
                });
            }
            BookFormat::Epub => {}
        }
        let reader = Reader::open(
            file,
            &book.title,
            &self.library_path,
            self.text_system.clone(),
            #[cfg(target_os = "ios")]
            self.listening_requests.clone(),
            #[cfg(target_os = "ios")]
            self.foreground,
            cx,
        )?;
        #[cfg_attr(not(target_os = "ios"), expect(unused_variables))]
        let probe_log = self.probe_log.take();
        let view = cx.new(
            #[cfg_attr(not(target_os = "ios"), expect(unused_variables))]
            |cx| {
                #[cfg(target_os = "ios")]
                {
                    crate::native::listen(cx);
                    Reader::warm_selection(cx);
                    if let Some(log) = probe_log {
                        Reader::start_probe(log, cx);
                    }
                }
                reader
            },
        );
        let closed = cx.subscribe(&view, |shell, _, _: &CloseBook, cx| shell.close_book(cx));
        Ok(OpenReader::Epub {
            view,
            _closed: closed,
            #[cfg(target_os = "ios")]
            media: BookMedia {
                title: book.title.clone(),
                author: book.author.clone(),
                cover: book.cover.clone(),
            },
        })
    }

    #[cfg(target_os = "ios")]
    fn epub_reader(&self) -> Option<&Entity<Reader>> {
        match &self.reader {
            Some(OpenReader::Epub { view, .. }) => Some(view),
            _ => None,
        }
    }

    #[cfg(target_os = "ios")]
    fn sync_reader_audio(&mut self, cx: &mut Context<Self>) {
        self.update_reading(Instant::now(), cx);
        if let Some(OpenReader::Epub { view, media, .. }) = &self.reader
            && let Some(playing) = view.read(cx).listening_media()
        {
            self.radio.set_dubbing(true);
            self.now_playing.show(
                crate::now_playing::Source::Book(view.entity_id()),
                &media.title,
                media.author.as_deref(),
                Some(playing),
                false,
                || media.cover.as_ref().and_then(crate::shelf::cover_image),
            );
        } else {
            self.radio.set_dubbing(crate::dubbing::is_playing());
            if self.now_playing.is_book() {
                self.radio.update_now_playing(&mut self.now_playing);
            }
        }
    }

    fn close_book(&mut self, cx: &mut Context<Self>) {
        self.checkpoint_reading(Instant::now(), true);
        self.page_active_until = None;
        self.reader = None;
        self.state.open_book = None;
        #[cfg(target_os = "ios")]
        self.sync_reader_audio(cx);
        if let Err(error) = self.save_state() {
            eprintln!("lectio: {error:#}");
        }
        self.refresh();
        #[cfg(target_os = "ios")]
        self.schedule_coaching();
        cx.notify();
    }

    fn save_state(&self) -> Result<()> {
        self.library.save_shell_state(&self.state)
    }

    fn reading_activity(&mut self, cx: &mut Context<Self>) {
        if !self.foreground {
            return;
        }
        let now = Instant::now();
        self.page_active_until = Some(now + READING_IDLE);
        self.update_reading(now, cx);
    }

    fn update_reading(&mut self, now: Instant, cx: &mut Context<Self>) {
        let until = self.page_active_until;
        // 后台回调可能延迟到唤醒时才执行，最多记到当前音频片段的结尾。
        #[cfg(target_os = "ios")]
        let until = until.max(
            self.epub_reader()
                .and_then(|view| now.checked_add(view.read(cx).remaining_playback()?)),
        );
        let Some(active_until) = until.filter(|&until| now < until) else {
            self.checkpoint_reading(now, true);
            return;
        };
        if let Some(reading) = &mut self.reading
            && now <= reading.active_until
        {
            reading.active_until = active_until;
            return;
        }
        self.checkpoint_reading(now, true);
        let Some(book) = self.state.open_book.as_deref() else {
            return;
        };
        let started_at = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        let start_second = started_at.as_secs() as i64;
        let id = match self.library.begin_reading(book, start_second) {
            Ok(id) => id,
            Err(error) => {
                eprintln!("lectio: {error:#}");
                return;
            }
        };
        let checkpoint = cx.spawn(async move |shell, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(15))
                    .await;
                let still_reading = shell.update(cx, |shell, _| {
                    shell.checkpoint_reading(Instant::now(), false);
                    shell.reading.is_some()
                });
                if !matches!(still_reading, Ok(true)) {
                    break;
                }
            }
        });
        self.reading = Some(ReadingSession {
            id,
            started: now,
            started_at,
            recorded_until: start_second,
            active_until,
            _checkpoint: checkpoint,
        });
    }

    fn checkpoint_reading(&mut self, now: Instant, stop: bool) {
        let Some(reading) = &mut self.reading else {
            return;
        };
        let elapsed = now
            .min(reading.active_until)
            .duration_since(reading.started);
        let end = (reading.started_at + elapsed).as_secs() as i64;
        if end > reading.recorded_until {
            match self.library.checkpoint_reading(reading.id, end) {
                Ok(()) => reading.recorded_until = end,
                Err(error) => eprintln!("lectio: {error:#}"),
            }
        }
        if stop || now >= reading.active_until {
            self.reading = None;
        }
    }

    #[cfg(target_os = "ios")]
    fn schedule_coaching(&self) {
        match self.library.reading_goals(unix_now(), local_reading_day) {
            Ok(goals) => crate::home::schedule_coaching(&goals),
            Err(error) => eprintln!("lectio: {error:#}"),
        }
    }

    /// 从书库重新整理一份 `Shelf`。读不出来时留着上一份。
    fn refresh(&mut self) {
        let shelf = (|| -> Result<Shelf> {
            let collections = self.library.collections()?;
            let want_to_read = match collections
                .iter()
                .find(|collection| collection.kind == CollectionKind::WantToRead)
            {
                Some(want) => self
                    .library
                    .books(Sort::Recent, Some(want.id))?
                    .into_iter()
                    .map(|book| book.id)
                    .collect(),
                None => Vec::new(),
            };
            let collection = match self
                .collection
                .and_then(|id| collections.iter().find(|collection| collection.id == id))
            {
                Some(collection) => Some((
                    collection.clone(),
                    self.library.books(self.state.sort, Some(collection.id))?,
                )),
                None => None,
            };
            Ok(Shelf {
                tab: self.state.tab,
                view: self.state.view,
                sort: self.state.sort,
                remove_downloads_when_finished: self.library.remove_downloads_when_finished()?,
                books: self.library.books(self.state.sort, None)?,
                user_memberships: self.library.user_memberships()?,
                collections,
                want_to_read,
                collection,
                home: (self.state.tab == Tab::Home && self.reader.is_none())
                    .then(|| self.home_shelf())
                    .transpose()?,
            })
        })();
        match shelf {
            Ok(shelf) => self.shelf = Rc::new(shelf),
            Err(error) => {
                eprintln!("lectio: 读不出书库：{error:#}");
                self.error = Some(tr("The library couldn’t be loaded.").into());
            }
        }
    }

    fn home_shelf(&self) -> Result<HomeShelf> {
        let now = unix_now();
        let mut continuing = Vec::new();
        let mut previous = Vec::new();
        for book in self.library.books(Sort::Recent, None)? {
            if book.last_opened_at.is_none() && book.finished_at.is_none() {
                continue;
            }
            if book.last_opened_at.is_some()
                && book.finished_at.is_none()
                && !book.hidden_from_continue
                && continuing.len() < 5
            {
                continuing.push(book);
            } else {
                previous.push(book);
            }
        }
        let mut year = local_calendar(now);
        year.tm_sec = 0;
        year.tm_min = 0;
        year.tm_hour = 0;
        year.tm_mday = 1;
        year.tm_mon = 0;
        year.tm_isdst = -1;
        let year_start = unsafe { libc::mktime(&mut year) };
        Ok(HomeShelf {
            continuing,
            previous,
            finished: self.library.books_read_this_year(year_start, now)?,
            goals: self.library.reading_goals(now, local_reading_day)?,
        })
    }
}

#[cfg(target_os = "ios")]
pub(crate) fn localized_fields(key: &str, fields: &[&str]) -> String {
    let template = tr(key);
    let mut parts = template.split('{');
    let mut text = parts.next().unwrap_or("").to_owned();
    for part in parts {
        let field = part.split_once('}').and_then(|(index, rest)| {
            let index = index.parse::<usize>().ok()?;
            Some((fields.get(index)?, rest))
        });
        if let Some((value, rest)) = field {
            text.push_str(value);
            text.push_str(rest);
        } else {
            text.push('{');
            text.push_str(part);
        }
    }
    text
}

#[cfg(target_os = "ios")]
pub(crate) fn localized_decimal(value: f64, min_fraction: usize, max_fraction: usize) -> String {
    use objc2::rc::Retained;
    use objc2::runtime::AnyObject;
    use objc2::{class, msg_send};
    use objc2_foundation::{NSNumber, NSString};

    unsafe {
        let formatter: Retained<AnyObject> = msg_send![class!(NSNumberFormatter), new];
        let _: () = msg_send![&*formatter, setNumberStyle: 1_usize];
        let _: () = msg_send![&*formatter, setMinimumFractionDigits: min_fraction];
        let _: () = msg_send![&*formatter, setMaximumFractionDigits: max_fraction];
        let number = NSNumber::numberWithDouble(value);
        let text: Option<Retained<NSString>> = msg_send![&*formatter, stringFromNumber: &*number];
        text.map_or_else(|| value.to_string(), |text| text.to_string())
    }
}

#[cfg(target_os = "ios")]
pub(crate) fn appearance_color(
    light: objc2::rc::Retained<objc2_ui_kit::UIColor>,
    dark: objc2::rc::Retained<objc2_ui_kit::UIColor>,
) -> objc2::rc::Retained<objc2_ui_kit::UIColor> {
    use std::ptr::NonNull;

    use block2::RcBlock;
    use objc2_ui_kit::{UIColor, UITraitCollection, UIUserInterfaceStyle};

    let resolve = RcBlock::new(move |traits: NonNull<UITraitCollection>| {
        let color = if unsafe { traits.as_ref().userInterfaceStyle() } == UIUserInterfaceStyle::Dark
        {
            &dark
        } else {
            &light
        };
        NonNull::from(&**color)
    });
    unsafe { UIColor::colorWithDynamicProvider(&resolve) }
}

pub(crate) fn local_calendar(time: i64) -> libc::tm {
    let mut date = std::mem::MaybeUninit::uninit();
    let result = unsafe { libc::localtime_r(&time, date.as_mut_ptr()) };
    assert!(!result.is_null(), "Invalid reading date");
    unsafe { date.assume_init() }
}

fn local_reading_day(time: i64) -> ReadingDay {
    let mut day = local_calendar(time);
    let weekday = day.tm_wday as usize;
    day.tm_hour = 0;
    day.tm_min = 0;
    day.tm_sec = 0;
    day.tm_isdst = -1;
    let mut tomorrow = day;
    tomorrow.tm_mday += 1;
    ReadingDay {
        start: unsafe { libc::mktime(&mut day) },
        end: unsafe { libc::mktime(&mut tomorrow) },
        weekday,
    }
}

#[cfg(any(target_os = "ios", target_os = "macos"))]
fn import_pdf(
    library_path: &Path,
    source: &Path,
    filename: Option<&str>,
    edition: Option<&StoreEdition>,
) -> Result<String> {
    let imported = pdf::Import::open(source)?;
    let filename_title = filename.and_then(|name| Path::new(name).file_stem()?.to_str());
    Library::open(library_path)?.import_pdf(
        source,
        unix_now(),
        PdfImport {
            title: imported.title.as_deref().or(filename_title),
            author: imported.author.as_deref(),
            pages: imported.pages,
            cover_png: &imported.cover_png,
        },
        edition,
    )
}

fn remove_inbox_copy(path: &Path) {
    let in_inbox = path
        .parent()
        .and_then(|parent| parent.file_name())
        .is_some_and(|name| name.to_string_lossy().ends_with("Inbox"));
    if in_inbox {
        let _ = std::fs::remove_file(path);
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(target_os = "ios")]
        crate::tabs::sync(
            window,
            self.state
                .open_book
                .as_deref()
                .filter(|_| self.reader.is_some()),
            self.reader.as_ref().map_or(
                crate::tabs::CoverLanding::Elsewhere,
                |reader| match reader {
                    OpenReader::Epub { view, .. } => view.read(_cx).cover_landing(),
                    OpenReader::Pdf { view, .. } => view.read(_cx).cover_landing(),
                },
            ),
            &self.shelf,
            &self.radio,
        );
        #[cfg(target_os = "ios")]
        if self.foreground && !self.import_presentations.is_empty() {
            window.request_animation_frame();
            _cx.defer_in(window, |shell, _, _| {
                let presented = match shell.import_presentations.front() {
                    Some(ImportPresentation::Report(message)) => crate::tabs::try_alert(
                        &tr("Import Results"),
                        message,
                        Some((&tr("Choose Files…"), crate::tabs::pick_books)),
                    ),
                    Some(ImportPresentation::FilePicker) => crate::tabs::try_pick_books(),
                    None => false,
                };
                if presented {
                    shell.import_presentations.pop_front();
                }
            });
        }
        if let Some(reader) = &self.reader {
            let root = div().size_full();
            return match reader {
                OpenReader::Epub { view, .. } => root.child(view.clone()),
                #[cfg(any(target_os = "ios", target_os = "macos"))]
                OpenReader::Pdf { view, .. } => root.child(view.clone()),
            };
        }
        // 书库界面是 UIKit 的，盖在这上面；这里只在 Mac 调试窗口里、或者书库出错时看得到。
        let message = self.error.clone().unwrap_or_else(|| {
            if cfg!(target_os = "ios") {
                SharedString::default()
            } else {
                tr("The library is empty. Use LECTIO_BOOK to open a book.").into()
            }
        });
        let background = match window.appearance() {
            WindowAppearance::Dark | WindowAppearance::VibrantDark => 0x000000,
            _ => 0xFFFFFF,
        };
        div()
            .size_full()
            .bg(rgb(background))
            .pt(window.insets().safe_area.top + px(24.))
            .px(px(24.))
            .text_color(rgb(0x8A8174))
            .child(message)
    }
}
