//! Library 标签页：书的封面网格或列表、右上的"…"菜单、每本书的"…"菜单。数据由 Shell 整理成 `Shelf` 交来，
//! 操作作为 `ShellEvent` 交回。

mod overview;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::rc::Rc;

use block2::RcBlock;
use lectio_core::library::{Book, Collection, CollectionKind, LibraryView, Sort};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{
    AllocAnyThread, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message,
    define_class, msg_send, sel,
};
use objc2_core_foundation::{CGAffineTransform, CGFloat, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{CGContext, CGInterpolationQuality};
use objc2_foundation::{NSArray, NSIndexPath, NSInteger, NSString, NSURL};
use objc2_ui_kit::{
    NSIndexPathUIKitAdditions, NSObjectUIAccessibility, NSTextAlignment, UIAction,
    UIActivityViewController, UIAlertAction, UIAlertActionStyle, UIAlertController,
    UIAlertControllerStyle, UIBarButtonItem, UIBarButtonItemStyle, UIBarButtonSystemItem,
    UIBezierPath, UIButton, UIButtonConfiguration, UICollectionElementKindSectionHeader,
    UICollectionReusableView, UICollectionView, UICollectionViewCell, UICollectionViewDataSource,
    UICollectionViewDelegate, UICollectionViewDelegateFlowLayout, UICollectionViewFlowLayout,
    UICollectionViewLayout, UIColor, UIContentUnavailableConfiguration, UIContentUnavailableView,
    UIContextMenuConfiguration, UIControl, UIControlEvents, UIEdgeInsets, UIFontWeightRegular,
    UIFontWeightSemibold, UIGestureRecognizer, UIGestureRecognizerDelegate,
    UIGestureRecognizerState, UIGraphicsImageRenderer, UIGraphicsImageRendererContext,
    UIGraphicsImageRendererFormat, UIImage, UIImageOrientation, UIImageView, UILabel,
    UILongPressGestureRecognizer, UIMenu, UIMenuElement, UIMenuElementAttributes,
    UIMenuElementSize, UIMenuElementState, UIMenuOptions, UIPreviewParameters, UIPreviewTarget,
    UIScrollView, UIScrollViewDelegate, UITargetedPreview, UITraitEnvironment, UIView,
    UIViewAnimationOptions, UIViewAutoresizing, UIViewContentMode, UIViewController,
};

use crate::collections::{collection_title, edit_collection, edit_collection_after_save};
use crate::localization::{tr, tr_numbers};
use crate::native::{action, label, serif_font, symbol};
use crate::shell::{Shelf, ShellEvent, localized_fields};
use crate::tabs::{
    collapse_inline_title, emit, library_shelf, open_book_from_cover, open_collection, pick_books,
    show_collections, top_controller,
};
use overview::CollectionOverview;

// 网格量自新录屏 5.0、35.0 秒（`f005000.png`、`crops/grid_caption.png`）：两列封面，左列 x 32–207，
// 右列 x 232–408，封面框高是宽的 1.5 倍，封面保持原比例、底对齐；封面下面一行（中心约在封面底下 20pt）
// 左边灰色进度或蓝色 NEW，右边"…"；上下两行封面的顶边相隔 350。
const INSET_X: CGFloat = 32.0;
const COLUMN_GAP: CGFloat = 25.0;
const COVER_RATIO: CGFloat = 1.5;
const CAPTION: CGFloat = 40.0;
const ROW_GAP: CGFloat = 48.0;
const GRID_TOP: CGFloat = 34.0;
// 列表量自新录屏 31.0 秒（`f031000.png`、`crops/list_rows.png`）：行距 106；缩略图 x 32–83、高约 78，
// 顶边比网格的封面高 22；书名、作者、进度的中心在行顶下 22、37、57，左缘 x 96；"…"中心 x 400、
// 和进度同高；分隔线在行顶下 89，x 32–408。
const ROW: CGFloat = 106.0;
pub(crate) const LIST_THUMBNAIL: CGSize = CGSize {
    width: 51.0,
    height: 78.0,
};
const LIST_TOP: CGFloat = 12.0;
const TEXT_X: CGFloat = 64.0;
const SEPARATOR_Y: CGFloat = 89.0;

/// 书库或一个分类的书目页。`collection` 为 None 时是书库本身。
pub struct LibraryList {
    pub controller: Retained<UIViewController>,
    grid: Retained<UICollectionView>,
    source: Retained<BookSource>,
    empty: Retained<UIContentUnavailableView>,
    _reorder: Retained<UILongPressGestureRecognizer>,
}

pub struct SourceState {
    shelf: RefCell<Option<Rc<Shelf>>>,
    rows: RefCell<Vec<ShelfRow>>,
    collection: Option<i64>,
    grid: RefCell<Weak<UICollectionView>>,
    overview: RefCell<Option<CollectionOverview>>,
    mode: RefCell<ShelfMode>,
    chrome: Chrome,
}

enum ShelfMode {
    Browse,
    Select(Vec<String>),
    Arrange,
}

#[derive(Clone, Copy)]
enum ShelfRow {
    Book(usize),
    Collection(usize, [Option<usize>; 3]),
}

#[derive(PartialEq)]
enum ShelfItem<'a> {
    Book(&'a Book),
    Collection(&'a Collection, [Option<&'a Book>; 3]),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ShelfItemId<'a> {
    Book(&'a str),
    Collection(i64),
}

impl ShelfRow {
    fn item<'a>(self, shelf: &'a Shelf, books: &'a [Book]) -> ShelfItem<'a> {
        match self {
            Self::Book(index) => ShelfItem::Book(&books[index]),
            Self::Collection(index, covers) => ShelfItem::Collection(
                &shelf.collections[index],
                covers.map(|index| index.map(|index| &books[index])),
            ),
        }
    }
}

impl<'a> ShelfItem<'a> {
    fn id(&self) -> ShelfItemId<'a> {
        match self {
            Self::Book(book) => ShelfItemId::Book(&book.id),
            Self::Collection(collection, _) => ShelfItemId::Collection(collection.id),
        }
    }
}

/// 页面右上的钮和多选时的底部工具栏。
struct Chrome {
    controller: Retained<UIViewController>,
    more: Retained<UIBarButtonItem>,
    /// 打开 Collections 面板的 ≡ 钮，只在书库本身有（K2）。
    collections: Option<Retained<UIBarButtonItem>>,
    select_all: Retained<UIBarButtonItem>,
    done: Retained<UIBarButtonItem>,
    remove: Retained<UIBarButtonItem>,
    add_to: Retained<UIButton>,
    add_to_item: Retained<UIBarButtonItem>,
    share: Retained<UIBarButtonItem>,
}

impl LibraryList {
    pub fn new(collection: Option<i64>, mtm: MainThreadMarker) -> LibraryList {
        let controller = UIViewController::new(mtm);
        let bar_item = |image: &str| {
            UIBarButtonItem::initWithImage_menu(
                UIBarButtonItem::alloc(mtm),
                symbol(image, 0.0).as_deref(),
                None,
            )
        };
        // 多选态的右上角（新录屏 `crops/select_header.png`）：玻璃胶囊 Select All 和深色实心 ✓ 圆钮。
        let select_all = UIBarButtonItem::initWithTitle_menu(
            UIBarButtonItem::alloc(mtm),
            Some(&NSString::from_str(&tr("Select All"))),
            None,
        );
        let done = UIBarButtonItem::initWithBarButtonSystemItem_menu(
            UIBarButtonItem::alloc(mtm),
            UIBarButtonSystemItem::Done,
            None,
        );
        done.setStyle(UIBarButtonItemStyle::Prominent);
        done.setTintColor(Some(&UIColor::labelColor()));
        // 多选工具栏（新录屏 `crops/select_toolbar.png`）：左删除圆钮，中间带图标的&tr("Add to…")胶囊，右分享圆钮。
        let add_to_configuration = UIButtonConfiguration::plainButtonConfiguration(mtm);
        add_to_configuration.setImage(symbol("text.badge.plus", 0.0).as_deref());
        add_to_configuration.setTitle(Some(&NSString::from_str(&tr("Add to…"))));
        add_to_configuration.setImagePadding(10.0);
        add_to_configuration.setBaseForegroundColor(Some(&UIColor::labelColor()));
        let add_to = UIButton::buttonWithConfiguration_primaryAction(&add_to_configuration, None);
        add_to.setShowsMenuAsPrimaryAction(true);
        let add_to_item = UIBarButtonItem::initWithCustomView(UIBarButtonItem::alloc(mtm), &add_to);
        let collections = collection.is_none().then(|| {
            let item = bar_item("text.alignleft");
            item.setPrimaryAction(Some(&action(show_collections, mtm)));
            item
        });
        let chrome = Chrome {
            controller: controller.clone(),
            more: bar_item("ellipsis"),
            collections,
            select_all,
            done,
            remove: bar_item("trash"),
            add_to,
            add_to_item,
            share: bar_item("square.and.arrow.up"),
        };
        let source = BookSource::alloc(mtm).set_ivars(SourceState {
            shelf: RefCell::new(None),
            rows: RefCell::new(Vec::new()),
            collection,
            grid: RefCell::new(Weak::default()),
            overview: RefCell::new(None),
            mode: RefCell::new(ShelfMode::Browse),
            chrome,
        });
        let source: Retained<BookSource> = unsafe { msg_send![super(source), init] };
        let chrome = &source.ivars().chrome;
        let on_source = |f: fn(&BookSource)| {
            let weak = Weak::from_retained(&source);
            action(
                move || {
                    if let Some(source) = weak.load() {
                        f(&source);
                    }
                },
                mtm,
            )
        };
        chrome
            .select_all
            .setPrimaryAction(Some(&on_source(BookSource::select_all)));
        chrome.done.setPrimaryAction(Some(&on_source(|source| {
            source.set_mode(ShelfMode::Browse)
        })));
        chrome
            .remove
            .setPrimaryAction(Some(&on_source(BookSource::remove_selected)));
        chrome
            .share
            .setPrimaryAction(Some(&on_source(BookSource::share_selected)));
        let flexible = || UIBarButtonItem::flexibleSpaceItem(mtm);
        controller.setToolbarItems_animated(
            Some(&NSArray::from_retained_slice(&[
                chrome.remove.clone(),
                flexible(),
                chrome.add_to_item.clone(),
                flexible(),
                chrome.share.clone(),
            ])),
            false,
        );
        source.set_mode(ShelfMode::Browse);

        let layout = UICollectionViewFlowLayout::new(mtm);
        let grid = UICollectionView::initWithFrame_collectionViewLayout(
            UICollectionView::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(440.0, 956.0)),
            &layout,
        );
        *source.ivars().grid.borrow_mut() = Weak::from_retained(&grid);
        grid.setBackgroundColor(Some(&UIColor::systemBackgroundColor()));
        grid.setAlwaysBounceVertical(true);
        // SAFETY: 数据源和代理由 LibraryList 持有，活得比列表长。
        unsafe {
            grid.setDataSource(Some(ProtocolObject::from_ref(&*source)));
            grid.setDelegate(Some(ProtocolObject::from_ref(&*source)));
            for reuse in [BOOK_CELL, COLLECTION_CELL] {
                grid.registerClass_forCellWithReuseIdentifier(
                    Some(UICollectionViewCell::class()),
                    &NSString::from_str(reuse),
                );
            }
            if collection.is_some() {
                grid.registerClass_forSupplementaryViewOfKind_withReuseIdentifier(
                    Some(UICollectionReusableView::class()),
                    UICollectionElementKindSectionHeader,
                    &NSString::from_str(COLLECTION_HEADER),
                );
            }
        }
        if collection.is_some() {
            overview::watch_content_size(&grid);
        }
        // 手动排序时长按一本书拖动换位置（推断项 I40）。
        let reorder = unsafe {
            UILongPressGestureRecognizer::initWithTarget_action(
                UILongPressGestureRecognizer::alloc(mtm),
                Some(&source),
                Some(sel!(reorder:)),
            )
        };
        reorder.setDelegate(Some(ProtocolObject::from_ref(&*source)));
        grid.addGestureRecognizer(&reorder);
        controller.setView(Some(&grid));

        let configuration = UIContentUnavailableConfiguration::emptyConfiguration(mtm);
        configuration.setImage(symbol("books.vertical", 0.0).as_deref());
        configuration.setText(Some(&NSString::from_str(&tr("No Books"))));
        if collection.is_some() {
            configuration.setSecondaryText(Some(&NSString::from_str(&tr(
                "Books you add to this collection appear here.",
            ))));
        } else {
            configuration.setSecondaryText(Some(&NSString::from_str(&tr(
                "Books you import or open in Lectio appear here.",
            ))));
            let button = UIButtonConfiguration::glassButtonConfiguration(mtm);
            button.setTitle(Some(&NSString::from_str(&tr("Import Books"))));
            configuration.setButton(&button);
            configuration
                .buttonProperties()
                .setPrimaryAction(Some(&action(pick_books, mtm)));
        }
        let empty = UIContentUnavailableView::initWithConfiguration(
            UIContentUnavailableView::alloc(mtm),
            &configuration,
        );
        empty.setFrame(grid.bounds());
        empty.setAutoresizingMask(
            UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight,
        );
        empty.setHidden(true);
        grid.setBackgroundView(Some(&empty));
        LibraryList {
            controller,
            grid,
            source,
            empty,
            _reorder: reorder,
        }
    }

    pub fn collections_button(&self) -> Option<Retained<UIBarButtonItem>> {
        self.source.ivars().chrome.collections.clone()
    }

    pub fn cover(&self, book: &str) -> Option<Retained<UIView>> {
        self.source.cover(book)
    }

    /// 换上新的一份 `Shelf`：菜单的勾、网格或列表、每一格都照它重来。布局直接换，没有过渡（K6）。
    /// 多选态下已经不在这一页的书从选中里去掉。
    pub fn show(&self, shelf: Rc<Shelf>) {
        let mut current = self.source.ivars().shelf.borrow_mut();
        let previous = current.replace(shelf.clone());
        drop(current);
        let moved = self.source.reorderable()
            && self.source.ivars().rows.borrow().iter().enumerate().any(
                |(index, row)| matches!(row, ShelfRow::Book(old_index) if *old_index != index),
            );
        let books_unchanged = !moved
            && previous.as_ref().is_some_and(|previous| {
                previous.view == shelf.view
                    && previous.sort == shelf.sort
                    && previous.books == shelf.books
                    && previous.collections == shelf.collections
                    && previous.want_to_read == shelf.want_to_read
                    && if self.source.ivars().collection.is_none() {
                        previous.user_memberships == shelf.user_memberships
                    } else {
                        previous.collection == shelf.collection
                    }
            });
        if books_unchanged
            && previous.as_ref().is_some_and(|previous| {
                previous.remove_downloads_when_finished == shelf.remove_downloads_when_finished
            })
        {
            return;
        }
        let old_rows = (!books_unchanged).then(|| {
            self.source
                .ivars()
                .rows
                .replace(self.source.rows_for(&shelf))
        });
        self.source
            .ivars()
            .chrome
            .more
            .setMenu(Some(&library_menu(&shelf, &self.source)));
        let Some(old_rows) = old_rows else {
            return;
        };
        if self.source.ivars().collection.is_some()
            && previous.as_ref().is_none_or(|previous| {
                previous.collection != shelf.collection
                    || previous.books.is_empty() != shelf.books.is_empty()
            })
        {
            self.update_collection_overview(&shelf);
        }
        let same_layout = previous
            .as_ref()
            .is_some_and(|previous| previous.view == shelf.view && previous.sort == shelf.sort);
        if previous
            .as_ref()
            .is_none_or(|previous| previous.view != shelf.view)
        {
            self.lay_out(shelf.view);
        }
        let books = self.source.books_in(&shelf);
        if let ShelfMode::Select(selection) = &mut *self.source.ivars().mode.borrow_mut() {
            let ids: HashSet<&str> = books.iter().map(|book| book.id.as_str()).collect();
            selection.retain(|id| ids.contains(id.as_str()));
        }
        self.source.update_chrome();
        let after: Vec<_> = self
            .source
            .ivars()
            .rows
            .borrow()
            .iter()
            .map(|row| row.item(&shelf, books))
            .collect();
        self.empty
            .setHidden(!after.is_empty() || self.source.ivars().overview.borrow().is_some());
        let Some(previous) = previous.filter(|_| same_layout) else {
            self.grid.reloadData();
            return;
        };
        let before: Vec<_> = old_rows
            .into_iter()
            .map(|row| row.item(&previous, self.source.books_in(&previous)))
            .collect();
        let old_by_id: HashMap<_, _> = before.iter().map(|item| (item.id(), item)).collect();
        let new_ids: HashSet<_> = after.iter().map(ShelfItem::id).collect();
        let removed: Vec<_> = before
            .iter()
            .enumerate()
            .filter_map(|(index, item)| (!new_ids.contains(&item.id())).then_some(index))
            .collect();
        let inserted: Vec<_> = after
            .iter()
            .enumerate()
            .filter_map(|(index, item)| (!old_by_id.contains_key(&item.id())).then_some(index))
            .collect();
        let kept_before = before
            .iter()
            .map(ShelfItem::id)
            .filter(|id| new_ids.contains(id));
        let kept_after = after
            .iter()
            .map(ShelfItem::id)
            .filter(|id| old_by_id.contains_key(id));
        // 增删书时让格子用系统的插入、删除动画让位；顺序变了或网格还没算过行数（数目对不上）就整体重载，
        // 不然 performBatchUpdates 会因前后数目不符直接崩。
        let animate = self.grid.window().is_some()
            && (!removed.is_empty() || !inserted.is_empty())
            && kept_before.eq(kept_after)
            && self.grid.numberOfItemsInSection(0) == before.len() as NSInteger;
        if !animate {
            self.grid.reloadData();
            return;
        }
        let paths = |indices: &[usize]| {
            let paths: Vec<Retained<NSIndexPath>> = indices
                .iter()
                .map(|&index| NSIndexPath::indexPathForItem_inSection(index as NSInteger, 0))
                .collect();
            NSArray::from_retained_slice(&paths)
        };
        let menus_changed = previous.collections != shelf.collections
            || previous.want_to_read != shelf.want_to_read;
        let changed: Vec<_> = after
            .iter()
            .enumerate()
            .filter_map(|(index, item)| {
                old_by_id
                    .get(&item.id())
                    .is_some_and(|old| {
                        *old != item || (menus_changed && matches!(item, ShelfItem::Book(_)))
                    })
                    .then_some(index)
            })
            .collect();
        let grid = self.grid.clone();
        let (gone, new) = (paths(&removed), paths(&inserted));
        let updates = RcBlock::new(move || {
            grid.deleteItemsAtIndexPaths(&gone);
            grid.insertItemsAtIndexPaths(&new);
        });
        self.grid
            .performBatchUpdates_completion(Some(&updates), None);
        if !changed.is_empty() {
            self.grid.reconfigureItemsAtIndexPaths(&paths(&changed));
        }
    }

    fn update_collection_overview(&self, shelf: &Shelf) {
        let state = self.source.ivars();
        let mtm = self.controller.mtm();
        let next = self.source.user_collection(shelf).and_then(|collection| {
            self.controller
                .setTitle(Some(&NSString::from_str(&collection.name)));
            let books = self.source.books_in(shelf);
            let id = collection.id;
            let weak_manage = Weak::from_retained(&self.source);
            let manage = move || {
                let Some(source) = weak_manage.load() else {
                    return;
                };
                if let Some(shelf) = source.ivars().shelf.borrow().clone() {
                    edit_collection(shelf, Some(id), Vec::new());
                }
            };
            if books.is_empty() {
                let configuration = UIContentUnavailableConfiguration::emptyConfiguration(mtm);
                configuration.setImage(symbol("books.vertical", 0.0).as_deref());
                configuration.setText(Some(&NSString::from_str(&tr("No Books"))));
                let description = collection.description.trim();
                let message = if !description.is_empty() {
                    description.to_owned()
                } else if shelf.books.is_empty() {
                    tr("Import books into your library to add them here.")
                } else {
                    tr("Books you add to this collection appear here.")
                };
                configuration.setSecondaryText(Some(&NSString::from_str(&message)));
                let button = UIButtonConfiguration::glassButtonConfiguration(mtm);
                if shelf.books.is_empty() {
                    button.setTitle(Some(&NSString::from_str(&tr("Import Books"))));
                    configuration.setButton(&button);
                    configuration
                        .buttonProperties()
                        .setPrimaryAction(Some(&action(pick_books, mtm)));
                } else {
                    button.setTitle(Some(&NSString::from_str(&tr("Add Books"))));
                    configuration.setButton(&button);
                    configuration
                        .buttonProperties()
                        .setPrimaryAction(Some(&action(manage, mtm)));
                }
                self.empty.setConfiguration(&configuration);
                return None;
            }
            let weak_open = Weak::from_retained(&self.source);
            let open_book = move |book: &str| {
                if let Some(cover) = weak_open.load().and_then(|source| source.cover(book)) {
                    open_book_from_cover(book, &cover);
                } else {
                    emit(ShellEvent::OpenBook(book.to_owned()));
                }
            };
            let overview = CollectionOverview::new(collection, books, open_book, manage, mtm);
            overview.set_actions_enabled(matches!(*state.mode.borrow(), ShelfMode::Browse));
            Some(overview)
        });
        if let Some(previous) = state.overview.replace(next) {
            let container = previous.view.superview();
            previous.view.removeFromSuperview();
            if let (Some(container), Some(next)) = (container, state.overview.borrow().as_ref()) {
                container.addSubview(&next.view);
            }
        }
        self.grid.collectionViewLayout().invalidateLayout();
    }

    fn lay_out(&self, view: LibraryView) {
        let Some(layout) = self
            .grid
            .collectionViewLayout()
            .downcast::<UICollectionViewFlowLayout>()
            .ok()
        else {
            return;
        };
        let width = self.grid.bounds().size.width.max(440.0);
        let inset = |top: CGFloat| UIEdgeInsets {
            top,
            left: INSET_X,
            bottom: 40.0,
            right: INSET_X,
        };
        match view {
            LibraryView::Grid => {
                let item_width = (width - INSET_X * 2.0 - COLUMN_GAP) / 2.0;
                layout.setItemSize(CGSize::new(item_width, item_width * COVER_RATIO + CAPTION));
                layout.setMinimumInteritemSpacing(COLUMN_GAP);
                layout.setMinimumLineSpacing(ROW_GAP);
                layout.setSectionInset(inset(GRID_TOP));
            }
            LibraryView::List => {
                layout.setItemSize(CGSize::new(width - INSET_X * 2.0, ROW));
                layout.setMinimumInteritemSpacing(0.0);
                layout.setMinimumLineSpacing(0.0);
                layout.setSectionInset(inset(LIST_TOP));
            }
        }
        layout.invalidateLayout();
    }
}

const BOOK_CELL: &str = "book";
const COLLECTION_CELL: &str = "collection";
const COLLECTION_HEADER: &str = "collection-overview";
const COVER: NSInteger = 2;

define_class!(
    /// 书目的数据源和代理。UIKit 随时会来要格子，所以它留着正显示的那份 `Shelf`。
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LectioBookSource"]
    #[ivars = SourceState]
    pub struct BookSource;

    unsafe impl NSObjectProtocol for BookSource {}

    unsafe impl UICollectionViewDataSource for BookSource {
        #[unsafe(method_id(collectionView:viewForSupplementaryElementOfKind:atIndexPath:))]
        fn supplementary(
            &self,
            view: &UICollectionView,
            kind: &NSString,
            index_path: &NSIndexPath,
        ) -> Retained<UICollectionReusableView> {
            let header = view.dequeueReusableSupplementaryViewOfKind_withReuseIdentifier_forIndexPath(
                kind, &NSString::from_str(COLLECTION_HEADER), index_path,
            );
            for child in header.subviews() {
                child.removeFromSuperview();
            }
            if let Some(overview) = self.ivars().overview.borrow().as_ref() {
                header.addSubview(&overview.view);
            }
            header
        }

        #[unsafe(method(collectionView:numberOfItemsInSection:))]
        fn items(&self, _view: &UICollectionView, _section: NSInteger) -> NSInteger {
            self.ivars().rows.borrow().len() as NSInteger
        }

        #[unsafe(method_id(collectionView:cellForItemAtIndexPath:))]
        fn cell(
            &self,
            view: &UICollectionView,
            index_path: &NSIndexPath,
        ) -> Retained<UICollectionViewCell> {
            let row = index_path.item() as usize;
            let reuse = match self.ivars().rows.borrow().get(row) {
                Some(ShelfRow::Collection(..)) => COLLECTION_CELL,
                _ => BOOK_CELL,
            };
            let cell = view.dequeueReusableCellWithReuseIdentifier_forIndexPath(
                &NSString::from_str(reuse),
                index_path,
            );
            // 刚换布局时复用来的格子还是旧尺寸，按布局的尺寸摆。
            let size = view
                .collectionViewLayout()
                .downcast::<UICollectionViewFlowLayout>()
                .map_or(cell.bounds().size, |layout| layout.itemSize());
            let _ = self.with_item(row, |item, shelf| {
                let content = cell.contentView();
                for view in content.subviews() {
                    view.removeFromSuperview();
                }
                match item {
                    ShelfItem::Book(book) => fill_cell(&content, book, shelf, size, self),
                    ShelfItem::Collection(collection, covers) => {
                        fill_collection_cell(&content, collection, covers, shelf.view, size, self.mtm());
                    }
                }
            });
            cell
        }

        #[unsafe(method(collectionView:canMoveItemAtIndexPath:))]
        fn can_move(&self, _view: &UICollectionView, _index_path: &NSIndexPath) -> bool {
            self.reorderable()
        }

        #[unsafe(method(collectionView:moveItemAtIndexPath:toIndexPath:))]
        fn moved(&self, _view: &UICollectionView, from: &NSIndexPath, to: &NSIndexPath) {
            if !self.reorderable() {
                return;
            }
            let (from, to) = (from.item() as usize, to.item() as usize);
            let mut rows = self.ivars().rows.borrow_mut();
            if from == to || from >= rows.len() || to >= rows.len() {
                return;
            }
            let row = rows.remove(from);
            rows.insert(to, row);
            let order = self.with_books(|books| {
                rows.iter().filter_map(|row| match row {
                    ShelfRow::Book(index) => Some(books[*index].id.clone()),
                    ShelfRow::Collection(..) => None,
                }).collect()
            });
            drop(rows);
            emit(ShellEvent::Reorder(order));
        }
    }

    unsafe impl UICollectionViewDelegateFlowLayout for BookSource {
        #[unsafe(method(collectionView:layout:referenceSizeForHeaderInSection:))]
        fn header_size(&self, view: &UICollectionView, _layout: &UICollectionViewLayout, _section: NSInteger) -> CGSize {
            self.ivars().overview.borrow().as_ref().map_or(CGSize::ZERO, |overview| {
                let inset = view.adjustedContentInset();
                let width = (view.bounds().size.width - inset.left - inset.right).max(1.0);
                overview.layout(width, &view.traitCollection())
            })
        }
    }

    unsafe impl UIScrollViewDelegate for BookSource {
        #[unsafe(method(scrollViewDidScroll:))]
        fn did_scroll(&self, scroll: &UIScrollView) {
            if self.ivars().collection.is_none() {
                collapse_inline_title(&self.ivars().chrome.controller, scroll);
            }
        }
    }

    unsafe impl UIGestureRecognizerDelegate for BookSource {
        #[unsafe(method(gestureRecognizerShouldBegin:))]
        fn should_begin_reorder(&self, press: &UIGestureRecognizer) -> bool {
            self.reorderable() && self.ivars().grid.borrow().load().is_some_and(|grid| {
                let point = press.locationInView(Some(&grid));
                grid.indexPathForItemAtPoint(point).is_some()
            })
        }
    }

    unsafe impl UICollectionViewDelegate for BookSource {
        #[unsafe(method_id(collectionView:contextMenuConfigurationForItemsAtIndexPaths:point:))]
        fn context_menu(
            &self,
            _view: &UICollectionView,
            indexes: &NSArray<NSIndexPath>,
            _point: CGPoint,
        ) -> Option<Retained<UIContextMenuConfiguration>> {
            self.context_menu_at(indexes)
        }

        #[unsafe(method_id(collectionView:contextMenuConfiguration:highlightPreviewForItemAtIndexPath:))]
        fn menu_lift(
            &self,
            view: &UICollectionView,
            _configuration: &UIContextMenuConfiguration,
            index_path: &NSIndexPath,
        ) -> Option<Retained<UITargetedPreview>> {
            cover_preview(view, index_path)
        }

        #[unsafe(method_id(collectionView:contextMenuConfiguration:dismissalPreviewForItemAtIndexPath:))]
        fn menu_drop(
            &self,
            view: &UICollectionView,
            _configuration: &UIContextMenuConfiguration,
            index_path: &NSIndexPath,
        ) -> Option<Retained<UITargetedPreview>> {
            cover_preview(view, index_path)
        }

        #[unsafe(method(collectionView:didHighlightItemAtIndexPath:))]
        fn highlight(&self, view: &UICollectionView, index_path: &NSIndexPath) {
            if let Some(cover) = cell_cover(view, index_path) {
                press_cover(&cover, true);
            }
        }

        #[unsafe(method(collectionView:didUnhighlightItemAtIndexPath:))]
        fn unhighlight(&self, view: &UICollectionView, index_path: &NSIndexPath) {
            if let Some(cover) = cell_cover(view, index_path) {
                press_cover(&cover, false);
            }
        }

        #[unsafe(method(collectionView:didSelectItemAtIndexPath:))]
        fn select(&self, view: &UICollectionView, index_path: &NSIndexPath) {
            view.deselectItemAtIndexPath_animated(index_path, false);
            let row = index_path.item() as usize;
            let Some(Some(id)) = self.with_item(row, |item, _| match item {
                ShelfItem::Book(book) => Some(book.id.clone()),
                ShelfItem::Collection(..) => None,
            }) else {
                return;
            };
            // 多选态下点书是勾选或取消（Q5），不打开。
            let toggled = match &mut *self.ivars().mode.borrow_mut() {
                ShelfMode::Select(selection) => {
                    match selection.iter().position(|selected| *selected == id) {
                        Some(at) => {
                            selection.remove(at);
                        }
                        None => selection.push(id.clone()),
                    }
                    true
                }
                ShelfMode::Browse => false,
                ShelfMode::Arrange => return,
            };
            if !toggled {
                if let Some(cover) = cell_cover(view, index_path) {
                    open_book_from_cover(&id, &cover);
                } else {
                    emit(ShellEvent::OpenBook(id));
                }
                return;
            }
            view.reloadItemsAtIndexPaths(&NSArray::from_slice(&[index_path]));
            self.update_chrome();
        }
    }

    impl BookSource {
        #[unsafe(method(reorder:))]
        fn reorder(&self, press: &UILongPressGestureRecognizer) {
            let Some(grid) = self.ivars().grid.borrow().load() else {
                return;
            };
            let point = press.locationInView(Some(&grid));
            match press.state() {
                UIGestureRecognizerState::Began => {
                    let started = self.reorderable()
                        && grid
                            .indexPathForItemAtPoint(point)
                            .is_some_and(|index| grid.beginInteractiveMovementForItemAtIndexPath(&index));
                    if !started {
                        // 不是手动排序或没按在书上：关一下再开，让这次长按作废。
                        press.setEnabled(false);
                        press.setEnabled(true);
                    }
                }
                UIGestureRecognizerState::Changed => {
                    grid.updateInteractiveMovementTargetPosition(point);
                }
                UIGestureRecognizerState::Ended => grid.endInteractiveMovement(),
                _ => grid.cancelInteractiveMovement(),
            }
        }
    }
);

impl BookSource {
    fn cover(&self, book: &str) -> Option<Retained<UIView>> {
        let grid = self.ivars().grid.borrow().load()?;
        grid.layoutIfNeeded();
        let index =
            self.with_books(|books| {
                self.ivars().rows.borrow().iter().position(
                    |row| matches!(row, ShelfRow::Book(index) if books[*index].id == book),
                )
            })?;
        let index = NSIndexPath::indexPathForItem_inSection(index as NSInteger, 0);
        grid.cellForItemAtIndexPath(&index)?
            .contentView()
            .viewWithTag(COVER)
    }

    fn context_menu_at(
        &self,
        indexes: &NSArray<NSIndexPath>,
    ) -> Option<Retained<UIContextMenuConfiguration>> {
        if !matches!(*self.ivars().mode.borrow(), ShelfMode::Browse) || indexes.count() != 1 {
            return None;
        }
        let index = indexes.firstObject()?;
        let menu = self.with_item(index.item() as usize, |item, shelf| match item {
            ShelfItem::Book(book) => Some(book_menu(
                book,
                shelf,
                self.user_collection(shelf),
                false,
                self.mtm(),
            )),
            ShelfItem::Collection(collection, _) => Some(collection_menu(collection, self.mtm())),
        })??;
        let provider = RcBlock::new(move |_: NonNull<NSArray<UIMenuElement>>| {
            Retained::autorelease_ptr(menu.clone())
        });
        Some(unsafe {
            UIContextMenuConfiguration::configurationWithIdentifier_previewProvider_actionProvider(
                None,
                std::ptr::null_mut(),
                RcBlock::as_ptr(&provider),
                self.mtm(),
            )
        })
    }

    fn user_collection<'a>(&self, shelf: &'a Shelf) -> Option<&'a Collection> {
        shelf
            .collection
            .as_ref()
            .map(|(collection, _)| collection)
            .filter(|collection| {
                Some(collection.id) == self.ivars().collection
                    && collection.kind == CollectionKind::User
            })
    }

    fn books_in<'a>(&self, shelf: &'a Shelf) -> &'a [Book] {
        match self.ivars().collection {
            None => &shelf.books,
            Some(id) => shelf
                .collection
                .as_ref()
                .filter(|(collection, _)| collection.id == id)
                .map_or(&[][..], |(_, books)| books.as_slice()),
        }
    }

    fn with_books<R>(&self, f: impl FnOnce(&[Book]) -> R) -> R {
        let shelf = self.ivars().shelf.borrow();
        f(shelf
            .as_deref()
            .map_or(&[][..], |shelf| self.books_in(shelf)))
    }

    fn with_item<R>(&self, index: usize, f: impl FnOnce(ShelfItem<'_>, &Shelf) -> R) -> Option<R> {
        let shelf = self.ivars().shelf.borrow().clone()?;
        let row = self.ivars().rows.borrow().get(index).copied()?;
        Some(f(row.item(&shelf, self.books_in(&shelf)), &shelf))
    }

    fn rows_for(&self, shelf: &Shelf) -> Vec<ShelfRow> {
        let books = self.books_in(shelf);
        if self.ivars().collection.is_some()
            || !matches!(*self.ivars().mode.borrow(), ShelfMode::Browse)
            || shelf.user_memberships.is_empty()
        {
            return (0..books.len()).map(ShelfRow::Book).collect();
        }

        let mut covers_by_collection: HashMap<_, _> = shelf
            .collections
            .iter()
            .filter(|collection| collection.kind == CollectionKind::User && !collection.hidden)
            .map(|collection| (collection.id, [None; 3]))
            .collect();
        let mut rows = Vec::new();
        for (index, book) in books.iter().enumerate() {
            let mut ungrouped = true;
            for id in shelf.user_memberships.get(&book.id).into_iter().flatten() {
                let Some(covers) = covers_by_collection.get_mut(id) else {
                    continue;
                };
                ungrouped = false;
                if let Some(slot) = covers.iter_mut().find(|slot| slot.is_none()) {
                    *slot = Some(index);
                }
            }
            if ungrouped {
                rows.push((index, ShelfRow::Book(index)));
            }
        }
        for (index, collection) in shelf.collections.iter().enumerate() {
            if let Some(covers) = covers_by_collection.remove(&collection.id)
                && let Some(first) = covers[0]
            {
                rows.push((first, ShelfRow::Collection(index, covers)));
            }
        }
        rows.sort_by_key(|(first, _)| *first);
        rows.into_iter().map(|(_, row)| row).collect()
    }

    fn reorderable(&self) -> bool {
        self.ivars().collection.is_none()
            && matches!(*self.ivars().mode.borrow(), ShelfMode::Arrange)
            && self
                .ivars()
                .shelf
                .borrow()
                .as_ref()
                .is_some_and(|shelf| shelf.sort == Sort::Manual)
    }

    fn set_mode(&self, mode: ShelfMode) {
        let selecting = matches!(mode, ShelfMode::Select(_));
        let arranging = matches!(mode, ShelfMode::Arrange);
        *self.ivars().mode.borrow_mut() = mode;
        if let Some(overview) = self.ivars().overview.borrow().as_ref() {
            overview.set_actions_enabled(!selecting && !arranging);
        }
        if let Some(shelf) = self.ivars().shelf.borrow().as_deref() {
            self.ivars().rows.replace(self.rows_for(shelf));
        }
        let chrome = &self.ivars().chrome;
        // 右边的钮从右往左排。
        let items = if selecting {
            vec![chrome.done.clone(), chrome.select_all.clone()]
        } else if arranging {
            vec![chrome.done.clone()]
        } else {
            // ≡ 和"…"是两个分开的玻璃圆钮（K2）：中间的固定间隔把它们分成两组。
            let mut items = vec![chrome.more.clone()];
            if let Some(collections) = &chrome.collections {
                items.push(UIBarButtonItem::fixedSpaceItem(self.mtm()));
                items.push(collections.clone());
            }
            items
        };
        chrome
            .controller
            .navigationItem()
            .setRightBarButtonItems_animated(Some(&NSArray::from_retained_slice(&items)), true);
        if let Some(tabs) = chrome.controller.tabBarController() {
            tabs.setTabBarHidden_animated(selecting || arranging, true);
        }
        // 分类页多选时不能返回：返回钮藏起来，侧滑返回也关掉，不然回到书库时标签栏还藏着。
        chrome
            .controller
            .navigationItem()
            .setHidesBackButton_animated(selecting, true);
        if let Some(navigation) = chrome.controller.navigationController() {
            navigation.setToolbarHidden_animated(!selecting, true);
            if let Some(pop) = navigation.interactivePopGestureRecognizer() {
                pop.setEnabled(!selecting);
            }
        }
        self.update_chrome();
        if let Some(grid) = self.ivars().grid.borrow().load() {
            grid.reloadData();
        }
    }

    /// 全选；已经全选时是全不选，钮上的字跟着换。
    fn select_all(&self) {
        let ids =
            self.with_books(|books| books.iter().map(|book| book.id.clone()).collect::<Vec<_>>());
        if let ShelfMode::Select(selection) = &mut *self.ivars().mode.borrow_mut() {
            *selection = if selection.len() == ids.len() {
                Vec::new()
            } else {
                ids
            };
        }
        self.update_chrome();
        if let Some(grid) = self.ivars().grid.borrow().load() {
            grid.reloadData();
        }
    }

    fn selected(&self) -> Vec<String> {
        match &*self.ivars().mode.borrow() {
            ShelfMode::Select(selection) => selection.clone(),
            ShelfMode::Browse | ShelfMode::Arrange => Vec::new(),
        }
    }

    /// 删书先确认（I42），删了就退出多选。
    fn remove_selected(&self) {
        let ids = self.selected();
        let title = self.with_books(|books| {
            books
                .iter()
                .find(|book| ids.first() == Some(&book.id))
                .map(|book| book.title.clone())
                .unwrap_or_default()
        });
        let weak = Weak::new(self);
        confirm_remove(&title, ids, move || {
            if let Some(source) = weak.load() {
                source.set_mode(ShelfMode::Browse);
            }
        });
    }

    fn share_selected(&self) {
        let ids = self.selected();
        let books = self.with_books(|books| {
            books
                .iter()
                .filter(|book| ids.contains(&book.id))
                .cloned()
                .collect::<Vec<_>>()
        });
        share_books(&books);
    }

    /// 按选中了几本更新 Select All 的字和工具栏：一本没选时工具栏的钮都是灰的（Q6）。
    fn update_chrome(&self) {
        let count = match &*self.ivars().mode.borrow() {
            ShelfMode::Select(selection) => selection.len(),
            ShelfMode::Browse | ShelfMode::Arrange => return,
        };
        let total = self.with_books(|books| books.len());
        let chrome = &self.ivars().chrome;
        chrome.select_all.setTitle(Some(&NSString::from_str(&tr(
            if total > 0 && count == total {
                "Deselect All"
            } else {
                "Select All"
            },
        ))));
        for item in [&chrome.remove, &chrome.add_to_item, &chrome.share] {
            item.setEnabled(count > 0);
        }
        chrome.add_to.setEnabled(count > 0);
        let Some(shelf) = self.ivars().shelf.borrow().clone() else {
            return;
        };
        let weak = Weak::new(self);
        let ids = move || {
            weak.load()
                .map(|source| source.selected())
                .unwrap_or_default()
        };
        let weak = Weak::new(self);
        let added = move || {
            if let Some(source) = weak.load() {
                source.set_mode(ShelfMode::Browse);
            }
        };
        chrome.add_to.setMenu(Some(&add_to_collection_menu(
            ids,
            added,
            true,
            &shelf,
            self.mtm(),
        )));
    }
}

/// 书库右上的"…"菜单（新录屏 `crops/lib_menu.png`）：Grid/List 一组，Sort by… 一组，当前项打勾。
/// Import Books… 留作 Lectio 的本地导入入口。
fn library_menu(shelf: &Shelf, source: &BookSource) -> Retained<UIMenu> {
    let mtm = source.mtm();
    let root = source.ivars().collection.is_none();
    let checked = |item: Retained<UIAction>, on: bool| {
        if on {
            item.setState(UIMenuElementState::On);
        }
        Retained::into_super(item)
    };
    let views = [
        ("Grid", "square.grid.2x2", LibraryView::Grid),
        ("List", "list.bullet", LibraryView::List),
    ]
    .map(|(title, image, view)| {
        checked(
            menu_action(
                &tr(title),
                image,
                move || emit(ShellEvent::SetView(view)),
                mtm,
            ),
            shelf.view == view,
        )
    });
    let sorts = [
        ("Recent", Sort::Recent),
        ("Title", Sort::Title),
        ("Author", Sort::Author),
        ("Manual", Sort::Manual),
    ]
    .map(|(title, sort)| {
        checked(
            menu_action(&tr(title), "", move || emit(ShellEvent::SetSort(sort)), mtm),
            shelf.sort == sort,
        )
    });
    let mode_action = |title, icon, mode: fn() -> ShelfMode| {
        let weak = Weak::new(source);
        Retained::into_super(menu_action(
            &tr(title),
            icon,
            move || {
                if let Some(source) = weak.load() {
                    source.set_mode(mode());
                }
            },
            mtm,
        ))
    };
    let mut edit = vec![mode_action("Select", "checkmark.circle", || {
        ShelfMode::Select(Vec::new())
    })];
    if root && shelf.sort == Sort::Manual && !shelf.books.is_empty() {
        edit.push(mode_action("Arrange Books", "line.3.horizontal", || {
            ShelfMode::Arrange
        }));
    }
    let import = menu_action(&tr("Import Books…"), "plus", pick_books, mtm);
    let removal =
        [("Automatically When Finished", true), ("Manually", false)].map(|(title, on)| {
            checked(
                menu_action(
                    &tr(title),
                    "",
                    move || emit(ShellEvent::SetRemoveDownloadsWhenFinished(on)),
                    mtm,
                ),
                on == shelf.remove_downloads_when_finished,
            )
        });
    let downloads = UIMenu::menuWithTitle_image_identifier_options_children(
        &NSString::from_str(&tr("Remove Downloads")),
        symbol("trash", 0.0).as_deref(),
        None,
        UIMenuOptions::SingleSelection,
        &NSArray::from_retained_slice(&removal),
        mtm,
    );
    let mut library_actions = vec![Retained::into_super(import)];
    if root {
        library_actions.insert(
            0,
            Retained::into_super(menu_action(
                &tr("New Collection…"),
                "text.badge.plus",
                || {
                    if let Some(shelf) = library_shelf() {
                        edit_collection(shelf, None, Vec::new());
                    }
                },
                mtm,
            )),
        );
    } else if let Some(collection) = source.user_collection(shelf) {
        let id = collection.id;
        library_actions.insert(
            0,
            Retained::into_super(menu_action(
                &tr("Edit Collection"),
                "pencil",
                move || {
                    if let Some(shelf) = library_shelf() {
                        edit_collection(shelf, Some(id), Vec::new());
                    }
                },
                mtm,
            )),
        );
    }
    menu(
        "",
        &[
            Retained::into_super(inline_menu("", &edit, mtm)),
            Retained::into_super(inline_menu("", &views, mtm)),
            Retained::into_super(inline_menu(&tr("Sort by…"), &sorts, mtm)),
            Retained::into_super(inline_menu("", &[Retained::into_super(downloads)], mtm)),
            Retained::into_super(inline_menu("", &library_actions, mtm)),
        ],
        mtm,
    )
}

pub(crate) fn book_menu(
    book: &Book,
    shelf: &Shelf,
    collection: Option<&Collection>,
    in_continue: bool,
    mtm: MainThreadMarker,
) -> Retained<UIMenu> {
    let id = book.id.clone();
    let ids = move || vec![id.clone()];
    let share = {
        let book = book.clone();
        menu_action(
            &tr("Share"),
            "square.and.arrow.up",
            move || share_books(std::slice::from_ref(&book)),
            mtm,
        )
    };
    let want_to_read = shelf.want_to_read_id().map(|collection| {
        let ids = ids.clone();
        if shelf.want_to_read.contains(&book.id) {
            menu_action(
                &tr("Remove from Want to Read"),
                "minus.circle",
                move || emit(ShellEvent::RemoveFromCollection(collection, ids())),
                mtm,
            )
        } else {
            menu_action(
                &tr("Want to Read"),
                "plus.circle.fill",
                move || emit(ShellEvent::AddToCollection(collection, ids())),
                mtm,
            )
        }
    });
    let top: Vec<Retained<UIMenuElement>> = std::iter::once(share)
        .chain(want_to_read)
        .map(Retained::into_super)
        .collect();
    let top = inline_menu("", &top, mtm);
    top.setPreferredElementSize(UIMenuElementSize::Medium);
    let finished = book.finished_at.is_some();
    let finish = {
        let ids = ids.clone();
        menu_action(
            &tr(if finished {
                "Mark as Still Reading"
            } else {
                "Mark as Finished"
            }),
            if finished {
                "arrow.uturn.backward.circle"
            } else {
                "checkmark.circle"
            },
            move || emit(ShellEvent::SetFinished(ids(), !finished)),
            mtm,
        )
    };
    let mut middle: Vec<Retained<UIMenuElement>> = vec![
        Retained::into_super(add_to_collection_menu(
            ids.clone(),
            || {},
            false,
            shelf,
            mtm,
        )),
        Retained::into_super(finish),
    ];
    if let Some(collection) = collection {
        let ids = ids.clone();
        let id = collection.id;
        middle.push(Retained::into_super(menu_action(
            &tr("Remove from “{0}”").replace("{0}", &collection_title(collection)),
            "minus.circle",
            move || emit(ShellEvent::RemoveFromCollection(id, ids())),
            mtm,
        )));
    }
    let middle = inline_menu("", &middle, mtm);
    let renamed = book.clone();
    let rename = menu_action(
        &tr("Rename…"),
        "textformat",
        move || {
            let id = renamed.id.clone();
            prompt_name(&tr("Rename"), &renamed.title, move |title| {
                emit(ShellEvent::RenameBook(id.clone(), title))
            });
        },
        mtm,
    );
    let title = book.title.clone();
    let remove = menu_action(
        &tr("Remove…"),
        "trash",
        move || confirm_remove(&title, ids(), || {}),
        mtm,
    );
    remove.setAttributes(UIMenuElementAttributes::Destructive);
    let mut removal = Vec::new();
    if in_continue {
        let id = book.id.clone();
        removal.push(Retained::into_super(menu_action(
            &tr("Remove from Continue"),
            "minus.circle",
            move || emit(ShellEvent::HideFromContinue(id.clone())),
            mtm,
        )));
    }
    if book.managed_download && book.file.is_some() {
        let id = book.id.clone();
        removal.push(Retained::into_super(menu_action(
            &tr("Remove Download"),
            "arrow.down.circle",
            move || emit(ShellEvent::RemoveDownloads(vec![id.clone()])),
            mtm,
        )));
    }
    removal.push(Retained::into_super(remove));
    menu(
        "",
        &[
            Retained::into_super(top),
            Retained::into_super(middle),
            Retained::into_super(inline_menu("", &[Retained::into_super(rename)], mtm)),
            Retained::into_super(inline_menu("", &removal, mtm)),
        ],
        mtm,
    )
}

/// Add to Collection 子菜单：用户分类，最后是 New Collection…；`want_to_read` 时最前面还有 Want to Read
/// （单本书的菜单顶上已有它的开关，多选的 Add to… 没有）。放进分类后调 `added`。
pub(crate) fn add_to_collection_menu(
    ids: impl Fn() -> Vec<String> + Clone + 'static,
    added: impl Fn() + Clone + 'static,
    want_to_read: bool,
    shelf: &Shelf,
    mtm: MainThreadMarker,
) -> Retained<UIMenu> {
    let mut items: Vec<Retained<UIMenuElement>> = shelf
        .collections
        .iter()
        .filter(|collection| {
            !collection.hidden
                && (collection.kind == CollectionKind::User
                    || (want_to_read && collection.kind == CollectionKind::WantToRead))
        })
        .map(|collection| {
            let ids = ids.clone();
            let added = added.clone();
            let id = collection.id;
            Retained::into_super(menu_action(
                &collection_title(collection),
                if collection.kind == CollectionKind::WantToRead {
                    "arrow.right.circle"
                } else {
                    "list.bullet"
                },
                move || {
                    emit(ShellEvent::AddToCollection(id, ids()));
                    added();
                },
                mtm,
            ))
        })
        .collect();
    let new = menu_action(
        &tr("New Collection…"),
        "plus",
        move || {
            if let Some(shelf) = library_shelf() {
                edit_collection_after_save(shelf, None, ids(), added.clone());
            }
        },
        mtm,
    );
    items.push(Retained::into_super(new));
    UIMenu::menuWithTitle_image_identifier_options_children(
        &NSString::from_str(&tr("Add to Collection")),
        symbol("text.badge.plus", 0.0).as_deref(),
        None,
        UIMenuOptions::empty(),
        &NSArray::from_retained_slice(&items),
        mtm,
    )
}

fn menu(
    title: &str,
    children: &[Retained<UIMenuElement>],
    mtm: MainThreadMarker,
) -> Retained<UIMenu> {
    UIMenu::menuWithTitle_children(
        &NSString::from_str(title),
        &NSArray::from_retained_slice(children),
        mtm,
    )
}

/// 菜单里用分隔线隔开的一组；`title` 不空时是组上方的灰色小标题。
fn inline_menu(
    title: &str,
    children: &[Retained<UIMenuElement>],
    mtm: MainThreadMarker,
) -> Retained<UIMenu> {
    UIMenu::menuWithTitle_image_identifier_options_children(
        &NSString::from_str(title),
        None,
        None,
        UIMenuOptions::DisplayInline,
        &NSArray::from_retained_slice(children),
        mtm,
    )
}

/// 菜单里的一项。`symbol` 为空时不带图标。
pub(crate) fn menu_action(
    title: &str,
    symbol: &str,
    handler: impl Fn() + 'static,
    mtm: MainThreadMarker,
) -> Retained<UIAction> {
    let block = RcBlock::new(move |_: NonNull<UIAction>| handler());
    let image = if symbol.is_empty() {
        None
    } else {
        self::symbol(symbol, 0.0)
    };
    unsafe {
        UIAction::actionWithTitle_image_identifier_handler(
            &NSString::from_str(title),
            image.as_deref(),
            None,
            RcBlock::as_ptr(&block),
            mtm,
        )
    }
}

fn alert_action(
    title: &str,
    style: UIAlertActionStyle,
    handler: impl Fn() + 'static,
    mtm: MainThreadMarker,
) -> Retained<UIAlertAction> {
    let block = RcBlock::new(move |_: NonNull<UIAlertAction>| handler());
    UIAlertAction::actionWithTitle_style_handler(
        Some(&NSString::from_str(title)),
        style,
        Some(&block),
        mtm,
    )
}

/// 删书前确认：删掉的是本机上的文件和书签，找不回来。确认删了再调 `removed`。
pub(crate) fn confirm_remove(title: &str, ids: Vec<String>, removed: impl Fn() + 'static) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(top) = top_controller() else {
        return;
    };
    let heading = if ids.len() == 1 {
        tr("Remove “{0}”?").replace("{0}", title)
    } else {
        tr_numbers("Remove {0} Books?", &[ids.len()])
    };
    let alert = UIAlertController::alertControllerWithTitle_message_preferredStyle(
        Some(&NSString::from_str(&heading)),
        Some(&NSString::from_str(&tr(
            "The book file, its progress and bookmarks will be deleted from this iPhone.",
        ))),
        UIAlertControllerStyle::Alert,
        mtm,
    );
    alert.addAction(&alert_action(
        &tr("Cancel"),
        UIAlertActionStyle::Cancel,
        || {},
        mtm,
    ));
    alert.addAction(&alert_action(
        &tr("Remove"),
        UIAlertActionStyle::Destructive,
        move || {
            emit(ShellEvent::RemoveBooks(ids.clone()));
            removed();
        },
        mtm,
    ));
    top.presentViewController_animated_completion(&alert, true, None);
}

fn prompt_name(title: &str, initial: &str, done: impl Fn(String) + 'static) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(top) = top_controller() else {
        return;
    };
    let alert = UIAlertController::alertControllerWithTitle_message_preferredStyle(
        Some(&NSString::from_str(title)),
        None,
        UIAlertControllerStyle::Alert,
        mtm,
    );
    let initial = NSString::from_str(initial);
    let configure = RcBlock::new(move |field: NonNull<objc2_ui_kit::UITextField>| {
        unsafe { field.as_ref() }.setText(Some(&initial));
    });
    alert.addTextFieldWithConfigurationHandler(Some(&configure));
    let weak = Weak::from_retained(&alert);
    alert.addAction(&alert_action(
        &tr("Cancel"),
        UIAlertActionStyle::Cancel,
        || {},
        mtm,
    ));
    alert.addAction(&alert_action(
        &tr("Save"),
        UIAlertActionStyle::Default,
        move || {
            let name = weak
                .load()
                .and_then(|alert| alert.textFields()?.firstObject()?.text())
                .map(|text| text.to_string().trim().to_string())
                .unwrap_or_default();
            if !name.is_empty() {
                done(name);
            }
        },
        mtm,
    ));
    top.presentViewController_animated_completion(&alert, true, None);
}

/// 系统分享面板，分享书的 EPUB 文件。书库里的文件名是哈希值，先按书名拷一份到临时目录再分享。
pub(crate) fn share_books(books: &[Book]) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(top) = top_controller() else {
        return;
    };
    let folder = tempfile::tempdir().ok();
    let items: Vec<Retained<AnyObject>> = books
        .iter()
        .enumerate()
        .map(|(index, book)| {
            if let (Some(folder), Some(file)) = (&folder, &book.file) {
                let name: String = book
                    .title
                    .chars()
                    .map(|c| if matches!(c, '/' | ':') { '-' } else { c })
                    .collect();
                let directory = folder.path().join(index.to_string());
                let copy = directory.join(format!("{name}.epub"));
                if std::fs::create_dir(&directory).is_ok() && std::fs::copy(file, &copy).is_ok() {
                    return Retained::into_super(Retained::into_super(file_url(&copy)));
                }
            }
            let text = if let Some(author) = &book.author {
                localized_fields("{0} — {1}", &[&book.title, author])
            } else {
                book.title.clone()
            };
            Retained::into_super(Retained::into_super(NSString::from_str(&text)))
        })
        .collect();
    if items.is_empty() {
        return;
    }
    let sheet = unsafe {
        UIActivityViewController::initWithActivityItems_applicationActivities(
            UIActivityViewController::alloc(mtm),
            &NSArray::from_retained_slice(&items),
            None,
        )
    };
    let cleanup = std::cell::Cell::new(folder);
    let finished = RcBlock::new(
        move |_: *mut NSString,
              _: objc2::runtime::Bool,
              _: *mut NSArray,
              _: *mut objc2_foundation::NSError| {
            drop(cleanup.take());
        },
    );
    unsafe { sheet.setCompletionWithItemsHandler(RcBlock::as_ptr(&finished)) };
    top.presentViewController_animated_completion(&sheet, true, None);
}

fn file_url(path: &Path) -> Retained<NSURL> {
    NSURL::fileURLWithPath(&NSString::from_str(&path.to_string_lossy()))
}

thread_local! {
    // 解码过的封面，按文件路径记着：滚动时格子反复重建，不能每次都从磁盘读。
    static COVERS: RefCell<HashMap<PathBuf, Retained<UIImage>>> = RefCell::new(HashMap::new());
}

pub(crate) fn cover_image(path: &PathBuf) -> Option<Retained<UIImage>> {
    COVERS.with(|covers| {
        if let Some(image) = covers.borrow().get(path) {
            return Some(image.clone());
        }
        let image = UIImage::imageWithContentsOfFile(&NSString::from_str(&path.to_string_lossy()))?;
        // SAFETY: 新读出的 UIImage 只在这里访问。
        let (orientation, scale, cg) =
            unsafe { (image.imageOrientation(), image.scale(), image.CGImage()) };
        let image = if matches!(
            orientation,
            UIImageOrientation::Up
                | UIImageOrientation::UpMirrored
                | UIImageOrientation::Down
                | UIImageOrientation::DownMirrored
        ) && let Some(trimmed) = cg
            .as_deref()
            .and_then(crate::cover::trim_white_side_padding)
        {
            UIImage::imageWithCGImage_scale_orientation(&trimmed, scale, orientation)
        } else {
            image
        };
        covers.borrow_mut().insert(path.clone(), image.clone());
        Some(image)
    })
}

/// 进度照 Apple 图书：读过一点就至少 1%。
fn progress_text(book: &Book) -> String {
    let percent = (book.progress * 100.0).round() as i64;
    let percent = if book.progress > 0.0 {
        percent.max(1)
    } else {
        0
    };
    tr_numbers("{0}%", &[percent as usize])
}

/// 一格：网格是封面加下面一行，列表是缩略图加书名、作者、进度。格子会被复用，先清空再摆。
/// `selected` 不是 None 时在多选态（新录屏 `f025500.png`）：没选的封面变淡，选了的封面右下角有勾，
/// 网格里封面下面那一行不显示，列表里没有"…"。
fn fill_cell(content: &UIView, book: &Book, shelf: &Shelf, size: CGSize, source: &BookSource) {
    let mtm = source.mtm();
    let selected = match &*source.ivars().mode.borrow() {
        ShelfMode::Select(selection) => Some(selection.contains(&book.id)),
        ShelfMode::Browse | ShelfMode::Arrange => None,
    };
    let cover_alpha = if selected == Some(false) { 0.4 } else { 1.0 };
    let more = book_button(book, shelf, source.user_collection(shelf), mtm);
    match shelf.view {
        LibraryView::Grid => {
            let frame = CGRect::new(
                CGPoint::new(0.0, 0.0),
                CGSize::new(size.width, size.width * COVER_RATIO),
            );
            let cover = cover_view(book, frame, mtm);
            cover.setAlpha(cover_alpha);
            content.addSubview(&cover);
            if selected.is_some() {
                if selected == Some(true) {
                    content.addSubview(&check_badge(cover.frame(), mtm));
                }
                return;
            }
            let caption_y = frame.size.height + 8.0;
            content.addSubview(&caption(book, 0.0, caption_y, mtm));
            more.setFrame(CGRect::new(
                CGPoint::new(size.width - 36.0, caption_y - 4.0),
                CGSize::new(36.0, 32.0),
            ));
        }
        LibraryView::List => {
            let thumb = cover_view(book, CGRect::new(CGPoint::ZERO, LIST_THUMBNAIL), mtm);
            thumb.setAlpha(cover_alpha);
            content.addSubview(&thumb);
            if selected == Some(true) {
                content.addSubview(&check_badge(thumb.frame(), mtm));
            }
            let text_width = size.width - TEXT_X - 44.0;
            let line = |text: &str, color: &UIColor, center: CGFloat| {
                let line = label(text, 15.0, unsafe { UIFontWeightRegular }, color, mtm);
                line.setFrame(CGRect::new(
                    CGPoint::new(TEXT_X, center - 10.0),
                    CGSize::new(text_width, 20.0),
                ));
                content.addSubview(&line);
            };
            line(&book.title, &UIColor::labelColor(), 22.0);
            if let Some(author) = &book.author {
                line(author, &UIColor::secondaryLabelColor(), 37.0);
            }
            content.addSubview(&caption(book, TEXT_X, 45.0, mtm));
            more.setFrame(CGRect::new(
                CGPoint::new(size.width - 36.0, 41.0),
                CGSize::new(36.0, 32.0),
            ));
            add_list_separator(content, size.width, mtm);
        }
    }
    if selected.is_none() {
        if source.reorderable() {
            let grip = UIImageView::initWithImage(
                UIImageView::alloc(mtm),
                symbol("line.3.horizontal", 16.0).as_deref(),
            );
            unsafe { grip.setTintColor(Some(&UIColor::secondaryLabelColor())) };
            grip.setContentMode(UIViewContentMode::Center);
            let more_frame = more.frame();
            grip.setFrame(CGRect::new(
                CGPoint::new(more_frame.origin.x - 42.0, more_frame.origin.y),
                CGSize::new(40.0, more_frame.size.height),
            ));
            content.addSubview(&grip);
        }
        if book.file.is_none() {
            let config = UIButtonConfiguration::plainButtonConfiguration(mtm);
            config.setContentInsets(objc2_ui_kit::NSDirectionalEdgeInsets {
                top: 0.0,
                leading: 0.0,
                bottom: 0.0,
                trailing: 0.0,
            });
            config.setImage(symbol("icloud.and.arrow.down", 15.0).as_deref());
            config.setBaseForegroundColor(Some(&UIColor::secondaryLabelColor()));
            let cloud = UIButton::buttonWithConfiguration_primaryAction(&config, None);
            cloud.setUserInteractionEnabled(false);
            let more_frame = more.frame();
            let inset = if source.reorderable() { 68.0 } else { 26.0 };
            cloud.setFrame(CGRect::new(
                CGPoint::new(more_frame.origin.x - inset, more_frame.origin.y),
                CGSize::new(24.0, more_frame.size.height),
            ));
            if let Some(edition) = &book.store_edition {
                crate::tabs::watch_download_badge(edition, &cloud);
            }
            content.addSubview(&cloud);
        }
        content.addSubview(&more);
    }
}

fn fill_collection_cell(
    content: &UIView,
    collection: &Collection,
    covers: [Option<&Book>; 3],
    layout: LibraryView,
    size: CGSize,
    mtm: MainThreadMarker,
) {
    let art_size = match layout {
        LibraryView::Grid => CGSize::new(size.width, size.width * COVER_RATIO),
        LibraryView::List => LIST_THUMBNAIL,
    };

    let artwork = UIView::initWithFrame(UIView::alloc(mtm), CGRect::new(CGPoint::ZERO, art_size));
    let layers = covers.iter().flatten().count().saturating_sub(1) as CGFloat;
    let front_scale = if layers == 0.0 { 0.94 } else { 0.84 };
    let step_x = art_size.width * 0.075;
    let step_y = art_size.height * 0.065;
    let total_width = art_size.width * front_scale + layers * step_x;
    let base_x = match layout {
        LibraryView::Grid => (art_size.width - total_width) / 2.0,
        LibraryView::List => 0.0,
    };
    for (depth, book) in covers.into_iter().enumerate().rev() {
        let Some(book) = book else { continue };
        let depth = depth as CGFloat;
        let scale = front_scale - depth * 0.06;
        let card_size = CGSize::new(art_size.width * scale, art_size.height * scale);
        let x = base_x + depth * step_x;
        let y = (art_size.height - depth * step_y - card_size.height).max(0.0);
        let card = cover_view(book, CGRect::new(CGPoint::new(x, y), card_size), mtm);
        card.setTag(0);
        artwork.addSubview(&card);
    }
    content.addSubview(&artwork);

    let name = collection_title(collection);
    let count = tr_numbers(
        if collection.count == 1 {
            "{0} book"
        } else {
            "{0} books"
        },
        &[collection.count],
    );
    let more = collection_button(collection, mtm);
    match layout {
        LibraryView::Grid => {
            let caption_y = art_size.height + 8.0;
            let max_width = (size.width - 40.0).max(0.0);
            let title = label(
                &name,
                15.0,
                unsafe { UIFontWeightSemibold },
                &UIColor::labelColor(),
                mtm,
            );
            title.setIsAccessibilityElement(false, mtm);
            let count_suffix = format!(
                " · {}",
                crate::shell::localized_decimal(collection.count as f64, 0, 0)
            );
            let detail = label(
                &count_suffix,
                14.0,
                unsafe { UIFontWeightRegular },
                &UIColor::secondaryLabelColor(),
                mtm,
            );
            detail.setIsAccessibilityElement(false, mtm);
            let detail_width = detail
                .intrinsicContentSize()
                .width
                .ceil()
                .min(max_width * 0.4);
            let title_width = title
                .intrinsicContentSize()
                .width
                .ceil()
                .min((max_width - detail_width).max(0.0));
            title.setFrame(CGRect::new(
                CGPoint::new(0.0, caption_y),
                CGSize::new(title_width, 24.0),
            ));
            detail.setFrame(CGRect::new(
                CGPoint::new(title_width, caption_y),
                CGSize::new(detail_width, 24.0),
            ));
            content.addSubview(&title);
            content.addSubview(&detail);
            more.setFrame(CGRect::new(
                CGPoint::new(size.width - 36.0, caption_y - 4.0),
                CGSize::new(36.0, 32.0),
            ));
        }
        LibraryView::List => {
            let text_width = size.width - TEXT_X - 44.0;
            let line = |text: &str, font_size: CGFloat, color: &UIColor, center: CGFloat| {
                let line = label(text, font_size, unsafe { UIFontWeightRegular }, color, mtm);
                line.setFrame(CGRect::new(
                    CGPoint::new(TEXT_X, center - 10.0),
                    CGSize::new(text_width, 20.0),
                ));
                line.setIsAccessibilityElement(false, mtm);
                content.addSubview(&line);
            };
            line(&name, 15.0, &UIColor::labelColor(), 22.0);
            line(&count, 15.0, &UIColor::secondaryLabelColor(), 37.0);
            let description = collection.description.trim();
            if !description.is_empty() {
                line(description, 13.0, &UIColor::tertiaryLabelColor(), 57.0);
            }
            more.setFrame(CGRect::new(
                CGPoint::new(size.width - 36.0, 41.0),
                CGSize::new(36.0, 32.0),
            ));
            add_list_separator(content, size.width, mtm);
        }
    }

    let opened = collection.clone();
    let button = UIButton::new(mtm);
    button.setFrame(CGRect::new(CGPoint::ZERO, size));
    button.setAccessibilityLabel(Some(&NSString::from_str(&name)), mtm);
    button.setAccessibilityValue(Some(&NSString::from_str(&count)), mtm);
    button.addAction_forControlEvents(
        &action(move || open_collection(&opened), mtm),
        UIControlEvents::PrimaryActionTriggered,
    );
    press_feedback(&button, &artwork);
    content.addSubview(&button);
    content.addSubview(&more);
}

fn collection_menu(collection: &Collection, mtm: MainThreadMarker) -> Retained<UIMenu> {
    let id = collection.id;
    let edit = menu_action(
        &tr("Edit Collection"),
        "pencil",
        move || {
            if let Some(shelf) = library_shelf() {
                edit_collection(shelf, Some(id), Vec::new());
            }
        },
        mtm,
    );
    let delete = menu_action(
        &tr("Delete"),
        "trash",
        move || emit(ShellEvent::RemoveCollection(id)),
        mtm,
    );
    delete.setAttributes(UIMenuElementAttributes::Destructive);
    menu(
        "",
        &[
            Retained::into_super(inline_menu("", &[Retained::into_super(edit)], mtm)),
            Retained::into_super(inline_menu("", &[Retained::into_super(delete)], mtm)),
        ],
        mtm,
    )
}

fn collection_button(collection: &Collection, mtm: MainThreadMarker) -> Retained<UIButton> {
    let configuration = UIButtonConfiguration::plainButtonConfiguration(mtm);
    configuration.setImage(symbol("ellipsis", 15.0).as_deref());
    configuration.setBaseForegroundColor(Some(&UIColor::secondaryLabelColor()));
    let button = UIButton::buttonWithConfiguration_primaryAction(&configuration, None);
    button.setMenu(Some(&collection_menu(collection, mtm)));
    button.setShowsMenuAsPrimaryAction(true);
    button
}

fn add_list_separator(content: &UIView, width: CGFloat, mtm: MainThreadMarker) {
    let separator = UIView::initWithFrame(
        UIView::alloc(mtm),
        CGRect::new(CGPoint::new(0.0, SEPARATOR_Y), CGSize::new(width, 0.5)),
    );
    separator.setBackgroundColor(Some(&UIColor::separatorColor()));
    content.addSubview(&separator);
}

fn cell_cover(view: &UICollectionView, index_path: &NSIndexPath) -> Option<Retained<UIView>> {
    view.cellForItemAtIndexPath(index_path)?
        .contentView()
        .viewWithTag(COVER)
}

/// 长按出菜单时只托起封面本身（按封面的圆角），不连带下面的进度和"…"。
fn cover_preview(
    view: &UICollectionView,
    index_path: &NSIndexPath,
) -> Option<Retained<UITargetedPreview>> {
    let mtm = view.mtm();
    let cover = cell_cover(view, index_path)?;
    let container = cover.superview()?;
    let image = cover.downcast::<UIImageView>().ok()?;
    let bounds = image.bounds();
    // 直接托起封面视图时，图层阴影会被拍成一块灰底露在封面右下方；用不带阴影的同图替身。
    let stand_in = UIImageView::initWithImage(UIImageView::alloc(mtm), image.image().as_deref());
    stand_in.setFrame(bounds);
    stand_in.setContentMode(image.contentMode());
    let outline = UIBezierPath::bezierPathWithRoundedRect_cornerRadius(
        bounds,
        (bounds.size.width * 0.01).clamp(1.0, 2.5),
    );
    let parameters = UIPreviewParameters::new(mtm);
    parameters.setVisiblePath(Some(&outline));
    parameters.setShadowPath(Some(&outline));
    parameters.setBackgroundColor(Some(&UIColor::clearColor()));
    let target = UIPreviewTarget::initWithContainer_center(
        UIPreviewTarget::alloc(mtm),
        &container,
        image.center(),
    );
    Some(UITargetedPreview::initWithView_parameters_target(
        UITargetedPreview::alloc(mtm),
        &stand_in,
        &parameters,
        &target,
    ))
}

/// 选中的勾：黑底白勾的小圆，贴在封面 `cover` 的右下角里面。
fn check_badge(cover: CGRect, mtm: MainThreadMarker) -> Retained<UIView> {
    let size = if cover.size.width > 100.0 { 22.0 } else { 18.0 };
    let inset = if cover.size.width > 100.0 { 9.0 } else { 4.0 };
    let badge = UIImageView::initWithImage(
        UIImageView::alloc(mtm),
        symbol("checkmark.circle.fill", size).as_deref(),
    );
    // SAFETY: 系统颜色。
    unsafe { badge.setTintColor(Some(&UIColor::blackColor())) };
    badge.setBackgroundColor(Some(&UIColor::whiteColor()));
    badge.setFrame(CGRect::new(
        CGPoint::new(
            cover.origin.x + cover.size.width - size - inset,
            cover.origin.y + cover.size.height - size - inset,
        ),
        CGSize::new(size, size),
    ));
    badge.setContentMode(UIViewContentMode::ScaleAspectFit);
    badge.layer().setCornerRadius(size / 2.0);
    badge.layer().setMasksToBounds(true);
    Retained::into_super(badge)
}

/// 封面按原比例放进 `frame`，底边和左边贴齐；没有封面时画一张写着书名和作者的封面。
pub(crate) fn cover_view(book: &Book, frame: CGRect, mtm: MainThreadMarker) -> Retained<UIView> {
    let (image, size) = sized_cover(book, frame.size, mtm);
    let view = UIImageView::initWithImage(UIImageView::alloc(mtm), Some(&image));
    view.setFrame(CGRect::new(
        CGPoint::new(
            frame.origin.x,
            frame.origin.y + frame.size.height - size.height,
        ),
        size,
    ));
    view.setTag(COVER);
    shade_cover(&view, CGRect::new(CGPoint::new(0.0, 0.0), size));
    Retained::into_super(view)
}

pub(crate) fn sized_cover(
    book: &Book,
    bounds: CGSize,
    mtm: MainThreadMarker,
) -> (Retained<UIImage>, CGSize) {
    let art = book.cover.as_ref().and_then(cover_image);
    let size = match &art {
        Some(art) => {
            // SAFETY: 刚从文件读出的图片，尺寸随时可读。
            let natural = unsafe { art.size() };
            let scale = (bounds.width / natural.width).min(bounds.height / natural.height);
            CGSize::new(natural.width * scale, natural.height * scale)
        }
        None => bounds,
    };
    let key = (
        book.cover
            .clone()
            .unwrap_or_else(|| PathBuf::from(&book.id)),
        (size.width * 100.0) as i64,
        (size.height * 100.0) as i64,
    );
    let image = FINISHED.with(|finished| {
        if let Some(image) = finished.borrow().get(&key) {
            return image.clone();
        }
        let art = art.unwrap_or_else(|| generated_art(book, size, mtm));
        let image = finished_cover(&art, size);
        finished.borrow_mut().insert(key, image.clone());
        image
    });
    (image, size)
}

thread_local! {
    // 做好的封面按（来源、尺寸）记着：同一本书在网格、列表、主页上尺寸不同，各画一次。
    static FINISHED: RefCell<HashMap<(PathBuf, i64, i64), Retained<UIImage>>> =
        RefCell::new(HashMap::new());
}

// 书脊量自新录屏 5.0 秒 176pt 宽的封面（深、浅两本一起解出黑白两层），80.0 秒商品页 180pt 宽的封面上
// 位置相同，31.0 秒列表里 51pt 宽的缩略图按宽度等比缩小。每项是（离左缘的 pt，白为正、黑为负的不透明度）。
// 录屏是 PQ HDR，强度按页面白和标签黑换算，只准到大致。
const SPINE: [(CGFloat, CGFloat); 12] = [
    (0.0, -0.22),
    (1.3, -0.16),
    (1.8, 0.1),
    (2.3, 0.5),
    (3.0, 0.2),
    (5.3, 0.08),
    (6.2, -0.06),
    (7.0, -0.12),
    (8.2, 0.0),
    (9.5, 0.25),
    (10.6, 0.08),
    (12.0, 0.0),
];
const SPINE_COVER_WIDTH: CGFloat = 176.0;

/// 照 Apple 图书把封面画好：`art` 按 `size`（已经是它的比例）缩到设备像素，高质量插值，
/// 圆角、左边的书脊、一圈细边都画进图里。阴影不在图里，由 `shade_cover` 加在视图上。
pub(crate) fn finished_cover(art: &UIImage, size: CGSize) -> Retained<UIImage> {
    let bounds = CGRect::new(CGPoint::new(0.0, 0.0), size);
    let radius = (size.width * 0.01).clamp(1.0, 2.5);
    let spine = (size.width / SPINE_COVER_WIDTH).min(1.0);
    let format = UIGraphicsImageRendererFormat::preferredFormat();
    let scale = format.scale();
    let renderer = UIGraphicsImageRenderer::initWithSize_format(
        UIGraphicsImageRenderer::alloc(),
        size,
        &format,
    );
    let art = art.retain();
    let draw = RcBlock::new(move |context: NonNull<UIGraphicsImageRendererContext>| {
        // SAFETY: UIKit 只在这次同步绘制里交出这个上下文。
        let context = unsafe { context.as_ref() }.CGContext();
        CGContext::set_interpolation_quality(Some(&context), CGInterpolationQuality::High);
        UIBezierPath::bezierPathWithRoundedRect_cornerRadius(bounds, radius).addClip();
        art.drawInRect(bounds);
        let width = SPINE[SPINE.len() - 1].0 * spine;
        let columns = (width * scale).ceil() as usize;
        for column in 0..columns {
            let x = (column as CGFloat + 0.5) / scale / spine;
            let next = SPINE
                .iter()
                .position(|&(at, _)| at > x)
                .unwrap_or(SPINE.len() - 1);
            let ((x0, a0), (x1, a1)) = (SPINE[next.saturating_sub(1)], SPINE[next]);
            let t = if x1 > x0 {
                ((x - x0) / (x1 - x0)).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let alpha = a0 + (a1 - a0) * t;
            let white = if alpha > 0.0 { 1.0 } else { 0.0 };
            UIColor::colorWithWhite_alpha(white, alpha.abs()).setFill();
            UIBezierPath::bezierPathWithRect(CGRect::new(
                CGPoint::new(column as CGFloat / scale, 0.0),
                CGSize::new(1.0 / scale, size.height),
            ))
            .fill();
        }
        // 白封面放在白底上也要看得出边。
        let hairline = 1.0 / scale;
        let edge = UIBezierPath::bezierPathWithRoundedRect_cornerRadius(
            CGRect::new(
                CGPoint::new(hairline / 2.0, hairline / 2.0),
                CGSize::new(size.width - hairline, size.height - hairline),
            ),
            radius,
        );
        edge.setLineWidth(hairline);
        UIColor::colorWithWhite_alpha(0.0, 0.12).setStroke();
        edge.stroke();
    });
    // SAFETY: 绘制块只在这次调用里同步执行。
    unsafe { renderer.imageWithActions(RcBlock::as_ptr(&draw)) }
}

/// 封面底下的阴影，`cover` 是封面在 `view` 里的位置。量自新录屏 5.0 秒 176pt 宽的封面：底边下最深，
/// 往下约 20pt、往右约 12pt 淡完；小封面按宽度缩小，免得阴影比封面还大。
pub(crate) fn shade_cover(view: &UIView, cover: CGRect) {
    let radius = (cover.size.width * 0.01).clamp(1.0, 2.5);
    let scale = (cover.size.width / SPINE_COVER_WIDTH).min(1.0);
    let layer = view.layer();
    layer.setShadowPath(Some(
        &UIBezierPath::bezierPathWithRoundedRect_cornerRadius(cover, radius).CGPath(),
    ));
    layer.setShadowOpacity(0.3);
    layer.setShadowRadius((10.0 * scale).max(2.0));
    layer.setShadowOffset(CGSize::new(0.0, 9.0 * scale));
}

// 按下封面：量自新录屏 77.8–78.0 秒点书店封面，约 150ms 缩到 0.95，松手弹回后才开始放大过渡。
const PRESSED_SCALE: CGFloat = 0.95;

/// 按下时封面缩小，松手弹回。用系统弹簧，跟着 120Hz 的显示链走。
pub(crate) fn press_cover(cover: &UIView, pressed: bool) {
    let scale = if pressed { PRESSED_SCALE } else { 1.0 };
    let target = cover.retain();
    let animations = RcBlock::new(move || {
        target.setTransform(CGAffineTransform {
            a: scale,
            b: 0.0,
            c: 0.0,
            d: scale,
            tx: 0.0,
            ty: 0.0,
        });
    });
    let (duration, bounce) = if pressed { (0.2, 0.0) } else { (0.4, 0.25) };
    UIView::animateWithSpringDuration_bounce_initialSpringVelocity_delay_options_animations_completion(
        duration,
        bounce,
        0.0,
        0.0,
        UIViewAnimationOptions::AllowUserInteraction | UIViewAnimationOptions::BeginFromCurrentState,
        &animations,
        None,
        cover.mtm(),
    );
}

/// 给点得开的控件接上 `press_cover`：按下、拖回控件里缩小，抬手、拖出、取消时弹回。
pub(crate) fn press_feedback(control: &UIControl, cover: &UIView) {
    let mtm = control.mtm();
    for (events, pressed) in [
        (
            UIControlEvents::TouchDown | UIControlEvents::TouchDragEnter,
            true,
        ),
        (
            UIControlEvents::TouchUpInside
                | UIControlEvents::TouchUpOutside
                | UIControlEvents::TouchDragExit
                | UIControlEvents::TouchCancel,
            false,
        ),
    ] {
        let cover = Weak::from(cover);
        control.addAction_forControlEvents(
            &action(
                move || {
                    if let Some(cover) = cover.load() {
                        press_cover(&cover, pressed);
                    }
                },
                mtm,
            ),
            events,
        );
    }
}

/// 没有封面的书：按书名挑一种沉稳的底色，衬线书名在上、作者在下，像 Apple 图书给无封面 EPUB 画的那样。
fn generated_art(book: &Book, size: CGSize, mtm: MainThreadMarker) -> Retained<UIImage> {
    const PALETTE: [(CGFloat, CGFloat, CGFloat); 6] = [
        (0.30, 0.37, 0.47),
        (0.52, 0.33, 0.29),
        (0.29, 0.43, 0.37),
        (0.43, 0.36, 0.52),
        (0.58, 0.46, 0.27),
        (0.25, 0.29, 0.34),
    ];
    let hash = book.title.bytes().fold(0usize, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(byte as usize)
    });
    let (red, green, blue) = PALETTE[hash % PALETTE.len()];
    let margin = size.width * 0.1;
    let title = UILabel::new(mtm);
    title.setText(Some(&NSString::from_str(&book.title)));
    let (title_font, author_font) = unsafe {
        (
            serif_font((size.width * 0.12).max(5.0), UIFontWeightSemibold),
            serif_font((size.width * 0.075).max(4.0), UIFontWeightRegular),
        )
    };
    // SAFETY: 刚建的标签，字体和颜色都是现成对象。
    unsafe {
        title.setFont(Some(&title_font));
        title.setTextColor(Some(&UIColor::whiteColor()));
    }
    title.setTextAlignment(NSTextAlignment::Center);
    title.setNumberOfLines(4);
    title.setAdjustsFontSizeToFitWidth(true);
    let author = UILabel::new(mtm);
    author.setText(book.author.as_deref().map(NSString::from_str).as_deref());
    // SAFETY: 同上。
    unsafe {
        author.setFont(Some(&author_font));
        author.setTextColor(Some(&UIColor::colorWithWhite_alpha(1.0, 0.8)));
    }
    author.setTextAlignment(NSTextAlignment::Center);
    author.setNumberOfLines(2);
    let renderer = UIGraphicsImageRenderer::initWithSize(UIGraphicsImageRenderer::alloc(), size);
    let draw = RcBlock::new(move |_: NonNull<UIGraphicsImageRendererContext>| {
        UIColor::colorWithRed_green_blue_alpha(red, green, blue, 1.0).setFill();
        UIBezierPath::bezierPathWithRect(CGRect::new(CGPoint::new(0.0, 0.0), size)).fill();
        title.drawTextInRect(CGRect::new(
            CGPoint::new(margin, size.height * 0.12),
            CGSize::new(size.width - margin * 2.0, size.height * 0.45),
        ));
        author.drawTextInRect(CGRect::new(
            CGPoint::new(margin, size.height * 0.72),
            CGSize::new(size.width - margin * 2.0, size.height * 0.16),
        ));
    });
    // SAFETY: 绘制块只在这次调用里同步执行。
    unsafe { renderer.imageWithActions(RcBlock::as_ptr(&draw)) }
}

/// 进度那一项，左上角在 (`x`, `y`)：没打开过的书是蓝色 NEW 胶囊，其余是灰色百分比。
fn caption(book: &Book, x: CGFloat, y: CGFloat, mtm: MainThreadMarker) -> Retained<UIView> {
    if book.last_opened_at.is_none() {
        let badge = label(
            &tr("NEW"),
            12.0,
            unsafe { UIFontWeightSemibold },
            &UIColor::whiteColor(),
            mtm,
        );
        badge.setTextAlignment(NSTextAlignment::Center);
        badge.setBackgroundColor(Some(&UIColor::systemBlueColor()));
        let width = (badge.intrinsicContentSize().width.ceil() + 12.0).max(38.0);
        badge.setFrame(CGRect::new(
            CGPoint::new(x, y + 2.0),
            CGSize::new(width, 20.0),
        ));
        badge.layer().setCornerRadius(10.0);
        badge.layer().setMasksToBounds(true);
        return Retained::into_super(badge);
    }
    let text = label(
        &progress_text(book),
        15.0,
        unsafe { UIFontWeightRegular },
        &UIColor::secondaryLabelColor(),
        mtm,
    );
    text.setFrame(CGRect::new(CGPoint::new(x, y), CGSize::new(80.0, 24.0)));
    Retained::into_super(text)
}

/// 每本书的"…"。
fn book_button(
    book: &Book,
    shelf: &Shelf,
    collection: Option<&Collection>,
    mtm: MainThreadMarker,
) -> Retained<UIButton> {
    let configuration = UIButtonConfiguration::plainButtonConfiguration(mtm);
    configuration.setImage(symbol("ellipsis", 15.0).as_deref());
    configuration.setBaseForegroundColor(Some(&UIColor::secondaryLabelColor()));
    let button = UIButton::buttonWithConfiguration_primaryAction(&configuration, None);
    button.setMenu(Some(&book_menu(book, shelf, collection, false, mtm)));
    button.setShowsMenuAsPrimaryAction(true);
    button
}
