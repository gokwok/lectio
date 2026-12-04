use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{
    App, AppContext as _, Context, PlatformTextSystem, SharedString, Window, WindowBounds,
    WindowOptions, div, prelude::*, px, rgb, size,
};

#[cfg(target_os = "ios")]
mod ios;
#[cfg(target_os = "ios")]
mod native;
#[cfg(target_os = "ios")]
#[cfg_attr(not(debug_assertions), allow(dead_code))]
mod store;
// 阅读界面的按钮、菜单、面板都是 UIKit 视图（native.rs），Mac 上的调试窗口里没有它们，
// 只有它们才调用的方法在 Mac 上没人用。真正的死代码检查看 iOS 目标的 clippy。
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
mod reader;
mod theme;

use reader::Reader;

/// 书打不开时显示的说明。
struct Message(SharedString);

impl Render for Message {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(rgb(0xFFFFFF))
            .pt(window.insets().safe_area.top + px(24.))
            .px(px(24.))
            .text_color(rgb(0x8A8174))
            .child(self.0.clone())
    }
}

fn open_main_window(
    book: Option<PathBuf>,
    library: &Path,
    text_system: Arc<dyn PlatformTextSystem>,
    probe_log: Option<PathBuf>,
    cx: &mut App,
) {
    // 在 Mac 上调试时按 iPhone 17 Pro Max 的逻辑尺寸开窗；iOS 上窗口总是全屏，这个尺寸不起作用。
    let bounds = WindowBounds::centered(size(px(440.), px(956.)), cx);
    let options = WindowOptions {
        window_bounds: Some(bounds),
        ..WindowOptions::default()
    };
    // 还没有书架和导入，书由环境变量指定；模拟器里用 SIMCTL_CHILD_LECTIO_BOOK 传入（见 app/ios/run-simulator.sh）。
    let reader = match book {
        Some(path) => Reader::open(&path, library, text_system, cx),
        None => Err(anyhow::anyhow!("没有指定要打开的书（LECTIO_BOOK）")),
    };
    let opened = match reader {
        Ok(reader) => cx
            .open_window(options, |_, cx| {
                cx.new(|cx| {
                    #[cfg(target_os = "ios")]
                    {
                        native::listen(cx);
                        if let Some(log) = probe_log {
                            Reader::start_probe(log, cx);
                        }
                    }
                    #[cfg(not(target_os = "ios"))]
                    let _ = (probe_log, cx);
                    reader
                })
            })
            .map(drop),
        Err(error) => cx
            .open_window(options, |_, cx| {
                cx.new(|_| Message(format!("{error:#}").into()))
            })
            .map(drop),
    };
    opened.expect("无法打开主窗口");
    cx.activate(true);
}

fn main() {
    // 真机上拿不到 Mac 的路径，也不能每次从主屏幕启动都带环境变量，所以 run-device.sh 把书拷进包里，叫 book.epub。
    let bundled_book = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join("book.epub")))
        .filter(|path| path.exists());
    let book = std::env::var_os("LECTIO_BOOK")
        .map(PathBuf::from)
        .or(bundled_book);
    // 书库放在 Library/Application Support：iOS 上 HOME 就是 App 的容器，这里不会出现在“文件”App 里被误删；
    // 在 Mac 上调试时落在用户自己的 ~/Library/Application Support。
    let home = PathBuf::from(std::env::var_os("HOME").expect("没有 HOME 环境变量"));
    let library = home.join("Library/Application Support/Lectio/library.sqlite");
    // run-device.sh --probe 带着 LECTIO_PROBE=1 启动：自己翻页，把帧间隔和字体写进 Documents/probe.log。
    let probe_log = std::env::var_os("LECTIO_PROBE")
        .filter(|value| value == "1")
        .map(|_| home.join("Documents/probe.log"));
    // 平台交给 GPUI 之前先拿出它的文字系统：卷页的整页图要和 GPUI 用同一份字体、同一样的字形蒙版。
    let platform = gpui_platform::current_platform(false);
    let text_system = platform.text_system();
    gpui::Application::with_platform(platform).run(move |cx| {
        #[cfg(all(target_os = "ios", debug_assertions))]
        if let Ok(screen) = std::env::var("LECTIO_SCREEN")
            && screen.starts_with("store")
        {
            store::debug::open(&screen, &home, &library, cx);
            return;
        }
        #[cfg(target_os = "ios")]
        gpui_ios::ios::set_status_bar_style(gpui_ios::StatusBarContentStyle::Dark);
        open_main_window(book, &library, text_system, probe_log, cx);
        #[cfg(target_os = "ios")]
        ios::install();
    });
}
