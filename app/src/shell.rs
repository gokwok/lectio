//! App 外壳：底部五个标签页和书库，书从这里打开进阅读器，关书回到这里。
//! Shell 是外壳唯一的状态持有者：它握着书库，把要显示的内容整理成 `Shelf` 交给 UIKit（tabs.rs、shelf.rs），
//! 用户的操作作为 `ShellEvent` 交回来。阅读器开着时 Shell 只是把它画出来。

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use anyhow::Result;
use gpui::{
    AppContext as _, Context, Entity, IntoElement, PlatformTextSystem, Render, SharedString,
    Subscription, Window, div, prelude::*, px, rgb,
};
use lectio_core::library::{
    Book, Collection, CollectionKind, Library, LibraryView, ShellState, Sort, Tab,
};

use crate::reader::{CloseBook, Reader, unix_now};

/// 交给 UIKit 显示的书库快照。每次书库变了整份换掉，UIKit 那边按指针是否相同判断要不要刷新。
#[derive(Debug)]
pub struct Shelf {
    pub tab: Tab,
    pub view: LibraryView,
    pub sort: Sort,
    pub books: Vec<Book>,
    pub collections: Vec<Collection>,
    /// 在 Want to Read 里的书。
    pub want_to_read: Vec<String>,
    /// 从 Collections 面板点开的那个分类和它的书。
    pub collection: Option<(Collection, Vec<Book>)>,
}

impl Shelf {
    pub fn want_to_read_id(&self) -> Option<i64> {
        self.collections
            .iter()
            .find(|collection| collection.kind == CollectionKind::WantToRead && !collection.hidden)
            .map(|collection| collection.id)
    }
}

#[derive(Clone, Debug)]
pub enum ShellEvent {
    SelectTab(Tab),
    OpenBook(String),
    /// 从文件选择器或"用 Lectio 打开"来的 EPUB。
    Import(Vec<PathBuf>),
    /// 书店下载到临时文件的书：导入后删掉临时文件。
    Downloaded(PathBuf),
    SetView(LibraryView),
    SetSort(Sort),
    RemoveBooks(Vec<String>),
    AddToCollection(i64, Vec<String>),
    RemoveFromCollection(i64, Vec<String>),
    /// 新建分类，把这些书放进去（可以没有书）。
    NewCollection(String, Vec<String>),
    /// 用户分类删掉，系统分类藏起来。
    RemoveCollection(i64),
    /// 藏起来的系统分类放回来。
    ShowCollection(i64),
    OpenCollection(i64),
    /// 从分类页返回了书库。
    CloseCollection,
    SetFinished(Vec<String>, bool),
    /// 手动排序时拖动换了位置：书库里全部书的新顺序。
    Reorder(Vec<String>),
}

pub struct Shell {
    library: Library,
    library_path: PathBuf,
    text_system: Arc<dyn PlatformTextSystem>,
    state: ShellState,
    shelf: Rc<Shelf>,
    collection: Option<i64>,
    reader: Option<(Entity<Reader>, Subscription)>,
    /// LECTIO_PROBE 打开时给第一次打开的书用的探针日志。
    probe_log: Option<PathBuf>,
    /// 书库本身打不开时显示的说明。
    error: Option<SharedString>,
}

impl Shell {
    /// `imports` 是启动时要放进书库的书：包里的 book.epub、LECTIO_BOOK，和"用 Lectio 打开"留在 Inbox 里的文件。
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
                books: Vec::new(),
                collections: Vec::new(),
                want_to_read: Vec::new(),
                collection: None,
            }),
            collection: None,
            reader: None,
            probe_log,
            error: None,
        };
        shell.import(imports);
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
        let result = match event {
            ShellEvent::SelectTab(tab) => {
                self.state.tab = tab;
                self.save_state()
            }
            ShellEvent::OpenBook(id) => {
                self.open_book(&id, cx);
                Ok(())
            }
            ShellEvent::Import(paths) => {
                self.import(paths);
                Ok(())
            }
            ShellEvent::Downloaded(path) => {
                self.import(vec![path.clone()]);
                let _ = std::fs::remove_file(&path);
                Ok(())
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
            ShellEvent::AddToCollection(collection, ids) => {
                self.library.add_to_collection(collection, &ids, unix_now())
            }
            ShellEvent::RemoveFromCollection(collection, ids) => {
                self.library.remove_from_collection(collection, &ids)
            }
            ShellEvent::NewCollection(name, ids) => self
                .library
                .create_collection(&name, unix_now())
                .and_then(|id| self.library.add_to_collection(id, &ids, unix_now())),
            ShellEvent::RemoveCollection(id) => self.library.remove_collection(id),
            ShellEvent::ShowCollection(id) => self.library.show_collection(id),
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
        };
        if let Err(error) = result {
            eprintln!("lectio: {error:#}");
        }
        self.refresh();
        cx.notify();
    }

    /// 导入失败的文件跳过，其余照常导入。系统交来的副本导入后删掉：文件选择器拷到 tmp/<包名>-Inbox，
    /// "用 Lectio 打开"拷到 Documents/Inbox。
    fn import(&mut self, paths: Vec<PathBuf>) {
        let now = unix_now();
        for path in paths {
            if let Err(error) = self.library.import(&path, now) {
                eprintln!("lectio: 导入 {} 失败：{error:#}", path.display());
            }
            let in_inbox = path
                .parent()
                .and_then(|parent| parent.file_name())
                .is_some_and(|name| name.to_string_lossy().ends_with("Inbox"));
            if in_inbox {
                let _ = std::fs::remove_file(&path);
            }
        }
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
        let reader =
            match Reader::open(&book.file, &self.library_path, self.text_system.clone(), cx) {
                Ok(reader) => reader,
                Err(error) => {
                    eprintln!("lectio: 打不开 {}：{error:#}", book.title);
                    #[cfg(target_os = "ios")]
                    crate::tabs::alert(
                        &format!("Can't Open \u{201c}{}\u{201d}", book.title),
                        &format!("{error:#}"),
                    );
                    return;
                }
            };
        #[cfg_attr(not(target_os = "ios"), expect(unused_variables))]
        let probe_log = self.probe_log.take();
        let reader = cx.new(
            #[cfg_attr(not(target_os = "ios"), expect(unused_variables))]
            |cx| {
                #[cfg(target_os = "ios")]
                {
                    crate::native::listen(cx);
                    if let Some(log) = probe_log {
                        Reader::start_probe(log, cx);
                    }
                }
                reader
            },
        );
        let closed = cx.subscribe(&reader, |shell, _, _: &CloseBook, cx| {
            shell.reader = None;
            shell.state.open_book = None;
            if let Err(error) = shell.save_state() {
                eprintln!("lectio: {error:#}");
            }
            // 读过之后进度和最近顺序都变了。
            shell.refresh();
            cx.notify();
        });
        self.reader = Some((reader, closed));
        self.state.open_book = Some(book.id);
        if let Err(error) = self.save_state() {
            eprintln!("lectio: {error:#}");
        }
        self.refresh();
        cx.notify();
    }

    fn save_state(&self) -> Result<()> {
        self.library.save_shell_state(&self.state)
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
                books: self.library.books(self.state.sort, None)?,
                collections,
                want_to_read,
                collection,
            })
        })();
        match shelf {
            Ok(shelf) => self.shelf = Rc::new(shelf),
            Err(error) => {
                eprintln!("lectio: 读不出书库：{error:#}");
                self.error = Some(format!("{error:#}").into());
            }
        }
    }
}

impl Render for Shell {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(target_os = "ios")]
        crate::tabs::sync(window, self.reader.is_some(), &self.shelf);
        if let Some((reader, _)) = &self.reader {
            return div().size_full().child(reader.clone());
        }
        // 书库界面是 UIKit 的，盖在这上面；这里只在 Mac 调试窗口里、或者书库出错时看得到。
        let message = self.error.clone().unwrap_or_else(|| {
            if cfg!(target_os = "ios") {
                SharedString::default()
            } else {
                "书库里没有书：用 LECTIO_BOOK 指定一本 EPUB".into()
            }
        });
        div()
            .size_full()
            .bg(rgb(0xFFFFFF))
            .pt(window.insets().safe_area.top + px(24.))
            .px(px(24.))
            .text_color(rgb(0x8A8174))
            .child(message)
    }
}
