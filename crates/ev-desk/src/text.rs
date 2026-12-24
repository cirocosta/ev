//! Text helpers shared by the row painters and the chrome: putting a
//! shaped text in a chunk, and cutting a text to a width with an ellipsis.
//!
//! The cut measures the text's own glyph advances (`Shaped::glyphs`), so
//! it needs no second shaping of the prefix: the shaped text is kept in
//! the [`ShapeCache`] and a row painted again at the same text costs a
//! lookup.

use std::borrow::Cow;
use std::sync::Arc;

use ev_draw::geom::Point;
use ev_draw::text::{Lines, ShapeCache, Shaper, StyleRun, TextStyle};
use ev_ui::surface::PrepareCx;

/// The ellipsis a cut text ends with.
pub const ELLIPSIS: &str = "\u{2026}";

/// A style run over all of `text`.
pub fn run(text: &str, style: TextStyle) -> StyleRun {
    StyleRun {
        len: u32::try_from(text.len()).unwrap_or(u32::MAX),
        style,
    }
}

/// Shapes `runs` over `text` through the cache, breaks them for `width`
/// (`None`: no wrapping) and puts them at `at`; returns the height of the
/// lines.
pub fn put(
    cx: &mut PrepareCx<'_>,
    shapes: &ShapeCache,
    (text, runs): (&str, &[StyleRun]),
    at: Point,
    width: Option<f32>,
) -> f32 {
    let words = shapes.shape(cx.shaper, text, runs);
    let mut lines = Lines::default();
    words.wrap(width, &mut lines);
    let height = lines.size.h;
    cx.builder
        .text(at, &words, &Arc::new(lines), cx.shaper, cx.atlas, cx.scale);
    height
}

/// How far below the top of a line of `line` a line of `other` starts so
/// that the two share a baseline: mixed sizes in one row align on the
/// baseline, not on the center. A line's baseline is its top, half the
/// leading, and the ascent (`ev_draw::text::lines`).
pub fn baseline_offset(shaper: &dyn Shaper, line: &TextStyle, other: &TextStyle) -> f32 {
    let base = |style: &TextStyle| {
        let m = shaper.metrics(style.font);
        f32::midpoint(style.line_height, style.size * (m.ascent - m.descent))
    };
    base(line) - base(other)
}

/// `text` with its first letter in capitals.
pub(crate) fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

/// The first line of `text`: titles and hints are one line.
pub fn first_line(text: &str) -> &str {
    text.split(['\n', '\r']).next().unwrap_or("")
}

/// `text` as it fits in `max` logical pixels in `style`: the text itself
/// when it fits, else its longest prefix that leaves room for an
/// ellipsis, with the ellipsis. Only the first line is considered.
pub fn ellipsize<'a>(
    cache: &ShapeCache,
    shaper: &dyn Shaper,
    text: &'a str,
    style: TextStyle,
    max: f32,
) -> Cow<'a, str> {
    let text = first_line(text);
    if text.is_empty() || max <= 0.0 {
        return Cow::Borrowed("");
    }
    let laid = cache.shape(shaper, text, &[run(text, style)]);
    if laid.width() <= max {
        return Cow::Borrowed(text);
    }
    let dots = cache.shape(shaper, ELLIPSIS, &[run(ELLIPSIS, style)]);
    let room = max - dots.width();
    let mut used = 0.0;
    let mut cut = text.len();
    for glyph in laid.glyphs() {
        if used + glyph.advance > room {
            // a cluster is a byte offset, and the first glyph that does not
            // fit starts the part to drop
            cut = glyph.cluster as usize;
            break;
        }
        used += glyph.advance;
    }
    let mut end = cut.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let kept = text[..end].trim_end();
    Cow::Owned(format!("{kept}{ELLIPSIS}"))
}

/// `text` as it fits in `max` logical pixels, cut after the last glyph
/// that fits and without an ellipsis, as the old sidebar cuts a title: the
/// text itself when it fits. Only the first line is considered.
pub fn clip<'a>(
    cache: &ShapeCache,
    shaper: &dyn Shaper,
    text: &'a str,
    style: TextStyle,
    max: f32,
) -> Cow<'a, str> {
    let text = first_line(text);
    if text.is_empty() || max <= 0.0 {
        return Cow::Borrowed("");
    }
    let laid = cache.shape(shaper, text, &[run(text, style)]);
    if laid.width() <= max {
        return Cow::Borrowed(text);
    }
    let mut used = 0.0;
    let mut cut = text.len();
    for glyph in laid.glyphs() {
        if used + glyph.advance > max {
            cut = glyph.cluster as usize;
            break;
        }
        used += glyph.advance;
    }
    let mut end = cut.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Cow::Borrowed(&text[..end])
}

#[cfg(test)]
mod tests {
    use ev_draw::color::Paint;
    use ev_draw::text::{FixedShaper, FontId};

    use super::*;

    fn style() -> TextStyle {
        TextStyle {
            font: FontId(0),
            size: 10.0,
            line_height: 12.0,
            paint: Paint::indexed(3),
            underline: false,
            strike: false,
            background: None,
        }
    }

    fn width(text: &str) -> f32 {
        let shapes = ShapeCache::new(1 << 20);
        shapes
            .shape(&FixedShaper, text, &[run(text, style())])
            .width()
    }

    #[test]
    fn a_text_that_fits_is_returned_as_it_is() {
        let shapes = ShapeCache::new(1 << 20);
        let out = ellipsize(&shapes, &FixedShaper, "short", style(), 500.0);
        assert!(matches!(out, Cow::Borrowed("short")));
    }

    #[test]
    fn a_long_text_is_cut_to_fit_with_an_ellipsis() {
        let shapes = ShapeCache::new(1 << 20);
        let text = "a title that is far too long for this little box";
        let max = width(text) / 2.0;
        let out = ellipsize(&shapes, &FixedShaper, text, style(), max);
        assert!(out.ends_with(ELLIPSIS), "{out}");
        assert!(out.len() < text.len());
        assert!(width(&out) <= max + 0.01, "{} > {max}", width(&out));
        // and it is the longest cut that fits: one more character would not
        let kept = out.trim_end_matches(ELLIPSIS);
        assert!(text.starts_with(kept));
        let longer = &text[..=kept.len()];
        assert!(width(&format!("{longer}{ELLIPSIS}")) > max);
    }

    #[test]
    fn a_clipped_text_is_the_longest_prefix_that_fits() {
        let shapes = ShapeCache::new(1 << 20);
        let text = "a title that is far too long for this little box";
        let max = width(text) / 2.0;
        let out = clip(&shapes, &FixedShaper, text, style(), max);
        assert!(text.starts_with(&*out) && out.len() < text.len());
        assert!(width(&out) <= max + 0.01);
        let longer = &text[..=out.len()];
        assert!(width(longer) > max);
        assert!(matches!(
            clip(&shapes, &FixedShaper, "short", style(), 500.0),
            Cow::Borrowed("short")
        ));
    }

    #[test]
    fn only_the_first_line_counts_and_wide_characters_cut_on_a_boundary() {
        let shapes = ShapeCache::new(1 << 20);
        let out = ellipsize(&shapes, &FixedShaper, "one\ntwo", style(), 500.0);
        assert_eq!(out, "one");
        let text = "\u{4e2d}\u{6587}\u{6587}\u{6587}\u{6587}\u{6587}\u{6587}\u{6587}";
        let out = ellipsize(&shapes, &FixedShaper, text, style(), width(text) / 3.0);
        assert!(out.ends_with(ELLIPSIS));
        assert_eq!(ellipsize(&shapes, &FixedShaper, "x", style(), 0.0), "");
    }
}
