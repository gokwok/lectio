use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;
use std::ptr::NonNull;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use lectio_core::radio::{self, CoverArt, Station};
use objc2::rc::{Retained, Weak};
use objc2::runtime::AnyObject;
use objc2::{AnyThread, MainThreadMarker};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSData, NSDictionary, NSNumber, NSString};
use objc2_ui_kit::{
    NSAttributedStringNSStringDrawing, NSFontAttributeName, NSForegroundColorAttributeName,
    NSKernAttributeName, UIBezierPath, UIColor, UIFont, UIFontWeightMedium, UIFontWeightRegular,
    UIGraphicsImageRenderer, UIGraphicsImageRendererContext, UIImage, UIImageView,
    UIViewContentMode,
};

use crate::native::serif_font;

/// 改了版式或配色就换版本号，旧缓存自然作废。
const VERSION: &str = "a5";
/// 封面按 342pt 排字：3 倍屏上约 1024 像素，迷你条和播放页的大封面都够清楚。
const SIDE: f64 = 342.0;
const PIXELS: u32 = 1024;

thread_local! {
    /// 正在后台画的台，和画好以后要换上封面的视图。
    static WAITING: RefCell<HashMap<&'static str, Vec<Weak<UIImageView>>>> = RefCell::new(HashMap::new());
    /// 等着换上不带字底图的视图（CD 机的书脊）。底图和封面在同一次后台绘制里出来。
    static ART_WAITING: RefCell<HashMap<&'static str, Vec<Weak<UIImageView>>>> = RefCell::new(HashMap::new());
}

/// 一张封面：画过的直接从缓存读；没画过先铺墨色，后台画好再换上。
pub fn cover_image(station: &'static Station, mtm: MainThreadMarker) -> Retained<UIImageView> {
    let view = UIImageView::new(mtm);
    view.setContentMode(UIViewContentMode::ScaleAspectFill);
    view.setClipsToBounds(true);
    view.setBackgroundColor(Some(&color(station.cover.ink)));
    if station.cover.art == CoverArt::Bundled
        && let Some(image) = UIImage::imageNamed(&NSString::from_str(&format!(
            "RadioCovers/{}.jpg",
            station.id
        )))
    {
        view.setImage(Some(&image));
        return view;
    }
    let path = cache_path(station);
    if let Some(image) =
        UIImage::imageWithContentsOfFile(&NSString::from_str(&path.to_string_lossy()))
    {
        view.setImage(Some(&image));
        return view;
    }
    let first = WAITING.with(|waiting| {
        let mut waiting = waiting.borrow_mut();
        let views = waiting.entry(station.id).or_default();
        views.push(Weak::from_retained(&view));
        views.len() == 1
    });
    if first {
        std::thread::spawn(move || {
            if station.cover.art == CoverArt::Painted {
                let painted = std::env::current_exe().ok().and_then(|exe| {
                    std::fs::read(exe.with_file_name(format!("RadioCovers/{}.jpg", station.id)))
                        .ok()
                });
                DispatchQueue::main().exec_async(move || {
                    let views = WAITING.with(|waiting| waiting.borrow_mut().remove(station.id));
                    let Some(image) = painted.and_then(|painted| typeset(station, &painted)) else {
                        return;
                    };
                    for view in views.into_iter().flatten().filter_map(|view| view.load()) {
                        view.setImage(Some(&image));
                    }
                });
                return;
            }
            let art = radio::fetch_art(&station.cover);
            let backdrop =
                radio::cover_backdrop(art.as_deref(), &station.cover, station.id, PIXELS);
            let mut png = Vec::new();
            let encoded = image::codecs::png::PngEncoder::new(&mut png);
            let ok = image::ImageEncoder::write_image(
                encoded,
                &backdrop,
                PIXELS,
                PIXELS,
                image::ExtendedColorType::Rgba8,
            )
            .is_ok();
            if ok {
                let path = art_path(station);
                if let Some(folder) = path.parent() {
                    let _ = std::fs::create_dir_all(folder);
                }
                let _ = std::fs::write(path, &png);
            }
            DispatchQueue::main().exec_async(move || {
                let views = WAITING.with(|waiting| waiting.borrow_mut().remove(station.id));
                let art_views = ART_WAITING.with(|waiting| waiting.borrow_mut().remove(station.id));
                if let Some(art) = ok
                    .then(|| UIImage::imageWithData(&NSData::with_bytes(&png)))
                    .flatten()
                {
                    for view in art_views
                        .into_iter()
                        .flatten()
                        .filter_map(|view| view.load())
                    {
                        view.setImage(Some(&art));
                    }
                }
                let Some(image) = ok.then(|| typeset(station, &png)).flatten() else {
                    return;
                };
                for view in views.into_iter().flatten().filter_map(|view| view.load()) {
                    view.setImage(Some(&image));
                }
            });
        });
    }
    view
}

/// 已经排好字的整张封面，给锁屏和灵动岛用。还没画好时返回 `None`，下一次更新播放信息时再给。
pub(super) fn cover_still(station: &Station) -> Option<Retained<UIImage>> {
    if station.cover.art == CoverArt::Bundled {
        return UIImage::imageNamed(&NSString::from_str(&format!(
            "RadioCovers/{}.jpg",
            station.id
        )));
    }
    UIImage::imageWithContentsOfFile(&NSString::from_str(&cache_path(station).to_string_lossy()))
}

/// 封面不带字的底图：CD 机的书脊只露出封面中间一条，排好的小字会被切成半截。
/// `Bundled` 的插图字是印在图上的，只能给整张；`Painted` 的插图本来就不带字。没画过时先铺墨色，等 `cover_image` 触发的后台绘制画好再换上。
pub(super) fn cover_art(
    station: &'static Station,
    mtm: MainThreadMarker,
) -> Option<Retained<UIImageView>> {
    if station.cover.art == CoverArt::Bundled {
        return None;
    }
    let view = UIImageView::new(mtm);
    view.setContentMode(UIViewContentMode::ScaleAspectFill);
    view.setClipsToBounds(true);
    view.setBackgroundColor(Some(&color(station.cover.ink)));
    if station.cover.art == CoverArt::Painted {
        view.setImage(
            UIImage::imageNamed(&NSString::from_str(&format!(
                "RadioCovers/{}.jpg",
                station.id
            )))
            .as_deref(),
        );
        return Some(view);
    }
    if let Some(image) =
        UIImage::imageWithContentsOfFile(&NSString::from_str(&art_path(station).to_string_lossy()))
    {
        view.setImage(Some(&image));
    } else {
        ART_WAITING.with(|waiting| {
            waiting
                .borrow_mut()
                .entry(station.id)
                .or_default()
                .push(Weak::from_retained(&view))
        });
    }
    Some(view)
}

/// 在底图上排字，存进缓存。
fn typeset(station: &'static Station, backdrop: &[u8]) -> Option<Retained<UIImage>> {
    let backdrop = UIImage::imageWithData(&NSData::with_bytes(backdrop))?;
    let cover = station.cover;
    let paper = color(cover.paper);
    let paper_rule = color_alpha(cover.paper, 0.34);
    let paper_subtle = color_alpha(cover.paper, 0.86);
    let renderer = UIGraphicsImageRenderer::initWithSize(
        UIGraphicsImageRenderer::alloc(),
        CGSize::new(SIDE, SIDE),
    );
    let draw = RcBlock::new(move |_: NonNull<UIGraphicsImageRendererContext>| {
        backdrop.drawInRect(CGRect::new(CGPoint::new(0.0, 0.0), CGSize::new(SIDE, SIDE)));
        let margin = 22.0;

        // 杂志印张微边框：极细的半透明内框线让纸张质感更利落。
        let frame_inset = 7.5;
        let frame_path = UIBezierPath::bezierPathWithRoundedRect_cornerRadius(
            CGRect::new(
                CGPoint::new(frame_inset, frame_inset),
                CGSize::new(SIDE - frame_inset * 2.0, SIDE - frame_inset * 2.0),
            ),
            10.0,
        );
        frame_path.setLineWidth(0.5);
        color_alpha(cover.paper, 0.14).setStroke();
        frame_path.stroke();

        let mono = UIFont::monospacedSystemFontOfSize_weight(9.5, unsafe { UIFontWeightMedium });
        let small = |text: &str, x: f64, y: f64, right: bool, tint: &UIColor| {
            let text = attributed(text, &mono, tint, 0.95);
            let width = text.size().width;
            text.drawAtPoint(CGPoint::new(if right { x - width } else { x }, y));
        };
        small(cover.eyebrow, margin, 18.5, false, &paper_subtle);
        small(
            &format!("N°{:02}", cover.number),
            SIDE - margin,
            18.5,
            true,
            &paper,
        );

        // 眉标分隔细线 + 两端极小刻度点
        paper_rule.setFill();
        UIBezierPath::bezierPathWithRect(CGRect::new(
            CGPoint::new(margin, 36.0),
            CGSize::new(SIDE - margin * 2.0, 0.65),
        ))
        .fill();
        paper.setFill();
        UIBezierPath::bezierPathWithRect(CGRect::new(
            CGPoint::new(margin, 35.75),
            CGSize::new(14.0, 1.15),
        ))
        .fill();

        // 标题一行放得下就一行，太小就把最后一个词折到第二行。
        let width = SIDE - margin * 2.0 + 2.0;
        let white = UIColor::colorWithWhite_alpha(0.985, 1.0);
        let fits = |lines: &[&str], size: f64| {
            let font = serif_font(size, unsafe { UIFontWeightRegular });
            lines
                .iter()
                .all(|line| attributed(line, &font, &white, -0.024 * size).size().width <= width)
        };
        let single = [cover.title];
        let mut lines: Vec<&str> = single.to_vec();
        let mut size = 74.0;
        while !fits(&lines, size) && size > 48.0 {
            size -= 1.0;
        }
        if !fits(&lines, size) {
            if let Some((head, tail)) = cover.title.rsplit_once(' ') {
                lines = vec![head, tail];
            }
            size = 64.0;
            while !fits(&lines, size) && size > 20.0 {
                size -= 1.0;
            }
        }
        let font = serif_font(size, unsafe { UIFontWeightRegular });
        let leading = size * 0.90;
        // 最后一行的基线离底 23pt；New York 的升部约是字号的 0.78。
        let baseline = SIDE - 23.0;
        for (index, line) in lines.iter().rev().enumerate() {
            let text = attributed(line, &font, &white, -0.024 * size);
            let top = baseline - index as f64 * leading - unsafe { font.ascender() };
            text.drawAtPoint(CGPoint::new(margin - 1.5, top));
        }
        let first_top = baseline - (lines.len() - 1) as f64 * leading - size * 0.78;
        let tag = UIFont::monospacedSystemFontOfSize_weight(9.0, unsafe { UIFontWeightMedium });
        attributed(cover.tag, &tag, &paper, 0.85)
            .drawAtPoint(CGPoint::new(margin, first_top - 20.5));
    });
    // SAFETY: 画图的块在这次调用里同步跑完。
    let png = unsafe { renderer.PNGDataWithActions(RcBlock::as_ptr(&draw)) };
    let path = cache_path(station);
    if let Some(folder) = path.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    let _ = std::fs::write(&path, png.to_vec());
    UIImage::imageWithData(&png)
}

pub(super) fn attributed(
    text: &str,
    font: &UIFont,
    color: &UIColor,
    kern: f64,
) -> Retained<objc2_foundation::NSAttributedString> {
    let kern = NSNumber::new_f64(kern);
    let values: [&AnyObject; 3] = [font, color, &kern];
    // SAFETY: 三个属性的值分别是 UIFont、UIColor 和 NSNumber。
    unsafe {
        let attributes = NSDictionary::from_slices(
            &[
                NSFontAttributeName,
                NSForegroundColorAttributeName,
                NSKernAttributeName,
            ],
            &values,
        );
        objc2_foundation::NSAttributedString::new_with_attributes(
            &NSString::from_str(text),
            &attributes,
        )
    }
}

pub(super) fn color(rgb: u32) -> Retained<UIColor> {
    color_alpha(rgb, 1.0)
}

pub(super) fn color_alpha(rgb: u32, alpha: f64) -> Retained<UIColor> {
    let channel = |shift: u32| f64::from((rgb >> shift) & 0xFF) / 255.0;
    UIColor::colorWithRed_green_blue_alpha(channel(16), channel(8), channel(0), alpha)
}

fn art_path(station: &Station) -> PathBuf {
    cache_path(station).with_extension("art.png")
}

fn cache_path(station: &Station) -> PathBuf {
    let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    home.join("Library/Caches/Lectio/FMCovers")
        .join(format!("{}-{VERSION}.png", station.id))
}
