//! Decoding the images the viewer shows: screenshots attached to messages
//! and tool results, and images in Markdown. PNG, JPEG, GIF (the first
//! frame) and WebP are the product's formats; the crate's codecs are built
//! for no others.
//!
//! Order of work, so a row can reserve its space early and a worker never
//! allocates for a file it will refuse:
//!
//! 1. the byte limit (8 MiB) on the encoded bytes;
//! 2. the format, from the magic bytes;
//! 3. the header: the dimensions, and for a JPEG the EXIF orientation, so
//!    the size a reader sees (after a turn of 90 degrees) is known;
//! 4. the pixel limit (16 million pixels), still before any pixels exist;
//! 5. `on_size`, with the size the picture will have after downscaling;
//! 6. the decode, then orientation, then the downscale.
//!
//! Downscaling happens here, on the worker, so a screenshot of 8,000
//! pixels does not hold 256 MiB: pictures larger than their [`Target`]
//! shrink to it with a triangle filter. A picture is never enlarged.
//! Embedded color profiles are not applied: pixels stay sRGB values.

use std::io::Cursor;

use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader};

use crate::Raster;

/// The longest side the viewer shows or keeps of a picture, in pixels.
pub const MAX_SIDE: u32 = 2048;
/// The height of a thumbnail in a message, in pixels at twice the
/// resolution (80 points tall).
pub const THUMB_HEIGHT: u32 = 160;
/// The widest a thumbnail shows, in pixels at twice the resolution (240
/// points); a wider picture is cropped to its middle.
pub const THUMB_WIDTH: u32 = 480;

/// What the product refuses.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Encoded bytes: 8 MiB.
    pub max_bytes: usize,
    /// Pixels before downscaling: 16 million.
    pub max_pixels: u64,
    /// Bytes the decoder may allocate.
    pub max_alloc: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 8 << 20,
            max_pixels: 16_000_000,
            max_alloc: 160 << 20,
        }
    }
}

/// What a decoded picture shrinks to.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// The whole picture, with no side longer than `max_side`.
    Fit { max_side: u32 },
    /// Exactly `width` by `height`, cropping the picture's middle: the
    /// thumbnails in a message.
    Cover { width: u32, height: u32 },
}

impl Default for Target {
    fn default() -> Self {
        Self::Fit { max_side: MAX_SIDE }
    }
}

/// What the header says.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Probe {
    /// The size a reader sees: after EXIF orientation, before downscaling.
    pub width: u32,
    pub height: u32,
    pub format: ImageFormat,
}

/// The message for a file that is not a picture the viewer can show.
pub const NOT_AN_IMAGE: &str = "This is not an image";

fn reader<'a>(
    bytes: &'a [u8],
    format: ImageFormat,
    limits: &Limits,
) -> ImageReader<Cursor<&'a [u8]>> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    reader.limits(codec_limits(limits));
    reader
}

fn codec_limits(limits: &Limits) -> image::Limits {
    let mut codec = image::Limits::default();
    codec.max_alloc = Some(limits.max_alloc);
    codec
}

fn supported(format: ImageFormat) -> bool {
    matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Gif | ImageFormat::WebP
    )
}

/// The format of `bytes`, after the byte limit.
fn format_of(bytes: &[u8], limits: &Limits) -> Result<ImageFormat, String> {
    if bytes.len() > limits.max_bytes {
        return Err(format!("Image exceeds {} MiB", limits.max_bytes >> 20));
    }
    let format = image::guess_format(bytes).map_err(|_| NOT_AN_IMAGE.to_string())?;
    if !supported(format) {
        return Err("Only PNG, JPEG, GIF and WebP images are supported".to_string());
    }
    Ok(format)
}

fn unreadable(error: &impl std::fmt::Display) -> String {
    format!("Could not read the image: {error}")
}

/// Reads the header: no pixel is decoded and nothing is allocated for
/// them.
pub fn probe(bytes: &[u8], limits: &Limits) -> Result<Probe, String> {
    let format = format_of(bytes, limits)?;
    let mut decoder = reader(bytes, format, limits)
        .into_decoder()
        .map_err(|e| unreadable(&e))?;
    probed(&mut decoder, format, limits)
}

fn probed(
    decoder: &mut impl ImageDecoder,
    format: ImageFormat,
    limits: &Limits,
) -> Result<Probe, String> {
    let (mut width, mut height) = decoder.dimensions();
    if width == 0 || height == 0 {
        return Err(unreadable(&"it has no pixels"));
    }
    if u64::from(width) * u64::from(height) > limits.max_pixels {
        return Err(format!(
            "Image exceeds {} million pixels",
            limits.max_pixels / 1_000_000
        ));
    }
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    if matches!(
        orientation,
        image::metadata::Orientation::Rotate90
            | image::metadata::Orientation::Rotate270
            | image::metadata::Orientation::Rotate90FlipH
            | image::metadata::Orientation::Rotate270FlipH
    ) {
        std::mem::swap(&mut width, &mut height);
    }
    Ok(Probe {
        width,
        height,
        format,
    })
}

/// The size a picture of `width` by `height` has once shrunk to `target`.
pub fn target_size(width: u32, height: u32, target: Target) -> (u32, u32) {
    match target {
        Target::Cover {
            width: w,
            height: h,
        } => (w.max(1), h.max(1)),
        Target::Fit { max_side } => {
            let longest = width.max(height);
            if longest <= max_side.max(1) {
                return (width, height);
            }
            let scale = f64::from(max_side.max(1)) / f64::from(longest);
            let shrunk = |side: u32| -> u32 {
                // rounded, and at least one pixel
                #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
                let v = (f64::from(side) * scale).round() as u32;
                v.max(1)
            };
            (shrunk(width), shrunk(height))
        }
    }
}

/// Decodes `bytes` into a picture no larger than `target`.
///
/// `on_size` is called once, after the header is read and before the
/// pixels are decoded, with the size of the result, so the caller can
/// reserve the picture's space while the decode runs. A cover target's
/// size is known without any header.
pub fn decode(
    bytes: &[u8],
    limits: &Limits,
    target: Target,
    on_size: impl FnOnce(u32, u32),
) -> Result<Raster, String> {
    decode_with_bounds(bytes, limits, target, |_, (w, h)| on_size(w, h))
}

/// Like [`decode`], but reports both the oriented source bounds and the
/// output texture size from the same header read.
pub fn decode_with_bounds(
    bytes: &[u8],
    limits: &Limits,
    target: Target,
    on_size: impl FnOnce(Probe, (u32, u32)),
) -> Result<Raster, String> {
    let format = format_of(bytes, limits)?;
    let decoder = reader(bytes, format, limits)
        .into_decoder()
        .map_err(|e| unreadable(&e))?;
    decode_from(decoder, format, limits, target, on_size, |_| false)
        .map(|(decoded, _)| decoded.raster)
}

/// Makes an overview and, when admitted by the oriented header, also keeps
/// its unscaled pixels. Both come from one decode.
pub fn decode_with_detail(
    bytes: &[u8],
    limits: &Limits,
    on_size: impl FnOnce(Probe, (u32, u32)),
    admit: impl FnOnce(Probe) -> bool,
) -> Result<(Raster, Option<Raster>), String> {
    decode_with_detail_display(bytes, limits, on_size, admit)
        .map(|(overview, original)| (overview.raster, original.map(|decoded| decoded.raster)))
}

/// A straight raster with opacity proven by the decoder's final color type.
/// The flag is conservative: an alpha-bearing image may still be opaque.
pub struct DecodedRaster {
    raster: Raster,
    opaque: bool,
}

impl DecodedRaster {
    /// Consume the straight raster and the proof that every alpha byte is 255.
    pub fn into_parts(self) -> (Raster, bool) {
        (self.raster, self.opaque)
    }
}

/// Like [`decode_with_detail`], retaining the decoder's opacity proof for display.
pub fn decode_with_detail_display(
    bytes: &[u8],
    limits: &Limits,
    on_size: impl FnOnce(Probe, (u32, u32)),
    admit: impl FnOnce(Probe) -> bool,
) -> Result<(DecodedRaster, Option<DecodedRaster>), String> {
    let format = format_of(bytes, limits)?;
    let decoder = reader(bytes, format, limits)
        .into_decoder()
        .map_err(|e| unreadable(&e))?;
    decode_from(decoder, format, limits, Target::default(), on_size, admit)
}

/// Decodes a still PNG or JPEG for an edit that will replace the source.
pub fn decode_still(
    bytes: &[u8],
    limits: &Limits,
    target: Target,
    on_size: impl FnOnce(u32, u32),
) -> Result<Raster, String> {
    let on_size = |_, (w, h)| on_size(w, h);
    let format = format_of(bytes, limits)?;
    match format {
        ImageFormat::Png => {
            let decoder = image::codecs::png::PngDecoder::with_limits(
                Cursor::new(bytes),
                codec_limits(limits),
            )
            .map_err(|e| unreadable(&e))?;
            if decoder.is_apng().map_err(|e| unreadable(&e))? {
                return Err("Animated images can’t be replaced".into());
            }
            decode_from(decoder, format, limits, target, on_size, |_| false)
        }
        ImageFormat::Jpeg => {
            let decoder = reader(bytes, format, limits)
                .into_decoder()
                .map_err(|e| unreadable(&e))?;
            decode_from(decoder, format, limits, target, on_size, |_| false)
        }
        _ => Err("Only still PNG and JPEG images can be replaced".into()),
    }
    .map(|(decoded, _)| decoded.raster)
}

fn decode_from(
    mut decoder: impl ImageDecoder,
    format: ImageFormat,
    limits: &Limits,
    target: Target,
    on_size: impl FnOnce(Probe, (u32, u32)),
    admit: impl FnOnce(Probe) -> bool,
) -> Result<(DecodedRaster, Option<DecodedRaster>), String> {
    let probe = probed(&mut decoder, format, limits)?;
    let orientation = decoder
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    let (tw, th) = target_size(probe.width, probe.height, target);
    let keep = (probe.width, probe.height) != (tw, th) && admit(probe);
    on_size(probe, (tw, th));
    let mut picture = DynamicImage::from_decoder(decoder).map_err(|e| unreadable(&e))?;
    picture.apply_orientation(orientation);
    let overview = match target {
        Target::Cover { .. } => picture.resize_to_fill(tw, th, FilterType::Triangle),
        Target::Fit { .. } if (picture.width(), picture.height()) != (tw, th) => {
            picture.resize_exact(tw, th, FilterType::Triangle)
        }
        Target::Fit { .. } => return Ok((raster(picture), None)),
    };
    Ok((raster(overview), keep.then(|| raster(picture))))
}

fn raster(picture: DynamicImage) -> DecodedRaster {
    // Check the final color type after orientation and resizing. Converting
    // a color without an alpha channel fills alpha with 255.
    let opaque = !picture.color().has_alpha();
    let rgba = picture.into_rgba8();
    DecodedRaster {
        raster: Raster {
            width: rgba.width(),
            height: rgba.height(),
            rgba: rgba.into_raw(),
            premultiplied: false,
        },
        opaque,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};

    /// A picture whose four quadrants differ, so orientation and crops
    /// show: red, green / blue, white.
    pub(crate) fn quadrants(width: u32, height: u32) -> RgbaImage {
        RgbaImage::from_fn(width, height, |x, y| {
            match (x < width / 2, y < height / 2) {
                (true, true) => Rgba([255, 0, 0, 255]),
                (false, true) => Rgba([0, 255, 0, 255]),
                (true, false) => Rgba([0, 0, 255, 255]),
                (false, false) => Rgba([255, 255, 255, 255]),
            }
        })
    }

    pub(crate) fn encode(image: &RgbaImage, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        match format {
            // the JPEG encoder takes no alpha
            ImageFormat::Jpeg => {
                DynamicImage::ImageRgb8(DynamicImage::ImageRgba8(image.clone()).to_rgb8())
                    .write_to(&mut out, format)
            }
            _ => DynamicImage::ImageRgba8(image.clone()).write_to(&mut out, format),
        }
        .expect("encodes");
        out.into_inner()
    }

    fn near(a: [u8; 4], b: [u8; 4], tolerance: u8) -> bool {
        a.iter().zip(&b).all(|(x, y)| x.abs_diff(*y) <= tolerance)
    }

    fn pixel(raster: &Raster, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * raster.width + x) * 4) as usize;
        raster.rgba[at..at + 4].try_into().unwrap()
    }

    #[test]
    fn png_gif_and_webp_decode_exactly_and_jpeg_closely() {
        let source = quadrants(32, 16);
        for format in [ImageFormat::Png, ImageFormat::Gif, ImageFormat::WebP] {
            let bytes = encode(&source, format);
            let raster = decode(&bytes, &Limits::default(), Target::default(), |_, _| {})
                .unwrap_or_else(|e| panic!("{format:?}: {e}"));
            assert_eq!((raster.width, raster.height), (32, 16), "{format:?}");
            assert_eq!(pixel(&raster, 4, 4), [255, 0, 0, 255], "{format:?}");
            assert_eq!(pixel(&raster, 28, 12), [255, 255, 255, 255], "{format:?}");
        }
        let jpeg = encode(&source, ImageFormat::Jpeg);
        let raster = decode(&jpeg, &Limits::default(), Target::default(), |_, _| {}).unwrap();
        assert!(near(pixel(&raster, 4, 4), [255, 0, 0, 255], 40));
        assert!(near(pixel(&raster, 28, 4), [0, 255, 0, 255], 40));
    }

    #[test]
    fn the_size_is_known_before_the_pixels_and_probe_reads_only_the_header() {
        let bytes = encode(&quadrants(300, 100), ImageFormat::Png);
        let probe = probe(&bytes, &Limits::default()).unwrap();
        assert_eq!(
            (probe.width, probe.height, probe.format),
            (300, 100, ImageFormat::Png)
        );
        // a header with no pixels behind it still probes
        let idat = bytes.windows(4).position(|w| w == b"IDAT").unwrap();
        let truncated = &bytes[..idat + 8];
        assert_eq!(
            super::probe(truncated, &Limits::default()).unwrap().width,
            300
        );
        assert!(decode(truncated, &Limits::default(), Target::default(), |_, _| {}).is_err());
        let mut told = None;
        let raster = decode(&bytes, &Limits::default(), Target::default(), |w, h| {
            told = Some((w, h));
        })
        .unwrap();
        assert_eq!(told, Some((raster.width, raster.height)));
    }

    #[test]
    fn large_pictures_shrink_at_decode_time_and_small_ones_do_not_grow() {
        let bytes = encode(&quadrants(3000, 1500), ImageFormat::Png);
        let mut told = None;
        let raster = decode(&bytes, &Limits::default(), Target::default(), |w, h| {
            told = Some((w, h));
        })
        .unwrap();
        assert_eq!((raster.width, raster.height), (2048, 1024));
        assert_eq!(told, Some((2048, 1024)), "on_size names the final size");
        assert_eq!(raster.bytes(), 2048 * 1024 * 4);
        assert_eq!(pixel(&raster, 100, 100), [255, 0, 0, 255]);
        let small = encode(&quadrants(10, 10), ImageFormat::Png);
        let raster = decode(
            &small,
            &Limits::default(),
            Target::Fit { max_side: 2048 },
            |_, _| {},
        )
        .unwrap();
        assert_eq!((raster.width, raster.height), (10, 10));
        // a tighter target, as for a smaller window
        let raster = decode(
            &bytes,
            &Limits::default(),
            Target::Fit { max_side: 600 },
            |_, _| {},
        )
        .unwrap();
        assert_eq!((raster.width, raster.height), (600, 300));
    }

    #[test]
    fn a_thumbnail_covers_its_box_with_the_middle_of_the_picture() {
        let bytes = encode(&quadrants(400, 100), ImageFormat::Png);
        let target = Target::Cover {
            width: 160,
            height: 160,
        };
        let mut told = None;
        let raster = decode(&bytes, &Limits::default(), target, |w, h| {
            told = Some((w, h));
        })
        .unwrap();
        assert_eq!((raster.width, raster.height), (160, 160));
        assert_eq!(told, Some((160, 160)));
        // the middle 100x100 of a 400x100 picture: the red/green seam is vertical at the center
        assert_eq!(pixel(&raster, 10, 10), [255, 0, 0, 255]);
        assert_eq!(pixel(&raster, 150, 10), [0, 255, 0, 255]);
    }

    #[test]
    fn decoded_bounds_keep_the_oriented_source_separate_from_the_texture() {
        let jpeg = with_orientation(&encode(&quadrants(64, 32), ImageFormat::Jpeg), 6);
        let raster = decode_with_bounds(
            &jpeg,
            &Limits::default(),
            Target::Fit { max_side: 24 },
            |source, output| {
                assert_eq!((source.width, source.height), (32, 64));
                assert_eq!(output, (12, 24));
            },
        )
        .unwrap();
        assert_eq!((raster.width, raster.height), (12, 24));
    }

    #[test]
    fn preview_detail_keeps_rotated_pixels_before_overview_downscale() {
        let jpeg = with_orientation(&encode(&quadrants(3000, 64), ImageFormat::Jpeg), 6);
        let (overview, original) = decode_with_detail(
            &jpeg,
            &Limits::default(),
            |source, output| {
                assert_eq!((source.width, source.height), (64, 3000));
                assert_eq!(output, (44, 2048));
            },
            |_| true,
        )
        .unwrap();
        assert_eq!((overview.width, overview.height), (44, 2048));
        let original = original.unwrap();
        assert_eq!((original.width, original.height), (64, 3000));
        assert!(near(pixel(&original, 4, 100), [0, 0, 255, 255], 40));
        assert!(near(pixel(&original, 60, 100), [255, 0, 0, 255], 40));

        // Both the rotated source and its downscaled result carry the proof.
        // Declining the original changes neither the overview nor its bounds.
        for keep in [false, true] {
            let (display, detail) = decode_with_detail_display(
                &jpeg,
                &Limits::default(),
                |source, output| {
                    assert_eq!((source.width, source.height), (64, 3000));
                    assert_eq!(output, (44, 2048));
                },
                |source| {
                    assert_eq!((source.width, source.height), (64, 3000));
                    keep
                },
            )
            .unwrap();
            assert_eq!(display.into_parts(), (overview.clone(), true));
            assert_eq!(
                detail.map(DecodedRaster::into_parts),
                keep.then(|| (original.clone(), true))
            );
        }
    }

    #[test]
    fn display_opacity_is_proven_by_final_color_type_not_file_format() {
        use image::{GrayImage, ImageBuffer, Luma, LumaA, Rgb, RgbImage};

        let (w, h) = (2050, 4);
        let fixtures = [
            (
                DynamicImage::ImageRgb8(RgbImage::from_pixel(w, h, Rgb([231, 111, 19]))),
                true,
                [231, 111, 19, 255],
            ),
            (
                DynamicImage::ImageLuma8(GrayImage::from_pixel(w, h, Luma([73]))),
                true,
                [73, 73, 73, 255],
            ),
            (
                DynamicImage::ImageRgba8(RgbaImage::from_pixel(w, h, Rgba([231, 111, 19, 255]))),
                false,
                [231, 111, 19, 255],
            ),
            (
                DynamicImage::ImageRgba8(RgbaImage::from_pixel(w, h, Rgba([231, 111, 19, 128]))),
                false,
                [231, 111, 19, 128],
            ),
            (
                DynamicImage::ImageRgb16(ImageBuffer::from_pixel(w, h, Rgb([65535, 32768, 0]))),
                true,
                [255, 128, 0, 255],
            ),
            (
                DynamicImage::ImageRgba16(ImageBuffer::from_pixel(
                    w,
                    h,
                    Rgba([65535, 32768, 0, 32768]),
                )),
                false,
                [255, 128, 0, 128],
            ),
            (
                DynamicImage::ImageLumaA8(ImageBuffer::from_pixel(w, h, LumaA([73, 128]))),
                false,
                [73, 73, 73, 128],
            ),
            (
                DynamicImage::ImageLumaA16(ImageBuffer::from_pixel(w, h, LumaA([32768, 65535]))),
                false,
                [128, 128, 128, 255],
            ),
        ];
        for (image, opaque, expected) in fixtures {
            let mut bytes = Cursor::new(Vec::new());
            image.write_to(&mut bytes, ImageFormat::Png).unwrap();
            let bytes = bytes.into_inner();
            let (overview, original) =
                decode_with_detail(&bytes, &Limits::default(), |_, _| {}, |_| true).unwrap();
            let (display, detail) =
                decode_with_detail_display(&bytes, &Limits::default(), |_, _| {}, |_| true)
                    .unwrap();
            for (old, new) in [
                (overview.clone(), display),
                (original.unwrap(), detail.unwrap()),
            ] {
                let (raster, proven) = new.into_parts();
                assert_eq!(raster, old);
                assert!(!raster.premultiplied);
                assert_eq!(proven, opaque);
                assert!(
                    raster
                        .rgba
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .all(|px| *px == expected)
                );
            }
            // The still image path used by canvas export stays straight.
            let canvas =
                decode_still(&bytes, &Limits::default(), Target::default(), |_, _| {}).unwrap();
            assert_eq!(canvas, overview);
        }
    }

    #[test]
    fn png_transparency_chunk_is_not_mistaken_for_opaque_rgb() {
        // Two truecolor RGB pixels (red, blue); a tRNS chunk makes red transparent.
        #[rustfmt::skip]
        let png = [
            137,80,78,71,13,10,26,10,0,0,0,13,73,72,68,82,0,0,0,2,0,0,0,1,8,2,0,0,0,123,64,232,221,
            0,0,0,6,116,82,78,83,0,255,0,0,0,0,164,194,192,29,0,0,0,13,73,68,65,84,120,156,99,248,
            207,0,4,255,1,7,0,1,255,226,35,158,89,0,0,0,0,73,69,78,68,174,66,96,130,
        ];
        let (decoded, original) =
            decode_with_detail_display(&png, &Limits::default(), |_, _| {}, |_| true).unwrap();
        let (raster, opaque) = decoded.into_parts();
        assert!(!opaque);
        assert!(original.is_none());
        assert!(!raster.premultiplied);
        assert_eq!(raster.rgba, [255, 0, 0, 0, 0, 0, 255, 255]);
    }

    /// A TIFF-in-EXIF block holding only an orientation, spliced after the
    /// JPEG's start marker.
    fn with_orientation(jpeg: &[u8], orientation: u16) -> Vec<u8> {
        let mut tiff = b"MM\0\x2a\0\0\0\x08".to_vec();
        tiff.extend([0, 1]); // one entry
        tiff.extend([0x01, 0x12, 0, 3, 0, 0, 0, 1]); // orientation, short, count 1
        tiff.extend(orientation.to_be_bytes());
        tiff.extend([0, 0, 0, 0, 0, 0]); // pad value and next-IFD offset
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

    #[test]
    fn exif_orientation_turns_a_jpeg() {
        let jpeg = encode(&quadrants(64, 32), ImageFormat::Jpeg);
        // orientation 6: rotate 90 degrees clockwise to display
        let turned = with_orientation(&jpeg, 6);
        let probe = probe(&turned, &Limits::default()).unwrap();
        assert_eq!(
            (probe.width, probe.height),
            (32, 64),
            "the size a reader sees"
        );
        let raster = decode(&turned, &Limits::default(), Target::default(), |_, _| {}).unwrap();
        assert_eq!((raster.width, raster.height), (32, 64));
        // the top-left red quadrant moves to the top-right after a clockwise turn
        assert!(
            near(pixel(&raster, 28, 4), [255, 0, 0, 255], 40),
            "{:?}",
            pixel(&raster, 28, 4)
        );
        assert!(
            near(pixel(&raster, 4, 4), [0, 0, 255, 255], 40),
            "{:?}",
            pixel(&raster, 4, 4)
        );
        // a JPEG without the tag is left alone
        let plain = decode(&jpeg, &Limits::default(), Target::default(), |_, _| {}).unwrap();
        assert_eq!((plain.width, plain.height), (64, 32));
    }

    #[test]
    fn the_product_refuses_with_its_messages() {
        let limits = Limits::default();
        let run = |bytes: &[u8]| decode(bytes, &limits, Target::default(), |_, _| {}).unwrap_err();
        // not an image
        assert_eq!(run(b"just some text, not a picture"), NOT_AN_IMAGE);
        assert_eq!(run(b""), NOT_AN_IMAGE);
        // a corrupt file: a real header over damaged data
        let mut png = encode(&quadrants(64, 64), ImageFormat::Png);
        let at = png.len() / 2;
        png[at..at + 40].fill(0xA5);
        let error = run(&png);
        assert!(error.starts_with("Could not read the image: "), "{error}");
        // a format the product does not show (BMP magic)
        let mut bmp = b"BM".to_vec();
        bmp.extend([0; 60]);
        assert_eq!(
            run(&bmp),
            "Only PNG, JPEG, GIF and WebP images are supported"
        );
        // over the byte limit, without looking at the bytes
        let big = vec![0x89; (8 << 20) + 1];
        assert_eq!(run(&big), "Image exceeds 8 MiB");
        // over the pixel limit: a valid 5000x4000 header
        let tall = encode(&RgbaImage::new(5000, 4000), ImageFormat::Png);
        assert!(tall.len() < 8 << 20);
        assert_eq!(run(&tall), "Image exceeds 16 million pixels");
        // the limits are settable
        let small = Limits {
            max_bytes: 100,
            ..Limits::default()
        };
        let png = encode(&quadrants(64, 64), ImageFormat::Png);
        assert!(png.len() > 100);
        assert_eq!(
            decode(&png, &small, Target::default(), |_, _| {}).unwrap_err(),
            "Image exceeds 0 MiB"
        );
    }

    #[test]
    fn target_sizes() {
        assert_eq!(
            target_size(4096, 2048, Target::Fit { max_side: 2048 }),
            (2048, 1024)
        );
        assert_eq!(
            target_size(100, 100, Target::Fit { max_side: 2048 }),
            (100, 100)
        );
        assert_eq!(
            target_size(8000, 1, Target::Fit { max_side: 2048 }),
            (2048, 1)
        );
        assert_eq!(
            target_size(
                1,
                1,
                Target::Cover {
                    width: 160,
                    height: 80
                }
            ),
            (160, 80)
        );
    }
}
