//! Native desktop control: see [`desktop`] for the session-owned adapter.

pub mod desktop;
mod input;
#[cfg(target_os = "macos")]
mod native;
#[cfg(target_os = "macos")]
pub mod record;
use input::Input;
use serde::{Deserialize, Serialize};
use std::{io::Cursor, sync::Mutex};
pub type Error = Box<dyn std::error::Error + Send + Sync>;
/// Recording admission limit, available even on hosts that cannot record.
pub const MAX_RECORD_DURATION_S: u32 = 24;
static DESKTOP: Mutex<()> = Mutex::new(());
// process fixtures measure protocol behavior, not concurrent cold executable startup.
#[cfg(test)]
static PROCESS_TESTS: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, Serialize)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}
#[cfg(target_os = "linux")]
impl Rect {
    fn contains(self, point: Point) -> bool {
        point.x >= self.x
            && point.y >= self.y
            && point.x < self.x + self.width
            && point.y < self.y + self.height
    }
}
#[derive(Debug, Default)]
pub struct Observation {
    pub text: String,
    pub image: Vec<u8>,
    pub failed: bool,
}

// one admission boundary for every image ev decodes and re-encodes.
pub const MAX_IMAGE_BYTES: usize = 16 << 20;
pub const MAX_IMAGE_DIMENSION: u32 = 8192;
pub const MAX_IMAGE_PIXELS: u64 = 16_000_000;
// the error wording counts megapixels; derive it so the bound stays one constant.
const MAX_IMAGE_MEGAPIXELS: u64 = MAX_IMAGE_PIXELS / 1_000_000;
const MAX_DECODE_ALLOC: u64 = 128 << 20;
pub const MAX_ENCODED_BYTES: usize = 16 << 20;

/// A source-pixel window applied before any downsample.
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Crop {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

/// A box a viewed image must fit within, preserving aspect.
#[derive(Clone, Copy, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct FitBox {
    pub width: u32,
    pub height: u32,
}

pub fn clean_png(data: &[u8]) -> Result<(Vec<u8>, u32, u32), Error> {
    use image::ImageDecoder;
    if data.len() > MAX_IMAGE_BYTES {
        return Err("window image exceeds 16 MiB; resize the window".into());
    }
    let mut decoder = image::codecs::png::PngDecoder::new(Cursor::new(data))?;
    let (width, height) = decoder.dimensions();
    if width == 0
        || height == 0
        || width > MAX_IMAGE_DIMENSION
        || height > MAX_IMAGE_DIMENSION
        || u64::from(width) * u64::from(height) > MAX_IMAGE_PIXELS
    {
        return Err(format!(
            "window image exceeds {MAX_IMAGE_DIMENSION} pixels per dimension \
             or {MAX_IMAGE_MEGAPIXELS} megapixels; resize the window"
        )
        .into());
    }
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    decoder.set_limits(limits)?;
    let clean = encode_png(image::DynamicImage::from_decoder(decoder)?)?;
    if clean.len() > MAX_ENCODED_BYTES {
        return Err("clean window image exceeds 16 MiB; resize the window".into());
    }
    Ok((clean, width, height))
}

/// Decode, crop, fit, and re-encode an artifact image for model-visible
/// viewing: png, jpeg, or gif by content (an animated gif contributes its
/// first frame), never the original bytes. A phone's jpeg says how to turn
/// it; the turn goes into the pixels first, so `crop` counts them as an
/// image viewer shows them.
pub fn artifact_png(
    data: &[u8],
    crop: Option<Crop>,
    downsample: Option<FitBox>,
) -> Result<(Vec<u8>, u32, u32), Error> {
    use image::{GenericImageView, ImageFormat, ImageReader};
    if downsample.is_some_and(|fit| fit.width == 0 || fit.height == 0) {
        return Err("downsample width and height must be positive".into());
    }
    if data.len() > MAX_IMAGE_BYTES {
        return Err("artifact image exceeds 16 MiB; crop or downsample a smaller one".into());
    }
    // admission is by content, not name: a renamed recording still fails.
    let reader = ImageReader::new(Cursor::new(data)).with_guessed_format()?;
    let Some(format @ (ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif)) = reader.format()
    else {
        return Err(
            "artifact is not a png, jpeg, or gif image; recordings are not viewer input".into(),
        );
    };
    // dimensions come from the header alone, before any decode allocation.
    let (source_width, source_height) = reader.into_dimensions()?;
    if source_width == 0
        || source_height == 0
        || source_width > MAX_IMAGE_DIMENSION
        || source_height > MAX_IMAGE_DIMENSION
        || u64::from(source_width) * u64::from(source_height) > MAX_IMAGE_PIXELS
    {
        return Err(format!(
            "artifact image exceeds {MAX_IMAGE_DIMENSION} pixels per dimension \
             or {MAX_IMAGE_MEGAPIXELS} megapixels"
        )
        .into());
    }
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    let mut image = decode_artifact_image(data, format, limits)?;
    let (source_width, source_height) = image.dimensions();
    if let Some(crop) = crop {
        let right = u64::from(crop.x) + u64::from(crop.width);
        let bottom = u64::from(crop.y) + u64::from(crop.height);
        if crop.width == 0
            || crop.height == 0
            || right > u64::from(source_width)
            || bottom > u64::from(source_height)
        {
            return Err(format!(
                "crop {}x{} at ({},{}) does not fit the {}x{} source image",
                crop.width, crop.height, crop.x, crop.y, source_width, source_height
            )
            .into());
        }
        image = image.crop_imm(crop.x, crop.y, crop.width, crop.height);
    }
    if let Some(fit) = downsample {
        let (width, height) = fit_within(image.dimensions(), fit);
        if (width, height) != image.dimensions() {
            // triangle keeps inspection cheap; exact dims pin the fit.
            image = image.resize_exact(width, height, image::imageops::FilterType::Triangle);
        }
    }
    let (width, height) = image.dimensions();
    let clean = encode_png(image)?;
    if clean.len() > MAX_ENCODED_BYTES {
        return Err("clean artifact image exceeds 16 MiB; crop or downsample it".into());
    }
    Ok((clean, width, height))
}

fn decode_artifact_image(
    data: &[u8],
    format: image::ImageFormat,
    mut limits: image::Limits,
) -> image::ImageResult<image::DynamicImage> {
    use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, metadata::Orientation};
    let mut reader = ImageReader::with_format(Cursor::new(data), format);
    reader.limits(limits.clone());
    if format != ImageFormat::Jpeg {
        return reader.decode();
    }
    let mut decoder = reader.into_decoder()?;
    // Match ImageReader::decode's output-buffer reservation before decoding.
    limits.reserve(decoder.total_bytes())?;
    decoder.set_limits(limits)?;
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image = DynamicImage::from_decoder(decoder)?;
    // JPEG is at most four bytes per admitted pixel. Even an axis-swapping
    // orientation needs at most two such buffers, under MAX_DECODE_ALLOC.
    image.apply_orientation(orientation);
    Ok(image)
}

/// Encode an image for a model, which gets it again on every later call, so
/// a few milliseconds here save an upload each time. The pixels are kept.
fn encode_png(image: image::DynamicImage) -> Result<Vec<u8>, Error> {
    use image::{
        DynamicImage, ImageEncoder,
        codecs::png::{CompressionType, FilterType, PngEncoder},
    };
    let image = if image.color().has_alpha() {
        let image = image.into_rgba8();
        let opaque = image.pixels().all(|pixel| pixel[3] == u8::MAX);
        let image = DynamicImage::ImageRgba8(image);
        // an alpha that hides nothing only adds bytes.
        if opaque {
            image.into_rgb8().into()
        } else {
            image
        }
    } else {
        image.into_rgb8().into()
    };
    let encode = |compression, filter| {
        let mut png = Vec::new();
        PngEncoder::new_with_quality(&mut png, compression, filter)
            .write_image(
                image.as_bytes(),
                image.width(),
                image.height(),
                image.color().into(),
            )
            .map(|()| png)
    };
    let png = encode(CompressionType::Fast, FilterType::Adaptive)?;
    // text and flat areas repeat exactly, and a filter hides that. A photo
    // needs the filter, and takes about a byte per pixel: there the search
    // would be slow and lose.
    let pixels = u64::from(image.width()) * u64::from(image.height());
    if png.len() as u64 > pixels * 3 / 4 {
        return Ok(png);
    }
    // zlib-rs, which the ev binary compresses with, looks for distant
    // repeats from level 7.
    let unfiltered = encode(CompressionType::Level(7), FilterType::NoFilter)?;
    Ok(if unfiltered.len() < png.len() {
        unfiltered
    } else {
        png
    })
}

/// The largest width×height that fits `fit`, preserving aspect; never
/// enlarges, so an already-fitting image keeps its exact dimensions.
fn fit_within((width, height): (u32, u32), fit: FitBox) -> (u32, u32) {
    let (w, h) = (u64::from(width), u64::from(height));
    let (bw, bh) = (u64::from(fit.width), u64::from(fit.height));
    if w <= bw && h <= bh {
        return (width, height);
    }
    // the binding ratio is min(bw/w, bh/h); cross products compare them.
    let (num, den) = if bw * h <= bh * w { (bw, w) } else { (bh, h) };
    // round-half-up in integers: no float drift, and the scaled extent
    // never exceeds its box dimension.
    let scaled = |extent: u64, bound: u64| {
        let numerator = u128::from(extent) * u128::from(num) + u128::from(den) / 2;
        let shrunk = u64::try_from(numerator / u128::from(den)).unwrap_or(u64::MAX);
        shrunk.clamp(1, bound)
    };
    (
        u32::try_from(scaled(w, bw)).unwrap_or(fit.width),
        u32::try_from(scaled(h, bh)).unwrap_or(fit.height),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn png_scrubbing_reencodes_pixels_and_enforces_size() {
        use image::ImageEncoder;
        let image = vec![255; 4 * 4 * 4];
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(&image, 4, 4, image::ExtendedColorType::Rgba8)
            .unwrap();
        let (clean, width, height) = clean_png(&bytes).unwrap();
        assert_eq!((width, height), (4, 4));
        assert_ne!(clean, Vec::<u8>::new());
        assert!(clean_png(&vec![0; 16 * 1024 * 1024 + 1]).is_err());
        assert!(clean_png(b"not png").is_err());
    }
    #[test]
    fn clean_png_strips_native_capture_metadata() {
        use image::ImageEncoder;
        let marker = b"private-window-title-path";
        let mut original = Vec::new();
        let mut encoder = image::codecs::png::PngEncoder::new(&mut original);
        encoder.set_exif_metadata(marker.to_vec()).unwrap();
        encoder
            .write_image(&[255; 16], 2, 2, image::ExtendedColorType::Rgba8)
            .unwrap();
        assert!(original.windows(marker.len()).any(|value| value == marker));
        let (clean, _, _) = clean_png(&original).unwrap();
        assert!(!clean.windows(marker.len()).any(|value| value == marker));
    }

    /// Encodes a fixture in-process so no binary is checked in.
    fn encoded_png(width: u32, height: u32) -> Vec<u8> {
        use image::ImageEncoder;
        let pixels = vec![90u8; (width * height * 4) as usize];
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(&pixels, width, height, image::ExtendedColorType::Rgba8)
            .unwrap();
        bytes
    }

    /// A header-only png that promises dimensions it has no data for; the
    /// decoder must judge it by the header before allocating anything.
    fn png_promise(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
        let mut ihdr = b"IHDR".to_vec();
        ihdr.extend_from_slice(&width.to_be_bytes());
        ihdr.extend_from_slice(&height.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        // the length counts the data, not the chunk type.
        bytes.extend_from_slice(&u32::try_from(ihdr.len() - 4).unwrap().to_be_bytes());
        bytes.extend_from_slice(&ihdr);
        bytes.extend_from_slice(&crc32(&ihdr).to_be_bytes());
        // an empty IDAT lets the header reader settle on the dimensions
        // without providing any pixel data.
        bytes.extend_from_slice(&0u32.to_be_bytes());
        bytes.extend_from_slice(b"IDAT");
        bytes.extend_from_slice(&crc32(b"IDAT").to_be_bytes());
        bytes
    }

    /// A header-only jpeg whose SOF frame promises huge dimensions.
    fn jpeg_promise(width: u16, height: u16) -> Vec<u8> {
        let mut bytes = vec![0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08];
        bytes.extend_from_slice(&height.to_be_bytes());
        bytes.extend_from_slice(&width.to_be_bytes());
        // three identified components keep the SOF length honest.
        bytes.extend_from_slice(&[3, 1, 0x22, 0, 2, 0x11, 1, 3, 0x11, 1]);
        // the header reader stops at the start of scan, which must exist.
        bytes.extend_from_slice(&[
            0xFF, 0xDA, 0x00, 0x0C, 3, 1, 0x00, 2, 0x00, 3, 0x00, 0, 63, 0,
        ]);
        bytes
    }

    /// A gif whose logical screen promises a huge canvas while its real
    /// frame is tiny; the decoder must judge the canvas by the header.
    fn gif_promise(width: u16, height: u16) -> Vec<u8> {
        let mut bytes = b"GIF89a".to_vec();
        bytes.extend_from_slice(&width.to_le_bytes());
        bytes.extend_from_slice(&height.to_le_bytes());
        // a two-entry global color table keeps the stream readable.
        bytes.extend_from_slice(&[0x80, 0, 0, 0, 0, 0, 0, 0, 0]);
        // one real 1x1 frame and the trailer; the canvas is what counts.
        bytes.extend_from_slice(&[
            0x2C, 0, 0, 0, 0, 0x01, 0, 0x01, 0, 0x02, 0x02, 0x44, 0x01, 0x00, 0x3B,
        ]);
        bytes
    }

    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc: u32 = 0xFFFF_FFFF;
        for &byte in bytes {
            crc ^= u32::from(byte);
            for _ in 0..8 {
                crc = if crc & 1 != 0 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }

    #[test]
    fn artifact_png_admits_png_jpeg_gif_and_rejects_other_content() {
        use image::ImageEncoder;
        let png = encoded_png(4, 4);
        assert_eq!(artifact_png(&png, None, None).unwrap(), {
            let (clean, width, height) = clean_png(&png).unwrap();
            (clean, width, height)
        });
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .write_image(&[120; 4 * 4 * 3], 4, 4, image::ExtendedColorType::Rgb8)
            .unwrap();
        let (_, jpeg_width, jpeg_height) = artifact_png(&jpeg, None, None).unwrap();
        assert_eq!((jpeg_width, jpeg_height), (4, 4));
        let mut gif = Vec::new();
        let frame = image::RgbaImage::from_fn(4, 4, |_, _| image::Rgba([7, 7, 7, 255]));
        image::codecs::gif::GifEncoder::new(&mut gif)
            .encode_frame(image::Frame::new(frame))
            .unwrap();
        let (_, gif_width, gif_height) = artifact_png(&gif, None, None).unwrap();
        assert_eq!((gif_width, gif_height), (4, 4));
        let mov = [
            0u8, 0, 0, 0x18, b'f', b't', b'y', b'p', b'q', b't', b' ', b' ', 0, 0, 0, 0, b'q',
            b't', b' ', b' ', b'm', b'o', b'o', b'v',
        ];
        assert!(
            artifact_png(&mov, None, None)
                .unwrap_err()
                .to_string()
                .contains("recordings are not viewer input")
        );
        assert!(artifact_png(b"", None, None).is_err());
        assert!(
            artifact_png(&vec![0u8; MAX_IMAGE_BYTES + 1], None, None)
                .unwrap_err()
                .to_string()
                .contains("exceeds 16 MiB")
        );
    }

    #[test]
    fn artifact_png_turns_a_phone_jpeg_upright_before_the_crop() {
        use image::{GenericImageView, ImageEncoder};
        // red on the left half, blue on the right.
        let pixels = image::RgbImage::from_fn(32, 16, |x, _| {
            image::Rgb(if x < 16 { [255, 0, 0] } else { [0, 0, 255] })
        });
        // orientation 6 in a big-endian exif block: turn clockwise to show.
        let exif = b"MM\0\x2a\0\0\0\x08\0\x01\x01\x12\0\x03\0\0\0\x01\0\x06\0\0\0\0\0\0";
        let mut jpeg = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new(&mut jpeg);
        encoder.set_exif_metadata(exif.to_vec()).unwrap();
        encoder
            .write_image(&pixels, 32, 16, image::ExtendedColorType::Rgb8)
            .unwrap();
        let (_, width, height) = artifact_png(&jpeg, None, None).unwrap();
        assert_eq!((width, height), (16, 32));
        // the lower half exists only once the picture stands upright.
        let crop = Crop {
            x: 0,
            y: 16,
            width: 16,
            height: 16,
        };
        let (png, ..) = artifact_png(&jpeg, Some(crop), None).unwrap();
        let [red, _, blue, _] = image::load_from_memory(&png).unwrap().get_pixel(8, 8).0;
        assert!(red < 40 && blue > 215, "red {red}, blue {blue}");
    }

    #[test]
    fn artifact_png_jpeg_reserves_the_decoded_buffer() {
        let pixels = image::RgbImage::new(32, 16);
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode(&pixels, 32, 16, image::ExtendedColorType::Rgb8)
            .unwrap();
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(32 * 16 * 3 - 1);
        assert!(matches!(
            decode_artifact_image(&jpeg, image::ImageFormat::Jpeg, limits),
            Err(image::ImageError::Limits(_))
        ));
    }

    #[test]
    fn artifact_png_rejects_dimensions_and_megapixels_by_header() {
        for (width, height) in [(8193u32, 1u32), (4001, 4000)] {
            let error = artifact_png(&png_promise(width, height), None, None)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains("pixels per dimension"),
                "{width}x{height}: {error}"
            );
        }
    }

    #[test]
    fn artifact_png_rejects_decompression_bombs_before_decoding() {
        for fixture in [
            png_promise(60_000, 60_000),
            jpeg_promise(u16::MAX, u16::MAX),
            gif_promise(u16::MAX, u16::MAX),
        ] {
            let error = artifact_png(&fixture, None, None).unwrap_err().to_string();
            assert!(
                error.contains("pixels per dimension"),
                "expected a header rejection, got: {error}"
            );
        }
    }

    #[test]
    fn artifact_png_strips_metadata_like_clean_png() {
        use image::ImageEncoder;
        let marker = b"private-window-title-path";
        let mut original = Vec::new();
        let mut encoder = image::codecs::png::PngEncoder::new(&mut original);
        encoder.set_exif_metadata(marker.to_vec()).unwrap();
        encoder
            .write_image(&[255; 16], 2, 2, image::ExtendedColorType::Rgba8)
            .unwrap();
        let (artifact, width, height) = artifact_png(&original, None, None).unwrap();
        let (clean, clean_width, clean_height) = clean_png(&original).unwrap();
        assert_eq!((width, height), (clean_width, clean_height));
        assert_eq!(artifact, clean);
        assert!(!artifact.windows(marker.len()).any(|value| value == marker));
    }

    #[test]
    fn artifact_png_crops_source_pixels_and_rejects_out_of_bounds() {
        use image::ImageEncoder;
        let mut image = vec![0u8; 8 * 8 * 4];
        for (index, pixel) in image.chunks_mut(4).enumerate() {
            pixel[0] = u8::try_from(index % 8).unwrap();
        }
        let mut bytes = Vec::new();
        image::codecs::png::PngEncoder::new(&mut bytes)
            .write_image(&image, 8, 8, image::ExtendedColorType::Rgba8)
            .unwrap();
        let crop = Crop {
            x: 2,
            y: 1,
            width: 4,
            height: 3,
        };
        let (clean, width, height) = artifact_png(&bytes, Some(crop), None).unwrap();
        assert_eq!((width, height), (4, 3));
        // the result is a png file: decode both sides before comparing pixels.
        let expected = image::imageops::crop_imm(
            &image::load_from_memory(&bytes).unwrap(),
            crop.x,
            crop.y,
            crop.width,
            crop.height,
        )
        .to_image();
        assert_eq!(
            image::load_from_memory(&clean).unwrap().into_rgba8(),
            expected
        );
        for (x, y, width, height) in [(0, 0, 0, 4), (0, 0, 4, 0), (5, 0, 4, 4), (0, 5, 4, 4)] {
            let crop = Crop {
                x,
                y,
                width,
                height,
            };
            assert!(
                artifact_png(&bytes, Some(crop), None).is_err(),
                "crop {x},{y} {width}x{height} must be rejected"
            );
        }
    }

    #[test]
    fn artifact_png_downsamples_within_the_box_preserving_aspect() {
        use image::ImageEncoder;
        let mut wide = Vec::new();
        image::codecs::png::PngEncoder::new(&mut wide)
            .write_image(&[3u8; 8 * 4 * 4], 8, 4, image::ExtendedColorType::Rgba8)
            .unwrap();
        let fit = |box_width, box_height| {
            artifact_png(
                &wide,
                None,
                Some(FitBox {
                    width: box_width,
                    height: box_height,
                }),
            )
            .unwrap()
        };
        let dims = |result: (Vec<u8>, u32, u32)| (result.1, result.2);
        assert_eq!(dims(fit(4, 4)), (4, 2));
        assert_eq!(dims(fit(2, 2)), (2, 1));
        assert_eq!(
            dims(fit(8, 4)),
            (8, 4),
            "an already-fitting image is unchanged"
        );
        assert_eq!(dims(fit(16, 8)), (8, 4), "never enlarge");
        assert_eq!(dims(fit(1, 1)), (1, 1));
        // crop happens first: the 4x4 crop fits a 4x4 box at full size.
        let cropped = artifact_png(
            &wide,
            Some(Crop {
                x: 0,
                y: 0,
                width: 4,
                height: 4,
            }),
            Some(FitBox {
                width: 4,
                height: 4,
            }),
        )
        .unwrap();
        assert_eq!(dims(cropped), (4, 4));
    }

    #[test]
    fn a_screen_is_encoded_small_and_every_image_keeps_its_pixels() {
        use image::{Rgba, RgbaImage};
        let plain = |image: &RgbaImage| {
            let mut png = Vec::new();
            image
                .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
                .unwrap();
            png
        };
        let mut seed = 0x2545_F491_u32;
        let mut noise = move || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            (seed >> 29) as u8
        };
        // text of 40 glyphs, each 4 by 8 strokes of 2 by 2 pixels.
        let glyphs: Vec<u8> = (0..40 * 32)
            .map(|_| noise().saturating_sub(5) * 100)
            .collect();
        let screen = RgbaImage::from_fn(640, 480, |x, y| {
            let (cell, line) = (x / 8, y / 16);
            let glyph = (cell * 7 + line * line * 3 + cell * line) % 40;
            let ink = glyphs[(glyph * 32 + y % 16 / 2 * 4 + x % 8 / 2) as usize];
            Rgba([ink, ink, ink / 2, 255])
        });
        let mut translucent = screen.clone();
        translucent.put_pixel(9, 9, Rgba([1, 2, 3, 4]));
        let photo = RgbaImage::from_fn(640, 480, |x, y| {
            let mut shade = |n: u32| u8::try_from(n / 5).unwrap() + noise();
            Rgba([shade(x), shade(y), shade(x + y), 255])
        });
        for (image, share) in [(&screen, 4), (&translucent, 4), (&photo, 1)] {
            let source = plain(image);
            let (clean, _, _) = clean_png(&source).unwrap();
            assert_eq!(
                &image::load_from_memory(&clean).unwrap().into_rgba8(),
                image
            );
            assert!(
                clean.len() < source.len() / share,
                "{} of {} bytes",
                clean.len(),
                source.len()
            );
        }
    }

    /// Every color type a source can have, with clear and partly clear
    /// pixels where it has an alpha, reaches a model as its 8-bit colors.
    #[test]
    fn every_color_type_keeps_its_colors_and_its_alpha() {
        use image::{DynamicImage, Rgba, Rgba32FImage, imageops::FilterType};
        let source = |alpha: fn(u32) -> f32| {
            DynamicImage::ImageRgba32F(Rgba32FImage::from_fn(40, 24, |x, y| {
                let shade = |n: u32| f32::from((n * 13 % 40) as u8) / 40.0;
                Rgba([shade(x), shade(y), shade(x + y), alpha(x)])
            }))
        };
        let clear = source(|x| [0.0, 0.4, 1.0][x as usize % 3]);
        let opaque = source(|_| 1.0);
        for (image, has_alpha) in [
            (DynamicImage::ImageLuma8(opaque.to_luma8()), false),
            (DynamicImage::ImageLuma16(opaque.to_luma16()), false),
            (DynamicImage::ImageRgb8(opaque.to_rgb8()), false),
            (DynamicImage::ImageRgb16(opaque.to_rgb16()), false),
            (DynamicImage::ImageRgba16(opaque.to_rgba16()), false),
            (DynamicImage::ImageLumaA8(clear.to_luma_alpha8()), true),
            (DynamicImage::ImageLumaA16(clear.to_luma_alpha16()), true),
            (DynamicImage::ImageRgba8(clear.to_rgba8()), true),
            (DynamicImage::ImageRgba16(clear.to_rgba16()), true),
        ] {
            let kind = image.color();
            let mut png = Vec::new();
            image
                .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
                .unwrap();
            let window = Crop {
                x: 3,
                y: 2,
                width: 30,
                height: 20,
            };
            let fit = FitBox {
                width: 15,
                height: 15,
            };
            let cropped = image.crop_imm(3, 2, 30, 20);
            let small = cropped.resize_exact(15, 10, FilterType::Triangle);
            for (made, expected) in [
                (clean_png(&png), &image),
                (artifact_png(&png, None, None), &image),
                (artifact_png(&png, Some(window), None), &cropped),
                (artifact_png(&png, Some(window), Some(fit)), &small),
            ] {
                let (made, width, height) = made.unwrap();
                let made = image::load_from_memory(&made).unwrap();
                assert_eq!((width, height), (expected.width(), expected.height()));
                assert_eq!(made.to_rgba8(), expected.to_rgba8(), "{kind:?}");
                assert_eq!(made.color().has_alpha(), has_alpha, "{kind:?}");
            }
        }
    }

    #[test]
    fn artifact_png_uses_the_first_frame_of_an_animated_gif() {
        let first = image::RgbaImage::from_fn(4, 4, |_, _| image::Rgba([10, 20, 30, 255]));
        let second = image::RgbaImage::from_fn(4, 4, |_, _| image::Rgba([200, 200, 200, 255]));
        let mut gif = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut gif);
            encoder.encode_frame(image::Frame::new(first)).unwrap();
            encoder.encode_frame(image::Frame::new(second)).unwrap();
        }
        let (png, width, height) = artifact_png(&gif, None, None).unwrap();
        assert_eq!((width, height), (4, 4));
        let decoded = image::load_from_memory(&png).unwrap().into_rgba8();
        assert_eq!(decoded.get_pixel(0, 0), &image::Rgba([10, 20, 30, 255]));
    }

    #[test]
    fn artifact_png_rejects_reencoded_output_over_16_mib() {
        use image::ImageEncoder;
        // noise defeats compression: a modest jpeg re-encodes to far more
        // png bytes than it arrived with.
        let mut xor: u32 = 0x2545_F491;
        let mut noise = Vec::with_capacity(2600 * 2600 * 3);
        for _ in 0..2600 * 2600 * 3 {
            xor ^= xor << 13;
            xor ^= xor >> 17;
            xor ^= xor << 5;
            noise.push((xor >> 24) as u8);
        }
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85)
            .write_image(&noise, 2600, 2600, image::ExtendedColorType::Rgb8)
            .unwrap();
        assert!(
            jpeg.len() <= MAX_IMAGE_BYTES,
            "fixture must pass the input cap: {} bytes",
            jpeg.len()
        );
        let error = artifact_png(&jpeg, None, None).unwrap_err().to_string();
        assert!(error.contains("exceeds 16 MiB"), "{error}");
    }
}

fn private_tempdir() -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir()
}
#[cfg(all(test, unix))]
mod scratch_permissions_test {
    #[test]
    fn native_artifacts_have_private_parent_directory() {
        use std::os::unix::fs::PermissionsExt;
        let directory = super::private_tempdir().unwrap();
        assert_eq!(
            std::fs::metadata(directory.path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }
}
