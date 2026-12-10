use std::collections::HashMap;
use std::sync::Arc;

use anyhow::{Result, anyhow};
use gpui::{
    AppContext as _, Context, DevicePixels, Image, ImageFormat, RenderImage, Size, Subscription,
    SvgRenderer, Task, Window, size,
};

use super::{Position, Reader};

pub(super) struct PageImages {
    wanted: Vec<(String, Size<DevicePixels>)>,
    decoded: HashMap<String, (i32, Option<Arc<RenderImage>>)>,
    loading: Option<Task<()>>,
    cleanup: Option<Subscription>,
}

impl PageImages {
    pub(super) fn new() -> Self {
        Self {
            wanted: Vec::new(),
            decoded: HashMap::new(),
            loading: None,
            cleanup: None,
        }
    }

    pub(super) fn get(&self, href: &str) -> Option<Arc<RenderImage>> {
        self.decoded.get(href)?.1.clone()
    }

    pub(super) fn finished(&self, href: &str) -> bool {
        self.decoded.contains_key(href)
    }
}

impl Reader {
    pub(super) fn prefetch_page_images(
        &mut self,
        faded_from: Option<Position>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scale = window.scale_factor();
        let mut wanted = std::mem::take(&mut self.page_images.wanted);
        wanted.clear();
        let mut include = |at| {
            for (leaf, _) in self.leaves(at) {
                let Some(page) = self.page(leaf).filter(|page| page.image_only) else {
                    continue;
                };
                let [image] = page.images.as_slice() else {
                    continue;
                };
                let edge = image.rect.width.max(image.rect.height);
                let pixels = ((edge * scale / 128.0).ceil() * 128.0).clamp(128.0, 3072.0);
                let requested = size(
                    DevicePixels((image.rect.width / edge * pixels).round().max(1.0) as i32),
                    DevicePixels((image.rect.height / edge * pixels).round().max(1.0) as i32),
                );
                if let Some((_, previous)) = wanted.iter_mut().find(|(href, _)| *href == image.href)
                {
                    if longest_edge(requested) > longest_edge(*previous) {
                        *previous = requested;
                    }
                } else {
                    wanted.push((image.href.clone(), requested));
                }
            }
        };
        include(self.at);
        if self.scrolling {
            let visible = self.scroll_pages();
            for &(at, _) in &visible {
                include(at);
            }
            if let Some((at, _)) = visible.last()
                && let Some(next) = self.step(*at, true)
            {
                include(next);
            }
            if let Some((at, _)) = visible.first()
                && let Some(previous) = self.step(*at, false)
            {
                include(previous);
            }
        } else {
            let next = self.step(self.at, true);
            for at in [
                faded_from,
                next,
                self.step(self.at, false),
                next.and_then(|next| self.step(next, true)),
            ]
            .into_iter()
            .flatten()
            {
                include(at);
            }
        }
        self.page_images.wanted = wanted;
        let cache = &mut self.page_images;
        cache.decoded.retain(|href, (_, image)| {
            if cache.wanted.iter().any(|(wanted, _)| wanted == href) {
                return true;
            }
            if let Some(image) = image {
                cx.drop_image(image.clone(), Some(window));
            }
            false
        });
        if cache.loading.is_some() {
            return;
        }
        let Some((href, requested)) = cache
            .wanted
            .iter()
            .find(|(href, requested)| {
                cache
                    .decoded
                    .get(href)
                    .is_none_or(|(decoded, _)| *decoded < longest_edge(*requested))
            })
            .cloned()
        else {
            return;
        };
        if cache.cleanup.is_none() {
            cache.cleanup = Some(cx.on_release_in(window, |reader, window, cx| {
                for image in reader
                    .page_images
                    .decoded
                    .drain()
                    .filter_map(|(_, (_, image))| image)
                {
                    cx.drop_image(image, Some(window));
                }
            }));
        }
        let epub = self.epub.clone();
        let svg_renderer = cx.svg_renderer();
        let source = href.clone();
        let task = cx.background_spawn(async move {
            let bytes = epub
                .lock()
                .map_err(|_| anyhow!("EPUB 锁已损坏"))?
                .read(&source)?;
            decode_preview(&source, bytes, requested, svg_renderer)
        });
        cache.loading = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = cx.update(|window, cx| {
                let _ = this.update(cx, |reader, cx| {
                    let cache = &mut reader.page_images;
                    cache.loading = None;
                    if cache.wanted.iter().any(|(wanted, _)| *wanted == href) {
                        let limit = longest_edge(requested);
                        let entry = cache.decoded.entry(href.clone()).or_insert((limit, None));
                        entry.0 = limit;
                        match result {
                            Ok(decoded) => {
                                if let Some(old) = entry.1.replace(decoded) {
                                    cx.drop_image(old, Some(window));
                                }
                                reader.warmed.set(None);
                            }
                            Err(error) => eprintln!("lectio: 读不出图片 {href}：{error:#}"),
                        }
                    }
                    cx.notify();
                });
            });
        }));
    }
}

fn longest_edge(size: Size<DevicePixels>) -> i32 {
    size.width.0.max(size.height.0)
}

fn decode_preview(
    href: &str,
    bytes: Vec<u8>,
    requested: Size<DevicePixels>,
    svg_renderer: SvgRenderer,
) -> Result<Arc<RenderImage>> {
    if href
        .rsplit_once('.')
        .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("svg"))
    {
        let svg = svg_renderer.parse_svg(&bytes)?;
        return Ok(svg_renderer.render_parsed(&svg, gpui::SvgSize::ExactSize(requested))?);
    }
    #[cfg(any(target_os = "ios", target_os = "macos"))]
    return raster_thumbnail(&bytes, longest_edge(requested))
        .ok_or_else(|| anyhow!("Image I/O 无法解码图片"));
    #[cfg(not(any(target_os = "ios", target_os = "macos")))]
    image_source(href, bytes).to_image_data(svg_renderer)
}

#[cfg(any(target_os = "ios", target_os = "macos"))]
fn raster_thumbnail(bytes: &[u8], limit: i32) -> Option<Arc<RenderImage>> {
    use image::{Frame, RgbaImage};
    use objc2_core_foundation::{CFData, CGPoint, CGRect, CGSize, kCFAllocatorNull};
    use objc2_core_graphics::{
        CGBitmapContextCreate, CGBlendMode, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
        CGImageByteOrderInfo, kCGColorSpaceSRGB,
    };

    // SAFETY: Image I/O's source and thumbnail are both released before the borrowed bytes.
    let data = unsafe {
        CFData::with_bytes_no_copy(
            None,
            bytes.as_ptr(),
            bytes.len().try_into().ok()?,
            kCFAllocatorNull,
        )
    }?;
    let thumbnail = crate::raster_image::thumbnail(&data, limit, (limit as usize).pow(2))?;
    let width = CGImage::width(Some(&thumbnail));
    let height = CGImage::height(Some(&thumbnail));
    let mut pixels = vec![0; width * height * 4];
    let colors = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    // SAFETY: The backing buffer is initialized and outlives the drawing context.
    let context = unsafe {
        CGBitmapContextCreate(
            pixels.as_mut_ptr().cast(),
            width,
            height,
            8,
            width * 4,
            Some(&colors),
            CGImageByteOrderInfo::Order32Little.0 | CGImageAlphaInfo::PremultipliedFirst.0,
        )
    }?;
    CGContext::set_blend_mode(Some(&context), CGBlendMode::Copy);
    CGContext::draw_image(
        Some(&context),
        CGRect::new(CGPoint::ZERO, CGSize::new(width as f64, height as f64)),
        Some(&thumbnail),
    );
    drop(context);
    for pixel in pixels.as_chunks_mut::<4>().0 {
        let alpha = u16::from(pixel[3]);
        if (1..255).contains(&alpha) {
            for channel in &mut pixel[..3] {
                *channel = ((u16::from(*channel) * 255 + alpha / 2) / alpha).min(255) as u8;
            }
        }
    }
    let buffer = RgbaImage::from_raw(width as u32, height as u32, pixels)?;
    Some(Arc::new(RenderImage::new([Frame::new(buffer)])))
}

pub(super) fn image_source(href: &str, bytes: Vec<u8>) -> Image {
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
        "bmp" => ImageFormat::Bmp,
        "tiff" | "tif" => ImageFormat::Tiff,
        "ico" => ImageFormat::Ico,
        "pnm" | "pbm" | "ppm" | "pgm" => ImageFormat::Pnm,
        _ => ImageFormat::Jpeg,
    };
    Image::from_bytes(format, bytes)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use std::path::Path;

    use lectio_core::epub::Epub;

    use super::raster_thumbnail;

    #[test]
    fn preview_scales_book_art_and_preserves_the_corner_colors() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/image-plates.epub");
        let mut book = Epub::open(&path).unwrap();
        let bytes = book.read("OEBPS/plate-0.png").unwrap();
        let preview = raster_thumbnail(&bytes, 840).unwrap();
        let size = preview.size(0);
        assert_eq!((size.width.0, size.height.0), (600, 840));
        let pixels = preview.as_bytes(0).unwrap().as_chunks::<4>().0;
        assert_eq!(pixels[15 * 600 + 15], [0x75, 0x6d, 0xfb, 255]);
        assert_eq!(pixels[810 * 600 + 15], [0xbf, 0xdf, 0x76, 255]);
    }
}
