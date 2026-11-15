//! Pixels for the viewer's pictures: decoding of screenshots and other
//! images, rasterizing of static SVG, and of Mermaid diagrams in tiles.
//!
//! Everything here is plain, synchronous CPU work that a worker thread
//! runs; nothing here knows about windows, GPUs, or the drawing stack.
//! The application hands the results to `ev_draw::image::ImageStore` as
//! `Pixels::from_straight` or `from_premultiplied`, from
//! a loader that runs on the store's workers. Keeping this apart keeps the
//! image codecs and the SVG rasterizer out of `ev-draw`.
//!
//! - [`decode`]: PNG, JPEG, GIF (first frame) and WebP, with the size
//!   known from the header before the pixels, the product's byte and pixel
//!   limits and messages, EXIF orientation, and downscaling at decode time.
//! - [`svg`]: a static SVG, validated by `ev-visuals` (no scripts, no
//!   external references, bounded size), rasterized at the device scale.
//! - [`diagram`]: a Mermaid diagram laid out with the viewer's fonts and
//!   rasterized one tile at a time, in light or dark colors.

// pixel sides, tile counts and glyph advances are far below 2^24, where f32
// stops counting exactly; test fixtures read pixels back in fours
#![allow(clippy::cast_precision_loss)]
#![cfg_attr(test, allow(clippy::chunks_exact_to_as_chunks))]

pub mod decode;
pub mod diagram;
mod fonts;
pub mod prepare;
pub mod svg;

/// Pixels, rows packed: what a worker made. Decoders give straight alpha
/// and the SVG rasterizer premultiplied alpha; `premultiplied` says which,
/// so the application picks `Pixels::from_straight` or
/// `Pixels::from_premultiplied` and no pixel is converted twice.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Raster {
    pub width: u32,
    pub height: u32,
    /// RGBA, 8 bits per channel, sRGB values.
    pub rgba: Vec<u8>,
    /// Whether the color channels are already multiplied by alpha.
    pub premultiplied: bool,
}

impl Raster {
    /// Bytes of pixels.
    pub fn bytes(&self) -> usize {
        self.rgba.len()
    }
}

/// An sRGB color with straight alpha.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
}
