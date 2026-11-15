//! Making an image ready to attach to a message: scaled down, encoded as
//! the server takes it, with the small picture a chip shows. Plain,
//! synchronous work for a worker thread, as the rest of the crate.
//!
//! The limits are the old viewer's (`144c5067:crates/ev-view-document/src/
//! images.rs`): the longer side keeps at most 2048 pixels, and the bytes
//! that go out fit 8 MiB. An image that already fits goes as it is (PNG,
//! JPEG and GIF); anything else, and anything scaled, becomes PNG, or
//! JPEG when that is a third of the size or less, or the PNG is too big.

use std::io::Cursor;
use std::path::Path;
use std::sync::Arc;

use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat};

use crate::Raster;

/// The longest side an upload keeps: larger screenshots cost the model
/// more and show it nothing more.
pub const MAX_SIDE: u32 = 2048;
/// The bytes an upload may be.
pub const MAX_BYTES: usize = 8 << 20;
/// A PNG at least this large is compared with a JPEG of the same image.
const PNG_LARGE: usize = 1 << 20;
/// The side of a chip's square icon, in pixels at twice the resolution
/// (20 points).
pub const ICON_SIDE: u32 = 40;
/// The words for what is not an image.
pub const NOT_AN_IMAGE: &str = "This is not an image";
/// The words for an image that cannot be made to fit.
pub const TOO_LARGE: &str = "This image is too large to send";

/// An image ready to upload, with what a chip draws of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Prepared {
    /// Shared, so the upload takes them without a copy.
    pub bytes: Arc<[u8]>,
    /// The content type of `bytes`.
    pub mime: &'static str,
    /// A square from the middle of the image, `ICON_SIDE` pixels a side.
    pub icon: Raster,
    /// The pixels of the image that goes out.
    pub width: u32,
    pub height: u32,
}

/// Scales an image down to `MAX_SIDE` and encodes it as the server takes
/// it.
pub fn prepare(raw: &[u8]) -> Result<Prepared, String> {
    let format = image::guess_format(raw).map_err(|_| NOT_AN_IMAGE.to_string())?;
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
    let icon = image.resize_to_fill(ICON_SIDE, ICON_SIDE, FilterType::Triangle);
    Ok(Prepared {
        bytes: bytes.into(),
        mime,
        icon: Raster {
            width: icon.width(),
            height: icon.height(),
            rgba: icon.to_rgba8().into_raw(),
            premultiplied: false,
        },
        width: image.width(),
        height: image.height(),
    })
}

/// PNG, unless a JPEG is a third of its size or less, or the PNG is past
/// what the server takes: UI screenshots stay sharp, photos stay small.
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
            return Err(TOO_LARGE.into());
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

/// Whether a dropped file looks like an image the composer can attach:
/// by its extension, as the old viewer decided.
pub fn is_image_path(path: &Path) -> bool {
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
        let image = DynamicImage::ImageRgb8(image::RgbImage::from_fn(width, height, |x, y| {
            image::Rgb([(x % 251) as u8, (y % 241) as u8, ((x + y) % 7) as u8])
        }));
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), ImageFormat::Png)
            .expect("png");
        bytes
    }

    #[test]
    fn a_small_png_uploads_as_it_is_with_an_icon() {
        let raw = png(64, 32);
        let made = prepare(&raw).expect("prepared");
        assert_eq!((&*made.bytes, made.mime), (raw.as_slice(), "image/png"));
        assert_eq!((made.width, made.height), (64, 32));
        assert_eq!((made.icon.width, made.icon.height), (ICON_SIDE, ICON_SIDE));
        assert_eq!(made.icon.rgba.len(), (ICON_SIDE * ICON_SIDE * 4) as usize);
    }

    #[test]
    fn a_large_image_is_scaled_to_the_longest_side() {
        let made = prepare(&png(4096, 1024)).expect("prepared");
        assert_eq!((made.width, made.height), (MAX_SIDE, MAX_SIDE / 4));
        assert!(made.bytes.len() <= MAX_BYTES);
    }

    #[test]
    fn other_formats_become_png() {
        let image = DynamicImage::ImageRgb8(image::RgbImage::new(16, 16));
        let mut bmp = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bmp), ImageFormat::Bmp)
            .expect("bmp");
        assert_eq!(prepare(&bmp).expect("prepared").mime, "image/png");
    }

    #[test]
    fn what_is_not_an_image_says_so() {
        assert_eq!(prepare(b"just words").unwrap_err(), NOT_AN_IMAGE);
        let mut cut = png(64, 64);
        cut.truncate(40);
        assert!(
            prepare(&cut)
                .unwrap_err()
                .starts_with("Could not read the image")
        );
    }

    #[test]
    fn image_paths_are_told_by_their_extension() {
        for name in [
            "a.png", "a.JPG", "a.jpeg", "a.gif", "a.webp", "a.bmp", "a.tif", "a.TIFF",
        ] {
            assert!(is_image_path(Path::new(name)), "{name}");
        }
        for name in ["a.txt", "a", "png"] {
            assert!(!is_image_path(Path::new(name)), "{name}");
        }
    }
}
