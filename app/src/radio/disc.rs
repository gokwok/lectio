//! 电台的「CD机」样式（`.design/fm-disc/spec.md`）：所有台像 CD 架上的盒子排成一排，焦点那张展开成方盒，其余收成书脊。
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

use super::cover::{attributed, color, cover_art, cover_image};
use super::views::{spring, status_message};
use super::{Event, Snapshot, Status, emit};

const LAST_STATION: &str = "LectioRadioLastStation";
/// 盘心外圈的直径和书脊的长度，按 S 算。
const HUB: f64 = 0.25;
/// 书脊端头露出的 CD 边：那张小盘的半径和露出来的长度，按书脊厚度算。
/// 半径比书脊的半厚小一点，小盘就整个藏在胶囊端头后面，只露出端头外的一弯。
const EDGE: f64 = 0.46;
const PEEK: f64 = 0.2;
const SPINE: f64 = 0.95;

/// 在播时封面剩下的不透明度：再低标题就认不出了。
const SLEEVE: f64 = 0.28;
/// CD 转一圈的秒数。CD 机惬意地转，不按真 CD 的转速。
const PLAYING_TURN: f64 = 2.6;
const CONNECTING_TURN: f64 = 9.0;
/// 书脊端头露出的那弯 CD 边的反光，在播时一圈的秒数。
const EDGE_TURN: f64 = 18.0;
/// 封面变透明和恢复：临界阻尼，response 0.75 秒，约 0.8 秒走完。
const GLASS: (f64, f64) = (70.2, 16.8);

/// 在播的台滚出屏幕时，渐隐区里那枚小 CD 的直径。
const BEACON: f64 = 28.0;

/// 焦点弹簧：(刚度, 阻尼)，质量 1。
/// 松手后近距离落位：response 0.5、ζ 0.9，慢慢靠上去，不过冲。
const RELEASE: (f64, f64) = (157.9, 22.6);
/// 点书脊：response 0.32、ζ 0.95。一格约 0.2 秒开完，和参考 `expand-20fps.png` 的三四帧对得上。
const PRESS: (f64, f64) = (385.5, 37.3);
/// 减弱动态效果时松手：临界阻尼，response 0.25。
const RELEASE_REDUCED: (f64, f64) = (631.7, 50.3);
/// 远距离甩出去：临界阻尼，ω 4.5（response 1.4s）。投影 0.5 秒时初速度正好接上手指，
/// 之后一路减速，不会先加速再刹车。
const FLING: (f64, f64) = (20.25, 9.0);
/// 入场第三段的开盘弹簧：response 0.6、ζ 0.85。
const OPENING: (f64, f64) = (109.7, 17.8);
/// 入场按规格的节奏放慢 1.5 倍，贴近参考 `intro.png`：桶形约 1 秒，压平后停一下再开盘。
const INTRO_PACE: f64 = 1.5;

/// 版面：按窗口算，不按机型。`vertical` 时横条从上往下排，主轴是 y。
/// 比例照参考（`.design/fm-disc-ref/f5.png`、`f8.png`）：方盘边长 S，书脊厚 0.18S、长 0.95S，间距 0.025S，
/// 所有书脊一样长，整排节奏均匀。放得下就居中，放不下（`scrolls`）镜头跟着焦点走。
#[derive(Clone, Copy, PartialEq)]
struct Geometry {
    vertical: bool,
    side: f64,
    thickness: f64,
    spine: f64,
    gap: f64,
    start: f64,
    length: f64,
    middle: f64,
    scrolls: bool,
}

fn geometry(
    count: usize,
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
    let side = (0.40 * length).min(cross - 88.0).min(480.0);
    let thickness = 0.18 * side;
    let gap = (0.025 * side).max(6.0);
    Geometry {
        vertical,
        side,
        thickness,
        spine: SPINE * side,
        gap,
        start,
        length,
        middle,
        scrolls: side + (count - 1) as f64 * (thickness + gap) > length,
    }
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
fn stack(count: usize, geometry: Geometry, focus: f64, opening: f64) -> (Vec<Slot>, f64, f64) {
    let Geometry {
        side,
        thickness,
        gap,
        start,
        length,
        ..
    } = geometry;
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
    let total: f64 = sizes.iter().sum::<f64>() + (count - 1) as f64 * gap;
    let (mut cursor, before, after) = if total <= length {
        (start + (length - total) / 2.0, 0.0, 0.0)
    } else {
        let open = thickness + (side - thickness) * opening;
        // E(f) = f·(t+g)：焦点前面全是书脊时它的起点。
        let camera =
            (focus * (thickness + gap) + open / 2.0 - 0.42 * length).clamp(0.0, total - length);
        (start - camera, camera, total - length - camera)
    };
    let slots = (0..count)
        .map(|index| {
            let along = cursor + sizes[index] / 2.0;
            cursor += sizes[index] + gap;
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

fn render(size: CGSize, draw: impl Fn() + 'static) -> Retained<UIImage> {
    let renderer = UIGraphicsImageRenderer::initWithSize(UIGraphicsImageRenderer::alloc(), size);
    let draw = RcBlock::new(move |_: NonNull<UIGraphicsImageRendererContext>| draw());
    // SAFETY: 画图的块在这次调用里同步跑完。
    unsafe { renderer.imageWithActions(RcBlock::as_ptr(&draw)) }
}

fn fill(color: &UIColor, area: CGRect) {
    color.setFill();
    UIBezierPath::bezierPathWithRect(area).fill();
}

/// 所有盒子共用的三层 S×S 位图：`shell` 一直在（盘面微光轨、双层亚克力斜向折射高光），`caps` 是书脊两端的深色端头与防滑竖纹，
/// 展开时淡出；`case` 是透明珠宝盒（Jewel Case）的外沿倒角高光、左侧锯齿透明铰链与上下书页卡扣（Booklet Tabs），展开时淡入。
fn case_images(side: f64, vertical: bool) -> [Retained<UIImage>; 3] {
    let size = CGSize::new(side, side);
    let shell = render(size, move || {
        let disc = 0.9 * side;
        let circle = UIBezierPath::bezierPathWithOvalInRect(rect(
            (side - disc) / 2.0,
            (side - disc) / 2.0,
            disc,
            disc,
        ));
        circle.setLineWidth(0.85);
        white(0.15).setStroke();
        circle.stroke();

        // 盒底内托盘外缘的微暗压痕环
        let tray = 0.922 * side;
        let tray_ring = UIBezierPath::bezierPathWithOvalInRect(rect(
            (side - tray) / 2.0,
            (side - tray) / 2.0,
            tray,
            tray,
        ));
        tray_ring.setLineWidth(0.6);
        black(0.28).setStroke();
        tray_ring.stroke();

        // 35° 双道亚克力斜向折射光：一道宽柔光 + 一道紧邻的窄锐光，像真实透明盒盖的镜面反射。
        let angle = 35.0_f64.to_radians();
        for (width, peak, center_xy) in [(0.34 * side, 0.095, 0.29), (0.09 * side, 0.075, 0.43)] {
            let slices = 40;
            for slice in 0..slices {
                let u = (f64::from(slice) + 0.5) / f64::from(slices);
                let profile = (1.0 - (2.0 * u - 1.0).abs()).powi(2);
                white(peak * profile).setFill();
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
                    tx: center_xy * side,
                    ty: center_xy * side,
                });
                band.fill();
            }
        }
    });
    let caps = render(size, move || {
        // 书脊两端露出的深色盒壳端头 + 真实 CD 托盘侧脊细密防滑齿纹（Ribbed Spine）。
        let cap = (1.0 - SPINE) / 2.0 * side + 0.065 * side;
        let (ends, seams) = if vertical {
            (
                [rect(0.0, 0.0, cap, side), rect(side - cap, 0.0, cap, side)],
                [
                    rect(cap - 0.75, 0.0, 0.75, side),
                    rect(side - cap, 0.0, 0.75, side),
                ],
            )
        } else {
            (
                [rect(0.0, 0.0, side, cap), rect(0.0, side - cap, side, cap)],
                [
                    rect(0.0, cap - 0.75, side, 0.75),
                    rect(0.0, side - cap, side, 0.75),
                ],
            )
        };
        for end in ends {
            fill(&black(0.74), end);
        }
        // 端头防滑细棱纹
        let ribs = 7;
        for r in 1..ribs {
            let pos = cap * f64::from(r) / f64::from(ribs);
            if vertical {
                fill(&white(0.055), rect(pos, 0.0, 0.6, side));
                fill(&white(0.055), rect(side - pos, 0.0, 0.6, side));
            } else {
                fill(&white(0.055), rect(0.0, pos, side, 0.6));
                fill(&white(0.055), rect(0.0, side - pos, side, 0.6));
            }
        }
        for seam in seams {
            fill(&white(0.16), seam);
        }
    });
    let case = render(size, move || {
        // 外沿一圈亚克力倒角双线高光，上沿和左沿清亮，往右往下渐收；内侧压一道微暗折射槽。
        let corner = 0.06 * side;
        let slices = 48;
        for slice in 0..slices {
            let u = f64::from(slice) / f64::from(slices);
            let step = (side - 2.0 * corner) / f64::from(slices);
            let along = corner + u * (side - 2.0 * corner);
            let light = white(0.40 * (1.0 - u) + 0.07);
            fill(&light, rect(along, 0.5, step + 0.2, 1.0));
            fill(&light, rect(0.5, along, 1.0, step + 0.2));
            fill(&black(0.18), rect(along, 1.8, step + 0.2, 0.6));
            fill(&black(0.18), rect(1.8, along, 0.6, step + 0.2));
            fill(
                &black(0.12 + 0.20 * u),
                rect(along, side - 1.5, step + 0.2, 1.0),
            );
            fill(
                &black(0.12 + 0.20 * u),
                rect(side - 1.5, along, 1.0, step + 0.2),
            );
        }
        let arc = UIBezierPath::bezierPathWithArcCenter_radius_startAngle_endAngle_clockwise(
            CGPoint::new(corner, corner),
            corner - 1.0,
            PI,
            1.5 * PI,
            true,
        );
        arc.setLineWidth(1.1);
        white(0.46).setStroke();
        arc.stroke();

        // 左边的透明珠宝盒铰链脊（Jewel Case Spine）：立体棱柱纹 + 上下转轴卡榫。
        let hinge = 0.032 * side;
        let top = 0.032 * side;
        let height = side - 2.0 * top;
        fill(&black(0.14), rect(0.0, top, hinge * 1.95, height));
        for (offset, color) in [
            (0.0, white(0.20)),
            (2.0, black(0.32)),
            (3.8, white(0.13)),
            (5.6, black(0.24)),
            (7.4, white(0.09)),
            (hinge, white(0.18)),
            (hinge + 1.2, black(0.28)),
        ] {
            fill(&color, rect(hinge * 0.75 + offset, top, 0.75, height));
        }
        for y in [top, side - top - 0.065 * side] {
            fill(
                &white(0.09),
                rect(hinge * 0.7, y, hinge * 1.15, 0.065 * side),
            );
            fill(&white(0.24), rect(hinge * 0.7, y, hinge * 1.15, 0.85));
            fill(
                &black(0.32),
                rect(hinge * 0.7, y + 0.065 * side - 0.85, hinge * 1.15, 0.85),
            );
        }

        // 上下盒盖压住封面册的两枚半透明半圆小卡扣（Jewel Case Booklet Tabs）
        for tab_x in [0.34 * side, 0.74 * side] {
            let tab_w = 0.065 * side;
            let tab_h = 0.016 * side;
            for (ty, top_edge) in [(1.5, true), (side - tab_h - 1.5, false)] {
                let tab = UIBezierPath::bezierPathWithRoundedRect_cornerRadius(
                    rect(tab_x - tab_w / 2.0, ty, tab_w, tab_h),
                    tab_h * 0.45,
                );
                white(0.065).setFill();
                tab.fill();
                tab.setLineWidth(0.6);
                white(if top_edge { 0.22 } else { 0.15 }).setStroke();
                tab.stroke();
            }
        }
    });
    [shell, caps, case]
}

/// CD 的光学衍射色：高光银底上叠主副两道薄膜干涉彩虹扇束（模拟聚碳酸酯光盘微米音轨光栅），固定在光源方向不随盘标转。
fn sheen(angle: f64) -> Retained<UIColor> {
    let lobe1 = (2.0 * angle - 0.55).cos().max(0.0).powi(3);
    let lobe2 = (2.0 * angle + PI - 0.55).cos().max(0.0).powi(3);
    let specular = (2.0 * angle - 0.55).cos().max(0.0).powi(10);
    let silver = 0.76 + 0.14 * (2.0 * angle + 0.5).cos() + 0.12 * specular;
    let hue = (2.0 * angle / (2.0 * PI) + 0.12).rem_euclid(1.0);
    let strength = 0.16 + 0.36 * (lobe1 + 0.85 * lobe2).min(1.0);
    let channel = |k: f64| {
        let rainbow = 0.5 + 0.5 * (2.0 * PI * (hue + k / 3.0)).cos();
        (silver * (1.0 - strength) + rainbow * strength + 0.14 * specular).clamp(0.0, 1.0)
    };
    UIColor::colorWithRed_green_blue_alpha(channel(0.0), channel(1.0), channel(2.0), 1.0)
}

/// 一圈扇形拼成的环，`inner` 为 0 时是整块圆盘。
fn ring_of_sheen(center: CGPoint, inner: f64, outer: f64) {
    let wedges = 240;
    for wedge in 0..wedges {
        let from = 2.0 * PI * f64::from(wedge) / f64::from(wedges);
        let to = 2.0 * PI * f64::from(wedge + 1) / f64::from(wedges) + 0.004;
        let path = UIBezierPath::bezierPathWithArcCenter_radius_startAngle_endAngle_clockwise(
            center, outer, from, to, true,
        );
        if inner > 0.0 {
            path.addArcWithCenter_radius_startAngle_endAngle_clockwise(
                center, inner, to, from, false,
            );
        } else {
            path.addLineToPoint(center);
        }
        path.closePath();
        sheen((from + to) / 2.0).setFill();
        path.fill();
    }
}

fn circle(center: CGPoint, radius: f64, width: f64, color: &UIColor) {
    let path = UIBezierPath::bezierPathWithOvalInRect(rect(
        center.x - radius,
        center.y - radius,
        2.0 * radius,
        2.0 * radius,
    ));
    path.setLineWidth(width);
    color.setStroke();
    path.stroke();
}

/// 盒里那张 CD 的固定光学部分（`face`，直径 0.9S）和书脊端头露出的 CD 边（`rim`，直径 `edge`）。
/// `face` 包含外圈衍射银边、精细数据轨微环纹、内圈金属矩阵环（Matrix / IFPI 压模圈）与透明聚碳酸酯夹持环。
fn disc_images(side: f64, edge: f64) -> [Retained<UIImage>; 2] {
    let size = 0.9 * side;
    let face = render(CGSize::new(size, size), move || {
        let radius = size / 2.0;
        let center = CGPoint::new(radius, radius);
        // 外圈无印刷镜面铝反射层 + 衍射光栅
        ring_of_sheen(center, 0.915 * radius, radius);
        circle(
            center,
            radius - 0.5,
            1.1,
            &UIColor::colorWithWhite_alpha(0.28, 0.92),
        );
        circle(center, radius - 1.4, 0.6, &white(0.65));
        circle(center, 0.955 * radius, 0.5, &white(0.28));
        circle(center, 0.915 * radius, 0.8, &white(0.50));

        // 盘标上的微弱同心音轨光泽线，让旋转的插画盘标更有实体唱片印刷感
        for r_frac in [0.78, 0.64, 0.50] {
            circle(center, r_frac * radius, 0.5, &white(0.06));
        }

        // 内圈矩阵金属镜面窄环（0.355..0.395R）+ 透明聚碳酸酯环（0.28..0.355R）
        let matrix_outer = 0.395 * radius;
        let clear = 0.358 * radius;
        ring_of_sheen(center, clear, matrix_outer);
        circle(center, matrix_outer, 0.75, &white(0.42));

        black(0.60).setFill();
        UIBezierPath::bezierPathWithOvalInRect(rect(
            radius - clear,
            radius - clear,
            2.0 * clear,
            2.0 * clear,
        ))
        .fill();
        // 透明夹持环上的模压限位凸环（Stacking Ring）
        circle(center, clear, 1.0, &white(0.36));
        circle(center, 0.33 * radius, 0.65, &white(0.22));
        circle(center, 0.30 * radius, 0.65, &black(0.38));
    });
    let rim = render(CGSize::new(edge, edge), move || {
        let radius = edge / 2.0;
        let center = CGPoint::new(radius, radius);
        ring_of_sheen(center, 0.0, radius);
        circle(
            center,
            radius - 0.5,
            1.0,
            &UIColor::colorWithWhite_alpha(0.30, 0.92),
        );
        circle(center, 0.91 * radius, 0.75, &white(0.58));
        circle(center, 0.76 * radius, 0.5, &white(0.22));
    });
    [face, rim]
}

fn set_text(label: &UILabel, text: &str, size: f64, kern: f64, paper: &UIColor) {
    let font = UIFont::monospacedSystemFontOfSize_weight(size, unsafe { UIFontWeightMedium });
    // 书脊横跨封面的亮处和暗处，paper 色正是封面最亮的那层，在亮处会糊掉；书脊改用白字加阴影。阴影烘进文字位图，拖动时不另算。
    let text = objc2_foundation::NSMutableAttributedString::from_attributed_nsstring(&attributed(
        text, &font, paper, kern,
    ));
    let shadow = objc2_ui_kit::NSShadow::new();
    shadow.setShadowOffset(CGSize::new(0.0, 0.5));
    shadow.setShadowBlurRadius(4.0);
    let ink = UIColor::colorWithWhite_alpha(0.0, 0.8);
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

/// 一张 CD。容器是按钮：VoiceOver 拿它当一个元素，触摸全交给舞台上的手势。
struct Disc {
    station: &'static Station,
    button: Retained<UIButton>,
    shadow: Retained<UIView>,
    content: Retained<UIView>,
    /// 不带字的底图，书脊上露的是它；封面的字随展开淡入。自带插图的台没有它。
    art: Option<Retained<UIImageView>>,
    cover: Retained<UIImageView>,
    shell: Retained<UIImageView>,
    caps: Retained<UIImageView>,
    case: Retained<UIImageView>,
    glare: Retained<CAGradientLayer>,
    ring: Retained<CALayer>,
    hub: Retained<CALayer>,
    axle: Retained<CAGradientLayer>,
    dots: [Retained<CALayer>; 4],
    status: Retained<UILabel>,
    spine: Retained<UIView>,
    /// 书脊两条长边的圆柱暗影：像参考里切片的弧面，也盖住封面小字被切剩的半截。
    shade: Retained<CAGradientLayer>,
    /// 远离焦点时的轻微景深压暗遮罩：焦点附近的盘最清亮，往两端柔和退后。
    dim: Retained<UIView>,
    /// 书脊左侧的目录编号（`N°01`），正在播放时让位给三根跳动均衡条。
    number: Retained<UILabel>,
    name: Retained<UILabel>,
    /// 标题底下很淡的深色胶囊：书脊花图亮的时候标题也认得出。
    plate: Retained<UIView>,
    num_plate: Retained<UIView>,
    bars: Retained<UIView>,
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
        // 盒底：封面变透明时，CD 的透明环里透出它。用台的 ink 色压暗。
        let ink = station.cover.ink;
        let channel = |shift: u32| 0.45 * f64::from((ink >> shift) & 0xFF) / 255.0;
        content.setBackgroundColor(Some(&UIColor::colorWithRed_green_blue_alpha(
            channel(16),
            channel(8),
            channel(0),
            1.0,
        )));
        let art = cover_art(station, mtm);
        let cover = cover_image(station, mtm);
        let [shell, caps, case] = [(); 3].map(|_| UIImageView::new(mtm));
        if let Some(art) = &art {
            content.addSubview(art);
        }
        content.addSubview(&cover);

        let glare = CAGradientLayer::new();
        glare.setType(unsafe { kCAGradientLayerConic });
        glare.setStartPoint(CGPoint::new(0.5, 0.5));
        glare.setEndPoint(CGPoint::new(0.5, 0.0));
        unsafe {
            glare.setColors(Some(&cg_colors(&[
                white(0.0),
                white(0.095),
                white(0.0),
                white(0.085),
                white(0.0),
            ])))
        };
        glare.setMasksToBounds(true);
        // 盘心是盒子上固定的金属精密转轴（Spindle Hub）：拉丝锥形光泽底、内外高光倒角环、中央深邃轴孔与 6 枚卡盘滚珠齿。
        let hub = CAGradientLayer::new();
        hub.setType(unsafe { kCAGradientLayerConic });
        hub.setStartPoint(CGPoint::new(0.5, 0.5));
        hub.setEndPoint(CGPoint::new(0.5, 0.0));
        unsafe {
            hub.setColors(Some(&cg_colors(&[
                color(0x0B0B0D),
                color(0x1B1B1F),
                color(0x0A0A0C),
                color(0x18181C),
                color(0x0B0B0D),
            ])))
        };
        hub.setMasksToBounds(true);
        hub.setBorderWidth(1.0);
        hub.setBorderColor(Some(&*unsafe { white(0.22).CGColor() }));
        let ring = CALayer::new();
        ring.setBorderWidth(1.4);
        ring.setBorderColor(Some(&*unsafe { white(0.36).CGColor() }));
        let axle = CAGradientLayer::new();
        axle.setType(unsafe { kCAGradientLayerRadial });
        axle.setStartPoint(CGPoint::new(0.38, 0.35));
        axle.setEndPoint(CGPoint::new(1.0, 1.0));
        unsafe {
            axle.setColors(Some(&cg_colors(&[
                color(0x5A5A60),
                color(0x222226),
                color(0x0B0B0D),
            ])))
        };
        axle.setMasksToBounds(true);
        axle.setBorderWidth(0.6);
        axle.setBorderColor(Some(&*unsafe { white(0.20).CGColor() }));
        let dots = [(); 4].map(|_| {
            let dot = CALayer::new();
            dot.setBackgroundColor(Some(&*unsafe { color(0x2A2A2F).CGColor() }));
            dot.setBorderWidth(0.6);
            dot.setBorderColor(Some(&*unsafe { white(0.28).CGColor() }));
            hub.addSublayer(&dot);
            dot
        });
        let hub: Retained<CALayer> = Retained::into_super(hub);
        hub.addSublayer(&ring);
        hub.addSublayer(&axle);
        let content_layer = content.layer();
        content_layer.addSublayer(&glare);
        content_layer.addSublayer(&hub);
        content.addSubview(&shell);
        content.addSubview(&caps);
        content.addSubview(&case);

        let status = UILabel::new(mtm);
        content.addSubview(&status);
        button.addSubview(&content);

        let spine = UIView::new(mtm);
        spine.setUserInteractionEnabled(false);
        let shade = CAGradientLayer::new();
        unsafe {
            shade.setColors(Some(&cg_colors(&[
                UIColor::colorWithWhite_alpha(0.0, 0.8),
                UIColor::colorWithWhite_alpha(0.0, 0.0),
                UIColor::colorWithWhite_alpha(0.0, 0.0),
                UIColor::colorWithWhite_alpha(0.0, 0.8),
            ])));
            shade.setLocations(Some(&objc2_foundation::NSArray::from_retained_slice(&[
                objc2_foundation::NSNumber::new_f64(0.0),
                objc2_foundation::NSNumber::new_f64(0.32),
                objc2_foundation::NSNumber::new_f64(0.68),
                objc2_foundation::NSNumber::new_f64(1.0),
            ])));
        }
        spine.layer().addSublayer(&shade);
        let number = UILabel::new(mtm);
        let paper_tint = color(station.cover.paper);
        set_text(
            &number,
            &format!("N°{:02}", station.cover.number),
            8.5,
            0.55,
            &paper_tint,
        );
        number.setAlpha(0.86);

        let name = UILabel::new(mtm);
        let white_color = UIColor::whiteColor();
        // 书脊上写封面的标题，两行右对齐排在右侧深色端头内侧（更干净平衡）；长标题断在让较长一行最短的空格处。
        let title = station.cover.title.to_uppercase();
        let title = title
            .match_indices(' ')
            .map(|(at, _)| (at.max(title.len() - at - 1), at))
            .min()
            .map_or(title.clone(), |(_, at)| {
                format!("{}\n{}", &title[..at], &title[at + 1..])
            });
        name.setNumberOfLines(2);
        set_text(&name, &title, 8.2, 0.45, &white_color);
        name.setTextAlignment(objc2_ui_kit::NSTextAlignment::Right);
        name.setLineBreakMode(objc2_ui_kit::NSLineBreakMode::ByTruncatingTail);
        name.setAlpha(0.95);
        let plate = UIView::new(mtm);
        plate.setBackgroundColor(Some(&black(0.42)));
        plate
            .layer()
            .setCornerCurve(unsafe { kCACornerCurveContinuous });
        let num_plate = UIView::new(mtm);
        num_plate.setBackgroundColor(Some(&black(0.38)));
        num_plate
            .layer()
            .setCornerCurve(unsafe { kCACornerCurveContinuous });
        let bars = UIView::new(mtm);
        bars.setBounds(rect(0.0, 0.0, 14.0, 10.0));
        for index in 0..3 {
            let bar = UIView::new(mtm);
            bar.setBackgroundColor(Some(&paper_tint));
            bar.layer().setAnchorPoint(CGPoint::new(0.5, 1.0));
            bar.layer().setCornerRadius(1.1);
            bar.setFrame(rect(f64::from(index) * 5.0, 0.0, 2.8, 10.0));
            bar.setAlpha(0.95);
            bars.addSubview(&bar);
        }
        spine.addSubview(&plate);
        spine.addSubview(&num_plate);
        spine.addSubview(&number);
        spine.addSubview(&name);
        spine.addSubview(&bars);
        button.addSubview(&spine);

        let dim = UIView::new(mtm);
        dim.setUserInteractionEnabled(false);
        dim.setBackgroundColor(Some(&UIColor::blackColor()));
        dim.setAlpha(0.0);
        button.addSubview(&dim);

        Self {
            station,
            button,
            shadow,
            content,
            art,
            cover,
            shell,
            caps,
            case,
            glare,
            ring,
            hub,
            axle,
            dots,
            status,
            spine,
            shade,
            dim,
            number,
            name,
            plate,
            num_plate,
            bars,
        }
    }

    /// 内容层固定 S×S，永不缩放；只在窗口尺寸变了时重摆。
    fn shape(&self, side: f64, images: &[Retained<UIImage>; 3]) {
        self.content.setBounds(rect(0.0, 0.0, side, side));
        if let Some(art) = &self.art {
            art.setFrame(rect(0.0, 0.0, side, side));
        }
        self.cover.setFrame(rect(0.0, 0.0, side, side));
        for (view, image) in [&self.shell, &self.caps, &self.case]
            .into_iter()
            .zip(images)
        {
            view.setFrame(rect(0.0, 0.0, side, side));
            view.setImage(Some(image));
        }
        let center = CGPoint::new(side / 2.0, side / 2.0);
        place(&self.glare, center, 0.9 * side);
        let hub = HUB * side;
        place(&self.hub, center, hub);
        let middle = CGPoint::new(hub / 2.0, hub / 2.0);
        place(&self.ring, middle, 0.13 * side);
        place(&self.axle, middle, 0.065 * side);
        let radius = 0.095 * side;
        for (index, dot) in self.dots.iter().enumerate() {
            let angle = index as f64 * PI / 2.0 + PI / 4.0;
            place(
                dot,
                CGPoint::new(
                    middle.x + radius * angle.cos(),
                    middle.y + radius * angle.sin(),
                ),
                0.024 * side,
            );
        }
        self.place_status(side);
        // 标题只占盘心边上到端头之间那一段，两头各留一点空，放不下就截断。
        let room = SPINE * side / 2.0 - HUB * side / 2.0 - 0.065 * side - 12.0;
        let natural = self.name.intrinsicContentSize();
        let name = CGSize::new(natural.width.min(room), natural.height);
        self.name.setBounds(rect(0.0, 0.0, name.width, name.height));
        let plate = CGSize::new(name.width + 10.0, name.height + 4.0);
        self.plate
            .setBounds(rect(0.0, 0.0, plate.width, plate.height));
        self.plate
            .layer()
            .setCornerRadius(plate.height.min(16.0) / 2.0);
        let num_natural = self.number.intrinsicContentSize();
        let num_pill = CGSize::new(num_natural.width + 9.0, num_natural.height + 3.0);
        self.num_plate
            .setBounds(rect(0.0, 0.0, num_pill.width, num_pill.height));
        self.num_plate
            .layer()
            .setCornerRadius(num_pill.height / 2.0);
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

/// 正在播的那张盒子里的 CD，以及刚切走、封面还在恢复不透明的那张。只给这一两张建，不给 69 张都建。
struct Platter {
    index: usize,
    /// 盘标，转的只有它。`Painted` 和 `Remote`/`Glow` 用不带字的底图（没画好先是 ink 色），`Bundled` 用带字的整张。
    label: Retained<UIImageView>,
    face: Retained<UIImageView>,
    /// 收成书脊时从书脊长边那头露出的一弯 CD 边。在 shelf 里、按钮下面：按钮会裁掉超出边界的内容。
    edge: Retained<UIImageView>,
}

impl Platter {
    fn new(index: usize, disc: &Disc, shelf: &UIView) -> Self {
        let mtm = disc.content.mtm();
        let label = cover_art(disc.station, mtm).unwrap_or_else(|| cover_image(disc.station, mtm));
        label.layer().setMasksToBounds(true);
        let face = UIImageView::new(mtm);
        let edge = UIImageView::new(mtm);
        edge.setUserInteractionEnabled(false);
        disc.content.insertSubview_atIndex(&face, 0);
        disc.content.insertSubview_atIndex(&label, 0);
        shelf.insertSubview_belowSubview(&edge, &disc.shadow);
        Self {
            index,
            label,
            face,
            edge,
        }
    }

    fn shape(&self, geometry: Geometry, images: &[Retained<UIImage>; 2]) {
        let side = geometry.side;
        let center = CGPoint::new(side / 2.0, side / 2.0);
        let disc = 0.9 * side;
        self.face.setBounds(rect(0.0, 0.0, disc, disc));
        self.face.setCenter(center);
        self.face.setImage(Some(&images[0]));
        // 盘标比银边内沿大一点，边缘压在银边下面。
        let label = 0.95 * disc;
        self.label.setBounds(rect(0.0, 0.0, label, label));
        self.label.setCenter(center);
        self.label.layer().setCornerRadius(label / 2.0);
        let edge = 2.0 * EDGE * geometry.thickness;
        self.edge.setBounds(rect(0.0, 0.0, edge, edge));
        self.edge.setImage(Some(&images[1]));
    }

    fn remove(&self) {
        self.label.removeFromSuperview();
        self.face.removeFromSuperview();
        self.edge.removeFromSuperview();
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
    /// 按下时截住了正在甩的焦点。
    caught: bool,
    /// 按在渐隐区里那枚小 CD 上。
    beacon: bool,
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
    /// 松手后的滑行停稳时要轻轻打一下触感。
    settle: bool,
    front: Option<usize>,
    last_frame: f64,
    snapshot: Option<Snapshot>,
    /// 现在转着的那张和它的角速度（弧度每秒）。
    spin: Option<(usize, f64)>,
    /// 每张封面的透明度（0 不透明，1 透明塑料）和它的速度，在显示链接里积分。
    glass: Vec<(f64, f64)>,
}

pub struct StageState {
    stations: Vec<&'static Station>,
    shelf: Retained<UIView>,
    /// 长条两端的渐隐遮罩，只在放不下时挂到 shelf 上。
    fade: Retained<CAGradientLayer>,
    discs: Vec<Disc>,
    platters: RefCell<Vec<Platter>>,
    disc_images: RefCell<Option<[Retained<UIImage>; 2]>>,
    /// 在播的台滚出屏幕时，在它那一端的渐隐区里露出的小 CD：底是银边，上面转的是盘标。
    beacon: Retained<UIButton>,
    beacon_rim: Retained<UIImageView>,
    beacon_label: Retained<UIImageView>,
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
    let count = stations.len();
    let beacon = UIButton::new(mtm);
    beacon.setBounds(rect(0.0, 0.0, BEACON, BEACON));
    beacon.setAlpha(0.0);
    beacon.setHidden(true);
    let beacon_shadow = beacon.layer();
    beacon_shadow.setShadowColor(Some(&*unsafe { UIColor::blackColor().CGColor() }));
    beacon_shadow.setShadowRadius(3.0);
    beacon_shadow.setShadowOffset(CGSize::new(0.0, 1.0));
    beacon_shadow.setShadowOpacity(0.3);
    beacon_shadow.setShadowPath(Some(
        &UIBezierPath::bezierPathWithOvalInRect(rect(0.0, 0.0, BEACON, BEACON)).CGPath(),
    ));
    let beacon_rim = UIImageView::new(mtm);
    beacon_rim.setFrame(rect(0.0, 0.0, BEACON, BEACON));
    let beacon_label = UIImageView::new(mtm);
    let label = 0.62 * BEACON;
    beacon_label.setFrame(rect(
        (BEACON - label) / 2.0,
        (BEACON - label) / 2.0,
        label,
        label,
    ));
    beacon_label.setContentMode(objc2_ui_kit::UIViewContentMode::ScaleAspectFill);
    beacon_label.layer().setCornerRadius(label / 2.0);
    beacon_label.layer().setMasksToBounds(true);
    let hole = UIView::new(mtm);
    let size = 0.2 * BEACON;
    hole.setFrame(rect(
        (BEACON - size) / 2.0,
        (BEACON - size) / 2.0,
        size,
        size,
    ));
    hole.setBackgroundColor(Some(&color(0x0E0E10)));
    hole.layer().setCornerRadius(size / 2.0);
    hole.layer().setBorderWidth(1.0);
    hole.layer()
        .setBorderColor(Some(&*unsafe { white(0.35).CGColor() }));
    for view in [&*beacon_rim, &*beacon_label, &*hole] {
        view.setUserInteractionEnabled(false);
        beacon.addSubview(view);
    }
    let stage = DiscStage::alloc(mtm).set_ivars(StageState {
        stations,
        shelf,
        fade,
        discs,
        platters: RefCell::new(Vec::new()),
        disc_images: RefCell::new(None),
        beacon,
        beacon_rim,
        beacon_label,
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
            settle: false,
            front: None,
            last_frame: 0.0,
            snapshot: None,
            spin: None,
            glass: vec![(0.0, 0.0); count],
        }),
        link: RefCell::new(None),
        observer: RefCell::new(None),
        selection: RefCell::new(None),
        impact: RefCell::new(None),
    });
    let stage: Retained<DiscStage> = unsafe { msg_send![super(stage), init] };
    stage.setBackgroundColor(Some(&UIColor::systemBackgroundColor()));
    stage.addSubview(&stage.ivars().shelf);
    stage.addSubview(&stage.ivars().beacon);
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

    // VoiceOver 点它也弹回正在播的台；手指的点按在舞台的手势里处理。
    let weak = Weak::from(&*stage);
    stage.ivars().beacon.addAction_forControlEvents(
        &action(
            move || {
                if let Some(stage) = weak.load() {
                    stage.return_to_playing();
                }
            },
            mtm,
        ),
        UIControlEvents::PrimaryActionTriggered,
    );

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
            set_text(
                &disc.status,
                &text,
                9.0,
                0.6,
                &color(disc.station.cover.paper),
            );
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
            self.ivars().stations.len(),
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
        if reshaped {
            let images = case_images(geometry.side, geometry.vertical);
            for disc in &self.ivars().discs {
                disc.shape(geometry.side, &images);
            }
            let images = disc_images(geometry.side, 2.0 * EDGE * geometry.thickness);
            for platter in self.ivars().platters.borrow().iter() {
                platter.shape(geometry, &images);
            }
            self.ivars().beacon_rim.setImage(Some(&images[1]));
            self.ivars().disc_images.replace(Some(images));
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
        let mut model = self.ivars().model.borrow_mut();
        model.settle = false;
        model.detent = index as i64;
        model.spring = Some((
            index,
            if reduce && (spring == RELEASE || spring == FLING) {
                RELEASE_REDUCED
            } else {
                spring
            },
        ));
        drop(model);
        self.wake();
    }

    /// 松手后的滑行：途中不打触感，停稳时轻轻一下。
    fn settle_softly(&self) {
        let mut model = self.ivars().model.borrow_mut();
        model.settle = true;
        if let Some((_, light)) = self.ivars().impact.borrow().as_ref() {
            light.prepare();
        }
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
                let (slots, ..) = stack(self.ivars().stations.len(), geometry, model.focus, 0.0);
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
                let elapsed = (now - start) / INTRO_PACE;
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
        let reduce = UIAccessibilityIsReduceMotionEnabled();
        let current = model.snapshot.as_ref().map(|snapshot| {
            (
                station_index(&self.ivars().stations, snapshot.station),
                snapshot.status,
            )
        });
        for index in 0..model.glass.len() {
            let target = match current {
                Some((playing, Status::Playing)) if playing == index => 1.0,
                Some((playing, Status::Connecting)) if playing == index => 0.5,
                _ => 0.0,
            };
            let (value, velocity) = model.glass[index];
            if value == target && velocity == 0.0 {
                continue;
            }
            // 减弱动态效果时直接线性淡入淡出，0.3 秒。
            let (value, velocity) = if reduce {
                let step = dt / 0.3;
                (value + (target - value).clamp(-step, step), 0.0)
            } else {
                spring_step(value, velocity, target, GLASS, dt)
            };
            model.glass[index] = if settled(value, velocity, target) {
                (target, 0.0)
            } else {
                animating = true;
                (value, velocity)
            };
        }
        // 切走的那张封面恢复不透明以后，它的 CD 就不要了。
        let glass = &model.glass;
        self.ivars().platters.borrow_mut().retain(|platter| {
            let keep = current.is_some_and(|(playing, _)| playing == platter.index)
                || glass[platter.index] != (0.0, 0.0);
            if !keep {
                platter.remove();
            }
            keep
        });
        if let Some((target, constants)) = model.spring {
            let (focus, velocity) = spring_step(model.focus, model.velocity, target, constants, dt);
            // 看起来已经停在那张上就打触感，不等弹簧的长尾巴收完（甩出去的弹簧最后 0.02 张还要走近一秒）。
            if model.settle && (focus - target).abs() < 0.02 {
                model.settle = false;
                if let Some((_, light)) = self.ivars().impact.borrow().as_ref() {
                    light.impactOccurredWithIntensity(0.4);
                }
            }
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
                    caught: false,
                    beacon: false,
                };
                // 小 CD 只有 28pt，按 44pt 算按中。
                let beacon = &self.ivars().beacon;
                let center = beacon.center();
                if !beacon.isHidden()
                    && beacon.alpha() > 0.5
                    && (point.x - center.x).abs() <= 22.0
                    && (point.y - center.y).abs() <= 22.0
                {
                    self.ivars().model.borrow_mut().touch = Some(Touch {
                        beacon: true,
                        ..touch
                    });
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
                // 按在缝里也算按中最近的那张，落空会显得没反应。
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
                        (inside && distance <= geometry.gap / 2.0).then_some((index, distance))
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
                    } else if let Some(selection) = self.ivars().selection.borrow().as_ref() {
                        selection.prepare();
                    }
                }
                self.lay_out();
            }
            UIGestureRecognizerState::Changed => {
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
                    let mut began_drag = false;
                    if touch.drag.is_none() && moved > 4.0 {
                        touch.drag = Some((current, main));
                        began_drag = true;
                        if touch.pressed_open {
                            release_press = touch.hit;
                        }
                    }
                    let Some((base, origin)) = touch.drag else {
                        return;
                    };
                    // 慢慢翻才一格一响；快速划过时不打，免得台多了嗡嗡响。
                    let slow = touch.velocity.abs() / (geometry.thickness + geometry.gap) < 8.0;
                    let stations = &self.ivars().stations;
                    let raw = base + (main - origin) / (geometry.thickness + geometry.gap);
                    let focus = rubber_band(raw, (stations.len() - 1) as f64);
                    model.spring = None;
                    model.velocity = 0.0;
                    model.focus = focus;
                    let detent = focus.round() as i64;
                    // 截住甩动后开始拖时，从手下这张算起，不补响上一次的落点。
                    if began_drag {
                        model.detent = current.round() as i64;
                    }
                    let crossed = detent != model.detent && slow;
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
                        (model.focus, geometry.thickness + geometry.gap)
                    };
                    // 最后 50ms 没动就当停下了。
                    let velocity = if now - touch.last.0 > 0.05 {
                        0.0
                    } else {
                        touch.velocity / step
                    };
                    let last = (self.ivars().stations.len() - 1) as f64;
                    // 按系统列表的减速投影：0.5 秒能滑多远就停在那附近的整数上。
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
                    self.settle_softly();
                    return;
                }
                if touch.beacon {
                    let moved = (point.x - touch.point.x).hypot(point.y - touch.point.y);
                    if ended && moved < 12.0 {
                        self.return_to_playing();
                    }
                    return;
                }
                if touch.caught {
                    let last = (self.ivars().stations.len() - 1) as f64;
                    let target = self.ivars().model.borrow().focus.round().clamp(0.0, last);
                    self.spring_to(target, RELEASE);
                    self.settle_softly();
                    return;
                }
                let moved = (point.x - touch.point.x).hypot(point.y - touch.point.y);
                let Some(index) = touch.hit.filter(|_| ended && moved < 8.0) else {
                    return;
                };
                if !touch.pressed_open {
                    // 书脊抬手时才弹过去：从书脊上开始拖不会先被拽一下。
                    if let Some(selection) = self.ivars().selection.borrow().as_ref() {
                        selection.selectionChanged();
                    }
                    self.spring_to(index as f64, PRESS);
                } else if now - touch.began < 0.3 {
                    self.play(index);
                }
            }
        }
    }

    /// 点渐隐区里的小 CD：焦点弹回正在播的台，和迷你条切台时一样。
    fn return_to_playing(&self) {
        let snapshot = self.ivars().model.borrow().snapshot.clone();
        let Some(snapshot) = snapshot else {
            return;
        };
        if let Some(selection) = self.ivars().selection.borrow().as_ref() {
            selection.selectionChanged();
        }
        let index = station_index(&self.ivars().stations, snapshot.station);
        self.spring_to(index as f64, PRESS);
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

    /// CD 的旋转、书脊上的均衡条，按 Snapshot 挂上去。系统在进后台、离开窗口时会移除动画，
    /// 所以出现时、回前台时和每次更新都来对一遍。封面的透明度在显示链接里跟着走。
    fn apply_motion(&self) {
        let reduce = UIAccessibilityIsReduceMotionEnabled();
        let (snapshot, applied) = {
            let model = self.ivars().model.borrow();
            (model.snapshot.clone(), model.spin)
        };
        let desired = snapshot.as_ref().map(|snapshot| {
            let speed = match snapshot.status {
                _ if reduce => 0.0,
                Status::Connecting => 2.0 * PI / CONNECTING_TURN,
                Status::Playing => 2.0 * PI / PLAYING_TURN,
                Status::Paused | Status::Interrupted => 0.0,
            };
            (
                station_index(&self.ivars().stations, snapshot.station),
                speed,
            )
        });
        let discs = &self.ivars().discs;
        if let Some((index, _)) = desired
            && !self
                .ivars()
                .platters
                .borrow()
                .iter()
                .any(|platter| platter.index == index)
        {
            let platter = Platter::new(index, &discs[index], &self.ivars().shelf);
            if let (Some(geometry), Some(images)) = (
                self.ivars().geometry.get(),
                self.ivars().disc_images.borrow().as_ref(),
            ) {
                platter.shape(geometry, images);
            }
            self.ivars().platters.borrow_mut().push(platter);
        }
        // 盘标停下时滑一段；书脊端头那弯 CD 边的反光与盘面锥形反光在播放时缓慢流转。
        let spin = |index: usize, from: f64, to: f64| {
            let edge = |speed: f64| {
                if speed >= 2.0 * PI / PLAYING_TURN {
                    2.0 * PI / EDGE_TURN
                } else {
                    0.0
                }
            };
            let glare_speed = |speed: f64| {
                if speed > 0.0 { 2.0 * PI / 14.0 } else { 0.0 }
            };
            turn(
                &discs[index].glare,
                glare_speed(from),
                glare_speed(to),
                false,
            );
            for platter in self.ivars().platters.borrow().iter() {
                if platter.index == index {
                    turn(&platter.label.layer(), from, to, true);
                    turn(&platter.edge.layer(), edge(from), edge(to), false);
                }
            }
            // 小 CD 慢慢转，转速是盒里那张的一半不到。
            if desired.is_none_or(|(playing, _)| playing == index) {
                turn(
                    &self.ivars().beacon_label.layer(),
                    0.4 * from,
                    0.4 * to,
                    true,
                );
            }
        };
        match (applied, desired) {
            (Some((old, from)), Some((index, to))) if old == index => {
                let missing = to > 0.0
                    && self.ivars().platters.borrow().iter().any(|platter| {
                        platter.index == index
                            && unsafe {
                                platter
                                    .label
                                    .layer()
                                    .animationForKey(&NSString::from_str("spin"))
                            }
                            .is_none()
                    });
                if from != to {
                    spin(index, from, to);
                } else if missing {
                    spin(index, to, to);
                }
            }
            _ => {
                if let Some((old, from)) = applied {
                    spin(old, from, 0.0);
                }
                if let Some((index, to)) = desired {
                    spin(index, 0.0, to);
                }
            }
        }
        self.ivars().model.borrow_mut().spin = desired;
        let name = snapshot.as_ref().map(|snapshot| {
            NSString::from_str(&tr("Now Playing: {0}").replace("{0}", &tr(snapshot.station.name)))
        });
        self.ivars()
            .beacon
            .setAccessibilityLabel(name.as_deref(), self.mtm());
        self.wake();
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
        let (focus, opening, intro, on_air, current, front) = {
            let model = self.ivars().model.borrow();
            let current = model
                .snapshot
                .as_ref()
                .map(|snapshot| station_index(&self.ivars().stations, snapshot.station));
            let on_air = model.snapshot.as_ref().and_then(|snapshot| {
                matches!(snapshot.status, Status::Playing | Status::Connecting)
                    .then(|| station_index(&self.ivars().stations, snapshot.station))
            });
            let intro = match model.intro {
                Some(Intro::Pending) => Some((0.0, (0, self.ivars().stations.len() - 1))),
                Some(Intro::Running(start, shown)) => {
                    Some(((model.last_frame - start) / INTRO_PACE, shown))
                }
                None => None,
            };
            (
                model.focus,
                model.opening,
                intro,
                on_air,
                current,
                model.front,
            )
        };
        let glass: Vec<f64> = self
            .ivars()
            .model
            .borrow()
            .glass
            .iter()
            .map(|&(value, _)| value)
            .collect();
        let Geometry {
            vertical,
            side,
            thickness,
            spine,
            start,
            length,
            middle,
            ..
        } = geometry;
        let stations = &self.ivars().stations;
        let last = (stations.len() - 1) as f64;
        let nearest = focus.round().clamp(0.0, last) as usize;
        let (slots, before, after) = stack(stations.len(), geometry, focus, opening);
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
            // 视觉景深衰减（参考 `.design/fm-disc/spec.md`）：远离焦点的书脊略微内收阶梯宽度并柔和压暗，正在播的那张始终清亮。
            let distance = (index as f64 - focus).abs();
            let step_in = 3.5 * (distance - 1.0).clamp(0.0, 2.5) * (1.0 - open);
            // 展开的方盒在副轴方向比书脊略微探出，增强立体悬浮感。
            let cross = (spine - step_in) + (side - (spine - step_in)) * open;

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
                // 桶的半径让相邻两张差一个角度时正好隔一格。
                let radius = (geometry.thickness + geometry.gap) / tilt.to_radians().sin();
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
            // 书脊是两端全圆的胶囊，展开成圆角方盘。
            let radius = thickness / 2.0 + (0.06 * side - thickness / 2.0) * open;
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
            disc.shade.setFrame(rect(0.0, 0.0, long, short));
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
            // 在播时封面变成透明塑料，露出盒里的 CD；盒子开到差不多才开始变，收起时先变回不透明。
            let clear = glass[index] * smoothstep(0.6, 1.0, open);
            let sleeve = 1.0 - (1.0 - SLEEVE) * clear;
            if let Some(art) = &disc.art {
                art.setAlpha(1.0 - clear);
                disc.cover.setAlpha(smoothstep(0.2, 0.75, open) * sleeve);
            } else {
                disc.cover.setAlpha(sleeve);
            }
            for platter in self.ivars().platters.borrow().iter() {
                if platter.index != index {
                    continue;
                }
                platter.label.setHidden(clear <= 0.0);
                platter.face.setHidden(clear <= 0.0);
                // 书脊端头那弯 CD 边：书脊长边的末端（竖排在右，横排在下）往外露 PEEK 倍书脊厚。
                let reach = cross / 2.0 - thickness / 2.0 + PEEK * thickness;
                platter.edge.setCenter(if vertical {
                    CGPoint::new(middle + reach, along)
                } else {
                    CGPoint::new(along, middle + reach)
                });
                // 暂停时也露着，只是不转；切走的那张随封面恢复一起淡出。
                let present = if current == Some(index) {
                    1.0
                } else {
                    (2.0 * glass[index]).min(1.0)
                };
                platter
                    .edge
                    .setAlpha((1.0 - smoothstep(0.0, 0.5, open)) * present * alpha);
            }
            let playing = on_air == Some(index);
            // 景深压暗层：正在播的台不参与压暗，其余离焦点越远越沉入阴影。
            disc.dim.setFrame(bounds);
            let dim_alpha = if current == Some(index) {
                0.0
            } else {
                0.052 * (distance - 1.0).clamp(0.0, 3.2) * (1.0 - open)
            };
            disc.dim.setAlpha(dim_alpha);

            // 书脊两端对称排布（照 `.design/fm-disc/spec.md`）：左侧端头内侧放 `N°01`（在播时换成三根均衡条），右侧端头内侧右对齐排台名，中间留出干净的盘心与插画区。
            let hub = HUB * side / 2.0 + 6.0;
            let cap_inset = (1.0 - SPINE) / 2.0 * side + 0.065 * side + 11.0;
            let num_size = disc.number.bounds().size;
            let left_anchor = (cap_inset + num_size.width / 2.0).min(long / 2.0 - hub - 10.0);
            disc.number
                .setCenter(CGPoint::new(left_anchor, short / 2.0));
            disc.num_plate.setCenter(disc.number.center());
            disc.number.setHidden(playing);
            disc.bars.setCenter(CGPoint::new(left_anchor, short / 2.0));
            disc.bars.setHidden(!playing);
            let name = disc.name.bounds().size;
            let right_anchor =
                (long - cap_inset - name.width / 2.0).max(long / 2.0 + hub + name.width / 2.0);
            disc.name.setCenter(CGPoint::new(right_anchor, short / 2.0));
            disc.plate.setCenter(disc.name.center());
            disc.caps.setAlpha(1.0 - smoothstep(0.0, 0.6, open));
            disc.case.setAlpha(smoothstep(0.4, 1.0, open));
            disc.status.setAlpha(open);
        }

        // 当前的台（暂停也算）被挤出屏幕时，在它那一端的渐隐区里露出小 CD；台回到屏幕里就淡出。
        let beacon = current
            .filter(|_| geometry.scrolls && intro.is_none())
            .map(|index| {
                let Slot { size, along, .. } = slots[index];
                let shown =
                    (along + size / 2.0).min(start + length) - (along - size / 2.0).max(start);
                let head = along < start + length / 2.0;
                (index, 1.0 - smoothstep(0.0, thickness, shown), head)
            });
        let alpha = beacon.map_or(0.0, |(_, alpha, _)| alpha);
        let view = &self.ivars().beacon;
        view.setAlpha(alpha);
        view.setHidden(alpha <= 0.0);
        if let Some((index, _, head)) = beacon.filter(|_| alpha > 0.0) {
            let main = if head {
                start + BEACON / 2.0 + 2.0
            } else {
                start + length - BEACON / 2.0 - 2.0
            };
            view.setCenter(if vertical {
                CGPoint::new(middle, main)
            } else {
                CGPoint::new(main, middle)
            });
            if let Some(platter) = self
                .ivars()
                .platters
                .borrow()
                .iter()
                .find(|platter| platter.index == index)
            {
                let label = platter.label.image();
                let current = self.ivars().beacon_label.image();
                if label.as_ref().map(Retained::as_ptr) != current.as_ref().map(Retained::as_ptr) {
                    self.ivars().beacon_label.setImage(label.as_deref());
                    self.ivars()
                        .beacon_label
                        .setBackgroundColor(platter.label.backgroundColor().as_deref());
                }
            }
        }
        CATransaction::commit();
    }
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
