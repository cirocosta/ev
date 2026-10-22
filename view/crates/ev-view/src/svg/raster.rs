//! Worker-only rasterization of a deliberately small, resource-free SVG subset.

use std::{
    fmt::Write as _,
    sync::{Arc, OnceLock},
};

use gpui::RenderImage;
use image::{Frame, RgbaImage};
use resvg::{tiny_skia, usvg};

pub(super) const MAX_SOURCE: usize = 256 * 1024;
const MAX_NODES: usize = 1024;
const MAX_DEPTH: usize = 32;
const MAX_PATH: usize = 8192;
const MAX_PATH_TOTAL: usize = 32768;
const MAX_SIDE: u32 = 1600;
const MAX_PIXELS: u32 = 2_000_000;
const MAX_SCRATCH: f64 = 32. * 1024. * 1024.;
const MAX_DASHES: f64 = 50_000.;
const MAX_TEXT: usize = 4096;
const SVG_NS: &str = "http://www.w3.org/2000/svg";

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

/// A validated tree, the size it shows at, and the raster that draws it.
struct Prepared {
    tree: usvg::Tree,
    logical: (f32, f32),
    width: u32,
    height: u32,
    scale: f32,
}

// preparation must reject unsafe layers before any raster allocation or rendering.
#[allow(clippy::cast_precision_loss)] // raster sides never exceed 1600
fn prepare(source: &str) -> Result<Prepared> {
    let doc = validate(source)?;
    let tree =
        usvg::Tree::from_xmltree(&doc, &options()).map_err(|e| format!("Invalid SVG: {e}"))?;
    let (w, h) = (tree.size().width(), tree.size().height());
    let root = doc.root_element();
    let sized = ["width", "height"]
        .iter()
        .any(|name| root.attribute(*name).and_then(super::length).is_some());
    let logical = if sized { (w, h) } else { super::fill(w, h) };
    let (width, height) = raster_size(logical.0, logical.1)?;
    let scale = (width as f32 / w).min(height as f32 / h);
    check_costs(
        tree.root(),
        tiny_skia::Transform::from_scale(scale, scale),
        &mut Budget::default(),
    )?;
    Ok(Prepared {
        tree,
        logical,
        width,
        height,
        scale,
    })
}

/// The work a tree asks of the renderer beyond its source size.
#[derive(Default)]
struct Budget {
    scratch: f64,
    dashes: f64,
}

fn check_costs(
    group: &usvg::Group,
    transform: tiny_skia::Transform,
    budget: &mut Budget,
) -> Result<()> {
    let transform = transform.pre_concat(group.transform());
    if group.should_isolate() {
        let bbox = group
            .layer_bounding_box()
            .transform(transform)
            .ok_or("SVG layer bounds are unrepresentable")?;
        charge_layer(bbox, group.clip_path().is_some(), &mut budget.scratch)?;
    }
    for node in group.children() {
        match node {
            usvg::Node::Group(group) => check_costs(group, transform, budget)?,
            usvg::Node::Text(text) => check_costs(text.flattened(), transform, budget)?,
            usvg::Node::Path(path) => charge_dashes(path, &mut budget.dashes)?,
            usvg::Node::Image(_) => {}
        }
    }
    Ok(())
}

// a short dash along a long path is cheap to write and costly to draw: tiny
// dashes on a thousand long lines took minutes.
#[allow(clippy::cast_precision_loss)] // a bound, not a count
fn charge_dashes(path: &usvg::Path, dashes: &mut f64) -> Result<()> {
    let Some(array) = path.stroke().and_then(usvg::Stroke::dasharray) else {
        return Ok(());
    };
    let interval: f64 = array.iter().map(|&d| f64::from(d)).sum();
    // the control polygon, closing segments included, is never shorter
    // than the path it bounds.
    let polygon: f64 = path
        .data()
        .points()
        .windows(2)
        .map(|p| f64::from(p[0].distance(p[1])))
        .sum();
    let length = polygon + closing_length(path.data());
    *dashes += length / interval * array.len() as f64 / 2.;
    if !dashes.is_finite() || *dashes > MAX_DASHES {
        return Err("SVG exceeds the dash limit".into());
    }
    Ok(())
}

/// The length of the segments that close `path`'s contours.
fn closing_length(path: &tiny_skia::Path) -> f64 {
    use tiny_skia::PathSegment;
    let (mut start, mut end) = (tiny_skia::Point::zero(), tiny_skia::Point::zero());
    let mut length = 0.;
    for segment in path.segments() {
        match segment {
            PathSegment::MoveTo(p) => (start, end) = (p, p),
            PathSegment::LineTo(p) | PathSegment::QuadTo(_, p) | PathSegment::CubicTo(_, _, p) => {
                end = p;
            }
            PathSegment::Close => {
                length += f64::from(end.distance(start));
                end = start;
            }
        }
    }
    length
}

fn charge_layer(bbox: tiny_skia::NonZeroRect, clipped: bool, scratch: &mut f64) -> Result<()> {
    // resvg expands layer dimensions by four pixels before integer conversion.
    // reject before its casts and arithmetic, without relying on its canvas clamp.
    let x = f64::from(bbox.x()).floor() - 2.;
    let y = f64::from(bbox.y()).floor() - 2.;
    let width = f64::from(bbox.width()).ceil() + 4.;
    let height = f64::from(bbox.height()).ceil() + 4.;
    let coordinates = [x, y, x + width, y + height];
    if coordinates
        .iter()
        .any(|v| !v.is_finite() || *v < f64::from(i32::MIN) + 8. || *v > f64::from(i32::MAX) - 8.)
    {
        return Err("SVG layer bounds are unrepresentable".into());
    }
    // a clip adds one RGBA pixmap and one alpha mask. resource definitions
    // cannot reference other resources, so recursive clipping is disallowed.
    let bytes_per_pixel = if clipped { 9. } else { 4. };
    *scratch += width * height * bytes_per_pixel;
    // sum all layers, not just simultaneous ancestors: also bound total work.
    if !scratch.is_finite() || *scratch > MAX_SCRATCH {
        return Err("SVG exceeds the 32 MiB layer scratch limit".into());
    }
    Ok(())
}

fn options() -> usvg::Options<'static> {
    static FONTS: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    let fontdb = FONTS.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        for font in crate::theme::FONTS {
            // borrow the bundled bytes rather than copy them.
            db.load_font_source(usvg::fontdb::Source::Binary(Arc::new(font)));
        }
        db.set_sans_serif_family("IBM Plex Sans");
        db.set_serif_family("IBM Plex Sans");
        db.set_monospace_family("IBM Plex Mono");
        Arc::new(db)
    });
    usvg::Options {
        resources_dir: None,
        font_family: "IBM Plex Sans".into(),
        fontdb: fontdb.clone(),
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..usvg::Options::default()
    }
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn raster_size(width: f32, height: f32) -> Result<(u32, u32)> {
    if !width.is_finite()
        || !height.is_finite()
        || width < 0.001
        || height < 0.001
        || width > 1_000_000.
        || height > 1_000_000.
    {
        return Err("SVG dimensions must be finite and between 0.001 and one million".into());
    }
    let scale = (f64::from(MAX_SIDE) / f64::from(width.max(height)))
        .min((f64::from(MAX_PIXELS) / (f64::from(width) * f64::from(height))).sqrt())
        .min(2.);
    let w = (f64::from(width) * scale).floor().max(1.) as u32;
    let h = (f64::from(height) * scale).floor().max(1.) as u32;
    Ok((w, h))
}

fn validate(source: &str) -> Result<roxmltree::Document<'_>> {
    if source.len() > MAX_SOURCE {
        return Err("SVG exceeds the 256 KiB source limit".into());
    }
    if source.contains("<!DOCTYPE") || source.contains("<!ENTITY") {
        return Err("SVG DTDs and entities are unsupported".into());
    }
    let doc = roxmltree::Document::parse_with_options(
        source,
        roxmltree::ParsingOptions {
            allow_dtd: false,
            nodes_limit: 1024,
        },
    )
    .map_err(|e| format!("Invalid SVG XML: {e}"))?;
    let root = doc.root_element();
    if root.tag_name().name() != "svg" {
        return Err("SVG requires an svg root element".into());
    }
    let mut paths = 0;
    let mut text = 0;
    for (index, node) in doc.descendants().enumerate() {
        if index >= MAX_NODES || node.ancestors().count() > MAX_DEPTH {
            return Err("SVG exceeds the node or nesting limit".into());
        }
        if node.is_pi() {
            return Err("SVG processing instructions are unsupported".into());
        }
        // shaping and drawing glyphs is slow: a long text took half a minute.
        let glyphs = node
            .parent_element()
            .is_some_and(|p| matches!(p.tag_name().name(), "text" | "tspan"));
        if node.is_text() && glyphs {
            text += node.text().map_or(0, str::len);
            if text > MAX_TEXT {
                return Err("SVG exceeds the 4 KiB text limit".into());
            }
        }
        if node.is_element() {
            validate_element(node, root, &mut paths)?;
        }
    }
    Ok(doc)
}

fn validate_element(
    node: roxmltree::Node<'_, '_>,
    root: roxmltree::Node<'_, '_>,
    paths: &mut usize,
) -> Result<()> {
    let tag = node.tag_name();
    if tag.namespace().is_some_and(|ns| ns != SVG_NS)
        || !matches!(
            tag.name(),
            "svg"
                | "g"
                | "path"
                | "rect"
                | "circle"
                | "ellipse"
                | "line"
                | "polyline"
                | "polygon"
                | "text"
                | "tspan"
                | "defs"
                | "linearGradient"
                | "radialGradient"
                | "stop"
                | "clipPath"
                | "title"
                | "desc"
        )
    {
        return Err(unsupported(
            node,
            "element",
            tag.name(),
            tag.namespace(),
            node.range().start,
        ));
    }
    if tag.name() == "svg" && node != root {
        return Err("Nested SVG viewports are unsupported".into());
    }
    for attr in node.attributes() {
        validate_attribute(node, attr)?;
        if matches!(attr.name(), "d" | "points") {
            *paths += attr.value().len();
            if attr.value().len() > MAX_PATH || *paths > MAX_PATH_TOTAL {
                return Err("SVG exceeds the path complexity limit".into());
            }
        }
    }
    Ok(())
}

fn validate_attribute(
    node: roxmltree::Node<'_, '_>,
    attr: roxmltree::Attribute<'_, '_>,
) -> Result<()> {
    if attr.namespace().is_some() || !allowed_attribute(attr.name()) {
        return Err(unsupported(
            node,
            "attribute",
            attr.name(),
            attr.namespace(),
            attr.range().start,
        ));
    }
    let value = attr.value();
    if value.len() > MAX_PATH || (attr.name() == "stroke-dasharray" && value.len() > 256) {
        return Err("SVG exceeds the attribute complexity limit".into());
    }
    // only exact fragment paint references; no CSS escapes, comments or imports.
    if value.contains(['\\', '@', ';', '/', '&']) {
        return Err("Unsupported SVG attribute syntax".into());
    }
    if value
        .as_bytes()
        .windows(3)
        .any(|part| part.eq_ignore_ascii_case(b"url"))
    {
        validate_reference(node, value)?;
    }
    Ok(())
}

fn unsupported(
    node: roxmltree::Node<'_, '_>,
    kind: &str,
    name: &str,
    namespace: Option<&str>,
    offset: usize,
) -> String {
    let pos = node.document().text_pos_at(offset);
    let mut reason = format!(
        "Unsupported SVG {kind}: {name} at line {}, column {}",
        pos.row, pos.col
    );
    if let Some(namespace) = namespace.filter(|ns| *ns != SVG_NS) {
        let _ = write!(reason, " (namespace {namespace})");
    }
    if name == "style" || (kind == "attribute" && name == "class") {
        reason.push_str(". Replace <style>, class, and style attributes with presentation attributes such as fill and font-size; share them on <g>.");
    }
    reason
}

fn validate_reference(node: roxmltree::Node<'_, '_>, value: &str) -> Result<()> {
    let fragment = value
        .strip_prefix("url(#")
        .and_then(|s| s.strip_suffix(')'));
    let valid = fragment.is_some_and(|s| {
        !s.is_empty()
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    });
    let resource = node.ancestors().any(|n| {
        n.has_tag_name("defs")
            || n.has_tag_name("clipPath")
            || n.has_tag_name("linearGradient")
            || n.has_tag_name("radialGradient")
    });
    if !valid || resource {
        return Err("SVG references must be local fragments outside resource definitions".into());
    }
    Ok(())
}

fn allowed_attribute(name: &str) -> bool {
    matches!(
        name,
        "id" | "version"
            | "width"
            | "height"
            | "viewBox"
            | "preserveAspectRatio"
            | "x"
            | "y"
            | "x1"
            | "y1"
            | "x2"
            | "y2"
            | "cx"
            | "cy"
            | "r"
            | "rx"
            | "ry"
            | "dx"
            | "dy"
            | "d"
            | "points"
            | "transform"
            | "fill"
            | "fill-opacity"
            | "fill-rule"
            | "stroke"
            | "stroke-width"
            | "stroke-opacity"
            | "stroke-linecap"
            | "stroke-linejoin"
            | "stroke-miterlimit"
            | "stroke-dasharray"
            | "stroke-dashoffset"
            | "opacity"
            | "font-family"
            | "font-size"
            | "font-weight"
            | "font-style"
            | "text-anchor"
            | "dominant-baseline"
            | "text-decoration"
            | "letter-spacing"
            | "word-spacing"
            | "clip-path"
            | "clip-rule"
            | "clipPathUnits"
            | "gradientUnits"
            | "gradientTransform"
            | "spreadMethod"
            | "offset"
            | "stop-color"
            | "stop-opacity"
            | "fx"
            | "fy"
            | "fr"
            | "display"
            | "visibility"
            | "color"
    )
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
/// that GPUI's images take.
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
    fn rejects_nested_opacity_scratch_before_rendering() {
        let source = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="1000" height="1000">{}<rect x="-2000" y="-2000" width="5000" height="5000"/>{}</svg>"#,
            "<g opacity='0.5'>".repeat(28),
            "</g>".repeat(28),
        );
        // never send this memory bomb to render(), even when the check regresses.
        assert!(
            prepare(&source).is_err(),
            "unsafe scratch allocation accepted"
        );
    }

    #[test]
    fn scratch_accounts_for_siblings_clips_and_transforms() {
        let rect = "<rect width='1000' height='1000'/>";
        let source = |body: &str| {
            format!(
                "<svg xmlns='http://www.w3.org/2000/svg' width='1000' height='1000'>{body}</svg>"
            )
        };
        let layer = format!("<g opacity='0.5'>{rect}</g>");
        assert!(prepare(&source(&layer)).is_ok());
        assert!(prepare(&source(&layer.repeat(5))).is_err());
        let clipped = format!(
            "<defs><clipPath id='c'>{rect}</clipPath></defs><g clip-path='url(#c)'>{rect}</g>"
        );
        assert!(prepare(&source(&clipped)).is_ok());
        let clipped_layers = format!(
            "<defs><clipPath id='c'>{rect}</clipPath></defs>{}",
            format!("<g clip-path='url(#c)'>{rect}</g>").repeat(2)
        );
        assert!(prepare(&source(&clipped_layers)).is_err());
        assert!(
            prepare(&source(&format!(
                "<g transform='scale(100)'><g opacity='0.5'>{rect}</g></g>"
            )))
            .is_err()
        );
        assert!(
            prepare(&source(&format!(
                "<g transform='translate(1e20)' opacity='0.5'>{rect}</g>"
            )))
            .is_err()
        );
    }

    #[test]
    fn visual_fixtures_remain_within_scratch_budget() {
        for source in [
            include_str!("../../tests/svg/small-diagram.svg"),
            include_str!("../../tests/svg/medium-chart.svg"),
            include_str!("../../tests/svg/complex-illustration.svg"),
        ] {
            assert!(prepare(source).is_ok());
        }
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
    fn css_errors_locate_the_problem_and_explain_the_complete_repair() {
        for (body, rejected, column) in [
            ("<style>text { fill: red }</style>", "element: style", 3),
            ("<text class='heading'>Title</text>", "attribute: class", 9),
            ("<text style='fill:red'>Title</text>", "attribute: style", 9),
            (
                "<style>.heading { fill: red }</style><text class='heading' style='font-size:16px'>Title</text>",
                "element: style",
                3,
            ),
        ] {
            let source = svg(&format!("\n  {body}\n"));
            let error = rasterize(&source).err().expect("CSS must stay rejected");
            assert!(error.contains(rejected), "{error}");
            assert!(
                error.contains(&format!("line 2, column {column}")),
                "{error}"
            );
            for repair in [
                "<style>",
                "class",
                "style attributes",
                "presentation attributes",
                "<g>",
            ] {
                assert!(error.contains(repair), "missing {repair}: {error}");
            }
        }
    }

    #[test]
    fn attribute_errors_locate_unicode_and_preserve_namespace_context() {
        let source = svg("\n  <title>caf\u{e9}</title>\n  <rect width='10'\n    onclick='bad'/>");
        let error = rasterize(&source).err().unwrap();
        assert!(
            error.contains("attribute: onclick at line 4, column 5"),
            "{error}"
        );
        let source = svg("<rect xmlns:x='urn:other' x:fill='red'/>");
        let error = rasterize(&source).err().unwrap();
        assert!(error.contains("urn:other"), "{error}");
        let source = svg("<rect fill='red'/>\n  <x:rect xmlns:x='urn:other'/>");
        let error = rasterize(&source).err().unwrap();
        assert!(error.contains("urn:other"), "{error}");
        assert!(error.contains("line 2, column 3"), "{error}");
    }

    #[test]
    fn generation_instruction_example_renders_with_bundled_text() {
        let instructions = include_str!("../../../../../internal/session/instructions.go");
        let source = instructions
            .split_once("~~~svg\n")
            .unwrap()
            .1
            .split_once("\n~~~")
            .unwrap()
            .0;
        let (_, pixels) = render(source).expect("the exact model-facing example must render");
        // the dark text is not just a successful background rectangle.
        assert!(
            pixels
                .data()
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|p| p[0] < 64 && p[1] < 64 && p[2] < 64 && p[3] > 0)
                .count()
                > 100
        );
    }

    #[test]
    fn grouped_presentation_attributes_replace_css_without_losing_color() {
        let source = svg(
            "<g fill='red' font-family='sans-serif' font-size='24'><text x='2' y='30'>Title</text><rect x='80' width='20' height='50' fill='blue'/></g>",
        );
        let (_, pixels) = render(&source).unwrap();
        let colors = pixels.data().as_chunks::<4>().0;
        assert!(
            colors
                .iter()
                .filter(|p| p[0] > 0 && p[2] == 0 && p[3] > 0)
                .count()
                > 100
        );
        assert!(colors.iter().any(|p| p == &[0, 0, 255, 255]));
    }

    #[test]
    fn xml_escapes_work_in_text_but_do_not_bypass_attribute_policy() {
        let source = svg(
            "<g id='files-notes'><text x='2' y='30' font-size='16'>Files &amp; notes &lt;draft&gt;</text></g>",
        );
        let (_, pixels) = render(&source).expect("escaped descriptive labels must render");
        assert!(pixels.data().as_chunks::<4>().0.iter().any(|p| p[3] > 0));
        for value in [
            "files&amp;notes",
            "files&#38;notes",
            "files&#x26;notes",
            "files&#92;notes",
            "files&#64;notes",
            "files&#59;notes",
            "files&#47;notes",
        ] {
            let source = svg(&format!("<g id='{value}'/>"));
            assert_eq!(
                prepare(&source).err().as_deref(),
                Some("Unsupported SVG attribute syntax"),
                "{value}"
            );
        }
    }

    #[test]
    fn reference_detection_keeps_case_insensitive_rejections() {
        for value in [
            "URL(#a)",
            "uRl(#a)",
            "url(https://example.com/a)",
            "curl",
            "\u{e9}URL",
        ] {
            let source = svg(&format!("<rect fill='{value}'/>"));
            assert!(prepare(&source).is_err(), "{value}");
        }
        // only the exact lowercase fragment form is accepted, even when unresolved.
        assert!(prepare(&svg("<rect fill='url(#a)'/>")).is_ok());
        assert!(prepare(&svg("<text font-family='\u{e9}'>Hello</text>")).is_ok());
    }

    #[test]
    fn rejects_active_external_and_disguised_content() {
        for body in [
            "<script/>",
            "<foreignObject/>",
            "<animate/>",
            "<filter/>",
            "<style/>",
            "<use href='#a'/>",
            "<use id='a' href='#a'/>",
            "<SCRIPT/>",
            "<x:rect xmlns:x='urn:other'/>",
            "<rect style='fill:red'/>",
            "<rect xmlns:x='http://www.w3.org/1999/xlink' x:href='#a'/>",
            "<rect fill='url(#a)' xmlns:x='urn:other' x:id='a'/>",
            "<defs><clipPath id='a'><rect clip-path='url(#a)'/></clipPath></defs>",
        ] {
            assert!(rasterize(&svg(body)).is_err(), "{body}");
        }
        for href in [
            "file:///etc/passwd",
            "https://example.com/a",
            "data:image/png;base64,AAAA",
            "relative.png",
        ] {
            assert!(rasterize(&svg(&format!("<image href='{href}'/>"))).is_err());
            assert!(rasterize(&svg(&format!("<rect fill='url({href})'/>"))).is_err());
        }
    }

    #[test]
    fn rejects_malformed_entities_and_resource_limits() {
        for source in [
            "<svg>",
            "<!DOCTYPE svg><svg/>",
            "<!DOCTYPE svg [<!ENTITY a 'x'>]><svg>&a;</svg>",
        ] {
            assert!(rasterize(source).is_err());
        }
        assert!(rasterize(&" ".repeat(MAX_SOURCE + 1)).is_err());
        assert!(rasterize(&svg(&"<g/>".repeat(MAX_NODES))).is_err());
        assert!(
            rasterize(&svg(&format!(
                "{}{}",
                "<g>".repeat(MAX_DEPTH),
                "</g>".repeat(MAX_DEPTH)
            )))
            .is_err()
        );
        assert!(rasterize(&svg(&format!("<path d='{}'/>", "M0 0 ".repeat(MAX_PATH)))).is_err());
    }

    #[test]
    fn rejects_work_that_short_sources_ask() {
        // these drew for nine minutes and half a minute before the limits.
        let many =
            svg(&"<path d='M0 0L99999 0' stroke='black' stroke-dasharray='0.1'/>".repeat(1000));
        assert!(prepare(&many).is_err());
        let few = svg("<path d='M0 0L4900 0' stroke='black' stroke-dasharray='1'/>");
        assert!(prepare(&few).is_ok());
        // a closing segment counts too: twice 30,000 dashes, not once.
        let closed = svg("<path d='M0 0L30000 0L30000 1Z' stroke='black' stroke-dasharray='0.5'/>");
        assert!(prepare(&closed).is_err());
        let text = |len: usize| svg(&format!("<text>{}</text>", "a".repeat(len)));
        assert!(prepare(&text(MAX_TEXT)).is_ok());
        assert!(prepare(&text(MAX_TEXT + 1)).is_err());
        // layout whitespace between elements is not text.
        let spaced = svg(&format!("{}<text>a</text>", " ".repeat(MAX_TEXT + 1)));
        assert!(prepare(&spaced).is_ok());
    }

    #[test]
    fn resolvers_deny_resources_even_without_validation() {
        let options = options();
        for href in [
            "/etc/passwd",
            "https://example.com/image.png",
            "relative.png",
        ] {
            assert!((options.image_href_resolver.resolve_string)(href, &options).is_none());
        }
        assert!(
            (options.image_href_resolver.resolve_data)(
                "image/png",
                Arc::new(vec![0; 32]),
                &options,
            )
            .is_none()
        );
        assert!(options.resources_dir.is_none());
        assert_eq!(options.fontdb.faces().count(), crate::theme::FONTS.len());
    }

    #[test]
    fn dimensions_and_allocations_are_bounded() {
        for (w, h) in [
            (1., 1.),
            (1_000_000., 1.),
            (1., 1_000_000.),
            (999_999., 999_999.),
        ] {
            let (w, h) = raster_size(w, h).unwrap();
            assert!(w <= MAX_SIDE && h <= MAX_SIDE && w * h <= MAX_PIXELS);
        }
        for value in [f32::NAN, f32::INFINITY, 0., -1., 1_000_001.] {
            assert!(raster_size(value, 1.).is_err());
        }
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
