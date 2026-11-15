//! Static SVG pictures, rasterized at the device scale on a worker.
//!
//! `ev_visuals::prepare` decides what draws: a bounded subset with no
//! script, no `<style>`, no `<image>`, `<use>` or `<a>`, no external
//! reference, at most 256 KiB, 1,024 nodes, a raster of 1,600 pixels on the
//! longer side and 2,000,000 pixels in all, and bounded layer memory and
//! dashes (see docs/diagrams.md). A refused SVG fails with the crate's
//! message, which names the element and the position. Text draws in the
//! fonts bundled with the viewer, whatever `font-family` says.
//!
//! The viewer shows an SVG at its own size when its root has a pixel `width`
//! or `height`, else 800 points wide from its `viewBox`, at most 600
//! points tall and never wider than its column ([`display_size`]). The
//! raster is made for the device scale, not at a fixed 2x: [`raster_size`]
//! picks the pixel size for a displayed size and scale from a ladder whose
//! rungs are 25% apart, so a small resize keeps its raster and a change
//! of more than that makes another (a new key, hence a new job) while the
//! old picture keeps showing.

use resvg::{tiny_skia, usvg};

use crate::Raster;

/// The tallest a picture shows, in points.
pub const MAX_HEIGHT: f32 = 600.0;
/// The step between rungs of the raster ladder.
const RUNG: f32 = 1.25;

/// A validated SVG, ready to rasterize at any size within its limit.
pub struct Svg {
    tree: usvg::Tree,
    logical: (f32, f32),
    limit: (u32, u32),
}

/// Validates `source` and builds its tree: a few milliseconds of work for
/// a worker, never the UI thread.
pub fn prepare(source: &str) -> Result<Svg, String> {
    let prepared = ev_visuals::prepare(source)?;
    Ok(Svg {
        tree: prepared.tree,
        logical: prepared.logical,
        limit: (prepared.width, prepared.height),
    })
}

impl Svg {
    /// The size the picture shows at, in points, before fitting a column.
    pub fn logical_size(&self) -> (f32, f32) {
        self.logical
    }

    /// The largest raster the product allows, in pixels: 1,600 on the
    /// longer side, 2,000,000 in all, and no more than twice the logical
    /// size.
    pub fn limit(&self) -> (u32, u32) {
        self.limit
    }

    /// Rasterizes at `width` by `height` pixels, each at most the limit.
    pub fn render(&self, width: u32, height: u32) -> Result<Raster, String> {
        let (width, height) = (width.clamp(1, self.limit.0), height.clamp(1, self.limit.1));
        let mut pixmap =
            tiny_skia::Pixmap::new(width, height).ok_or("SVG raster allocation failed")?;
        let size = self.tree.size();
        #[allow(clippy::cast_precision_loss)] // raster sides are at most 1600
        let transform = tiny_skia::Transform::from_scale(
            width as f32 / size.width(),
            height as f32 / size.height(),
        );
        resvg::render(&self.tree, transform, &mut pixmap.as_mut());
        Ok(Raster {
            width,
            height,
            rgba: pixmap.take(),
            premultiplied: true,
        })
    }
}

/// The size an SVG of `logical` points shows at in a column `column`
/// points wide: at most 600 tall, never wider than the column, in its own
/// aspect ratio.
pub fn display_size(logical: (f32, f32), column: f32) -> (f32, f32) {
    let (w, h) = logical;
    // no wider than keeps it within the tallest height
    let width = w.min(MAX_HEIGHT * w / h).min(column.max(1.0));
    (width, width * h / w)
}

/// The raster size for a picture shown `display` points large on a window
/// of `scale` device pixels per point, from the ladder of rungs 25%
/// apart, within `limit`. The same inputs give the same size, so it can
/// be part of an image key.
pub fn raster_size(display: (f32, f32), scale: f32, limit: (u32, u32)) -> (u32, u32) {
    let ideal = (display.0 * scale).max(1.0);
    // the smallest rung of the ladder 16 * 1.25^n that holds the ideal
    let steps = (ideal / 16.0).max(1.0).log(RUNG).ceil();
    let rung = 16.0 * RUNG.powf(steps);
    let factor = rung / display.0.max(0.001);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped below
    let size = |v: f32| (v * factor).round().max(1.0) as u32;
    let (w, h) = (size(display.0), size(display.1));
    // keep the aspect ratio when the limit cuts
    #[allow(clippy::cast_precision_loss)] // limits are at most 1600
    let cut = (limit.0 as f32 / w as f32)
        .min(limit.1 as f32 / h as f32)
        .min(1.0);
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let cutting = |v: u32| (v as f32 * cut).floor().max(1.0) as u32;
    (cutting(w).min(limit.0), cutting(h).min(limit.1))
}

/// The size an SVG shows at, from its root tag alone: its `width` and
/// `height`, else its `viewBox` scaled to 800 points wide. Units other
/// than pixels, percentages and broken values give none. Cheap, so a
/// worker can tell the layout before it builds the tree.
pub fn size_hint(source: &str) -> Option<(f32, f32)> {
    let tag = &source[source.find("<svg")?..];
    let tag = &tag[..tag.find('>')?];
    let view_box = attribute(tag, "viewBox").and_then(view_box);
    match (
        attribute(tag, "width").and_then(ev_visuals::length),
        attribute(tag, "height").and_then(ev_visuals::length),
    ) {
        (Some(w), Some(h)) => Some((w, h)),
        // a missing side comes from the view box, as it is
        (Some(w), None) => view_box.map(|(_, vh)| (w, vh)),
        (None, Some(h)) => view_box.map(|(vw, _)| (vw, h)),
        (None, None) => view_box.map(|(w, h)| ev_visuals::fill(w, h)),
    }
    .filter(|&(w, h)| w.is_finite() && h.is_finite() && (w / h).is_normal() && (h / w).is_normal())
}

// viewBox holds four unitless numbers; XML whitespace can span lines
fn view_box(value: &str) -> Option<(f32, f32)> {
    let mut numbers = value
        .split(|c: char| c.is_ascii_whitespace() || c == ',')
        .filter(|n| !n.is_empty())
        .map(str::parse::<f32>);
    let [x, y, width, height] = std::array::from_fn(|_| numbers.next().and_then(Result::ok));
    let values = [x?, y?, width?, height?];
    if numbers.next().is_some() || !values.iter().all(|n| n.is_finite()) {
        return None;
    }
    (values[2] > 0.0 && values[3] > 0.0).then_some((values[2], values[3]))
}

/// The value of attribute `name` in the start tag `tag`.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let mut rest = tag;
    loop {
        let at = rest.find(name)?;
        let spaced = rest[..at].ends_with(|c: char| c.is_ascii_whitespace());
        rest = &rest[at + name.len()..];
        let Some(value) = rest.trim_start().strip_prefix('=').filter(|_| spaced) else {
            continue;
        };
        let value = value.trim_start();
        let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
        let value = &value[1..];
        return value.find(quote).map(|end| &value[..end]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svg(body: &str) -> String {
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="50">{body}</svg>"#)
    }

    fn pixel(r: &Raster, x: u32, y: u32) -> [u8; 4] {
        let at = ((y * r.width + x) * 4) as usize;
        r.rgba[at..at + 4].try_into().unwrap()
    }

    #[test]
    fn shapes_rasterize_at_the_asked_size_in_premultiplied_alpha() {
        let svg = prepare(&svg(
            r##"<rect width="50" height="50" fill="red" opacity="0.5"/><rect x="50" width="50" height="50" fill="#0000ff"/>"##,
        ))
        .unwrap();
        assert_eq!(svg.logical_size(), (100.0, 50.0));
        let raster = svg.render(200, 100).unwrap();
        assert_eq!(
            (raster.width, raster.height, raster.premultiplied),
            (200, 100, true)
        );
        // red at half alpha, premultiplied
        let p = pixel(&raster, 10, 10);
        assert!(
            p[0].abs_diff(128) <= 1 && p[3].abs_diff(128) <= 1 && p[1] == 0,
            "{p:?}"
        );
        assert_eq!(pixel(&raster, 150, 50), [0, 0, 255, 255]);
        // a smaller raster of the same picture
        let small = svg.render(100, 50).unwrap();
        assert_eq!(pixel(&small, 75, 25), [0, 0, 255, 255]);
        // the product caps a raster at twice the picture's size: a request
        // past the limit is cut to it
        assert_eq!(svg.limit(), (200, 100));
        let cut = svg.render(100_000, 100_000).unwrap();
        assert_eq!((cut.width, cut.height), svg.limit());
    }

    #[test]
    fn text_draws_in_the_bundled_fonts() {
        let svg = prepare(&svg(
            r#"<text x="5" y="30" font-size="30" fill="black">Hi</text>"#,
        ))
        .unwrap();
        let raster = svg.render(200, 100).unwrap();
        assert!(
            raster.rgba.chunks_exact(4).any(|p| p[3] > 200),
            "glyphs drew"
        );
    }

    #[test]
    fn what_the_product_refuses_fails_with_the_reason() {
        for (body, reason) in [
            ("<script>alert(1)</script>", "script"),
            (
                r#"<image href="http://example.com/a.png" width="10" height="10"/>"#,
                "image",
            ),
            (r#"<rect width="10" height="10" onclick="x()"/>"#, "onclick"),
            ("<style>rect{fill:red}</style>", "style"),
            (r##"<use href="#a"/>"##, "use"),
            (
                r#"<rect width="10" height="10" fill="url(http://evil/x)"/>"#,
                "attribute",
            ),
        ] {
            let error = prepare(&svg(body))
                .err()
                .unwrap_or_else(|| panic!("{body} drew"));
            assert!(
                error.to_lowercase().contains(reason),
                "{body}: the message does not name {reason}: {error}"
            );
        }
        assert!(prepare("<svg><svg/></svg>").is_err(), "a nested svg");
        assert!(prepare("not xml").is_err());
        let big = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"10\" height=\"10\"><!-- {} --></svg>",
            "x".repeat(300 * 1024)
        );
        assert!(prepare(&big).err().unwrap().contains("256 KiB"));
        assert!(
            prepare("<!DOCTYPE svg><svg/>")
                .err()
                .unwrap()
                .contains("DTD")
        );
    }

    #[test]
    fn display_follows_the_product_rules() {
        // at its own size when it fits
        assert_eq!(display_size((300.0, 100.0), 800.0), (300.0, 100.0));
        // never wider than the column, in the same ratio
        assert_eq!(display_size((300.0, 100.0), 150.0), (150.0, 50.0));
        // at most 600 tall
        let (w, h) = display_size((400.0, 1200.0), 800.0);
        assert!((h - 600.0).abs() < 0.01 && (w - 200.0).abs() < 0.01);
    }

    #[test]
    fn the_raster_ladder_changes_only_past_a_quarter() {
        let limit = (1600, 1600);
        let base = raster_size((300.0, 100.0), 2.0, limit);
        assert!(base.0 >= 600 && base.0 <= 750, "{base:?}");
        // a few percent of resize keeps the raster
        let near = raster_size((310.0, 103.3), 2.0, limit);
        assert_eq!(near.0, base.0);
        // doubling the scale makes another
        let double = raster_size((300.0, 100.0), 4.0, limit);
        assert!(double.0 > base.0 * 3 / 2);
        // deterministic
        assert_eq!(raster_size((300.0, 100.0), 2.0, limit), base);
        // the limit cuts and keeps the aspect
        let cut = raster_size((3000.0, 1000.0), 2.0, limit);
        assert_eq!(cut.0, 1600);
        assert!((cut.1 as f32 - 533.0).abs() <= 2.0, "{cut:?}");
    }

    #[test]
    fn size_hints_read_the_root_tag() {
        assert_eq!(size_hint(&svg("")), Some((100.0, 50.0)));
        assert_eq!(
            size_hint(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 400 100"></svg>"#),
            Some((800.0, 200.0)),
            "a view box alone shows 800 wide"
        );
        assert_eq!(size_hint(r#"<svg width="50%" height="10"></svg>"#), None);
        assert_eq!(size_hint("no svg here"), None);
    }
}
