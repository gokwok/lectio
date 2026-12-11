use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{BufWriter, Cursor, Write};
use std::os::unix::fs::FileExt;
use std::sync::Arc;

use anyhow::{Context as _, Result, anyhow, ensure};
use gpui::{
    AnyElement, App, AppContext as _, Bounds, ContentMask, Context, Corners, RenderImage, Task,
    Window, canvas, point, prelude::*, px,
};
use image::{Frame, RgbaImage};
use lectio_core::typeset::Rect;
use objc2_core_foundation::{CFData, CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::CGImage;

use super::super::Reader;

#[derive(Clone, PartialEq, Eq, Hash)]
struct Strip {
    href: String,
    width: u32,
    bands: u32,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct Tile {
    strip: Strip,
    index: u32,
}

#[derive(Default)]
pub(in crate::reader) struct StripTiles {
    wanted: Vec<Tile>,
    visible: usize,
    decoded: HashMap<Tile, BandBitmap>,
    failed: HashSet<Strip>,
    source: Option<(Strip, StripSource)>,
    loading: Option<Task<()>>,
}

impl StripTiles {
    pub(super) fn clear(&mut self, window: &mut Window, cx: &mut App) {
        for bitmap in self.decoded.drain().map(|(_, tile)| tile) {
            cx.drop_image(bitmap.image, Some(window));
        }
    }

    pub(in crate::reader) fn view(
        &self,
        href: &str,
        rect: Rect,
        preview: Option<Arc<RenderImage>>,
    ) -> Option<AnyElement> {
        let mut bands = Vec::new();
        for tile in self.wanted[..self.visible]
            .iter()
            .filter(|t| t.strip.href == href)
        {
            let clip_top =
                rect.height * (f64::from(tile.index) / f64::from(tile.strip.bands)) as f32;
            let clip_bottom =
                rect.height * (f64::from(tile.index + 1) / f64::from(tile.strip.bands)) as f32;
            let (bitmap, top, bottom) = if let Some(band) = self.decoded.get(tile) {
                let y = |row| rect.height * (f64::from(row) / f64::from(band.total_rows)) as f32;
                let bottom = band.first_row + band.image.size(0).height.0 as u32;
                (band.image.clone(), y(band.first_row), y(bottom))
            } else if let Some(preview) = &preview {
                (preview.clone(), 0.0, rect.height)
            } else {
                continue;
            };
            bands.push((bitmap, top, bottom, clip_top, clip_bottom));
        }
        if bands.is_empty() {
            return None;
        }
        Some(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let row_bounds = |top, bottom| {
                        Bounds::from_corners(
                            bounds.origin + point(px(0.0), px(top)),
                            bounds.origin + point(px(rect.width), px(bottom)),
                        )
                    };
                    let scale = window.scale_factor();
                    let device_row = |y: f32| ((f32::from(bounds.origin.y) + y) * scale).round();
                    for (bitmap, top, bottom, clip_top, clip_bottom) in &bands {
                        let sprite = row_bounds(*top, *bottom);
                        // GPUI rounds masks outward. Keep both limits within their intended
                        // device pixels so translucent neighbouring bands never overlap.
                        let clip = ContentMask {
                            bounds: Bounds::from_corners(
                                point(bounds.left(), px((device_row(*clip_top) + 0.25) / scale)),
                                point(
                                    bounds.right(),
                                    px((device_row(*clip_bottom) - 0.25) / scale),
                                ),
                            ),
                        };
                        window.with_content_mask(Some(clip), |window| {
                            let _ = window.paint_image(
                                sprite,
                                sprite,
                                Corners::default(),
                                bitmap.clone(),
                                0,
                                false,
                            );
                        });
                    }
                },
            )
            .absolute()
            .left(px(rect.x))
            .top(px(rect.y))
            .w(px(rect.width))
            .h(px(rect.height))
            .into_any_element(),
        )
    }
}

impl Reader {
    pub(super) fn prefetch_strip_tiles(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let scale = window.scale_factor();
        let mut wanted = std::mem::take(&mut self.page_images.strips.wanted);
        wanted.clear();
        let mut neighbors = Vec::new();
        if self.scrolling {
            for (at, y) in self.scroll_pages() {
                let Some(page) = self.page(at).filter(|page| page.image_only) else {
                    continue;
                };
                let [image] = page.images.as_slice() else {
                    continue;
                };
                let rect = image.rect;
                if rect.height <= 2.0 * rect.width || rect.height * scale <= 3072.0 {
                    continue;
                }
                let strip = Strip {
                    href: image.href.clone(),
                    width: ((rect.width * scale / 128.0).ceil() * 128.0).clamp(128.0, 2048.0)
                        as u32,
                    bands: (2.0 * rect.height / rect.width).ceil().max(1.0) as u32,
                };
                let rect = self.scroll_image_rect(rect, y);
                let visible = |screen_y: f32| {
                    ((screen_y - rect.y) / rect.height).clamp(0.0, 1.0) * strip.bands as f32
                };
                let first = visible(0.0).floor() as u32;
                let end = (visible(self.page_height).ceil() as u32).min(strip.bands);
                for index in first..end {
                    let tile = Tile {
                        strip: strip.clone(),
                        index,
                    };
                    if !wanted.contains(&tile) {
                        wanted.push(tile);
                    }
                }
                if end < strip.bands {
                    neighbors.push(Tile {
                        strip: strip.clone(),
                        index: end,
                    });
                }
                if first > 0 {
                    neighbors.push(Tile {
                        strip,
                        index: first - 1,
                    });
                }
            }
        }
        let cache = &mut self.page_images.strips;
        cache.visible = wanted.len();
        for tile in neighbors {
            if !wanted.contains(&tile) {
                wanted.push(tile);
            }
        }
        cache.wanted = wanted;
        cache.decoded.retain(|tile, bitmap| {
            if cache.wanted.contains(tile) {
                return true;
            }
            cx.drop_image(bitmap.image.clone(), Some(window));
            false
        });
        cache
            .failed
            .retain(|strip| cache.wanted.iter().any(|tile| &tile.strip == strip));
        if cache
            .source
            .as_ref()
            .is_some_and(|(id, _)| !cache.wanted.iter().any(|t| &t.strip == id))
        {
            cache.source = None;
        }
        if cache.loading.is_some() {
            return;
        }
        let Some(tile) = cache
            .wanted
            .iter()
            .find(|t| !cache.decoded.contains_key(t) && !cache.failed.contains(&t.strip))
            .cloned()
        else {
            return;
        };
        let source = cache
            .source
            .take()
            .filter(|(id, _)| *id == tile.strip)
            .map(|(_, s)| s);
        let book = self.epub.clone();
        let request = tile.clone();
        let task = cx.background_spawn(async move {
            let mut source = match source {
                Some(source) => source,
                None => {
                    let bytes = book
                        .lock()
                        .map_err(|_| anyhow!("无法读取 EPUB"))?
                        .read(&request.strip.href)?;
                    StripSource::open(bytes, &request.strip)?
                }
            };
            let bitmap = source.tile(request.index, request.strip.bands)?;
            Ok::<_, anyhow::Error>((source, bitmap))
        });
        cache.loading = Some(cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = cx.update(|_, cx| {
                let _ = this.update(cx, |reader, cx| {
                    let cache = &mut reader.page_images.strips;
                    cache.loading = None;
                    match result {
                        Ok((source, bitmap)) => {
                            if cache.wanted.iter().any(|t| t.strip == tile.strip) {
                                cache.source = Some((tile.strip.clone(), source));
                            }
                            if cache.wanted.contains(&tile) {
                                cache.decoded.insert(tile, bitmap);
                            }
                        }
                        Err(e) => {
                            eprintln!("lectio: 无法读取长图 {}：{e:#}", tile.strip.href);
                            cache.failed.insert(tile.strip);
                        }
                    }
                    cx.notify();
                });
            });
        }));
    }
}

struct BandBitmap {
    image: Arc<RenderImage>,
    first_row: u32,
    total_rows: u32,
}

fn padded_rows(height: u32, index: u32, bands: u32) -> std::ops::Range<u32> {
    let row = |i| (u64::from(height) * u64::from(i) / u64::from(bands)) as u32;
    // GPUI samples its texture atlas linearly. Neighbouring rows keep the visible seam
    // inside the texture even when the artwork is magnified on a Retina display.
    row(index).saturating_sub(2)..row(index + 1).saturating_add(2).min(height)
}

enum StripSource {
    Png(Box<StripRows>),
    Bitmap(CFRetained<CGImage>),
}

impl StripSource {
    fn open(bytes: Vec<u8>, strip: &Strip) -> Result<Self> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            let reader = png::Decoder::new(Cursor::new(bytes.as_slice())).read_info()?;
            let info = reader.info();
            // Image I/O handles interlacing, EXIF orientation, and conversions from embedded color spaces.
            if !info.interlaced
                && info.exif_metadata.is_none()
                && info.icc_profile.is_none()
                && info.coding_independent_code_points.is_none()
                && (info.srgb.is_some()
                    || (info.source_gamma.is_none() && info.source_chromaticities.is_none()))
                && info.animation_control.is_none()
            {
                return Ok(Self::Png(Box::new(StripRows::new(bytes, strip.width)?)));
            }
        }
        let data = CFData::from_bytes(&bytes);
        drop(bytes);
        let longest = (u64::from(strip.width) * u64::from(strip.bands))
            .div_ceil(2)
            .min(65_535);
        crate::raster_image::thumbnail(&data, longest as i32, 12_000_000)
            .map(Self::Bitmap)
            .context("Image I/O 无法解码长图")
    }

    fn tile(&mut self, index: u32, bands: u32) -> Result<BandBitmap> {
        match self {
            Self::Png(rows) => rows.tile(index, bands),
            Self::Bitmap(image) => {
                let width = CGImage::width(Some(image));
                let height = CGImage::height(Some(image)) as u32;
                let rows = padded_rows(height, index, bands);
                let rect = CGRect::new(
                    CGPoint::new(0.0, f64::from(rows.start)),
                    CGSize::new(width as f64, f64::from(rows.end - rows.start)),
                );
                let crop =
                    CGImage::with_image_in_rect(Some(image), rect).context("无法裁出长图画格")?;
                Ok(BandBitmap {
                    image: super::render_bitmap(&crop).context("无法绘制长图画格")?,
                    first_row: rows.start,
                    total_rows: height,
                })
            }
        }
    }
}

struct StripRows {
    reader: png::Reader<Cursor<Vec<u8>>>,
    file: File,
    width: u32,
    height: u32,
    source_row: u32,
    cached_rows: u32,
}

impl StripRows {
    fn new(bytes: Vec<u8>, requested_width: u32) -> Result<Self> {
        let mut decoder = png::Decoder::new(Cursor::new(bytes));
        decoder.set_transformations(png::Transformations::normalize_to_color8());
        let reader = decoder.read_info()?;
        let info = reader.info();
        let aspect = f64::from(info.height) / f64::from(info.width);
        // Populated on demand. Limit this reader's temporary row file to 256 MiB.
        let width = requested_width
            .min(info.width)
            .min((67_108_864.0 / aspect).sqrt().max(1.0) as u32);
        let height = (f64::from(width) * aspect).round().clamp(1.0, 67_108_864.0) as u32;
        Ok(Self {
            reader,
            file: tempfile::tempfile()?,
            width,
            height,
            source_row: 0,
            cached_rows: 0,
        })
    }

    fn tile(&mut self, index: u32, bands: u32) -> Result<BandBitmap> {
        let rows = padded_rows(self.height, index, bands);
        let (start, end) = (rows.start, rows.end);
        let stride = self.width as usize * 4;
        if self.cached_rows < end {
            let src_w = self.reader.info().width;
            let src_h = self.reader.info().height;
            let color = self.reader.output_color_type().0;
            let channels = color.samples();
            let mut row = vec![0; stride];
            let mut cache = BufWriter::new(&mut self.file);
            while self.cached_rows < end {
                let target = (u64::from(self.cached_rows) * u64::from(src_h)
                    / u64::from(self.height)) as u32;
                while self.source_row < target {
                    ensure!(self.reader.next_row()?.is_some(), "PNG 提前结束");
                    self.source_row += 1;
                }
                let line = self.reader.next_row()?.context("PNG 提前结束")?;
                self.source_row += 1;
                for (x, dest) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
                    let src_x = x * src_w as usize / self.width as usize;
                    let src = &line.data()[src_x * channels..][..channels];
                    let pixel = match src {
                        [r, g, b] => [*b, *g, *r, 255],
                        [r, g, b, a] => [*b, *g, *r, *a],
                        [v] => [*v, *v, *v, 255],
                        [v, a] => [*v, *v, *v, *a],
                        _ => anyhow::bail!("不支持的 PNG 像素格式"),
                    };
                    *dest = pixel;
                }
                cache.write_all(&row)?;
                self.cached_rows += 1;
            }
            cache.flush()?;
        }
        let mut data = vec![0; stride * (end - start) as usize];
        self.file
            .read_exact_at(&mut data, u64::from(start) * stride as u64)?;
        let image = RgbaImage::from_raw(self.width, end - start, data).context("无效画格尺寸")?;
        Ok(BandBitmap {
            image: Arc::new(RenderImage::new([Frame::new(image)])),
            first_row: start,
            total_rows: self.height,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lectio_core::epub::Epub;
    use std::path::Path;

    #[test]
    fn scrolls_to_dialogue_at_native_resolution_and_reads_earlier_rows_again() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../fixtures/manga-strip.epub");
        let mut epub = Epub::open(&path).unwrap();
        let bytes = epub.read("OEBPS/strip.png").unwrap();
        let original = image::load_from_memory(&bytes).unwrap().into_rgb8();
        let strip = Strip {
            href: "OEBPS/strip.png".into(),
            width: 1280,
            bands: 40,
        };
        let mut source = StripSource::open(bytes, &strip).unwrap();
        for band in [1, 25, 1] {
            let tile = source.tile(band, strip.bands).unwrap();
            let size = tile.image.size(0);
            assert_eq!((size.width.0, size.height.0), (800, 404));
            let pixels = tile.image.as_bytes(0).unwrap();
            for x in 110..680 {
                let y = 79;
                let [r, g, b] = original.get_pixel(x, band * 400 + y).0;
                let offset = ((band * 400 + y - tile.first_row) * 800 + x) as usize * 4;
                assert_eq!(&pixels[offset..offset + 4], &[b, g, r, 255]);
            }
            let StripSource::Png(rows) = &source else {
                panic!("expected a row-decoded strip");
            };
            assert!(rows.cached_rows < rows.height);
        }
    }
}
