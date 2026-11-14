//! Text, in two steps. Shaping turns text and style runs into positioned
//! glyphs and does not depend on width, so its result ([`Shaped`]) is cached
//! with a row. Line breaking ([`Shaped::wrap`]) fits those glyphs to a width
//! and is cheap, so a resize only breaks lines again.
//!
//! A [`Shaper`] is the text backend: CoreText implements it on macOS, and
//! [`FixedShaper`] is the deterministic headless one. [`ShapeCache`] keeps
//! the result of shaping, so identical text is never shaped twice, and
//! [`Lines::align`] places wrapped lines in a width (start, center, end).
//!
//! Glyphs and characters need not pair one to one. A glyph's `cluster` is
//! the byte offset of the text it draws; a ligature covers several
//! characters, and several glyphs may share a cluster or follow a base as
//! marks with clusters of their own. Layout treats such glyphs as one
//! unit: a line never breaks inside it, a caret never sits inside it, and
//! a caret inside a ligature is placed in proportion among the grapheme
//! clusters it covers.
//!
//! Limits: text is left to right only; there is no bidirectional
//! reordering. A shaper may give right-to-left glyphs in visual order
//! (decreasing clusters): layout keeps that order and does not panic, but
//! carets and clicks are only meaningful for left-to-right text. A
//! paragraph ends at `'\n'`. Break opportunities are after whitespace
//! (but not after no-break spaces U+00A0, U+2007 and U+202F), after `'-'`
//! and U+200B (zero width space), and between CJK characters; there is no
//! hyphenation and no dictionary-based word breaking.

mod cache;
mod chars;
#[cfg(target_os = "macos")]
pub mod coretext;
mod fixed;
mod lines;
mod shaped;

use crate::atlas::{Bitmap, GlyphKey};
use crate::color::Paint;

pub use cache::{CacheStats, DEFAULT_CACHE_BYTES, ShapeCache};
#[cfg(target_os = "macos")]
pub use coretext::CoreTextShaper;
pub use fixed::FixedShaper;
pub use lines::{Affinity, Align, Line, Lines};
pub use shaped::{Shaped, shape};

/// A font a [`Shaper`] knows, by an id it chose.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct FontId(pub u16);

/// Vertical metrics for size 1.0; scale by the font size.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct FontMetrics {
    pub ascent: f32,
    pub descent: f32,
    pub line_gap: f32,
}

/// Where a font draws underlines and strikethroughs, for size 1.0; scale by
/// the font size.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct LineMetrics {
    /// From the baseline down to the underline's top edge.
    pub underline_position: f32,
    pub underline_thickness: f32,
    /// From the baseline up to the strikethrough's center.
    pub strike_position: f32,
    pub strike_thickness: f32,
}

impl LineMetrics {
    /// What a font without its own numbers gets, from its [`FontMetrics`]:
    /// strokes a twentieth of the size thick, the underline starting
    /// halfway down the descent, the strikethrough centered at 30% of the
    /// ascent.
    pub fn derived(metrics: FontMetrics) -> Self {
        Self {
            underline_position: metrics.descent * 0.5,
            underline_thickness: 0.05,
            strike_position: metrics.ascent * 0.3,
            strike_thickness: 0.05,
        }
    }
}

/// How a run of text looks.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct TextStyle {
    pub font: FontId,
    /// Logical pixels.
    pub size: f32,
    /// Logical pixels; a line is as tall as its tallest run's line height.
    pub line_height: f32,
    pub paint: Paint,
    /// Draw a line under the run, in `paint`.
    pub underline: bool,
    /// Draw a line through the run, in `paint`.
    pub strike: bool,
    /// A paint behind the run (inline code, a search hit), as tall as its
    /// lines.
    pub background: Option<Paint>,
}

/// A span of bytes with one style. Runs cover the text in order.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct StyleRun {
    /// Bytes.
    pub len: u32,
    pub style: TextStyle,
}

/// One positioned glyph.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct ShapedGlyph {
    pub glyph: u32,
    pub font: FontId,
    /// Byte offset of the cluster this glyph belongs to.
    pub cluster: u32,
    pub advance: f32,
    pub x_offset: f32,
    pub y_offset: f32,
    /// Index of its [`StyleRun`].
    pub run: u16,
}

/// A text backend.
pub trait Shaper: Send + Sync {
    /// The font for a family, weight (100..=900) and slant. Called when
    /// styles are built, not per glyph.
    fn font(&self, family: &str, weight: u16, italic: bool) -> FontId;

    fn metrics(&self, font: FontId) -> FontMetrics;

    /// Where `font` puts underlines and strikethroughs. The default
    /// derives them from [`Shaper::metrics`].
    fn line_metrics(&self, font: FontId) -> LineMetrics {
        LineMetrics::derived(self.metrics(font))
    }

    /// Appends the glyphs of `text` (one paragraph, no newlines) in visual
    /// order. `runs` cover `text` exactly; cluster offsets are relative to
    /// `text`.
    ///
    /// A glyph's `cluster` is the byte offset of the first character it
    /// draws and must sit on a character boundary inside `text` (a debug
    /// build asserts it; a release build moves a bad one back to the start
    /// of its character). The glyphs of one grapheme cluster share one
    /// cluster, the base glyph first and its marks after it; a ligature is
    /// one glyph whose cluster is its first character. Layout also copes
    /// with a mark that has a cluster of its own, because it joins every
    /// glyph that starts inside a grapheme cluster to the glyph before it.
    /// In left-to-right text clusters do not decrease along the output;
    /// right-to-left runs may decrease, and layout then keeps the order.
    fn shape(&self, text: &str, runs: &[StyleRun], out: &mut Vec<ShapedGlyph>);

    /// Draws one glyph into `out`, which arrives empty. Leaving it empty
    /// (a space) is valid. `key.size_q` is in device pixels times four.
    fn rasterize(&self, key: GlyphKey, out: &mut Bitmap);
}
