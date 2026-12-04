use gpui::{App, AppContext as _, Window, WindowOptions, div};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use super::*;

pub(crate) fn open(screen: &str, home: &Path, library: &Path, cx: &mut App) {
    let store = Store::new(
        "https://z-library.ec".to_owned(),
        home,
        library.to_owned(),
        cx,
        |event| {
            let Event::Downloaded {
                path,
                filename,
                book,
            } = event;
            let _ = (filename, book);
            let _ = std::fs::remove_file(path);
        },
    );
    let screen = screen.to_owned();
    cx.open_window(WindowOptions::default(), move |window, cx| {
        let RawWindowHandle::UiKit(handle) = window.window_handle().expect("UIKit window").as_raw()
        else {
            unreachable!();
        };
        let metal = unsafe { Retained::retain(handle.ui_view.as_ptr().cast::<UIView>()) }
            .expect("GPUI view");
        let executor = cx.foreground_executor().clone();
        executor
            .spawn(async move {
                if let Some(window) = metal.window() {
                    mount(&window, store, &screen);
                }
            })
            .detach();
        cx.new(|_| Empty)
    })
    .expect("Debug window");
    cx.activate(true);
}

struct Empty;

impl gpui::Render for Empty {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl gpui::IntoElement {
        div()
    }
}

fn mount(window: &objc2_ui_kit::UIWindow, store: Rc<Store>, screen: &str) {
    let mtm = window.mtm();
    let (route, arguments) = screen.split_once(':').unwrap_or((screen, ""));
    let mut next: Option<Box<dyn FnOnce()>> = None;
    let root = match route {
        "store-search" => {
            let (root, search) = search::debug_search(&store, arguments, mtm);
            next = Some(Box::new(search));
            root
        }
        "store-discover" => store.search_controller(mtm),
        _ => store.storefront(mtm),
    };
    window.setRootViewController(Some(&root));

    if route == "store-list" {
        next = Some(Box::new({
            let root = root.clone();
            let store = store.clone();
            move || catalog::show_popular(&store, &root)
        }));
    }

    if route == "store-account" {
        next = Some(Box::new({
            let root = root.clone();
            let store = store.clone();
            move || store.present_account(&root)
        }));
    }

    if matches!(route, "store-detail" | "store-get" | "store-get-error")
        && let Some((id, hash)) = arguments.split_once(':')
        && let Ok(id) = id.parse()
    {
        let root = root.clone();
        let preview_store = store.clone();
        let hash = hash.to_owned();
        let request_hash = hash.clone();
        let domain = store.domain.clone();
        let is_get = route == "store-get";
        let staging_failure = route == "store-get-error";
        next = Some(Box::new(move || {
            preview_store.clone().run(
                move || store::book_detail(&domain, None, id, &request_hash),
                move |book| {
                    let book = match book {
                        Ok(book) => book.summary,
                        Err(_) => RecentBook {
                            id,
                            hash,
                            title: "Book Details".to_owned(),
                            author: None,
                            cover_url: None,
                        }
                        .summary(),
                    };
                    let owner = product::open(&preview_store, &root, book.clone(), None, is_get);
                    if staging_failure {
                        let invalid_dir = preview_store.history_file.clone();
                        let timer = preview_store.background.timer(Duration::from_millis(750));
                        preview_store
                            .foreground
                            .spawn(async move {
                                timer.await;
                                let result = product::stage_download(
                                    store::Download {
                                        bytes: Vec::new(),
                                        filename: None,
                                        extension: None,
                                    },
                                    book,
                                    &invalid_dir,
                                );
                                if result.is_err() {
                                    product::download_error(
                                        &owner,
                                        product::DownloadFailure::Staging,
                                    );
                                }
                            })
                            .detach();
                    }
                },
            );
        }));
    }

    if let Some(next) = next {
        let timer = store.background.timer(Duration::from_millis(350));
        store
            .foreground
            .spawn(async move {
                timer.await;
                next();
            })
            .detach();
    }
}
