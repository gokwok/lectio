use objc2_core_foundation::{CFRetained, CGPoint, CGRect, CGSize};
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBlendMode, CGColorSpace, CGContext, CGImage, CGImageAlphaInfo,
    CGImageByteOrderInfo, CGInterpolationQuality, kCGColorSpaceSRGB,
};

pub(crate) fn trim_white_side_padding(image: &CGImage) -> Option<CFRetained<CGImage>> {
    let width = CGImage::width(Some(image));
    let height = CGImage::height(Some(image));
    let min_padding = (width / 100).max(2);
    let max_padding = width / 12;
    let band_width = max_padding + 1;
    let pixel_count = band_width.checked_mul(height)?;
    // 封面首次加载在主线程。只绘制两侧窄带，也限制异常大图的解码开销。
    if min_padding > max_padding || pixel_count > 1_000_000 || height == 0 {
        return None;
    }

    let mut pixels = vec![0_u8; pixel_count * 4];
    let color_space = CGColorSpace::with_name(Some(unsafe { kCGColorSpaceSRGB }))?;
    let mut side_padding = |from_left| {
        // SAFETY: 上下文释放后才读取它的缓冲区。
        let context = unsafe {
            CGBitmapContextCreate(
                pixels.as_mut_ptr().cast(),
                band_width,
                height,
                8,
                band_width * 4,
                Some(&color_space),
                CGImageByteOrderInfo::Order32Big.0 | CGImageAlphaInfo::PremultipliedLast.0,
            )
        }?;
        let x = if from_left {
            0.0
        } else {
            -((width - band_width) as f64)
        };
        let bounds = CGRect::new(
            CGPoint::new(x, 0.0),
            CGSize::new(width as f64, height as f64),
        );
        CGContext::set_blend_mode(Some(&context), CGBlendMode::Copy);
        CGContext::set_interpolation_quality(Some(&context), CGInterpolationQuality::None);
        CGContext::draw_image(Some(&context), bounds, Some(image));
        drop(context);

        let pixels = pixels.as_chunks::<4>().0;
        let column = |distance| {
            let x = if from_left {
                distance
            } else {
                band_width - 1 - distance
            };
            pixels[x..].iter().step_by(band_width)
        };
        if !(0..min_padding).all(|distance| {
            column(distance).all(|&[r, g, b, a]| a == 255 && r.min(g).min(b) >= 248)
        }) {
            return None;
        }
        // JPEG 在白边与图案的交界会留下几列浅色像素。遇到贯穿大半列的明显色差才裁切。
        let edge = (min_padding..=max_padding).find(|&distance| {
            let mut near_white = 0;
            let blank = column(distance).all(|&[r, g, b, a]| {
                let darkest = r.min(g).min(b);
                near_white += usize::from(darkest >= 230);
                a == 255 && darkest >= 200
            });
            !blank || near_white * 10 < height * 9
        })?;
        let contrast = column(edge)
            .filter(|&&[r, g, b, a]| a == 255 && r.min(g).min(b) < 200)
            .count();
        (contrast * 3 >= height * 2).then_some(edge)
    };
    let left = side_padding(true)?;
    let right = side_padding(false)?;
    if left.abs_diff(right) > min_padding {
        return None;
    }
    let content = CGRect::new(
        CGPoint::new(left as f64, 0.0),
        CGSize::new((width - left - right) as f64, height as f64),
    );
    CGImage::with_image_in_rect(Some(image), content)
}

#[cfg(test)]
mod tests {
    use std::ptr::null;

    use image::{ExtendedColorType, ImageEncoder, Rgba, RgbaImage, codecs::png::PngEncoder};
    use objc2_core_foundation::{CFData, CFRetained};
    use objc2_core_graphics::{CGColorRenderingIntent, CGDataProvider, CGImage};

    use super::trim_white_side_padding;

    fn cover(pixel: impl Fn(u32, u32) -> Rgba<u8>) -> CFRetained<CGImage> {
        let image = RgbaImage::from_fn(100, 150, pixel);
        let mut png = Vec::new();
        PngEncoder::new(&mut png)
            .write_image(image.as_raw(), 100, 150, ExtendedColorType::Rgba8)
            .unwrap();
        let provider = CGDataProvider::with_cf_data(Some(&CFData::from_bytes(&png))).unwrap();
        unsafe {
            CGImage::with_png_data_provider(
                Some(&provider),
                null(),
                false,
                CGColorRenderingIntent::RenderingIntentDefault,
            )
        }
        .unwrap()
    }

    #[test]
    fn crops_paired_white_padding_at_the_artwork_edges() {
        let image = cover(|x, _| {
            Rgba(match x {
                0..=4 | 95..=99 => [255, 255, 255, 255],
                5 | 94 => [236, 241, 239, 255],
                _ => [60, 10, 30, 255],
            })
        });
        let cropped = trim_white_side_padding(&image).unwrap();
        assert_eq!(CGImage::width(Some(&cropped)), 88);
        assert_eq!(CGImage::height(Some(&cropped)), 150);
    }

    #[test]
    fn keeps_white_edges_that_are_not_paired_blank_strips() {
        for image in [
            cover(|_, _| Rgba([255, 255, 255, 255])),
            cover(|x, _| Rgba(if x < 6 { [255; 4] } else { [60, 10, 30, 255] })),
            cover(|x, y| {
                Rgba(if !(6..94).contains(&x) && (x, y) != (3, 120) {
                    [255; 4]
                } else {
                    [60, 10, 30, 255]
                })
            }),
        ] {
            assert!(trim_white_side_padding(&image).is_none());
        }
    }
}
