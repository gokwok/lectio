use std::cell::Cell;
#[cfg(target_os = "ios")]
use std::collections::HashMap;
use std::collections::HashSet;
use std::ffi::CStr;
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::ptr::{NonNull, null_mut};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context as _, Result, ensure};
use gpui::{
    AppContext as _, Bounds, ContentMask, Context, Corners, DispatchPhase, FontWeight, IntoElement,
    Pixels, Render, RenderImage, Rgba, SharedString, Subscription, Task, TouchDragEvent,
    TouchPhase, Window, canvas, div, point, prelude::*, px, size,
};
use image::{ExtendedColorType, Frame, ImageEncoder, RgbaImage, codecs::png::PngEncoder};
use lectio_core::epub::PageDirection;
use lectio_core::library::{Appearance, Book, Library, ReaderSettings};
use objc2_core_foundation::{CFRetained, CFURL, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGColorSpace, CGContext, CGImageAlphaInfo, CGImageByteOrderInfo,
    CGPDFBox, CGPDFDictionary, CGPDFDictionaryRef, CGPDFDocument, CGPDFPage, CGPDFString,
    kCGColorSpaceSRGB,
};
#[cfg(target_os = "ios")]
use objc2_core_graphics::{CGBitmapContextCreateImage, CGImage};
#[cfg(target_os = "ios")]
use objc2_core_graphics::{CGPDFArray, CGPDFArrayRef};

use crate::localization::{tr, tr_numbers};
use crate::reader::{CloseBook, Reader, centered_line, unix_now};
use crate::theme::{DARK_THEMES, THEMES, Theme};

const STRIPE_HEIGHT: usize = 512;
// Three pages plus the old visible page while a resize or jump catches up.
const MAX_PAGE_PIXELS: f64 = 6_250_000.0;

pub fn is_pdf_path(path: &Path) -> bool {
    path.extension()
        .and_then(|ext| lectio_core::mobi::import_extension(ext.to_str()?))
        == Some("pdf")
}

pub struct Import {
    pub title: Option<String>,
    pub author: Option<String>,
    pub pages: usize,
    pub cover_png: Vec<u8>,
}

#[derive(Debug)]
pub(crate) struct PasswordRequired;

impl std::fmt::Display for PasswordRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PDF requires a password")
    }
}

impl std::error::Error for PasswordRequired {}

impl Import {
    pub fn open(path: &Path) -> Result<Self> {
        let document = open_document(path)?;
        let info = CGPDFDocument::info(Some(&document));
        let title = pdf_text(info, c"Title");
        let author = pdf_text(info, c"Author");
        let (width, height, mut pixels) = rasterize(&document, 0, (360, 480))?;
        for pixel in pixels.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
        }
        let mut cover_png = Vec::new();
        PngEncoder::new(&mut cover_png).write_image(
            &pixels,
            width,
            height,
            ExtendedColorType::Rgba8,
        )?;
        Ok(Self {
            title,
            author,
            pages: CGPDFDocument::number_of_pages(Some(&document)),
            cover_png,
        })
    }
}

fn open_document(path: &Path) -> Result<CFRetained<CGPDFDocument>> {
    let url = CFURL::from_file_path(path).context("Invalid PDF path")?;
    let document = CGPDFDocument::with_url(Some(&url)).context("Could not open PDF")?;
    ensure!(
        CGPDFDocument::is_unlocked(Some(&document)),
        PasswordRequired
    );
    ensure!(
        CGPDFDocument::number_of_pages(Some(&document)) > 0,
        "PDF has no pages"
    );
    Ok(document)
}

fn pdf_text(dictionary: CGPDFDictionaryRef, key: &CStr) -> Option<String> {
    let mut value = null_mut();
    // The caller keeps the document that owns the dictionary alive.
    if !unsafe { CGPDFDictionary::string(dictionary, NonNull::from(key).cast(), &mut value) } {
        return None;
    }
    let text = unsafe { CGPDFString::text_string(value) }?.to_string();
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_owned())
}

fn rasterize(
    document: &CGPDFDocument,
    index: usize,
    viewport: (u32, u32),
) -> Result<(u32, u32, Vec<u8>)> {
    let raster = PageRaster::new(document, index, viewport, MAX_PAGE_PIXELS)?;
    let mut pixels = vec![0; raster.width as usize * raster.height as usize * 4];
    // Drop the context before using the bytes it borrows.
    drop(unsafe { raster.render(pixels.as_mut_ptr().cast()) }?);
    Ok((raster.width, raster.height, pixels))
}

#[cfg(target_os = "ios")]
pub(crate) fn zoom_page_image(
    path: &Path,
    index: usize,
    edge: u32,
    max_pixels: f64,
) -> Result<CFRetained<CGImage>> {
    let document = open_document(path)?;
    let raster = PageRaster::new(&document, index, (edge, edge), max_pixels)?;
    // Quartz owns the bitmap, so its image can outlive this context without a Rust buffer copy.
    let context = unsafe { raster.render(null_mut()) }?;
    CGBitmapContextCreateImage(Some(&context)).context("Could not create PDF page image")
}

struct PageRaster {
    page: CFRetained<CGPDFPage>,
    crop: CGRect,
    points: CGSize,
    width: u32,
    height: u32,
}

impl PageRaster {
    fn new(
        document: &CGPDFDocument,
        index: usize,
        (max_width, max_height): (u32, u32),
        max_pixels: f64,
    ) -> Result<Self> {
        let page = index
            .checked_add(1)
            .and_then(|number| CGPDFDocument::page(Some(document), number))
            .context("Missing PDF page")?;
        let crop = CGPDFPage::box_rect(Some(&page), CGPDFBox::CropBox);
        let media = CGPDFPage::box_rect(Some(&page), CGPDFBox::MediaBox);
        let width = (crop.origin.x + crop.size.width).min(media.origin.x + media.size.width)
            - crop.origin.x.max(media.origin.x);
        let height = (crop.origin.y + crop.size.height).min(media.origin.y + media.size.height)
            - crop.origin.y.max(media.origin.y);
        ensure!(
            width.is_finite() && height.is_finite() && width > 0.0 && height > 0.0,
            "Invalid PDF page size"
        );
        let (width, height) = if CGPDFPage::rotation_angle(Some(&page)).rem_euclid(180) == 90 {
            (height, width)
        } else {
            (width, height)
        };
        let scale = (f64::from(max_width) / width)
            .min(f64::from(max_height) / height)
            .min((max_pixels / width / height).sqrt());
        Ok(Self {
            page,
            crop,
            points: CGSize::new(width, height),
            width: (width * scale).floor().clamp(1.0, f64::from(max_width)) as u32,
            height: (height * scale).floor().clamp(1.0, f64::from(max_height)) as u32,
        })
    }

    // A non-null buffer must hold the whole bitmap and outlive the returned context.
    unsafe fn render(&self, pixels: *mut std::ffi::c_void) -> Result<CFRetained<CGContext>> {
        let color_space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))
            .context("Could not create PDF color space")?;
        let bitmap_info =
            CGImageByteOrderInfo::Order32Little.0 | CGImageAlphaInfo::PremultipliedFirst.0;
        let context = unsafe {
            CGBitmapContextCreate(
                pixels,
                self.width as usize,
                self.height as usize,
                8,
                self.width as usize * 4,
                Some(&color_space),
                bitmap_info,
            )
        }
        .context("Could not allocate PDF bitmap")?;
        let surface = CGRect::new(
            CGPoint::ZERO,
            CGSize::new(self.width.into(), self.height.into()),
        );
        CGContext::set_rgb_fill_color(Some(&context), 1.0, 1.0, 1.0, 1.0);
        CGContext::fill_rect(Some(&context), surface);
        // Quartz centers larger targets without enlarging the PDF. Apply the pixel scale explicitly.
        let pixel_scale =
            (surface.size.width / self.points.width).min(surface.size.height / self.points.height);
        CGContext::scale_ctm(Some(&context), pixel_scale, pixel_scale);
        let box_in_points = CGRect::new(
            CGPoint::ZERO,
            CGSize::new(
                surface.size.width / pixel_scale,
                surface.size.height / pixel_scale,
            ),
        );
        let transform = CGPDFPage::drawing_transform(
            Some(&self.page),
            CGPDFBox::CropBox,
            box_in_points,
            0,
            true,
        );
        CGContext::concat_ctm(Some(&context), transform);
        CGContext::clip_to_rect(Some(&context), self.crop);
        CGContext::draw_pdf_page(Some(&context), Some(&self.page));
        Ok(context)
    }
}

fn dictionary(parent: CGPDFDictionaryRef, key: &CStr) -> CGPDFDictionaryRef {
    let mut value = null_mut();
    unsafe { CGPDFDictionary::dictionary(parent, NonNull::from(key).cast(), &mut value) };
    value
}

#[cfg(target_os = "ios")]
fn array(parent: CGPDFDictionaryRef, key: &CStr) -> CGPDFArrayRef {
    let mut value = null_mut();
    unsafe { CGPDFDictionary::array(parent, NonNull::from(key).cast(), &mut value) };
    value
}

fn name(parent: CGPDFDictionaryRef, key: &CStr) -> Option<CString> {
    let mut value = std::ptr::null();
    unsafe { CGPDFDictionary::name(parent, NonNull::from(key).cast(), &mut value) }
        .then(|| unsafe { CStr::from_ptr(value) }.to_owned())
}

#[cfg(target_os = "ios")]
fn named_destination(catalog: CGPDFDictionaryRef, target: &[u8]) -> CGPDFArrayRef {
    let tree = dictionary(dictionary(catalog, c"Names"), c"Dests");
    let mut pending = vec![tree];
    let mut seen = HashSet::new();
    while let Some(node) = pending.pop() {
        if node.is_null() || !seen.insert(node) {
            continue;
        }
        let names = array(node, c"Names");
        for index in (0..unsafe { CGPDFArray::count(names) }).step_by(2) {
            let mut key = null_mut();
            if !unsafe { CGPDFArray::string(names, index, &mut key) }
                || unsafe { CGPDFString::length(key) } != target.len()
            {
                continue;
            }
            let key =
                unsafe { std::slice::from_raw_parts(CGPDFString::byte_ptr(key), target.len()) };
            if key != target {
                continue;
            }
            let mut destination = null_mut();
            if unsafe { CGPDFArray::array(names, index + 1, &mut destination) } {
                return destination;
            }
            let mut value = null_mut();
            if unsafe { CGPDFArray::dictionary(names, index + 1, &mut value) } {
                return array(value, c"D");
            }
        }
        let kids = array(node, c"Kids");
        for index in 0..unsafe { CGPDFArray::count(kids) } {
            let mut child = null_mut();
            if unsafe { CGPDFArray::dictionary(kids, index, &mut child) } {
                pending.push(child);
            }
        }
    }
    let Ok(key) = CString::new(target) else {
        return null_mut();
    };
    let destinations = dictionary(catalog, c"Dests");
    let direct = array(destinations, &key);
    if !direct.is_null() {
        return direct;
    }
    array(dictionary(destinations, &key), c"D")
}

#[cfg(target_os = "ios")]
fn outline(path: &Path, total: usize) -> Result<Vec<crate::native::Chapter>> {
    use lectio_core::flow::Locator;

    let document = open_document(path)?;
    let catalog = CGPDFDocument::catalog(Some(&document));
    let first = dictionary(dictionary(catalog, c"Outlines"), c"First");
    if first.is_null() {
        return Ok(Vec::new());
    }
    let pages: HashMap<_, _> = (0..total)
        .filter_map(|index| {
            let page = CGPDFDocument::page(Some(&document), index + 1)?;
            Some((CGPDFPage::dictionary(Some(&page)), index))
        })
        .collect();
    let mut items = Vec::new();
    let mut pending = vec![(first, 0usize)];
    let mut seen = HashSet::new();
    while let Some((item, depth)) = pending.pop() {
        if item.is_null() || !seen.insert(item) {
            continue;
        }
        pending.push((dictionary(item, c"Next"), depth));
        pending.push((dictionary(item, c"First"), depth + 1));
        let (destination, key) = {
            let action = dictionary(item, c"A");
            if name(action, c"S").as_deref() == Some(c"GoTo") {
                (action, c"D")
            } else {
                (item, c"Dest")
            }
        };
        let mut target = array(destination, key);
        if target.is_null() {
            let mut string = null_mut();
            if let Some(name) = name(destination, key) {
                target = named_destination(catalog, name.as_bytes());
            } else if unsafe {
                CGPDFDictionary::string(destination, NonNull::from(key).cast(), &mut string)
            } {
                let length = unsafe { CGPDFString::length(string) };
                if length > 0 {
                    let bytes = unsafe {
                        std::slice::from_raw_parts(CGPDFString::byte_ptr(string), length)
                    };
                    target = named_destination(catalog, bytes);
                }
            }
        }
        let mut page = null_mut();
        if !unsafe { CGPDFArray::dictionary(target, 0, &mut page) } {
            continue;
        }
        if let (Some(&index), Some(title)) = (pages.get(&page), pdf_text(item, c"Title")) {
            items.push(crate::native::Chapter {
                title: title.into(),
                page: Some(index + 1),
                target: Locator {
                    spine_index: index,
                    char_offset: 0,
                },
                depth,
            });
        }
    }
    Ok(items)
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct RasterKey {
    page: usize,
    viewport: (u32, u32),
}

struct Raster {
    width: u32,
    height: u32,
    stripes: Vec<Arc<RenderImage>>,
}

impl Raster {
    fn open(path: &Path, key: RasterKey) -> Result<(Self, PageDirection)> {
        // Pages and contexts never leave the thread that opened their CGPDFDocument.
        let start = Instant::now();
        let document = open_document(path)?;
        let (width, height, pixels) = rasterize(&document, key.page, key.viewport)?;
        let stride = width as usize * 4;
        let stripes = pixels
            .chunks(stride * STRIPE_HEIGHT)
            .map(|stripe| {
                let pixels =
                    RgbaImage::from_raw(width, (stripe.len() / stride) as u32, stripe.to_vec())
                        .expect("PDF stripe consists of complete rows");
                Arc::new(RenderImage::new(vec![Frame::new(pixels)]))
            })
            .collect();
        if cfg!(debug_assertions) && std::env::var_os("LECTIO_PDF_PROFILE").is_some() {
            eprintln!(
                "lectio pdf raster page={} size={}x{} elapsed_ms={:.3} bytes={}",
                key.page + 1,
                width,
                height,
                start.elapsed().as_secs_f64() * 1000.0,
                pixels.len(),
            );
        }
        let catalog = CGPDFDocument::catalog(Some(&document));
        let preferences = dictionary(catalog, c"ViewerPreferences");
        let direction = if !preferences.is_null()
            && name(preferences, c"Direction").as_deref() == Some(c"R2L")
        {
            PageDirection::Rtl
        } else {
            PageDirection::Ltr
        };
        Ok((
            Self {
                width,
                height,
                stripes,
            },
            direction,
        ))
    }

    fn bytes(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }
}

struct CachedPage {
    key: RasterKey,
    raster: Arc<Raster>,
    uploaded: Rc<Cell<usize>>,
}

impl CachedPage {
    fn ready(&self) -> bool {
        self.uploaded.get() == self.raster.stripes.len()
    }
}

struct PdfDrag {
    started: Instant,
    #[cfg(target_os = "ios")]
    zoom: Option<usize>,
}

pub struct PdfReader {
    library: Library,
    id: String,
    title: SharedString,
    path: PathBuf,
    total: usize,
    page: usize,
    desired: usize,
    shown: Option<RasterKey>,
    viewport: (u32, u32),
    cache: Vec<CachedPage>,
    failed: HashSet<RasterKey>,
    pending: Option<Task<()>>,
    cleanup: Option<Subscription>,
    chrome: bool,
    scrub_bounds: Option<Bounds<Pixels>>,
    scrub_page: Option<usize>,
    drag: Option<PdfDrag>,
    width: Pixels,
    settings: ReaderSettings,
    direction_override: Option<PageDirection>,
    published_direction: PageDirection,
    #[cfg(target_os = "ios")]
    surroundings_dark: bool,
    #[cfg(target_os = "ios")]
    chapters: Vec<crate::native::Chapter>,
    #[cfg(target_os = "ios")]
    contents: bool,
    #[cfg(target_os = "ios")]
    previous_status: Option<(bool, bool)>,
    #[cfg(target_os = "ios")]
    zoom_page: Option<(usize, Bounds<Pixels>)>,
}

impl gpui::EventEmitter<CloseBook> for PdfReader {}

impl PdfReader {
    pub fn open(book: &Book, path: &Path, library_path: &Path, total: usize) -> Result<Self> {
        let library = Library::open(library_path)?;
        let saved = library.open_book(&book.id, &book.title, unix_now())?;
        let page = saved.spine_index.min(total - 1);
        let settings = library.book_settings(&book.id, Reader::default_settings())?;
        let direction_override = library.book_page_direction(&book.id)?;
        let saved_chapter = (page == saved.spine_index)
            .then_some(book.chapter_title.as_deref())
            .flatten();
        library.save_pdf_page(&book.id, page, saved_chapter)?;
        Ok(Self {
            library,
            id: book.id.clone(),
            title: book.title.clone().into(),
            path: path.to_owned(),
            total,
            page,
            desired: page,
            shown: None,
            viewport: (0, 0),
            cache: Vec::new(),
            failed: HashSet::new(),
            pending: None,
            cleanup: None,
            chrome: true,
            scrub_bounds: None,
            scrub_page: None,
            drag: None,
            width: px(0.0),
            settings,
            direction_override,
            published_direction: PageDirection::Ltr,
            #[cfg(target_os = "ios")]
            surroundings_dark: false,
            #[cfg(target_os = "ios")]
            chapters: Vec::new(),
            #[cfg(target_os = "ios")]
            contents: false,
            #[cfg(target_os = "ios")]
            previous_status: None,
            #[cfg(target_os = "ios")]
            zoom_page: None,
        })
    }

    #[cfg(target_os = "ios")]
    pub fn start(&self, cx: &mut Context<Self>) {
        let path = self.path.clone();
        let total = self.total;
        let task = cx.background_spawn(async move { outline(&path, total) });
        cx.spawn(async move |this, cx| match task.await {
            Ok(chapters) => {
                let _ = this.update(cx, |reader, cx| {
                    reader.chapters = chapters;
                    reader.save_page();
                    cx.notify();
                });
            }
            Err(error) => eprintln!("lectio: PDF 目录读取失败：{error:#}"),
        })
        .detach();
    }

    fn save_page(&self) {
        #[cfg(target_os = "ios")]
        let title = self
            .current_chapter()
            .map(|(_, chapter)| chapter.title.as_ref());
        #[cfg(not(target_os = "ios"))]
        let title = None;
        if let Err(error) = self.library.save_pdf_page(&self.id, self.page, title) {
            eprintln!("lectio: PDF 阅读进度没有存上：{error:#}");
        }
    }

    #[cfg(target_os = "ios")]
    fn current_chapter(&self) -> Option<(usize, &crate::native::Chapter)> {
        self.chapters
            .iter()
            .enumerate()
            .filter(|(_, chapter)| chapter.target.spine_index <= self.page)
            .max_by_key(|(_, chapter)| chapter.target.spine_index)
    }

    #[cfg(target_os = "ios")]
    pub fn cover_landing(&self) -> crate::tabs::CoverLanding {
        if self.shown.is_none() && self.failed.is_empty() {
            crate::tabs::CoverLanding::Pending
        } else {
            crate::tabs::CoverLanding::Elsewhere
        }
    }

    fn wanted(&self) -> impl Iterator<Item = RasterKey> + use<> {
        let page = self.desired;
        let viewport = self.viewport;
        [
            Some(page),
            (page + 1 < self.total).then_some(page + 1),
            page.checked_sub(1),
        ]
        .into_iter()
        .flatten()
        .map(move |page| RasterKey { page, viewport })
    }

    fn request_raster(&mut self, cx: &mut Context<Self>) {
        if self.pending.is_some() {
            return;
        }
        let Some(key) = self.wanted().find(|key| {
            !self.cache.iter().any(|cached| cached.key == *key) && !self.failed.contains(key)
        }) else {
            return;
        };
        let path = self.path.clone();
        let task = cx.background_spawn(async move { Raster::open(&path, key) });
        self.pending = Some(cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |reader, cx| {
                reader.pending = None;
                if reader.wanted().any(|wanted| wanted == key) {
                    match result {
                        Ok((raster, direction)) => {
                            reader.published_direction = direction;
                            reader.cache.push(CachedPage {
                                key,
                                raster: Arc::new(raster),
                                uploaded: Rc::new(Cell::new(0)),
                            });
                            if cfg!(debug_assertions)
                                && std::env::var_os("LECTIO_PDF_PROFILE").is_some()
                            {
                                let bytes: usize =
                                    reader.cache.iter().map(|page| page.raster.bytes()).sum();
                                eprintln!(
                                    "lectio pdf cache pages={} bytes={bytes}",
                                    reader.cache.len()
                                );
                            }
                        }
                        Err(error) => {
                            eprintln!("lectio: PDF 第 {} 页无法绘制：{error:#}", key.page + 1);
                            reader.failed.insert(key);
                        }
                    }
                }
                cx.notify();
            });
        }));
    }

    fn forward_at_right(&self) -> bool {
        self.direction_override.unwrap_or(self.published_direction) == PageDirection::Ltr
    }

    fn touch(&mut self, event: &TouchDragEvent, cx: &mut Context<Self>) {
        #[cfg(target_os = "ios")]
        if self.contents {
            return;
        }
        if event.phase == TouchPhase::Started {
            #[cfg(target_os = "ios")]
            crate::tabs::emit(crate::shell::ShellEvent::ReadingActivity);
            if self
                .scrub_bounds
                .is_some_and(|area| area.contains(&event.position))
            {
                self.scrub_page = Some(self.page);
            } else {
                self.drag = Some(PdfDrag {
                    started: Instant::now(),
                    #[cfg(target_os = "ios")]
                    zoom: self
                        .zoom_page
                        .filter(|(page, area)| {
                            *page == self.desired && area.contains(&event.position)
                        })
                        .map(|(page, _)| page),
                });
            }
        }
        if self.scrub_page.is_some() {
            if event.phase == TouchPhase::Cancelled {
                self.scrub_page = None;
            } else if let Some(area) = self.scrub_bounds {
                let fraction = ((f32::from(event.position.x - area.left()) - 3.5)
                    / (f32::from(area.size.width) - 7.0))
                    .clamp(0.0, 1.0);
                let fraction = if self.forward_at_right() {
                    fraction
                } else {
                    1.0 - fraction
                };
                let page = (fraction * (self.total - 1) as f32).round() as usize;
                if event.phase == TouchPhase::Ended {
                    self.desired = page;
                    self.scrub_page = None;
                } else {
                    self.scrub_page = Some(page);
                }
            }
            cx.notify();
            return;
        }
        if event.phase == TouchPhase::Cancelled {
            self.drag = None;
        }
        let dx = f32::from(event.position.x - event.start_position.x);
        let dy = f32::from(event.position.y - event.start_position.y);
        let within_tap = dx.hypot(dy) <= crate::reader::TOUCH_SLOP;
        #[cfg(target_os = "ios")]
        if event.phase == TouchPhase::Moved
            && !within_tap
            && let Some(drag) = &mut self.drag
        {
            drag.zoom = None;
        }
        if event.phase != TouchPhase::Ended {
            return;
        }
        let Some(drag) = self.drag.take() else {
            return;
        };
        let elapsed = drag.started.elapsed();
        #[cfg(target_os = "ios")]
        if within_tap && elapsed >= crate::reader::LONG_PRESS {
            if let Some((page, area)) = self.zoom_page
                && drag.zoom == Some(page)
                && page == self.desired
                && area.contains(&event.position)
            {
                crate::native::page_zoom::open_pdf(&self.path, page);
            }
            return;
        }
        let width = f32::from(self.width);
        let turn = if within_tap {
            match crate::reader::page_tap(f32::from(event.start_position.x), width) {
                Some(right) => Some(right),
                None => {
                    self.chrome = !self.chrome;
                    None
                }
            }
        } else if dx.abs() > dy.abs()
            && (dx.abs() > width * 0.25 || dx.abs() / elapsed.as_secs_f32() > 300.0)
        {
            Some(dx < 0.0)
        } else {
            None
        };
        if let Some(right) = turn {
            let forward = right == self.forward_at_right();
            self.chrome = false;
            self.desired = if forward {
                (self.desired + 1).min(self.total - 1)
            } else {
                self.desired.saturating_sub(1)
            };
        }
        cx.notify();
    }

    fn theme(&self, window: &Window) -> &'static Theme {
        let dark = match self.settings.appearance {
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
            Appearance::MatchSurroundings => {
                #[cfg(target_os = "ios")]
                {
                    self.surroundings_dark
                }
                #[cfg(not(target_os = "ios"))]
                {
                    window.appearance() == gpui::WindowAppearance::Dark
                }
            }
        };
        let index = THEMES
            .iter()
            .position(|theme| theme.name == self.settings.theme)
            .unwrap_or(0);
        if dark {
            &DARK_THEMES[index]
        } else {
            &THEMES[index]
        }
    }
}

impl Render for PdfReader {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(target_os = "ios")]
        crate::ios::note_drawn();
        let viewport = window.viewport_size();
        self.width = viewport.width;
        let safe = window.insets().safe_area;
        let page_area = Bounds::new(
            point(safe.left, safe.top),
            size(
                (viewport.width - safe.left - safe.right).max(px(1.0)),
                (viewport.height - safe.top - safe.bottom).max(px(1.0)),
            ),
        );
        let area = if self.chrome {
            Bounds::new(
                point(page_area.left(), page_area.top() + px(54.0)),
                size(
                    page_area.size.width,
                    (page_area.size.height - px(114.0)).max(px(1.0)),
                ),
            )
        } else {
            page_area
        };
        let scale = window.scale_factor();
        self.viewport = (
            (f32::from(page_area.size.width) * scale).floor().max(1.0) as u32,
            (f32::from(page_area.size.height) * scale).floor().max(1.0) as u32,
        );
        let key = RasterKey {
            page: self.desired,
            viewport: self.viewport,
        };
        let error = self.failed.contains(&key);
        if self
            .cache
            .iter()
            .any(|cached| cached.key == key && cached.ready())
        {
            self.shown = Some(key);
            if self.page != key.page {
                self.page = key.page;
                self.save_page();
            }
        }
        if self.cleanup.is_none() {
            self.cleanup = Some(cx.on_release_in(window, |reader, window, _| {
                for page in reader.cache.drain(..) {
                    for stripe in &page.raster.stripes {
                        let _ = window.drop_image(stripe.clone());
                    }
                }
            }));
        }

        let wanted: Vec<_> = self.wanted().collect();
        self.cache.retain(|cached| {
            if wanted.contains(&cached.key) || Some(cached.key) == self.shown {
                return true;
            }
            for stripe in &cached.raster.stripes {
                let _ = window.drop_image(stripe.clone());
            }
            false
        });
        self.failed.retain(|key| wanted.contains(key));
        self.request_raster(cx);

        let mut uploads_left = 2;
        let mut warming = Vec::new();
        for key in wanted {
            let Some(cached) = self
                .cache
                .iter()
                .find(|page| page.key == key && !page.ready())
            else {
                continue;
            };
            let from = cached.uploaded.get();
            let to = (from + uploads_left).min(cached.raster.stripes.len());
            uploads_left -= to - from;
            warming.push((cached.raster.clone(), cached.uploaded.clone(), from, to));
            if uploads_left == 0 {
                break;
            }
        }
        if !warming.is_empty() {
            window.request_animation_frame();
        }
        let align = move |point: Pixels| px((f32::from(point) * scale).round() / scale);
        let shown = self
            .shown
            .filter(|_| !error)
            .and_then(|key| self.cache.iter().find(|cached| cached.key == key))
            .map(|cached| {
                let raster = &cached.raster;
                let width = raster.width as f32;
                let height = raster.height as f32;
                let fit =
                    (f32::from(area.size.width) / width).min(f32::from(area.size.height) / height);
                let native = if (fit * scale - 1.0).abs() < 0.01 {
                    1.0 / scale
                } else {
                    fit
                };
                let x = align(area.left() + (area.size.width - px(width * native)) / 2.0);
                let y = align(area.top() + (area.size.height - px(height * native)) / 2.0);
                let bounds = Bounds::new(
                    point(x, y),
                    size(
                        align(px(width * native)),
                        align(y + px(height * native)) - y,
                    ),
                );
                (raster.clone(), native, bounds)
            });
        #[cfg(target_os = "ios")]
        {
            self.zoom_page = self
                .shown
                .filter(|key| key.page == self.desired)
                .zip(shown.as_ref())
                .map(|(key, (_, _, bounds))| (key.page, *bounds));
        }
        let paint = canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                let hidden = Some(ContentMask {
                    bounds: Bounds::new(point(px(0.0), px(0.0)), size(px(0.0), px(0.0))),
                });
                window.with_content_mask(hidden, |window| {
                    for (raster, uploaded, from, to) in &warming {
                        for stripe in &raster.stripes[*from..*to] {
                            let dimensions = stripe.size(0);
                            let rect = Bounds::new(
                                point(px(0.0), px(0.0)),
                                size(
                                    px(dimensions.width.0 as f32 / scale),
                                    px(dimensions.height.0 as f32 / scale),
                                ),
                            );
                            let _ = window.paint_image(
                                rect,
                                rect,
                                Corners::all(px(0.0)),
                                stripe.clone(),
                                0,
                                false,
                            );
                        }
                        uploaded.set(*to);
                    }
                });
                if let Some((raster, native, bounds)) = &shown {
                    for (index, stripe) in raster.stripes.iter().enumerate() {
                        let top = index * STRIPE_HEIGHT;
                        let y0 = align(bounds.top() + px(top as f32 * native));
                        let y1 = align(
                            bounds.top()
                                + px((top + STRIPE_HEIGHT).min(raster.height as usize) as f32
                                    * native),
                        );
                        let rect =
                            Bounds::new(point(bounds.left(), y0), size(bounds.size.width, y1 - y0));
                        let _ = window.paint_image(
                            rect,
                            rect,
                            Corners::all(px(0.0)),
                            stripe.clone(),
                            0,
                            false,
                        );
                    }
                }
            },
        )
        .absolute()
        .size_full();

        let theme = self.theme(window);
        let track = (f32::from(viewport.width) - 245.4).clamp(100.0, 360.0);
        let start = (viewport.width - px(track)) / 2.0;
        let track_y = viewport.height - safe.bottom - px(26.0);
        self.scrub_bounds = (self.chrome && self.total > 1)
            .then(|| Bounds::new(point(start, track_y - px(22.0)), size(px(track), px(44.0))));
        #[cfg(target_os = "ios")]
        self.native_chrome(
            window,
            theme,
            safe.top + px(26.0),
            viewport,
            safe.right,
            track_y,
        );

        let number = self.scrub_page.unwrap_or(self.page) + 1;
        let progress = (number - 1) as f32 / (self.total - 1).max(1) as f32;
        let reader = cx.entity();
        let gesture = canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                window.on_mouse_event(move |event: &TouchDragEvent, phase, window, cx| {
                    if phase == DispatchPhase::Bubble {
                        if event.phase == TouchPhase::Started {
                            window.prevent_default();
                        }
                        reader.update(cx, |reader, cx| reader.touch(event, cx));
                    }
                });
            },
        )
        .absolute()
        .size_full();

        div()
            .size_full()
            .bg(theme.background())
            .child(paint)
            .when(error || self.shown.is_none(), |view| {
                view.child(
                    centered_line(f32::from(area.center().y), 15.0)
                        .text_color(theme.muted())
                        .child(if error {
                            tr("This page couldn’t be displayed.")
                        } else {
                            tr("Loading…")
                        }),
                )
            })
            .when(self.chrome, |view| {
                view.child(
                    centered_line(f32::from(safe.top + px(26.0)), 15.0)
                        .px(px(80.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text())
                        .child(div().min_w_0().truncate().child(self.title.clone())),
                )
                .child(
                    div()
                        .absolute()
                        .left(start)
                        .top(track_y - px(3.5))
                        .w(px(track))
                        .h(px(7.0))
                        .rounded_full()
                        .bg(Rgba {
                            a: 0.14,
                            ..theme.text()
                        })
                        .child(
                            div()
                                .absolute()
                                .when(!self.forward_at_right(), |fill| fill.right_0())
                                .h_full()
                                .w(px(7.0 + (track - 7.0) * progress))
                                .rounded_full()
                                .bg(Rgba {
                                    a: 0.75,
                                    ..theme.text()
                                }),
                        ),
                )
                .child(
                    centered_line(f32::from(track_y + px(20.0)), 14.0)
                        .text_color(theme.text())
                        .child(tr_numbers("Page {0} / {1}", &[number, self.total])),
                )
            })
            .child(gesture)
    }
}

#[cfg(target_os = "ios")]
impl PdfReader {
    pub fn on_native(&mut self, event: crate::native::Event, cx: &mut Context<Self>) {
        use crate::native::{self, Contents, Event, ZoomPage};
        match event {
            Event::CloseBook => {
                native::close_sheet();
                native::hold_page_until_next_book();
                native::restore_shell_appearance();
                if let Some(mtm) = objc2::MainThreadMarker::new() {
                    crate::appearance::apply(mtm);
                }
                cx.emit(CloseBook);
            }
            Event::ZoomPage(ZoomPage::Pdf(page))
                if self.chrome
                    && !self.contents
                    && self.scrub_page.is_none()
                    && page == self.desired
                    && self.zoom_page.is_some_and(|(shown, _)| shown == page) =>
            {
                crate::tabs::emit(crate::shell::ShellEvent::ReadingActivity);
                native::page_zoom::open_pdf(&self.path, page);
            }
            Event::SetPageDirection(direction) => {
                if let Err(error) = self.library.set_book_page_direction(&self.id, direction) {
                    eprintln!("lectio: 保存翻页方向失败：{error:#}");
                    return;
                }
                self.direction_override = direction;
            }
            Event::OpenContents if !self.chapters.is_empty() => {
                self.contents = true;
                native::open_contents(Contents {
                    title: self.title.clone(),
                    position: Some((self.page + 1, self.total)),
                    current_chapter: self.current_chapter().map(|(index, _)| index),
                    chapters: self.chapters.clone(),
                    bookmarks: Vec::new(),
                    highlights: Vec::new(),
                    chapters_only: true,
                    dark: self.previous_status.is_some_and(|(_, dark)| dark),
                });
            }
            Event::Jump(locator) => {
                self.desired = locator.spine_index.min(self.total - 1);
                self.contents = false;
                native::close_sheet();
            }
            Event::JumpChapter(index) => {
                if let Some(chapter) = self.chapters.get(index) {
                    self.desired = chapter.target.spine_index.min(self.total - 1);
                    self.contents = false;
                    native::close_sheet();
                }
            }
            Event::CloseSheet | Event::SheetDismissed => {
                self.contents = false;
                native::close_sheet();
            }
            Event::Appearance(appearance) => {
                self.settings.appearance = appearance;
                if let Err(error) = self.library.save_book_settings(&self.id, &self.settings) {
                    eprintln!("lectio: PDF 阅读外观没有存上：{error:#}");
                }
            }
            Event::Brightness(brightness) => self.surroundings_dark = brightness < 0.3,
            Event::DeviceAppearanceChanged => {}
            _ => return,
        }
        cx.notify();
    }

    fn native_chrome(
        &mut self,
        window: &Window,
        theme: &Theme,
        header: Pixels,
        viewport: gpui::Size<Pixels>,
        safe_right: Pixels,
        track: Pixels,
    ) {
        use gpui_ios::StatusBarContentStyle;
        let visible = self.chrome && !self.contents;
        let status = (self.chrome, theme.dark);
        let changed = self.previous_status.replace(status) != Some(status);
        if changed {
            crate::ios::set_status_bar(
                !self.chrome,
                if theme.dark {
                    StatusBarContentStyle::Light
                } else {
                    StatusBarContentStyle::Dark
                },
            );
        }
        crate::native::chrome(
            window,
            crate::native::Chrome {
                close: Bounds::new(
                    point(window.insets().safe_area.left + px(20.0), header - px(22.0)),
                    size(px(44.0), px(44.0)),
                ),
                more: Bounds::new(
                    point(viewport.width - safe_right - px(76.0), track - px(24.0)),
                    size(px(48.0), px(48.0)),
                ),
                bookmark: Bounds::new(point(px(0.0), px(0.0)), size(px(0.0), px(0.0))),
                comic_buttons: None,
                scrub: self.scrub_bounds,
                back: None,
                opacity: if visible { 1.0 } else { 0.0 },
                bookmark_opacity: 0.0,
                bookmarked: false,
                dark: theme.dark,
                home_indicator_hidden: !self.chrome,
                menu: crate::native::ReaderMenu::Pdf {
                    contents: !self.chapters.is_empty(),
                    appearance: self.settings.appearance,
                },
                direction_override: self.direction_override,
                zoom: [
                    self.zoom_page
                        .filter(|_| visible && self.scrub_page.is_none())
                        .map(|(page, _)| crate::native::ZoomPage::Pdf(page)),
                    None,
                ],
            },
            changed,
        );
    }
}
