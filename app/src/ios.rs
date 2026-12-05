//! 两处在运行时改 gpui-pre-ios 内部类的地方，依赖 `=0.3.12` 的类名，升级时必查：
//! - `GPUIViewController` 没有实现 `prefersStatusBarHidden` 和 `prefersHomeIndicatorAutoHidden`，补上它们，
//!   状态栏和底部横条才能跟着阅读界面栏一起隐藏。
//! - `GPUIIosSceneDelegate` 建的 `CADisplayLink` 没有声明帧率范围，系统只给 60Hz。换掉它的 `renderFrame:`，
//!   动画进行时向 link 要 80–120Hz，停下后还给系统默认值。

use std::cell::{Cell, RefCell};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use gpui_ios::StatusBarContentStyle;
use objc2::encode::{Encode, Encoding};
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::{MainThreadMarker, msg_send, sel};
use objc2_ui_kit::{UIApplication, UIColor, UIViewController, UIWindowScene};

static STATUS_BAR_HIDDEN: AtomicBool = AtomicBool::new(true);
static STATUS_BAR_LIGHT: AtomicBool = AtomicBool::new(false);
static HOME_INDICATOR_HIDDEN: AtomicBool = AtomicBool::new(false);
static ANIMATING: AtomicBool = AtomicBool::new(false);
static RENDER_FRAME: OnceLock<Imp> = OnceLock::new();

thread_local! {
    // 上一次给哪个 link 设过、设的是不是高帧率：没变就不再设。
    static APPLIED: Cell<(*const AnyObject, bool)> = const { Cell::new((std::ptr::null(), false)) };
    // 探针（reader/probe.rs）打开时收集动画帧；平时是 None，什么都不记。
    static FRAME_LOG: RefCell<Option<Vec<FrameSample>>> = const { RefCell::new(None) };
    // 这次 link 回调里阅读器有没有重画：没重画的回调只是空转，探针不算它的耗时。
    static DREW: Cell<bool> = const { Cell::new(false) };
}

/// 探针打开期间的一次 link 回调，单位秒。`timestamp` 是 link 上一帧上屏的时刻，`period` 是系统这一帧给的间隔
/// （`targetTimestamp - timestamp`，看得出被限到 60Hz 还是在 120Hz 上掉帧），`work` 是 GPUI 画这一帧花的时间，
/// `drew` 是阅读器这一帧有没有重画。
pub struct FrameSample {
    pub timestamp: f64,
    pub period: f64,
    pub work: f64,
    pub drew: bool,
}

/// 阅读器每次 `render` 时调：探针据此分出真画了的帧。
pub fn note_drawn() {
    DREW.with(|drew| drew.set(true));
}

pub fn start_frame_log() {
    FRAME_LOG.with(|log| *log.borrow_mut() = Some(Vec::new()));
}

pub fn take_frame_log() -> Vec<FrameSample> {
    FRAME_LOG.with(|log| log.borrow_mut().take().unwrap_or_default())
}

/// 要在主窗口建好之后调用：`GPUIViewController` 在第一次建窗口时才注册。
pub fn install() {
    // GPUI 一建好窗口就让它可见，第一帧还没画时窗口和 Metal 视图都没有底色，系统撤下白色启动屏时淡进的是黑色，
    // 看起来像闪了一下。先涂上和 LaunchScreen.storyboard 一样的 systemBackground。
    let mtm = MainThreadMarker::new().expect("install 在主线程调用");
    for scene in UIApplication::sharedApplication(mtm).connectedScenes() {
        let Some(scene) = scene.downcast_ref::<UIWindowScene>() else {
            continue;
        };
        for window in scene.windows() {
            let background = UIColor::systemBackgroundColor();
            window.setBackgroundColor(Some(&background));
            if let Some(view) = window.rootViewController().and_then(|root| root.view()) {
                view.setBackgroundColor(Some(&background));
            }
        }
    }
    match AnyClass::get(c"GPUIViewController") {
        Some(class) => unsafe {
            let imp = std::mem::transmute::<extern "C-unwind" fn(&AnyObject, Sel) -> Bool, Imp>(
                prefers_status_bar_hidden,
            );
            objc2::ffi::class_addMethod(
                std::ptr::from_ref(class).cast_mut(),
                sel!(prefersStatusBarHidden),
                imp,
                c"B@:".as_ptr(),
            );
            let imp = std::mem::transmute::<extern "C-unwind" fn(&AnyObject, Sel) -> Bool, Imp>(
                prefers_home_indicator_auto_hidden,
            );
            objc2::ffi::class_addMethod(
                std::ptr::from_ref(class).cast_mut(),
                sel!(prefersHomeIndicatorAutoHidden),
                imp,
                c"B@:".as_ptr(),
            );
            // 第一帧在建窗口时就画了，那时还没有这两个方法，补上后让 UIKit 重新问一次。
            // 上次关 App 时开着书的话，第一帧就是阅读页，底部横条已经该藏了。
            gpui_ios::ios::set_status_bar_style(if STATUS_BAR_LIGHT.load(Ordering::Relaxed) {
                StatusBarContentStyle::Light
            } else {
                StatusBarContentStyle::Dark
            });
            let mtm = MainThreadMarker::new().expect("install 在主线程调用");
            for scene in UIApplication::sharedApplication(mtm).connectedScenes() {
                let Some(scene) = scene.downcast_ref::<UIWindowScene>() else {
                    continue;
                };
                for window in scene.windows() {
                    if let Some(root) = window.rootViewController() {
                        root.setNeedsUpdateOfHomeIndicatorAutoHidden();
                    }
                }
            }
        },
        None => eprintln!("lectio: 找不到 GPUIViewController，状态栏和底部横条无法隐藏"),
    }

    let method = AnyClass::get(c"GPUIIosSceneDelegate")
        .and_then(|class| class.instance_method(sel!(renderFrame:)));
    match method {
        Some(method) if RENDER_FRAME.set(method.implementation()).is_ok() => unsafe {
            method.set_implementation(std::mem::transmute::<
                extern "C-unwind" fn(&AnyObject, Sel, &AnyObject),
                Imp,
            >(render_frame));
        },
        Some(_) => {}
        None => eprintln!("lectio: 找不到 GPUIIosSceneDelegate.renderFrame:，动画停在 60Hz"),
    }
}

/// 每帧都可以调用，只有隐藏状态或深浅变了才通知 UIKit，这时返回 true。
pub fn set_status_bar(hidden: bool, style: StatusBarContentStyle) -> bool {
    let light = style == StatusBarContentStyle::Light;
    let hidden_changed = STATUS_BAR_HIDDEN.swap(hidden, Ordering::Relaxed) != hidden;
    let light_changed = STATUS_BAR_LIGHT.swap(light, Ordering::Relaxed) != light;
    if hidden_changed || light_changed {
        // 它会让每个窗口的控制器调用 setNeedsStatusBarAppearanceUpdate，顺带重新读取 prefersStatusBarHidden。
        gpui_ios::ios::set_status_bar_style(style);
    }
    hidden_changed || light_changed
}

/// 只换深浅，隐藏与否不动：外观设置改了以后用。
pub fn set_status_bar_style(style: StatusBarContentStyle) {
    set_status_bar(STATUS_BAR_HIDDEN.load(Ordering::Relaxed), style);
}

/// 每帧都可以调用，只有变了才让 UIKit 重新读取 prefersHomeIndicatorAutoHidden。
pub fn set_home_indicator_hidden(controller: &UIViewController, hidden: bool) {
    if HOME_INDICATOR_HIDDEN.swap(hidden, Ordering::Relaxed) != hidden {
        controller.setNeedsUpdateOfHomeIndicatorAutoHidden();
    }
}

pub fn set_animating(animating: bool) {
    ANIMATING.store(animating, Ordering::Relaxed);
}

extern "C-unwind" fn prefers_status_bar_hidden(_this: &AnyObject, _cmd: Sel) -> Bool {
    Bool::new(STATUS_BAR_HIDDEN.load(Ordering::Relaxed))
}

extern "C-unwind" fn prefers_home_indicator_auto_hidden(_this: &AnyObject, _cmd: Sel) -> Bool {
    Bool::new(HOME_INDICATOR_HIDDEN.load(Ordering::Relaxed))
}

#[repr(C)]
struct FrameRateRange {
    minimum: f32,
    maximum: f32,
    preferred: f32,
}

unsafe impl Encode for FrameRateRange {
    const ENCODING: Encoding = Encoding::Struct(
        "CAFrameRateRange",
        &[f32::ENCODING, f32::ENCODING, f32::ENCODING],
    );
}

extern "C-unwind" fn render_frame(this: &AnyObject, cmd: Sel, link: &AnyObject) {
    let fast = ANIMATING.load(Ordering::Relaxed);
    let link_ptr: *const AnyObject = link;
    if APPLIED.with(|applied| applied.replace((link_ptr, fast))) != (link_ptr, fast) {
        // 三个 0 是系统默认（CAFrameRateRangeDefault）。
        let range = if fast {
            FrameRateRange {
                minimum: 80.0,
                maximum: 120.0,
                preferred: 120.0,
            }
        } else {
            FrameRateRange {
                minimum: 0.0,
                maximum: 0.0,
                preferred: 0.0,
            }
        };
        unsafe {
            let _: () = msg_send![link, setPreferredFrameRateRange: range];
        }
    }
    let started = Instant::now();
    if let Some(original) = RENDER_FRAME.get() {
        unsafe {
            let original = std::mem::transmute::<
                Imp,
                unsafe extern "C-unwind" fn(&AnyObject, Sel, &AnyObject),
            >(*original);
            original(this, cmd, link);
        }
    }
    let drew = DREW.with(|drew| drew.replace(false));
    FRAME_LOG.with(|log| {
        if let Some(log) = log.borrow_mut().as_mut() {
            let (timestamp, target): (f64, f64) =
                unsafe { (msg_send![link, timestamp], msg_send![link, targetTimestamp]) };
            log.push(FrameSample {
                timestamp,
                period: target - timestamp,
                work: started.elapsed().as_secs_f64(),
                drew,
            });
        }
    });
}
