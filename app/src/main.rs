use std::path::PathBuf;

use gpui::{
    App, Context, SharedString, Window, WindowBounds, WindowOptions, div, prelude::*, px, rgb, size,
};
use lectio_core::epub::Epub;

struct BookSummary {
    title: SharedString,
    author: SharedString,
    chapters: Vec<SharedString>,
}

enum Shelf {
    Empty,
    Opened(BookSummary),
    Failed(SharedString),
}

impl Render for Shelf {
    fn render(&mut self, window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        let safe_area = window.insets().safe_area;
        let page = div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0xF6F1E7))
            .text_color(rgb(0x2B2620))
            .pt(safe_area.top + px(24.))
            .pb(safe_area.bottom)
            .px(px(24.));

        match self {
            Shelf::Empty => page
                .child(div().text_3xl().child("Lectio"))
                .child(div().mt_4().text_color(rgb(0x8A8174)).child("书架是空的")),
            Shelf::Failed(message) => page.child(div().text_3xl().child("Lectio")).child(
                div()
                    .mt_4()
                    .text_color(rgb(0xB0413E))
                    .child(message.clone()),
            ),
            Shelf::Opened(book) => page
                .child(div().text_2xl().child(book.title.clone()))
                .child(
                    div()
                        .mt_1()
                        .text_color(rgb(0x8A8174))
                        .child(book.author.clone()),
                )
                .child(
                    div()
                        .id("toc")
                        .mt_6()
                        .flex_1()
                        .overflow_y_scroll()
                        .children(book.chapters.iter().map(|chapter| {
                            div()
                                .py_3()
                                .border_b_1()
                                .border_color(rgb(0xE4DCCD))
                                .child(chapter.clone())
                        })),
                ),
        }
    }
}

// 骨架阶段还没有导入功能，用环境变量指定一本书。
// 模拟器里用 SIMCTL_CHILD_LECTIO_BOOK 传进来（见 app/ios/run-simulator.sh）。
fn load_shelf(book_path: Option<PathBuf>) -> Shelf {
    let Some(path) = book_path else {
        return Shelf::Empty;
    };
    match Epub::open(&path) {
        Ok(book) => Shelf::Opened(BookSummary {
            title: book.title.into(),
            author: book.author.unwrap_or_default().into(),
            chapters: book
                .toc
                .into_iter()
                .map(|entry| entry.title.into())
                .collect(),
        }),
        Err(error) => Shelf::Failed(format!("{error:#}").into()),
    }
}

fn open_main_window(shelf: Shelf, cx: &mut App) {
    // 在 Mac 上调试时按 iPhone 17 Pro Max 的逻辑尺寸开窗；iOS 上窗口总是全屏，这个尺寸不起作用。
    let bounds = WindowBounds::centered(size(px(440.), px(956.)), cx);
    let options = WindowOptions {
        window_bounds: Some(bounds),
        ..WindowOptions::default()
    };
    cx.open_window(options, |_, cx| cx.new(|_| shelf))
        .expect("无法打开主窗口");
    cx.activate(true);
}

fn main() {
    let shelf = load_shelf(std::env::var_os("LECTIO_BOOK").map(PathBuf::from));
    gpui_platform::application().run(move |cx| {
        #[cfg(target_os = "ios")]
        gpui_ios::ios::set_status_bar_style(gpui_ios::StatusBarContentStyle::Dark);
        open_main_window(shelf, cx);
    });
}
