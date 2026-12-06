//! 电台的「唱片」样式（`.design/fm-disc/spec.md`）：所有台排成一摞，焦点那张展开成方盘，其余收成书脊。
//! 焦点 f 是 0…N−1 的连续量，由 CADisplayLink 里自己积分的弹簧推着走，每帧手算每张的位置和大小。

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::ptr::NonNull;

use block2::RcBlock;
use lectio_core::radio::Station;
use objc2::rc::{Retained, Weak};
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{
    AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send, sel,
};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{
    NSArray, NSNotification, NSNotificationCenter, NSNumber, NSObjectNSKeyValueCoding,
    NSOperationQueue, NSRunLoop, NSRunLoopCommonModes, NSString, NSUserDefaults,
};
use objc2_quartz_core::{
    CABasicAnimation, CACurrentMediaTime, CADisplayLink, CAFrameRateRange, CAGradientLayer,
    CALayer, CAMediaTiming, CAMediaTimingFunction, CATransaction, CATransform3D,
    kCACornerCurveContinuous, kCAFillModeForwards, kCAGradientLayerConic, kCAGradientLayerRadial,
    kCAMediaTimingFunctionEaseInEaseOut, kCAMediaTimingFunctionEaseOut,
};
use objc2_ui_kit::{
    NSObjectUIAccessibility, UIAccessibilityIsReduceMotionEnabled,
    UIApplicationDidBecomeActiveNotification, UIBezierPath, UIButton, UIColor, UIControlEvents,
    UIFont, UIFontWeightMedium, UIGestureRecognizerState, UIGraphicsImageRenderer,
    UIGraphicsImageRendererContext, UIImage, UIImageView, UIImpactFeedbackGenerator,
    UIImpactFeedbackStyle, UILabel, UILongPressGestureRecognizer, UISelectionFeedbackGenerator,
    UIView, UIViewAnimationOptions, UIViewController,
};

use crate::localization::tr;
use crate::native::action;

use super::cover::{attributed, color, cover_image};
use super::views::{group_name, spring, status_message};
use super::{Event, Snapshot, Status, emit};

const GAP: f64 = 6.0;
/// 三组之间的间距，代替组标题。
const GROUP_GAP: f64 = 14.0;
const LAST_STATION: &str = "LectioRadioLastStation";

/// 焦点弹簧：(刚度, 阻尼)，质量 1。response 0.38、ζ 0.82 和 response 0.42、ζ 0.80 换算来的。
const RELEASE: (f64, f64) = (273.0, 27.1);
const PRESS: (f64, f64) = (224.0, 23.9);
/// 减弱动态效果时松手：临界阻尼，response 0.25。
const RELEASE_REDUCED: (f64, f64) = (631.7, 50.3);
/// 超过 20 个台时远距离甩出去：临界阻尼，ω 4.5（response 1.4s）。投影 0.5 秒时初速度正好接上手指，
/// 之后一路减速，不会先加速再刹车。
const FLING: (f64, f64) = (20.25, 9.0);
/// 入场第三段的开盘弹簧：response 0.5、ζ 0.78。
const OPENING: (f64, f64) = (157.9, 19.6);

/// 版面：按窗口算，不按机型。`vertical` 时横条从上往下排，主轴是 y。
/// 放得下时缩条厚、再缩方盘，一屏排完；放不下（`scrolls`）就用最薄的书脊和最大的方盘排成长条，镜头跟着焦点走。
/// 超过 20 个台的长条（`indexed`）松手按速度甩出去，旁边有分组索引。
#[derive(Clone, Copy, PartialEq)]
struct Geometry {
    vertical: bool,
    side: f64,
    thickness: f64,
    start: f64,
    length: f64,
    middle: f64,
    /// 副轴可用范围的尾端：竖排是右边缘，横排是下边缘。索引贴着它放。
    trailing: f64,
    scrolls: bool,
    indexed: bool,
}

fn geometry(
    stations: &[&Station],
    bounds: CGSize,
    top: f64,
    bottom: f64,
    left: f64,
    right: f64,
) -> Geometry {
    let width = bounds.width - left - right;
    let height = bounds.height - top - bottom;
    let vertical = bounds.height >= bounds.width;
    let (length, cross, start, middle) = if vertical {
        (height, width, top, left + width / 2.0)
    } else {
        (width, height, left, top + height / 2.0)
    };
    let spines = (stations.len() - 1) as f64;
    let gaps: f64 = (0..stations.len() - 1)
        .map(|index| gap_after(stations, index))
        .sum();
    let largest = (cross - 88.0).min(480.0);
    let fitted = largest.min(length - spines * 30.0 - gaps);
    let scrolls = fitted < 0.78 * largest;
    let side = if scrolls { largest } else { fitted };
    let thickness = if scrolls {
        30.0
    } else {
        ((length - side - gaps) / spines).clamp(30.0, 64.0)
    };
    Geometry {
        vertical,
        side,
        thickness,
        start,
        length,
        middle,
        trailing: middle + cross / 2.0,
        scrolls,
        indexed: scrolls && stations.len() > 20,
    }
}

/// 相邻两台不同组时用组间距，代替组标题。
fn gap_after(stations: &[&Station], index: usize) -> f64 {
    match stations.get(index + 1) {
        Some(next) if next.group != stations[index].group => GROUP_GAP,
        _ => GAP,
    }
}

/// E(i)：第 i 张前面全是书脊时它的起点。拖动时手指的位移按它换算成焦点，不看此刻的实际位置。
fn spine_offset(stations: &[&Station], index: usize, thickness: f64) -> f64 {
    (0..index).map(|i| thickness + gap_after(stations, i)).sum()
}

fn offset_of(stations: &[&Station], focus: f64, thickness: f64) -> f64 {
    let index = (focus.floor().max(0.0) as usize).min(stations.len() - 2);
    let from = spine_offset(stations, index, thickness);
    let to = spine_offset(stations, index + 1, thickness);
    from + (to - from) * (focus - index as f64)
}

fn focus_at(stations: &[&Station], offset: f64, thickness: f64) -> f64 {
    let mut index = 0;
    while index < stations.len() - 2 && offset >= spine_offset(stations, index + 1, thickness) {
        index += 1;
    }
    let from = spine_offset(stations, index, thickness);
    let to = spine_offset(stations, index + 1, thickness);
    index as f64 + (offset - from) / (to - from)
}

/// 越过首尾的橡皮筋：越拉越紧，最多出去 0.35 张。
fn rubber_band(focus: f64, last: f64) -> f64 {
    let band = |over: f64| 0.35 * (1.0 - 1.0 / (over * 0.55 / 0.35 + 1.0));
    if focus < 0.0 {
        -band(-focus)
    } else if focus > last {
        last + band(focus - last)
    } else {
        focus
    }
}

/// 一张在主轴上的展开度、长度和中心（舞台坐标）。
struct Slot {
    open: f64,
    size: f64,
    along: f64,
}

/// 整摞的版面，以及两端被遮住的长度。放得下就居中；放不下时镜头跟着焦点，
/// 展开的那张停在 0.42L 处，焦点靠近两端时镜头停住。镜头是焦点的连续函数，跟着焦点弹簧一起动。
fn stack(
    stations: &[&Station],
    geometry: Geometry,
    focus: f64,
    opening: f64,
) -> (Vec<Slot>, f64, f64) {
    let Geometry {
        side,
        thickness,
        start,
        length,
        ..
    } = geometry;
    let count = stations.len();
    let opens: Vec<f64> = (0..count)
        .map(|index| {
            let x = (1.0 - (index as f64 - focus).abs()).max(0.0);
            smoothstep(0.0, 1.0, x) * opening
        })
        .collect();
    let sizes: Vec<f64> = opens
        .iter()
        .map(|open| thickness + (side - thickness) * open)
        .collect();
    let total: f64 = sizes.iter().sum::<f64>()
        + (0..count - 1)
            .map(|index| gap_after(stations, index))
            .sum::<f64>();
    let (mut cursor, before, after) = if total <= length {
        (start + (length - total) / 2.0, 0.0, 0.0)
    } else {
        let open = thickness + (side - thickness) * opening;
        let camera = (offset_of(stations, focus, thickness) + open / 2.0 - 0.42 * length)
            .clamp(0.0, total - length);
        (start - camera, camera, total - length - camera)
    };
    let slots = (0..count)
        .map(|index| {
            let along = cursor + sizes[index] / 2.0;
            cursor += sizes[index] + gap_after(stations, index);
            Slot {
                open: opens[index],
                size: sizes[index],
                along,
            }
        })
        .collect();
    (slots, before, after)
}

/// 入场的节奏：离中间最远的那张差 `widest` 张时，每张的出现延迟、桶形角度和压平错开。
/// 台多时按比例收紧，总时长仍约 1.3 秒，桶形不超过 ±64°；九个台时正好是 0.045 秒、16° 和 0.03 秒。
fn pacing(widest: f64) -> (f64, f64, f64) {
    if widest <= 0.0 {
        return (0.045, 16.0, 0.03);
    }
    (
        0.045_f64.min(0.2 / widest),
        16.0_f64.min(64.0 / widest),
        0.03_f64.min(0.12 / widest),
    )
}

fn smoothstep(from: f64, to: f64, x: f64) -> f64 {
    let t = ((x - from) / (to - from)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// CSS 的 cubic-bezier：先按 x 二分求参数，再取 y。
fn bezier(x1: f64, y1: f64, x2: f64, y2: f64, x: f64) -> f64 {
    let curve = |a: f64, b: f64, t: f64| {
        3.0 * a * (1.0 - t) * (1.0 - t) * t + 3.0 * b * (1.0 - t) * t * t + t * t * t
    };
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..40 {
        let middle = (low + high) / 2.0;
        if curve(x1, x2, middle) < x {
            low = middle;
        } else {
            high = middle;
        }
    }
    curve(y1, y2, (low + high) / 2.0)
}

/// 半隐式欧拉，按 1/480 秒细分，刷新率掉下来也不发散。
fn spring_step(
    position: f64,
    velocity: f64,
    target: f64,
    (k, c): (f64, f64),
    dt: f64,
) -> (f64, f64) {
    let steps = (dt * 480.0).ceil().max(1.0);
    let h = dt / steps;
    let (mut x, mut v) = (position, velocity);
    for _ in 0..steps as usize {
        v += (-k * (x - target) - c * v) * h;
        x += v * h;
    }
    (x, v)
}

fn settled(position: f64, velocity: f64, target: f64) -> bool {
    (position - target).abs() < 0.001 && velocity.abs() < 0.01
}

fn station_index(stations: &[&Station], station: &Station) -> usize {
    stations
        .iter()
        .position(|candidate| candidate.id == station.id)
        .unwrap_or(0)
}

fn white(alpha: f64) -> Retained<UIColor> {
    UIColor::colorWithWhite_alpha(1.0, alpha)
}

fn black(alpha: f64) -> Retained<UIColor> {
    UIColor::colorWithWhite_alpha(0.0, alpha)
}

fn cg_colors(colors: &[Retained<UIColor>]) -> Retained<NSArray> {
    let colors: Vec<_> = colors
        .iter()
        .map(|color| unsafe { color.CGColor() })
        .collect();
    // SAFETY: CGColor 和 Objective-C 对象免费桥接，数组会持有它们。
    let objects: Vec<&AnyObject> = colors
        .iter()
        .map(|color| unsafe { &*Retained::as_ptr(color).cast::<AnyObject>() })
        .collect();
    NSArray::from_slice(&objects)
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> CGRect {
    CGRect::new(CGPoint::new(x, y), CGSize::new(width, height))
}

fn place(layer: &CALayer, center: CGPoint, side: f64) {
    layer.setBounds(rect(0.0, 0.0, side, side));
    layer.setPosition(center);
    layer.setCornerRadius(side / 2.0);
}

/// 九张共用的一层：盘面圆线、盒体两端的深色条和斜向高光，压成一张 S×S 的位图。
/// 深色条在书脊的长边两端，所以横排竖排各画一张。
fn shell_image(side: f64, vertical: bool) -> Retained<UIImage> {
    let renderer = UIGraphicsImageRenderer::initWithSize(
        UIGraphicsImageRenderer::alloc(),
        CGSize::new(side, side),
    );
    let draw = RcBlock::new(move |_: NonNull<UIGraphicsImageRendererContext>| {
        let disc = 0.9 * side;
        let circle = UIBezierPath::bezierPathWithOvalInRect(rect(
            (side - disc) / 2.0,
            (side - disc) / 2.0,
            disc,
            disc,
        ));
        circle.setLineWidth(1.0);
        white(0.14).setStroke();
        circle.stroke();

        let cap = 22.0;
        let ends = if vertical {
            [rect(0.0, 0.0, cap, side), rect(side - cap, 0.0, cap, side)]
        } else {
            [rect(0.0, 0.0, side, cap), rect(0.0, side - cap, side, cap)]
        };
        let seams = if vertical {
            [
                rect(cap - 0.5, 0.0, 0.5, side),
                rect(side - cap, 0.0, 0.5, side),
            ]
        } else {
            [
                rect(0.0, cap - 0.5, side, 0.5),
                rect(0.0, side - cap, side, 0.5),
            ]
        };
        black(0.35).setFill();
        for end in ends {
            UIBezierPath::bezierPathWithRect(end).fill();
        }
        white(0.12).setFill();
        for seam in seams {
            UIBezierPath::bezierPathWithRect(seam).fill();
        }

        // 35° 的一道光，从透明到 10% 白再回到透明，横在左上三分之一。
        let width = 0.35 * side;
        let slices = 48;
        let angle = 35.0_f64.to_radians();
        for slice in 0..slices {
            let u = (f64::from(slice) + 0.5) / f64::from(slices);
            white(0.10 * (1.0 - (2.0 * u - 1.0).abs())).setFill();
            let band = UIBezierPath::bezierPathWithRect(rect(
                -width / 2.0 + width * f64::from(slice) / f64::from(slices),
                -side,
                width / f64::from(slices) + 0.3,
                2.0 * side,
            ));
            band.applyTransform(objc2_core_foundation::CGAffineTransform {
                a: angle.cos(),
                b: angle.sin(),
                c: -angle.sin(),
                d: angle.cos(),
                tx: 0.3 * side,
                ty: 0.3 * side,
            });
            band.fill();
        }
    });
    // SAFETY: 画图的块在这次调用里同步跑完。
    unsafe { renderer.imageWithActions(RcBlock::as_ptr(&draw)) }
}

fn set_text(label: &UILabel, text: &str, size: f64, paper: &UIColor) {
    let font = UIFont::monospacedSystemFontOfSize_weight(size, unsafe { UIFontWeightMedium });
    // 书脊横跨封面的亮处和暗处，paper 色正是封面最亮的那层，在亮处会糊掉；书脊改用白字加阴影。阴影烘进文字位图，拖动时不另算。
    let text = objc2_foundation::NSMutableAttributedString::from_attributed_nsstring(&attributed(
        text, &font, paper, 0.6,
    ));
    let shadow = objc2_ui_kit::NSShadow::new();
    shadow.setShadowOffset(CGSize::new(0.0, 0.5));
    shadow.setShadowBlurRadius(3.0);
    let ink = UIColor::colorWithWhite_alpha(0.0, 0.5);
    // SAFETY: NSShadow 的 shadowColor 在 UIKit 里是 UIColor；属性值是 NSShadow。
    unsafe {
        shadow.setShadowColor(Some(&ink));
        text.addAttribute_value_range(
            objc2_ui_kit::NSShadowAttributeName,
            &shadow,
            objc2_foundation::NSRange::new(0, text.length()),
        );
    }
    label.setAttributedText(Some(&text));
    label.sizeToFit();
}

/// 一张唱片。容器是按钮：VoiceOver 拿它当一个元素，触摸全交给舞台上的手势。
struct Disc {
    station: &'static Station,
    button: Retained<UIButton>,
    shadow: Retained<UIView>,
    content: Retained<UIView>,
    cover: Retained<UIImageView>,
    shell: Retained<UIImageView>,
    glare: Retained<CAGradientLayer>,
    ring: Retained<CALayer>,
    hub: Retained<CALayer>,
    axle: Retained<CAGradientLayer>,
    dots: [Retained<CALayer>; 3],
    status: Retained<UILabel>,
    spine: Retained<UIView>,
    number: Retained<UILabel>,
    name: Retained<UILabel>,
    bars: Retained<UIView>,
    dim: Retained<UIView>,
}

impl Disc {
    fn new(station: &'static Station, mtm: MainThreadMarker) -> Self {
        let button = UIButton::new(mtm);
        button.setClipsToBounds(true);
        let layer = button.layer();
        layer.setCornerCurve(unsafe { kCACornerCurveContinuous });
        layer.setBorderWidth(0.5);
        layer.setBorderColor(Some(&*unsafe { white(0.16).CGColor() }));
        button.setAccessibilityLabel(Some(&NSString::from_str(&tr(station.name))), mtm);
        button.setAccessibilityHint(Some(&NSString::from_str(&tr(station.description))), mtm);

        let shadow = UIView::new(mtm);
        shadow.setUserInteractionEnabled(false);
        let shadow_layer = shadow.layer();
        shadow_layer.setShadowColor(Some(&*unsafe { UIColor::blackColor().CGColor() }));
        shadow_layer.setShadowRadius(24.0);
        shadow_layer.setShadowOffset(CGSize::new(0.0, 12.0));
        shadow_layer.setShadowOpacity(0.0);

        let content = UIView::new(mtm);
        content.setUserInteractionEnabled(false);
        let cover = cover_image(station, mtm);
        let shell = UIImageView::new(mtm);
        content.addSubview(&cover);
        content.addSubview(&shell);

        let glare = CAGradientLayer::new();
        glare.setType(unsafe { kCAGradientLayerConic });
        glare.setStartPoint(CGPoint::new(0.5, 0.5));
        glare.setEndPoint(CGPoint::new(0.5, 0.0));
        unsafe {
            glare.setColors(Some(&cg_colors(&[
                white(0.0),
                white(0.07),
                white(0.0),
                white(0.07),
                white(0.0),
            ])))
        };
        glare.setMasksToBounds(true);
        let ring = CALayer::new();
        ring.setBackgroundColor(Some(&*unsafe { black(0.55).CGColor() }));
        ring.setBorderWidth(1.0);
        ring.setBorderColor(Some(&*unsafe { white(0.18).CGColor() }));
        let hub = CALayer::new();
        hub.setBackgroundColor(Some(&*unsafe { color(0x0B0B0C).CGColor() }));
        hub.setBorderWidth(0.5);
        hub.setBorderColor(Some(&*unsafe { white(0.25).CGColor() }));
        let axle = CAGradientLayer::new();
        axle.setType(unsafe { kCAGradientLayerRadial });
        axle.setStartPoint(CGPoint::new(0.5, 0.5));
        axle.setEndPoint(CGPoint::new(1.0, 1.0));
        unsafe { axle.setColors(Some(&cg_colors(&[color(0x4A4A4E), color(0x161618)]))) };
        axle.setMasksToBounds(true);
        let dots = [(); 3].map(|_| {
            let dot = CALayer::new();
            dot.setBackgroundColor(Some(&*unsafe { white(0.32).CGColor() }));
            hub.addSublayer(&dot);
            dot
        });
        hub.addSublayer(&axle);
        let content_layer = content.layer();
        content_layer.addSublayer(&glare);
        content_layer.addSublayer(&ring);
        content_layer.addSublayer(&hub);

        let status = UILabel::new(mtm);
        content.addSubview(&status);
        button.addSubview(&content);

        let spine = UIView::new(mtm);
        spine.setUserInteractionEnabled(false);
        let number = UILabel::new(mtm);
        let name = UILabel::new(mtm);
        let white = UIColor::whiteColor();
        set_text(
            &number,
            &format!("N°{:02}", station.cover.number),
            10.0,
            &white,
        );
        set_text(&name, &tr(station.name).to_uppercase(), 10.0, &white);
        name.setLineBreakMode(objc2_ui_kit::NSLineBreakMode::ByTruncatingTail);
        number.setAlpha(0.85);
        name.setAlpha(0.85);
        let bars = UIView::new(mtm);
        bars.setBounds(rect(0.0, 0.0, 14.0, 10.0));
        for index in 0..3 {
            let bar = UIView::new(mtm);
            bar.setBackgroundColor(Some(&white));
            bar.layer().setAnchorPoint(CGPoint::new(0.5, 1.0));
            bar.layer().setCornerRadius(1.0);
            bar.setFrame(rect(f64::from(index) * 5.0, 0.0, 3.0, 10.0));
            bar.setAlpha(0.85);
            bars.addSubview(&bar);
        }
        spine.addSubview(&number);
        spine.addSubview(&name);
        spine.addSubview(&bars);
        button.addSubview(&spine);

        let dim = UIView::new(mtm);
        dim.setUserInteractionEnabled(false);
        dim.setBackgroundColor(Some(&UIColor::blackColor()));
        button.addSubview(&dim);
        Self {
            station,
            button,
            shadow,
            content,
            cover,
            shell,
            glare,
            ring,
            hub,
            axle,
            dots,
            status,
            spine,
            number,
            name,
            bars,
            dim,
        }
    }

    /// 内容层固定 S×S，永不缩放；只在窗口尺寸变了时重摆。
    fn shape(&self, side: f64, shell: &UIImage) {
        self.content.setBounds(rect(0.0, 0.0, side, side));
        self.cover.setFrame(rect(0.0, 0.0, side, side));
        self.shell.setFrame(rect(0.0, 0.0, side, side));
        self.shell.setImage(Some(shell));
        let center = CGPoint::new(side / 2.0, side / 2.0);
        place(&self.glare, center, 0.9 * side);
        place(&self.ring, center, 0.19 * side);
        let hub = 0.125 * side;
        place(&self.hub, center, hub);
        let middle = CGPoint::new(hub / 2.0, hub / 2.0);
        place(&self.axle, middle, 0.045 * side);
        let radius = (0.045 * side / 2.0 + hub / 2.0) / 2.0;
        for (index, dot) in self.dots.iter().enumerate() {
            let angle = index as f64 * 2.0 * PI / 3.0 - PI / 2.0;
            place(
                dot,
                CGPoint::new(
                    middle.x + radius * angle.cos(),
                    middle.y + radius * angle.sin(),
                ),
                3.0,
            );
        }
        self.place_status(side);
        // 台名只占盘心右边那一段，放不下就截断。
        let room = (side - 16.0) / 2.0 - 0.095 * side - 14.0 - 8.0;
        let natural = self.name.intrinsicContentSize();
        self.name
            .setBounds(rect(0.0, 0.0, natural.width.min(room), natural.height));
    }

    /// 状态小字在封面右上角那根细线下方，右对齐（封面按 342pt 排：边距 21，细线在 36）。
    fn place_status(&self, side: f64) {
        let scale = side / 342.0;
        let size = self.status.bounds().size;
        self.status.setFrame(rect(
            side - 21.0 * scale - size.width,
            42.0 * scale,
            size.width,
            size.height,
        ));
    }
}

#[derive(Clone, Copy)]
enum Intro {
    /// 等第一帧拿到版面再开始计时。
    Pending,
    /// 开始的时刻，和入场时屏幕里看得见的首尾两张：只有它们做桶形。
    Running(f64, (usize, usize)),
}

#[derive(Clone, Copy)]
struct Touch {
    began: f64,
    point: CGPoint,
    hit: Option<usize>,
    pressed_open: bool,
    /// 开始拖动时的焦点和手指在主轴上的位置。
    drag: Option<(f64, f64)>,
    last: (f64, f64),
    velocity: f64,
    /// 按在分组索引上：此刻手指下的那组。
    group: Option<usize>,
    /// 按下时截住了正在甩的焦点。
    caught: bool,
}

/// 超过 20 个台时贴着尾侧的分组索引。按钮只给 VoiceOver 用，触摸由舞台的手势处理。
struct Index {
    strip: Retained<UIView>,
    groups: Vec<Section>,
}

/// 索引上的一组：从第 `first` 个台起的 `count` 个台。
struct Section {
    first: usize,
    count: usize,
    name: String,
    button: Retained<UIButton>,
    label: Retained<UILabel>,
}

struct Model {
    focus: f64,
    velocity: f64,
    spring: Option<(f64, (f64, f64))>,
    opening: f64,
    opening_velocity: f64,
    intro: Option<Intro>,
    shown: bool,
    touch: Option<Touch>,
    detent: i64,
    front: Option<usize>,
    last_frame: f64,
    snapshot: Option<Snapshot>,
    /// 现在转着的那张和它的角速度（弧度每秒）。
    spin: Option<(usize, f64)>,
}

pub struct StageState {
    stations: Vec<&'static Station>,
    shelf: Retained<UIView>,
    /// 长条两端的渐隐遮罩，只在放不下时挂到 shelf 上。
    fade: Retained<CAGradientLayer>,
    index: Option<Index>,
    discs: Vec<Disc>,
    geometry: Cell<Option<Geometry>>,
    model: RefCell<Model>,
    link: RefCell<Option<Retained<CADisplayLink>>>,
    observer: RefCell<Option<Retained<ProtocolObject<dyn NSObjectProtocol>>>>,
    selection: RefCell<Option<Retained<UISelectionFeedbackGenerator>>>,
    impact: RefCell<
        Option<(
            Retained<UIImpactFeedbackGenerator>,
            Retained<UIImpactFeedbackGenerator>,
        )>,
    >,
}

impl Drop for StageState {
    fn drop(&mut self) {
        if let Some(observer) = self.observer.borrow_mut().take() {
            unsafe { NSNotificationCenter::defaultCenter().removeObserver(observer.as_ref()) };
        }
    }
}

define_class!(
    #[unsafe(super(UIView))]
    #[thread_kind = MainThreadOnly]
    #[name = "LectioDiscStage"]
    #[ivars = StageState]
    pub struct DiscStage;

    impl DiscStage {
        #[unsafe(method(layoutSubviews))]
        fn layout_subviews(&self) {
            let _: () = unsafe { msg_send![super(self), layoutSubviews] };
            self.measure();
        }

        #[unsafe(method(didMoveToWindow))]
        fn did_move_to_window(&self) {
            let _: () = unsafe { msg_send![super(self), didMoveToWindow] };
            if self.window().is_some() {
                self.appear();
            } else if let Some(link) = self.ivars().link.borrow_mut().take() {
                link.invalidate();
            }
        }

        #[unsafe(method(tick:))]
        fn tick(&self, link: &CADisplayLink) {
            let animating = self.step(link.targetTimestamp());
            self.lay_out();
            if !animating {
                link.setPaused(true);
            }
        }

        #[unsafe(method(pressed:))]
        fn pressed(&self, press: &UILongPressGestureRecognizer) {
            self.touch(press.state(), press.locationInView(Some(self)));
        }
    }
);

pub fn page(
    stations: Vec<&'static Station>,
    snapshot: Option<&Snapshot>,
    mtm: MainThreadMarker,
) -> (Retained<UIViewController>, Retained<DiscStage>) {
    let shelf = UIView::new(mtm);
    let mut perspective = unsafe { objc2_quartz_core::CATransform3DIdentity };
    perspective.m34 = -1.0 / 400.0;
    shelf.layer().setSublayerTransform(perspective);
    let discs: Vec<Disc> = stations
        .iter()
        .map(|station| Disc::new(station, mtm))
        .collect();
    let fade = CAGradientLayer::new();
    let index = (stations.len() > 20).then(|| {
        let strip = UIView::new(mtm);
        let mut groups = Vec::new();
        for (index, station) in stations.iter().enumerate() {
            if index > 0 && stations[index - 1].group == station.group {
                continue;
            }
            let count = stations[index..]
                .iter()
                .take_while(|next| next.group == station.group)
                .count();
            let name = tr(group_name(station.group));
            let button = UIButton::new(mtm);
            button.setAccessibilityLabel(Some(&NSString::from_str(&name)), mtm);
            let label = UILabel::new(mtm);
            label.setNumberOfLines(0);
            label.setTextAlignment(objc2_ui_kit::NSTextAlignment::Center);
            label.setUserInteractionEnabled(false);
            button.addSubview(&label);
            strip.addSubview(&button);
            groups.push(Section {
                first: index,
                count,
                name: name.to_uppercase(),
                button,
                label,
            });
        }
        Index { strip, groups }
    });
    for disc in &discs {
        shelf.addSubview(&disc.shadow);
        shelf.addSubview(&disc.button);
    }
    let last = NSUserDefaults::standardUserDefaults()
        .stringForKey(&NSString::from_str(LAST_STATION))
        .map(|id| id.to_string());
    // 静止时总有一张开着：正在播的台 > 上次听的台 > 第一个台。
    let focus = snapshot
        .map(|snapshot| station_index(&stations, snapshot.station))
        .or_else(|| {
            stations
                .iter()
                .position(|station| Some(station.id) == last.as_deref())
        })
        .unwrap_or(0) as f64;
    let stage = DiscStage::alloc(mtm).set_ivars(StageState {
        stations,
        shelf,
        fade,
        index,
        discs,
        geometry: Cell::new(None),
        model: RefCell::new(Model {
            focus,
            velocity: 0.0,
            spring: None,
            opening: 1.0,
            opening_velocity: 0.0,
            intro: None,
            shown: false,
            touch: None,
            detent: focus as i64,
            front: None,
            last_frame: 0.0,
            snapshot: None,
            spin: None,
        }),
        link: RefCell::new(None),
        observer: RefCell::new(None),
        selection: RefCell::new(None),
        impact: RefCell::new(None),
    });
    let stage: Retained<DiscStage> = unsafe { msg_send![super(stage), init] };
    stage.setBackgroundColor(Some(&UIColor::systemBackgroundColor()));
    stage.addSubview(&stage.ivars().shelf);
    if let Some(index) = &stage.ivars().index {
        stage.addSubview(&index.strip);
        for &Section {
            first, ref button, ..
        } in &index.groups
        {
            let weak = Weak::from(&*stage);
            button.addAction_forControlEvents(
                &action(
                    move || {
                        if let Some(stage) = weak.load() {
                            stage.spring_to(first as f64, PRESS);
                        }
                    },
                    mtm,
                ),
                UIControlEvents::PrimaryActionTriggered,
            );
        }
    }

    let press = unsafe {
        UILongPressGestureRecognizer::initWithTarget_action(
            UILongPressGestureRecognizer::alloc(mtm),
            Some(&stage),
            Some(sel!(pressed:)),
        )
    };
    press.setMinimumPressDuration(0.0);
    press.setAllowableMovement(10_000.0);
    press.setDelaysTouchesBegan(true);
    stage.addGestureRecognizer(&press);

    for (index, disc) in stage.ivars().discs.iter().enumerate() {
        let weak = Weak::from(&*stage);
        let station = disc.station;
        disc.button.addAction_forControlEvents(
            &action(
                move || {
                    if let Some(stage) = weak.load() {
                        stage.spring_to(index as f64, PRESS);
                        emit(Event::Play(station));
                    }
                },
                mtm,
            ),
            UIControlEvents::PrimaryActionTriggered,
        );
    }

    let weak = Weak::from(&*stage);
    let refresh = RcBlock::new(move |_: NonNull<NSNotification>| {
        if let Some(stage) = weak.load() {
            stage.apply_motion();
        }
    });
    let observer = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(UIApplicationDidBecomeActiveNotification),
            None,
            Some(&NSOperationQueue::mainQueue()),
            &refresh,
        )
    };
    stage.ivars().observer.replace(Some(observer));
    stage.update(snapshot);

    let controller = UIViewController::new(mtm);
    controller.setView(Some(&stage));
    (controller, stage)
}

impl DiscStage {
    pub fn update(&self, snapshot: Option<&Snapshot>) {
        let previous = self.ivars().model.borrow_mut().snapshot.take();
        self.ivars().model.borrow_mut().snapshot = snapshot.cloned();
        let station = snapshot.map(|snapshot| snapshot.station);
        let station_changed = previous.as_ref().map(|previous| previous.station.id)
            != station.map(|station| station.id);
        let status_changed = previous
            .as_ref()
            .map(|previous| (previous.status, previous.wants_play))
            != snapshot.map(|snapshot| (snapshot.status, snapshot.wants_play));
        if !station_changed && !status_changed {
            return;
        }
        if let Some(station) = station
            && station_changed
        {
            // SAFETY: 存的是 NSString。
            unsafe {
                NSUserDefaults::standardUserDefaults().setObject_forKey(
                    Some(&NSString::from_str(station.id)),
                    &NSString::from_str(LAST_STATION),
                )
            };
            // 迷你条、线控换了台：手指不在屏上时焦点弹过去。
            let idle = {
                let model = self.ivars().model.borrow();
                model.touch.is_none() && model.intro.is_none()
            };
            let index = station_index(&self.ivars().stations, station) as f64;
            if idle {
                self.spring_to(index, PRESS);
            }
        }
        for disc in &self.ivars().discs {
            let current = snapshot.filter(|snapshot| snapshot.station.id == disc.station.id);
            let text = match current.map(|snapshot| snapshot.status) {
                Some(Status::Playing) => "● ON AIR".to_owned(),
                Some(Status::Connecting) => "CONNECTING".to_owned(),
                Some(Status::Paused) => "PAUSED".to_owned(),
                Some(Status::Interrupted) => {
                    tr(status_message(Status::Interrupted).unwrap_or("")).to_uppercase()
                }
                None => String::new(),
            };
            set_text(&disc.status, &text, 9.0, &color(disc.station.cover.paper));
            disc.status.setHidden(current.is_none());
            if let Some(geometry) = self.ivars().geometry.get() {
                disc.place_status(geometry.side);
            }
            let playing = current.is_some_and(|snapshot| snapshot.wants_play);
            let value = playing.then(|| NSString::from_str(&tr("Now Playing")));
            disc.button
                .setAccessibilityValue(value.as_deref(), disc.button.mtm());
        }
        self.apply_motion();
        self.lay_out();
    }

    fn measure(&self) {
        let insets = self.safeAreaInsets();
        // 迷你条的位置始终留着。标签栏的迷你条不算进安全区（模拟器实测：出现前后 insets 都是 116/83），
        // 它高约 59pt，自己让出来，在不在播版面都一样。
        let reserve = 60.0;
        let bounds = self.bounds().size;
        if bounds.width <= 0.0 || bounds.height <= 0.0 {
            return;
        }
        let geometry = geometry(
            &self.ivars().stations,
            bounds,
            insets.top + 8.0,
            insets.bottom + reserve + 8.0,
            insets.left,
            insets.right,
        );
        self.ivars().shelf.setFrame(self.bounds());
        let previous = self.ivars().geometry.replace(Some(geometry));
        let reshaped = previous.is_none_or(|previous| {
            previous.side != geometry.side || previous.vertical != geometry.vertical
        });
        if previous.is_none_or(|previous| previous.scrolls != geometry.scrolls) {
            let fade = &self.ivars().fade;
            // SAFETY: 遮罩层只挂在这一个层上。
            unsafe {
                self.ivars()
                    .shelf
                    .layer()
                    .setMask(geometry.scrolls.then_some(&**fade))
            };
        }
        if let Some(index) = &self.ivars().index {
            index.strip.setHidden(!geometry.indexed);
            if reshaped {
                // 竖排时索引是一条竖栏：中文一字一行竖着写，拉丁字母转 90° 顺着栏写。
                let font =
                    UIFont::monospacedSystemFontOfSize_weight(9.0, unsafe { UIFontWeightMedium });
                for Section { name, label, .. } in &index.groups {
                    let upright = geometry.vertical && !name.chars().any(|c| c.is_ascii());
                    let text = if upright {
                        name.chars()
                            .map(String::from)
                            .collect::<Vec<_>>()
                            .join("\n")
                    } else {
                        name.clone()
                    };
                    let kern = if upright { 0.0 } else { 0.6 };
                    label.setAttributedText(Some(&attributed(
                        &text,
                        &font,
                        &UIColor::labelColor(),
                        kern,
                    )));
                    label.setTransform(objc2_core_foundation::CGAffineTransform {
                        a: 1.0,
                        b: 0.0,
                        c: 0.0,
                        d: 1.0,
                        tx: 0.0,
                        ty: 0.0,
                    });
                    label.sizeToFit();
                    if geometry.vertical && !upright {
                        label.setTransform(objc2_core_foundation::CGAffineTransform {
                            a: 0.0,
                            b: 1.0,
                            c: -1.0,
                            d: 0.0,
                            tx: 0.0,
                            ty: 0.0,
                        });
                    }
                }
            }
        }
        if reshaped {
            let shell = shell_image(geometry.side, geometry.vertical);
            for disc in &self.ivars().discs {
                disc.shape(geometry.side, &shell);
            }
        }
        self.lay_out();
    }

    fn appear(&self) {
        let reduce = UIAccessibilityIsReduceMotionEnabled();
        let first = {
            let mut model = self.ivars().model.borrow_mut();
            let first = !model.shown;
            model.shown = true;
            if first && !reduce {
                model.intro = Some(Intro::Pending);
                model.opening = 0.0;
                model.opening_velocity = 0.0;
            }
            first
        };
        let link =
            unsafe { CADisplayLink::displayLinkWithTarget_selector(self.as_ref(), sel!(tick:)) };
        link.setPreferredFrameRateRange(CAFrameRateRange {
            minimum: 80.0,
            maximum: 120.0,
            preferred: 120.0,
        });
        unsafe { link.addToRunLoop_forMode(&NSRunLoop::mainRunLoop(), NSRunLoopCommonModes) };
        self.ivars().model.borrow_mut().last_frame = CACurrentMediaTime();
        if let Some(old) = self.ivars().link.replace(Some(link)) {
            old.invalidate();
        }
        let mtm = self.mtm();
        *self.ivars().selection.borrow_mut() =
            Some(UISelectionFeedbackGenerator::feedbackGeneratorForView(self));
        *self.ivars().impact.borrow_mut() = Some((
            UIImpactFeedbackGenerator::feedbackGeneratorWithStyle_forView(
                UIImpactFeedbackStyle::Medium,
                self,
            ),
            UIImpactFeedbackGenerator::feedbackGeneratorWithStyle_forView(
                UIImpactFeedbackStyle::Light,
                self,
            ),
        ));
        if !first || reduce {
            // 回到标签页只淡入；减弱动态效果时入场也只是淡入。
            self.setAlpha(0.0);
            let shown = self.retain();
            let animations = RcBlock::new(move || shown.setAlpha(1.0));
            UIView::animateWithDuration_delay_options_animations_completion(
                if first { 0.25 } else { 0.3 },
                0.0,
                UIViewAnimationOptions::CurveEaseOut | UIViewAnimationOptions::AllowUserInteraction,
                &animations,
                None,
                mtm,
            );
        }
        self.apply_motion();
        self.lay_out();
    }

    fn wake(&self) {
        if let Some(link) = self.ivars().link.borrow().as_ref()
            && link.isPaused()
        {
            self.ivars().model.borrow_mut().last_frame = CACurrentMediaTime();
            link.setPaused(false);
        }
    }

    fn spring_to(&self, index: f64, spring: (f64, f64)) {
        let reduce = UIAccessibilityIsReduceMotionEnabled();
        self.ivars().model.borrow_mut().spring = Some((
            index,
            if reduce && (spring == RELEASE || spring == FLING) {
                RELEASE_REDUCED
            } else {
                spring
            },
        ));
        self.wake();
    }

    fn step(&self, now: f64) -> bool {
        if self.ivars().geometry.get().is_none() {
            return true;
        }
        let mut model = self.ivars().model.borrow_mut();
        let dt = (now - model.last_frame).clamp(0.0, 1.0 / 30.0);
        model.last_frame = now;
        let mut animating = false;
        match model.intro {
            Some(Intro::Pending) => {
                let geometry = self.ivars().geometry.get().expect("checked above");
                let (slots, ..) = stack(&self.ivars().stations, geometry, model.focus, 0.0);
                let shown: Vec<usize> = (0..slots.len())
                    .filter(|&index| {
                        let Slot { size, along, .. } = slots[index];
                        along + size / 2.0 > geometry.start
                            && along - size / 2.0 < geometry.start + geometry.length
                    })
                    .collect();
                let first = shown.first().copied().unwrap_or(0);
                let last = shown.last().copied().unwrap_or(slots.len() - 1);
                model.intro = Some(Intro::Running(now, (first, last)));
                animating = true;
            }
            Some(Intro::Running(start, (first, last))) => {
                let elapsed = now - start;
                if elapsed >= 0.8 {
                    let (opening, velocity) =
                        spring_step(model.opening, model.opening_velocity, 1.0, OPENING, dt);
                    model.opening = opening;
                    model.opening_velocity = velocity;
                }
                let widest = (last - first) as f64 / 2.0;
                let (_, _, stagger) = pacing(widest);
                if elapsed > 0.22 + stagger * widest + 0.6
                    && settled(model.opening, model.opening_velocity, 1.0)
                {
                    model.intro = None;
                    model.opening = 1.0;
                    model.opening_velocity = 0.0;
                } else {
                    animating = true;
                }
            }
            None => {}
        }
        if let Some((target, constants)) = model.spring {
            let (focus, velocity) = spring_step(model.focus, model.velocity, target, constants, dt);
            if settled(focus, velocity, target) {
                model.focus = target;
                model.velocity = 0.0;
                model.spring = None;
            } else {
                model.focus = focus;
                model.velocity = velocity;
                animating = true;
            }
        }
        animating
    }

    /// 主轴上这一点落在分组索引的哪一组：索引沿主轴按台数等比例分段。
    fn group_at(&self, geometry: Geometry, main: f64) -> usize {
        let Some(index) = &self.ivars().index else {
            return 0;
        };
        let count = self.ivars().stations.len() as f64;
        let station = ((main - geometry.start) / geometry.length * count).clamp(0.0, count - 1.0);
        index
            .groups
            .iter()
            .rposition(|section| section.first as f64 <= station)
            .unwrap_or(0)
    }

    fn jump_to_group(&self, group: usize) {
        let Some(index) = &self.ivars().index else {
            return;
        };
        let first = index.groups[group].first;
        if let Some(selection) = self.ivars().selection.borrow().as_ref() {
            selection.selectionChanged();
        }
        self.ivars().model.borrow_mut().detent = first as i64;
        self.spring_to(first as f64, PRESS);
    }

    fn finish_intro(&self) {
        let mut model = self.ivars().model.borrow_mut();
        if model.intro.take().is_some() {
            model.opening = 1.0;
            model.opening_velocity = 0.0;
        }
    }

    fn touch(&self, state: UIGestureRecognizerState, point: CGPoint) {
        let Some(geometry) = self.ivars().geometry.get() else {
            return;
        };
        let main = if geometry.vertical { point.y } else { point.x };
        let now = CACurrentMediaTime();
        let reduce = UIAccessibilityIsReduceMotionEnabled();
        match state {
            UIGestureRecognizerState::Began => {
                // 入场中按下就直接跳到入场结束的版面，再按那个版面找按中的是哪张。
                self.finish_intro();
                self.lay_out();
                let touch = Touch {
                    began: now,
                    point,
                    hit: None,
                    pressed_open: false,
                    drag: None,
                    last: (now, main),
                    velocity: 0.0,
                    group: None,
                    caught: false,
                };
                let on_index = self.ivars().index.as_ref().is_some_and(|index| {
                    let frame = index.strip.frame();
                    !index.strip.isHidden()
                        && point.x >= frame.origin.x - 12.0
                        && point.x <= frame.origin.x + frame.size.width + 12.0
                        && point.y >= frame.origin.y - 12.0
                        && point.y <= frame.origin.y + frame.size.height + 12.0
                });
                if on_index {
                    let group = self.group_at(geometry, main);
                    self.ivars().model.borrow_mut().touch = Some(Touch {
                        group: Some(group),
                        ..touch
                    });
                    self.jump_to_group(group);
                    return;
                }
                // 按住正在甩的焦点就停在原处，像按住在减速的列表；这一下不算点按。
                // 甩的弹簧收尾很长，离目标不到半张时已经停在那张上了，照常按。
                let caught = {
                    let mut model = self.ivars().model.borrow_mut();
                    let focus = model.focus;
                    let flinging = model.spring.is_some_and(|(target, spring)| {
                        spring == FLING && (target - focus).abs() > 0.5
                    });
                    if flinging {
                        model.spring = None;
                        model.velocity = 0.0;
                    }
                    flinging
                };
                // 长条里被遮住的那些不接受按压。
                let within = !geometry.scrolls
                    || (main >= geometry.start && main <= geometry.start + geometry.length);
                // 按在缝里也算按中最近的那张：缝最宽 14pt，落空会显得没反应。
                let hit = self
                    .ivars()
                    .discs
                    .iter()
                    .enumerate()
                    .filter_map(|(index, disc)| {
                        let frame = disc.button.frame();
                        let (along, from, size, across, cross_from, cross_size) =
                            if geometry.vertical {
                                (
                                    point.y,
                                    frame.origin.y,
                                    frame.size.height,
                                    point.x,
                                    frame.origin.x,
                                    frame.size.width,
                                )
                            } else {
                                (
                                    point.x,
                                    frame.origin.x,
                                    frame.size.width,
                                    point.y,
                                    frame.origin.y,
                                    frame.size.height,
                                )
                            };
                        let inside = across >= cross_from && across <= cross_from + cross_size;
                        let distance = (from - along).max(along - (from + size)).max(0.0);
                        (inside && distance <= GROUP_GAP / 2.0).then_some((index, distance))
                    })
                    .min_by(|a, b| a.1.total_cmp(&b.1))
                    .map(|(index, _)| index)
                    .filter(|_| within && !caught);
                let focus = self.ivars().model.borrow().focus;
                let open = focus.round() as usize;
                let pressed_open = hit == Some(open);
                self.ivars().model.borrow_mut().touch = Some(Touch {
                    hit,
                    pressed_open,
                    caught,
                    ..touch
                });
                if let Some(index) = hit {
                    if pressed_open {
                        if let Some((medium, light)) = self.ivars().impact.borrow().as_ref() {
                            medium.prepare();
                            light.prepare();
                        }
                        if !reduce {
                            let disc = &self.ivars().discs[index];
                            spring(&disc.button, 0.97, 0.0);
                            spring(&disc.shadow, 0.97, 0.0);
                        }
                    } else {
                        if let Some(selection) = self.ivars().selection.borrow().as_ref() {
                            selection.selectionChanged();
                        }
                        self.ivars().model.borrow_mut().detent = index as i64;
                        self.spring_to(index as f64, PRESS);
                    }
                }
                self.lay_out();
            }
            UIGestureRecognizerState::Changed => {
                let scrubbed = self
                    .ivars()
                    .model
                    .borrow()
                    .touch
                    .and_then(|touch| touch.group);
                if let Some(previous) = scrubbed {
                    let group = self.group_at(geometry, main);
                    if group != previous {
                        if let Some(touch) = self.ivars().model.borrow_mut().touch.as_mut() {
                            touch.group = Some(group);
                        }
                        self.jump_to_group(group);
                    }
                    return;
                }
                let (crossed, release_press) = {
                    let mut model = self.ivars().model.borrow_mut();
                    let current = model.focus;
                    let Some(touch) = model.touch.as_mut() else {
                        return;
                    };
                    let dt = now - touch.last.0;
                    if dt > 0.0 {
                        let instant = (main - touch.last.1) / dt;
                        touch.velocity = 0.6 * instant + 0.4 * touch.velocity;
                    }
                    touch.last = (now, main);
                    let moved = (point.x - touch.point.x).hypot(point.y - touch.point.y);
                    let mut release_press = None;
                    if touch.drag.is_none() && moved > 4.0 {
                        touch.drag = Some((current, main));
                        if touch.pressed_open {
                            release_press = touch.hit;
                        }
                    }
                    let Some((base, origin)) = touch.drag else {
                        return;
                    };
                    let stations = &self.ivars().stations;
                    let raw = focus_at(
                        stations,
                        offset_of(stations, base, geometry.thickness) + (main - origin),
                        geometry.thickness,
                    );
                    let focus = rubber_band(raw, (stations.len() - 1) as f64);
                    model.spring = None;
                    model.velocity = 0.0;
                    model.focus = focus;
                    let detent = focus.round() as i64;
                    let crossed = detent != model.detent;
                    model.detent = detent;
                    (crossed, release_press)
                };
                if let Some(index) = release_press
                    && !reduce
                {
                    let disc = &self.ivars().discs[index];
                    spring(&disc.button, 1.0, 0.35);
                    spring(&disc.shadow, 1.0, 0.35);
                }
                if crossed && let Some(selection) = self.ivars().selection.borrow().as_ref() {
                    selection.selectionChanged();
                }
                self.lay_out();
            }
            _ => {
                let ended = state == UIGestureRecognizerState::Ended;
                let Some(touch) = self.ivars().model.borrow_mut().touch.take() else {
                    return;
                };
                if touch.group.is_some() {
                    return;
                }
                if touch.pressed_open
                    && touch.drag.is_none()
                    && !reduce
                    && let Some(index) = touch.hit
                {
                    let disc = &self.ivars().discs[index];
                    spring(&disc.button, 1.0, 0.35);
                    spring(&disc.shadow, 1.0, 0.35);
                }
                if touch.drag.is_some() {
                    let (focus, step) = {
                        let model = self.ivars().model.borrow();
                        (model.focus, geometry.thickness + GAP)
                    };
                    // 最后 50ms 没动就当停下了。
                    let velocity = if now - touch.last.0 > 0.05 {
                        0.0
                    } else {
                        touch.velocity / step
                    };
                    let last = (self.ivars().stations.len() - 1) as f64;
                    let nearest = focus.round().clamp(0.0, last);
                    if !geometry.indexed {
                        let target = (focus + velocity * 0.15)
                            .round()
                            .clamp(nearest - 2.0, nearest + 2.0)
                            .clamp(0.0, last);
                        self.ivars().model.borrow_mut().velocity = velocity;
                        self.spring_to(target, RELEASE);
                        return;
                    }
                    // 长列表按系统列表的减速投影：0.5 秒能滑多远就停在那附近的整数上。
                    let target = (focus + velocity * 0.5).round().clamp(0.0, last);
                    let distance = (target - focus).abs();
                    if distance > 3.0 {
                        // 甩到首尾被夹住时初速度也跟着收，不冲过头。
                        let reach = 4.5 * distance;
                        self.ivars().model.borrow_mut().velocity = velocity.clamp(-reach, reach);
                        self.spring_to(target, FLING);
                    } else {
                        self.ivars().model.borrow_mut().velocity = velocity;
                        self.spring_to(target, RELEASE);
                    }
                    return;
                }
                if touch.caught {
                    let last = (self.ivars().stations.len() - 1) as f64;
                    let focus = self.ivars().model.borrow().focus;
                    self.spring_to(focus.round().clamp(0.0, last), RELEASE);
                    return;
                }
                let moved = (point.x - touch.point.x).hypot(point.y - touch.point.y);
                let tapped = ended && touch.pressed_open && moved < 8.0 && now - touch.began < 0.3;
                if let (true, Some(index)) = (tapped, touch.hit) {
                    self.play(index);
                }
            }
        }
    }

    /// 点按已开的盘：不是当前台就换过去开播，是当前台就播放、暂停切换。
    fn play(&self, index: usize) {
        let station = self.ivars().discs[index].station;
        let snapshot = self.ivars().model.borrow().snapshot.clone();
        let current = snapshot
            .as_ref()
            .filter(|snapshot| snapshot.station.id == station.id);
        let starting = current.is_none_or(|snapshot| !snapshot.wants_play);
        if let Some((medium, light)) = self.ivars().impact.borrow().as_ref() {
            if starting {
                medium.impactOccurredWithIntensity(0.8);
            } else {
                light.impactOccurredWithIntensity(0.6);
            }
        }
        emit(if current.is_some() {
            Event::Toggle
        } else {
            Event::Play(station)
        });
    }

    /// 盘心和反光的旋转、书脊上的均衡条，按 Snapshot 挂上去。系统在进后台、离开窗口时会移除动画，
    /// 所以出现时、回前台时和每次更新都来对一遍。
    fn apply_motion(&self) {
        let reduce = UIAccessibilityIsReduceMotionEnabled();
        let (snapshot, applied) = {
            let model = self.ivars().model.borrow();
            (model.snapshot.clone(), model.spin)
        };
        let desired = snapshot.as_ref().map(|snapshot| {
            let speed = match snapshot.status {
                _ if reduce => 0.0,
                Status::Connecting => 2.0 * PI / 5.4,
                Status::Playing => 2.0 * PI / 1.8,
                Status::Paused | Status::Interrupted => 0.0,
            };
            (
                station_index(&self.ivars().stations, snapshot.station),
                speed,
            )
        });
        let discs = &self.ivars().discs;
        match (applied, desired) {
            (Some((old, from)), Some((index, to))) if old == index => {
                let missing = to > 0.0
                    && unsafe {
                        discs[index]
                            .hub
                            .animationForKey(&NSString::from_str("spin"))
                    }
                    .is_none();
                if from != to {
                    turn(&discs[index].hub, from, to, true);
                    turn(
                        &discs[index].glare,
                        glare_speed(from),
                        glare_speed(to),
                        false,
                    );
                } else if missing {
                    turn(&discs[index].hub, to, to, true);
                    turn(&discs[index].glare, glare_speed(to), glare_speed(to), false);
                }
            }
            _ => {
                if let Some((old, from)) = applied {
                    turn(&discs[old].hub, from, 0.0, true);
                    turn(&discs[old].glare, glare_speed(from), 0.0, false);
                }
                if let Some((index, to)) = desired {
                    turn(&discs[index].hub, 0.0, to, true);
                    turn(&discs[index].glare, 0.0, glare_speed(to), false);
                }
            }
        }
        self.ivars().model.borrow_mut().spin = desired;
        let dancing = snapshot.as_ref().and_then(|snapshot| {
            (snapshot.status == Status::Playing && !reduce)
                .then(|| station_index(&self.ivars().stations, snapshot.station))
        });
        for (index, disc) in discs.iter().enumerate() {
            for (bar, bar_index) in disc.bars.subviews().iter().zip(0..) {
                let key = NSString::from_str("transform.scale.y");
                let running = unsafe { bar.layer().animationForKey(&key) }.is_some();
                if dancing == Some(index) && !running {
                    let animation = CABasicAnimation::animationWithKeyPath(Some(&key));
                    animation.setDuration([0.42, 0.55, 0.36][bar_index]);
                    animation.setAutoreverses(true);
                    animation.setRepeatCount(f32::INFINITY);
                    animation.setTimingFunction(Some(&CAMediaTimingFunction::functionWithName(
                        unsafe { kCAMediaTimingFunctionEaseInEaseOut },
                    )));
                    unsafe {
                        animation.setFromValue(Some(&NSNumber::new_f64(0.3)));
                        animation.setToValue(Some(&NSNumber::new_f64(1.0)));
                    }
                    bar.layer().addAnimation_forKey(&animation, Some(&key));
                } else if dancing != Some(index) && running {
                    bar.layer().removeAnimationForKey(&key);
                }
            }
        }
    }

    fn lay_out(&self) {
        let Some(geometry) = self.ivars().geometry.get() else {
            return;
        };
        let (focus, opening, intro, on_air, front) = {
            let model = self.ivars().model.borrow();
            let on_air = model.snapshot.as_ref().and_then(|snapshot| {
                matches!(snapshot.status, Status::Playing | Status::Connecting)
                    .then(|| station_index(&self.ivars().stations, snapshot.station))
            });
            let intro = match model.intro {
                Some(Intro::Pending) => Some((0.0, (0, self.ivars().stations.len() - 1))),
                Some(Intro::Running(start, shown)) => Some((model.last_frame - start, shown)),
                None => None,
            };
            (model.focus, model.opening, intro, on_air, model.front)
        };
        let Geometry {
            vertical,
            side,
            start,
            length,
            middle,
            trailing,
            ..
        } = geometry;
        let stations = &self.ivars().stations;
        let last = (stations.len() - 1) as f64;
        let nearest = focus.round().clamp(0.0, last) as usize;
        let (slots, before, after) = stack(stations, geometry, focus, opening);
        let center = start + length / 2.0;

        CATransaction::begin();
        CATransaction::setDisableActions(true);
        if geometry.scrolls {
            // 两端各一段 24pt 的渐隐，只在那一端有台被遮住时出现，随镜头平滑出现和消失。
            let fade = &self.ivars().fade;
            let bounds = self.bounds();
            fade.setFrame(bounds);
            let extent = if vertical {
                fade.setStartPoint(CGPoint::new(0.5, 0.0));
                fade.setEndPoint(CGPoint::new(0.5, 1.0));
                bounds.size.height
            } else {
                fade.setStartPoint(CGPoint::new(0.0, 0.5));
                fade.setEndPoint(CGPoint::new(1.0, 0.5));
                bounds.size.width
            };
            let head = 1.0 - (before / 24.0).clamp(0.0, 1.0);
            let tail = 1.0 - (after / 24.0).clamp(0.0, 1.0);
            let stops = [
                (0.0, head),
                (start, head),
                (start + 24.0, 1.0),
                (start + length - 24.0, 1.0),
                (start + length, tail),
                (extent, tail),
            ];
            let colors: Vec<_> = stops.iter().map(|&(_, alpha)| black(alpha)).collect();
            let locations: Vec<_> = stops
                .iter()
                .map(|&(at, _)| NSNumber::new_f64(at / extent))
                .collect();
            unsafe {
                fade.setColors(Some(&cg_colors(&colors)));
                fade.setLocations(Some(&NSArray::from_retained_slice(&locations)));
            }
        }
        if let Some(index) = &self.ivars().index
            && geometry.indexed
        {
            // 竖排贴右边缘、横排贴下边缘一条 20pt 宽的索引，每组按台数等比例占一段，标签顺着主轴写。
            let count = stations.len() as f64;
            let breadth = 20.0;
            let edge = trailing - 6.0 - breadth;
            index.strip.setFrame(if vertical {
                rect(edge, start, breadth, length)
            } else {
                rect(start, edge, length, breadth)
            });
            for &Section {
                first,
                count: members,
                ref button,
                ref label,
                ..
            } in &index.groups
            {
                let from = length * first as f64 / count;
                let size = length * members as f64 / count;
                let frame = if vertical {
                    rect(0.0, from, breadth, size)
                } else {
                    rect(from, 0.0, size, breadth)
                };
                button.setFrame(frame);
                label.setCenter(CGPoint::new(
                    frame.size.width / 2.0,
                    frame.size.height / 2.0,
                ));
                let current = (first..first + members).contains(&nearest);
                label.setAlpha(if current { 0.85 } else { 0.35 });
            }
        }
        if front != Some(nearest) {
            let disc = &self.ivars().discs[nearest];
            self.ivars().shelf.bringSubviewToFront(&disc.shadow);
            self.ivars().shelf.bringSubviewToFront(&disc.button);
            self.ivars().model.borrow_mut().front = Some(nearest);
        }
        for (index, disc) in self.ivars().discs.iter().enumerate() {
            let Slot {
                open,
                size: main,
                mut along,
            } = slots[index];
            let distance = index.abs_diff(nearest) as f64;
            let spine = side - 16.0 - 4.0 * (distance - 1.0).clamp(0.0, 2.0);
            let cross = spine + (side - spine) * open;

            // 入场：先是以看得见的那几张中间为轴的桶形，再压平成一排，最后开盘。桶形不跟焦点走，否则焦点在首尾时只往一边长。
            // 入场时看不见的直接放在最终位置，不出现。
            let mut alpha = 1.0;
            let mut transform = unsafe { objc2_quartz_core::CATransform3DIdentity };
            if let Some((_, (first, last_shown))) = intro
                && !(first..=last_shown).contains(&index)
            {
                alpha = 0.0;
            } else if let Some((elapsed, (first, last_shown))) = intro {
                let widest = (last_shown - first) as f64 / 2.0;
                let (delay, tilt, stagger) = pacing(widest);
                let d = index as f64 - (first + last_shown) as f64 / 2.0;
                let reach = d.abs();
                let theta = (d * tilt).clamp(-64.0, 64.0).to_radians();
                let radius = 143.0;
                let start_alpha = (1.0 - 0.22 * reach).max(0.1);
                let appear = bezier(
                    0.0,
                    0.0,
                    0.58,
                    1.0,
                    ((elapsed - delay * reach) / 0.25).clamp(0.0, 1.0),
                );
                let flatten = bezier(
                    0.22,
                    1.0,
                    0.36,
                    1.0,
                    ((elapsed - (0.22 + stagger * reach)) / 0.6).clamp(0.0, 1.0),
                );
                alpha = appear * (start_alpha + (1.0 - start_alpha) * flatten);
                let barrel = center + radius * theta.sin();
                along = barrel + (along - barrel) * flatten;
                let angle = theta * (1.0 - flatten);
                let depth = -radius * (1.0 - theta.cos()) * (1.0 - flatten);
                let scale = 0.9 + 0.1 * appear;
                transform = CATransform3D::new_translation(0.0, 0.0, depth);
                transform = if vertical {
                    transform.rotate(-angle, 1.0, 0.0, 0.0)
                } else {
                    transform.rotate(angle, 0.0, 1.0, 0.0)
                };
                transform = transform.scale(scale, scale, 1.0);
            }

            let (width, height, x, y) = if vertical {
                (cross, main, middle, along)
            } else {
                (main, cross, along, middle)
            };
            let bounds = rect(0.0, 0.0, width, height);
            let position = CGPoint::new(x, y);
            let radius = 12.0 + 6.0 * open;
            disc.button.setBounds(bounds);
            disc.button.setCenter(position);
            disc.button.setAlpha(alpha);
            disc.button.layer().setTransform(transform);
            disc.button.layer().setCornerRadius(radius);
            disc.content
                .setCenter(CGPoint::new(width / 2.0, height / 2.0));

            disc.shadow.setBounds(bounds);
            disc.shadow.setCenter(position);
            disc.shadow.layer().setTransform(transform);
            let shadow = 0.35 * open * alpha;
            disc.shadow.layer().setShadowOpacity(shadow as f32);
            if shadow > 0.0 {
                let path = UIBezierPath::bezierPathWithRoundedRect_cornerRadius(bounds, radius);
                disc.shadow.layer().setShadowPath(Some(&path.CGPath()));
            }

            // 书脊上的字：横条直接排，竖条转 90° 排。
            let (long, short) = if vertical {
                (width, height)
            } else {
                (height, width)
            };
            disc.spine.setBounds(rect(0.0, 0.0, long, short));
            disc.spine
                .setCenter(CGPoint::new(width / 2.0, height / 2.0));
            disc.spine.setTransform(if vertical {
                objc2_core_foundation::CGAffineTransform {
                    a: 1.0,
                    b: 0.0,
                    c: 0.0,
                    d: 1.0,
                    tx: 0.0,
                    ty: 0.0,
                }
            } else {
                objc2_core_foundation::CGAffineTransform {
                    a: 0.0,
                    b: -1.0,
                    c: 1.0,
                    d: 0.0,
                    tx: 0.0,
                    ty: 0.0,
                }
            });
            disc.spine.setAlpha(1.0 - smoothstep(0.0, 0.4, open));
            let playing = on_air == Some(index);
            let number = disc.number.bounds().size;
            disc.number
                .setCenter(CGPoint::new(14.0 + number.width / 2.0, short / 2.0));
            disc.number.setHidden(playing);
            disc.bars.setCenter(CGPoint::new(14.0 + 7.0, short / 2.0));
            disc.bars.setHidden(!playing);
            let name = disc.name.bounds().size;
            disc.name
                .setCenter(CGPoint::new(long - 14.0 - name.width / 2.0, short / 2.0));
            disc.status.setAlpha(open);

            disc.dim.setFrame(bounds);
            let dim = if playing {
                0.0
            } else {
                0.06 * (distance - 1.0).clamp(0.0, 3.0)
            };
            disc.dim.setAlpha(dim);
        }
        CATransaction::commit();
    }
}

fn glare_speed(hub: f64) -> f64 {
    if hub > 0.0 { 2.0 * PI / 12.0 } else { 0.0 }
}

fn angle_of(layer: &CALayer) -> f64 {
    let shown = unsafe { layer.presentationLayer() }.unwrap_or_else(|| layer.retain());
    shown
        .valueForKeyPath(&NSString::from_str("transform.rotation.z"))
        .and_then(|value| value.downcast::<NSNumber>().ok())
        .map_or(0.0, |value| value.as_f64())
}

fn set_angle(layer: &CALayer, angle: f64) {
    CATransaction::begin();
    CATransaction::setDisableActions(true);
    layer.setTransform(CATransform3D::new_rotation(angle, 0.0, 0.0, 1.0));
    CATransaction::commit();
}

/// 把一层的转速从 `from` 换到 `to`（弧度每秒）。换速在 0.8 秒里匀加速，用三次贝塞尔的两端斜率对上前后的转速；
/// 停下时从当前角度再滑 40°。
fn turn(layer: &CALayer, from: f64, to: f64, coast: bool) {
    let key = |name: &str| NSString::from_str(name);
    let path = key("transform.rotation.z");
    let angle = angle_of(layer);
    layer.removeAnimationForKey(&key("spin"));
    layer.removeAnimationForKey(&key("ramp"));
    if to <= 0.0 {
        let end = if coast && from > 0.0 {
            angle + 40.0_f64.to_radians()
        } else {
            angle
        };
        set_angle(layer, end);
        if end != angle {
            let animation = CABasicAnimation::animationWithKeyPath(Some(&path));
            animation.setDuration(0.6);
            animation.setTimingFunction(Some(&CAMediaTimingFunction::functionWithName(unsafe {
                kCAMediaTimingFunctionEaseOut
            })));
            unsafe {
                animation.setFromValue(Some(&NSNumber::new_f64(angle)));
                animation.setToValue(Some(&NSNumber::new_f64(end)));
            }
            layer.addAnimation_forKey(&animation, Some(&key("ramp")));
        }
        return;
    }
    let ramp = if from == to { 0.0 } else { 0.8 };
    let average = (from + to) / 2.0;
    let end = angle + average * ramp;
    set_angle(layer, end);
    let now = layer.convertTime_fromLayer(CACurrentMediaTime(), None);
    if ramp > 0.0 {
        let animation = CABasicAnimation::animationWithKeyPath(Some(&path));
        animation.setDuration(ramp);
        let (first, second) = (from / average, to / average);
        animation.setTimingFunction(Some(&CAMediaTimingFunction::functionWithControlPoints(
            1.0 / 3.0,
            (first / 3.0) as f32,
            2.0 / 3.0,
            (1.0 - second / 3.0) as f32,
        )));
        animation.setFillMode(unsafe { kCAFillModeForwards });
        animation.setRemovedOnCompletion(false);
        unsafe {
            animation.setFromValue(Some(&NSNumber::new_f64(angle)));
            animation.setToValue(Some(&NSNumber::new_f64(end)));
        }
        layer.addAnimation_forKey(&animation, Some(&key("ramp")));
    }
    let spin = CABasicAnimation::animationWithKeyPath(Some(&path));
    spin.setDuration(2.0 * PI / to);
    spin.setRepeatCount(f32::INFINITY);
    spin.setBeginTime(now + ramp);
    unsafe {
        spin.setFromValue(Some(&NSNumber::new_f64(end)));
        spin.setToValue(Some(&NSNumber::new_f64(end + 2.0 * PI)));
    }
    layer.addAnimation_forKey(&spin, Some(&key("spin")));
}
