//! Collections 面板（O1–O7）：书库右上 ≡ 钮弹出的分类列表。系统分类一张卡片，用户分类和 New Collection… 一张。
//! 点一个分类关掉面板，在书库的导航里推入那个分类的书目页（I38）。Edit 态里删用户分类、藏系统分类，
//! 藏起来的系统分类在编辑态里带绿色加号，可以加回来（I39）。

mod editor;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub(crate) use editor::{edit_collection, edit_collection_after_save, finish_save};
use lectio_core::library::{Collection, CollectionKind};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{
    ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSDictionary, NSIndexPath, NSInteger, NSString};
use objc2_ui_kit::{
    NSFontAttributeName, NSIndexPathUIKitAdditions, UIBarButtonItem, UIBarButtonItemStyle,
    UIBarButtonSystemItem, UIColor, UIFontWeightBold, UIListContentConfiguration,
    UINavigationController, UIScrollViewDelegate, UITableView, UITableViewCell,
    UITableViewCellAccessoryType, UITableViewCellEditingStyle, UITableViewDataSource,
    UITableViewDelegate, UITableViewStyle, UIViewController,
};

use crate::localization::tr;
use crate::native::{action, serif_font, symbol};
use crate::shell::{Shelf, ShellEvent, localized_decimal};
use crate::tabs::{emit, open_collection};

/// 面板标题：居中的衬线粗体（新录屏 `crops/collections.png`）。
const TITLE: f64 = 19.0;
const CELL: &str = "collection";

pub(crate) fn collection_title(collection: &Collection) -> String {
    let key = match collection.kind {
        CollectionKind::WantToRead => "Want to Read",
        CollectionKind::Finished => "Finished",
        CollectionKind::Books => "Books",
        CollectionKind::Downloaded => "Downloaded",
        CollectionKind::User => return collection.name.clone(),
    };
    tr(key)
}

pub struct CollectionsSheet {
    pub navigation: Retained<UINavigationController>,
    table: Retained<UITableView>,
    source: Retained<CollectionsSource>,
}

pub struct SheetState {
    shelf: RefCell<Rc<Shelf>>,
    editing: Cell<bool>,
    controller: Retained<UIViewController>,
    edit: Retained<UIBarButtonItem>,
    close: Retained<UIBarButtonItem>,
    done: Retained<UIBarButtonItem>,
}

enum Row {
    Collection(Collection),
    New,
}

impl CollectionsSheet {
    pub fn new(shelf: Rc<Shelf>, mtm: MainThreadMarker) -> CollectionsSheet {
        let controller = UIViewController::new(mtm);
        controller.setTitle(Some(&NSString::from_str(&tr("Collections"))));
        let edit = UIBarButtonItem::initWithTitle_menu(
            UIBarButtonItem::alloc(mtm),
            Some(&NSString::from_str(&tr("Edit"))),
            None,
        );
        let close = UIBarButtonItem::initWithBarButtonSystemItem_menu(
            UIBarButtonItem::alloc(mtm),
            UIBarButtonSystemItem::Close,
            None,
        );
        // 编辑态右上只剩一个深色实心 ✓（新录屏 `crops/collections_edit.png`）。
        let done = UIBarButtonItem::initWithBarButtonSystemItem_menu(
            UIBarButtonItem::alloc(mtm),
            UIBarButtonSystemItem::Done,
            None,
        );
        done.setStyle(UIBarButtonItemStyle::Prominent);
        done.setTintColor(Some(&UIColor::labelColor()));
        let source = CollectionsSource::alloc(mtm).set_ivars(SheetState {
            shelf: RefCell::new(shelf),
            editing: Cell::new(false),
            controller: controller.clone(),
            edit,
            close,
            done,
        });
        let source: Retained<CollectionsSource> = unsafe { msg_send![super(source), init] };
        let on_source = |f: fn(&CollectionsSource)| {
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
        let state = source.ivars();
        state
            .edit
            .setPrimaryAction(Some(&on_source(|source| source.set_editing(true))));
        state
            .done
            .setPrimaryAction(Some(&on_source(|source| source.set_editing(false))));
        state.close.setPrimaryAction(Some(&on_source(|source| {
            source
                .ivars()
                .controller
                .dismissViewControllerAnimated_completion(true, None)
        })));
        source.set_editing(false);

        let table = UITableView::initWithFrame_style(
            UITableView::alloc(mtm),
            CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(440.0, 956.0)),
            UITableViewStyle::InsetGrouped,
        );
        // SAFETY: 数据源和代理由 CollectionsSheet 持有，活得比列表长。
        unsafe {
            table.setDataSource(Some(ProtocolObject::from_ref(&*source)));
            table.setDelegate(Some(ProtocolObject::from_ref(&*source)));
            table.registerClass_forCellReuseIdentifier(
                Some(UITableViewCell::class()),
                &NSString::from_str(CELL),
            );
        }
        controller.setView(Some(&table));

        let navigation = UINavigationController::initWithRootViewController(
            UINavigationController::alloc(mtm),
            &controller,
        );
        let font = serif_font(TITLE, unsafe { UIFontWeightBold });
        // SAFETY: 字体属性的值是 UIFont。
        unsafe {
            let values: [&AnyObject; 1] = [&font];
            navigation
                .navigationBar()
                .setTitleTextAttributes(Some(&NSDictionary::from_slices(
                    &[NSFontAttributeName],
                    &values,
                )));
        }
        CollectionsSheet {
            navigation,
            table,
            source,
        }
    }

    pub fn show(&self, shelf: Rc<Shelf>) {
        *self.source.ivars().shelf.borrow_mut() = shelf;
        self.table.reloadData();
    }
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LectioCollectionsSource"]
    #[ivars = SheetState]
    pub struct CollectionsSource;

    unsafe impl NSObjectProtocol for CollectionsSource {}

    unsafe impl UITableViewDataSource for CollectionsSource {
        #[unsafe(method(numberOfSectionsInTableView:))]
        fn sections(&self, _table: &UITableView) -> NSInteger {
            2
        }

        #[unsafe(method(tableView:numberOfRowsInSection:))]
        fn rows_in(&self, _table: &UITableView, section: NSInteger) -> NSInteger {
            self.rows(section).len() as NSInteger
        }

        #[unsafe(method_id(tableView:cellForRowAtIndexPath:))]
        fn cell(&self, table: &UITableView, index_path: &NSIndexPath) -> Retained<UITableViewCell> {
            let cell = table.dequeueReusableCellWithIdentifier_forIndexPath(
                &NSString::from_str(CELL),
                index_path,
            );
            let editing = self.ivars().editing.get();
            let configuration = UIListContentConfiguration::valueCellConfiguration(self.mtm());
            cell.setShowsReorderControl(false);
            match self.row(index_path) {
                Some(Row::Collection(collection)) => {
                    let (image, tint) = match collection.kind {
                        CollectionKind::WantToRead => ("arrow.right.circle", UIColor::labelColor()),
                        CollectionKind::Finished => ("checkmark.circle", UIColor::labelColor()),
                        CollectionKind::Books => ("book", UIColor::labelColor()),
                        CollectionKind::Downloaded => {
                            ("icloud.and.arrow.down", UIColor::labelColor())
                        }
                        CollectionKind::User => ("text.alignleft", UIColor::tertiaryLabelColor()),
                    };
                    cell.setShowsReorderControl(collection.kind == CollectionKind::User);
                    configuration.setImage(symbol(image, 0.0).as_deref());
                    configuration.imageProperties().setTintColor(Some(&tint));
                    configuration
                        .setText(Some(&NSString::from_str(&collection_title(&collection))));
                    if collection.hidden {
                        configuration
                            .textProperties()
                            .setColor(&UIColor::secondaryLabelColor());
                    }
                    if collection.count > 0 {
                        configuration.setSecondaryText(Some(&NSString::from_str(
                            &localized_decimal(collection.count as f64, 0, 0),
                        )));
                    }
                    cell.setAccessoryType(UITableViewCellAccessoryType::DisclosureIndicator);
                }
                Some(Row::New) => {
                    configuration.setImage(symbol("plus", 0.0).as_deref());
                    configuration
                        .imageProperties()
                        .setTintColor(Some(&UIColor::tertiaryLabelColor()));
                    configuration.setText(Some(&NSString::from_str(&tr("New Collection…"))));
                    // 编辑态里 New Collection… 变灰（O6）。
                    if editing {
                        configuration
                            .textProperties()
                            .setColor(&UIColor::tertiaryLabelColor());
                    }
                    cell.setAccessoryType(UITableViewCellAccessoryType::None);
                }
                None => {}
            }
            cell.setContentConfiguration(Some(ProtocolObject::from_ref(&*configuration)));
            cell
        }

        #[unsafe(method(tableView:canMoveRowAtIndexPath:))]
        fn can_move(&self, _table: &UITableView, index: &NSIndexPath) -> bool {
            index.section() == 1 && matches!(self.row(index), Some(Row::Collection(_)))
        }

        #[unsafe(method(tableView:moveRowAtIndexPath:toIndexPath:))]
        fn moved(&self, _table: &UITableView, from: &NSIndexPath, to: &NSIndexPath) {
            let mut ids: Vec<_> = self
                .ivars()
                .shelf
                .borrow()
                .collections
                .iter()
                .filter(|collection| collection.kind == CollectionKind::User)
                .map(|collection| collection.id)
                .collect();
            let (from, to) = (from.row() as usize, to.row() as usize);
            if from < ids.len() && to < ids.len() {
                let id = ids.remove(from);
                ids.insert(to, id);
                emit(ShellEvent::ReorderCollections(ids));
            }
        }

        #[unsafe(method(tableView:commitEditingStyle:forRowAtIndexPath:))]
        fn commit(
            &self,
            _table: &UITableView,
            style: UITableViewCellEditingStyle,
            index_path: &NSIndexPath,
        ) {
            let Some(Row::Collection(collection)) = self.row(index_path) else {
                return;
            };
            if style == UITableViewCellEditingStyle::Insert {
                emit(ShellEvent::ShowCollection(collection.id));
            } else {
                emit(ShellEvent::RemoveCollection(collection.id));
            }
        }
    }

    unsafe impl UIScrollViewDelegate for CollectionsSource {}

    unsafe impl UITableViewDelegate for CollectionsSource {
        #[unsafe(method_id(tableView:targetIndexPathForMoveFromRowAtIndexPath:toProposedIndexPath:))]
        fn reorder_target(
            &self,
            _table: &UITableView,
            from: &NSIndexPath,
            to: &NSIndexPath,
        ) -> Retained<NSIndexPath> {
            if to.section() == 1 && matches!(self.row(to), Some(Row::Collection(_))) {
                to.retain()
            } else {
                from.retain()
            }
        }

        #[unsafe(method(tableView:editingStyleForRowAtIndexPath:))]
        fn editing_style(
            &self,
            _table: &UITableView,
            index_path: &NSIndexPath,
        ) -> UITableViewCellEditingStyle {
            match self.row(index_path) {
                Some(Row::Collection(collection)) if collection.hidden => {
                    UITableViewCellEditingStyle::Insert
                }
                Some(Row::Collection(_)) => UITableViewCellEditingStyle::Delete,
                _ => UITableViewCellEditingStyle::None,
            }
        }

        /// 系统分类删了只是藏起来，钮上就写 Hide。
        #[unsafe(method_id(tableView:titleForDeleteConfirmationButtonForRowAtIndexPath:))]
        fn delete_title(
            &self,
            _table: &UITableView,
            index_path: &NSIndexPath,
        ) -> Option<Retained<NSString>> {
            let title = match self.row(index_path) {
                Some(Row::Collection(collection)) if collection.kind != CollectionKind::User => {
                    "Hide"
                }
                _ => "Delete",
            };
            Some(NSString::from_str(&tr(title)))
        }

        #[unsafe(method(tableView:didSelectRowAtIndexPath:))]
        fn select(&self, table: &UITableView, index_path: &NSIndexPath) {
            table.deselectRowAtIndexPath_animated(index_path, true);
            match self.row(index_path) {
                Some(Row::Collection(collection)) => {
                    let controller = self.ivars().controller.clone();
                    controller.dismissViewControllerAnimated_completion(true, None);
                    open_collection(&collection);
                }
                Some(Row::New) => {
                    let shelf = self.ivars().shelf.borrow().clone();
                    edit_collection(shelf, None, Vec::new());
                }
                None => {}
            }
        }
    }
);

impl CollectionsSource {
    /// 第 0 节是系统分类，第 1 节是用户分类加 New Collection…。藏起来的系统分类只在编辑态列出。
    fn rows(&self, section: NSInteger) -> Vec<Row> {
        let editing = self.ivars().editing.get();
        let shelf = self.ivars().shelf.borrow();
        let mut rows: Vec<Row> = shelf
            .collections
            .iter()
            .filter(|collection| (section == 1) == (collection.kind == CollectionKind::User))
            .filter(|collection| editing || !collection.hidden)
            .cloned()
            .map(Row::Collection)
            .collect();
        if section == 1 {
            rows.push(Row::New);
        }
        rows
    }

    fn row(&self, index_path: &NSIndexPath) -> Option<Row> {
        self.rows(index_path.section())
            .into_iter()
            .nth(index_path.row() as usize)
    }

    /// 进出编辑态（O6）：右上换成 ✓ 或换回 Edit、✕。
    fn set_editing(&self, on: bool) {
        let state = self.ivars();
        state.editing.set(on);
        let items = if on {
            vec![state.done.clone()]
        } else {
            // 右边的钮从右往左排。
            vec![state.close.clone(), state.edit.clone()]
        };
        state
            .controller
            .navigationItem()
            .setRightBarButtonItems_animated(Some(&NSArray::from_retained_slice(&items)), true);
        let Some(table) = state
            .controller
            .view()
            .and_then(|view| view.downcast::<UITableView>().ok())
        else {
            return;
        };
        table.setEditing_animated(on, true);
        table.reloadData();
    }
}
