use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Result, anyhow};
use gpui::{
    App, BoxShadow, Context, DispatchPhase, Font, FontId, FontWeight, GlyphId, Image, ImageFormat,
    IntoElement, Pixels, PlatformTextSystem, Point, Render, RenderImage, Rgba, SharedString,
    SpringConfig, SpringState, Task, TextRun, TextSystem, TouchDragEvent, TouchPhase, Window,
    WindowTextSystem, canvas, div, font, point, prelude::*, px,
};
use lectio_core::epub::Epub;
use lectio_core::flow::{BlockKind, Locator, load_chapter};
use lectio_core::library::{
    Appearance, Bookmark, Columns, Library, PageTurn, ReaderSettings, ThemeCustomization, book_id,
};
use lectio_core::typeset::{
    Ink, Page, PageLine, PageSpec, Rect, Shaped, ShapedGlyph, layout_chapter,
};

use crate::theme::{DARK_THEMES, THEMES, Theme};

mod chrome;
#[cfg(target_os = "ios")]
mod curl;
#[cfg(target_os = "ios")]
mod probe;
mod search;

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
/// Customize Theme 的字体列表只列这台设备上装着的：宋体、楷体、圆体在 iOS 上要另行下载，没下载时不出现。
const FONT_CHOICES: [(&str, &str); 6] = [
    ("苹方", "PingFang SC"),
    ("宋体", "Songti SC"),
    ("楷体", "Kaiti SC"),
    ("圆体", "Yuanti SC"),
    ("冬青黑体", "Hiragino Sans GB"),
    ("黑体", "Heiti SC"),
];
const FOLIO_Y: f32 = 906.0;

/// Fast Fade 一次翻页的淡变时长。录屏没有演示 Fast Fade，按 Apple 图书的实际手感取 100–150ms 的中间。
const FAST_FADE: Duration = Duration::from_millis(120);
/// 翻页的弹簧：接近临界阻尼，约 0.3 秒到位，松手时的速度原样带进来。
const TURN_SPRING: SpringConfig = SpringConfig::new(500.0, 43.8, 1.0);
/// 界面栏、书签提示和字号刻度的淡入淡出。
const FADE: Duration = Duration::from_millis(220);
/// 状态提示（Bookmark: Added、Line Guide: On）显现多久才开始淡出，量自录屏第 17.6–20.7 秒。
const NOTICE: Duration = Duration::from_millis(3000);
/// 换主题时正文先淡出、空一会儿、再以新主题淡入，量自录屏第 52.3–52.8 秒（清单 P14）。
const RESTYLE_OUT: Duration = Duration::from_millis(100);
const RESTYLE_GAP: Duration = Duration::from_millis(150);
const RESTYLE_IN: Duration = Duration::from_millis(150);
/// 与 GPUI 手势识别的 touch_slop 一致：移动不超过它算点按。
const TOUCH_SLOP: f32 = 8.0;
/// 按住不动这么久算长按（`long_press`）：之后的拖动不再翻页。
const LONG_PRESS: Duration = Duration::from_millis(500);

/// 页面上面盖着什么。“…”菜单开着时还是 Chrome：菜单是 UIKit 的，开合由它自己管。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Overlay {
    None,
    Chrome,
    Contents,
    Settings,
    Search,
}

/// Line Guide 把其余各行压暗的档位（"…"菜单里的 Background Dimming）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dimming {
    High,
    Medium,
    Low,
    None,
}

impl Dimming {
    /// 其余各行朝底色褪去多少。High 量自录屏第 18–22 秒：底色不变，字的墨色只剩一成；
    /// 其余三档录屏里没出现，依次减弱。
    fn fade(self) -> f32 {
        match self {
            Dimming::High => 0.9,
            Dimming::Medium => 0.7,
            Dimming::Low => 0.45,
            Dimming::None => 0.0,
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Position {
    spine: usize,
    page: usize,
}

/// 决定分页结果的全部设置；任何一项变了就重排。
#[derive(Clone, PartialEq)]
struct LayoutKey {
    width: f32,
    height: f32,
    font_size: f32,
    family: SharedString,
    weight: FontWeight,
    heading_weight: FontWeight,
    margin: f32,
    line_height: f32,
    letter_spacing: f32,
    word_spacing: f32,
    justify: bool,
    columns: usize,
}

/// 当前页的水平位移和拖动、回弹状态。`offset` 为负时右边的下一页露出来。
struct Turn {
    offset: f32,
    velocity: f32,
    drag: Option<Drag>,
    settling: bool,
    last_frame: Instant,
    /// Fast Fade 时正在淡出的那一页、它上面引导条那一行的首字偏移和开始淡变的时刻。
    faded_from: Option<(Position, usize, Instant)>,
}

struct Drag {
    start_x: f32,
    start_y: f32,
    moved: bool,
    samples: Vec<(Instant, f32)>,
    /// 按住不动 `LONG_PRESS` 后开始长按的计时；这次触摸结束就丢掉，计时随之取消。
    _hold: Task<()>,
}

struct ChapterLayout {
    pages: Vec<Page>,
    images: Vec<(String, Arc<Image>)>,
}

/// 点了界面栏上的 ✕：外壳收起阅读器，回到书库。
pub struct CloseBook;

impl gpui::EventEmitter<CloseBook> for Reader {}

pub struct Reader {
    library: Library,
    book_id: String,
    /// 书库里存着的位置，和 `anchor` 不同时才写。
    saved: Locator,
    title: SharedString,
    /// 目录项的标题和它指向的 spine 项。
    toc: Vec<(SharedString, usize)>,
    epub: Arc<Mutex<Epub>>,
    serif_family: SharedString,
    /// 设备上有的字体：(名字, 字体族)。
    fonts: Vec<(SharedString, SharedString)>,
    chapters: Vec<Option<Arc<Vec<Page>>>>,
    images: HashMap<String, Arc<Image>>,
    layout_key: Option<LayoutKey>,
    generation: usize,
    shown_generation: usize,
    _layout: Task<()>,
    at: Position,
    /// 用户最后停留处的位置。重排按它找页，连续改几次字号也不会一点点往前漂。
    anchor: Locator,
    turn: Turn,
    page_width: f32,
    page_height: f32,
    overlay: Overlay,
    overlay_from: Overlay,
    overlay_changed: Instant,
    theme: usize,
    /// 刚点的主题和点的时刻：旧主题的字淡出后才换上它（`RESTYLE_OUT`）。
    restyle: Option<(Instant, usize)>,
    font_step: usize,
    page_turn: PageTurn,
    appearance: Appearance,
    /// 每个主题在 Customize Theme 里改成的样子，下标同 `THEMES`。
    customizations: [ThemeCustomization; 6],
    /// Customize Theme 开着时，打开那一刻当前主题的样子：点 ✕ 回到它。
    customizing: Option<ThemeCustomization>,
    /// 系统是深色外观（Match Device 跟着它），由原生层在启动和系统切换时告诉 Reader。
    system_dark: bool,
    /// 周围暗（Match Surroundings 跟着它）。iOS 没有公开的环境光接口，用屏幕亮度代替：
    /// 自动亮度开着时，它随环境光变。
    surroundings_dark: bool,
    bookmarks: Vec<Bookmark>,
    notice: Option<(SharedString, Instant)>,
    /// 上次调字号的时间：设置面板在 A/A 下面短暂显示字号档位。
    font_changed: Option<Instant>,
    /// Line Guide 开着时，引导条所在那一行的首字偏移；不在当前页上时引导条停在本页第一行。
    guide: Option<usize>,
    /// 上一次开或关 Line Guide 的时刻和那时引导条所在的行：压暗照着它淡入淡出。
    guide_toggled: (Instant, usize),
    dimming: Dimming,
    /// 正在进行的长按，从 `Press::Began` 到 `Press::Ended`。
    held: Option<Held>,
    search: search::Search,
    /// 从搜索结果跳过来时标出的那处命中：spine 项和章内字符范围。翻页就去掉。
    mark: Option<(usize, Range<usize>)>,
    #[cfg(target_os = "ios")]
    curl: curl::Curl,
}

impl Reader {
    pub(crate) fn default_settings() -> ReaderSettings {
        ReaderSettings {
            theme: THEMES[DEFAULT_THEME].name.to_string(),
            font_size: FONT_SIZES[DEFAULT_FONT_STEP],
            page_turn: DEFAULT_PAGE_TURN,
            appearance: Appearance::Light,
        }
    }

    /// `text_system` 是 GPUI 窗口用的那个平台文字系统：卷页的整页图要它的字形蒙版。
    pub fn open(
        path: &Path,
        library_path: &Path,
        #[cfg_attr(not(target_os = "ios"), expect(unused_variables))] text_system: Arc<
            dyn PlatformTextSystem,
        >,
        cx: &App,
    ) -> Result<Reader> {
        let epub = Epub::open(path)?;
        let book_id = book_id(path)?;
        let library = Library::open(library_path)?;
        let saved = library.open_book(&book_id, &epub.title, unix_now())?;
        let bookmarks = library.bookmarks(&book_id)?;
        let settings = library.reader_settings(Self::default_settings())?;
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
                Some((SharedString::from(entry.title.clone()), spine))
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
        let fonts = FONT_CHOICES
            .iter()
            .filter(|(_, family)| has(family))
            .map(|&(name, family)| (name.into(), family.into()))
            .collect();
        let now = Instant::now();
        Ok(Reader {
            library,
            book_id,
            saved,
            title: epub.title.clone().into(),
            chapters: vec![None; epub.spine.len()],
            toc,
            epub: Arc::new(Mutex::new(epub)),
            serif_family: serif_family.into(),
            fonts,
            images: HashMap::new(),
            layout_key: None,
            generation: 0,
            shown_generation: 0,
            _layout: Task::ready(()),
            // 先停在那一章的第一页，排好后 `accept` 按 `anchor` 找到含它的那一页。
            at: Position {
                spine: saved.spine_index,
                page: 0,
            },
            anchor: saved,
            turn: Turn {
                offset: 0.0,
                velocity: 0.0,
                drag: None,
                settling: false,
                last_frame: now,
                faded_from: None,
            },
            page_width: 440.0,
            page_height: 956.0,
            overlay: Overlay::None,
            overlay_from: Overlay::None,
            overlay_changed: now,
            theme,
            restyle: None,
            font_step,
            page_turn: settings.page_turn,
            appearance: settings.appearance,
            customizations,
            customizing: None,
            system_dark: false,
            surroundings_dark: false,
            bookmarks,
            notice: None,
            font_changed: None,
            guide: None,
            guide_toggled: (now - FADE, 0),
            dimming: Dimming::High,
            held: None,
            search: search::Search {
                query: SharedString::default(),
                found: Vec::new(),
                searching: false,
                recent: Vec::new(),
                task: Task::ready(()),
            },
            mark: None,
            #[cfg(target_os = "ios")]
            curl: curl::Curl::new(text_system, now),
        })
    }

    fn theme(&self) -> &'static Theme {
        if self.night() {
            &DARK_THEMES[self.theme]
        } else {
            &THEMES[self.theme]
        }
    }

    /// 主题自己的字体：衬线主题用宋体（没装时退回苹方），其余用苹方。
    fn theme_family(&self) -> SharedString {
        if self.theme().serif {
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
    fn layout_for(&self, width: f32, height: f32) -> LayoutKey {
        let theme = self.theme();
        let custom = self.customization();
        let spacing = custom.layout.then_some(custom);
        LayoutKey {
            width,
            height,
            font_size: FONT_SIZES[self.font_step],
            family: custom
                .font
                .clone()
                .map_or_else(|| self.theme_family(), SharedString::from),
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
            margin: MARGIN_X + spacing.map_or(0.0, |custom| width * custom.margins / 100.0),
            line_height: spacing.map_or(LINE_HEIGHT, |custom| custom.line_spacing),
            letter_spacing: spacing.map_or(0.0, |custom| custom.character_spacing / 100.0),
            word_spacing: spacing.map_or(0.0, |custom| custom.word_spacing / 100.0),
            justify: custom.justify,
            // 竖着拿的 iPhone 上 Auto Set 是一栏（清单 I24）。
            columns: match custom.columns {
                Columns::Auto | Columns::One => 1,
                Columns::Two => 2,
            },
        }
    }

    /// 外观此刻是不是深色。
    fn night(&self) -> bool {
        match self.appearance {
            Appearance::Light => false,
            Appearance::Dark => true,
            Appearance::MatchDevice => self.system_dark,
            Appearance::MatchSurroundings => self.surroundings_dark,
        }
    }

    fn pages(&self, spine: usize) -> Option<&Arc<Vec<Page>>> {
        self.chapters.get(spine)?.as_ref()
    }

    fn page(&self, at: Position) -> Option<&Page> {
        self.pages(at.spine)?.get(at.page)
    }

    /// 相邻的一页。下一章还没排好时返回 None，翻页就停在这里。
    fn step(&self, at: Position, forward: bool) -> Option<Position> {
        let pages = self.pages(at.spine)?;
        if forward {
            if at.page + 1 < pages.len() {
                return Some(Position {
                    spine: at.spine,
                    page: at.page + 1,
                });
            }
            let spine = at.spine + 1;
            self.pages(spine)?;
            return Some(Position { spine, page: 0 });
        }
        if at.page > 0 {
            return Some(Position {
                spine: at.spine,
                page: at.page - 1,
            });
        }
        let spine = at.spine.checked_sub(1)?;
        let pages = self.pages(spine)?;
        Some(Position {
            spine,
            page: pages.len() - 1,
        })
    }

    /// 全书页码（从 1 开始）。前面有章节还没排好时不知道。
    fn page_number(&self, at: Position) -> Option<usize> {
        let before: Option<usize> = (0..at.spine).map(|s| self.pages(s).map(|p| p.len())).sum();
        Some(before? + at.page + 1)
    }

    fn total_pages(&self) -> Option<usize> {
        (0..self.chapters.len())
            .map(|s| self.pages(s).map(|p| p.len()))
            .sum()
    }

    fn go_to(&mut self, at: Position) {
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
            self.guide = Some(start);
        }
    }

    /// 跳到书里某处。那一章还没排好时先停在它的第一页，排好后 `accept` 按 `anchor` 找准页。
    fn jump_to(&mut self, locator: Locator) {
        let page = self
            .pages(locator.spine_index)
            .map_or(0, |pages| page_for(pages, locator.char_offset));
        self.at = Position {
            spine: locator.spine_index,
            page,
        };
        self.anchor = locator;
        self.turn.offset = 0.0;
        self.turn.velocity = 0.0;
        self.turn.settling = false;
        self.save_progress();
    }

    /// 每次翻页落定、每次跳转都写，不去抖：书库开了 WAL，提交不等 fsync（见 `Library::open`），主线程上写得起。
    fn save_progress(&mut self) {
        if self.anchor == self.saved {
            return;
        }
        // 书库里显示的百分比；全书还没排完时算不出来，留着上次的。
        let progress = self
            .page_number(self.at)
            .zip(self.total_pages())
            .map(|(page, total)| page as f64 / total as f64);
        match self
            .library
            .save_progress(&self.book_id, self.anchor, progress)
        {
            Ok(()) => self.saved = self.anchor,
            Err(error) => eprintln!("lectio: 阅读进度没有存上：{error:#}"),
        }
    }

    /// 主题、字号、翻页方式一改就存，下次打开任何一本书都照这样。
    fn save_settings(&self) {
        let settings = ReaderSettings {
            theme: self.theme().name.to_string(),
            font_size: FONT_SIZES[self.font_step],
            page_turn: self.page_turn,
            appearance: self.appearance,
        };
        if let Err(error) = self.library.save_reader_settings(&settings) {
            eprintln!("lectio: 阅读设置没有存上：{error:#}");
        }
    }

    /// 当前页所在的目录项：spine 不超过当前页的最后一项。
    fn current_toc(&self) -> Option<usize> {
        self.toc
            .iter()
            .rposition(|(_, spine)| *spine <= self.at.spine)
    }

    fn relayout(&mut self, key: LayoutKey, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        let spine_count = self.chapters.len();
        let first = self.anchor.spine_index;
        // 先排读者所在的一章，再由近及远排其余各章。
        let order: Vec<usize> = std::iter::once(first)
            .chain((1..spine_count).flat_map(|d| [first + d, first.wrapping_sub(d)]))
            .filter(|&spine| spine < spine_count)
            .collect();
        let spec = PageSpec {
            content: Rect {
                x: key.margin,
                y: CONTENT_TOP,
                width: key.width - 2.0 * key.margin,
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
        let epub = self.epub.clone();
        let known_images: Arc<HashSet<String>> = Arc::new(self.images.keys().cloned().collect());
        self.layout_key = Some(key);
        self._layout = cx.spawn(async move |this, cx| {
            for spine in order {
                let (epub, fonts, text_system, known_images) = (
                    epub.clone(),
                    fonts.clone(),
                    text_system.clone(),
                    known_images.clone(),
                );
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        lay_out(&epub, spine, &spec, &fonts, &text_system, &known_images)
                    })
                    .await;
                let accepted = this.update(cx, |reader, cx| {
                    reader.accept(generation, spine, result, cx);
                });
                if accepted.is_err() {
                    return;
                }
            }
        });
    }

    fn accept(
        &mut self,
        generation: usize,
        spine: usize,
        result: Result<ChapterLayout>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        let layout = result.unwrap_or_else(|error| {
            eprintln!("lectio: 第 {spine} 个 spine 项排版失败：{error:#}");
            ChapterLayout {
                pages: Vec::new(),
                images: Vec::new(),
            }
        });
        // 新一轮的第一章（读者所在的那章）到了才换掉旧结果，重排期间屏幕上不会空白。
        if self.shown_generation != generation {
            self.shown_generation = generation;
            self.chapters.iter_mut().for_each(|chapter| *chapter = None);
        }
        self.images.extend(layout.images);
        let mut pages = layout.pages;
        if pages.is_empty() {
            pages.push(Page {
                start: 0,
                end: 0,
                runs: Vec::new(),
                images: Vec::new(),
                lines: Vec::new(),
            });
        }
        if spine == self.anchor.spine_index {
            self.at = Position {
                spine,
                page: page_for(&pages, self.anchor.char_offset),
            };
        }
        self.chapters[spine] = Some(Arc::new(pages));
        cx.notify();
    }

    fn set_overlay(&mut self, overlay: Overlay) {
        if overlay == self.overlay {
            return;
        }
        self.overlay_from = self.overlay;
        self.overlay = overlay;
        self.overlay_changed = Instant::now();
        // 菜单收起的空隙里按下、面板出来后才抬起的触摸不再算点按，否则它会把 overlay 改回 None，
        // 面板开着却不再刷新（模拟器上点完 Search Book 立刻点搜索框时遇到过）。
        if matches!(
            overlay,
            Overlay::Contents | Overlay::Settings | Overlay::Search
        ) {
            self.turn.drag = None;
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
    /// 卷页只在 iPhone 上有，Mac 上的调试窗口照横滑翻。
    fn turn(&mut self, forward: bool, by_hand: bool) {
        if by_hand && self.overlay == Overlay::Chrome {
            self.set_overlay(Overlay::None);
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
        #[cfg(target_os = "ios")]
        if self.page_turn == PageTurn::Curl {
            self.queue_curl(forward);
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
        self.turn.offset += if forward {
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
        self.go_to(next);
        self.mark = None;
        // 往回翻时引导条接着读的顺序停在上一页的末行。
        if !forward
            && self.guide.is_some()
            && let Some(last) = self
                .page(self.at)
                .and_then(|page| page.lines.iter().rfind(|line| line.start < line.end))
        {
            self.guide = Some(last.start);
        }
        true
    }

    /// 拖动是不是拖着页面横滑。卷页时拖动归 UIKit 的翻页控制器，Mac 上的调试窗口没有卷页，照横滑；
    /// Fast Fade 的页面不跟手，松手时按扫的方向淡到相邻一页。
    fn drags_pages(&self) -> bool {
        match self.page_turn {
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

    /// 当前页上引导条所在的行。Line Guide 关着或这一页没有文字时是 None。
    fn guided_line(&self) -> Option<&PageLine> {
        guided_line(self.page(self.at)?, self.guide?)
    }

    /// 引导条往下或往上移一行，走出这一页就翻页。
    fn move_guide(&mut self, down: bool) {
        let Some(page) = self.page(self.at) else {
            return;
        };
        let lines: Vec<&PageLine> = page
            .lines
            .iter()
            .filter(|line| line.start < line.end)
            .collect();
        let Some(current) = self
            .guided_line()
            .and_then(|guided| lines.iter().position(|line| line.start == guided.start))
        else {
            return;
        };
        let target = if down {
            lines.get(current + 1)
        } else {
            current.checked_sub(1).and_then(|index| lines.get(index))
        };
        if let Some(line) = target {
            self.guide = Some(line.start);
            return;
        }
        self.turn(down, false);
    }

    /// 引导条移到离 `y` 最近的一行（按住引导条后拖动）。
    fn guide_to(&mut self, y: f32) {
        let distance = |line: &&PageLine| (line.top - y).max(y - line.bottom).max(0.0);
        if let Some(line) = self.page(self.at).and_then(|page| {
            page.lines
                .iter()
                .filter(|line| line.start < line.end)
                .min_by(|a, b| distance(a).total_cmp(&distance(b)))
        }) {
            self.guide = Some(line.start);
        }
    }

    /// Line Guide 在一页上的样子：框住 `line`，其余正文按压暗档位朝底色褪去；`strength` 是开关过渡中的显现程度。
    fn band(&self, line: &PageLine, strength: f32) -> Band {
        let (top, bottom) = Self::guide_band(line);
        Band {
            top,
            bottom,
            line: line.start..line.end,
            veil: Rgba {
                a: strength * self.dimming.fade(),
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
        match event.phase {
            TouchPhase::Started => {
                // 目录、设置和搜索面板只由原生事件开关（`on_native`）。菜单收起到面板盖住页面之间有一小段空隙，
                // 这时落下的触摸不能翻书，也不能把 overlay 改回 None、让面板还开着状态却已经关了。
                if matches!(
                    self.overlay,
                    Overlay::Contents | Overlay::Settings | Overlay::Search
                ) {
                    return;
                }
                // 按下时不停住正在走的翻页：这次触摸成了点按或拖动，才让它落定（见 `tap` 和下面的 Moved）。
                let hold = cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(LONG_PRESS).await;
                    let _ = this.update(cx, |reader, cx| {
                        let Some(drag) = reader.turn.drag.as_ref().filter(|drag| !drag.moved)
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
                    samples: vec![(now, x)],
                    _hold: hold,
                });
            }
            TouchPhase::Moved => {
                if self.held.is_some() {
                    self.long_press(Press::Moved, event.position);
                    cx.notify();
                    return;
                }
                let y = f32::from(event.position.y);
                let drags_pages = self.drags_pages();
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
                drag.samples.push((now, x));
                drag.samples
                    .retain(|(time, _)| now.duration_since(*time) < Duration::from_millis(100));
                if !drags_pages {
                    return;
                }
                let raw = dx;
                let open = if raw < 0.0 {
                    self.step(self.at, true).is_some()
                } else {
                    self.step(self.at, false).is_some()
                };
                // 书的两头没有下一页：像系统滚动视图一样越拉越紧。
                self.turn.offset = if open {
                    raw
                } else {
                    let width = self.page_width;
                    raw.signum() * (1.0 - 1.0 / (raw.abs() * 0.55 / width + 1.0)) * width
                };
            }
            TouchPhase::Ended => {
                let Some(drag) = self.turn.drag.take() else {
                    return;
                };
                if self.held.is_some() {
                    self.long_press(Press::Ended, event.position);
                } else if !drag.moved {
                    self.tap(drag.start_x, drag.start_y);
                } else {
                    let velocity = match (drag.samples.first(), drag.samples.last()) {
                        (Some((t0, x0)), Some((t1, x1))) if t1 > t0 => {
                            (x1 - x0) / t1.duration_since(*t0).as_secs_f32()
                        }
                        _ => 0.0,
                    };
                    // 页面不跟手时，扫过的距离代替页面的位移。
                    let offset = if self.drags_pages() {
                        self.turn.offset
                    } else {
                        drag.samples.last().map_or(0.0, |(_, x)| x - drag.start_x)
                    };
                    let width = self.page_width;
                    let forward = offset < 0.0 && (offset < -width * 0.25 || velocity < -300.0);
                    let backward = offset > 0.0 && (offset > width * 0.25 || velocity > 300.0);
                    if !self.drags_pages() {
                        if forward || backward {
                            self.turn(forward, true);
                        }
                    } else if forward || backward {
                        self.turn_page_by_hand(forward, velocity);
                    } else {
                        self.turn.velocity = velocity;
                        self.turn.settling = true;
                        self.turn.last_frame = now;
                    }
                }
            }
            TouchPhase::Cancelled => {
                if self.held.is_some() {
                    self.long_press(Press::Ended, event.position);
                }
                self.turn.drag = None;
                self.turn.settling = true;
                self.turn.last_frame = now;
            }
        }
        cx.notify();
    }

    /// 页面上的长按，`position` 是窗口里的 GPUI 逻辑点。GPUI 拿到的触摸（`touch`）和卷页接管触摸时
    /// UIKit 的长按（`native.rs` 的 `PagePress`）都从这里进来。按在引导条上拖引导条，其余的交给 `press_text`。
    pub(super) fn long_press(&mut self, press: Press, position: Point<Pixels>) {
        let y = f32::from(position.y);
        if press == Press::Began {
            let on_band = self.guided_line().is_some_and(|line| {
                let (top, bottom) = Self::guide_band(line);
                (top..bottom).contains(&y)
            });
            self.held = Some(if on_band { Held::Guide } else { Held::Text });
        }
        match self.held {
            Some(Held::Guide) if press != Press::Ended => self.guide_to(y),
            Some(Held::Text) => self.press_text(press, position),
            _ => {}
        }
        if press == Press::Ended {
            self.held = None;
        }
    }

    /// 长按正文。文本选择接在这里：每种翻页方式下，长按、按住后的拖动和抬起都会带着窗口逻辑点来到这里。
    fn press_text(&mut self, _press: Press, _position: Point<Pixels>) {}

    /// 点左三分之一翻回上一页，右三分之一翻到下一页，中间显示或收起界面栏。
    /// Line Guide 开着时按 Apple 的说明（录屏看不到手指）：点引导条上面或左页边，引导条上移一行；
    /// 点下面或右页边，下移一行；点在引导条上，显示或收起界面栏。界面栏不因此收起（录屏第 19.7–21.7 秒）。
    fn tap(&mut self, x: f32, y: f32) {
        if let Some(line) = self.guided_line() {
            let (top, bottom) = Self::guide_band(line);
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
        let third = self.page_width / 3.0;
        if x < third {
            self.turn(false, true);
        } else if x > 2.0 * third {
            self.turn(true, true);
        } else if self.overlay == Overlay::None {
            self.set_overlay(Overlay::Chrome);
        } else {
            self.set_overlay(Overlay::None);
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

    fn toggle_bookmark(&mut self) {
        let Some(page) = self.page(self.at) else {
            return;
        };
        let (start, end, spine) = (page.start, page.end.max(page.start + 1), self.at.spine);
        let on_page = |bookmark: &Bookmark| {
            bookmark.locator.spine_index == spine
                && (start..end).contains(&bookmark.locator.char_offset)
        };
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
                locator: Locator {
                    spine_index: spine,
                    char_offset: start,
                },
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
        self.notice = Some((message.into(), Instant::now()));
    }

    fn is_bookmarked(&self) -> bool {
        let Some(page) = self.page(self.at) else {
            return false;
        };
        let end = page.end.max(page.start + 1);
        self.bookmarks.iter().any(|b| {
            b.locator.spine_index == self.at.spine
                && (page.start..end).contains(&b.locator.char_offset)
        })
    }

    /// 一页从底到顶要画的东西，`folio` 是页眉、页码的不透明度。插图要等 GPUI 解码好，没好的这一帧先不画，
    /// 好了 GPUI 会再要一帧。
    fn page_paint(
        &self,
        at: Position,
        folio: f32,
        band: Option<Band>,
        mark: Option<Range<usize>>,
        window: &mut Window,
        cx: &mut App,
    ) -> Vec<Paint> {
        let mut paint = Vec::new();
        let Some(page) = self.page(at) else {
            return paint;
        };
        let theme = self.theme();
        for image in &page.images {
            let Some(decoded) = self
                .images
                .get(&image.href)
                .and_then(|source| source.clone().use_render_image(window, cx))
            else {
                continue;
            };
            paint.push(Paint::Image {
                image: decoded,
                rect: image.rect,
            });
        }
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
        let glyphs = |paint: &mut Vec<Paint>, lines: &Range<usize>| {
            for run in &page.runs {
                let glyphs: Vec<(u32, f32, f32)> = run
                    .glyphs
                    .iter()
                    .filter(|glyph| lines.contains(&glyph.offset))
                    .map(|glyph| (glyph.id, glyph.x, glyph.y))
                    .collect();
                if glyphs.is_empty() {
                    continue;
                }
                let color = match run.ink {
                    Ink::Text => theme.text(),
                    Ink::Grey(level) => theme.grey(level),
                    Ink::Muted => theme.muted(),
                };
                paint.push(Paint::Glyphs {
                    font: run.font,
                    size: run.size,
                    color,
                    glyphs,
                });
            }
        };
        glyphs(&mut paint, &(0..usize::MAX));
        if let Some(band) = band {
            let width = self.page_width;
            // 盖一层半透明的底色，字和插图一起朝底色褪去；页眉、页码不在正文区里，不受影响。
            for (from, to) in [
                (CONTENT_TOP - 8.0, band.top),
                (band.bottom, self.page_height - CONTENT_BOTTOM + 8.0),
            ] {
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
                y: band.top,
                width: width - 8.0,
                height: band.bottom - band.top,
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
                fill: Fill::Solid(theme.background()),
                border: None,
            });
            glyphs(&mut paint, &band.line);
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
        }
        if folio > 0.0 {
            let muted = Rgba {
                a: folio,
                ..theme.muted()
            };
            let number = self.page_number(at).map(|number| number.to_string());
            for (text, center_y) in [(Some(self.title.to_string()), HEADER_Y), (number, FOLIO_Y)] {
                let Some(text) = text else {
                    continue;
                };
                paint.extend(centered_glyphs(
                    &text,
                    center_y,
                    self.page_width,
                    muted,
                    window,
                ));
            }
        }
        paint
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
        let viewport = window.viewport_size();
        let (width, height) = (f32::from(viewport.width), f32::from(viewport.height));
        self.page_width = width;
        self.page_height = height;
        let now = Instant::now();
        // 换主题：旧主题的字淡出，到点换上新主题（这时才重排），空白一会儿后新的字淡入。
        let mut text_opacity = 1.0;
        if let Some((since, index)) = self.restyle {
            let age = now.duration_since(since);
            if age >= RESTYLE_OUT && self.theme != index {
                self.theme = index;
                self.save_settings();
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
        let key = self.layout_for(width, height);
        if self.layout_key.as_ref() != Some(&key) {
            self.relayout(key, cx);
        }

        let turning = self.advance_turn(now);
        let faded = self
            .turn
            .faded_from
            .filter(|(_, _, started)| now.duration_since(*started) < FAST_FADE);
        let turning = turning || faded.is_some();
        let fading = now.duration_since(self.overlay_changed) < FADE
            || now.duration_since(self.guide_toggled.0) < FADE;
        let noticing = self
            .notice
            .as_ref()
            .is_some_and(|(_, since)| now.duration_since(*since) < NOTICE + FADE)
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
            crate::ios::set_status_bar(
                self.overlay == Overlay::None,
                if theme.dark {
                    gpui_ios::StatusBarContentStyle::Light
                } else {
                    gpui_ios::StatusBarContentStyle::Dark
                },
            );
            // 录屏第 52、72 秒：设置面板开着时右上角的书签还在。界面栏收着时，有书签的页也留着它，
            // 随这一页滑进来显现（第 92.5 秒）。
            let shown = self.presence(now, FADE, |o| {
                matches!(o, Overlay::Chrome | Overlay::Settings)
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
            crate::native::chrome(window, self.native_chrome(chrome, bookmark, width, height));
            self.drive_curl(window, cx);
            if self.overlay == Overlay::Contents {
                crate::native::update_contents(&self.native_contents());
            }
            if self.overlay == Overlay::Settings {
                crate::native::update_settings(self.native_settings(now));
                if self.customizing.is_some() {
                    crate::native::update_customize(&self.native_customize(width, height));
                }
            }
            if self.overlay == Overlay::Search {
                crate::native::update_search(&self.native_search());
            }
        }

        // 整设备像素对齐：页面停在小数位置时，所有字形都会按新的亚像素位置重新光栅化。
        let scale = window.scale_factor();
        let offset = (self.turn.offset * scale).round() / scale;
        // Line Guide 开关时压暗淡入淡出；关掉后照着关的那一刻引导条的位置淡掉。
        let toggled =
            (now.duration_since(self.guide_toggled.0).as_secs_f32() / FADE.as_secs_f32()).min(1.0);
        let eased = 1.0 - (1.0 - toggled).powi(3);
        let (strength, guide) = match self.guide {
            Some(offset) => (eased, offset),
            None => (1.0 - eased, self.guide_toggled.1),
        };
        let band = |line: Option<&PageLine>| (strength > 0.0).then_some(self.band(line?, strength));
        // 翻页时滑进滑出的那一页，引导条停在翻过去后它会在的地方：上一页的末行，下一页的首行。
        let text_lines = |at: Position| {
            self.page(at)
                .into_iter()
                .flat_map(|page| page.lines.iter().filter(|line| line.start < line.end))
        };
        let mut pages = vec![(
            self.at,
            offset,
            band(self.page(self.at).and_then(|page| guided_line(page, guide))),
        )];
        if offset > 0.0
            && let Some(previous) = self.step(self.at, false)
        {
            pages.push((previous, offset - width, band(text_lines(previous).last())));
        }
        if offset < 0.0
            && let Some(next) = self.step(self.at, true)
        {
            pages.push((next, offset + width, band(text_lines(next).next())));
        }
        // Fast Fade：淡出的那一页垫在下面，新的一页连同底色按进度盖上来。
        let mut fading_in = None;
        if let Some((from, from_guide, started)) = faded {
            let progress = now.duration_since(started).as_secs_f32() / FAST_FADE.as_secs_f32();
            fading_in = Some((pages.remove(0), progress));
            pages = vec![(
                from,
                0.0,
                band(
                    self.page(from)
                        .and_then(|page| guided_line(page, from_guide)),
                ),
            )];
        }
        let folio = 1.0 - chrome;
        let mark_on = |at: Position| {
            self.mark
                .as_ref()
                .filter(|(spine, _)| *spine == at.spine)
                .map(|(_, range)| range.clone())
        };

        div()
            .size_full()
            .relative()
            .overflow_hidden()
            .bg(theme.background())
            .child(div().absolute().size_full().opacity(text_opacity).children(
                pages.into_iter().map(|(at, dx, band)| {
                    let paint = self.page_paint(at, folio, band, mark_on(at), window, cx);
                    page_view(dx, width, height, paint)
                }),
            ))
            .children(fading_in.map(|((at, dx, band), progress)| {
                let paint = self.page_paint(at, folio, band, mark_on(at), window, cx);
                div()
                    .absolute()
                    .size_full()
                    .bg(theme.background())
                    .opacity(progress)
                    .child(page_view(dx, width, height, paint))
            }))
            .child(self.gesture_layer(cx))
            .when(chrome > 0.0, |root| {
                root.child(self.render_chrome(chrome, now, height))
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

/// 以 `center_y` 为垂直中心、横向居中的一行字。
fn centered_line(center_y: f32, size: f32) -> gpui::Div {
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

/// 一页叠在 `dx` 处，照 `paint` 从底到顶画出来。
fn page_view(dx: f32, width: f32, height: f32, paint: Vec<Paint>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| paint_page(&paint, bounds.origin, window),
    )
    .absolute()
    .top_0()
    .left(px(dx))
    .w(px(width))
    .h(px(height))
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
    color: Rgba,
    window: &Window,
) -> Vec<Paint> {
    let size = 14.0;
    let run = TextRun {
        len: text.len(),
        font: window.text_style().font(),
        color: gpui::black(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let line = window
        .text_system()
        .layout_line(text, px(size), &[run], None);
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

fn page_for(pages: &[Page], offset: usize) -> usize {
    pages
        .partition_point(|page| page.start <= offset)
        .saturating_sub(1)
}

/// Line Guide 在一页上的样子：引导条框住的那一行，盖在其余正文上的颜色，和开关过渡中的显现程度。
struct Band {
    top: f32,
    bottom: f32,
    line: Range<usize>,
    veil: Rgba,
    strength: f32,
}

/// 引导条在这一页上停的那一行：含 `offset` 的那一行，`offset` 不在这一页上时是第一行。没有字的行不算。
fn guided_line(page: &Page, offset: usize) -> Option<&PageLine> {
    let mut lines = page.lines.iter().filter(|line| line.start < line.end);
    let first = lines.clone().next();
    lines
        .find(|line| (line.start..line.end).contains(&offset))
        .or(first)
}

/// 在后台线程读出一章、排版。每章用一个新的 `WindowTextSystem`：它的行缓存只能靠帧结束时清理，后台用完即丢。
fn lay_out(
    epub: &Mutex<Epub>,
    spine: usize,
    spec: &PageSpec,
    fonts: &[Font; 2],
    text_system: &Arc<TextSystem>,
    known_images: &HashSet<String>,
) -> Result<ChapterLayout> {
    let (blocks, images) = {
        let mut epub = epub.lock().map_err(|_| anyhow!("EPUB 锁已损坏"))?;
        let blocks = load_chapter(&mut epub, spine)?;
        let mut images = Vec::new();
        for block in &blocks {
            let BlockKind::Image { href, .. } = &block.kind else {
                continue;
            };
            if known_images.contains(href) {
                continue;
            }
            let bytes = epub.read(href)?;
            let extension = href
                .rsplit('.')
                .next()
                .unwrap_or_default()
                .to_ascii_lowercase();
            let format = match extension.as_str() {
                "png" => ImageFormat::Png,
                "gif" => ImageFormat::Gif,
                "webp" => ImageFormat::Webp,
                "svg" => ImageFormat::Svg,
                _ => ImageFormat::Jpeg,
            };
            images.push((href.clone(), Arc::new(Image::from_bytes(format, bytes))));
        }
        (blocks, images)
    };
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
    Ok(ChapterLayout { pages, images })
}
