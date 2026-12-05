//! Customize Theme：设置面板上点 Customize 弹出的全高面板，盖在设置面板上，关掉后回到设置面板。
//! 上面是固定的页头和预览，下面的 Text、Accessibility & Layout Options 两组可以滚动。
//! 和设置面板一样，Reader 持有全部状态，每帧交来一份 `Customize`；这里的开关、滑块把改好的整份值交回去。

use std::cell::RefCell;
use std::ptr::NonNull;
use std::sync::Arc;
use std::sync::atomic::{AtomicI32, Ordering};
use std::time::Duration;

use block2::RcBlock;
use gpui::{BackgroundExecutor, FontWeight, SharedString, TextSystem, font};
use lectio_core::library::{Columns, ThemeCustomization};
use lectio_core::typeset::word_spacing_after;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{AllocAnyThread, MainThreadMarker, MainThreadOnly};
use objc2_core_foundation::{
    CFArray, CFBoolean, CFDictionary, CFNumber, CFRetained, CFSet, CFString, CFType, CGFloat,
    CGPoint, CGRect, CGSize,
};
use objc2_foundation::{
    NSArray, NSDictionary, NSMutableAttributedString, NSNumber, NSRange, NSString,
};
use objc2_ui_kit::{
    NSKernAttributeName, NSLineBreakMode, NSMutableParagraphStyle, NSParagraphStyleAttributeName,
    NSTextAlignment, UIAction, UIBarButtonItem, UIBarButtonSystemItem, UIBezierPath, UIButton,
    UIButtonConfiguration, UIColor, UIControlEvents, UICornerConfiguration, UICornerRadius, UIFont,
    UIFontDescriptor, UIFontDescriptorFamilyAttribute, UIFontDescriptorTraitsAttribute,
    UIFontWeightBold, UIFontWeightRegular, UIFontWeightSemibold, UIFontWeightTrait,
    UIGraphicsImageRenderer, UIGraphicsImageRendererContext, UIImageView, UILabel, UIMenu,
    UIMenuElement, UIMenuElementState, UINavigationController,
    UINavigationItemLargeTitleDisplayMode, UIScrollView, UISlider, UISwitch, UIView,
    UIViewAutoresizing, UIViewController,
};

use crate::localization::{tr, tr_numbers};

use super::{
    Event, SHEET, SINK, action, emit, label, rgb, set_sheet_appearance, styled, symbol, ui_weight,
};

/// Customize Theme 要显示的全部内容。
#[derive(Clone, PartialEq)]
pub struct Customize {
    /// 当前主题改成的样子，开关和滑块显示的就是它。
    pub values: ThemeCustomization,
    pub preview: Preview,
    pub dark: bool,
}

/// 预览段落的排法，已经按“Customize”开关取舍过：开关关着时是主题自己的行距、字距和页边距。
#[derive(Clone, PartialEq)]
pub struct Preview {
    pub family: SharedString,
    pub weight: FontWeight,
    pub latin: bool,
    pub text: u32,
    pub background: u32,
    /// 正文字号的倍数。
    pub line_height: f32,
    pub letter_spacing: f32,
    pub word_spacing: f32,
    /// 阅读页左右的页边距，pt。
    pub margin: f32,
    pub justify: bool,
}

/// 四个滑块，照录屏第 84–87 秒从上到下。
#[derive(Clone, Copy)]
enum Spacing {
    Line,
    Character,
    Word,
    Margins,
}

const SPACINGS: [Spacing; 4] = [
    Spacing::Line,
    Spacing::Character,
    Spacing::Word,
    Spacing::Margins,
];

impl Spacing {
    fn title(self) -> &'static str {
        match self {
            Spacing::Line => "LINE SPACING",
            Spacing::Character => "CHARACTER SPACING",
            Spacing::Word => "WORD SPACING",
            Spacing::Margins => "MARGINS",
        }
    }

    fn symbol(self) -> &'static str {
        match self {
            Spacing::Line => "arrow.up.and.down.text.horizontal",
            Spacing::Character => "character.cursor.ibeam",
            Spacing::Word => "text.justify.left",
            Spacing::Margins => "rectangle.portrait",
        }
    }

    /// 滑块的两端和每一格。录屏没拖到两端；两端按录屏里滑块的位置推：1.70 在行距滑块正中，
    /// -5% 在字距的四分之一处，0% 在词距正中，5% 在页边距的四分之三处。
    fn range(self) -> (f32, f32, f32) {
        match self {
            Spacing::Line => (1.0, 2.4, 0.05),
            Spacing::Character => (-10.0, 10.0, 1.0),
            Spacing::Word => (-20.0, 20.0, 1.0),
            Spacing::Margins => (-4.0, 8.0, 1.0),
        }
    }

    fn value(self, values: &ThemeCustomization) -> f32 {
        match self {
            Spacing::Line => values.line_spacing,
            Spacing::Character => values.character_spacing,
            Spacing::Word => values.word_spacing,
            Spacing::Margins => values.margins,
        }
    }

    fn set(self, values: &mut ThemeCustomization, value: f32) {
        match self {
            Spacing::Line => values.line_spacing = value,
            Spacing::Character => values.character_spacing = value,
            Spacing::Word => values.word_spacing = value,
            Spacing::Margins => values.margins = value,
        }
    }

    fn text(self, value: f32) -> String {
        match self {
            Spacing::Line => format!("{value:.2}"),
            Spacing::Character | Spacing::Word | Spacing::Margins => {
                tr("{0}%").replace("{0}", &(value.round() as i32).to_string())
            }
        }
    }
}

// 量自录屏第 83.75、85.5、86.5 秒（f083750、f086500、crops/customize_*）。面板顶边在 y≈62，下面都相对面板：
// 预览的“大小”左缘 47、中心 y=118；示例段落 23pt，首行中心 y=169，左右各缩进 52（= 33 + 阅读页的页边距 19）；
// y=292 一条分隔线，下面是滚动区。滚动区里相对它的顶：“Text”中心 36；第一张卡片 x 20–420、y 59 起，行高 52；
// 分组标题中心 204；第二张卡片 226 起，开关一行之后每个滑块占 90：小标题中心在块顶下 25，滑块在 59；
// 滑块轨道 x 94–338，数值右缘 392；第三张卡片 652 起；Reset Theme 卡片 780–830；内容一共高 964。
const GLYPHS: (f64, f64) = (47.0, 118.0);
const SAMPLE_SIZE: f64 = 23.0;
const SAMPLE_FIRST_LINE: f64 = 169.0;
const SAMPLE_INSET: f64 = 33.0;
const DIVIDER_Y: f64 = 292.0;
const CARD_X: (f64, f64) = (20.0, 420.0);
const CARD_RADIUS: f64 = 26.0;
const ROW: f64 = 52.0;
const ROW_TEXT_X: f64 = 40.0;
const ICON_TEXT_X: f64 = 80.0;
const SWITCH_RIGHT: f64 = 402.0;
const TEXT_HEADER_Y: f64 = 36.0;
const TEXT_CARD: f64 = 59.0;
const LAYOUT_HEADER_Y: f64 = 204.0;
const LAYOUT_CARD: f64 = 226.0;
const SPACING_BLOCK: f64 = 90.0;
const SPACING_TITLE_Y: f64 = 25.0;
const SPACING_SLIDER_Y: f64 = 59.0;
const TRACK: (f64, f64) = (94.0, 338.0);
const VALUE_RIGHT: f64 = 392.0;
const COLUMNS_CARD: f64 = 652.0;
const RESET_CARD: (f64, f64) = (780.0, 50.0);
const CONTENT_HEIGHT: f64 = 964.0;

const SAMPLE: &str = "As night fell, I sat by the window and opened the book I had left half-read. I hoped to finish it in the quiet. Outside, the wind had stopped, and under the lamp I could hear only the turning of pages.";
const SAMPLE_LATIN: &str = "At dusk I took a book to the window and settled in to read. The wind had dropped outside, and the room was quiet enough to hear each page turn.";
const FONT_CHOICES: &[(&str, &str, bool)] = &[
    (".AppleSystemUIFont", "System", false),
    (".AppleSystemUIFontSerif", "Serif", false),
    (".AppleSystemUIFontMonospaced", "Mono", false),
    (".AppleSystemUIFontRounded", "Rounded", false),
    ("PingFang SC", "PingFang SC", false),
    ("Songti SC", "Songti SC", true),
    ("Kaiti SC", "Kaiti SC", true),
    ("Yuanti SC", "Yuanti SC", true),
    ("Hiragino Sans GB", "Hiragino Sans GB", false),
    ("Heiti SC", "Heiti SC", false),
    ("Athelas", "Athelas", false),
    ("Charter", "Charter", false),
    ("Georgia", "Georgia", false),
    ("Iowan Old Style", "Iowan Old Style", false),
    ("Palatino", "Palatino", false),
    ("Seravek", "Seravek", false),
    ("Times New Roman", "Times New Roman", false),
];

struct CustomizeSheet {
    controller: Retained<UINavigationController>,
    views: CustomizeViews,
    shown: Customize,
}

#[derive(Clone)]
struct CustomizeViews {
    preview: Retained<UIView>,
    glyphs: Retained<UILabel>,
    sample: Retained<UILabel>,
    font: Retained<UIButton>,
    bold: Retained<UISwitch>,
    layout: Retained<UISwitch>,
    sliders: Vec<(Retained<UISlider>, Retained<UILabel>, Retained<UIView>)>,
    columns: Retained<UIButton>,
    justify: Retained<UISwitch>,
}

thread_local! {
    static CUSTOMIZE: RefCell<Option<CustomizeSheet>> = const { RefCell::new(None) };
}

/// 改一项：拿面板正显示的那份值改好，先画上去（滑块拖动时数值跟手），再交给 Reader。
fn change(edit: impl FnOnce(&mut ThemeCustomization)) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some((views, previous, next)) = CUSTOMIZE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let sheet = slot.as_mut()?;
        let previous = sheet.shown.clone();
        edit(&mut sheet.shown.values);
        Some((sheet.views.clone(), previous, sheet.shown.clone()))
    }) else {
        return;
    };
    if next.values == previous.values {
        return;
    }
    apply(&views, &next, Some(&previous), mtm);
    emit(Event::Customize(next.values));
}

/// 从设置面板上弹出 Customize Theme。只能点 ✕ 或 ✓ 关：✕ 丢掉这次的改动，✓ 留下，往下拖不算数。
pub fn open_customize(customize: Customize) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(settings) = SHEET.with(|slot| Some(slot.borrow().as_ref()?.controller.clone())) else {
        return;
    };
    let root = UIViewController::new(mtm);
    let Some(view) = root.view() else {
        return;
    };
    view.setBackgroundColor(Some(&UIColor::systemGroupedBackgroundColor()));
    let width = 440.0;

    let item = root.navigationItem();
    item.setTitle(Some(&NSString::from_str(&tr("Customize Theme"))));
    item.setLargeTitleDisplayMode(UINavigationItemLargeTitleDisplayMode::Never);
    let close = UIBarButtonItem::initWithBarButtonSystemItem_primaryAction(
        UIBarButtonItem::alloc(mtm),
        UIBarButtonSystemItem::Close,
        Some(&action(|| emit(Event::CloseCustomize { keep: false }), mtm)),
    );
    let done = UIBarButtonItem::initWithBarButtonSystemItem_primaryAction(
        UIBarButtonItem::alloc(mtm),
        UIBarButtonSystemItem::Done,
        Some(&action(|| emit(Event::CloseCustomize { keep: true }), mtm)),
    );
    item.setLeftBarButtonItem(Some(&close));
    item.setRightBarButtonItem(Some(&done));

    // 页头和预览垫着主题的底色，看到的就是这个主题的一页。
    let preview = UIView::initWithFrame(
        UIView::alloc(mtm),
        CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(width, DIVIDER_Y)),
    );
    view.addSubview(&preview);
    let glyphs = UILabel::new(mtm);
    preview.addSubview(&glyphs);
    let sample = UILabel::new(mtm);
    preview.addSubview(&sample);
    let divider = UIView::initWithFrame(
        UIView::alloc(mtm),
        CGRect::new(CGPoint::new(0.0, DIVIDER_Y), CGSize::new(width, 0.5)),
    );
    divider.setBackgroundColor(Some(&UIColor::separatorColor()));
    view.addSubview(&divider);

    let bounds = view.bounds();
    let scroll = UIScrollView::initWithFrame(
        UIScrollView::alloc(mtm),
        CGRect::new(
            CGPoint::new(0.0, DIVIDER_Y + 0.5),
            CGSize::new(width, bounds.size.height.max(956.0 - 62.0) - DIVIDER_Y),
        ),
    );
    scroll.setContentSize(CGSize::new(width, CONTENT_HEIGHT));
    scroll.setAlwaysBounceVertical(true);
    view.addSubview(&scroll);

    let header = |text: &str, center_y: f64| {
        let header = label(
            &tr(text),
            20.0,
            unsafe { UIFontWeightSemibold },
            &UIColor::labelColor(),
            mtm,
        );
        header.setFrame(CGRect::new(
            CGPoint::new(ROW_TEXT_X, center_y - 13.0),
            CGSize::new(360.0, 26.0),
        ));
        scroll.addSubview(&header);
    };
    let card = |top: f64, height: f64| {
        let card = UIView::initWithFrame(
            UIView::alloc(mtm),
            CGRect::new(
                CGPoint::new(CARD_X.0, top),
                CGSize::new(CARD_X.1 - CARD_X.0, height),
            ),
        );
        card.setBackgroundColor(Some(&UIColor::secondarySystemGroupedBackgroundColor()));
        card.setCornerConfiguration(&rounded(CARD_RADIUS));
        scroll.addSubview(&card);
        card
    };
    let separator = |y: f64, left: f64| {
        let line = UIView::initWithFrame(
            UIView::alloc(mtm),
            CGRect::new(
                CGPoint::new(left, y),
                CGSize::new(CARD_X.1 - 20.0 - left, 0.5),
            ),
        );
        line.setBackgroundColor(Some(&UIColor::separatorColor()));
        scroll.addSubview(&line);
    };
    let row_label = |text: &str, x: f64, center_y: f64| {
        let row = label(
            &tr(text),
            17.0,
            unsafe { UIFontWeightRegular },
            &UIColor::labelColor(),
            mtm,
        );
        row.setFrame(CGRect::new(
            CGPoint::new(x, center_y - 11.0),
            CGSize::new(240.0, 22.0),
        ));
        scroll.addSubview(&row);
    };
    let switch = |center_y: f64, edit: fn(&mut ThemeCustomization, bool)| {
        let switch = UISwitch::new(mtm);
        let size = switch.intrinsicContentSize();
        switch.setFrame(CGRect::new(
            CGPoint::new(SWITCH_RIGHT - size.width, center_y - size.height / 2.0),
            size,
        ));
        let weak = objc2::rc::Weak::from_retained(&switch);
        switch.addAction_forControlEvents(
            &action(
                move || {
                    let Some(switch) = weak.load() else {
                        return;
                    };
                    let on = switch.isOn();
                    change(|values| edit(values, on));
                },
                mtm,
            ),
            UIControlEvents::ValueChanged,
        );
        scroll.addSubview(&switch);
        switch
    };

    header("Text", TEXT_HEADER_Y);
    card(TEXT_CARD, 2.0 * ROW);
    // Font 一行：左边一个小的“大小”，右边当前字体的名字和 ›，点了推入字体列表。
    let font_icon = UILabel::new(mtm);
    font_icon.setAttributedText(Some(&glyph_pair(
        &UIFont::systemFontOfSize(19.0),
        &UIFont::systemFontOfSize(9.5),
        &UIColor::labelColor(),
    )));
    font_icon.setFrame(CGRect::new(
        CGPoint::new(ROW_TEXT_X, TEXT_CARD + ROW / 2.0 - 13.0),
        CGSize::new(36.0, 26.0),
    ));
    scroll.addSubview(&font_icon);
    row_label("Font", ICON_TEXT_X, TEXT_CARD + ROW / 2.0);
    let font = UIButton::buttonWithConfiguration_primaryAction(
        &UIButtonConfiguration::plainButtonConfiguration(mtm),
        Some(&action(push_fonts, mtm)),
    );
    font.setFrame(CGRect::new(
        CGPoint::new(CARD_X.0, TEXT_CARD),
        CGSize::new(CARD_X.1 - CARD_X.0, ROW),
    ));
    font.setContentHorizontalAlignment(objc2_ui_kit::UIControlContentHorizontalAlignment::Trailing);
    scroll.addSubview(&font);
    separator(TEXT_CARD + ROW, ICON_TEXT_X);
    let bold_icon = label(
        &tr("B"),
        22.0,
        unsafe { UIFontWeightBold },
        &UIColor::labelColor(),
        mtm,
    );
    bold_icon.setFrame(CGRect::new(
        CGPoint::new(ROW_TEXT_X + 5.0, TEXT_CARD + 1.5 * ROW - 13.0),
        CGSize::new(24.0, 26.0),
    ));
    scroll.addSubview(&bold_icon);
    row_label("Bold Text", ICON_TEXT_X, TEXT_CARD + 1.5 * ROW);
    let bold = switch(TEXT_CARD + 1.5 * ROW, |values, on| values.bold = on);

    header("Accessibility & Layout Options", LAYOUT_HEADER_Y);
    card(LAYOUT_CARD, ROW + 4.0 * SPACING_BLOCK);
    row_label("Customize", ROW_TEXT_X, LAYOUT_CARD + ROW / 2.0);
    let layout = switch(LAYOUT_CARD + ROW / 2.0, |values, on| values.layout = on);
    let sliders = SPACINGS
        .iter()
        .enumerate()
        .map(|(index, &spacing)| {
            let top = LAYOUT_CARD + ROW + index as f64 * SPACING_BLOCK;
            separator(top, ROW_TEXT_X);
            let title = label(
                &tr(spacing.title()),
                15.0,
                unsafe { UIFontWeightRegular },
                &UIColor::tertiaryLabelColor(),
                mtm,
            );
            title.setFrame(CGRect::new(
                CGPoint::new(ROW_TEXT_X, top + SPACING_TITLE_Y - 10.0),
                CGSize::new(300.0, 20.0),
            ));
            scroll.addSubview(&title);
            let icon: Retained<UIView> = if matches!(spacing, Spacing::Character) {
                let icon = label(
                    &tr("Abc\n↔"),
                    13.0,
                    unsafe { UIFontWeightRegular },
                    &UIColor::labelColor(),
                    mtm,
                );
                icon.setNumberOfLines(2);
                icon.setTextAlignment(NSTextAlignment::Center);
                icon.setFrame(CGRect::new(CGPoint::ZERO, CGSize::new(32.0, 32.0)));
                Retained::into_super(icon)
            } else {
                let icon = UIImageView::initWithImage(
                    UIImageView::alloc(mtm),
                    symbol(spacing.symbol(), 17.0).as_deref(),
                );
                // SAFETY: 颜色是系统给的现成对象。
                unsafe { icon.setTintColor(Some(&UIColor::labelColor())) };
                Retained::into_super(icon)
            };
            icon.setCenter(CGPoint::new(ROW_TEXT_X + 16.0, top + SPACING_SLIDER_Y));
            scroll.addSubview(&icon);
            let (low, high, step) = spacing.range();
            let slider = UISlider::initWithFrame(
                UISlider::alloc(mtm),
                CGRect::new(
                    CGPoint::new(TRACK.0, top + SPACING_SLIDER_Y - 15.0),
                    CGSize::new(TRACK.1 - TRACK.0, 30.0),
                ),
            );
            slider.setMinimumValue(low);
            slider.setMaximumValue(high);
            slider.setMinimumTrackTintColor(Some(&UIColor::labelColor()));
            let weak = objc2::rc::Weak::from_retained(&slider);
            slider.addAction_forControlEvents(
                &action(
                    move || {
                        let Some(slider) = weak.load() else {
                            return;
                        };
                        let value = (slider.value() / step).round() * step;
                        change(|values| spacing.set(values, value));
                    },
                    mtm,
                ),
                UIControlEvents::ValueChanged,
            );
            scroll.addSubview(&slider);
            let value = label(
                "",
                17.0,
                unsafe { UIFontWeightRegular },
                &UIColor::tertiaryLabelColor(),
                mtm,
            );
            value.setTextAlignment(NSTextAlignment::Right);
            value.setFrame(CGRect::new(
                CGPoint::new(VALUE_RIGHT - 60.0, top + SPACING_SLIDER_Y - 11.0),
                CGSize::new(60.0, 22.0),
            ));
            scroll.addSubview(&value);
            (slider, value, icon)
        })
        .collect();

    card(COLUMNS_CARD, 2.0 * ROW);
    row_label("Columns", ROW_TEXT_X, COLUMNS_CARD + ROW / 2.0);
    let columns_configuration = UIButtonConfiguration::plainButtonConfiguration(mtm);
    columns_configuration.setBaseForegroundColor(Some(&UIColor::secondaryLabelColor()));
    let columns = UIButton::buttonWithConfiguration_primaryAction(&columns_configuration, None);
    columns.setShowsMenuAsPrimaryAction(true);
    columns.setChangesSelectionAsPrimaryAction(true);
    columns.setFrame(CGRect::new(
        CGPoint::new(SWITCH_RIGHT - 160.0 + 8.0, COLUMNS_CARD),
        CGSize::new(160.0, ROW),
    ));
    columns
        .setContentHorizontalAlignment(objc2_ui_kit::UIControlContentHorizontalAlignment::Trailing);
    scroll.addSubview(&columns);
    separator(COLUMNS_CARD + ROW, ROW_TEXT_X);
    row_label("Justify Text", ROW_TEXT_X, COLUMNS_CARD + 1.5 * ROW);
    let justify = switch(COLUMNS_CARD + 1.5 * ROW, |values, on| values.justify = on);

    card(RESET_CARD.0, RESET_CARD.1);
    let reset_configuration = UIButtonConfiguration::plainButtonConfiguration(mtm);
    reset_configuration.setAttributedTitle(Some(&styled(
        &tr("Reset Theme"),
        &UIFont::systemFontOfSize(17.0),
        &UIColor::systemRedColor(),
    )));
    let reset = UIButton::buttonWithConfiguration_primaryAction(
        &reset_configuration,
        Some(&action(|| emit(Event::ResetTheme), mtm)),
    );
    reset.setFrame(CGRect::new(
        CGPoint::new(CARD_X.0, RESET_CARD.0),
        CGSize::new(CARD_X.1 - CARD_X.0, RESET_CARD.1),
    ));
    scroll.addSubview(&reset);

    let views = CustomizeViews {
        preview,
        glyphs,
        sample,
        font,
        bold,
        layout,
        sliders,
        columns,
        justify,
    };
    let controller = UINavigationController::initWithRootViewController(
        UINavigationController::alloc(mtm),
        &root,
    );
    // ✓ 是深色实心的玻璃钮（录屏第 83.75 秒），用字色作强调色。
    // SAFETY: 颜色是系统给的现成对象。
    unsafe {
        controller
            .navigationBar()
            .setTintColor(Some(&UIColor::labelColor()));
    }
    controller.setModalInPresentation(true);
    apply(&views, &customize, None, mtm);
    set_sheet_appearance(&controller, customize.dark);
    CUSTOMIZE.with(|slot| {
        *slot.borrow_mut() = Some(CustomizeSheet {
            controller: controller.clone(),
            views,
            shown: customize,
        });
    });
    settings.presentViewController_animated_completion(&controller, true, None);
}

/// Customize Theme 开着时每帧调用；和上次显示的一样就什么都不做。
pub fn update_customize(customize: &Customize) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some((controller, views, previous)) = CUSTOMIZE.with(|slot| {
        let mut slot = slot.borrow_mut();
        let sheet = slot.as_mut()?;
        if sheet.shown == *customize {
            return None;
        }
        let previous = std::mem::replace(&mut sheet.shown, customize.clone());
        Some((sheet.controller.clone(), sheet.views.clone(), previous))
    }) else {
        return;
    };
    apply(&views, customize, Some(&previous), mtm);
    if previous.dark != customize.dark {
        set_sheet_appearance(&controller, customize.dark);
    }
}

/// 收起 Customize Theme，露出底下的设置面板。
pub fn close_customize() {
    let Some(sheet) = CUSTOMIZE.with(|slot| slot.borrow_mut().take()) else {
        return;
    };
    if let Some(presenting) = sheet.controller.presentingViewController() {
        presenting.dismissViewControllerAnimated_completion(true, None);
    }
}

/// 把 `customize` 里和 `previous` 不同的部分画上去；`previous` 为 None 时全画。
fn apply(
    views: &CustomizeViews,
    customize: &Customize,
    previous: Option<&Customize>,
    mtm: MainThreadMarker,
) {
    let values = &customize.values;
    let differs = |pick: &dyn Fn(&Customize) -> bool| previous.is_none_or(pick);
    if differs(&|previous| previous.preview != customize.preview) {
        draw_preview(views, &customize.preview);
    }
    if differs(&|previous| previous.preview.family != customize.preview.family) {
        let family = customize.preview.family.as_str();
        let name = FONT_CHOICES
            .iter()
            .find(|&&(choice, _, _)| choice == family)
            .map_or(family, |&(_, name, _)| name);
        let configuration = UIButtonConfiguration::plainButtonConfiguration(mtm);
        configuration.setAttributedTitle(Some(&styled(
            &tr(name),
            &UIFont::systemFontOfSize(17.0),
            &UIColor::secondaryLabelColor(),
        )));
        configuration.setImage(symbol("chevron.forward", 13.0).as_deref());
        configuration.setImagePlacement(objc2_ui_kit::NSDirectionalRectEdge::Trailing);
        configuration.setImagePadding(8.0);
        configuration.setBaseForegroundColor(Some(&UIColor::tertiaryLabelColor()));
        views.font.setConfiguration(Some(&configuration));
    }
    if differs(&|previous| previous.values.bold != values.bold) {
        views.bold.setOn_animated(values.bold, previous.is_some());
    }
    if differs(&|previous| previous.values.layout != values.layout) {
        views
            .layout
            .setOn_animated(values.layout, previous.is_some());
        // 开关关着时滑块灰着、拖不动（清单 I23）。
        for (slider, value, icon) in &views.sliders {
            slider.setEnabled(values.layout);
            let alpha = if values.layout { 1.0 } else { 0.4 };
            value.setAlpha(alpha);
            icon.setAlpha(alpha);
        }
    }
    for ((slider, value, _), spacing) in views.sliders.iter().zip(SPACINGS) {
        let now = spacing.value(values);
        if previous.is_none_or(|previous| spacing.value(&previous.values) != now) {
            if (slider.value() - now).abs() > f32::EPSILON && !slider.isTracking() {
                slider.setValue(now);
            }
            value.setText(Some(&NSString::from_str(&spacing.text(now))));
        }
    }
    if differs(&|previous| previous.values.columns != values.columns) {
        views
            .columns
            .setMenu(Some(&columns_menu(values.columns, mtm)));
    }
    if differs(&|previous| previous.values.justify != values.justify) {
        views
            .justify
            .setOn_animated(values.justify, previous.is_some());
    }
}

fn draw_preview(views: &CustomizeViews, preview: &Preview) {
    let color = rgb(preview.text);
    views
        .preview
        .setBackgroundColor(Some(&rgb(preview.background)));
    let weight = ui_weight(preview.weight);
    let glyphs = &views.glyphs;
    glyphs.setAttributedText(Some(&glyph_pair(
        &family_font(&preview.family, 32.0, weight),
        &family_font(&preview.family, 16.0, weight),
        &color,
    )));
    glyphs.setFrame(CGRect::new(
        CGPoint::new(GLYPHS.0, GLYPHS.1 - 22.0),
        CGSize::new(80.0, 44.0),
    ));

    let sample = &views.sample;
    let line = SAMPLE_SIZE * f64::from(preview.line_height);
    let passage = tr(if preview.latin { SAMPLE_LATIN } else { SAMPLE });
    let face = family_font(&preview.family, SAMPLE_SIZE, weight);
    let text = styled(&passage, &face, &color);
    let paragraph = NSMutableParagraphStyle::new();
    paragraph.setMinimumLineHeight(line);
    paragraph.setMaximumLineHeight(line);
    paragraph.setAlignment(if preview.justify {
        NSTextAlignment::Justified
    } else {
        NSTextAlignment::Natural
    });
    let range = NSRange::new(0, text.length());
    let kern = NSNumber::numberWithDouble(SAMPLE_SIZE * f64::from(preview.letter_spacing));
    // SAFETY: 段落样式、字距属性的值分别是 NSParagraphStyle、NSNumber。
    unsafe {
        text.addAttribute_value_range(NSParagraphStyleAttributeName, &paragraph, range);
        text.addAttribute_value_range(NSKernAttributeName, &kern, range);
    }
    if preview.word_spacing != 0.0 {
        let mut slots = word_spacing_after(&passage).into_iter().peekable();
        let kern = NSNumber::numberWithDouble(
            SAMPLE_SIZE * f64::from(preview.letter_spacing + preview.word_spacing),
        );
        let mut start = 0;
        for (index, c) in passage.chars().enumerate() {
            let len = c.len_utf16();
            if slots.next_if_eq(&index).is_some() {
                // SAFETY: the range covers one complete character and kerning takes an NSNumber.
                unsafe {
                    text.addAttribute_value_range(
                        NSKernAttributeName,
                        &kern,
                        NSRange::new(start, len),
                    );
                }
            }
            start += len;
        }
    }
    sample.setAttributedText(Some(&text));
    // 折行模式只截掉第三行之后的字，不加省略号。
    sample.setLineBreakMode(NSLineBreakMode::ByWordWrapping);
    let inset = SAMPLE_INSET + f64::from(preview.margin);
    let top = (SAMPLE_FIRST_LINE - line / 2.0).max(GLYPHS.1 + 22.0);
    let row_height = line.max(unsafe { face.lineHeight() }).ceil();
    let rows = (((DIVIDER_Y - top - 4.0) / row_height).floor() as isize).clamp(1, 3);
    sample.setNumberOfLines(rows);
    let frame = CGRect::new(
        CGPoint::new(inset, top),
        CGSize::new(
            views.preview.bounds().size.width - 2.0 * inset,
            rows as f64 * row_height,
        ),
    );
    sample.setFrame(frame);
    let fade = (rows == 3).then(|| fade_mask(frame.size, row_height, sample.mtm()));
    sample.setMaskView(fade.as_deref());
}

/// 第三行往下渐隐（录屏第 83.75 秒），前两行不动。
fn fade_mask(size: CGSize, line: CGFloat, mtm: MainThreadMarker) -> Retained<UIView> {
    let draw = RcBlock::new(move |_: NonNull<UIGraphicsImageRendererContext>| {
        let steps = 24;
        for step in 0..steps {
            let share = f64::from(step) / f64::from(steps);
            let y = 2.0 * line + share * line;
            UIColor::colorWithWhite_alpha(0.0, 1.0 - 0.75 * share).setFill();
            UIBezierPath::bezierPathWithRect(CGRect::new(
                CGPoint::new(0.0, y),
                CGSize::new(size.width, line / f64::from(steps) + 0.5),
            ))
            .fill();
        }
        UIColor::blackColor().setFill();
        UIBezierPath::bezierPathWithRect(CGRect::new(
            CGPoint::new(0.0, 0.0),
            CGSize::new(size.width, 2.0 * line),
        ))
        .fill();
    });
    let renderer = UIGraphicsImageRenderer::initWithSize(UIGraphicsImageRenderer::alloc(), size);
    // SAFETY: 绘制块只在这次调用里同步执行。
    let image = unsafe { renderer.imageWithActions(RcBlock::as_ptr(&draw)) };
    let mask = UIImageView::initWithImage(UIImageView::alloc(mtm), Some(&image));
    mask.setFrame(CGRect::new(CGPoint::new(0.0, 0.0), size));
    Retained::into_super(mask)
}

fn rounded(radius: CGFloat) -> Retained<UICornerConfiguration> {
    UICornerConfiguration::configurationWithUniformRadius(&UICornerRadius::fixedRadius(radius))
}

/// 一个大“大”配一个小“小”。
pub(super) fn glyph_pair(
    large: &UIFont,
    small: &UIFont,
    color: &UIColor,
) -> Retained<NSMutableAttributedString> {
    let pair = tr("Aa");
    let glyphs = styled(&pair, large, color);
    if let Some((last, _)) = pair.char_indices().last().filter(|(index, _)| *index > 0) {
        let start = pair[..last].encode_utf16().count();
        // SAFETY: 字体属性的值就是 UIFont。
        unsafe {
            glyphs.addAttribute_value_range(
                objc2_ui_kit::NSFontAttributeName,
                small,
                NSRange::new(start, glyphs.length() - start),
            );
        }
    }
    glyphs
}

/// `family` 这个字体族里最接近 `weight` 的字体。
pub(super) fn family_font(
    family: &str,
    size: CGFloat,
    weight: objc2_ui_kit::UIFontWeight,
) -> Retained<UIFont> {
    let family = NSString::from_str(family);
    let number = NSNumber::numberWithDouble(weight);
    // SAFETY: UIKit expects a family name and a weight-trait dictionary.
    let descriptor = unsafe {
        let traits =
            NSDictionary::<NSString, NSNumber>::from_slices(&[UIFontWeightTrait], &[&*number]);
        UIFontDescriptor::fontDescriptorWithFontAttributes(
            &NSDictionary::<NSString, AnyObject>::from_slices(
                &[
                    UIFontDescriptorFamilyAttribute,
                    UIFontDescriptorTraitsAttribute,
                ],
                &[&*family, &*traits],
            ),
        )
    };
    UIFont::fontWithDescriptor_size(&descriptor, size)
}

/// Columns 的弹出菜单。录屏只露出了“Auto Set”；其余两项按清单 I24。
fn columns_menu(current: Columns, mtm: MainThreadMarker) -> Retained<UIMenu> {
    let items: Vec<Retained<UIMenuElement>> = [
        (Columns::Auto, "Auto Set"),
        (Columns::One, "One"),
        (Columns::Two, "Two"),
    ]
    .into_iter()
    .map(|(columns, title)| {
        let handler =
            RcBlock::new(move |_: NonNull<UIAction>| change(|values| values.columns = columns));
        let item = unsafe {
            UIAction::actionWithTitle_image_identifier_handler(
                &NSString::from_str(&tr(title)),
                None,
                None,
                RcBlock::as_ptr(&handler),
                mtm,
            )
        };
        if columns == current {
            item.setState(UIMenuElementState::On);
        }
        Retained::into_super(item)
    })
    .collect();
    UIMenu::menuWithChildren(&NSArray::from_retained_slice(&items), mtm)
}

/// 推入字体列表。点已装字体即应用，下载字体等系统激活后再应用。
fn push_fonts() {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some((controller, customize)) = CUSTOMIZE.with(|slot| {
        let slot = slot.borrow();
        let sheet = slot.as_ref()?;
        Some((sheet.controller.clone(), sheet.shown.clone()))
    }) else {
        return;
    };
    let list = UIViewController::new(mtm);
    list.navigationItem()
        .setTitle(Some(&NSString::from_str(&tr("Font"))));
    let Some(view) = list.view() else {
        return;
    };
    view.setBackgroundColor(Some(&UIColor::systemGroupedBackgroundColor()));
    // Apple 图书的中文字体列表也将默认选项写作 Original。
    let choices: Vec<_> = std::iter::once((None, "Original", true))
        .chain(
            FONT_CHOICES
                .iter()
                .filter_map(|&(family, name, downloadable)| {
                    let installed = font_installed(family);
                    (installed || downloadable).then_some((Some(family), name, installed))
                }),
        )
        .collect();
    let top = 16.0;
    let count = choices.len() as f64;
    let bounds = view.bounds();
    let scroll = UIScrollView::initWithFrame(UIScrollView::alloc(mtm), bounds);
    scroll.setAutoresizingMask(
        UIViewAutoresizing::FlexibleWidth | UIViewAutoresizing::FlexibleHeight,
    );
    scroll.setContentSize(CGSize::new(bounds.size.width, count * ROW + 2.0 * top));
    view.addSubview(&scroll);
    let card = UIView::initWithFrame(
        UIView::alloc(mtm),
        CGRect::new(
            CGPoint::new(CARD_X.0, top),
            CGSize::new(CARD_X.1 - CARD_X.0, count * ROW),
        ),
    );
    card.setBackgroundColor(Some(&UIColor::secondarySystemGroupedBackgroundColor()));
    card.setCornerConfiguration(&rounded(CARD_RADIUS));
    scroll.addSubview(&card);
    let downloading = std::rc::Rc::new(std::cell::Cell::new(false));
    for (index, (family, name, installed)) in choices.into_iter().enumerate() {
        let configuration = UIButtonConfiguration::plainButtonConfiguration(mtm);
        let face = if let Some(family) = family.filter(|_| installed) {
            family_font(family, 17.0, unsafe { UIFontWeightRegular })
        } else {
            UIFont::systemFontOfSize(17.0)
        };
        let localized = if family.is_some() {
            tr(name)
        } else {
            name.to_owned()
        };
        let title = styled(&localized, &face, &UIColor::labelColor());
        // 系统字体的汉字由苹方补齐，用拉丁字母展示不同的字形。
        if localized != name && family.is_some_and(|name| name.starts_with(".AppleSystemUIFont")) {
            title.appendAttributedString(&styled("  Aa", &face, &UIColor::secondaryLabelColor()));
        }
        configuration.setAttributedTitle(Some(&title));
        let selected = family == customize.values.font.as_deref();
        let y = top + index as f64 * ROW;
        if selected || !installed {
            let icon = if selected {
                "checkmark"
            } else {
                "arrow.down.circle"
            };
            let accessory =
                UIImageView::initWithImage(UIImageView::alloc(mtm), symbol(icon, 15.0).as_deref());
            // SAFETY: the tint is a UIKit system color.
            unsafe { accessory.setTintColor(Some(&UIColor::labelColor())) };
            accessory.setCenter(CGPoint::new(389.0, y + ROW / 2.0));
            scroll.addSubview(&accessory);
        }
        configuration.setBaseForegroundColor(Some(&UIColor::labelColor()));
        let weak = objc2::rc::Weak::from_retained(&controller);
        let weak_list = objc2::rc::Weak::from_retained(&list);
        let downloading = downloading.clone();
        let progress = label(
            "",
            14.0,
            unsafe { UIFontWeightRegular },
            &UIColor::secondaryLabelColor(),
            mtm,
        );
        progress.setTextAlignment(NSTextAlignment::Right);
        progress.setFrame(CGRect::new(
            CGPoint::new(CARD_X.1 - 180.0, y),
            CGSize::new(143.0, ROW),
        ));
        scroll.addSubview(&progress);
        let row = UIButton::buttonWithConfiguration_primaryAction(
            &configuration,
            Some(&action(
                move || {
                    let (Some(controller), Some(list)) = (weak.load(), weak_list.load()) else {
                        return;
                    };
                    if let Some(family) = family.filter(|family| !font_installed(family)) {
                        if !downloading.replace(true) {
                            download_font(
                                family,
                                &controller,
                                &list,
                                progress.clone(),
                                downloading.clone(),
                            );
                        }
                        return;
                    }
                    change(|values| values.font = family.map(str::to_owned));
                    controller.popViewControllerAnimated(true);
                },
                mtm,
            )),
        );
        row.setContentHorizontalAlignment(
            objc2_ui_kit::UIControlContentHorizontalAlignment::Leading,
        );
        row.setFrame(CGRect::new(
            CGPoint::new(CARD_X.0 + 8.0, y),
            CGSize::new(CARD_X.1 - CARD_X.0 - 16.0, ROW),
        ));
        scroll.addSubview(&row);
        if index > 0 {
            let line = UIView::initWithFrame(
                UIView::alloc(mtm),
                CGRect::new(
                    CGPoint::new(ROW_TEXT_X, top + index as f64 * ROW),
                    CGSize::new(CARD_X.1 - 20.0 - ROW_TEXT_X, 0.5),
                ),
            );
            line.setBackgroundColor(Some(&UIColor::separatorColor()));
            scroll.addSubview(&line);
        }
    }
    controller.pushViewController_animated(&list, true);
}

pub(super) fn font_installed(family: &str) -> bool {
    UIFont::fontNamesForFamilyName(&NSString::from_str(family)).count() > 0
}

type FontProgress = block2::Block<dyn Fn(u32, NonNull<CFDictionary<CFString, CFType>>) -> Bool>;

#[link(name = "CoreText", kind = "framework")]
unsafe extern "C-unwind" {
    static kCTFontFamilyNameAttribute: &'static CFString;
    static kCTFontDownloadableAttribute: &'static CFString;
    static kCTFontDescriptorMatchingPercentage: &'static CFString;

    fn CTFontDescriptorCreateWithAttributes(
        attributes: &CFDictionary<CFString, CFType>,
    ) -> NonNull<CFType>;

    fn CTFontDescriptorMatchFontDescriptorsWithProgressHandler(
        descriptors: &CFArray<CFType>,
        mandatory: Option<&CFSet<CFString>>,
        progress: *mut FontProgress,
    ) -> bool;
}

const FONT_MATCH_FAILED: i32 = -1;
const FONT_MATCHED: i32 = 101;

fn begin_font_match(family: &str) -> Option<Arc<AtomicI32>> {
    let progress = Arc::new(AtomicI32::new(0));
    let report = progress.clone();
    let block = RcBlock::new(
        move |state: u32, info: NonNull<CFDictionary<CFString, CFType>>| {
            match state {
                1 => report.store(FONT_MATCHED, Ordering::Relaxed),
                5 => {
                    // SAFETY: the CoreText download callback supplies the percentage key in this state.
                    let percent = unsafe { info.as_ref().get(kCTFontDescriptorMatchingPercentage) }
                        .and_then(|number| number.downcast::<CFNumber>().ok())
                        .and_then(|number| number.as_f64())
                        .unwrap_or(0.0);
                    report.store(percent.round().clamp(0.0, 100.0) as i32, Ordering::Relaxed);
                }
                8 => {
                    report.store(FONT_MATCH_FAILED, Ordering::Relaxed);
                    return Bool::NO;
                }
                _ => {}
            }
            Bool::YES
        },
    );
    let name = CFString::from_str(family);
    // SAFETY: CoreText takes a family string and a Boolean. The descriptor follows the Create Rule
    // and CoreText copies the progress block before invoking it on its private queue.
    let started = unsafe {
        let attributes = CFDictionary::<CFString, CFType>::from_slices(
            &[kCTFontFamilyNameAttribute, kCTFontDownloadableAttribute],
            &[&name, CFBoolean::new(true)],
        );
        let descriptor = CFRetained::from_raw(CTFontDescriptorCreateWithAttributes(&attributes));
        CTFontDescriptorMatchFontDescriptorsWithProgressHandler(
            &CFArray::from_objects(&[&*descriptor]),
            None,
            RcBlock::as_ptr(&block),
        )
    };
    started.then_some(progress)
}

// iOS can have a downloaded face on disk before it participates in CoreText font matching.
pub async fn activate_reader_font(
    family: &SharedString,
    text_system: &TextSystem,
    executor: &BackgroundExecutor,
) {
    if !FONT_CHOICES
        .iter()
        .any(|&(name, _, downloadable)| downloadable && name == family.as_ref())
    {
        return;
    }
    let request = font(family.clone());
    let id = text_system.resolve_font(&request);
    if text_system
        .get_font_for_id(id)
        .is_some_and(|resolved| resolved.family == *family)
    {
        return;
    }
    let Some(progress) = begin_font_match(family) else {
        return;
    };
    for _ in 0..40 {
        match progress.load(Ordering::Relaxed) {
            FONT_MATCHED => {
                // Registering zero faces invalidates GPUI's cached fallback without copying an OS font.
                if let Err(error) = text_system.add_fonts(Vec::new()) {
                    eprintln!("lectio: 字体缓存刷新失败：{error:#}");
                }
                return;
            }
            FONT_MATCH_FAILED => return,
            _ => executor.timer(Duration::from_millis(50)).await,
        }
    }
}

fn download_font(
    family: &'static str,
    controller: &Retained<UINavigationController>,
    list: &Retained<UIViewController>,
    label: Retained<UILabel>,
    downloading: std::rc::Rc<std::cell::Cell<bool>>,
) {
    let Some(cx) = SINK.with(|sink| Some(sink.borrow().as_ref()?.cx.clone())) else {
        downloading.set(false);
        return;
    };
    let Some(progress) = begin_font_match(family) else {
        label.setText(Some(&NSString::from_str(&tr("Tap to retry"))));
        downloading.set(false);
        return;
    };
    label.setText(Some(&NSString::from_str(&tr("Downloading…"))));
    let controller = objc2::rc::Weak::from_retained(controller);
    let list = objc2::rc::Weak::from_retained(list);
    let timer = cx.background_executor().clone();
    cx.foreground_executor()
        .spawn(async move {
            loop {
                timer.timer(Duration::from_millis(100)).await;
                let (Some(controller), Some(list)) = (controller.load(), list.load()) else {
                    break;
                };
                if controller.topViewController().as_deref() != Some(&*list) {
                    break;
                }
                match progress.load(Ordering::Relaxed) {
                    FONT_MATCHED if font_installed(family) => {
                        change(|values| values.font = Some(family.to_string()));
                        controller.popViewControllerAnimated(true);
                        break;
                    }
                    FONT_MATCH_FAILED | FONT_MATCHED => {
                        label.setText(Some(&NSString::from_str(&tr("Tap to retry"))));
                        break;
                    }
                    0 => {}
                    percent => label.setText(Some(&NSString::from_str(&tr_numbers(
                        "{0}%",
                        &[percent as usize],
                    )))),
                }
            }
            downloading.set(false);
        })
        .detach();
}
