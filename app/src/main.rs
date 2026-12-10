use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::{App, AppContext as _, PlatformTextSystem, WindowBounds, WindowOptions, px, size};

#[cfg(target_os = "ios")]
mod appearance;
#[cfg(target_os = "ios")]
mod collections;
#[cfg(any(target_os = "ios", all(test, target_os = "macos")))]
mod cover;
#[cfg(target_os = "ios")]
mod dubbing;
#[cfg(target_os = "ios")]
mod home;
#[cfg(target_os = "ios")]
mod ios;
mod localization;
#[cfg(target_os = "ios")]
mod native;
#[cfg(target_os = "ios")]
mod now_playing;
#[cfg(any(target_os = "ios", target_os = "macos"))]
mod pdf;
#[cfg(target_os = "ios")]
mod radio;
#[cfg(any(target_os = "ios", target_os = "macos"))]
mod raster_image;
#[cfg(target_os = "ios")]
#[cfg_attr(not(debug_assertions), allow(dead_code))]
mod store;
// 阅读界面的按钮、菜单、面板都是 UIKit 视图（native.rs），Mac 上的调试窗口里没有它们，
// 只有它们才调用的方法在 Mac 上没人用。真正的死代码检查看 iOS 目标的 clippy。
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
mod reader;
#[cfg(target_os = "ios")]
mod shelf;
#[cfg_attr(not(target_os = "ios"), allow(dead_code))]
mod shell;
#[cfg(target_os = "ios")]
mod tabs;
mod theme;

use shell::Shell;

fn open_main_window(
    home: &Path,
    library: PathBuf,
    imports: Vec<PathBuf>,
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
    // 书店下载的书交给 Shell 导入，和文件选择器来的书走同一条路。
    #[cfg(target_os = "ios")]
    let store = store::Store::new(
        "https://z-library.ec".to_owned(),
        home,
        library.clone(),
        cx,
        |event| {
            let store::Event::Downloaded {
                path,
                edition,
                filename,
            } = event;
            tabs::emit(shell::ShellEvent::Downloaded {
                path,
                edition,
                filename,
            });
        },
    );
    #[cfg(not(target_os = "ios"))]
    let _ = home;
    cx.open_window(options, |_, cx| {
        cx.new(|cx| {
            #[cfg(target_os = "ios")]
            tabs::listen(store, cx);
            Shell::new(library, imports, text_system, probe_log, cx)
                .unwrap_or_else(|error| panic!("书库打不开：{error:#}"))
        })
    })
    .expect("无法打开主窗口");
    cx.activate(true);
}

/// "用 Lectio 打开"的书被系统拷进 Documents/Inbox（Info.plist 里 LSSupportsOpeningDocumentsInPlace 为假）。
/// 启动时把上次没来得及导入的也一并导入，导入后 Shell 删掉它们。
fn inbox(home: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(home.join("Documents/Inbox")) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| Some(entry.ok()?.path()))
        .collect()
}

#[cfg(target_os = "ios")]
fn inbox_copy_path(path: &Path) -> PathBuf {
    // HOME 和系统 URL 对同一个 Inbox 可能分别用 /var 和 /private/var。
    if let Some((parent, name)) = path.parent().zip(path.file_name())
        && let Ok(parent) = parent.canonicalize()
    {
        return parent.join(name);
    }
    path.to_path_buf()
}

#[cfg(target_os = "ios")]
fn simulator_guest() -> bool {
    cfg!(all(debug_assertions, target_abi = "sim"))
        && std::env::var_os("LECTIO_SIMULATOR_GUEST").is_some_and(|value| value == "1")
}

fn main() {
    // 真机上拿不到 Mac 的路径，也不能每次从主屏幕启动都带环境变量，所以 run-device.sh 把书拷进包里，叫 book.epub。
    // 它和 LECTIO_BOOK 指定的图书都在启动时导入书库（同一本书导入几次都一样），不再直接打开。
    let bundled_book = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join("book.epub")))
        .filter(|path| path.exists());
    let book = std::env::var_os("LECTIO_BOOK")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from);
    // 书库放在 Library/Application Support：iOS 上 HOME 就是 App 的容器，这里不会出现在"文件"App 里被误删；
    // 在 Mac 上调试时落在用户自己的 ~/Library/Application Support。
    let home = PathBuf::from(std::env::var_os("HOME").expect("没有 HOME 环境变量"));
    #[cfg(target_os = "ios")]
    let home = if simulator_guest() {
        home.join("Library/Application Support/Lectio Simulator Guest")
    } else {
        home
    };
    let library = home.join("Library/Application Support/Lectio/library.sqlite");
    let imports = bundled_book.into_iter().chain(book);
    #[cfg(not(target_os = "ios"))]
    let imports = imports.chain(inbox(&home));
    let imports = imports.collect();
    #[cfg(target_os = "ios")]
    let launch_inbox = std::rc::Rc::new(std::cell::RefCell::new(
        inbox(&home)
            .iter()
            .map(|path| inbox_copy_path(path))
            .collect::<Vec<_>>(),
    ));
    // run-device.sh --probe 带着 LECTIO_PROBE=1 启动：自己翻页，把帧间隔和字体写进 Documents/probe.log。
    let probe_log = std::env::var_os("LECTIO_PROBE")
        .filter(|value| value == "1")
        .map(|_| home.join("Documents/probe.log"));
    // 平台交给 GPUI 之前先拿出它的文字系统：卷页的整页图要和 GPUI 用同一份字体、同一样的字形蒙版。
    let platform = gpui_platform::current_platform(false);
    let text_system = platform.text_system();
    let application = gpui::Application::with_platform(platform);
    // App 开着时"用 Lectio 打开"一本书：系统交来的是 file:// 地址，百分号转义过。
    #[cfg(target_os = "ios")]
    application.on_open_urls({
        let launch_inbox = launch_inbox.clone();
        move |urls| {
            let paths: Vec<_> = urls
                .iter()
                .filter_map(|url| url.strip_prefix("file://"))
                .map(|path| PathBuf::from(lectio_core::epub::percent_decode(path)))
                .collect();
            let mut pending = launch_inbox.borrow_mut();
            if !pending.is_empty() {
                for path in &paths {
                    let copy = inbox_copy_path(path);
                    pending.retain(|path| *path != copy);
                }
            }
            tabs::emit(shell::ShellEvent::Import(paths));
        }
    });
    application.run(move |cx| {
        // GPUI 先交付冷启动 URL，再进入 Active。其余 Inbox 副本在这时补导入。
        #[cfg(target_os = "ios")]
        cx.on_app_lifecycle(move |phase, _| {
            if phase == gpui::AppLifecyclePhase::Active {
                let pending = std::mem::take(&mut *launch_inbox.borrow_mut());
                if !pending.is_empty() {
                    tabs::emit(shell::ShellEvent::Import(pending));
                }
            }
        })
        .detach();
        #[cfg(all(target_os = "ios", debug_assertions))]
        if let Ok(screen) = std::env::var("LECTIO_SCREEN")
            && screen.starts_with("store")
        {
            store::debug::open(&screen, &home, &library, cx);
            appearance::apply(objc2::MainThreadMarker::new().expect("main thread"));
            return;
        }
        #[cfg(target_os = "ios")]
        {
            use gpui_ios::StatusBarContentStyle;
            use objc2::MainThreadMarker;

            let mtm = MainThreadMarker::new().expect("main thread");
            let style = if appearance::dark(mtm) {
                StatusBarContentStyle::Light
            } else {
                StatusBarContentStyle::Dark
            };
            ios::set_status_bar(true, style);
        }
        open_main_window(&home, library, imports, text_system, probe_log, cx);
        #[cfg(target_os = "ios")]
        {
            ios::install();
            appearance::apply(objc2::MainThreadMarker::new().expect("main thread"));
        }
    });
}
