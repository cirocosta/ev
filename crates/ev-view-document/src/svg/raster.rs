//! Worker-only rasterization of prepared SVG trees.

use ev_gui::RenderImage;
pub(super) use ev_visuals::MAX_SOURCE;
use ev_visuals::{Prepared, prepare};
use image::{Frame, RgbaImage};
use resvg::tiny_skia;
use std::sync::Arc;
type Result<T> = std::result::Result<T, String>;

/// A straight-alpha BGRA texture, its intrinsic logical size, and retained bytes.
/// Raster dimensions never exceed 1600 per side or two million pixels.
pub(super) struct Raster {
    pub image: Arc<RenderImage>,
    pub width: f32,
    pub height: f32,
    pub byte_cost: usize,
}

/// Rasterize on a background worker, never on the UI owner. The logical size
/// keeps the SVG's aspect ratio, and the texture targets it at 2x.
/// Unsupported constructs return a reason suitable for a plain-source fallback.
pub(super) fn rasterize(source: &str) -> Result<Raster> {
    let ((width, height), mut pixmap) = render(source)?;
    straight_bgra(pixmap.data_mut());
    let byte_cost = pixmap.data().len();
    let rgba = RgbaImage::from_raw(pixmap.width(), pixmap.height(), pixmap.take())
        .ok_or("SVG pixel buffer is invalid")?;
    Ok(Raster {
        image: Arc::new(RenderImage::new([Frame::new(rgba)])),
        width,
        height,
        byte_cost,
    })
}

fn render(source: &str) -> Result<((f32, f32), tiny_skia::Pixmap)> {
    let Prepared {
        tree,
        logical,
        width,
        height,
        scale,
    } = prepare(source)?;
    let mut pixmap = tiny_skia::Pixmap::new(width, height).ok_or("SVG raster allocation failed")?;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );
    Ok((logical, pixmap))
}

// rounding the 16-bit factor up preserves floor(channel * 255 / alpha)
// for every 8-bit pair, without per-channel division. zero stays zero.
#[allow(clippy::cast_possible_truncation)] // the index is below 256
const CHANNEL_FACTORS: [u32; 256] = {
    let mut factors = [0; 256];
    let mut alpha = 1;
    while alpha < 256 {
        factors[alpha] = (255_u32 << 16).div_ceil(alpha as u32);
        alpha += 1;
    }
    factors
};

/// tiny-skia's premultiplied RGBA, in place, as the straight-alpha BGRA
/// that ev-gui's images take.
#[allow(clippy::cast_possible_truncation)]
pub(crate) fn straight_bgra(bytes: &mut [u8]) {
    for pixel in bytes.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
        // opaque and empty pixels need only a channel swap or clear.
        match pixel[3] {
            255 => continue,
            0 => {
                pixel.fill(0);
                continue;
            }
            _ => {}
        }
        let factor = CHANNEL_FACTORS[usize::from(pixel[3])];
        for channel in &mut pixel[..3] {
            *channel = ((u32::from(*channel) * factor) >> 16).min(255) as u8;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svg(body: &str) -> String {
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="50">{body}</svg>"#)
    }

    #[test]
    fn conversion_preserves_every_channel_and_alpha_pair() {
        let mut pixels = Vec::new();
        for alpha in 0..=u8::MAX {
            for channel in 0..=u8::MAX {
                pixels.extend_from_slice(&[channel, u8::MAX - channel, channel ^ alpha, alpha]);
            }
        }
        let mut expected = pixels.clone();
        for pixel in expected.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
            let alpha = u32::from(pixel[3]);
            for channel in &mut pixel[..3] {
                *channel = u8::try_from(
                    (u32::from(*channel) * 255)
                        .checked_div(alpha)
                        .unwrap_or(0)
                        .min(255),
                )
                .unwrap();
            }
        }
        straight_bgra(&mut pixels);
        assert_eq!(pixels, expected);
    }

    #[test]
    fn shape_pixels_and_straight_alpha() {
        let (_, mut pixels) = render(&svg(
            r#"<rect width="50" height="50" fill="red" opacity="0.5"/>"#,
        ))
        .unwrap();
        assert_eq!((pixels.width(), pixels.height()), (200, 100));
        straight_bgra(pixels.data_mut());
        assert_eq!(&pixels.data()[0..4], &[0, 0, 255, 128]);
        assert_eq!(&pixels.data()[796..800], &[0, 0, 0, 0]);
        let result = rasterize(&svg("")).unwrap();
        assert_eq!(
            (result.width, result.height, result.byte_cost),
            (100., 50., 80000)
        );
    }

    #[test]
    fn bundled_text_has_colored_coverage() {
        let (_, pixels) = render(&svg(r##"<text x="2" y="30" font-family="sans-serif" font-size="24" fill="#00ff00">Hello</text>"##)).unwrap();
        assert!(
            pixels
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[1] > 0 && p[3] > 0)
                .count()
                > 100
        );
        assert!(
            pixels
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[0] == 0 && p[2] == 0)
        );
    }

    #[test]
    fn local_gradients_and_clips_are_supported() {
        let source = svg(
            r#"<defs><linearGradient id="a"><stop offset="0" stop-color="red"/><stop offset="1" stop-color="blue"/></linearGradient><clipPath id="c"><rect width="25" height="50"/></clipPath></defs><rect width="100" height="50" fill="url(#a)" clip-path="url(#c)"/>"#,
        );
        let (_, pixels) = render(&source).unwrap();
        assert!(pixels.data()[3] > 0);
        assert_eq!(pixels.data()[796 + 3], 0);
    }
}
