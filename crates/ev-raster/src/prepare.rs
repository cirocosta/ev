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
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat};

use crate::Raster;

/// The longest side an upload keeps: larger screenshots cost the model
/// more and show it nothing more.
pub const MAX_SIDE: u32 = 2048;
/// The most pixels an image may declare, read from its header before any
/// is made: 50 million admits an 8K screenshot (33 million) and refuses
/// a few dozen bytes that would decode to hundreds of megabytes.
pub const MAX_PIXELS: u64 = 50_000_000;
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
    let unreadable = |err: image::ImageError| format!("Could not read the image: {err}");
    let mut header = image::ImageReader::with_format(Cursor::new(raw), format)
        .into_decoder()
        .map_err(unreadable)?;
    let (width, height) = header.dimensions();
    check_pixels(width, height)?;
    // a phone's JPEG says how to turn it; the turn goes into the pixels
    // (a difference from the old viewer, which sent such images sideways)
    let orientation = header.orientation().unwrap_or(Orientation::NoTransforms);
    let mut decoded = DynamicImage::from_decoder(header).map_err(unreadable)?;
    decoded.apply_orientation(orientation);
    let fits = decoded.width().max(decoded.height()) <= MAX_SIDE;
    let kept = match format {
        ImageFormat::Png => Some("image/png"),
        ImageFormat::Jpeg => Some("image/jpeg"),
        ImageFormat::Gif => Some("image/gif"),
        _ => None,
    };
    if let Some(mime) = kept
        && fits
        && raw.len() <= MAX_BYTES
        && orientation == Orientation::NoTransforms
    {
        return Ok(prepared(&decoded, raw.into(), mime));
    }
    reencode(decoded)
}

/// Prepares owned straight RGBA clipboard pixels with the same policy as file uploads.
pub fn prepare_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Result<Prepared, String> {
    let pixels = check_pixels(width, height)?;
    if pixels == 0 {
        return Err("Invalid clipboard image dimensions".into());
    }
    let bytes = rgba.len();
    let wrong_length =
        || format!("Clipboard image is {width} × {height}, but has {bytes} RGBA bytes");
    if u64::try_from(bytes).ok() != Some(pixels * 4) {
        return Err(wrong_length());
    }
    let image = image::RgbaImage::from_raw(width, height, rgba).ok_or_else(wrong_length)?;
    reencode(DynamicImage::ImageRgba8(image))
}

fn check_pixels(width: u32, height: u32) -> Result<u64, String> {
    let pixels = u64::from(width) * u64::from(height);
    if pixels > MAX_PIXELS {
        return Err(format!(
            "Image exceeds {} million pixels",
            MAX_PIXELS / 1_000_000
        ));
    }
    Ok(pixels)
}

fn reencode(image: DynamicImage) -> Result<Prepared, String> {
    let image = if image.width().max(image.height()) <= MAX_SIDE {
        image
    } else {
        image.resize(MAX_SIDE, MAX_SIDE, FilterType::Triangle)
    };
    let (bytes, mime) = encode(&image)?;
    Ok(prepared(&image, bytes.into(), mime))
}

fn prepared(image: &DynamicImage, bytes: Arc<[u8]>, mime: &'static str) -> Prepared {
    Prepared {
        bytes,
        mime,
        icon: attachment_icon(image),
        width: image.width(),
        height: image.height(),
    }
}

/// Builds an attachment thumbnail from already decoded straight RGBA.
pub fn icon_from_rgba(width: u32, height: u32, rgba: Vec<u8>) -> Option<Raster> {
    let image = image::RgbaImage::from_raw(width, height, rgba)?;
    Some(attachment_icon(&DynamicImage::ImageRgba8(image)))
}

fn attachment_icon(image: &DynamicImage) -> Raster {
    let icon = image.resize_to_fill(ICON_SIDE, ICON_SIDE, FilterType::Triangle);
    Raster {
        width: icon.width(),
        height: icon.height(),
        rgba: icon.into_rgba8().into_raw(),
        premultiplied: false,
    }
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
    // a JPEG has no alpha: transparent pixels go over white, not black
    let flat = image::RgbImage::from_fn(image.width(), image.height(), |x, y| {
        let pixel = image::GenericImageView::get_pixel(image, x, y).0;
        let alpha = u32::from(pixel[3]);
        let over = |c: u8| {
            u8::try_from((u32::from(c) * alpha + 255 * (255 - alpha) + 127) / 255).unwrap_or(255)
        };
        image::Rgb([over(pixel[0]), over(pixel[1]), over(pixel[2])])
    });
    DynamicImage::ImageRgb8(flat)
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
    fn clipboard_rgba_uses_the_upload_policy_and_checks_the_pixel_buffer() {
        let prepared = prepare_rgba(2, 1, vec![255; 8]).unwrap();
        assert_eq!(
            (prepared.width, prepared.height, prepared.mime),
            (2, 1, "image/png")
        );
        assert_eq!(
            image::guess_format(&prepared.bytes).unwrap(),
            ImageFormat::Png
        );
    }

    #[test]
    fn clipboard_rgba_distinguishes_invalid_dimensions_size_and_length() {
        assert_eq!(
            prepare_rgba(0, 1, vec![]).unwrap_err(),
            "Invalid clipboard image dimensions"
        );
        assert_eq!(
            prepare_rgba(2, 1, vec![255; 4]).unwrap_err(),
            "Clipboard image is 2 × 1, but has 4 RGBA bytes"
        );
        let too_large = "Image exceeds 50 million pixels";
        assert_eq!(
            prepare_rgba(u32::MAX, u32::MAX, vec![]).unwrap_err(),
            too_large
        );
        assert_eq!(prepare(&png_header(11_000, 11_000)).unwrap_err(), too_large);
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

    /// A JPEG with an EXIF orientation spliced in after its start marker
    /// (the same block `decode.rs` tests with).
    fn with_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
        let mut tiff = b"MM\0\x2a\0\0\0\x08".to_vec();
        tiff.extend([0, 1, 0x01, 0x12, 0, 3, 0, 0, 0, 1]);
        tiff.extend(orientation.to_be_bytes());
        tiff.extend([0, 0, 0, 0, 0, 0]);
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend(tiff);
        let length = u16::try_from(app1.len() + 2).unwrap();
        let mut out = jpeg[..2].to_vec();
        out.extend([0xFF, 0xE1]);
        out.extend(length.to_be_bytes());
        out.extend(app1);
        out.extend(&jpeg[2..]);
        out
    }

    /// The header of a PNG of `width` by `height` pixels and nothing else:
    /// a few dozen bytes that declare as many pixels as they like.
    fn png_header(width: u32, height: u32) -> Vec<u8> {
        fn crc(bytes: &[u8]) -> u32 {
            let mut crc = u32::MAX;
            for byte in bytes {
                crc ^= u32::from(*byte);
                for _ in 0..8 {
                    crc = if crc & 1 == 1 {
                        (crc >> 1) ^ 0xEDB8_8320
                    } else {
                        crc >> 1
                    };
                }
            }
            !crc
        }
        let mut chunk = b"IHDR".to_vec();
        chunk.extend(width.to_be_bytes());
        chunk.extend(height.to_be_bytes());
        chunk.extend([8, 0, 0, 0, 0]);
        let mut out = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13];
        out.extend(&chunk);
        out.extend(crc(&chunk).to_be_bytes());
        // the decoder reads on to the first data chunk: an empty one
        out.extend([0, 0, 0, 0]);
        out.extend(b"IDAT");
        out.extend(crc(b"IDAT").to_be_bytes());
        out
    }

    #[test]
    fn an_image_declaring_too_many_pixels_is_refused_before_any_are_made() {
        // a few dozen bytes that would decode to 484 MB
        let refused = prepare(&png_header(11_000, 11_000)).unwrap_err();
        assert!(refused.starts_with("Image exceeds"), "{refused}");
        // a 6K screenshot is fine
        assert!(
            !prepare(&png_header(6016, 3384))
                .unwrap_err()
                .starts_with("Image exceeds")
        );
    }

    #[test]
    fn exif_orientation_turns_the_image_and_its_icon() {
        let quadrants = image::RgbImage::from_fn(64, 32, |x, y| match (x < 32, y < 16) {
            (true, true) => image::Rgb([255, 0, 0]),
            (false, true) => image::Rgb([0, 255, 0]),
            (true, false) => image::Rgb([0, 0, 255]),
            (false, false) => image::Rgb([255, 255, 255]),
        });
        let mut jpeg = Vec::new();
        DynamicImage::ImageRgb8(quadrants)
            .write_to(&mut Cursor::new(&mut jpeg), ImageFormat::Jpeg)
            .expect("jpeg");
        // orientation 6: a quarter turn clockwise to display
        let raw = with_orientation(&jpeg, 6);
        let made = prepare(&raw).expect("prepared");
        assert_eq!((made.width, made.height), (32, 64));
        assert_ne!(&*made.bytes, raw.as_slice(), "the turn is in the pixels");
        let sent = image::load_from_memory(&made.bytes).expect("decodes");
        assert_eq!((sent.width(), sent.height()), (32, 64));
        // the red top-left quadrant is now at the top right
        let at = |image: &image::RgbaImage, x, y| image.get_pixel(x, y).0;
        let sent = sent.to_rgba8();
        assert!(at(&sent, 28, 4)[0] > 200 && at(&sent, 28, 4)[1] < 80);
        let icon = image::RgbaImage::from_raw(made.icon.width, made.icon.height, made.icon.rgba)
            .expect("icon");
        assert!(at(&icon, 36, 4)[0] > 200 && at(&icon, 36, 4)[1] < 80);
    }

    #[test]
    fn transparent_pixels_become_white_in_a_jpeg() {
        let clear = DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            16,
            16,
            image::Rgba([0, 0, 0, 0]),
        ));
        let bytes = jpeg(&clear).expect("jpeg");
        let back = image::load_from_memory(&bytes).expect("decodes").to_rgb8();
        assert!(back.get_pixel(8, 8).0.iter().all(|c| *c > 240));
    }
}
