//! Text marks in an exported PNG: their metrics, and their glyphs.
//!
//! The window shapes marks with ev-gui, but an export draws through
//! tiny-skia, which has no glyphs: both read the bundled face here.

use resvg::{tiny_skia, usvg};
use std::sync::{Arc, OnceLock};

/// the family every mark sets in.
const FAMILY: &str = "IBM Plex Sans";
const SVG_NS: &str = "http://www.w3.org/2000/svg";
/// a size outside this range is a corrupt mark, not text at some size.
const MIN_SIZE: f32 = 1.0;
const MAX_SIZE: f32 = 4096.0;

/// The baseline offset below a text mark's top edge, in image pixels.
pub fn ascent(size: f32) -> f32 {
    metrics(size).map_or(0.0, |(face, unit)| f32::from(face.ascender()) * unit)
}

/// How wide `text` sets at `size`, in image pixels.
///
/// The sum of the face's advances for the characters: no shaping, no kerning
/// and no fallback, so a mark sets here as wide as it measures. A character
/// the face lacks advances by zero.
pub fn width(text: &str, size: f32) -> f32 {
    let Some((face, unit)) = metrics(size) else {
        return 0.0;
    };
    text.chars()
        .filter_map(|c| face.glyph_index(c))
        .filter_map(|id| face.glyph_hor_advance(id))
        // folded from zero, so text that advances nothing measures 0, not -0.
        .fold(0.0, |sum, advance| sum + f32::from(advance) * unit)
}

/// One text mark to paint: `x`/`y` is its top-left corner in image pixels,
/// `size` the font size in image pixels, `color` 0xRRGGBB.
#[derive(Clone, Copy, Debug)]
pub struct Label<'a> {
    pub text: &'a str,
    pub x: f32,
    pub y: f32,
    pub size: f32,
    pub color: u32,
}

/// The text layer for `labels` on a `width` by `height` sheet, or `None`
/// when there is nothing to draw. The pixmap is premultiplied, like every
/// tiny-skia pixmap, and is sized exactly `width` by `height`.
#[cfg(test)]
pub fn raster(labels: &[Label<'_>], width: u32, height: u32) -> Option<tiny_skia::Pixmap> {
    let tree = tree(labels, width, height)?;
    // the sheet is the clip: a mark off the sheet paints outside the pixmap.
    let mut pixmap = tiny_skia::Pixmap::new(width, height)?;
    resvg::render(
        &tree,
        tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );
    Some(pixmap)
}

/// One label's ink, clipped to the sheet, with its on-sheet pixel origin.
pub fn raster_cropped(
    label: Label<'_>,
    width: u32,
    height: u32,
) -> Option<(i32, i32, tiny_skia::Pixmap)> {
    let tree = tree(&[label], width, height)?;
    // advances describe selection, not ink: accents can overhang that box.
    // retain the rasterizer's one-pixel antialias fringe beyond vector bounds.
    let bounds = tree
        .root()
        .abs_layer_bounding_box()
        .to_rect()
        .outset(1., 1.)?
        .round_out()?
        .intersect(&tiny_skia::IntRect::from_xywh(0, 0, width, height)?)?;
    let mut pixmap = tiny_skia::Pixmap::new(bounds.width(), bounds.height())?;
    let rect = bounds.to_rect();
    resvg::render(
        &tree,
        tiny_skia::Transform::from_translate(-rect.left(), -rect.top()),
        &mut pixmap.as_mut(),
    );
    Some((bounds.x(), bounds.y(), pixmap))
}

fn tree(labels: &[Label<'_>], width: u32, height: u32) -> Option<usvg::Tree> {
    let texts: String = labels.iter().filter_map(mark).collect();
    if texts.is_empty() {
        return None;
    }
    // one document, so the marks cover each other in the order they are drawn.
    let svg = format!(
        "<svg xmlns=\"{SVG_NS}\" width=\"{width}\" height=\"{height}\" viewBox=\"0 0 {width} {height}\">{texts}</svg>"
    );
    usvg::Tree::from_str(&svg, &options()).ok()
}

/// One `<text>` element for a label worth drawing, and `None` for one that
/// is not: empty, non-finite, or at a size no face would draw.
fn mark(label: &Label<'_>) -> Option<String> {
    if label.text.is_empty()
        || !label.x.is_finite()
        || !label.y.is_finite()
        || !(MIN_SIZE..=MAX_SIZE).contains(&label.size)
    {
        return None;
    }
    let baseline = label.y + ascent(label.size);
    let (x, size) = (label.x, label.size);
    // the document only ever sees the low three bytes of the color.
    let color = label.color & 0x00ff_ffff;
    Some(format!(
        "<text xml:space=\"preserve\" x=\"{x}\" y=\"{baseline}\" font-family=\"{FAMILY}\" font-size=\"{size}\" fill=\"#{color:06x}\">{}</text>",
        escape(label.text),
    ))
}

/// `text` with the five XML characters replaced, so a mark sets literally
/// instead of breaking the document or reading as markup.
fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&apos;"),
            _ => escaped.push(c),
        }
    }
    escaped
}

/// The bundled regular face, the one the window shapes with first, and the
/// pixels one of its units sets at `size`. `None` when no face draws that
/// size.
fn metrics(size: f32) -> Option<(&'static ttf_parser::Face<'static>, f32)> {
    static FACE: OnceLock<Option<ttf_parser::Face<'static>>> = OnceLock::new();
    let face = FACE
        .get_or_init(|| ttf_parser::Face::parse(ev_view_ui::theme::FONTS[0], 0).ok())
        .as_ref()?;
    let upm = f32::from(face.units_per_em());
    // a face claiming no units per em has no scale to give.
    (size.is_finite() && size > 0.0 && upm > 0.0).then_some((face, size / upm))
}

fn options() -> usvg::Options<'static> {
    static FONTDB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    let fontdb = FONTDB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        for font in ev_view_ui::theme::FONTS {
            // borrow the bundled bytes rather than copy them.
            db.load_font_source(usvg::fontdb::Source::Binary(Arc::new(font)));
        }
        db.set_sans_serif_family(FAMILY);
        Arc::new(db)
    });
    usvg::Options {
        font_family: FAMILY.into(),
        fontdb: fontdb.clone(),
        ..usvg::Options::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(text: &str, x: f32, y: f32, size: f32) -> Label<'_> {
        Label {
            text,
            x,
            y,
            size,
            color: 0x00ff_0000,
        }
    }

    /// the box the inked pixels of `pixmap` fill, if any are inked.
    fn ink(pixmap: &tiny_skia::Pixmap) -> Option<(u32, u32, u32, u32)> {
        let mut bounds: Option<(u32, u32, u32, u32)> = None;
        for y in 0..pixmap.height() {
            for x in 0..pixmap.width() {
                if pixmap.pixel(x, y).is_some_and(|pixel| pixel.alpha() > 0) {
                    let (x0, y0, x1, y1) = bounds.unwrap_or((x, y, x, y));
                    bounds = Some((x0.min(x), y0.min(y), x1.max(x), y1.max(y)));
                }
            }
        }
        bounds
    }

    #[test]
    fn ascent_sits_below_the_top_edge() {
        let a = ascent(32.0);
        // the bundled face's ascender is a little over one em.
        assert!(a > 32.0 && a < 64.0, "{a}");
        // it scales with the size, so a mark keeps its shape at any size.
        assert!((ascent(64.0) - 2.0 * a).abs() < 0.01);
    }

    #[test]
    fn width_counts_the_advances() {
        assert_eq!(width("", 32.0), 0.0);
        assert!(width("Hello", 32.0) > width("Hell", 32.0));
        assert!(width("Hello", 64.0) > width("Hello", 32.0));
        assert!(width("W", 32.0) > width("i", 32.0));
        // the bundled faces have no private-use glyphs to advance with.
        assert_eq!(width("\u{e000}\u{4e00}", 32.0), 0.0);
    }

    #[test]
    fn raster_needs_a_mark_worth_drawing() {
        assert!(raster(&[], 100, 40).is_none());
        assert!(raster(&[label("", 0.0, 0.0, 32.0)], 100, 40).is_none());
        assert!(raster(&[label("a", 0.0, 0.0, 0.5)], 100, 40).is_none());
        assert!(raster(&[label("a", 0.0, 0.0, 5000.0)], 100, 40).is_none());
        assert!(raster(&[label("a", f32::NAN, 0.0, 32.0)], 100, 40).is_none());
        assert!(raster(&[label("a", 0.0, 0.0, 32.0)], 0, 0).is_none());
        assert!(raster(&[label("a", 0.0, 0.0, 1.0)], 100, 40).is_some());
    }

    #[test]
    fn raster_preserves_leading_and_repeated_spaces() {
        let plain = raster(&[label("A B", 8., 8., 40.)], 400, 100).unwrap();
        let spaced = raster(&[label("  A  B", 8., 8., 40.)], 400, 100).unwrap();
        let plain = ink(&plain).unwrap();
        let spaced = ink(&spaced).unwrap();
        let space = f64::from(width(" ", 40.));
        assert!(
            f64::from(spaced.0) >= f64::from(plain.0) + 2. * space - 1.,
            "{plain:?} vs {spaced:?}"
        );
        assert!(
            f64::from(spaced.2) >= f64::from(plain.2) + 3. * space - 1.,
            "{plain:?} vs {spaced:?}"
        );
    }

    #[test]
    fn escaped_markup_inks_its_box_only() {
        let pixmap = raster(&[label("a < b & \"c\"", 8.0, 8.0, 40.0)], 400, 200).expect("a layer");
        assert_eq!((pixmap.width(), pixmap.height()), (400, 200));
        assert_eq!(pixmap.pixel(0, 0).expect("a pixel").alpha(), 0);
        let (x0, y0, x1, y1) = ink(&pixmap).expect("ink");
        assert!(
            x0 >= 8 && y0 >= 8 && (x1, y1) <= (208, 68),
            "{x0} {y0} {x1} {y1}"
        );
    }

    #[test]
    fn marks_off_the_sheet_are_clipped_away() {
        let at = [(-9000.0, 10.0), (10.0, -9000.0), (9000.0, 10.0)];
        let off = at.map(|(x, y)| label("off", x, y, 24.0));
        let pixmap = raster(&off, 64, 32).expect("a text layer");
        assert_eq!((pixmap.width(), pixmap.height()), (64, 32));
        assert!(ink(&pixmap).is_none(), "nothing lands on the sheet");
    }
}
