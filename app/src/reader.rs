use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::future::{Future, poll_fn};
use std::ops::Range;
use std::path::Path;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::task::Poll;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Result, anyhow};
use gpui::{
    App, BoxShadow, ContentMask, Context, DispatchPhase, Edges, Font, FontId, FontWeight, GlyphId,
    Image, IntoElement, Pixels, PlatformTextSystem, Point, Render, RenderImage, Rgba, SharedString,
    SpringConfig, SpringState, Task, TextRun, TextSystem, TouchDragEvent, TouchPhase, Window,
    WindowTextSystem, canvas, div, font, point, prelude::*, px, rgb,
};
use lectio_core::epub::{Epub, PageDirection, PageSide};
use lectio_core::flow::{BlockKind, Link, Locator, read_chapter, resolve_link};
use lectio_core::library::{
    Appearance, Bookmark, Columns, Dimming, Library, PageTurn, ReaderSettings, ReadingPosition,
    ThemeCustomization, book_id,
};
use lectio_core::selection::Selection;
use lectio_core::typeset::{
    ImagePageLayout, Ink, Page, PageLine, PageSpec, Rect, Shaped, ShapedGlyph, layout_chapter,
    layout_image_pages,
};
use unicode_segmentation::UnicodeSegmentation;

use crate::localization::{tr, tr_numbers};
use crate::theme::{DARK_THEMES, THEMES, Theme};

mod chrome;
#[cfg(target_os = "ios")]
mod curl;
mod highlights;
#[cfg(target_os = "ios")]
pub use highlights::SelectionAction;
#[cfg(target_os = "ios")]
mod listening;
#[cfg(target_os = "ios")]
pub(crate) use listening::ListeningRequests;
#[cfg(target_os = "ios")]
mod comic;
mod page_images;
#[cfg(target_os = "ios")]
mod probe;
mod search;
#[cfg(target_os = "ios")]
mod selection;
mod spreads;
#[cfg(target_os = "ios")]
mod zoom;

/// 录屏第 73.5 秒的字号刻度有 15 点，开始时在第 5 档：20.2pt 是第 5 档，往上的档按大约一成递增。
pub const FONT_SIZES: [f32; 15] = [
    14.0, 15.5, 17.0, 18.5, 20.2, 22.0, 24.0, 26.5, 29.0, 32.0, 35.0, 38.5, 42.0, 46.0, 50.0,
];
const DEFAULT_FONT_STEP: usize = 4;
/// Calm：录屏里阅读页用的就是它（第 52 秒的设置面板里它被选中），从它开始才能和参考帧逐像素对照。
const DEFAULT_THEME: usize = 4;
/// 录屏第 77.5 秒的翻页方式菜单里勾着的是 Curl。
const DEFAULT_PAGE_TURN: PageTurn = PageTurn::Curl;

// 版心按 Apple 图书在 440×956pt 的 Pro Max 上的排法量出（.design/reference/apple-books/t008、t004）：
// 正文字号 20.2pt 时每行 19 个汉字，行距 32.67pt，段距 12.7pt，首行基线约在 y=138。
const MARGIN_X: f32 = 19.0;
const CONTENT_TOP: f32 = 114.0;
const CONTENT_BOTTOM: f32 = 77.0;
const LINE_HEIGHT: f32 = 1.617;
const PARAGRAPH_SPACING: f32 = 0.63;
/// 页眉（书名）和页码的垂直中心，与界面栏按钮同一行。
const HEADER_Y: f32 = 84.0;
const FOLIO_Y: f32 = 906.0;

/// Fast Fade 一次翻页的淡变时长。录屏没有演示 Fast Fade，按 Apple 图书的实际手感取 100–150ms 的中间。
const FAST_FADE: Duration = Duration::from_millis(120);
/// 翻页的弹簧：接近临界阻尼，约 0.3 秒到位，松手时的速度原样带进来。
const TURN_SPRING: SpringConfig = SpringConfig::new(500.0, 43.8, 1.0);
/// 界面栏、书签提示和字号刻度的淡入淡出。
const FADE: Duration = Duration::from_millis(220);
/// 状态提示（Bookmark: Added、Line Guide: On）显现多久才开始淡出，量自录屏第 17.6–20.7 秒。
const NOTICE: Duration = Duration::from_millis(3000);
const BACK_TIMEOUT: Duration = Duration::from_secs(8);
/// 换主题时正文先淡出、空一会儿、再以新主题淡入，量自录屏第 52.3–52.8 秒（清单 P14）。
const RESTYLE_OUT: Duration = Duration::from_millis(100);
const RESTYLE_GAP: Duration = Duration::from_millis(150);
const RESTYLE_IN: Duration = Duration::from_millis(150);
/// 与 GPUI 手势识别的 touch_slop 一致：移动不超过它算点按。
pub(crate) const TOUCH_SLOP: f32 = 8.0;
/// Scroll 时一章排成一页，页高取这么大：放得下一整章，章太长时多出来的接成下一页。
const SCROLL_PAGE: f32 = 1.0e6;
/// Scroll 时上一章末尾和下一章开头之间多留的空白。录屏没有演示 Scroll，取两行左右。
const CHAPTER_GAP: f32 = 64.0;
/// Scroll 时正文露出的范围比版心上下各多这么多，正文在这一截里朝底色淡出，不压到页眉、页码。
const SCROLL_FADE: f32 = 14.0;
/// UIScrollView 的正常减速：每过一毫秒，速度剩下这么多。
const DECELERATION: f32 = 0.998;
/// 按住不动这么久算长按（`long_press`）：之后的拖动不再翻页。
pub(crate) const LONG_PRESS: Duration = Duration::from_millis(500);
/// 预热字形（`warm_view`）在一帧里最晚做到 render 开始后多久：120Hz 一帧 8.3ms，正常的一帧主线程上约 1ms。
const WARM_UNTIL: Duration = Duration::from_millis(4);

/// 页面上面盖着什么。“…”菜单开着时还是 Chrome：菜单是 UIKit 的，开合由它自己管。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Overlay {
    None,
    Chrome,
    Contents,
    Settings,
    Search,
    #[cfg(target_os = "ios")]
    Note,
}

impl Overlay {
    fn is_sheet(self) -> bool {
        match self {
            Self::Contents | Self::Settings | Self::Search => true,
            #[cfg(target_os = "ios")]
            Self::Note => true,
            Self::None | Self::Chrome => false,
        }
    }
}

/// 长按的三个阶段：按住够久、按住后移动、抬起或被打断。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Press {
    Began,
    Moved,
    Ended,
}

/// 这次长按按住的是什么。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Held {
    /// Line Guide 的引导条：跟着手指换行。
    Guide,
    Text,
}

/// Line Guide 开着时引导条的位置。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Guide {
    /// 从设置里恢复时当前页还没排好，等排好后停在版心第一行。
    Pending,
    /// 停在含这个章内偏移的那一行。
    At(usize),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
struct Position {
    spine: usize,
    page: usize,
}

/// 刚点的主题或字号和点的时刻：旧样子的字淡出后（`RESTYLE_OUT`）才换上 `theme`、`font_step`，
/// 空白一会儿再淡入新的（P7、P14）。
#[derive(Clone, Copy)]
struct Restyle {
    since: Instant,
    theme: usize,
    font_step: usize,
}

/// 预热过的是哪一套字形：排版代次（字体、字号）、当前页、Scroll 时滚到第几屏，和主题（字的颜色）。
#[derive(Clone, Copy, PartialEq, Eq)]
struct Warm {
    generation: usize,
    at: Position,
    screen: i32,
    theme: usize,
}

/// 决定分页结果的全部设置；任何一项变了就重排。
#[derive(Clone, Debug, PartialEq)]
struct LayoutKey {
    width: f32,
    height: f32,
    safe: Edges<Pixels>,
    direction: PageDirection,
    font_size: f32,
    family: SharedString,
    use_publisher_font: bool,
    weight: FontWeight,
    heading_weight: FontWeight,
    margin: f32,
    line_height: f32,
    letter_spacing: f32,
    word_spacing: f32,
    justify: bool,
    columns: usize,
    spread: bool,
    /// Scroll：一章排成一整页，不分页。
    scroll: bool,
}

impl LayoutKey {
    fn folio_key(&self) -> String {
        // Scroll 的页码用同一套翻页版式。安全区只改变图片大小，不影响页数。
        // 分页算法或版式常量改动时递增版本。
        let paged = Self {
            scroll: false,
            safe: Edges::all(px(0.0)),
            ..self.clone()
        };
        format!("4:{paged:?}")
    }

    fn leaf_width(&self) -> f32 {
        if self.spread {
            self.width / 2.0
        } else {
            self.width
        }
    }

    fn image_area(&self, side: PageSide) -> Rect {
        let left = f32::from(self.safe.left);
        let right = f32::from(self.safe.right);
        let vertical = f32::from(self.safe.top.max(self.safe.bottom));
        let full = Rect {
            x: left,
            y: vertical,
            width: (self.width - left - right).max(1.0),
            height: (self.height - 2.0 * vertical).max(1.0),
        };
        match side {
            PageSide::Center => full,
            PageSide::Left => Rect {
                width: (self.leaf_width() - left - 1.0).max(1.0),
                ..full
            },
            PageSide::Right => Rect {
                x: 1.0,
                width: (self.leaf_width() - right - 1.0).max(1.0),
                ..full
            },
        }
    }

    fn image_layout(&self) -> ImagePageLayout {
        let full = self.image_area(PageSide::Center);
        if self.scroll {
            return ImagePageLayout::Scroll(Rect {
                y: 0.0,
                height: (self.height - CONTENT_TOP - CONTENT_BOTTOM).max(1.0),
                ..full
            });
        }
        ImagePageLayout::Single(full)
    }
}

/// 当前页的水平位移和拖动、回弹状态。`offset` 为负时右边的下一页露出来。
struct Turn {
    offset: f32,
    velocity: f32,
    drag: Option<Drag>,
    settling: bool,
    last_frame: Instant,
    /// Fast Fade 时正在淡出的那一页、它上面引导条的位置和开始淡变的时刻。
    faded_from: Option<(Position, Guide, Instant)>,
}

struct Drag {
    start_x: f32,
    start_y: f32,
    moved: bool,
    /// 这次按下停住了 Scroll 的惯性滚动：抬起时不算点按。
    stopped: bool,
    /// 最近 100ms 里手指的时刻和位置 (x, y)。
    samples: Vec<(Instant, f32, f32)>,
    /// 按住不动 `LONG_PRESS` 后开始长按的计时；这次触摸结束就丢掉，计时随之取消。
    _hold: Task<()>,
}

/// Scroll 时正文的位置和惯性。
struct Scroll {
    /// 版心顶边对着 `at` 那一页的哪个 y（页内坐标）。越过书的两头时正在回弹。
    y: f32,
    image_anchor: Option<(Locator, f32)>,
    /// 每秒多少点，正数朝书的后面走。
    velocity: f32,
    last_frame: Instant,
    /// 跳转后停在目标行，等正文再次滚动才恢复章末页码估算和回弹。
    positioned: bool,
}

struct ChapterLayout {
    pages: Vec<Page>,
    images: Vec<(String, Arc<Image>)>,
    /// 照翻页排法的各页起始偏移。
    folios: Vec<usize>,
    links: Vec<Link>,
    anchors: Vec<(String, usize)>,
}

struct TocChapter {
    title: SharedString,
    spine: usize,
    fragment: Option<String>,
    offset: Option<usize>,
}

impl TocChapter {
    fn target(&self) -> Option<Locator> {
        Some(Locator {
            spine_index: self.spine,
            char_offset: self.offset?,
        })
    }
}

/// 点了界面栏上的 ✕：外壳收起阅读器，回到书库。
pub struct CloseBook;

impl gpui::EventEmitter<CloseBook> for Reader {}

pub struct Reader {
    library: Library,
    book_id: String,
    epub_modified: Option<SystemTime>,
    published_direction: PageDirection,
    direction_override: Option<PageDirection>,
    saved: (ReadingPosition, Option<f64>, Option<usize>),
    title: SharedString,
    toc: Vec<TocChapter>,
    epub: Arc<Mutex<Epub>>,
    latin_layout: bool,
    serif_family: SharedString,
    chapters: Vec<Option<Vec<Page>>>,
    comic_spreads: spreads::ComicSpreads,
    /// 每章照翻页排法的各页起始偏移，页码都照它数：Scroll 时同一处的页码和翻页时一样。
    folios: Vec<Option<Vec<usize>>>,
    /// 每章的书内链接。不随排版变，重排时不清掉。
    links: Vec<Vec<Link>>,
    images: HashMap<String, Arc<Image>>,
    page_images: page_images::PageImages,
    #[cfg(target_os = "ios")]
    comic_navigation: Option<comic::Navigation>,
    layout_key: Option<LayoutKey>,
    generation: usize,
    shown_generation: usize,
    /// 屏幕上这套排版是 Scroll 的（一章一整页）。切换翻页方式后，新排版到之前还是旧的那套。
    scrolling: bool,
    spread: bool,
    _layout: Task<()>,
    at: Position,
    /// 用户最后停留处的位置。重排按它找页，连续改几次字号也不会一点点往前漂。
    anchor: Locator,
    turn: Turn,
    #[cfg(target_os = "ios")]
    comic_zoom: zoom::ComicZoom,
    scroll: Scroll,
    page_width: f32,
    page_height: f32,
    overlay: Overlay,
    overlay_from: Overlay,
    overlay_changed: Instant,
    scrub_page: Option<usize>,
    back: Option<(Locator, Task<()>)>,
    theme: usize,
    restyle: Option<Restyle>,
    font_step: usize,
    page_turn: PageTurn,
    appearance: Appearance,
    /// 每个主题在 Customize Theme 里改成的样子，下标同 `THEMES`。
    customizations: [ThemeCustomization; 6],
    /// Customize Theme 开着时，打开那一刻当前主题的样子：点 ✕ 回到它。
    customizing: Option<ThemeCustomization>,
    palette: &'static [Theme; 6],
    #[cfg(target_os = "ios")]
    appearance_snapshot: Option<(crate::native::PageSnapshot, u8)>,
    /// 周围暗（Match Surroundings 跟着它）。iOS 没有公开的环境光接口，用屏幕亮度代替：
    /// 自动亮度开着时，它随环境光变。
    surroundings_dark: bool,
    bookmarks: Vec<Bookmark>,
    highlights: Vec<highlights::Annotation>,
    #[cfg(target_os = "ios")]
    selecting: Option<selection::Selecting>,
    notice: Option<(SharedString, Instant)>,
    /// 上次调字号的时间：设置面板在 A/A 下面短暂显示字号档位。
    font_changed: Option<Instant>,
    /// Line Guide 开着时引导条的位置；不在当前页上时引导条停在本页第一行。
    guide: Option<Guide>,
    /// 上一次开或关 Line Guide 的时刻和那时引导条的位置：压暗照着它淡入淡出。
    guide_toggled: (Instant, Guide),
    dimming: Dimming,
    /// 正在进行的长按，从 `Press::Began` 到 `Press::Ended`。
    held: Option<Held>,
    /// 点按翻页要翻进的相邻一章还在排（刚打开、换字号以后）：先按顺序记着，那章排好再翻（`accept`）。
    waiting: VecDeque<bool>,
    search: search::Search,
    /// 从搜索结果跳过来时标出的那处命中：spine 项和章内字符范围。翻页就去掉。
    mark: Option<(usize, Range<usize>)>,
    /// 配音正在念的那一句：spine 项和章内字符范围。
    following: Option<(usize, Range<usize>)>,
    /// 这本书配过音的地方，按章、按起点排：页上标出来，点了放。
    clips: Vec<Selection>,
    /// 接下来可能翻到的几页（`warm_paint`）已经预热完的那一次。
    warmed: Rc<Cell<Option<Warm>>>,
    #[cfg(target_os = "ios")]
    curl: curl::Curl,
    /// 配音设置页要打开书库文件。
    #[cfg(target_os = "ios")]
    library_path: std::path::PathBuf,
    /// 播放条上那段配音：生成中或已经在放。
    #[cfg(target_os = "ios")]
    dubbing: Option<highlights::Dubbing>,
    #[cfg(target_os = "ios")]
    listening: listening::Listening,
}

impl Reader {
    pub(crate) fn default_settings() -> ReaderSettings {
        ReaderSettings {
            theme: THEMES[DEFAULT_THEME].name.to_string(),
            font_size: FONT_SIZES[DEFAULT_FONT_STEP],
            page_turn: DEFAULT_PAGE_TURN,
            appearance: Appearance::Light,
            line_guide: false,
            dimming: Dimming::High,
        }
    }

    /// `text_system` 是 GPUI 窗口用的那个平台文字系统：卷页的整页图要它的字形蒙版。
    pub fn open(
        path: &Path,
        title: &str,
        library_path: &Path,
        #[cfg_attr(not(target_os = "ios"), expect(unused_variables))] text_system: Arc<
            dyn PlatformTextSystem,
        >,
        #[cfg(target_os = "ios")] listening_requests: ListeningRequests,
        #[cfg(target_os = "ios")] foreground: bool,
        cx: &App,
    ) -> Result<Reader> {
        let epub_modified = path
            .metadata()
            .and_then(|metadata| metadata.modified())
            .ok();
        let mut epub = Epub::open(path)?;
        let book_id = book_id(path)?;
        let library = Library::open(library_path)?;
        let saved = library.open_book_position(&book_id, &epub.title, unix_now())?;
        let direction_override = library.book_page_direction(&book_id)?;
        let bookmarks = library.bookmarks(&book_id)?;
        let highlights = highlights::load_annotations(&library, &book_id, &mut epub, &[])?;
        let clips = library.clip_selections(&book_id)?;
        let settings = library.book_settings(&book_id, Self::default_settings())?;
        let theme = THEMES
            .iter()
            .position(|theme| theme.name == settings.theme)
            .unwrap_or(DEFAULT_THEME);
        let stored = library.theme_customizations()?;
        let customizations = std::array::from_fn(|index| {
            stored
                .iter()
                .find(|(name, _)| name == THEMES[index].name)
                .map_or_else(plain_customization, |(_, customization)| {
                    customization.clone()
                })
        });
        let font_step = (0..FONT_SIZES.len())
            .min_by(|&a, &b| {
                (FONT_SIZES[a] - settings.font_size)
                    .abs()
                    .total_cmp(&(FONT_SIZES[b] - settings.font_size).abs())
            })
            .unwrap_or(DEFAULT_FONT_STEP);
        let toc = epub
            .toc
            .iter()
            .filter_map(|entry| {
                let spine = epub.spine.iter().position(|item| item.href == entry.href)?;
                let fragment = entry.fragment.as_deref().filter(|value| !value.is_empty());
                Some(TocChapter {
                    title: entry.title.clone().into(),
                    spine,
                    fragment: fragment.map(str::to_owned),
                    offset: fragment.is_none().then_some(0),
                })
            })
            .collect();
        let names = cx.text_system().all_font_names();
        let has = |family: &str| names.iter().any(|name| name == family);
        // iOS 模拟器没有预装宋体（Songti SC 要从网络下载），这时衬线主题退回苹方。
        let serif_family = if has("Songti SC") {
            "Songti SC"
        } else {
            "PingFang SC"
        };
        let now = Instant::now();
        let anchor = saved.locator;
        Ok(Reader {
            library,
            book_id,
            epub_modified,
            published_direction: epub.page_direction,
            direction_override,
            saved: (saved, None, None),
            title: title.to_owned().into(),
            chapters: epub.spine.iter().map(|_| None).collect(),
            comic_spreads: spreads::ComicSpreads::new(&epub),
            folios: vec![None; epub.spine.len()],
            links: epub.spine.iter().map(|_| Vec::new()).collect(),
            toc,
            latin_layout: epub.latin_language().is_some(),
            epub: Arc::new(Mutex::new(epub)),
            serif_family: serif_family.into(),
            images: HashMap::new(),
            page_images: page_images::PageImages::new(),
            #[cfg(target_os = "ios")]
            comic_navigation: None,
            layout_key: None,
            generation: 0,
            shown_generation: 0,
            scrolling: false,
            spread: false,
            _layout: Task::ready(()),
            // 先停在那一章的第一页，排好后 `accept` 按 `anchor` 找到含它的那一页。
            at: Position {
                spine: anchor.spine_index,
                page: 0,
            },
            anchor,
            turn: Turn {
                offset: 0.0,
                velocity: 0.0,
                drag: None,
                settling: false,
                last_frame: now,
                faded_from: None,
            },
            #[cfg(target_os = "ios")]
            comic_zoom: zoom::ComicZoom::new(),
            scroll: Scroll {
                y: 0.0,
                image_anchor: saved.image_fraction.map(|fraction| (anchor, fraction)),
                velocity: 0.0,
                last_frame: now,
                positioned: false,
            },
            page_width: 440.0,
            page_height: 956.0,
            overlay: Overlay::None,
            overlay_from: Overlay::None,
            overlay_changed: now,
            scrub_page: None,
            back: None,
            theme,
            restyle: None,
            font_step,
            page_turn: settings.page_turn,
            appearance: settings.appearance,
            customizations,
            customizing: None,
            palette: &THEMES,
            #[cfg(target_os = "ios")]
            appearance_snapshot: None,
            surroundings_dark: false,
            bookmarks,
            highlights,
            #[cfg(target_os = "ios")]
            selecting: None,
            notice: None,
            font_changed: None,
            guide: settings.line_guide.then_some(Guide::Pending),
            guide_toggled: (now - FADE, Guide::Pending),
            dimming: settings.dimming,
            held: None,
            waiting: VecDeque::new(),
            search: search::Search {
                query: SharedString::default(),
                found: Vec::new(),
                searching: false,
                recent: Vec::new(),
                task: Task::ready(()),
            },
            mark: None,
            following: None,
            clips,
            warmed: Rc::new(Cell::new(None)),
            #[cfg(target_os = "ios")]
            curl: curl::Curl::new(text_system, now),
            #[cfg(target_os = "ios")]
            library_path: library_path.to_owned(),
            #[cfg(target_os = "ios")]
            dubbing: None,
            #[cfg(target_os = "ios")]
            listening: listening::Listening::new(listening_requests, foreground),
        })
    }

    /// 换成 `theme`、`font_step`：正在淡出时接着淡出，已经换过、正空白或淡入时从空白接着走。
    fn restyle_to(&mut self, theme: usize, font_step: usize) {
        let now = Instant::now();
        let since = match self.restyle {
            Some(restyle) if now.duration_since(restyle.since) < RESTYLE_OUT => restyle.since,
            Some(_) => now - RESTYLE_OUT,
            None => now,
        };
        self.restyle = Some(Restyle {
            since,
            theme,
            font_step,
        });
    }

    /// 点过但还没换上的主题和字号，没有就是现在的。设置面板照它显示。
    fn pending_style(&self) -> (usize, usize) {
        self.restyle
            .map_or((self.theme, self.font_step), |restyle| {
                (restyle.theme, restyle.font_step)
            })
    }

    fn theme(&self) -> &'static Theme {
        &self.palette[self.theme]
    }

    /// 主题自己的字体，读者选的字体在 layout_for 里覆盖它。
    fn theme_family(&self) -> SharedString {
        if self.latin_layout {
            "Palatino".into()
        } else if self.theme().serif {
            self.serif_family.clone()
        } else {
            "PingFang SC".into()
        }
    }

    fn customization(&self) -> &ThemeCustomization {
        &self.customizations[self.theme]
    }

    /// 存下当前主题的改动；改回了原样就删掉那一行，星号随之消失。
    fn save_customization(&self) {
        let name = self.theme().name;
        let customization = self.customization();
        let saved = if *customization == plain_customization() {
            self.library.remove_theme_customization(name)
        } else {
            self.library.save_theme_customization(name, customization)
        };
        if let Err(error) = saved {
            eprintln!("lectio: 主题的自定义没有存上：{error:#}");
        }
    }

    /// 这一版式下分页要的全部设置。“Customize”开关只管行距、字距、词距和页边距；
    /// 字体、粗体、分栏、两端对齐总是生效。
    fn layout_for(&self, width: f32, height: f32, safe: Edges<Pixels>) -> LayoutKey {
        let theme = self.theme();
        let custom = self.customization();
        let spacing = custom.layout.then_some(custom);
        let scroll = self.page_turn == PageTurn::Scroll;
        let spread = !scroll && width >= 700.0 && width > height && custom.columns != Columns::One;
        let leaf_width = if spread { width / 2.0 } else { width };
        let margin = if spread {
            44.0
        } else if !scroll {
            MARGIN_X.max((width - 600.0) / 2.0)
        } else {
            MARGIN_X
        };
        LayoutKey {
            width,
            height,
            safe,
            direction: self.page_direction(),
            font_size: FONT_SIZES[self.font_step],
            family: custom
                .font
                .clone()
                .map_or_else(|| self.theme_family(), SharedString::from),
            use_publisher_font: self.latin_layout && custom.font.is_none(),
            weight: if custom.bold {
                FontWeight::BOLD
            } else {
                theme.weight
            },
            heading_weight: if custom.bold {
                FontWeight::BOLD
            } else {
                theme.heading_weight
            },
            margin: margin + spacing.map_or(0.0, |custom| leaf_width * custom.margins / 100.0),
            line_height: spacing.map_or(LINE_HEIGHT, |custom| custom.line_spacing),
            letter_spacing: spacing.map_or(0.0, |custom| custom.character_spacing / 100.0),
            word_spacing: spacing.map_or(0.0, |custom| custom.word_spacing / 100.0),
            justify: custom.justify,
            columns: if !spread && custom.columns == Columns::Two {
                2
            } else {
                1
            },
            spread,
            scroll,
        }
    }

    fn resolve_palette(&self, window: &Window) -> &'static [Theme; 6] {
        let dark = match self.appearance {
            Appearance::Light => false,
            Appearance::Dark => true,
            Appearance::MatchDevice => {
                #[cfg(target_os = "ios")]
                {
                    crate::native::device_dark(window)
                }
                #[cfg(not(target_os = "ios"))]
                {
                    window.appearance() == gpui::WindowAppearance::Dark
                }
            }
            Appearance::MatchSurroundings => self.surroundings_dark,
        };
        if dark { &DARK_THEMES } else { &THEMES }
    }

    /// 开书的封面过渡落在哪里：停在书的第一页、那页只有一张图时，就是那张图在窗口里的位置（翻页模式下页面画在原点）。
    #[cfg(target_os = "ios")]
    pub fn cover_landing(&self) -> crate::tabs::CoverLanding {
        use crate::tabs::CoverLanding;
        let laid_out = self.layout_key.is_some() && self.shown_generation == self.generation;
        let Some(page) = self.page(self.at).filter(|_| laid_out) else {
            return CoverLanding::Pending;
        };
        let first_page = self.at.spine == 0 && self.at.page == 0;
        let text = page.lines.iter().any(|line| line.start < line.end);
        match page.images.as_slice() {
            [image] if first_page && !text && !self.scrolling => {
                if page.image_only && self.page_images.get(&image.href).is_none() {
                    return if self.page_images.finished(&image.href) {
                        CoverLanding::Elsewhere
                    } else {
                        CoverLanding::Pending
                    };
                }
                CoverLanding::Page(objc2_core_foundation::CGRect::new(
                    objc2_core_foundation::CGPoint::new(
                        f64::from(
                            image.rect.x
                                + self
                                    .leaves(self.at)
                                    .find(|(at, _)| *at == self.at)
                                    .map_or(0.0, |(_, dx)| dx),
                        ),
                        f64::from(image.rect.y),
                    ),
                    objc2_core_foundation::CGSize::new(
                        f64::from(image.rect.width),
                        f64::from(image.rect.height),
                    ),
                ))
            }
            _ => CoverLanding::Elsewhere,
        }
    }

    fn pages(&self, spine: usize) -> Option<&[Page]> {
        self.chapters.get(spine)?.as_deref()
    }

    fn page(&self, at: Position) -> Option<&Page> {
        self.pages(at.spine)?.get(at.page)
    }

    fn leaf_width(&self) -> f32 {
        self.page_width / self.pages_per_turn() as f32
    }

    fn page_direction(&self) -> PageDirection {
        self.direction_override.unwrap_or(self.published_direction)
    }

    fn forward_at_right(&self) -> bool {
        self.page_direction() == PageDirection::Ltr
    }

    pub(super) fn comic_page(&self) -> bool {
        self.page(self.at).is_some_and(|page| page.image_only)
    }

    fn page_background(&self) -> Rgba {
        if self.comic_page() {
            rgb(0x000000)
        } else {
            self.theme().background()
        }
    }

    fn page_turn_style(&self) -> PageTurn {
        if self.comic_page() && self.page_turn == PageTurn::Curl {
            PageTurn::Slide
        } else {
            self.page_turn
        }
    }

    fn pages_per_turn(&self) -> usize {
        if self.spread { 2 } else { 1 }
    }

    fn leaves(&self, at: Position) -> impl Iterator<Item = (Position, f32)> + use<'_> {
        let width = self.leaf_width();
        let leaves = if !self.spread {
            [self.page(at).map(|_| (at, 0.0)), None]
        } else if self.page(at).is_some_and(|page| page.image_only) {
            self.comic_spreads
                .at(at)
                .map_or([Some((at, 0.0)), None], |spread| spread.leaves(width))
        } else {
            let second = Position {
                page: at.page + 1,
                ..at
            };
            let first = self.page(at).map(|_| at);
            let second = self.page(second).map(|_| second);
            if self.forward_at_right() {
                [first.map(|p| (p, 0.0)), second.map(|p| (p, width))]
            } else {
                [second.map(|p| (p, 0.0)), first.map(|p| (p, width))]
            }
        };
        leaves.into_iter().flatten()
    }

    fn leaf_at_x(&self, x: f32) -> Option<(Position, f32)> {
        if !self.spread {
            return self.page(self.at).map(|_| (self.at, 0.0));
        }
        let dx = if x < self.leaf_width() {
            0.0
        } else {
            self.leaf_width()
        };
        self.leaves(self.at)
            .find(|(_, origin)| *origin == dx)
            .or_else(|| {
                self.comic_spreads
                    .at(self.at)
                    .filter(|spread| spread.centered())
                    .map(|_| (self.at, 0.0))
            })
    }

    fn leaf_lines(&self, at: Position) -> impl Iterator<Item = (Position, &PageLine)> {
        self.leaves(at).flat_map(|(leaf, _)| {
            self.page(leaf).into_iter().flat_map(move |page| {
                page.lines
                    .iter()
                    .filter(|line| line.start < line.end)
                    .map(move |line| (leaf, line))
            })
        })
    }

    fn last_line_guide(&self, at: Position) -> Guide {
        self.leaf_lines(at)
            .last()
            .map_or(Guide::Pending, |(_, line)| Guide::At(line.start))
    }

    fn visible_pages(&self) -> Vec<(Position, f32, f32)> {
        if self.scrolling {
            self.scroll_pages()
                .into_iter()
                .map(|(at, dy)| (at, 0.0, dy))
                .collect()
        } else {
            self.leaves(self.at).map(|(at, dx)| (at, dx, 0.0)).collect()
        }
    }

    fn unready(&self, at: Position, forward: bool) -> bool {
        self.spread_step(at, forward) == spreads::Step::Loading
    }

    fn step(&self, at: Position, forward: bool) -> Option<Position> {
        match self.spread_step(at, forward) {
            spreads::Step::Page(at) => Some(at),
            _ => None,
        }
    }

    /// 版心的高度：Scroll 时一屏露出这么多正文，页码照它估算。
    fn content_height(&self) -> f32 {
        self.page_height - CONTENT_TOP - CONTENT_BOTTOM
    }

    /// 一章有几页。还没排好时不知道。
    fn chapter_pages(&self, spine: usize) -> Option<usize> {
        Some(self.folios.get(spine)?.as_ref()?.len())
    }

    /// `at` 在它那一章的第几页，从 0 开始。
    fn page_in_chapter(&self, at: Locator) -> Option<usize> {
        let starts = self.folios.get(at.spine_index)?.as_ref()?;
        Some(
            starts
                .partition_point(|start| *start <= at.char_offset)
                .saturating_sub(1),
        )
    }

    /// 读到了哪里，界面栏、目录和页脚的页码照它：翻页时是当前页的开头；Scroll 时是版心顶上那一行，
    /// 版心里已经露出这一章的最后一行时算读到了章末，“还剩几页”归零，读到书末时页码等于总页数。
    fn reading_at(&self) -> Locator {
        if !self.scrolling || self.scroll.positioned {
            return self.anchor;
        }
        let spine = self.anchor.spine_index;
        let Some(pages) = self.pages(spine) else {
            return self.anchor;
        };
        let Some(last_page) = pages.last() else {
            return self.anchor;
        };
        if last_page.image_only {
            let position = Position {
                spine,
                page: pages.len() - 1,
            };
            let shown = self.scroll_pages().into_iter().any(|(at, y)| {
                at == position
                    && y + extent(last_page) >= CONTENT_TOP - 0.5
                    && y + extent(last_page) <= self.page_height - CONTENT_BOTTOM + 0.5
            });
            if shown {
                return Locator {
                    spine_index: spine,
                    char_offset: last_page.start,
                };
            }
            return self.anchor;
        }
        let Some(last) = last_page.lines.iter().rfind(|line| line.start < line.end) else {
            return self.anchor;
        };
        let shown = self
            .screen_lines()
            .into_iter()
            .any(|(dy, _, line)| std::ptr::eq(line, last) && self.in_view(dy, line));
        if shown {
            Locator {
                spine_index: spine,
                char_offset: last.start,
            }
        } else {
            self.anchor
        }
    }

    /// 全书页码（从 1 开始）。前面有章节还没排好时不知道。目录、书签、搜索结果、界面栏和页脚都照它。
    fn page_number(&self, at: Locator) -> Option<usize> {
        let before: Option<usize> = (0..at.spine_index)
            .map(|spine| self.chapter_pages(spine))
            .sum();
        Some(before? + self.page_in_chapter(at)? + 1)
    }

    fn total_pages(&self) -> Option<usize> {
        (0..self.chapters.len())
            .map(|spine| self.chapter_pages(spine))
            .sum()
    }

    fn go_to(&mut self, at: Position) {
        self.scroll.image_anchor = None;
        self.at = at;
        let Some(start) = self.page(at).map(|page| page.start) else {
            return;
        };
        self.anchor = Locator {
            spine_index: at.spine,
            char_offset: start,
        };
        // 翻到新的一页，引导条从第一行开始。
        if self.guide.is_some() {
            self.guide = Some(Guide::At(start));
        }
    }

    fn jump_to(&mut self, locator: Locator, cx: &mut Context<Self>) {
        #[cfg(target_os = "ios")]
        self.listening_moved(Some(locator));
        if locator != self.anchor {
            let timeout = cx.spawn(async move |this, cx| {
                cx.background_executor().timer(BACK_TIMEOUT).await;
                let _ = this.update(cx, |reader, cx| {
                    reader.back = None;
                    cx.notify();
                });
            });
            self.back = Some((self.anchor, timeout));
        }
        self.relocate(locator);
    }

    /// 那一章还没排好时先停在它的第一页，排好后 `accept` 按 `anchor` 找准页。
    fn relocate(&mut self, locator: Locator) {
        // 跳走了，跳之前记着的点按不再翻。
        self.waiting.clear();
        #[cfg(target_os = "ios")]
        self.clear_queued_curls();
        self.mark = None;
        self.scrub_page = None;
        self.turn.drag = None;
        #[cfg(target_os = "ios")]
        self.comic_zoom.clear();
        self.scroll.image_anchor = None;
        self.anchor = locator;
        self.place();
        self.turn.offset = 0.0;
        self.turn.velocity = 0.0;
        self.turn.settling = false;
        self.turn.faded_from = None;
        self.save_progress();
    }

    /// 按 `anchor` 摆好位置：翻页时停在含它的那一页；Scroll 时把它那一行摆到版心顶上。
    fn place(&mut self) {
        let spine = self.anchor.spine_index;
        let (page, y) = self.pages(spine).map_or((0, 0.0), |pages| {
            let page = Page::index_at(pages, self.anchor.char_offset);
            let y = if self.scrolling && pages[page].image_only {
                self.scroll
                    .image_anchor
                    .filter(|(at, _)| *at == self.anchor)
                    .map_or(0.0, |(_, fraction)| extent(&pages[page]) * fraction)
            } else {
                line_top(&pages[page], self.anchor.char_offset)
            };
            (page, y)
        });
        self.at = self.spread_start(Position { spine, page });
        self.scroll.y = y;
        self.scroll.velocity = 0.0;
        self.scroll.positioned = true;
        if self.scrolling
            && self.scroll.image_anchor.is_some()
            && self.chapters.get(spine..).is_some_and(|chapters| {
                !chapters.is_empty() && chapters.iter().all(Option::is_some)
            })
        {
            let past_end = self.overscroll();
            if past_end > 0.0 {
                self.scroll.y -= past_end;
                self.wrap_scroll();
                self.follow_scroll();
            }
        }
    }

    /// 每次翻页落定、每次跳转都写，不去抖：书库开了 WAL，提交不等 fsync（见 `Library::open`），主线程上写得起。
    /// 排完一章也调一次：全书排完的那一刻补写百分比。排版期间挪了位置时存的是 None，
    /// 不补写的话书库会一直显示上次存的旧百分比。
    fn save_progress(&mut self) {
        // 书库里显示的百分比；全书还没排完时算不出来，留着上次的。
        let read_through = self
            .comic_spreads
            .at(self.at)
            .filter(|_| self.spread)
            .and_then(|spread| {
                let last = spread.last();
                let page = self.page(last)?;
                Some(Locator {
                    spine_index: last.spine,
                    char_offset: page.start,
                })
            })
            .unwrap_or_else(|| self.reading_at());
        let mut progress = self
            .page_number(read_through)
            .zip(self.total_pages())
            .map(|(page, total)| page as f64 / total as f64);
        if self.scrolling && self.page(self.at).is_some_and(|page| page.image_only) {
            let bottom = self.page_height - CONTENT_BOTTOM;
            if let Some((at, y)) = self
                .scroll_pages()
                .into_iter()
                .rev()
                .find(|(_, y)| *y < bottom)
                && let Some(page) = self.page(at).filter(|page| page.image_only)
                && let Some((number, total)) = self
                    .page_number(Locator {
                        spine_index: at.spine,
                        char_offset: page.start,
                    })
                    .zip(self.total_pages())
            {
                let seen = ((bottom - y) / extent(page)).clamp(0.0, 1.0);
                progress = Some(((number - 1) as f64 + f64::from(seen)) / total as f64);
            }
        }
        let position = ReadingPosition {
            locator: self.anchor,
            image_fraction: self
                .scroll
                .image_anchor
                .filter(|(at, _)| *at == self.anchor)
                .map(|(_, fraction)| fraction),
        };
        let (saved, saved_progress, saved_chapter) = self.saved;
        let mut chapter = self.current_toc(self.anchor);
        if self.toc.iter().any(|entry| {
            entry.fragment.is_some()
                && entry.spine <= self.anchor.spine_index
                && chapter.is_none_or(|index| entry.spine >= self.toc[index].spine)
        }) {
            if position == saved {
                return;
            }
            chapter = None;
        }
        if position == saved
            && (progress.is_none() || progress == saved_progress)
            && chapter == saved_chapter
        {
            return;
        }
        let title = chapter.map(|index| self.toc[index].title.as_ref());
        match self
            .library
            .save_book_position(&self.book_id, position, progress, title)
        {
            Ok(()) => self.saved = (position, progress.or(saved_progress), chapter),
            Err(error) => eprintln!("lectio: 阅读进度没有存上：{error:#}"),
        }
    }

    /// 主题、字号、翻页方式、外观和 Line Guide 一改就存进这本书；没打开过的书也照这样开。
    fn save_settings(&self) {
        let settings = ReaderSettings {
            theme: self.theme().name.to_string(),
            font_size: FONT_SIZES[self.font_step],
            page_turn: self.page_turn,
            appearance: self.appearance,
            line_guide: self.guide.is_some(),
            dimming: self.dimming,
        };
        if let Err(error) = self.library.save_book_settings(&self.book_id, &settings) {
            eprintln!("lectio: 阅读设置没有存上：{error:#}");
        }
    }

    fn current_toc(&self, at: Locator) -> Option<usize> {
        self.toc
            .iter()
            .enumerate()
            .filter(|(_, entry)| !entry.title.is_empty())
            .filter_map(|(index, entry)| {
                let target = entry.target()?;
                (target <= at).then_some((index, target))
            })
            .max_by_key(|(_, target)| *target)
            .map(|(index, _)| index)
    }

    fn resolve_toc(&mut self, spine: usize, anchors: &[(String, usize)]) {
        for entry in &mut self.toc {
            if entry.spine == spine
                && let Some(fragment) = entry.fragment.take()
            {
                entry.offset = anchors
                    .iter()
                    .find(|(id, _)| *id == fragment)
                    .map(|(_, offset)| *offset);
            }
        }
    }

    fn relayout(&mut self, key: LayoutKey, cx: &mut Context<Self>) {
        #[cfg(target_os = "ios")]
        if let Some(at) = self.listening.anchor() {
            self.anchor = at;
        }
        if self
            .layout_key
            .as_ref()
            .is_some_and(|old| (old.width, old.height) != (key.width, key.height))
        {
            self.turn.offset = 0.0;
            self.turn.velocity = 0.0;
            self.turn.drag = None;
            self.turn.settling = false;
            self.turn.faded_from = None;
            self.scroll.velocity = 0.0;
            if self.scrolling && self.scroll.image_anchor.is_some() {
                self.scroll.positioned = true;
            }
            self.held = None;
            #[cfg(target_os = "ios")]
            {
                self.clear_selection();
                self.clear_queued_curls();
            }
        }
        #[cfg(target_os = "ios")]
        if self.layout_key.as_ref().is_some_and(|old| {
            (old.width, old.height, old.spread, old.scroll, old.direction)
                != (key.width, key.height, key.spread, key.scroll, key.direction)
        }) {
            self.comic_zoom.clear();
        }
        self.generation += 1;
        self.waiting.clear();
        self.scrub_page = None;
        let generation = self.generation;
        let spine_count = self.chapters.len();
        let first = self.anchor.spine_index;
        // 先排读者所在的一章，再由近及远排其余各章。
        let order: VecDeque<usize> = std::iter::once(first)
            .chain((1..spine_count).flat_map(|d| [first + d, first.wrapping_sub(d)]))
            .filter(|&spine| spine < spine_count)
            .collect();
        let (scroll, spread) = (key.scroll, key.spread);
        let image_layout = key.image_layout();
        let paged = PageSpec {
            content: Rect {
                x: key.margin,
                y: CONTENT_TOP,
                width: key.leaf_width() - 2.0 * key.margin,
                height: key.height - CONTENT_TOP - CONTENT_BOTTOM,
            },
            font_size: key.font_size,
            line_height: key.line_height,
            paragraph_spacing: PARAGRAPH_SPACING,
            letter_spacing: key.letter_spacing,
            word_spacing: key.word_spacing,
            justify: key.justify,
            columns: key.columns,
            body_font: 0,
            heading_font: 1,
        };
        // Scroll 时一章排成一整页，只排一栏；页码还照翻页的排法（含分栏）另排一遍数出来。
        let (spec, folio_spec) = if scroll {
            let content = Rect {
                y: 0.0,
                height: SCROLL_PAGE,
                ..paged.content
            };
            (
                PageSpec {
                    content,
                    columns: 1,
                    ..paged
                },
                Some(paged),
            )
        } else {
            (paged, None)
        };
        let fonts = Arc::new([
            Font {
                weight: key.weight,
                ..font(key.family.clone())
            },
            Font {
                weight: key.heading_weight,
                ..font(key.family.clone())
            },
        ]);
        let text_system = cx.text_system().clone();
        let folio_key = key.folio_key();
        let cached_folios = self
            .epub_modified
            .filter(|_| self.shown_generation == 0)
            .and_then(|modified| {
                self.library
                    .page_folios(&self.book_id, modified, &folio_key, spine_count)
                    .unwrap_or_else(|error| {
                        eprintln!("lectio: 页码缓存没有读出：{error:#}");
                        None
                    })
            });
        // 整套新页码排完再换掉缓存，避免同一个页码混用新旧章节的偏移。
        let mut refreshed_folios = cached_folios.as_ref().map(|_| vec![None; spine_count]);
        match cached_folios {
            Some(folios) => self.folios = folios.into_iter().map(Some).collect(),
            None if self.shown_generation == 0 => self.folios.fill(None),
            None => {}
        }
        let epub = self.epub.clone();
        let use_publisher_font = key.use_publisher_font;
        let known_images: Arc<HashSet<String>> = Arc::new(self.images.keys().cloned().collect());
        self.layout_key = Some(key);
        self._layout = cx.spawn(async move |this, cx| {
            let executor = cx.background_executor().clone();
            #[cfg(target_os = "ios")]
            crate::native::activate_reader_font(&fonts[0].family, &text_system, &executor).await;
            let start_chapter = |spine| {
                let (epub, fonts, text_system, known_images) = (
                    epub.clone(),
                    fonts.clone(),
                    text_system.clone(),
                    known_images.clone(),
                );
                executor.spawn(async move {
                    lay_out(
                        &epub,
                        spine,
                        (&spec, folio_spec.as_ref()),
                        image_layout,
                        if use_publisher_font {
                            ChapterFonts::PublisherElse(&fonts)
                        } else {
                            ChapterFonts::Theme(&fonts)
                        },
                        &text_system,
                        &known_images,
                    )
                })
            };
            let mut order = order;
            let Some(first) = order.pop_front() else {
                return;
            };
            let mut running = vec![(first, start_chapter(first))];
            let parallelism = executor.num_cpus().max(1);
            let mut all_chapters_ok = true;
            while !running.is_empty() {
                let (index, result) = poll_fn(|cx| {
                    for (index, (_, task)) in running.iter_mut().enumerate() {
                        if let Poll::Ready(result) = Pin::new(task).poll(cx) {
                            return Poll::Ready((index, result));
                        }
                    }
                    Poll::Pending
                })
                .await;
                let (spine, _) = running.swap_remove(index);
                all_chapters_ok &= result.is_ok();
                let accepted = this.update(cx, |reader, cx| {
                    reader.accept(
                        generation,
                        spine,
                        (scroll, spread),
                        result,
                        refreshed_folios.as_deref_mut(),
                        cx,
                    )
                });
                if !accepted.unwrap_or(false) {
                    return;
                }
                #[cfg(target_os = "ios")]
                if let Ok(Some(spine)) = this.read_with(cx, |reader, _| {
                    reader
                        .listening
                        .layout_target(|spine| reader.pages(spine).is_none())
                }) && let Some(index) = order.iter().position(|queued| *queued == spine)
                {
                    order.remove(index);
                    order.push_front(spine);
                }
                while running.len() < parallelism
                    && let Some(spine) = order.pop_front()
                {
                    running.push((spine, start_chapter(spine)));
                }
            }
            let _ = this.update(cx, |reader, cx| {
                if generation != reader.generation {
                    return;
                }
                if let Some(folios) = refreshed_folios {
                    reader.folios = folios;
                    reader.save_progress();
                    cx.notify();
                }
                if all_chapters_ok
                    && let Some(modified) = reader.epub_modified
                    && let Some(folios) = reader
                        .folios
                        .iter()
                        .map(Option::as_deref)
                        .collect::<Option<Vec<_>>>()
                    && let Err(error) = reader.library.save_page_folios(
                        &reader.book_id,
                        modified,
                        &folio_key,
                        &folios,
                    )
                {
                    eprintln!("lectio: 页码缓存没有存上：{error:#}");
                }
            });
        });
    }

    fn accept(
        &mut self,
        generation: usize,
        spine: usize,
        (scroll, spread): (bool, bool),
        result: Result<ChapterLayout>,
        refreshed_folios: Option<&mut [Option<Vec<usize>>]>,
        cx: &mut Context<Self>,
    ) -> bool {
        if generation != self.generation {
            return false;
        }
        let layout = result.unwrap_or_else(|error| {
            eprintln!("lectio: 第 {spine} 个 spine 项排版失败：{error:#}");
            ChapterLayout {
                pages: Vec::new(),
                images: Vec::new(),
                folios: Vec::new(),
                links: Vec::new(),
                anchors: Vec::new(),
            }
        });
        // 新一轮的第一章（读者所在的那章）到了才换掉旧结果，重排期间屏幕上不会空白。
        if self.shown_generation != generation {
            self.shown_generation = generation;
            self.scrolling = scroll;
            self.spread = spread;
            self.comic_spreads.clear();
            self.chapters.iter_mut().for_each(|chapter| *chapter = None);
            if refreshed_folios.is_none() {
                self.folios.fill(None);
            }
        }
        self.images.extend(layout.images);
        self.links[spine] = layout.links;
        self.resolve_toc(spine, &layout.anchors);
        let mut pages = layout.pages;
        if pages.is_empty() {
            pages.push(Page {
                start: 0,
                end: 0,
                runs: Vec::new(),
                images: Vec::new(),
                lines: Vec::new(),
                image_only: false,
            });
        }
        self.chapters[spine] = Some(pages);
        if !scroll
            && (spread || cfg!(target_os = "ios"))
            && let Some(key) = &self.layout_key
        {
            self.comic_spreads
                .resolve(spine, &mut self.chapters, key.direction, |side| {
                    spread.then(|| key.image_area(side))
                });
        }
        refreshed_folios.unwrap_or(&mut self.folios)[spine] = Some(if layout.folios.is_empty() {
            vec![0]
        } else {
            layout.folios
        });
        if spine == self.anchor.spine_index
            || (spread && self.page(self.at).is_some_and(|page| page.image_only))
        {
            self.place();
        }
        if self.guide == Some(Guide::Pending)
            && let Some(start) = self.first_visible_line()
        {
            self.guide = Some(Guide::At(start));
        }
        for forward in std::mem::take(&mut self.waiting) {
            self.turn(forward, false);
        }
        self.save_progress();
        cx.notify();
        true
    }

    fn set_overlay(&mut self, overlay: Overlay) {
        if overlay == self.overlay {
            return;
        }
        self.overlay_from = self.overlay;
        self.overlay = overlay;
        self.overlay_changed = Instant::now();
        self.scrub_page = None;
        // 菜单收起的空隙里按下、面板出来后才抬起的触摸不再算点按，否则它会把 overlay 改回 None，
        // 面板开着却不再刷新（模拟器上点完 Search Book 立刻点搜索框时遇到过）。
        if overlay.is_sheet() {
            self.turn.drag = None;
            #[cfg(target_os = "ios")]
            self.comic_zoom.clear();
        }
    }

    /// 界面栏或书签按钮此刻显现了多少，0 到 1，过渡期间按 ease-out 走完 `duration`。
    fn presence(&self, now: Instant, duration: Duration, visible: impl Fn(Overlay) -> bool) -> f32 {
        let t = (now.duration_since(self.overlay_changed).as_secs_f32() / duration.as_secs_f32())
            .min(1.0);
        let eased = 1.0 - (1.0 - t).powi(3);
        let from = if visible(self.overlay_from) { 1.0 } else { 0.0 };
        let to = if visible(self.overlay) { 1.0 } else { 0.0 };
        from + (to - from) * eased
    }

    /// 点按和引导条走出页面带出来的翻页，照设置里的翻页方式。`by_hand` 的翻页收起界面栏。
    /// Mac 上的调试窗口没有卷页，照横滑翻。
    fn turn(&mut self, forward: bool, by_hand: bool) {
        if self.scrolling {
            return;
        }
        if by_hand && self.overlay == Overlay::Chrome {
            self.set_overlay(Overlay::None);
        }
        #[cfg(target_os = "ios")]
        if self.page_turn_style() == PageTurn::Curl {
            self.queue_curl(forward);
            return;
        }
        if !self.waiting.is_empty() || self.unready(self.at, forward) {
            self.waiting.push_back(forward);
            return;
        }
        if self.page_turn == PageTurn::FastFade {
            // 上一次淡变还没走完就又点了：从此刻显示的新页接着淡到再下一页。
            let from = (self.at, self.guide.unwrap_or(self.guide_toggled.1));
            if self.land(forward) {
                self.turn.faded_from = Some((from.0, from.1, Instant::now()));
                self.save_progress();
            }
            return;
        }
        // 上一次翻页还在走就又点了一下：让它落定，新的一页从屏幕边上进来，每一下都翻一页。
        self.turn.offset = 0.0;
        self.turn_page(forward, 0.0);
    }

    /// 横滑翻页：换到相邻一页，让页面从 `velocity` 起滑回原位。
    fn turn_page(&mut self, forward: bool, velocity: f32) {
        self.turn.velocity = velocity;
        self.turn.settling = true;
        self.turn.last_frame = Instant::now();
        if !self.land(forward) {
            return;
        }
        self.turn.offset += if forward == self.forward_at_right() {
            self.page_width
        } else {
            -self.page_width
        };
    }

    /// 换到相邻一页，去掉搜索标记。那边没有页时返回 false。
    fn land(&mut self, forward: bool) -> bool {
        let Some(next) = self.step(self.at, forward) else {
            return false;
        };
        #[cfg(target_os = "ios")]
        self.listening_moved(None);
        self.go_to(next);
        self.mark = None;
        self.back = None;
        // 往回翻时引导条接着读的顺序停在上一页的末行。
        if !forward && self.guide.is_some() {
            self.guide = Some(self.last_line_guide(self.at));
        }
        true
    }

    /// 拖动是不是拖着页面横滑。卷页时拖动归 UIKit 的翻页控制器，Mac 上的调试窗口没有卷页，照横滑；
    /// Fast Fade 的页面不跟手，松手时按扫的方向淡到相邻一页。
    fn drags_pages(&self) -> bool {
        match self.page_turn_style() {
            PageTurn::Slide | PageTurn::Scroll => true,
            PageTurn::Curl => cfg!(not(target_os = "ios")),
            PageTurn::FastFade => false,
        }
    }

    /// 点按或拖动翻页时界面栏随之收起；引导条走到页头页尾带出来的翻页不收。
    fn turn_page_by_hand(&mut self, forward: bool, velocity: f32) {
        self.turn_page(forward, velocity);
        if self.overlay == Overlay::Chrome {
            self.set_overlay(Overlay::None);
        }
    }

    /// 屏幕上的各行文字和它们那一页在屏幕上的纵向位移：翻页时是当前页的各行；
    /// Scroll 时是露出来的每一页上的行，从上到下。
    fn screen_lines(&self) -> Vec<(f32, &Page, &PageLine)> {
        self.visible_pages()
            .into_iter()
            .filter_map(|(at, _, dy)| Some((dy, self.page(at)?)))
            .flat_map(|(dy, page)| {
                page.lines
                    .iter()
                    .filter(|line| line.start < line.end)
                    .map(move |line| (dy, page, line))
            })
            .collect()
    }

    /// 这一行整个落在版心里。
    fn in_view(&self, dy: f32, line: &PageLine) -> bool {
        dy + line.top >= CONTENT_TOP - 0.5
            && dy + line.bottom <= self.page_height - CONTENT_BOTTOM + 0.5
    }

    /// 引导条所在的行和它那一页的纵向位移：版心里含引导位置的那一行，没有就是版心里第一行。
    /// Line Guide 关着或版心里没有文字时是 None。
    fn guided(&self) -> Option<(f32, &Page, &PageLine)> {
        self.guided_at(self.guide?)
    }

    /// 版心里第一行的首字偏移。
    fn first_visible_line(&self) -> Option<usize> {
        self.screen_lines()
            .into_iter()
            .find(|(dy, _, line)| self.in_view(*dy, line))
            .map(|(_, _, line)| line.start)
    }

    /// 版心里含引导位置的那一行，没有（或还没落位）就是版心里第一行。
    fn guided_at(&self, guide: Guide) -> Option<(f32, &Page, &PageLine)> {
        let lines = self.screen_lines();
        let mut shown = lines
            .into_iter()
            .filter(|(dy, _, line)| self.in_view(*dy, line));
        let first = shown.clone().next();
        match guide {
            Guide::Pending => first,
            Guide::At(offset) => shown
                .find(|(_, _, line)| (line.start..line.end).contains(&offset))
                .or(first),
        }
    }

    /// 引导条在屏幕上的上下边。
    fn guided_band(&self) -> Option<(f32, f32)> {
        let (dy, _, line) = self.guided()?;
        let (top, bottom) = Self::guide_band(line);
        Some((top + dy, bottom + dy))
    }

    /// 引导条往下或往上移一行。翻页时走出这一页就翻页；Scroll 时走出版心就把正文挪过来。
    fn move_guide(&mut self, down: bool) {
        let lines = self.screen_lines();
        let Some((_, _, guided)) = self.guided() else {
            return;
        };
        let Some(current) = lines
            .iter()
            .position(|(_, _, line)| std::ptr::eq(*line, guided))
        else {
            return;
        };
        let target = if down {
            lines.get(current + 1)
        } else {
            current.checked_sub(1).and_then(|index| lines.get(index))
        };
        let Some(&(dy, _, line)) = target else {
            self.turn(down, false);
            return;
        };
        let (start, top, bottom) = (line.start, dy + line.top, dy + line.bottom);
        self.guide = Some(Guide::At(start));
        let shift =
            (bottom - (self.page_height - CONTENT_BOTTOM)).max(0.0) + (top - CONTENT_TOP).min(0.0);
        if self.scrolling && shift != 0.0 {
            self.back = None;
            self.scroll.positioned = false;
            self.scroll.y += shift;
            self.scroll.velocity = 0.0;
            self.wrap_scroll();
            self.follow_scroll();
        }
    }

    /// 引导条移到离屏幕上 `y` 最近的一行（按住引导条后拖动）。
    fn guide_to(&mut self, x: f32, y: f32) {
        let distance = |(dy, _, line): &(f32, &Page, &PageLine)| {
            (dy + line.top - y).max(y - dy - line.bottom).max(0.0)
        };
        let leaf = self.leaf_at_x(x).and_then(|(at, _)| self.page(at));
        if let Some((_, _, line)) = self
            .screen_lines()
            .into_iter()
            .filter(|(dy, page, line)| {
                self.in_view(*dy, line)
                    && (!self.spread || leaf.is_some_and(|leaf| std::ptr::eq(leaf, *page)))
            })
            .min_by(|a, b| distance(a).total_cmp(&distance(b)))
        {
            self.guide = Some(Guide::At(line.start));
        }
    }

    /// Scroll 时 `at` 那一页占多高，连同它和下一章之间的空白。
    fn span(&self, at: Position) -> f32 {
        let Some(page) = self.page(at) else {
            return 0.0;
        };
        if let Some(next) = self.step(at, true)
            && next.spine != at.spine
            && !(page.image_only && self.page(next).is_some_and(|next| next.image_only))
        {
            return extent(page) + CHAPTER_GAP;
        }
        extent(page)
    }

    /// Scroll 时露出来的各页和它们的原点在屏幕上的 y，从上到下。
    fn scroll_pages(&self) -> Vec<(Position, f32)> {
        let top = CONTENT_TOP - SCROLL_FADE;
        let bottom = self.page_height - CONTENT_BOTTOM + SCROLL_FADE;
        let origin = CONTENT_TOP - self.scroll.y;
        let mut pages = vec![(self.at, origin)];
        let (mut at, mut y) = (self.at, origin);
        while y > top {
            let Some(previous) = self.step(at, false) else {
                break;
            };
            y -= self.span(previous);
            at = previous;
            pages.insert(0, (at, y));
        }
        let (mut at, mut y) = (self.at, origin);
        loop {
            y += self.span(at);
            if y >= bottom {
                break;
            }
            let Some(next) = self.step(at, true) else {
                break;
            };
            at = next;
            pages.push((at, y));
        }
        pages
    }

    /// 让 `at` 是版心顶边所在的那一页：`scroll.y` 走出这一页就换到相邻一页。书的两头那边没有页，`scroll.y` 留在外面。
    fn wrap_scroll(&mut self) {
        loop {
            if self.scroll.y < 0.0
                && let Some(previous) = self.step(self.at, false)
            {
                self.scroll.y += self.span(previous);
                self.at = previous;
                continue;
            }
            let span = self.span(self.at);
            if self.scroll.y >= span
                && let Some(next) = self.step(self.at, true)
            {
                self.scroll.y -= span;
                self.at = next;
                continue;
            }
            return;
        }
    }

    /// Scroll 时越过书的两头多远：负数是拉过了书的开头，正数是书末尾的最后一行升过了版心底边。
    /// 后面的章还没排好时，那里暂时当作书的末尾。
    fn overscroll(&self) -> f32 {
        if self.scroll.y < 0.0 {
            return self.scroll.y;
        }
        let view = self.content_height();
        let mut below = self.page(self.at).map_or(0.0, extent) - self.scroll.y;
        let mut at = self.at;
        while below < view {
            let Some(next) = self.step(at, true) else {
                // 整本书不到一屏时，以开头为准。
                let room = if self.step(self.at, false).is_none() {
                    self.scroll.y
                } else {
                    f32::MAX
                };
                return (view - below).min(room);
            };
            below += self.span(at) - self.page(at).map_or(0.0, extent)
                + self.page(next).map_or(0.0, extent);
            at = next;
        }
        0.0
    }

    /// Scroll 时 `anchor` 跟着版心顶上那一行走：中线还在版心里的第一行。
    fn follow_scroll(&mut self) {
        let Some(page) = self.page(self.at) else {
            return;
        };
        if page.image_only {
            let fraction = (self.scroll.y / extent(page)).clamp(0.0, 1.0);
            self.anchor = Locator {
                spine_index: self.at.spine,
                char_offset: page.start,
            };
            self.scroll.image_anchor = Some((self.anchor, fraction));
            return;
        }
        let y = self.scroll.y;
        let top_line = page
            .lines
            .iter()
            .filter(|line| line.start < line.end)
            .find(|line| (line.top + line.bottom) / 2.0 >= y);
        let next = self
            .step(self.at, true)
            .and_then(|next| Some((next.spine, self.page(next)?.start)));
        self.anchor = match (top_line, next) {
            (Some(line), _) => Locator {
                spine_index: self.at.spine,
                char_offset: line.start,
            },
            (None, Some((spine_index, char_offset))) => Locator {
                spine_index,
                char_offset,
            },
            (None, None) => Locator {
                spine_index: self.at.spine,
                char_offset: page.start,
            },
        };
        self.scroll.image_anchor = None;
    }

    /// 手指拖着正文走 `delta` 点（正数朝书的后面）。越过书的两头时照 UIScrollView 越拉越紧。
    fn drag_scroll(&mut self, delta: f32) {
        if delta == 0.0 {
            return;
        }
        self.back = None;
        let over = if self.scroll.positioned {
            0.0
        } else {
            self.overscroll().abs()
        };
        self.scroll.positioned = false;
        let height = self.page_height;
        let tension = if over > 0.0 {
            0.55 * ((height - over).max(0.0) / height).powi(2)
        } else {
            1.0
        };
        self.scroll.y += delta * tension;
        self.wrap_scroll();
        self.follow_scroll();
    }

    /// 推进一帧惯性滚动或回弹，返回是否还要继续出帧。手指按着时正文跟着手指，不在这里动。
    fn advance_scroll(&mut self, now: Instant) -> bool {
        let dt = now
            .duration_since(self.scroll.last_frame)
            .as_secs_f32()
            .min(1.0 / 30.0);
        self.scroll.last_frame = now;
        if self.turn.drag.is_some() {
            return true;
        }
        if self.scroll.positioned || self.scrub_page.is_some() {
            return false;
        }
        let over = self.overscroll();
        if over != 0.0 {
            let state = TURN_SPRING.step(
                SpringState {
                    position: over,
                    velocity: self.scroll.velocity,
                },
                0.0,
                dt,
            );
            if TURN_SPRING.is_settled(state, 0.0, 0.1) {
                self.scroll.y -= over;
                self.scroll.velocity = 0.0;
            } else {
                self.scroll.y += state.position - over;
                self.scroll.velocity = state.velocity;
            }
        } else if self.scroll.velocity != 0.0 {
            self.scroll.velocity *= DECELERATION.powf(dt * 1000.0);
            self.scroll.y += self.scroll.velocity * dt;
            if self.scroll.velocity.abs() < 5.0 {
                self.scroll.velocity = 0.0;
            }
        } else {
            self.save_progress();
            return false;
        }
        self.wrap_scroll();
        self.follow_scroll();
        true
    }

    /// Line Guide 在一页上的样子：框住 `line`，其余正文按压暗档位朝底色褪去；`strength` 是开关过渡中的显现程度。
    fn band(&self, line: &PageLine, strength: f32) -> Band {
        let (top, bottom) = Self::guide_band(line);
        // 其余各行朝底色褪去多少。High 量自录屏第 18–22 秒：底色不变，字的墨色只剩一成；
        // 其余三档录屏里没出现，依次减弱。
        let fade = match self.dimming {
            Dimming::High => 0.9,
            Dimming::Medium => 0.7,
            Dimming::Low => 0.45,
            Dimming::None => 0.0,
        };
        Band {
            top,
            bottom,
            line: line.start..line.end,
            veil: Rgba {
                a: strength * fade,
                ..self.theme().background()
            },
            strength,
        }
    }

    /// 引导条的上下边：比行框高出 1pt，量自录屏第 18 秒（第一行的行框是 114–146.7，引导条 113–145.7）。
    fn guide_band(line: &PageLine) -> (f32, f32) {
        (line.top - 1.0, line.bottom - 1.0)
    }

    fn touch(&mut self, event: &TouchDragEvent, cx: &mut Context<Self>) {
        let now = Instant::now();
        let x = f32::from(event.position.x);
        if self.scrub_touch(event, cx) {
            cx.notify();
            return;
        }
        #[cfg(target_os = "ios")]
        if self.touch_comic_zoom(event, cx) {
            return;
        }
        match event.phase {
            TouchPhase::Started => {
                // 目录、设置和搜索面板只由原生事件开关（`on_native`）。菜单收起到面板盖住页面之间有一小段空隙，
                // 这时落下的触摸不能翻书，也不能把 overlay 改回 None、让面板还开着状态却已经关了。
                if self.overlay.is_sheet() {
                    return;
                }
                #[cfg(target_os = "ios")]
                crate::tabs::emit(crate::shell::ShellEvent::ReadingActivity);
                #[cfg(target_os = "ios")]
                if self.grab_handle(x, f32::from(event.position.y), now) {
                    cx.notify();
                    return;
                }
                // 按下时不停住正在走的翻页：这次触摸成了点按或拖动，才让它落定（见 `tap` 和下面的 Moved）。
                // Scroll 的惯性滚动则和系统一样一按就停，这一下不算点按。
                let stopped = self.scrolling && self.scroll.velocity.abs() > 50.0;
                if self.scrolling {
                    self.scroll.velocity = 0.0;
                }
                let hold = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(LONG_PRESS).await;
                    let _ = this.update(cx, |reader, cx| {
                        let Some(drag) = reader
                            .turn
                            .drag
                            .as_ref()
                            .filter(|drag| !drag.moved && reader.held.is_none())
                        else {
                            return;
                        };
                        let start = point(px(drag.start_x), px(drag.start_y));
                        reader.long_press(Press::Began, start);
                        cx.notify();
                    });
                });
                self.turn.drag = Some(Drag {
                    start_x: f32::from(event.start_position.x),
                    start_y: f32::from(event.start_position.y),
                    moved: false,
                    stopped,
                    samples: vec![(now, x, f32::from(event.position.y))],
                    _hold: hold,
                });
            }
            TouchPhase::Moved => {
                #[cfg(target_os = "ios")]
                if self.holds_handle() {
                    self.drag_handle(x, f32::from(event.position.y));
                    cx.notify();
                    return;
                }
                if self.held.is_some() {
                    self.long_press(Press::Moved, event.position);
                    cx.notify();
                    return;
                }
                let y = f32::from(event.position.y);
                // 选区开着时拖动翻页或滚动，选区就去掉。
                #[cfg(target_os = "ios")]
                if self.turn.drag.as_ref().is_some_and(|drag| {
                    !drag.moved && (x - drag.start_x).hypot(y - drag.start_y) > TOUCH_SLOP
                }) {
                    self.clear_selection();
                }
                let scrolling = self.scrolling;
                let drags_pages = self.drags_pages() && !scrolling;
                let Some(drag) = self.turn.drag.as_mut() else {
                    return;
                };
                let dx = x - drag.start_x;
                let dy = y - drag.start_y;
                if !drag.moved {
                    if dx.hypot(dy) <= TOUCH_SLOP {
                        return;
                    }
                    drag.moved = true;
                    if drags_pages {
                        // 和 Apple 图书一样，翻页途中开始的拖动先让上一页落定，再从这里拖：
                        // 残留的位移若带进来，松手时会被当成反方向的拖动。
                        self.turn.offset = 0.0;
                        self.turn.velocity = 0.0;
                        self.turn.settling = false;
                    }
                }
                let last_y = drag.samples.last().map_or(y, |(_, _, y)| *y);
                drag.samples.push((now, x, y));
                drag.samples
                    .retain(|(time, _, _)| now.duration_since(*time) < Duration::from_millis(100));
                if scrolling {
                    self.drag_scroll(last_y - y);
                    cx.notify();
                    return;
                }
                if !drags_pages {
                    return;
                }
                let raw = dx;
                let forward = (raw < 0.0) == self.forward_at_right();
                let open = self.step(self.at, forward).is_some();
                // 书的两头没有下一页：像系统滚动视图一样越拉越紧。
                self.turn.offset = if open {
                    raw
                } else {
                    let width = self.page_width;
                    raw.signum() * (1.0 - 1.0 / (raw.abs() * 0.55 / width + 1.0)) * width
                };
            }
            TouchPhase::Ended => {
                #[cfg(target_os = "ios")]
                if self.holds_handle() {
                    self.release_handle();
                    cx.notify();
                    return;
                }
                let Some(drag) = self.turn.drag.take() else {
                    return;
                };
                if self.held.is_some() {
                    self.long_press(Press::Ended, event.position);
                } else if !drag.moved {
                    if !drag.stopped {
                        self.tap(drag.start_x, drag.start_y, cx);
                    }
                } else if self.scrolling {
                    #[cfg(target_os = "ios")]
                    self.listening_moved(None);
                    // 松手时手指的速度原样交给惯性滚动（手指往上推，正文朝书的后面走）。
                    self.scroll.velocity = match (drag.samples.first(), drag.samples.last()) {
                        (Some((t0, _, y0)), Some((t1, _, y1))) if t1 > t0 => {
                            (y0 - y1) / t1.duration_since(*t0).as_secs_f32()
                        }
                        _ => 0.0,
                    };
                    self.scroll.last_frame = now;
                } else {
                    let velocity = match (drag.samples.first(), drag.samples.last()) {
                        (Some((t0, x0, _)), Some((t1, x1, _))) if t1 > t0 => {
                            (x1 - x0) / t1.duration_since(*t0).as_secs_f32()
                        }
                        _ => 0.0,
                    };
                    // 页面不跟手时，扫过的距离代替页面的位移。
                    let offset = if self.drags_pages() {
                        self.turn.offset
                    } else {
                        drag.samples
                            .last()
                            .map_or(0.0, |(_, x, _)| x - drag.start_x)
                    };
                    let width = self.page_width;
                    let swiped_left = offset < 0.0 && (offset < -width * 0.25 || velocity < -300.0);
                    let swiped_right = offset > 0.0 && (offset > width * 0.25 || velocity > 300.0);
                    if swiped_left || swiped_right {
                        let forward = swiped_left == self.forward_at_right();
                        if self.drags_pages() {
                            self.turn_page_by_hand(forward, velocity);
                        } else {
                            self.turn(forward, true);
                        }
                    } else if self.drags_pages() {
                        self.turn.velocity = velocity;
                        self.turn.settling = true;
                        self.turn.last_frame = now;
                    }
                }
            }
            TouchPhase::Cancelled => {
                #[cfg(target_os = "ios")]
                if self.holds_handle() {
                    self.release_handle();
                }
                if self.held.is_some() {
                    self.long_press(Press::Ended, event.position);
                }
                self.turn.drag = None;
                self.turn.settling = true;
                self.turn.last_frame = now;
                self.scroll.last_frame = now;
            }
        }
        cx.notify();
    }

    /// 页面上的长按，`position` 是窗口里的 GPUI 逻辑点。GPUI 拿到的触摸（`touch`）和卷页接管触摸时
    /// UIKit 的长按（`native.rs` 的 `PagePress`）都从这里进来。
    pub(super) fn long_press(&mut self, press: Press, position: Point<Pixels>) {
        let x = f32::from(position.x);
        let y = f32::from(position.y);
        if press == Press::Began {
            let on_band = self.guided().is_some_and(|(dy, page, line)| {
                let (top, bottom) = Self::guide_band(line);
                (top + dy..bottom + dy).contains(&y)
                    && (!self.spread
                        || self
                            .leaf_at_x(x)
                            .and_then(|(at, _)| self.page(at))
                            .is_some_and(|leaf| std::ptr::eq(leaf, page)))
            });
            #[cfg(target_os = "ios")]
            if !on_band && self.selecting.is_none() && self.zoom_image_at(x, y) {
                return;
            }
            self.held = Some(if on_band { Held::Guide } else { Held::Text });
        }
        match self.held {
            Some(Held::Guide) if press != Press::Ended => self.guide_to(x, y),
            #[cfg(target_os = "ios")]
            Some(Held::Text) => {
                self.press_text(press, f32::from(position.x), y);
                // Apple 图书长按选中一个词时轻震一下；按在空白处没选中东西就不震。
                if press == Press::Began && self.selecting.is_some() {
                    crate::native::light_impact();
                }
            }
            _ => {}
        }
        if press == Press::Ended {
            self.held = None;
        }
    }

    /// 点左三分之一翻回上一页，右三分之一翻到下一页，中间显示或收起界面栏；Scroll 时点哪里都是显示或收起界面栏
    /// （录屏没有演示 Scroll，照 Apple 图书滚动时不按页翻的做法）。
    /// Line Guide 开着时按 Apple 的说明（录屏看不到手指）：点引导条上面或左页边，引导条上移一行；
    /// 点下面或右页边，下移一行；点在引导条上，显示或收起界面栏。界面栏不因此收起（录屏第 19.7–21.7 秒）。
    fn tap(&mut self, x: f32, y: f32, cx: &mut Context<Self>) {
        // 选区开着时点哪里都只是去掉选区（录屏第 100.5–103.5 秒）；点在高亮上出它的颜色条，不翻页。
        #[cfg(target_os = "ios")]
        if self.selecting.is_some() {
            self.clear_selection();
            return;
        }
        #[cfg(target_os = "ios")]
        if self.open_highlight_actions(x, y) || self.play_clip_at(x, y, cx) {
            return;
        }
        // 书内链接（目录页的章名、注释号）点了就跳过去，各种翻页方式都一样（Apple 图书也是）。
        if let Some(locator) = self.link_at(x, y) {
            self.jump_to(locator, cx);
            return;
        }
        if let Some((top, bottom)) = self.guided_band() {
            if x < MARGIN_X {
                self.move_guide(false);
            } else if x > self.page_width - MARGIN_X {
                self.move_guide(true);
            } else if y < top {
                self.move_guide(false);
            } else if y >= bottom {
                self.move_guide(true);
            } else {
                let next = if self.overlay == Overlay::None {
                    Overlay::Chrome
                } else {
                    Overlay::None
                };
                self.set_overlay(next);
            }
            return;
        }
        if self.scrolling {
            let next = if self.overlay == Overlay::None {
                Overlay::Chrome
            } else {
                Overlay::None
            };
            self.set_overlay(next);
        } else if let Some(right) = page_tap(x, self.page_width) {
            self.turn(right == self.forward_at_right(), true);
        } else if self.overlay == Overlay::None {
            self.set_overlay(Overlay::Chrome);
        } else {
            self.set_overlay(Overlay::None);
        }
    }

    /// 手指下面那个书内链接指向的位置。点在链接文字所在行的行框里、左右在链接文字之间才算。
    fn link_at(&self, x: f32, y: f32) -> Option<Locator> {
        let leaf = (!self.scrolling)
            .then(|| self.leaf_at_x(x))
            .flatten()
            .map(|(at, _)| at);
        let link = self.visible_pages().into_iter().find_map(|(at, dx, dy)| {
            if !self.scrolling && leaf != Some(at) {
                return None;
            }
            let page = self.page(at)?;
            self.links.get(at.spine)?.iter().find(|link| {
                page.lines.iter().any(|line| {
                    let from = link.range.start.max(line.start);
                    let to = link.range.end.min(line.end);
                    from < to
                        && (!self.scrolling || self.in_view(dy, line))
                        && (line.top + dy..line.bottom + dy).contains(&y)
                        && (line.carets[from - line.start]..line.carets[to - line.start])
                            .contains(&(x - dx))
                })
            })
        })?;
        let mut epub = self.epub.lock().ok()?;
        match resolve_link(&mut epub, link) {
            Ok(locator) => locator,
            Err(error) => {
                eprintln!("lectio: 链接 {} 解析失败：{error:#}", link.href);
                None
            }
        }
    }

    /// 推进一帧回弹，返回是否还要继续出帧。手指按着但还没拖动时，回弹照走。
    fn advance_turn(&mut self, now: Instant) -> bool {
        if !self.turn.settling {
            return self.turn.drag.is_some();
        }
        let dt = now
            .duration_since(self.turn.last_frame)
            .as_secs_f32()
            .min(1.0 / 30.0);
        self.turn.last_frame = now;
        let state = TURN_SPRING.step(
            SpringState {
                position: self.turn.offset,
                velocity: self.turn.velocity,
            },
            0.0,
            dt,
        );
        if TURN_SPRING.is_settled(state, 0.0, 0.1) {
            self.turn.offset = 0.0;
            self.turn.velocity = 0.0;
            self.turn.settling = false;
            self.save_progress();
            return self.turn.drag.is_some();
        }
        self.turn.offset = state.position;
        self.turn.velocity = state.velocity;
        true
    }

    fn on_screen(&self) -> Option<Range<Locator>> {
        if !self.scrolling {
            let first = self.page(self.at)?;
            let (last, _) = self
                .leaves(self.at)
                .max_by_key(|(at, _)| (at.spine, at.page))?;
            let last_page = self.page(last)?;
            return Some(
                Locator {
                    spine_index: self.at.spine,
                    char_offset: first.start,
                }..Locator {
                    spine_index: last.spine,
                    char_offset: last_page.end.max(last_page.start + 1),
                },
            );
        }
        let Locator {
            spine_index: spine,
            char_offset: start,
        } = self.anchor;
        let end = self
            .scroll_pages()
            .into_iter()
            .filter(|(at, _)| at.spine == spine)
            .filter_map(|(at, dy)| Some((dy, self.page(at)?)))
            .flat_map(|(dy, page)| page.lines.iter().map(move |line| (dy, line)))
            .filter(|(dy, line)| line.start < line.end && self.in_view(*dy, line))
            .map(|(_, line)| line.end)
            .max()
            .unwrap_or(start);
        Some(
            self.anchor..Locator {
                spine_index: spine,
                char_offset: end.max(start + 1),
            },
        )
    }

    fn toggle_bookmark(&mut self) {
        let Some(range) = self.on_screen() else {
            return;
        };
        let on_page = |bookmark: &Bookmark| range.contains(&bookmark.locator);
        let removed: Vec<Bookmark> = self.bookmarks.iter().copied().filter(on_page).collect();
        self.bookmarks.retain(|bookmark| !on_page(bookmark));
        for bookmark in &removed {
            if let Err(error) = self
                .library
                .remove_bookmark(&self.book_id, bookmark.locator)
            {
                eprintln!("lectio: 书签没有删掉：{error:#}");
            }
        }
        let message = if removed.is_empty() {
            let bookmark = Bookmark {
                locator: range.start,
                created_at: unix_now(),
            };
            if let Err(error) = self.library.add_bookmark(&self.book_id, bookmark) {
                eprintln!("lectio: 书签没有存上：{error:#}");
            }
            self.bookmarks.push(bookmark);
            self.bookmarks.sort_by_key(|bookmark| bookmark.locator);
            "Bookmark: Added"
        } else {
            "Bookmark: Removed"
        };
        self.notice = Some((tr(message).into(), Instant::now()));
    }

    fn is_bookmarked(&self) -> bool {
        self.on_screen().is_some_and(|range| {
            self.bookmarks
                .iter()
                .any(|bookmark| range.contains(&bookmark.locator))
        })
    }

    /// 一页正文从底到顶要画的东西，`text` 是要画的字的章内偏移范围（Scroll 时只画露出来的几行）。
    /// 插图要等 GPUI 解码好，没好的这一帧先不画，好了 GPUI 会再要一帧。
    fn page_paint(
        &self,
        at: Position,
        band: Option<Band>,
        mark: Option<Range<usize>>,
        text: Range<usize>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<Paint> {
        let mut paint = Vec::new();
        let Some(page) = self.page(at) else {
            return paint;
        };
        for image in &page.images {
            let decoded = if page.image_only {
                self.page_images.get(&image.href)
            } else {
                self.images
                    .get(&image.href)
                    .and_then(|source| source.clone().use_render_image(window, cx))
            };
            let Some(decoded) = decoded else {
                if page.image_only && self.page_images.finished(&image.href) {
                    let rect = image.rect;
                    let mut center_y = rect.y + rect.height / 2.0;
                    if self.scrolling
                        && rect.height > self.page_height - CONTENT_TOP - CONTENT_BOTTOM
                        && let Some((_, page_y)) = self
                            .scroll_pages()
                            .into_iter()
                            .find(|&(leaf, _)| leaf == at)
                    {
                        let top = rect.y.max(CONTENT_TOP - page_y);
                        let bottom =
                            (rect.y + rect.height).min(self.page_height - CONTENT_BOTTOM - page_y);
                        center_y = (top + bottom) / 2.0;
                    }
                    let width = self.leaf_width();
                    let shift = rect.x + (rect.width - width) / 2.0;
                    for (label, y) in [
                        ("Page image unavailable", center_y - 11.0),
                        ("You can still turn pages.", center_y + 11.0),
                    ] {
                        let mut line =
                            centered_glyphs(&tr(label), y, width, 8.0, rgb(0xe4e4e8), window);
                        for item in &mut line {
                            item.shift_x(shift);
                        }
                        paint.extend(line);
                    }
                }
                continue;
            };
            paint.push(Paint::Image {
                image: decoded,
                rect: image.rect,
            });
        }
        self.paint_highlights(at.spine, page, &text, &mut paint);
        self.paint_clips(at.spine, page, &text, &mut paint);
        self.paint_following(at.spine, page, &text, &mut paint);
        // 搜索命中垫在字底下，像系统的查找高亮。
        if let Some(mark) = mark {
            for rect in page.rects(mark.start.max(page.start), mark.end.min(page.end)) {
                paint.push(Paint::Quad {
                    rect: Rect {
                        x: rect.x - 1.0,
                        y: rect.y - 1.0,
                        width: rect.width + 2.0,
                        height: rect.height + 2.0,
                    },
                    radius: 3.0,
                    fill: Fill::Solid(Rgba {
                        r: 1.0,
                        g: 0.8,
                        b: 0.0,
                        a: 0.4,
                    }),
                    border: None,
                });
            }
        }
        paint.extend(self.glyph_paint(page, &text, 0.0));
        if let Some(band) = band {
            let veil = CONTENT_TOP - 8.0..self.page_height - CONTENT_BOTTOM + 8.0;
            paint.extend(self.band_paint(page, &band, 0.0, veil));
        }
        paint
    }

    fn spread_paint(
        &self,
        at: Position,
        chrome: f32,
        guide: Option<(Guide, f32)>,
        marked: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<Paint> {
        let band = guide.and_then(|(guide, strength)| {
            let mut lines = self.leaf_lines(at);
            let first = lines.next()?;
            let (leaf, line) = match guide {
                Guide::At(offset) if !(first.1.start..first.1.end).contains(&offset) => lines
                    .find(|(_, line)| (line.start..line.end).contains(&offset))
                    .unwrap_or(first),
                _ => first,
            };
            Some((leaf, self.band(line, strength)))
        });
        let mut paint = Vec::new();
        let mut band = band;
        for (leaf, dx) in self.leaves(at) {
            let band = if band.as_ref().is_some_and(|(at, _)| *at == leaf) {
                band.take().map(|(_, band)| band)
            } else {
                None
            };
            let mark = self
                .mark
                .as_ref()
                .filter(|(spine, _)| marked && *spine == leaf.spine)
                .map(|(_, range)| range.clone());
            let mut page = self.page_paint(leaf, band, mark, 0..usize::MAX, window, cx);
            if let Some(leaf_page) = self.page(leaf)
                && !leaf_page.image_only
            {
                let number = self.page_number(Locator {
                    spine_index: leaf.spine,
                    char_offset: leaf_page.start,
                });
                if self.spread {
                    page.extend(self.spread_folio(leaf, dx > 0.0, chrome, number, window));
                } else if chrome < 1.0 {
                    page.extend(self.folio_paint(1.0 - chrome, number, window));
                }
            }
            if dx != 0.0 {
                let scale = window.scale_factor();
                let dx = (dx * scale).round() / scale;
                for item in &mut page {
                    item.shift_x(dx);
                }
            }
            paint.extend(page);
        }
        paint
    }

    fn spread_folio(
        &self,
        at: Position,
        right: bool,
        chrome: f32,
        number: Option<usize>,
        window: &Window,
    ) -> Vec<Paint> {
        let width = self.leaf_width();
        let bottom = self.page_height - 32.0;
        let title = if right {
            self.current_toc(Locator {
                spine_index: at.spine,
                char_offset: self.page(at).map_or(0, |page| page.start),
            })
            .map_or(&self.title, |index| &self.toc[index].title)
        } else {
            self.notice
                .as_ref()
                .map_or(&self.title, |(notice, _)| notice)
        };
        let mut paint = Vec::new();
        let muted = self.theme().muted();
        if !right || chrome < 1.0 {
            let alpha = if right { 1.0 - chrome } else { 1.0 };
            paint.extend(centered_glyphs(
                title,
                HEADER_Y,
                width,
                chrome::HEADER_INSET,
                Rgba { a: alpha, ..muted },
                window,
            ));
        }
        if right
            && chrome > 0.0
            && let Some(pages) = self.chapter_pages(at.spine)
        {
            let remaining = pages.saturating_sub(at.page + 1);
            let label = if remaining == 1 {
                "{0} page left in chapter"
            } else {
                "{0} pages left in chapter"
            };
            let status = tr_numbers(label, &[remaining]);
            paint.extend(centered_glyphs(
                &status,
                HEADER_Y,
                width,
                chrome::HEADER_INSET,
                Rgba { a: chrome, ..muted },
                window,
            ));
        }
        if let Some(number) = number {
            if chrome < 1.0 {
                paint.extend(centered_glyphs(
                    &number.to_string(),
                    bottom,
                    width,
                    MARGIN_X,
                    Rgba {
                        a: 1.0 - chrome,
                        ..muted
                    },
                    window,
                ));
            }
            if chrome > 0.0
                && let Some(total) = self.total_pages()
            {
                let position = tr_numbers("{0} of {1}", &[number, total]);
                paint.extend(centered_glyphs(
                    &position,
                    bottom,
                    width,
                    MARGIN_X,
                    Rgba { a: chrome, ..muted },
                    window,
                ));
            }
        }
        paint
    }

    fn folio_paint(&self, opacity: f32, number: Option<usize>, window: &Window) -> Vec<Paint> {
        let muted = Rgba {
            a: opacity,
            ..self.theme().muted()
        };
        let header = self
            .notice
            .as_ref()
            .map_or(&self.title, |(notice, _)| notice);
        let mut paint = centered_glyphs(header, HEADER_Y, self.page_width, MARGIN_X, muted, window);
        if let Some(number) = number {
            paint.extend(centered_glyphs(
                &number.to_string(),
                FOLIO_Y.max(self.page_height - 50.0),
                self.page_width,
                MARGIN_X,
                muted,
                window,
            ));
        }
        paint
    }

    /// `page` 上章内偏移落在 `offsets` 里的字，下移 `dy`。
    fn glyph_paint(&self, page: &Page, offsets: &Range<usize>, dy: f32) -> Vec<Paint> {
        let theme = self.theme();
        page.runs
            .iter()
            .filter_map(|run| {
                let glyphs: Vec<(u32, f32, f32)> = run
                    .glyphs
                    .iter()
                    .filter(|glyph| offsets.contains(&glyph.offset))
                    .map(|glyph| (glyph.id, glyph.x, glyph.y + dy))
                    .collect();
                if glyphs.is_empty() {
                    return None;
                }
                let color = match run.ink {
                    Ink::Text => theme.text(),
                    Ink::Grey(level) => theme.grey(level),
                    Ink::Muted => theme.muted(),
                };
                Some(Paint::Glyphs {
                    font: run.font,
                    size: run.size,
                    color,
                    glyphs,
                })
            })
            .collect()
    }

    /// 引导条和压暗：`band` 在 `page` 上，这一页下移 `dy` 画；`veil` 是要压暗的纵向范围，引导条那一行除外。
    fn band_paint(&self, page: &Page, band: &Band, dy: f32, veil: Range<f32>) -> Vec<Paint> {
        let width = self.leaf_width();
        let (top, bottom) = (band.top + dy, band.bottom + dy);
        let mut paint = Vec::new();
        // 盖一层半透明的底色，字和插图一起朝底色褪去；页眉、页码不在正文区里，不受影响。
        for (from, to) in [(veil.start, top), (bottom, veil.end)] {
            paint.push(Paint::Quad {
                rect: Rect {
                    x: 0.0,
                    y: from,
                    width,
                    height: to - from,
                },
                radius: 0.0,
                fill: Fill::Solid(band.veil),
                border: None,
            });
        }
        // 引导条照录屏第 18 秒的亮度剖面：x 4–436 的胶囊，四周一圈软投影（下方最深、延到 9pt），
        // 条内顶上 9pt 渐暗，约 1pt 的亮边，条里是不透明的页面底色。GPUI 的投影不挖空元素本身，
        // 所以先铺底色再把这一行的字重画一遍。
        let rect = Rect {
            x: 4.0,
            y: top,
            width: width - 8.0,
            height: bottom - top,
        };
        let radius = rect.height / 2.0;
        let black = |alpha: f32| Rgba {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: alpha * band.strength,
        };
        paint.push(Paint::Shadow {
            rect,
            radius,
            color: black(0.065),
            offset_y: 3.0,
            blur: 5.0,
        });
        paint.push(Paint::Quad {
            rect,
            radius,
            fill: Fill::Solid(self.theme().background()),
            border: None,
        });
        paint.extend(self.glyph_paint(page, &band.line, dy));
        paint.push(Paint::Quad {
            rect,
            radius,
            fill: Fill::Down {
                from: black(0.035),
                to: black(0.0),
                until: 0.28,
            },
            border: None,
        });
        paint.push(Paint::Quad {
            rect,
            radius,
            fill: Fill::Solid(Rgba {
                r: 0.0,
                g: 0.0,
                b: 0.0,
                a: 0.0,
            }),
            border: Some(Rgba {
                r: 1.0,
                g: 1.0,
                b: 1.0,
                a: 0.6 * band.strength,
            }),
        });
        paint
    }

    /// 接下来最可能翻到的几页上的字和插图：翻页时是后一页、前一页、再后一页；Scroll 时是版心上下各一屏里的行。
    /// 字形的横向亚像素位置和颜色都和真画时一样，纵向位置不影响 GPUI 的字形缓存。
    /// 有插图还在后台解码时第二项是 false：解码好 GPUI 会再画一帧，那时再预热它。
    fn warm_paint(&self, window: &mut Window, cx: &mut App) -> (Vec<Paint>, bool) {
        let shown: Vec<(Position, Range<usize>)> = if self.scrolling {
            let reach = self.page_height;
            let top = CONTENT_TOP - SCROLL_FADE - reach;
            let bottom = self.page_height - CONTENT_BOTTOM + SCROLL_FADE + reach;
            let mut pages = self.scroll_pages();
            if let Some(&(first, y)) = pages.first()
                && let Some(previous) = self.step(first, false)
            {
                pages.insert(0, (previous, y - self.span(previous)));
            }
            if let Some(&(last, y)) = pages.last()
                && let Some(next) = self.step(last, true)
            {
                pages.push((next, y + self.span(last)));
            }
            pages
                .into_iter()
                .filter_map(|(at, y)| {
                    let page = self.page(at)?;
                    if page.image_only {
                        return Some((at, 0..0));
                    }
                    let lines = page.lines.iter();
                    let near = lines.filter(|line| y + line.bottom > top && y + line.top < bottom);
                    let start = near.clone().map(|line| line.start).min()?;
                    let end = near.map(|line| line.end).max()?;
                    Some((at, start..end))
                })
                .collect()
        } else {
            let next = self.step(self.at, true);
            [
                next,
                self.step(self.at, false),
                next.and_then(|next| self.step(next, true)),
            ]
            .into_iter()
            .flatten()
            .flat_map(|at| self.leaves(at).map(|(leaf, _)| (leaf, 0..usize::MAX)))
            .collect()
        };
        let mut paint = Vec::new();
        let mut decoded_all = true;
        for (at, text) in shown {
            let Some(page) = self.page(at) else {
                continue;
            };
            // 插图还没解码时这一下就开始在后台解码；解码好的画一遍，传进 GPU 的图集。
            for image in &page.images {
                let decoded = if page.image_only {
                    decoded_all &= self.page_images.finished(&image.href);
                    self.page_images.get(&image.href)
                } else if let Some(source) = self.images.get(&image.href) {
                    let decoded = source.clone().use_render_image(window, cx);
                    decoded_all &= decoded.is_some();
                    decoded
                } else {
                    None
                };
                if let Some(decoded) = decoded {
                    paint.push(Paint::Image {
                        image: decoded,
                        rect: image.rect,
                    });
                }
            }
            paint.extend(self.glyph_paint(page, &text, 0.0));
        }
        (paint, decoded_all)
    }

    /// Scroll 时的正文：露出来的各页叠在版心里，上下两头朝底色淡出；页眉、页码钉在原处，页码是估算的。
    /// `strength`、`guide` 是 Line Guide 的显现程度和引导位置，和翻页时一样。
    fn scroll_image_rect(&self, mut rect: Rect, y: f32) -> Rect {
        rect.y += y;
        #[cfg(target_os = "ios")]
        let rect = self.zoom_scroll_rect(rect);
        rect
    }

    fn scroll_view(
        &self,
        folio: f32,
        strength: f32,
        guide: Guide,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement + use<> {
        let (width, height) = (self.page_width, self.page_height);
        let top = CONTENT_TOP - SCROLL_FADE;
        let bottom = height - CONTENT_BOTTOM + SCROLL_FADE;
        let scale = window.scale_factor();
        let background = self.page_background();
        let mut layers = Vec::new();
        for (at, y) in self.scroll_pages() {
            let Some(page) = self.page(at) else {
                continue;
            };
            // 每一页的原点对齐设备像素：GPUI 把每个字形各自对齐，原点不对齐时各行会互相错动。
            let y = (y * scale).round() / scale;
            #[cfg(any(target_os = "ios", target_os = "macos"))]
            if page.image_only
                && let [image] = page.images.as_slice()
            {
                let mut rect = self.scroll_image_rect(image.rect, y);
                rect.y -= top;
                let preview = self.page_images.get(&image.href);
                if let Some(view) = self
                    .page_images
                    .strips
                    .view(&image.href, rect, preview.clone())
                {
                    layers.push(view);
                    continue;
                }
                if let Some(image) = preview {
                    let paint = vec![Paint::Image { image, rect }];
                    layers.push(page_view(0.0, 0.0, width, height, paint).into_any_element());
                    continue;
                }
            }
            let shown = page
                .lines
                .iter()
                .filter(|line| y + line.bottom > top && y + line.top < bottom);
            let text = shown.clone().map(|line| line.start).min().unwrap_or(0)
                ..shown.map(|line| line.end).max().unwrap_or(0);
            let mark = self
                .mark
                .as_ref()
                .filter(|(spine, _)| *spine == at.spine)
                .map(|(_, range)| range.clone());
            let paint = self.page_paint(at, None, mark, text, window, cx);
            layers.push(page_view(0.0, y - top, width, extent(page), paint).into_any_element());
        }
        if strength > 0.0
            && let Some((dy, page, line)) = self.guided_at(guide)
        {
            let dy = (dy * scale).round() / scale - top;
            let paint = self.band_paint(page, &self.band(line, strength), dy, 0.0..bottom - top);
            layers.push(page_view(0.0, 0.0, width, height, paint).into_any_element());
        }
        let clear = Rgba {
            a: 0.0,
            ..background
        };
        let edge = |angle: f32| {
            div()
                .absolute()
                .left_0()
                .w_full()
                .h(px(SCROLL_FADE))
                .bg(gpui::linear_gradient(
                    angle,
                    gpui::linear_color_stop(background, 0.0),
                    gpui::linear_color_stop(clear, 1.0),
                ))
        };
        let folio_paint = if folio > 0.0 && !self.comic_page() {
            self.folio_paint(folio, self.page_number(self.reading_at()), window)
        } else {
            Vec::new()
        };
        div()
            .absolute()
            .size_full()
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(top))
                    .w_full()
                    .h(px(bottom - top))
                    .overflow_hidden()
                    .children(layers)
                    .child(edge(180.0).top_0())
                    .child(edge(0.0).bottom_0()),
            )
            .child(page_view(0.0, 0.0, width, height, folio_paint))
    }

    /// 全屏的翻页手势层，接管每一次触摸：GPUI 不再把它识别成滚动或点按，点按由 `tap` 自己判断。
    /// 按钮和面板都是 UIKit 视图，落在它们上面的触摸到不了这里。
    fn gesture_layer(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let reader = cx.entity();
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                window.on_mouse_event(move |event: &TouchDragEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    if event.phase == TouchPhase::Started {
                        window.prevent_default();
                    }
                    reader.update(cx, |reader, cx| reader.touch(event, cx));
                });
            },
        )
        .absolute()
        .size_full()
    }
}

impl Render for Reader {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(target_os = "ios")]
        crate::ios::note_drawn();
        let viewport = window.viewport_size();
        let (width, height) = (f32::from(viewport.width), f32::from(viewport.height));
        self.page_width = width;
        self.page_height = height;
        let now = Instant::now();
        let palette = self.resolve_palette(window);
        #[cfg(not(target_os = "ios"))]
        {
            self.palette = palette;
        }
        #[cfg(target_os = "ios")]
        let previous_appearance = (self.theme().dark, self.palette);
        #[cfg(target_os = "ios")]
        let (appearance_pending, reveal) = if let Some((_, frames)) = &mut self.appearance_snapshot
        {
            // Metal 和 Core Animation 分开上屏。先让旧页快照盖住 Metal，再画新页，最后连同 UIKit 外观一起揭开。
            if self.palette != palette {
                self.palette = palette;
                *frames = 1;
                (true, None)
            } else if *frames > 0 {
                *frames -= 1;
                (true, None)
            } else {
                (
                    false,
                    self.appearance_snapshot
                        .take()
                        .map(|(snapshot, _)| snapshot),
                )
            }
        } else if self.palette != palette
            && self.layout_key.is_some()
            && let Some(snapshot) = crate::native::hold_current_page(window)
        {
            self.appearance_snapshot = Some((snapshot, 0));
            (true, None)
        } else {
            self.palette = palette;
            (false, None)
        };
        // 换主题、字号：旧的字淡出，到点换上新的（这时才重排），空白一会儿后新的字淡入。
        // 新排版的第一章还没排好就一直空白着，排好了再淡入，不让旧排版先淡回来再跳。
        let mut text_opacity = 1.0;
        if let Some(mut restyle) = self.restyle {
            let mut age = now.duration_since(restyle.since);
            if age >= RESTYLE_OUT
                && (self.theme, self.font_step) != (restyle.theme, restyle.font_step)
            {
                (self.theme, self.font_step) = (restyle.theme, restyle.font_step);
                self.save_settings();
            }
            let blank_until = RESTYLE_OUT + RESTYLE_GAP;
            if age > blank_until && self.shown_generation != self.generation {
                restyle.since = now - blank_until;
                self.restyle = Some(restyle);
                age = blank_until;
            }
            let share = |part: Duration, from: Duration| {
                (age.saturating_sub(from).as_secs_f32() / part.as_secs_f32()).min(1.0)
            };
            text_opacity = if age < RESTYLE_OUT {
                1.0 - share(RESTYLE_OUT, Duration::ZERO)
            } else {
                share(RESTYLE_IN, RESTYLE_OUT + RESTYLE_GAP)
            };
            if age >= RESTYLE_OUT + RESTYLE_GAP + RESTYLE_IN {
                self.restyle = None;
            } else {
                window.request_animation_frame();
            }
        }
        let theme = self.theme();
        let key = self.layout_for(width, height, window.insets().safe_area);
        if self.layout_key.as_ref() != Some(&key) {
            self.relayout(key, cx);
        }

        let turning = self.advance_turn(now);
        let turning = (self.scrolling && self.advance_scroll(now)) || turning;
        #[cfg(target_os = "ios")]
        let turning = self.advance_comic_zoom(now) || turning;
        #[cfg(target_os = "ios")]
        if !self.comic_page() {
            self.comic_zoom.clear();
        }
        let faded = self
            .turn
            .faded_from
            .filter(|(_, _, started)| now.duration_since(*started) < FAST_FADE);
        self.prefetch_page_images(faded.map(|(from, _, _)| from), window, cx);
        let turning = turning || faded.is_some();
        let fading = now.duration_since(self.overlay_changed) < FADE
            || now.duration_since(self.guide_toggled.0) < FADE;
        if self
            .notice
            .as_ref()
            .is_some_and(|(_, since)| now.duration_since(*since) >= NOTICE + FADE)
        {
            self.notice = None;
        }
        let noticing = self.notice.is_some()
            || self
                .font_changed
                .is_some_and(|since| now.duration_since(since) < NOTICE + FADE);
        let animating = turning || fading || noticing;
        if animating {
            window.request_animation_frame();
        }

        let chrome = self.presence(now, FADE, |o| o == Overlay::Chrome);

        #[cfg(target_os = "ios")]
        {
            crate::ios::set_animating(animating);
            // 录屏第 52、72 秒：设置面板开着时右上角的书签还在。界面栏收着时，有书签的页也留着它，
            // 随这一页滑进来显现（第 92.5 秒）。
            let shown = self.presence(now, FADE, |o| {
                o == Overlay::Chrome || (o == Overlay::Settings && !self.comic_page())
            });
            let on_page = if self.overlay == Overlay::None && self.is_bookmarked() {
                let fade_in = faded.map_or(1.0, |(_, _, started)| {
                    now.duration_since(started).as_secs_f32() / FAST_FADE.as_secs_f32()
                });
                (1.0 - (self.turn.offset.abs() / width).min(1.0))
                    * self.curl_bookmark(now)
                    * fade_in
            } else {
                0.0
            };
            if self.curl_fading(now) {
                window.request_animation_frame();
            }
            let bookmark = shown.max(on_page);
            let native_chrome = self.native_chrome(chrome, bookmark, width, height);
            let update_appearance = || {
                let status_bar_changed = crate::ios::set_status_bar(
                    self.overlay == Overlay::None,
                    if theme.dark || self.comic_page() {
                        gpui_ios::StatusBarContentStyle::Light
                    } else {
                        gpui_ios::StatusBarContentStyle::Dark
                    },
                );
                crate::native::chrome(window, native_chrome, status_bar_changed);
                crate::native::listening::sync(self.listening.status(), chrome > 0.0);
                match self.overlay {
                    Overlay::Contents => crate::native::update_contents(&self.native_contents()),
                    Overlay::Settings => {
                        crate::native::update_settings(self.native_settings(now));
                        if self.customizing.is_some() {
                            crate::native::update_customize(&self.native_customize(width, height));
                        }
                    }
                    Overlay::Search => crate::native::update_search(&self.native_search()),
                    Overlay::Note => crate::native::highlights::update_note_appearance(theme.dark),
                    _ => {}
                }
                if let Some(snapshot) = &reveal {
                    snapshot.reveal();
                }
            };
            if appearance_pending {
                window.request_animation_frame();
            } else if reveal.is_some() || previous_appearance != (theme.dark, self.palette) {
                crate::native::without_appearance_animation(update_appearance);
            } else {
                update_appearance();
            }
            if !appearance_pending {
                self.sync_comic_strip(chrome, native_chrome.comic.and_then(|comic| comic.position));
            }
            if self.drive_selection(now) {
                window.request_animation_frame();
            }
            self.drive_curl(window, cx);
        }

        // 整设备像素对齐：页面停在小数位置时，所有字形都会按新的亚像素位置重新光栅化。
        let scale = window.scale_factor();
        let offset = (self.turn.offset * scale).round() / scale;
        // Line Guide 开关时压暗淡入淡出；关掉后照着关的那一刻引导条的位置淡掉。
        let toggled =
            (now.duration_since(self.guide_toggled.0).as_secs_f32() / FADE.as_secs_f32()).min(1.0);
        let eased = 1.0 - (1.0 - toggled).powi(3);
        let (strength, guide) = match self.guide {
            Some(guide) => (eased, guide),
            None => (1.0 - eased, self.guide_toggled.1),
        };
        let guide_at = |guide| (strength > 0.0).then_some((guide, strength));
        let mut pages = Vec::new();
        if !self.scrolling {
            pages.push((self.at, offset, guide));
        }
        let forward = (offset < 0.0) == self.forward_at_right();
        if offset != 0.0
            && let Some(neighbor) = self.step(self.at, forward)
        {
            let guide = if forward {
                Guide::Pending
            } else {
                self.last_line_guide(neighbor)
            };
            pages.push((neighbor, offset - width.copysign(offset), guide));
        }
        // Fast Fade：淡出的那一页垫在下面，新的一页连同底色按进度盖上来。
        let mut fading_in = None;
        if let Some((from, from_guide, started)) = faded.filter(|_| !self.scrolling) {
            let progress = now.duration_since(started).as_secs_f32() / FAST_FADE.as_secs_f32();
            fading_in = Some((pages.remove(0), progress));
            pages = vec![(from, 0.0, from_guide)];
        }
        let folio = 1.0 - chrome;
        let scroll_view = self
            .scrolling
            .then(|| self.scroll_view(folio, strength, guide, window, cx));
        let warm_key = Warm {
            generation: self.generation,
            at: self.at,
            screen: if self.scrolling {
                (self.scroll.y / height).floor() as i32
            } else {
                0
            },
            theme: std::ptr::from_ref(theme).addr(),
        };
        let warm = (self.layout_key.is_some() && self.warmed.get() != Some(warm_key))
            .then(|| (warm_key, self.warm_paint(window, cx)));
        #[cfg(target_os = "ios")]
        let selection_paint = Some(self.selection_paint());
        #[cfg(not(target_os = "ios"))]
        let selection_paint: Option<Vec<Paint>> = None;
        #[cfg(target_os = "ios")]
        let zoom_paint = self.comic_zoom_paint();
        #[cfg(not(target_os = "ios"))]
        let zoom_paint: Option<Vec<Paint>> = None;

        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(self.page_background())
            .child(
                div().absolute().size_full().opacity(text_opacity).children(
                    pages
                        .into_iter()
                        .filter(|_| zoom_paint.is_none())
                        .map(|(at, dx, guide)| {
                            let paint =
                                self.spread_paint(at, chrome, guide_at(guide), true, window, cx);
                            page_view(dx, 0.0, width, height, paint)
                        }),
                ),
            )
            .children(zoom_paint.map(|paint| page_view(0.0, 0.0, width, height, paint)))
            .children(fading_in.map(|((at, dx, guide), progress)| {
                let paint = self.spread_paint(at, chrome, guide_at(guide), true, window, cx);
                div()
                    .absolute()
                    .size_full()
                    .bg(self.page_background())
                    .opacity(progress)
                    .child(page_view(dx, 0.0, width, height, paint))
            }))
            .children(scroll_view.map(|view| {
                div()
                    .absolute()
                    .size_full()
                    .opacity(text_opacity)
                    .child(view)
            }))
            .when_some(selection_paint, |root, paint| {
                root.child(page_view(offset, 0.0, width, height, paint))
            })
            .child(self.gesture_layer(cx))
            .when(
                chrome > 0.0 && (cfg!(not(target_os = "ios")) || !self.comic_page()),
                |root| root.child(self.render_chrome(chrome, now, height)),
            )
            .when_some(warm, |root, (key, (paint, complete))| {
                let warmed = self.warmed.clone();
                root.child(warm_view(
                    paint,
                    complete.then_some(key),
                    warmed,
                    now + WARM_UNTIL,
                ))
            })
    }
}

/// 没改过的主题：主题自己的字体和版式。
fn plain_customization() -> ThemeCustomization {
    ThemeCustomization {
        font: None,
        bold: false,
        layout: false,
        line_spacing: LINE_HEIGHT,
        character_spacing: 0.0,
        word_spacing: 0.0,
        margins: 0.0,
        columns: Columns::Auto,
        justify: true,
    }
}

pub(crate) fn page_tap(x: f32, width: f32) -> Option<bool> {
    let third = width / 3.0;
    if x < third {
        Some(false)
    } else if x > 2.0 * third {
        Some(true)
    } else {
        None
    }
}

/// 以 `center_y` 为垂直中心、横向居中的一行字。
pub(crate) fn centered_line(center_y: f32, size: f32) -> gpui::Div {
    div()
        .absolute()
        .left_0()
        .right_0()
        .top(px(center_y - size))
        .h(px(size * 2.0))
        .flex()
        .items_center()
        .justify_center()
        .text_size(px(size))
}

/// 一页叠在 (`dx`, `dy`) 处，照 `paint` 从底到顶画出来。
fn page_view(dx: f32, dy: f32, width: f32, height: f32, paint: Vec<Paint>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| paint_page(&paint, bounds.origin, window),
    )
    .absolute()
    .top(px(dy))
    .left(px(dx))
    .w(px(width))
    .h(px(height))
}

/// 把 `paint` 里的字形和插图在一块空的裁剪区里画一遍，屏幕上什么都不出现。GPUI 第一次画一个字形时要在主线程上
/// 量轮廓、光栅化（苹方一页新字几十毫秒），画过就留在图集里；翻到下一页前先在空闲的帧里做掉，翻页时就不卡。
/// 每帧做到 `until` 为止，没做完就再要一帧；做完把 `key` 记进 `warmed`（`paint` 不全时 `key` 是 None）。
fn warm_view(
    paint: Vec<Paint>,
    key: Option<Warm>,
    warmed: Rc<Cell<Option<Warm>>>,
    until: Instant,
) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |_, _, window, _| {
            let hidden = Some(ContentMask {
                bounds: gpui::Bounds::default(),
            });
            let done = window.with_content_mask(hidden, |window| {
                for paint in &paint {
                    match paint {
                        Paint::Image { image, rect } => {
                            if Instant::now() > until {
                                return false;
                            }
                            let bounds = gpui::Bounds::new(
                                point(px(rect.x), px(rect.y)),
                                gpui::size(px(rect.width), px(rect.height)),
                            );
                            window
                                .paint_image(
                                    bounds,
                                    bounds,
                                    gpui::Corners::default(),
                                    image.clone(),
                                    0,
                                    false,
                                )
                                .ok();
                        }
                        Paint::Glyphs {
                            font,
                            size,
                            color,
                            glyphs,
                        } => {
                            for &(id, x, y) in glyphs {
                                if Instant::now() > until {
                                    return false;
                                }
                                window
                                    .paint_glyph(
                                        point(px(x), px(y)),
                                        FontId(*font),
                                        GlyphId(id),
                                        px(*size),
                                        (*color).into(),
                                    )
                                    .ok();
                            }
                        }
                        Paint::Quad { .. } | Paint::Shadow { .. } => {}
                    }
                }
                true
            });
            if done {
                if key.is_some() {
                    warmed.set(key);
                }
            } else {
                window.request_animation_frame();
            }
        },
    )
    .absolute()
    .size_0()
}

/// 一页上的一笔，页内逻辑坐标。GPUI 的画布（`paint_page`）和卷页用的整页图（`curl::draw`）照同一张单子画，
/// 卷页的原生视图盖上来、撤下去时两边逐像素一致。
#[derive(Clone)]
enum Paint {
    Image {
        image: Arc<RenderImage>,
        rect: Rect,
    },
    /// 字形的 id 和基线原点。
    Glyphs {
        font: usize,
        size: f32,
        color: Rgba,
        glyphs: Vec<(u32, f32, f32)>,
    },
    /// `border` 是 1pt 描边的颜色。
    Quad {
        rect: Rect,
        radius: f32,
        fill: Fill,
        border: Option<Rgba>,
    },
    /// GPUI 的外投影：`rect` 下移 `offset_y` 后按 `blur` 模糊。
    Shadow {
        rect: Rect,
        radius: f32,
        color: Rgba,
        offset_y: f32,
        blur: f32,
    },
}

impl Paint {
    fn shift_x(&mut self, dx: f32) {
        match self {
            Self::Image { rect, .. } | Self::Quad { rect, .. } | Self::Shadow { rect, .. } => {
                rect.x += dx
            }
            Self::Glyphs { glyphs, .. } => {
                for (_, x, _) in glyphs {
                    *x += dx;
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
enum Fill {
    Solid(Rgba),
    /// 从上往下的线性渐变：顶边是 `from`，到高度的 `until` 处变成 `to`。
    Down {
        from: Rgba,
        to: Rgba,
        until: f32,
    },
}

fn paint_page(paint: &[Paint], origin: gpui::Point<Pixels>, window: &mut Window) {
    let bounds = |rect: &Rect| {
        gpui::Bounds::new(
            origin + point(px(rect.x), px(rect.y)),
            gpui::size(px(rect.width), px(rect.height)),
        )
    };
    for paint in paint {
        match paint {
            Paint::Image { image, rect } => {
                let bounds = bounds(rect);
                window
                    .paint_image(
                        bounds,
                        bounds,
                        gpui::Corners::default(),
                        image.clone(),
                        0,
                        false,
                    )
                    .ok();
            }
            Paint::Glyphs {
                font,
                size,
                color,
                glyphs,
            } => {
                for &(id, x, y) in glyphs {
                    window
                        .paint_glyph(
                            origin + point(px(x), px(y)),
                            FontId(*font),
                            GlyphId(id),
                            px(*size),
                            (*color).into(),
                        )
                        .ok();
                }
            }
            Paint::Quad {
                rect,
                radius,
                fill,
                border,
            } => {
                let background: gpui::Background = match *fill {
                    Fill::Solid(color) => color.into(),
                    Fill::Down { from, to, until } => gpui::linear_gradient(
                        180.0,
                        gpui::linear_color_stop(from, 0.0),
                        gpui::linear_color_stop(to, until),
                    ),
                };
                let mut quad = gpui::fill(bounds(rect), background).corner_radii(px(*radius));
                if let Some(color) = border {
                    quad = quad.border_widths(px(1.0)).border_color(*color);
                }
                window.paint_quad(quad);
            }
            Paint::Shadow {
                rect,
                radius,
                color,
                offset_y,
                blur,
            } => window.paint_drop_shadows(
                bounds(rect),
                gpui::Corners::all(px(*radius)),
                &[BoxShadow {
                    color: (*color).into(),
                    offset: point(px(0.0), px(*offset_y)),
                    blur_radius: px(*blur),
                    spread_radius: px(0.0),
                    inset: false,
                }],
            ),
        }
    }
}

/// 以 `center_y` 为垂直中心、在页面上横向居中的一行 14pt 字（页眉、页码），用窗口的默认字体，
/// 落点和 `centered_line` 里的文字元素一样。
fn centered_glyphs(
    text: &str,
    center_y: f32,
    page_width: f32,
    inset: f32,
    color: Rgba,
    window: &Window,
) -> Vec<Paint> {
    let size = 14.0;
    let text_system = window.text_system();
    let run = TextRun {
        len: 0,
        font: window.text_style().font(),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let layout = |text: &str| {
        text_system.layout_line(
            text,
            px(size),
            &[TextRun {
                len: text.len(),
                ..run.clone()
            }],
            None,
        )
    };
    let available = px((page_width - 2.0 * inset).floor());
    let mut line = layout(text);
    if line.width > available {
        line = layout("…");
        if line.width > available {
            return Vec::new();
        }
        let boundaries: Vec<_> = text.grapheme_indices(true).map(|(byte, _)| byte).collect();
        let mut first = 1;
        let mut end = boundaries.len();
        let mut prefix = String::new();
        while first < end {
            let middle = first.midpoint(end);
            prefix.clear();
            prefix.push_str(&text[..boundaries[middle]]);
            prefix.push('…');
            let candidate = layout(&prefix);
            if candidate.width <= available {
                line = candidate;
                first = middle + 1;
            } else {
                end = middle;
            }
        }
    }
    // GPUI 的文字元素把宽度向上取整到整点，居中后左边对齐到设备像素。
    let scale = window.scale_factor();
    let left =
        round_half_toward_zero((page_width - f32::from(line.width).ceil()) / 2.0 * scale) / scale;
    let baseline = center_y + (f32::from(line.ascent) - f32::from(line.descent)) / 2.0;
    line.runs
        .iter()
        .map(|run| Paint::Glyphs {
            font: run.font_id.0,
            size,
            color,
            glyphs: run
                .glyphs
                .iter()
                .map(|glyph| (glyph.id.0, left + f32::from(glyph.position.x), baseline))
                .collect(),
        })
        .collect()
}

/// GPUI 对齐设备像素的取整：恰在一半时朝零取。
fn round_half_toward_zero(value: f32) -> f32 {
    (value.abs() - 0.5).ceil().copysign(value)
}

pub(crate) fn unix_now() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |since| since.as_secs() as i64)
}

/// 一页上的东西排到多低：Scroll 时就是这一页的高度。
fn extent(page: &Page) -> f32 {
    let text = page.lines.last().map_or(0.0, |line| line.bottom);
    page.images
        .iter()
        .map(|image| image.rect.y + image.rect.height)
        .fold(text, f32::max)
}

/// 含 `offset` 的那一行的顶边，在它前面没有行时是 0。
fn line_top(page: &Page, offset: usize) -> f32 {
    page.lines
        .iter()
        .take_while(|line| line.start <= offset)
        .last()
        .map_or(0.0, |line| line.top)
}

/// Line Guide 在一页上的样子：引导条框住的那一行，盖在其余正文上的颜色，和开关过渡中的显现程度。
struct Band {
    top: f32,
    bottom: f32,
    line: Range<usize>,
    veil: Rgba,
    strength: f32,
}

/// 在后台线程读出一章、排版。`folio_spec` 是数页码用的翻页排法，和 `spec` 一样时为 None。每章用一个新的 `WindowTextSystem`：它的行缓存只能靠帧结束时清理，后台用完即丢。
/// 正文用主题的字体，还是先找出版者在 CSS 里写的字体（装了才用，没装就退回主题字体）。
enum ChapterFonts<'a> {
    Theme(&'a [Font; 2]),
    PublisherElse(&'a [Font; 2]),
}

fn lay_out(
    epub: &Mutex<Epub>,
    spine: usize,
    (spec, folio_spec): (&PageSpec, Option<&PageSpec>),
    image_layout: ImagePageLayout,
    fonts: ChapterFonts,
    text_system: &Arc<TextSystem>,
    known_images: &HashSet<String>,
) -> Result<ChapterLayout> {
    let (fonts, use_publisher_font) = match fonts {
        ChapterFonts::Theme(fonts) => (fonts, false),
        ChapterFonts::PublisherElse(fonts) => (fonts, true),
    };
    let (blocks, images, families, links, anchors) = {
        let mut epub = epub.lock().map_err(|_| anyhow!("EPUB 锁已损坏"))?;
        let chapter = read_chapter(&mut epub, spine)?;
        if let Some(pages) = layout_image_pages(&chapter.blocks, image_layout) {
            let folios = pages.iter().map(|page| page.start).collect();
            return Ok(ChapterLayout {
                pages,
                images: Vec::new(),
                folios,
                links: chapter.links,
                anchors: chapter.anchors,
            });
        }
        let (blocks, families, links, anchors) = (
            chapter.blocks,
            chapter.families,
            chapter.links,
            chapter.anchors,
        );
        let mut images = Vec::new();
        let hrefs = blocks.iter().flat_map(|block| {
            let figure = match &block.kind {
                BlockKind::Image { href, .. } => Some(href),
                _ => None,
            };
            figure
                .into_iter()
                .chain(block.inline_images.iter().map(|image| &image.href))
        });
        let mut seen = HashSet::new();
        for href in hrefs {
            if known_images.contains(href) || !seen.insert(href) {
                continue;
            }
            match epub.read(href) {
                Ok(bytes) => images.push((
                    href.clone(),
                    Arc::new(page_images::image_source(href, bytes)),
                )),
                Err(error) => eprintln!("lectio: 读不出图片 {href}：{error:#}"),
            }
        }
        (blocks, images, families, links, anchors)
    };
    let publisher_fonts = if use_publisher_font && !families.is_empty() {
        let installed = text_system.all_font_names();
        families
            .iter()
            .find_map(|family| {
                let family = match family.to_ascii_lowercase().as_str() {
                    "serif" => "Palatino",
                    "sans-serif" => "Helvetica Neue",
                    "monospace" => "Menlo",
                    _ => family,
                };
                installed
                    .iter()
                    .find(|name| name.eq_ignore_ascii_case(family))
            })
            .map(|family| {
                fonts.clone().map(|mut font| {
                    font.family = family.clone().into();
                    font
                })
            })
    } else {
        None
    };
    let fonts = publisher_fonts.as_ref().unwrap_or(fonts);
    let shaper = WindowTextSystem::new(text_system.clone());
    let mut shape = |text: &str, font: usize, size: f32| {
        let run = TextRun {
            len: text.len(),
            font: fonts[font].clone(),
            color: gpui::black(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let layout = shaper.layout_line(text, px(size), &[run], None);
        Shaped {
            width: layout.width.into(),
            ascent: layout.ascent.into(),
            descent: layout.descent.into(),
            glyphs: layout
                .runs
                .iter()
                .flat_map(|run| {
                    run.glyphs.iter().map(|glyph| ShapedGlyph {
                        font: run.font_id.0,
                        id: glyph.id.0,
                        x: glyph.position.x.into(),
                        byte: glyph.index,
                    })
                })
                .collect(),
        }
    };
    let pages = layout_chapter(&blocks, spec, &mut shape);
    let starts = |pages: &[Page]| pages.iter().map(|page| page.start).collect();
    let folios = match folio_spec {
        Some(folio_spec) => starts(&layout_chapter(&blocks, folio_spec, &mut shape)),
        None => starts(&pages),
    };
    Ok(ChapterLayout {
        pages,
        images,
        folios,
        links,
        anchors,
    })
}
