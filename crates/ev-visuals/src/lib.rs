//! Headless preparation of a bounded, resource-free SVG subset.

use resvg::{tiny_skia, usvg};
use std::fmt::Write as _;
use std::sync::{Arc, OnceLock};

pub const MAX_SOURCE: usize = 256 * 1024;
const MAX_NODES: usize = 1024;
const MAX_DEPTH: usize = 32;
const MAX_PATH: usize = 8192;
const MAX_POINTS: usize = 16384;
const MAX_PATH_TOTAL: usize = 32768;
const MAX_SIDE: u32 = 1600;
const MAX_PIXELS: u32 = 2_000_000;
const MAX_SCRATCH: f64 = 32. * 1024. * 1024.;
const MAX_DASHES: f64 = 50_000.;
const MAX_TEXT: usize = 4096;
const SVG_NS: &str = "http://www.w3.org/2000/svg";

type Result<T> = std::result::Result<T, String>;

/// A validated tree, the size it shows at, and the raster that draws it.
pub struct Prepared {
    tree: usvg::Tree,
    pub logical: (f32, f32),
    pub width: u32,
    pub height: u32,
    pub scale: f32,
}

// preparation must reject unsafe layers before any raster allocation or rendering.
#[allow(clippy::cast_precision_loss)] // raster sides never exceed 1600
pub fn prepare(source: &str) -> Result<Prepared> {
    let doc = validate_xml(source)?;
    let tree =
        usvg::Tree::from_xmltree(&doc, &options()).map_err(|e| format!("Invalid SVG: {e}"))?;
    let (w, h) = (tree.size().width(), tree.size().height());
    let root = doc.root_element();
    let sized = ["width", "height"]
        .iter()
        .any(|name| root.attribute(*name).and_then(length).is_some());
    let logical = if sized { (w, h) } else { fill(w, h) };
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

impl Prepared {
    pub fn tree(&self) -> &usvg::Tree {
        &self.tree
    }

    /// The integer canvas dimensions at this exact tree scale, if admissible.
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // checked against MAX_SIDE
    pub fn region_canvas(&self, scale: f32) -> Option<(u32, u32)> {
        if !scale.is_finite() || scale <= 0. {
            return None;
        }
        let side = |side| {
            let pixels = (f64::from(side) * f64::from(scale)).ceil();
            (1. ..=f64::from(MAX_SIDE))
                .contains(&pixels)
                .then_some(pixels as u32)
        };
        let tree = self.tree.size();
        let (w, h) = (side(tree.width())?, side(tree.height())?);
        (w * h <= MAX_PIXELS).then_some((w, h))
    }

    /// Renders an in-bounds crop on the uniformly scaled pixel grid.
    /// `origin` and `size` are integer pixels after applying `scale` to the
    /// tree. The whole canvas (rounded up) must fit the raster limits even
    /// for a tiny crop. The layer-buffer budget is checked before rendering.
    pub fn render_region(
        &self,
        scale: f32,
        origin: (u32, u32),
        size: (u32, u32),
    ) -> Result<tiny_skia::Pixmap> {
        let tree = self.tree();
        if !scale.is_finite() || scale <= 0. {
            return Err("SVG region scale must be positive and finite".into());
        }
        let (width, height) = self
            .region_canvas(scale)
            .ok_or("SVG region full canvas exceeds the raster limits")?;
        let (x, y) = origin;
        let (w, h) = size;
        if w == 0
            || h == 0
            || x.checked_add(w).is_none_or(|right| right > width)
            || y.checked_add(h).is_none_or(|bottom| bottom > height)
        {
            return Err("SVG region crop is empty or outside the full canvas".into());
        }

        let transform = tiny_skia::Transform::from_scale(scale, scale);
        // resvg 0.45.1 uses one clamp for all layers, in their current parent
        // coordinates. It renders the root's children, not the root as a group.
        let canvas = tiny_skia::IntRect::from_xywh(
            -2 * i32::try_from(width).unwrap(),
            -2 * i32::try_from(height).unwrap(),
            5 * width,
            5 * height,
        )
        .unwrap();
        check_nodes(
            tree.root(),
            transform,
            &mut Budget {
                canvas: Some(canvas),
                ..Budget::default()
            },
        )?;

        let mut pixmap =
            tiny_skia::Pixmap::new(width, height).ok_or("SVG raster allocation failed")?;
        resvg::render(tree, transform, &mut pixmap.as_mut());
        if size == (width, height) {
            return Ok(pixmap);
        }
        let crop = tiny_skia::IntRect::from_xywh(
            i32::try_from(x).unwrap(),
            i32::try_from(y).unwrap(),
            w,
            h,
        )
        .unwrap();
        pixmap
            .clone_rect(crop)
            .ok_or("SVG crop allocation failed".into())
    }
}

/// The work a tree asks of the renderer beyond its source size.
#[derive(Default)]
struct Budget {
    scratch: f64,
    dashes: f64,
    // none preserves the overview admission check; some tracks actual rebasing.
    canvas: Option<tiny_skia::IntRect>,
}

fn check_costs(
    group: &usvg::Group,
    transform: tiny_skia::Transform,
    budget: &mut Budget,
) -> Result<()> {
    let mut transform = transform.pre_concat(group.transform());
    if budget.canvas.is_some() && !transform.is_finite() {
        return Err("SVG transform is unrepresentable".into());
    }
    if group.should_isolate() {
        let bbox = group
            .layer_bounding_box()
            .transform(transform)
            .ok_or("SVG layer bounds are unrepresentable")?;
        let padded = charge_layer(bbox, group.clip_path().is_some(), &mut budget.scratch)?;
        if let Some(canvas) = budget.canvas {
            let Some(layer) = padded.intersect(&canvas) else {
                return Ok(()); // resvg skips this subtree, too.
            };
            // match resvg's f32 arithmetic, not just -layer.x/y: cancellation
            // can change the shift when the unclamped origin is far away.
            #[allow(clippy::cast_precision_loss)] // clamped origins are within 4800
            let shift = tiny_skia::Transform::from_translate(
                -(bbox.x() - (bbox.x() - layer.x() as f32)),
                -(bbox.y() - (bbox.y() - layer.y() as f32)),
            );
            transform = shift.pre_concat(transform);
        }
    }
    check_nodes(group, transform, budget)
}

fn check_nodes(
    group: &usvg::Group,
    transform: tiny_skia::Transform,
    budget: &mut Budget,
) -> Result<()> {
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

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // checked bounds and cost
fn charge_layer(
    bbox: tiny_skia::NonZeroRect,
    clipped: bool,
    scratch: &mut f64,
) -> Result<tiny_skia::IntRect> {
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
    tiny_skia::IntRect::from_xywh(x as i32, y as i32, width as u32, height as u32)
        .ok_or("SVG layer bounds are unrepresentable".into())
}

fn options() -> usvg::Options<'static> {
    static FONTDB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    let fontdb = FONTDB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        for font in FONTS {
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

fn validate_xml(source: &str) -> Result<roxmltree::Document<'_>> {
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
            validate_element(node, root, &mut paths).map_err(|error| {
                let position = doc.text_pos_at(node.range().start);
                format!(
                    "line {}, column {} on <{}>: {error}",
                    position.row,
                    position.col,
                    node.tag_name().name()
                )
            })?;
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
            if *paths > MAX_PATH_TOTAL {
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
    if attr.namespace().is_none() && matches!(attr.name(), "aria-label" | "role") {
        // accessibility metadata does not participate in painting or references
        return if attr.value().len() <= MAX_TEXT {
            Ok(())
        } else {
            Err("SVG accessibility metadata exceeds the 4 KiB limit".into())
        };
    }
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
    let limit = match attr.name() {
        "points" => MAX_POINTS,
        "stroke-dasharray" => 256,
        _ => MAX_PATH,
    };
    if value.len() > limit {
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

/// The same bundled font faces used by the native viewer.
const FONTS: [&[u8]; 6] = [
    ev_fonts::SANS_REGULAR,
    ev_fonts::SANS_MEDIUM,
    ev_fonts::SANS_SEMIBOLD,
    ev_fonts::SANS_ITALIC,
    ev_fonts::MONO_REGULAR,
    ev_fonts::MONO_MEDIUM,
];

/// Validate exactly what preparation accepts, without allocating a raster.
pub fn validate(source: &str) -> Result<()> {
    prepare(source).map(|_| ())
}

/// A positive pixel length, with or without the `px` suffix.
pub fn length(value: &str) -> Option<f32> {
    let value = value.trim();
    value
        .strip_suffix("px")
        .unwrap_or(value)
        .parse::<f32>()
        .ok()
        .filter(|n| n.is_finite() && *n > 0.)
}

/// The logical size of a view box without an explicit pixel size.
pub fn fill(width: f32, height: f32) -> (f32, f32) {
    (800., 800. * height / width)
}
#[cfg(test)]
mod tests {
    use super::*;

    fn svg(body: &str) -> String {
        format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="50">{body}</svg>"#)
    }

    fn render(source: &str) -> Result<((f32, f32), tiny_skia::Pixmap)> {
        let prepared = prepare(source)?;
        let mut pixels = tiny_skia::Pixmap::new(prepared.width, prepared.height)
            .ok_or("SVG test allocation failed")?;
        resvg::render(
            &prepared.tree,
            tiny_skia::Transform::from_scale(prepared.scale, prepared.scale),
            &mut pixels.as_mut(),
        );
        Ok((prepared.logical, pixels))
    }

    #[test]
    fn region_preflight_rebases_children_from_the_clamped_parent_origin() {
        for x in [-290, 20] {
            let prepared = prepare(&svg(&format!(
                "<g opacity='0.5'><rect x='-300' width='350' height='10'/>
                <g opacity='0.5' transform='translate({x} 0)'>
                    <g opacity='0.5'><rect width='10' height='10'/></g>
                </g></g>"
            )))
            .unwrap();
            let mut budget = Budget {
                canvas: tiny_skia::IntRect::from_xywh(-200, -100, 500, 250),
                ..Budget::default()
            };
            check_nodes(
                prepared.tree().root(),
                tiny_skia::Transform::identity(),
                &mut budget,
            )
            .unwrap();
            // Both nested layers are visited: at -290 the child would be
            // disjoint without rebasing, and at 20 it would be disjoint if
            // rebased from the parent's unclamped left edge (-302).
            let expected = f64::from((354 * 14 + 2 * 14 * 14) * 4);
            assert!(
                (budget.scratch - expected).abs() < f64::EPSILON,
                "x={x}: {}",
                budget.scratch
            );
        }
    }

    #[test]
    fn region_preflight_skips_children_of_a_disjoint_layer() {
        let prepared = prepare(&svg("<g opacity='0.5' transform='translate(-300 0)'>
                <g opacity='0.5'><rect width='10' height='10'/></g>
            </g>"))
        .unwrap();
        let mut budget = Budget {
            canvas: tiny_skia::IntRect::from_xywh(-200, -100, 500, 250),
            ..Budget::default()
        };
        check_nodes(
            prepared.tree().root(),
            tiny_skia::Transform::identity(),
            &mut budget,
        )
        .unwrap();
        // Charge the unclamped parent, but resvg never visits its child.
        assert!((budget.scratch - f64::from(14 * 14 * 4)).abs() < f64::EPSILON);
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
            let error = prepare(&source).err().expect("CSS must stay rejected");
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
        let error = prepare(&source).err().unwrap();
        assert!(
            error.contains("attribute: onclick at line 4, column 5"),
            "{error}"
        );
        let source = svg("<rect xmlns:x='urn:other' x:fill='red'/>");
        let error = prepare(&source).err().unwrap();
        assert!(error.contains("urn:other"), "{error}");
        let source = svg("<rect fill='red'/>\n  <x:rect xmlns:x='urn:other'/>");
        let error = prepare(&source).err().unwrap();
        assert!(error.contains("urn:other"), "{error}");
        assert!(error.contains("line 2, column 3"), "{error}");
    }

    #[test]
    fn generation_instruction_example_renders_with_bundled_text() {
        let instructions = include_str!("../../ev-session/prompts/system.md");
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
            let error = prepare(&source)
                .err()
                .expect("escaped attributes must stay rejected");
            assert!(
                error.contains("Unsupported SVG attribute syntax"),
                "{value}: {error}"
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
    fn preparation_exposes_viewer_dimensions_without_a_raster() {
        let prepared = prepare(&svg("<text x='2' y='30'>Hello</text>")).unwrap();
        assert_eq!(prepared.logical, (100., 50.));
        assert_eq!((prepared.width, prepared.height), (200, 100));
        assert_eq!(prepared.scale, 2.);
        assert!(!prepared.tree.root().children().is_empty());
        let source = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 400 100'/>";
        assert_eq!(prepare(source).unwrap().logical, (800., 200.));
        assert!(validate(source).is_ok());
    }

    #[test]
    fn diagnostics_locate_the_offending_element() {
        let source = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 100 50'>\n  <rect style='fill:red'/>\n</svg>";
        let error = validate(source).err().unwrap();
        assert!(error.contains("line 2, column 3"), "{error}");
        assert!(error.contains("<rect>"), "{error}");
        assert!(error.contains("presentation attributes"), "{error}");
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
            include_str!("../tests/svg/small-diagram.svg"),
            include_str!("../tests/svg/medium-chart.svg"),
            include_str!("../tests/svg/complex-illustration.svg"),
        ] {
            assert!(prepare(source).is_ok());
        }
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
            assert!(validate(&svg(body)).is_err(), "{body}");
        }
        for href in [
            "file:///etc/passwd",
            "https://example.com/a",
            "data:image/png;base64,AAAA",
            "relative.png",
        ] {
            assert!(validate(&svg(&format!("<image href='{href}'/>"))).is_err());
            assert!(validate(&svg(&format!("<rect fill='url({href})'/>"))).is_err());
        }
    }

    #[test]
    fn rejects_malformed_entities_and_resource_limits() {
        for source in [
            "<svg>",
            "<!DOCTYPE svg><svg/>",
            "<!DOCTYPE svg [<!ENTITY a 'x'>]><svg>&a;</svg>",
        ] {
            assert!(validate(source).is_err());
        }
        assert!(validate(&" ".repeat(MAX_SOURCE + 1)).is_err());
        assert!(validate(&svg(&"<g/>".repeat(MAX_NODES))).is_err());
        assert!(
            validate(&svg(&format!(
                "{}{}",
                "<g>".repeat(MAX_DEPTH),
                "</g>".repeat(MAX_DEPTH)
            )))
            .is_err()
        );
        assert!(validate(&svg(&format!("<path d='{}'/>", "M0 0 ".repeat(MAX_PATH)))).is_err());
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
        assert_eq!(options.fontdb.faces().count(), FONTS.len());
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
}
