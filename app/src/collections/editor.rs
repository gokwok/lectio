use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;

use lectio_core::library::{Book, CollectionKind};
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{
    ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel,
};
use objc2_core_foundation::{CGRect, CGSize};
use objc2_foundation::{NSDictionary, NSIndexPath, NSIndexSet, NSInteger, NSString};
use objc2_ui_kit::{
    NSFontAttributeName, NSIndexPathUIKitAdditions, NSObjectUIAccessibility,
    UIAccessibilityTraitButton, UIAccessibilityTraitSelected, UIAccessibilityTraitStaticText,
    UIAlertAction, UIAlertActionStyle, UIAlertController, UIAlertControllerStyle, UIBarButtonItem,
    UIBarButtonItemStyle, UIColor, UIContentSizeCategoryAdjusting, UIControlEvents, UIFont,
    UIFontTextStyleBody, UIFontTextStyleCaption1, UIFontWeightBold, UILabel,
    UIListContentConfiguration, UIModalPresentationStyle, UINavigationController, UIReturnKeyType,
    UIScrollViewDelegate, UIScrollViewKeyboardDismissMode, UISearchBar, UISearchBarStyle,
    UITableView, UITableViewAutomaticDimension, UITableViewCell, UITableViewCellAccessoryType,
    UITableViewCellSelectionStyle, UITableViewCellStyle, UITableViewDataSource,
    UITableViewDelegate, UITableViewRowAnimation, UITableViewStyle, UITextField,
    UITextFieldViewMode, UIView, UIViewController,
};

use crate::localization::tr;
use crate::native::{action, field_text, serif_font, set_text_input_trait, symbol};
use crate::shelf::sized_cover;
use crate::shell::{Shelf, ShellEvent, localized_decimal, localized_fields};
use crate::store::{activate, vertical};
use crate::tabs::{emit, top_controller};

const TITLE: f64 = 19.0;
const BOOK_CELL: &str = "collection-editor-book";
const METADATA_SECTION: NSInteger = 0;
const SEARCH_SECTION: NSInteger = 1;
const BOOK_SECTION: NSInteger = 2;

struct SearchResults {
    books: Vec<usize>,
    filtered: bool,
}

impl SearchResults {
    fn has_bulk_action(&self) -> bool {
        self.filtered && self.books.len() > 1
    }
}

struct EditorState {
    shelf: Rc<Shelf>,
    collection: Option<i64>,
    original: HashSet<String>,
    selected: RefCell<HashSet<String>>,
    results: RefCell<SearchResults>,
    name: Retained<UITextField>,
    description: Retained<UITextField>,
    search: Retained<UITextField>,
    fields: [Retained<UITableViewCell>; 2],
    search_cell: Retained<UITableViewCell>,
    books_header: Retained<UIView>,
    count_label: Retained<UILabel>,
    table: Retained<UITableView>,
    save: Retained<UIBarButtonItem>,
    saving: Cell<bool>,
    saved: Box<dyn Fn()>,
}

pub(crate) fn edit_collection(shelf: Rc<Shelf>, collection: Option<i64>, selected: Vec<String>) {
    edit_collection_after_save(shelf, collection, selected, || {});
}

pub(crate) fn edit_collection_after_save(
    shelf: Rc<Shelf>,
    collection: Option<i64>,
    selected: Vec<String>,
    saved: impl Fn() + 'static,
) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(presenter) = top_controller() else {
        return;
    };
    let existing = collection.and_then(|id| {
        shelf
            .collections
            .iter()
            .find(|item| item.id == id && item.kind == CollectionKind::User)
    });
    if collection.is_some() && existing.is_none() {
        return;
    }

    let original: HashSet<_> = shelf
        .user_memberships
        .iter()
        .filter(|(_, ids)| collection.is_some_and(|id| ids.contains(&id)))
        .map(|(book, _)| book.clone())
        .collect();
    let preselected: HashSet<_> = selected.into_iter().collect();
    let mut selected = original.clone();
    selected.extend(
        shelf
            .books
            .iter()
            .filter(|book| preselected.contains(&book.id))
            .map(|book| book.id.clone()),
    );
    let results = RefCell::new(SearchResults {
        books: (0..shelf.books.len()).collect(),
        filtered: false,
    });
    let (name_cell, name) = field(
        "Name",
        "Required",
        existing.map_or("", |item| item.name.as_str()),
        mtm,
    );
    let (description_cell, description) = field(
        "Description",
        "Optional",
        existing.map_or("", |item| item.description.as_str()),
        mtm,
    );
    unsafe {
        set_text_input_trait(&name, sel!(setReturnKeyType:), UIReturnKeyType::Next.0);
        set_text_input_trait(
            &description,
            sel!(setReturnKeyType:),
            UIReturnKeyType::Done.0,
        );
    }
    let search_bar = UISearchBar::new(mtm);
    let search_title = NSString::from_str(&tr("Search by title or author"));
    search_bar.setPlaceholder(Some(&search_title));
    search_bar.setSearchBarStyle(UISearchBarStyle::Minimal);
    let search = Retained::into_super(search_bar.searchTextField());
    search.setAccessibilityLabel(Some(&search_title), mtm);
    let search_cell = input_cell(&search_bar, 4.0, mtm);

    let save = UIBarButtonItem::initWithTitle_menu(
        UIBarButtonItem::alloc(mtm),
        Some(&NSString::from_str(&tr("Save"))),
        None,
    );
    save.setStyle(UIBarButtonItemStyle::Prominent);
    save.setTintColor(Some(&UIColor::labelColor()));
    let table = UITableView::initWithFrame_style(
        UITableView::alloc(mtm),
        CGRect::ZERO,
        UITableViewStyle::InsetGrouped,
    );
    unsafe { table.setTintColor(Some(&UIColor::labelColor())) };
    table.setKeyboardDismissMode(UIScrollViewKeyboardDismissMode::OnDrag);
    table.setRowHeight(unsafe { UITableViewAutomaticDimension });
    table.setEstimatedRowHeight(52.0);

    let books_header = UIView::new(mtm);
    let count_label = UILabel::new(mtm);
    unsafe {
        count_label.setFont(Some(&UIFont::preferredFontForTextStyle(
            UIFontTextStyleCaption1,
        )));
        count_label.setTextColor(Some(&UIColor::secondaryLabelColor()));
    }
    count_label.setAdjustsFontForContentSizeCategory(true);
    count_label.setTranslatesAutoresizingMaskIntoConstraints(false);
    books_header.addSubview(&count_label);
    activate(
        &[
            count_label
                .leadingAnchor()
                .constraintEqualToAnchor_constant(&books_header.leadingAnchor(), 20.0),
            count_label
                .trailingAnchor()
                .constraintEqualToAnchor_constant(&books_header.trailingAnchor(), -20.0),
            count_label
                .topAnchor()
                .constraintEqualToAnchor_constant(&books_header.topAnchor(), 6.0),
            count_label
                .bottomAnchor()
                .constraintEqualToAnchor_constant(&books_header.bottomAnchor(), -6.0),
        ],
        mtm,
    );

    let editor: Retained<CollectionEditor> = unsafe {
        msg_send![
            super(CollectionEditor::alloc(mtm).set_ivars(EditorState {
                shelf,
                collection,
                original,
                selected: RefCell::new(selected),
                results,
                name,
                description,
                search,
                fields: [name_cell, description_cell],
                search_cell,
                books_header,
                count_label,
                table: table.clone(),
                save,
                saving: Cell::new(false),
                saved: Box::new(saved),
            })),
            init
        ]
    };
    let root = UIView::new(mtm);
    root.setBackgroundColor(Some(&UIColor::systemGroupedBackgroundColor()));
    root.addSubview(&table);
    table.setTranslatesAutoresizingMaskIntoConstraints(false);
    activate(
        &[
            table
                .topAnchor()
                .constraintEqualToAnchor(&root.safeAreaLayoutGuide().topAnchor()),
            table
                .bottomAnchor()
                .constraintEqualToAnchor(&root.keyboardLayoutGuide().topAnchor()),
            table
                .leadingAnchor()
                .constraintEqualToAnchor(&root.leadingAnchor()),
            table
                .trailingAnchor()
                .constraintEqualToAnchor(&root.trailingAnchor()),
        ],
        mtm,
    );
    editor.setView(Some(&root));
    // UIKit 的表格代理是弱引用，由导航控制器持有编辑器。
    unsafe {
        table.setDataSource(Some(ProtocolObject::from_ref(&*editor)));
        table.setDelegate(Some(ProtocolObject::from_ref(&*editor)));
        table.registerClass_forCellReuseIdentifier(
            Some(UITableViewCell::class()),
            &NSString::from_str(BOOK_CELL),
        );
    }
    let title = if collection.is_some() {
        "Edit Collection"
    } else {
        "New Collection"
    };
    editor.setTitle(Some(&NSString::from_str(&tr(title))));
    let on_editor = |run: fn(&CollectionEditor)| {
        let weak = Weak::from_retained(&editor);
        action(
            move || {
                if let Some(editor) = weak.load() {
                    run(&editor);
                }
            },
            mtm,
        )
    };
    let cancel = UIBarButtonItem::initWithTitle_menu(
        UIBarButtonItem::alloc(mtm),
        Some(&NSString::from_str(&tr("Cancel"))),
        None,
    );
    cancel.setPrimaryAction(Some(&on_editor(|editor| {
        if !editor.ivars().saving.get() {
            editor.dismissViewControllerAnimated_completion(true, None);
        }
    })));
    let state = editor.ivars();
    state
        .save
        .setPrimaryAction(Some(&on_editor(CollectionEditor::save)));
    state.name.addAction_forControlEvents(
        &on_editor(CollectionEditor::update_save),
        UIControlEvents::EditingChanged,
    );
    state.name.addAction_forControlEvents(
        &on_editor(|editor| {
            editor.ivars().description.becomeFirstResponder();
        }),
        UIControlEvents::EditingDidEndOnExit,
    );
    state.description.addAction_forControlEvents(
        &on_editor(|editor| {
            editor.ivars().description.resignFirstResponder();
        }),
        UIControlEvents::EditingDidEndOnExit,
    );
    state.search.addAction_forControlEvents(
        &on_editor(CollectionEditor::filter),
        UIControlEvents::EditingChanged,
    );
    state.search.addAction_forControlEvents(
        &on_editor(|editor| {
            editor.ivars().search.resignFirstResponder();
        }),
        UIControlEvents::EditingDidEndOnExit,
    );
    editor.navigationItem().setLeftBarButtonItem(Some(&cancel));
    editor
        .navigationItem()
        .setRightBarButtonItem(Some(&state.save));
    editor.update_save();
    editor.update_count();

    let navigation = UINavigationController::initWithRootViewController(
        UINavigationController::alloc(mtm),
        &editor,
    );
    let bar = navigation.navigationBar();
    let font = serif_font(TITLE, unsafe { UIFontWeightBold });
    // SAFETY: 字体属性的值是 UIFont，颜色是系统色。
    unsafe {
        bar.setTintColor(Some(&UIColor::labelColor()));
        let values: [&AnyObject; 1] = [&font];
        bar.setTitleTextAttributes(Some(&NSDictionary::from_slices(
            &[NSFontAttributeName],
            &values,
        )));
    }
    navigation.setModalPresentationStyle(UIModalPresentationStyle::PageSheet);
    navigation.setModalInPresentation(true);
    presenter.presentViewController_animated_completion(&navigation, true, None);
}

pub(crate) fn finish_save(controller: &UIViewController, succeeded: bool) {
    let Some(editor) = controller.downcast_ref::<CollectionEditor>() else {
        return;
    };
    let state = editor.ivars();
    if !state.saving.replace(false) {
        return;
    }
    if succeeded {
        editor.dismissViewControllerAnimated_completion(true, None);
        (state.saved)();
        return;
    }
    editor.update_save();
    let Some(view) = editor.viewIfLoaded().filter(|view| view.window().is_some()) else {
        return;
    };
    view.setUserInteractionEnabled(true);
    let mtm = editor.mtm();
    let alert = UIAlertController::alertControllerWithTitle_message_preferredStyle(
        Some(&NSString::from_str(&tr("Couldn’t Save Collection"))),
        None,
        UIAlertControllerStyle::Alert,
        mtm,
    );
    alert.addAction(&UIAlertAction::actionWithTitle_style_handler(
        Some(&NSString::from_str(&tr("OK"))),
        UIAlertActionStyle::Default,
        None,
        mtm,
    ));
    editor.presentViewController_animated_completion(&alert, true, None);
}

fn field(
    label: &str,
    placeholder: &str,
    initial: &str,
    mtm: MainThreadMarker,
) -> (Retained<UITableViewCell>, Retained<UITextField>) {
    let label = NSString::from_str(&tr(label));
    let heading = UILabel::new(mtm);
    heading.setText(Some(&label));
    unsafe {
        heading.setFont(Some(&UIFont::preferredFontForTextStyle(
            UIFontTextStyleCaption1,
        )));
        heading.setTextColor(Some(&UIColor::secondaryLabelColor()));
    }
    heading.setAdjustsFontForContentSizeCategory(true);
    heading.setNumberOfLines(0);
    heading.setIsAccessibilityElement(false, mtm);
    let field = UITextField::new(mtm);
    field.setText(Some(&NSString::from_str(initial)));
    field.setPlaceholder(Some(&NSString::from_str(&tr(placeholder))));
    field.setFont(Some(&UIFont::preferredFontForTextStyle(unsafe {
        UIFontTextStyleBody
    })));
    field.setAdjustsFontForContentSizeCategory(true);
    field.setAccessibilityLabel(Some(&label), mtm);
    field.setClearButtonMode(UITextFieldViewMode::WhileEditing);
    let stack = vertical(2.0, mtm);
    stack.addArrangedSubview(&heading);
    stack.addArrangedSubview(&field);
    (input_cell(&stack, 16.0, mtm), field)
}

fn input_cell(input: &UIView, margin: f64, mtm: MainThreadMarker) -> Retained<UITableViewCell> {
    let cell = UITableViewCell::initWithStyle_reuseIdentifier(
        UITableViewCell::alloc(mtm),
        UITableViewCellStyle::Default,
        None,
    );
    cell.setSelectionStyle(UITableViewCellSelectionStyle::None);
    cell.setIsAccessibilityElement(false, mtm);
    let content = cell.contentView();
    input.setTranslatesAutoresizingMaskIntoConstraints(false);
    content.addSubview(input);
    activate(
        &[
            input
                .leadingAnchor()
                .constraintEqualToAnchor_constant(&content.leadingAnchor(), margin),
            input
                .trailingAnchor()
                .constraintEqualToAnchor_constant(&content.trailingAnchor(), -margin),
            input
                .topAnchor()
                .constraintEqualToAnchor_constant(&content.topAnchor(), 7.0),
            input
                .bottomAnchor()
                .constraintEqualToAnchor_constant(&content.bottomAnchor(), -7.0),
            input
                .heightAnchor()
                .constraintGreaterThanOrEqualToConstant(40.0),
        ],
        mtm,
    );
    cell
}

define_class!(
    #[unsafe(super(UIViewController))]
    #[thread_kind = MainThreadOnly]
    #[name = "LectioCollectionEditor"]
    #[ivars = EditorState]
    struct CollectionEditor;

    unsafe impl NSObjectProtocol for CollectionEditor {}

    unsafe impl UITableViewDataSource for CollectionEditor {
        #[unsafe(method(numberOfSectionsInTableView:))]
        fn sections(&self, _table: &UITableView) -> NSInteger {
            3
        }

        #[unsafe(method(tableView:numberOfRowsInSection:))]
        fn rows(&self, _table: &UITableView, section: NSInteger) -> NSInteger {
            match section {
                METADATA_SECTION => self.ivars().fields.len() as NSInteger,
                SEARCH_SECTION => NSInteger::from(!self.ivars().shelf.books.is_empty()),
                BOOK_SECTION => {
                    let results = self.ivars().results.borrow();
                    (results.books.len().max(1) + usize::from(results.has_bulk_action()))
                        as NSInteger
                }
                _ => 0,
            }
        }

        #[unsafe(method_id(tableView:cellForRowAtIndexPath:))]
        fn cell(&self, table: &UITableView, index: &NSIndexPath) -> Retained<UITableViewCell> {
            match index.section() {
                METADATA_SECTION => self.ivars().fields[index.row() as usize].clone(),
                SEARCH_SECTION => self.ivars().search_cell.clone(),
                _ => self.book_cell(table, index),
            }
        }
    }

    unsafe impl UIScrollViewDelegate for CollectionEditor {}

    unsafe impl UITableViewDelegate for CollectionEditor {
        #[unsafe(method_id(tableView:viewForHeaderInSection:))]
        fn header_view(
            &self,
            _table: &UITableView,
            section: NSInteger,
        ) -> Option<Retained<UIView>> {
            (section == BOOK_SECTION && !self.ivars().shelf.books.is_empty())
                .then(|| self.ivars().books_header.clone())
        }
        #[unsafe(method(tableView:didSelectRowAtIndexPath:))]
        fn select(&self, table: &UITableView, index: &NSIndexPath) {
            table.deselectRowAtIndexPath_animated(index, true);
            if self.is_bulk_row(index) {
                self.toggle_matches();
                return;
            }
            let Some(book) = self.book(index) else {
                return;
            };
            let mut selected = self.ivars().selected.borrow_mut();
            if !selected.remove(&book.id) {
                selected.insert(book.id.clone());
            }
            drop(selected);
            if let Some(cell) = table.cellForRowAtIndexPath(index) {
                self.mark(&cell, &book.id);
            }
            if self.ivars().results.borrow().has_bulk_action()
                && let Some(cell) = table
                    .cellForRowAtIndexPath(&NSIndexPath::indexPathForRow_inSection(0, BOOK_SECTION))
            {
                self.configure_bulk_action(&cell);
            }
            self.update_count();
        }
    }
);

impl CollectionEditor {
    fn book_cell(&self, table: &UITableView, index: &NSIndexPath) -> Retained<UITableViewCell> {
        let mtm = self.mtm();
        let cell = table
            .dequeueReusableCellWithIdentifier_forIndexPath(&NSString::from_str(BOOK_CELL), index);
        if self.is_bulk_row(index) {
            self.configure_bulk_action(&cell);
            return cell;
        }
        let content = UIListContentConfiguration::subtitleCellConfiguration(mtm);
        if let Some(book) = self.book(index) {
            let size = CGSize::new(32.0, 48.0);
            let (cover, _) = sized_cover(book, size, mtm);
            content.setImage(Some(&cover));
            content.imageProperties().setMaximumSize(size);
            content.imageProperties().setReservedLayoutSize(size);
            content.setText(Some(&NSString::from_str(&book.title)));
            content.setSecondaryText(book.author.as_deref().map(NSString::from_str).as_deref());
            content.textProperties().setNumberOfLines(0);
            content.secondaryTextProperties().setNumberOfLines(0);
            cell.setSelectionStyle(UITableViewCellSelectionStyle::Default);
            self.mark(&cell, &book.id);
        } else {
            let title = if self.ivars().shelf.books.is_empty() {
                "No Books"
            } else {
                "No Results"
            };
            content.setText(Some(&NSString::from_str(&tr(title))));
            content
                .textProperties()
                .setColor(&UIColor::secondaryLabelColor());
            cell.setSelectionStyle(UITableViewCellSelectionStyle::None);
            cell.setAccessoryType(UITableViewCellAccessoryType::None);
            cell.setAccessibilityTraits(unsafe { UIAccessibilityTraitStaticText }, mtm);
        }
        cell.setContentConfiguration(Some(ProtocolObject::from_ref(&*content)));
        cell
    }

    fn book(&self, index: &NSIndexPath) -> Option<&Book> {
        if index.section() != BOOK_SECTION {
            return None;
        }
        let state = self.ivars();
        let results = state.results.borrow();
        let index = (index.row() as usize).checked_sub(usize::from(results.has_bulk_action()))?;
        let row = *results.books.get(index)?;
        state.shelf.books.get(row)
    }

    fn is_bulk_row(&self, index: &NSIndexPath) -> bool {
        index.section() == BOOK_SECTION
            && index.row() == 0
            && self.ivars().results.borrow().has_bulk_action()
    }

    fn all_matches_selected(&self) -> bool {
        let state = self.ivars();
        let selected = state.selected.borrow();
        state
            .results
            .borrow()
            .books
            .iter()
            .all(|&row| selected.contains(&state.shelf.books[row].id))
    }

    fn configure_bulk_action(&self, cell: &UITableViewCell) {
        let mtm = self.mtm();
        let count = localized_decimal(self.ivars().results.borrow().books.len() as f64, 0, 0);
        let (label, icon) = if self.all_matches_selected() {
            ("Deselect All {0} Results", "minus.circle")
        } else {
            ("Select All {0} Results", "checkmark.circle")
        };
        let content = UIListContentConfiguration::cellConfiguration(mtm);
        content.setImage(symbol(icon, 0.0).as_deref());
        content
            .imageProperties()
            .setTintColor(Some(&UIColor::secondaryLabelColor()));
        content.setText(Some(&NSString::from_str(&localized_fields(
            label,
            &[&count],
        ))));
        content.textProperties().setNumberOfLines(0);
        content.textProperties().setColor(&UIColor::labelColor());
        cell.setAccessoryType(UITableViewCellAccessoryType::None);
        cell.setAccessibilityTraits(unsafe { UIAccessibilityTraitButton }, mtm);
        cell.setSelectionStyle(UITableViewCellSelectionStyle::Default);
        cell.setContentConfiguration(Some(ProtocolObject::from_ref(&*content)));
    }

    fn toggle_matches(&self) {
        let state = self.ivars();
        let remove = self.all_matches_selected();
        let mut selected = state.selected.borrow_mut();
        for &row in &state.results.borrow().books {
            let id = &state.shelf.books[row].id;
            if remove {
                selected.remove(id);
            } else {
                selected.insert(id.clone());
            }
        }
        drop(selected);
        self.reload_books();
        self.update_count();
    }

    fn mark(&self, cell: &UITableViewCell, id: &str) {
        let mut traits = unsafe { UIAccessibilityTraitButton };
        let accessory = if self.ivars().selected.borrow().contains(id) {
            traits |= unsafe { UIAccessibilityTraitSelected };
            UITableViewCellAccessoryType::Checkmark
        } else {
            UITableViewCellAccessoryType::None
        };
        cell.setAccessoryType(accessory);
        cell.setAccessibilityTraits(traits, self.mtm());
    }

    fn filter(&self) {
        let state = self.ivars();
        let query = field_text(&state.search);
        let query = NSString::from_str(query.trim());
        let filtered = query.length() > 0;
        let books = if filtered {
            state
                .shelf
                .books
                .iter()
                .enumerate()
                .filter(|(_, book)| {
                    NSString::from_str(&book.title).localizedStandardContainsString(&query)
                        || book.author.as_deref().is_some_and(|author| {
                            NSString::from_str(author).localizedStandardContainsString(&query)
                        })
                })
                .map(|(index, _)| index)
                .collect()
        } else {
            (0..state.shelf.books.len()).collect()
        };
        state.results.replace(SearchResults { books, filtered });
        self.reload_books();
    }

    fn reload_books(&self) {
        self.ivars().table.reloadSections_withRowAnimation(
            &NSIndexSet::indexSetWithIndex(BOOK_SECTION as usize),
            UITableViewRowAnimation::None,
        );
    }

    fn update_count(&self) {
        let count = self.ivars().selected.borrow().len();
        let count = localized_decimal(count as f64, 0, 0);
        self.ivars()
            .count_label
            .setText(Some(&NSString::from_str(&localized_fields(
                "{0} selected",
                &[&count],
            ))));
    }

    fn update_save(&self) {
        let state = self.ivars();
        state
            .save
            .setEnabled(!state.saving.get() && !field_text(&state.name).trim().is_empty());
    }

    fn save(&self) {
        let state = self.ivars();
        if state.saving.get() || !state.save.isEnabled() {
            return;
        }
        let view = self.viewIfLoaded();
        if let Some(view) = &view {
            view.endEditing(true);
        }
        let name = field_text(&state.name);
        let name = name.trim().to_owned();
        if name.is_empty() {
            self.update_save();
            return;
        }
        let description = field_text(&state.description);
        let selected = state.selected.borrow();
        let added = selected.difference(&state.original).cloned().collect();
        let removed = state.original.difference(&selected).cloned().collect();
        drop(selected);
        state.saving.set(true);
        state.save.setEnabled(false);
        if let Some(view) = view {
            view.setUserInteractionEnabled(false);
        }
        emit(ShellEvent::SaveCollection {
            editor: Retained::into_super(self.retain()),
            id: state.collection,
            name,
            description: description.trim().to_owned(),
            added,
            removed,
        });
    }
}
