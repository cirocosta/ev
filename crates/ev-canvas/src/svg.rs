//! Draws an SVG tree into a scene: the part of SVG that ev's diagrams
//! use, which is paths filled and stroked in plain colors. Text arrives
//! as paths (`usvg` flattens it).
//!
//! A tree that needs more (a gradient, a clip path, a group drawn as a
//! layer) is refused, and the caller rasterizes it on the CPU.
//!
//! Not every tree that is accepted is drawn right. Coverage is the fill
//! rule of a pixel's summed winding (`shaders/canvas.metal`), which is
//! exact while the windings inside one pixel are a number and the next:
//! every shape that does not touch itself, shapes that overlap, holes.
//! Where windings two apart meet inside a pixel the sum cannot tell them
//! apart: two shapes of one path that touch and run in opposite
//! directions leave a seam a pixel wide, and a contour drawn twice under
//! the even-odd rule leaves a filled pixel where there is none. ev's own
//! diagrams make no such path, and `tests/parity.rs` holds every tile of
//! their fixtures to resvg. SVG from anywhere else may: rasterize that
//! with resvg.

use usvg::tiny_skia_path::Transform;

use crate::scene::{Color, FillRule, Scene};

/// Why a tree cannot be drawn here.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Unsupported {
    /// A group that composes as a layer: opacity, a clip path, a mask, a
    /// filter or a blend mode.
    Layer,
    /// A gradient or a pattern.
    Paint,
    /// A path that asks for edges without anti-aliasing.
    Aliased,
    Image,
}

/// Adds `tree` under `ts` to `scene`. On an error the scene holds a part
/// of the tree: drop it.
pub fn draw(scene: &mut Scene, tree: &usvg::Tree, ts: Transform) -> Result<(), Unsupported> {
    group(scene, tree.root(), ts)
}

fn group(scene: &mut Scene, group: &usvg::Group, ts: Transform) -> Result<(), Unsupported> {
    if group.should_isolate() {
        return Err(Unsupported::Layer);
    }
    for node in group.children() {
        match node {
            usvg::Node::Group(g) => self::group(scene, g, ts)?,
            usvg::Node::Text(text) => self::group(scene, text.flattened(), ts)?,
            usvg::Node::Image(_) => return Err(Unsupported::Image),
            usvg::Node::Path(p) => path(scene, p, ts)?,
        }
    }
    Ok(())
}

fn path(scene: &mut Scene, path: &usvg::Path, ts: Transform) -> Result<(), Unsupported> {
    if !path.is_visible() {
        return Ok(());
    }
    if path.rendering_mode() != usvg::ShapeRendering::GeometricPrecision {
        return Err(Unsupported::Aliased);
    }
    let ts = ts.pre_concat(path.abs_transform());
    let fill = |scene: &mut Scene| {
        let Some(fill) = path.fill() else {
            return Ok(());
        };
        let rule = match fill.rule() {
            usvg::FillRule::NonZero => FillRule::NonZero,
            usvg::FillRule::EvenOdd => FillRule::EvenOdd,
        };
        scene.fill(
            path.data(),
            rule,
            color(fill.paint())?,
            fill.opacity().get(),
            ts,
        );
        Ok(())
    };
    let stroke = |scene: &mut Scene| {
        let Some(stroke) = path.stroke() else {
            return Ok(());
        };
        let color = color(stroke.paint())?;
        scene.stroke(
            path.data(),
            &stroke.to_tiny_skia(),
            color,
            stroke.opacity().get(),
            ts,
        );
        Ok(())
    };
    if path.paint_order() == usvg::PaintOrder::FillAndStroke {
        fill(scene)?;
        stroke(scene)
    } else {
        stroke(scene)?;
        fill(scene)
    }
}

fn color(paint: &usvg::Paint) -> Result<Color, Unsupported> {
    match paint {
        usvg::Paint::Color(c) => Ok(Color::rgba8(c.red, c.green, c.blue, 255)),
        _ => Err(Unsupported::Paint),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(body: &str) -> Result<(), Unsupported> {
        let source = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20">{body}</svg>"#
        );
        let tree = usvg::Tree::from_str(&source, &usvg::Options::default()).unwrap();
        let mut scene = Scene::new(20, 20, Color::TRANSPARENT);
        draw(&mut scene, &tree, Transform::identity())
    }

    #[test]
    fn what_it_cannot_draw_is_refused() {
        let rect = r##"<rect width="9" height="9" fill="#123"/>"##;
        assert_eq!(drawn(rect), Ok(()));
        // a group's opacity applies to its children drawn together
        let layer = format!(r#"<g opacity="0.5">{rect}{rect}</g>"#);
        assert_eq!(drawn(&layer), Err(Unsupported::Layer));
        let clipped = format!(
            r#"<clipPath id="c"><circle r="5"/></clipPath><g clip-path="url(#c)">{rect}</g>"#
        );
        assert_eq!(drawn(&clipped), Err(Unsupported::Layer));
        let gradient = r##"<linearGradient id="g"><stop offset="0" stop-color="#fff"/>
            <stop offset="1" stop-color="#000"/></linearGradient>
            <rect width="9" height="9" fill="url(#g)"/>"##;
        assert_eq!(drawn(gradient), Err(Unsupported::Paint));
        let crisp = r##"<rect width="9" height="9" fill="#123" shape-rendering="crispEdges"/>"##;
        assert_eq!(drawn(crisp), Err(Unsupported::Aliased));
    }
}
