use objc2_core_foundation::{
    CFBoolean, CFData, CFDictionary, CFNumber, CFRetained, CFString, CFType,
};
use objc2_core_graphics::CGImage;
use objc2_image_io::{
    CGImageSource, kCGImagePropertyPixelHeight, kCGImagePropertyPixelWidth,
    kCGImageSourceCreateThumbnailFromImageAlways, kCGImageSourceCreateThumbnailWithTransform,
    kCGImageSourceShouldCache, kCGImageSourceShouldCacheImmediately,
    kCGImageSourceThumbnailMaxPixelSize,
};

pub(crate) fn thumbnail(
    data: &CFData,
    max_edge: i32,
    max_pixels: usize,
) -> Option<CFRetained<CGImage>> {
    let no_source_cache = CFDictionary::<CFString, CFType>::from_slices(
        &[unsafe { kCGImageSourceShouldCache }],
        &[CFBoolean::new(false)],
    );
    let source = unsafe { CGImageSource::with_data(data, Some(no_source_cache.as_opaque())) }?;
    let mut edge = (max_pixels as f64).sqrt().min(f64::from(max_edge)) as i32;
    if edge < max_edge
        && let Some(properties) = unsafe { source.properties_at_index(0, None) }
    {
        let properties = unsafe { properties.cast_unchecked::<CFString, CFType>() };
        let dimension = |key: &CFString| {
            let value = properties.get(key)?.downcast::<CFNumber>().ok()?.as_f64()?;
            (value.is_finite() && value > 0.0).then_some(value)
        };
        if let (Some(width), Some(height)) = unsafe {
            (
                dimension(kCGImagePropertyPixelWidth),
                dimension(kCGImagePropertyPixelHeight),
            )
        } {
            let fit = width.max(height) * (max_pixels as f64 / width / height).sqrt();
            // Leave room for Image I/O to round the shorter edge.
            edge = (fit.floor() - 1.0).clamp(1.0, f64::from(max_edge)) as i32;
        }
    }
    let limit = CFNumber::new_i32(edge);
    let yes = CFBoolean::new(true);
    let options = unsafe {
        CFDictionary::<CFString, CFType>::from_slices(
            &[
                kCGImageSourceCreateThumbnailFromImageAlways,
                kCGImageSourceCreateThumbnailWithTransform,
                kCGImageSourceShouldCacheImmediately,
                kCGImageSourceThumbnailMaxPixelSize,
            ],
            &[yes, yes, yes, &limit],
        )
    };
    let image = unsafe { source.thumbnail_at_index(0, Some(options.as_opaque())) }?;
    let width = CGImage::width(Some(&image));
    let height = CGImage::height(Some(&image));
    (width > 0
        && height > 0
        && width.max(height) <= max_edge as usize
        && width.checked_mul(height)? <= max_pixels)
        .then_some(image)
}
