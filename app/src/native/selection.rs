//! 正文选区的放大镜和编辑菜单。选区和手柄由 GPUI 画（`reader/selection.rs`），这里只管系统给的两样：
//! `UITextLoupeSession` 的放大镜和 `UIEditMenuInteraction` 的玻璃菜单（录屏第 95.8–99.5 秒就是 iOS 26 的系统样式）。

use std::cell::RefCell;
use std::ffi::{CString, c_char, c_void};

use lectio_core::selection::Selection;
use lectio_core::typeset::Rect;
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSString};
use objc2_ui_kit::{
    UIEditMenuArrowDirection, UIEditMenuConfiguration, UIEditMenuInteraction,
    UIEditMenuInteractionDelegate, UIInteraction, UIMenu, UIMenuElement, UIMenuOptions,
    UITextLoupeSession, UIView,
};

use super::{Event, VIEWS, menu_item};
use crate::reader::SelectionAction;

pub struct MenuState {
    shown: RefCell<Option<(Selection, CGRect, bool)>>,
}

define_class!(
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "LectioSelectionMenu"]
    #[ivars = MenuState]
    pub struct MenuDelegate;

    unsafe impl NSObjectProtocol for MenuDelegate {}

    unsafe impl UIEditMenuInteractionDelegate for MenuDelegate {
        #[unsafe(method_id(editMenuInteraction:menuForConfiguration:suggestedActions:))]
        fn menu(
            &self,
            _interaction: &UIEditMenuInteraction,
            _configuration: &UIEditMenuConfiguration,
            _suggested: &NSArray<UIMenuElement>,
        ) -> Option<Retained<UIMenu>> {
            let shown = *self.ivars().shown.borrow();
            shown.map(|(selection, _, short)| selection_menu(selection, short, self.mtm()))
        }

        #[unsafe(method(editMenuInteraction:targetRectForConfiguration:))]
        fn target(
            &self,
            _interaction: &UIEditMenuInteraction,
            _configuration: &UIEditMenuConfiguration,
        ) -> CGRect {
            self.ivars()
                .shown
                .borrow()
                .map_or(CGRect::ZERO, |(_, rect, _)| rect)
        }
    }
);

/// 竖排展开后的分组照录屏第 99.5 秒：Highlight、Add Note｜(Look Up)、Translate、Search、Copy｜Share…｜Speak。
/// 横排时系统按宽度放下前几项，其余收进“›”：短选区 Look Up 后面的 Translate 放不下，长选区第三项就是
/// Translate，正好是录屏第 96.5 和 98.2 秒的样子。
fn selection_menu(selection: Selection, short: bool, mtm: MainThreadMarker) -> Retained<UIMenu> {
    let item = |title: &str, symbol: &str, action: SelectionAction| {
        Retained::into_super(menu_item(
            title,
            symbol,
            Event::SelectionAction(selection, action),
            mtm,
        ))
    };
    let group = |items: Vec<Retained<UIMenuElement>>| {
        Retained::into_super(UIMenu::menuWithTitle_image_identifier_options_children(
            &NSString::new(),
            None,
            None,
            UIMenuOptions::DisplayInline,
            &NSArray::from_retained_slice(&items),
            mtm,
        ))
    };
    let mut lookup = Vec::new();
    if short {
        lookup.push(item(
            "Look Up",
            "character.book.closed",
            SelectionAction::LookUp,
        ));
    }
    lookup.push(item("Translate", "translate", SelectionAction::Translate));
    lookup.push(item(
        "Search",
        "text.magnifyingglass",
        SelectionAction::Search,
    ));
    lookup.push(item("Copy", "doc.on.doc", SelectionAction::Copy));
    let groups: [Retained<UIMenuElement>; 4] = [
        group(vec![
            item("Highlight", "pencil.line", SelectionAction::Highlight),
            item("Add Note", "note.text", SelectionAction::AddNote),
        ]),
        group(lookup),
        group(vec![item(
            "Share…",
            "square.and.arrow.up",
            SelectionAction::Share,
        )]),
        group(vec![item("Speak", "play", SelectionAction::Speak)]),
    ];
    UIMenu::menuWithChildren(&NSArray::from_retained_slice(&groups), mtm)
}

thread_local! {
    static MENU: RefCell<Option<(Retained<UIEditMenuInteraction>, Retained<MenuDelegate>)>> =
        const { RefCell::new(None) };
    static LOUPE: RefCell<Option<Retained<UITextLoupeSession>>> = const { RefCell::new(None) };
}

fn overlay() -> Option<Retained<UIView>> {
    VIEWS.with(|views| {
        Some(Retained::into_super(
            views.borrow().as_ref()?.overlay.clone(),
        ))
    })
}

/// 在选区旁边弹出编辑菜单。`rect` 是选区在窗口里的外框（逻辑点）；`short` 时第三项是 Look Up。
pub fn show_menu(selection: Selection, rect: Rect, short: bool) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(overlay) = overlay() else {
        return;
    };
    let (interaction, delegate) = MENU.with(|menu| {
        menu.borrow_mut()
            .get_or_insert_with(|| {
                let delegate = MenuDelegate::alloc(mtm).set_ivars(MenuState {
                    shown: RefCell::new(None),
                });
                let delegate: Retained<MenuDelegate> = unsafe { msg_send![super(delegate), init] };
                let interaction = UIEditMenuInteraction::initWithDelegate(
                    UIEditMenuInteraction::alloc(mtm),
                    Some(ProtocolObject::from_ref(&*delegate)),
                );
                (interaction, delegate)
            })
            .clone()
    });
    // 换了一本书，浮层是新的。
    if interaction.view().as_deref() != Some(&*overlay) {
        overlay.addInteraction(ProtocolObject::from_ref(&*interaction));
    }
    let rect = CGRect::new(
        CGPoint::new(f64::from(rect.x), f64::from(rect.y)),
        CGSize::new(f64::from(rect.width), f64::from(rect.height)),
    );
    *delegate.ivars().shown.borrow_mut() = Some((selection, rect, short));
    let source = CGPoint::new(rect.origin.x + rect.size.width / 2.0, rect.origin.y);
    let configuration = unsafe {
        UIEditMenuConfiguration::configurationWithIdentifier_sourcePoint(None, source, mtm)
    };
    // 录屏里单行的选区菜单在下面（第 96.5 秒），多行的在上面（第 98.2 秒）。
    configuration.setPreferredArrowDirection(if short {
        UIEditMenuArrowDirection::Up
    } else {
        UIEditMenuArrowDirection::Down
    });
    interaction.presentEditMenuWithConfiguration(&configuration);
}

pub fn hide_menu() {
    MENU.with(|menu| {
        if let Some((interaction, delegate)) = menu.borrow().as_ref() {
            *delegate.ivars().shown.borrow_mut() = None;
            interaction.dismissMenu();
        }
    });
}

/// 放大镜跟着手指；`caret` 是手指下那个插入点的竖条，窗口逻辑点。
pub fn move_loupe(x: f32, y: f32, caret: Rect) {
    let Some(overlay) = overlay() else {
        return;
    };
    let point = CGPoint::new(f64::from(x), f64::from(y));
    let caret = CGRect::new(
        CGPoint::new(f64::from(caret.x), f64::from(caret.y)),
        CGSize::new(f64::from(caret.width), f64::from(caret.height)),
    );
    LOUPE.with(|loupe| {
        let mut loupe = loupe.borrow_mut();
        if loupe.is_none() {
            *loupe = UITextLoupeSession::beginLoupeSessionAtPoint_fromSelectionWidgetView_inView(
                point, None, &overlay,
            );
        }
        if let Some(session) = loupe.as_ref() {
            session.moveToPoint_withCaretRect_trackingCaret(point, caret, true);
        }
    });
}

/// 第一次长按时 UIKit 要现建放大镜（模拟器上约 9ms），抬手时还要载入编辑菜单的图标（3–6ms）。
/// 开书后空闲时先各做一次：放大镜在同一轮 runloop 里开了又关，菜单只建不弹，都不会上屏。
pub fn warm_up() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    // 正长按着时放大镜已经建好了，不再打扰它。
    let Some(overlay) = overlay().filter(|_| LOUPE.with(|loupe| loupe.borrow().is_none())) else {
        return;
    };
    let session = UITextLoupeSession::beginLoupeSessionAtPoint_fromSelectionWidgetView_inView(
        CGPoint::new(0.0, 0.0),
        None,
        &overlay,
    );
    if let Some(session) = session {
        session.invalidate();
    }
    if let Some(selection) = Selection::new(0, 0..1) {
        selection_menu(selection, true, mtm);
    }
}

pub fn end_loupe() {
    LOUPE.with(|loupe| {
        if let Some(session) = loupe.borrow_mut().take() {
            session.invalidate();
        }
    });
}

unsafe extern "C" {
    /// `app/ios/Translate.swift`：在 `parent` 上挂一个看不见的 SwiftUI 视图，弹出系统翻译面板。
    fn lectio_translate(text: *const c_char, parent: *mut c_void);
}

/// 系统翻译面板，即 Translation 框架的 `translationPresentation`。
pub fn translate(text: &str) {
    let Some(root) = super::root_controller() else {
        return;
    };
    let Ok(text) = CString::new(text) else {
        return;
    };
    // Swift 那边只在这次调用里借用 root，挂上去的子控制器由 UIKit 持有。
    unsafe { lectio_translate(text.as_ptr(), Retained::as_ptr(&root).cast_mut().cast()) };
}
