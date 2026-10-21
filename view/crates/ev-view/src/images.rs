//! Images the reader attaches and the transcript shows: scaled down
//! before they upload, and decoded once into the textures a frame draws.

use std::io::Cursor;
use std::sync::Arc;

use gpui::RenderImage;
use image::imageops::FilterType;
use image::{DynamicImage, Frame, ImageFormat, RgbaImage};

/// The longest side an upload keeps: larger screenshots cost the model
/// more and show it nothing more.
const MAX_SIDE: u32 = 2048;
/// The height of a thumbnail in the transcript, in pixels; the texture
/// has twice as many, for Retina screens.
const THUMB_HEIGHT: f32 = 80.;
/// The widest a thumbnail shows; a wider image is cropped to its middle.
const THUMB_MAX_WIDTH: f32 = 240.;
/// The side of a chip's square icon, in pixels.
pub const ICON: f32 = 20.;

/// The most bytes the server takes for one image.
const MAX_BYTES: usize = 8 << 20;
/// A PNG at least this large is compared with a JPEG of the same image.
const PNG_LARGE: usize = 1 << 20;

/// An image ready to upload, with what the viewer draws of it.
pub struct Prepared {
    pub bytes: Vec<u8>,
    pub mime: &'static str,
    pub thumb: Thumb,
}

/// What a frame draws of an image, decoded once.
#[derive(Clone)]
pub struct Thumb {
    /// Fits `THUMB_HEIGHT` by `THUMB_MAX_WIDTH`, at twice the pixels.
    pub image: Arc<RenderImage>,
    /// A square from the middle, for chips.
    pub icon: Arc<RenderImage>,
    pub width: u32,
    pub height: u32,
}

/// Scales an image down to `MAX_SIDE` and encodes it as the server takes
/// it: the bytes as they are when they already fit, else PNG, or JPEG
/// when that is much smaller, as for photos.
pub fn prepare(raw: &[u8]) -> Result<Prepared, String> {
    let format = image::guess_format(raw).map_err(|_| "This is not an image".to_string())?;
    let decoded = image::load_from_memory_with_format(raw, format)
        .map_err(|err| format!("Could not read the image: {err}"))?;
    let fits = decoded.width().max(decoded.height()) <= MAX_SIDE;
    let kept = match format {
        ImageFormat::Png => Some("image/png"),
        ImageFormat::Jpeg => Some("image/jpeg"),
        ImageFormat::Gif => Some("image/gif"),
        _ => None,
    };
    let (image, bytes, mime) = match kept {
        Some(mime) if fits && raw.len() <= MAX_BYTES => (decoded, raw.to_vec(), mime),
        _ => {
            let scaled = if fits {
                decoded
            } else {
                decoded.resize(MAX_SIDE, MAX_SIDE, FilterType::Triangle)
            };
            let (bytes, mime) = encode(&scaled)?;
            (scaled, bytes, mime)
        }
    };
    Ok(Prepared {
        bytes,
        mime,
        thumb: thumb(&image),
    })
}

/// Encodes PNG, unless a JPEG is a third of its size or less, or the PNG
/// is past what the server takes: UI screenshots stay sharp, photos stay
/// small.
fn encode(image: &DynamicImage) -> Result<(Vec<u8>, &'static str), String> {
    let mut png = Vec::new();
    image
        .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
        .map_err(|err| err.to_string())?;
    if png.len() < PNG_LARGE {
        return Ok((png, "image/png"));
    }
    let jpeg = jpeg(image)?;
    if jpeg.len() * 3 <= png.len() || png.len() > MAX_BYTES {
        if jpeg.len() > MAX_BYTES {
            return Err("This image is too large to send".into());
        }
        return Ok((jpeg, "image/jpeg"));
    }
    Ok((png, "image/png"))
}

fn jpeg(image: &DynamicImage) -> Result<Vec<u8>, String> {
    let mut jpeg = Vec::new();
    let encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85);
    DynamicImage::ImageRgb8(image.to_rgb8())
        .write_with_encoder(encoder)
        .map_err(|err| err.to_string())?;
    Ok(jpeg)
}

/// Decodes an image the server keeps into what the transcript draws.
pub fn decode_thumb(bytes: &[u8]) -> Result<Thumb, String> {
    let image = image::load_from_memory(bytes).map_err(|err| err.to_string())?;
    Ok(thumb(&image))
}

/// Decode untrusted Markdown resources only after bounding compressed and decoded size.
pub fn decode_preview(bytes: &[u8]) -> Result<Arc<RenderImage>, String> {
    if bytes.len() > MAX_BYTES {
        return Err("Image exceeds 8 MiB".into());
    }
    let reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let (width, height) = reader.into_dimensions().map_err(|e| e.to_string())?;
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 16_000_000 {
        return Err("Image exceeds 16 million pixels".into());
    }
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(64 << 20);
    reader.limits(limits);
    let image = reader.decode().map_err(|e| e.to_string())?;
    let image = if image.width().max(image.height()) > MAX_SIDE {
        image.resize(MAX_SIDE, MAX_SIDE, FilterType::Triangle)
    } else {
        image
    };
    Ok(texture(image.to_rgba8()))
}

/// Decodes an image for the preview, at most `MAX_SIDE` on a side.
pub fn decode_full(bytes: &[u8]) -> Result<Arc<RenderImage>, String> {
    let image = image::load_from_memory(bytes).map_err(|err| err.to_string())?;
    let image = if image.width().max(image.height()) > MAX_SIDE {
        image.resize(MAX_SIDE, MAX_SIDE, FilterType::Triangle)
    } else {
        image
    };
    Ok(texture(image.to_rgba8()))
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // pixel counts
fn thumb(image: &DynamicImage) -> Thumb {
    let (width, height) = (image.width(), image.height());
    let (w, h) = thumb_size(width, height);
    let (tw, th) = ((w * 2.).round() as u32, (h * 2.).round() as u32);
    // cover the box: scale to fill it, then crop the middle.
    let filled = image.resize_to_fill(tw.max(1), th.max(1), FilterType::Triangle);
    let side = (ICON * 2.) as u32;
    let icon = image.resize_to_fill(side, side, FilterType::Triangle);
    Thumb {
        image: texture(filled.to_rgba8()),
        icon: texture(icon.to_rgba8()),
        width,
        height,
    }
}

/// The size a thumbnail shows at, in pixels: `THUMB_HEIGHT` tall, or the
/// image's own height when smaller, and no wider than `THUMB_MAX_WIDTH`.
#[allow(clippy::cast_precision_loss)] // image sides are far below 2^24
pub fn thumb_size(width: u32, height: u32) -> (f32, f32) {
    let (width, height) = (width.max(1) as f32, height.max(1) as f32);
    let h = THUMB_HEIGHT.min(height);
    let w = (h * width / height).clamp(h.min(24.), THUMB_MAX_WIDTH);
    (w, h)
}

/// A texture of an image: GPUI draws BGRA.
fn texture(mut rgba: RgbaImage) -> Arc<RenderImage> {
    for pixel in rgba.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Arc::new(RenderImage::new([Frame::new(rgba)]))
}

/// Whether a dropped file looks like an image this viewer can attach.
pub fn is_image_path(path: &std::path::Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "tif" | "tiff"
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn png(width: u32, height: u32) -> Vec<u8> {
        let image = RgbaImage::from_fn(width, height, |x, y| {
            image::Rgba([
                u8::try_from(x % 256).unwrap(),
                u8::try_from(y % 256).unwrap(),
                90,
                255,
            ])
        });
        let mut bytes = Vec::new();
        DynamicImage::ImageRgba8(image)
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .unwrap();
        bytes
    }

    #[test]
    fn a_small_png_uploads_as_it_is() {
        let raw = png(300, 200);
        let prepared = prepare(&raw).unwrap();
        assert_eq!(prepared.bytes, raw);
        assert_eq!(prepared.mime, "image/png");
        assert_eq!((prepared.thumb.width, prepared.thumb.height), (300, 200));
        let size = prepared.thumb.image.size(0);
        assert_eq!((size.width.0, size.height.0), (240, 160));
    }

    #[test]
    fn a_large_image_is_scaled_to_the_longest_side() {
        let prepared = prepare(&png(2560, 320)).unwrap();
        let back = image::load_from_memory(&prepared.bytes).unwrap();
        assert_eq!((back.width(), back.height()), (2048, 256));
        assert_eq!((prepared.thumb.width, prepared.thumb.height), (2048, 256));
    }

    /// A noisy image whose PNG is past the server's limit goes as JPEG.
    #[test]
    fn an_image_past_the_limit_becomes_jpeg() {
        let mut seed = 7u32;
        let noise = RgbaImage::from_fn(2048, 1600, |_, _| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let [a, b, c, _] = seed.to_le_bytes();
            image::Rgba([a, b, c, 255])
        });
        let mut raw = Vec::new();
        DynamicImage::ImageRgba8(noise)
            .write_to(&mut Cursor::new(&mut raw), ImageFormat::Png)
            .unwrap();
        assert!(raw.len() > MAX_BYTES);
        let prepared = prepare(&raw).unwrap();
        assert_eq!(prepared.mime, "image/jpeg");
        assert!(prepared.bytes.len() <= MAX_BYTES);
    }

    #[test]
    fn other_formats_become_png() {
        let mut bmp = Vec::new();
        DynamicImage::ImageRgba8(RgbaImage::new(10, 10))
            .write_to(&mut Cursor::new(&mut bmp), ImageFormat::Bmp)
            .unwrap();
        let prepared = prepare(&bmp).unwrap();
        assert_eq!(prepared.mime, "image/png");
        assert!(prepare(b"hello").is_err());
    }

    #[test]
    fn thumbnails_keep_their_shape_within_bounds() {
        assert_eq!(thumb_size(1600, 1000), (128., 80.));
        assert_eq!(thumb_size(4000, 400), (240., 80.));
        assert_eq!(thumb_size(100, 4000), (24., 80.));
        assert_eq!(thumb_size(40, 20), (40., 20.));
    }

    #[test]
    fn image_paths_by_extension() {
        assert!(is_image_path(std::path::Path::new("/a/Shot.PNG")));
        assert!(!is_image_path(std::path::Path::new("/a/notes.pdf")));
    }
}

#[cfg(test)]
mod preview_tests {
    use super::*;
    #[test]
    fn preview_decode_bounds_bytes_pixels_and_keeps_small_dimensions() {
        assert!(decode_preview(&vec![0; MAX_BYTES + 1]).is_err());
        let mut bmp = Vec::new();
        DynamicImage::ImageRgba8(RgbaImage::new(4001, 4000))
            .write_to(&mut Cursor::new(&mut bmp), ImageFormat::Bmp)
            .unwrap();
        // a BMP header alone advertises too many pixels, without a large allocation in decode.
        assert!(decode_preview(&bmp[..128]).is_err());
        let mut png = Vec::new();
        DynamicImage::ImageRgba8(RgbaImage::new(2, 3))
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .unwrap();
        let decoded = decode_preview(&png).unwrap();
        assert_eq!(decoded.size(0).width.0, 2);
        assert_eq!(decoded.size(0).height.0, 3);
    }
}
