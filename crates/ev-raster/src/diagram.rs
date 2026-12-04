//! Mermaid diagrams as tiles.
//!
//! `ev-mermaid` parses and lays a diagram out into a [`Scene`]: boxes,
//! paths and lines of text in diagram units, with colors named by role. A
//! diagram near the input limits is hundreds of millions of pixels, so it
//! is never one picture: [`Themed::tile`] rasterizes one square of a grid of
//! [`TILE`] device pixels, boxes, lines and text together, and the
//! application asks only for the tiles near the view.
//!
//! The steps, each a worker's job:
//!
//! 1. [`layout`]: parse and lay out with the viewer's fonts; a source that
//!    does not parse fails with the line and the reason, and the
//!    application shows the source with that message.
//! 2. [`Diagram::grid`]: how many tiles a diagram has at a scale.
//! 3. [`Themed::tile`]: the pixels of one tile in one set of [`Colors`].
//!    The scene is turned into an SVG tree once per theme, on the first
//!    tile asked of it, and every tile renders from that tree with its own
//!    offset, so tiles meet exactly.
//!
//! A theme switch is a new [`Colors`], hence new tile keys; the old tiles
//! keep showing until the new ones are ready.

use std::fmt::Write as _;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, OnceLock};

use ev_mermaid::{Anchor, Font, Item, Paint, Role, Scene, Seg, Stroke, Weight};
use resvg::{tiny_skia, usvg};

use crate::fonts::{self, PlexMeasure};
use crate::{Color, Raster};

/// The side of a tile, in device pixels.
pub const TILE: u32 = 512;

/// The most device pixels a side of a diagram's grid has: what one image
/// coordinate holds, and far past any diagram the input limits allow.
const MAX_SIDE: f32 = 1_000_000.0;

/// The colors of every role a diagram draws with, from the viewer's
/// palette.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub struct Colors([Color; 15]);

const ROLES: [Role; 15] = [
    Role::Canvas,
    Role::Text,
    Role::Muted,
    Role::Line,
    Role::Surface,
    Role::SurfaceAlt,
    Role::Border,
    Role::Command,
    Role::Event,
    Role::ReadModel,
    Role::Processor,
    Role::Task,
    Role::TaskActive,
    Role::TaskDone,
    Role::Critical,
];

fn index(role: Role) -> usize {
    ROLES.iter().position(|r| *r == role).unwrap_or(0)
}

impl Colors {
    /// Colors from a function of the role: the application maps its
    /// theme's slots.
    pub fn new(mut color: impl FnMut(Role) -> Color) -> Self {
        Self(ROLES.map(&mut color))
    }

    pub fn get(&self, role: Role) -> Color {
        self.0[index(role)]
    }

    /// The viewer's dark palette.
    pub fn dark() -> Self {
        Self::new(|role| match role {
            Role::Canvas => Color::rgb(0x16, 0x15, 0x14),
            Role::Text => Color::rgb(0xe8, 0xe6, 0xe1),
            Role::Muted | Role::TaskDone => Color::rgb(0x9d, 0x99, 0x90),
            Role::Line => Color::rgb(0xb4, 0xb0, 0xa8),
            Role::Surface => Color::rgb(0x24, 0x23, 0x21),
            Role::SurfaceAlt => Color::rgb(0x2f, 0x2d, 0x2a),
            Role::Border => Color::rgb(0x45, 0x42, 0x3e),
            Role::Command | Role::Critical => Color::rgb(0xee, 0x8f, 0x86),
            Role::Event => Color::rgb(0xdc, 0xa5, 0x5c),
            Role::ReadModel => Color::rgb(0x86, 0xc7, 0x9a),
            Role::Processor => Color::rgb(0xb3, 0x9d, 0xdb),
            Role::Task => Color::rgb(0x8a, 0xb4, 0xf8),
            Role::TaskActive => Color::rgb(0x4c, 0x8d, 0xff),
        })
    }

    /// The viewer's light palette.
    pub fn light() -> Self {
        Self::new(|role| match role {
            Role::Canvas => Color::rgb(0xfa, 0xf9, 0xf7),
            Role::Text => Color::rgb(0x1f, 0x1d, 0x1a),
            Role::Muted | Role::TaskDone => Color::rgb(0x6b, 0x66, 0x5e),
            Role::Line => Color::rgb(0x55, 0x51, 0x4a),
            Role::Surface => Color::rgb(0xff, 0xff, 0xff),
            Role::SurfaceAlt => Color::rgb(0xf0, 0xee, 0xe9),
            Role::Border => Color::rgb(0xd0, 0xcc, 0xc3),
            Role::Command | Role::Critical => Color::rgb(0xc9, 0x3b, 0x30),
            Role::Event => Color::rgb(0xa8, 0x68, 0x12),
            Role::ReadModel => Color::rgb(0x27, 0x7d, 0x4b),
            Role::Processor => Color::rgb(0x6b, 0x4f, 0xb3),
            Role::Task => Color::rgb(0x2a, 0x62, 0xc4),
            Role::TaskActive => Color::rgb(0x1a, 0x56, 0xdb),
        })
    }

    /// Uses the host's background for the canvas and edge-label patches.
    #[must_use]
    pub fn with_canvas(mut self, canvas: Color) -> Self {
        self.0[index(Role::Canvas)] = canvas;
        self
    }

    /// A number that differs when any color does: a part of a tile's key.
    pub fn id(&self) -> u64 {
        let mut hasher = std::hash::DefaultHasher::new();
        self.hash(&mut hasher);
        hasher.finish()
    }
}

/// The product's limits for a diagram in a document preview: 16 KiB and
/// 768 structural marks (newlines, `;`, `-`, `[`, `(`, `{`). Past either,
/// the source shows instead of the diagram. A feed answer is held only to
/// `ev-mermaid`'s own limits, which `layout` enforces.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PreviewLimits {
    pub max_bytes: usize,
    pub max_marks: usize,
}

impl Default for PreviewLimits {
    fn default() -> Self {
        Self {
            max_bytes: 16 * 1024,
            max_marks: 768,
        }
    }
}

impl PreviewLimits {
    /// Whether `source` is within the limits, or why not.
    pub fn check(&self, source: &str) -> Result<(), String> {
        if source.len() > self.max_bytes {
            return Err(format!(
                "the diagram is longer than {} bytes",
                self.max_bytes
            ));
        }
        let marks = source
            .bytes()
            .filter(|b| matches!(b, b'\n' | b';' | b'-' | b'[' | b'(' | b'{'))
            .count();
        if marks > self.max_marks {
            return Err(format!(
                "the diagram has more than {} structural marks",
                self.max_marks
            ));
        }
        Ok(())
    }
}

/// What a diagram's source view shows: at most 8 KiB and 128 lines, and
/// whether it was cut (the viewer then says it shows an excerpt).
pub fn excerpt(source: &str) -> (&str, bool) {
    const BYTES: usize = 8 * 1024;
    const LINES: usize = 128;
    let mut end = source.len().min(BYTES);
    while !source.is_char_boundary(end) {
        end -= 1;
    }
    if let Some((at, _)) = source.match_indices('\n').nth(LINES - 1)
        && at < end
    {
        end = at;
    }
    (&source[..end], end < source.len())
}

/// A laid out diagram: its scene, which is plain data and cheap to share.
#[derive(Debug)]
pub struct Diagram {
    scene: Scene,
}

/// Parses and lays out `source` with the viewer's fonts. Pure CPU work for
/// a worker. A source that does not parse gives `ev-mermaid`'s message,
/// with the line, such as `line 3: unsupported or malformed edge`.
pub fn layout(source: &str) -> Result<Diagram, String> {
    let diagram = ev_mermaid::parse(source).map_err(|e| e.to_string())?;
    let scene = diagram.layout(&PlexMeasure);
    if !(scene.width.is_finite() && scene.height.is_finite())
        || scene.width < 1.0
        || scene.height < 1.0
    {
        return Err("the diagram has no size".to_string());
    }
    Ok(Diagram { scene })
}

/// The tiles of a diagram at one scale.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Grid {
    /// The diagram's size in device pixels.
    pub width: u32,
    pub height: u32,
    pub cols: u32,
    pub rows: u32,
}

impl Grid {
    /// The pixels tile (`col`, `row`) covers: x, y, width, height from the
    /// diagram's corner. Edge tiles are smaller; none for a tile outside.
    pub fn tile(&self, col: u32, row: u32) -> Option<(u32, u32, u32, u32)> {
        if col >= self.cols || row >= self.rows {
            return None;
        }
        let (x, y) = (col * TILE, row * TILE);
        Some((x, y, TILE.min(self.width - x), TILE.min(self.height - y)))
    }

    /// The tiles that meet `view` (x0, y0, x1, y1 in device pixels from the
    /// diagram's corner) grown by `ahead` pixels on every side, row by row.
    pub fn near(&self, view: [f32; 4], ahead: f32) -> impl Iterator<Item = (u32, u32)> + use<> {
        let grid = *self;
        let span = move |lo: f32, hi: f32, count: u32| {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let first = ((lo - ahead).max(0.0) / TILE as f32).floor() as u32;
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let last = (((hi + ahead).max(0.0) / TILE as f32).ceil() as u32).min(count);
            first..last
        };
        let cols = span(view[0], view[2], grid.cols);
        let rows = span(view[1], view[3], grid.rows);
        rows.flat_map(move |row| cols.clone().map(move |col| (col, row)))
    }
}

impl Diagram {
    /// The size in diagram units: points at scale 1.
    pub fn size(&self) -> (f32, f32) {
        (self.scene.width, self.scene.height)
    }

    /// The tile grid at `per_unit` device pixels per diagram unit.
    pub fn grid(&self, per_unit: f32) -> Grid {
        let side = |units: f32| -> u32 {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let px = (units * per_unit).ceil().clamp(1.0, MAX_SIDE) as u32;
            px
        };
        let (width, height) = (side(self.scene.width), side(self.scene.height));
        Grid {
            width,
            height,
            cols: width.div_ceil(TILE),
            rows: height.div_ceil(TILE),
        }
    }

    /// The same diagram in `colors`: share it among the tiles of one theme.
    pub fn themed(self: &Arc<Self>, colors: Colors) -> Arc<Themed> {
        Arc::new(Themed {
            diagram: Arc::clone(self),
            colors,
            tree: OnceLock::new(),
        })
    }
}

/// A diagram in one set of colors, which rasterizes tiles.
pub struct Themed {
    diagram: Arc<Diagram>,
    colors: Colors,
    tree: OnceLock<Result<usvg::Tree, String>>,
}

impl Themed {
    pub fn colors(&self) -> &Colors {
        &self.colors
    }

    fn tree(&self) -> Result<&usvg::Tree, String> {
        self.tree
            .get_or_init(|| {
                let svg = to_svg(&self.diagram.scene, &self.colors);
                let options = usvg::Options {
                    font_family: fonts::SANS.into(),
                    fontdb: fonts::database(),
                    ..usvg::Options::default()
                };
                usvg::Tree::from_str(&svg, &options)
                    .map_err(|e| format!("the diagram cannot be drawn: {e}"))
            })
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Rasterizes tile (`col`, `row`) of the grid at `per_unit`: opaque,
    /// in premultiplied alpha, `TILE` pixels square or less at the edges.
    pub fn tile(&self, per_unit: f32, col: u32, row: u32) -> Result<Raster, String> {
        let grid = self.diagram.grid(per_unit);
        let (x, y, width, height) = grid
            .tile(col, row)
            .ok_or("the tile is outside the diagram")?;
        let tree = self.tree()?;
        let mut pixmap = tiny_skia::Pixmap::new(width, height).ok_or("tile allocation failed")?;
        #[allow(clippy::cast_precision_loss)] // tile origins are far below 2^24
        let transform =
            tiny_skia::Transform::from_row(per_unit, 0.0, 0.0, per_unit, -(x as f32), -(y as f32));
        resvg::render(tree, transform, &mut pixmap.as_mut());
        Ok(Raster {
            width,
            height,
            rgba: pixmap.take(),
            premultiplied: true,
        })
    }
}

fn rgb(c: Color) -> String {
    format!("rgb({},{},{})", c.r, c.g, c.b)
}

fn alpha(c: Color) -> f32 {
    f32::from(c.a) / 255.0
}

fn fill_attrs(out: &mut String, fill: Option<Paint>, colors: &Colors) {
    match fill {
        Some(paint) => {
            let c = colors.get(paint.role);
            let _ = write!(
                out,
                r#" fill="{}" fill-opacity="{}""#,
                rgb(c),
                alpha(c) * paint.alpha
            );
        }
        None => out.push_str(r#" fill="none""#),
    }
}

fn stroke_attrs(out: &mut String, stroke: Option<Stroke>, colors: &Colors) {
    if let Some(s) = stroke {
        let c = colors.get(s.role);
        let _ = write!(
            out,
            r#" stroke="{}" stroke-opacity="{}" stroke-width="{}""#,
            rgb(c),
            alpha(c),
            s.width
        );
        if let Some((dash, gap)) = s.dash {
            let _ = write!(out, r#" stroke-dasharray="{dash} {gap}""#);
        }
    }
}

fn path_data(segs: &[Seg]) -> String {
    let mut d = String::new();
    for seg in segs {
        let _ = match seg {
            Seg::Move(p) => write!(d, "M{},{} ", p.x, p.y),
            Seg::Line(p) => write!(d, "L{},{} ", p.x, p.y),
            Seg::Cubic(a, b, c) => write!(d, "C{},{} {},{} {},{} ", a.x, a.y, b.x, b.y, c.x, c.y),
            Seg::Close => write!(d, "Z "),
        };
    }
    d
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\t'
            | '\n'
            | '\r'
            | '\u{20}'..='\u{d7ff}'
            | '\u{e000}'..='\u{fffd}'
            | '\u{10000}'..='\u{10ffff}' => {
                out.push(ch);
            }
            // forbidden in XML 1.0
            _ => out.push('\u{fffd}'),
        }
    }
    out
}

/// The scene as an SVG document in `colors`, on the canvas color.
fn to_svg(scene: &Scene, colors: &Colors) -> String {
    let (w, h) = (scene.width, scene.height);
    let canvas = colors.get(Role::Canvas);
    let mut out = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}" font-family="{}" stroke-linecap="round"><rect width="{bw}" height="{bh}" fill="{}" fill-opacity="{}"/>"#,
        fonts::SANS,
        rgb(canvas),
        alpha(canvas),
        // past the size, so the last, partial pixel of a grid is opaque too
        bw = w + 2.0,
        bh = h + 2.0,
    );
    for item in &scene.items {
        match item {
            Item::Rect {
                x,
                y,
                w,
                h,
                radius,
                fill,
                stroke,
            } => {
                let _ = write!(
                    out,
                    r#"<rect x="{x}" y="{y}" width="{w}" height="{h}" rx="{radius}""#
                );
                fill_attrs(&mut out, *fill, colors);
                stroke_attrs(&mut out, *stroke, colors);
                out.push_str("/>");
            }
            Item::Path { segs, fill, stroke } => {
                let _ = write!(out, r#"<path d="{}""#, path_data(segs));
                fill_attrs(&mut out, *fill, colors);
                stroke_attrs(&mut out, *stroke, colors);
                out.push_str("/>");
            }
            Item::Text {
                x,
                y,
                text,
                font,
                role,
                anchor,
            } => write_text(
                &mut out,
                (*x, *y),
                text,
                *font,
                (colors.get(*role), *anchor),
            ),
        }
    }
    out + "</svg>"
}

fn write_text(
    out: &mut String,
    (x, y): (f32, f32),
    text: &str,
    font: Font,
    (color, anchor): (Color, Anchor),
) {
    let weight = match font.weight {
        Weight::Regular => 400,
        Weight::Medium => 500,
        Weight::Semibold => 600,
    };
    let anchor = match anchor {
        Anchor::Start => "start",
        Anchor::Middle => "middle",
    };
    let family = if font.mono { fonts::MONO } else { fonts::SANS };
    let style = if font.italic { "italic" } else { "normal" };
    let _ = write!(
        out,
        r#"<text x="{x}" y="{y}" dominant-baseline="central" text-anchor="{anchor}" font-family="{family}" font-style="{style}" font-size="{}" font-weight="{weight}" fill="{}" fill-opacity="{}" xml:space="preserve">{}</text>"#,
        font.size,
        rgb(color),
        alpha(color),
        escape(text)
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn diagram(source: &str) -> Arc<Diagram> {
        Arc::new(layout(source).unwrap_or_else(|e| panic!("{source}: {e}")))
    }

    /// One source per kind `ev-mermaid` draws.
    const KINDS: [(&str, &str); 8] = [
        (
            "flowchart",
            "flowchart LR\n    A[\"Client\"] --> B{\"Server?\"}\n    B -->|yes| C(Done)\n    B -->|no| A\n",
        ),
        (
            "sequence",
            "sequenceDiagram\n    participant A as Alice\n    participant B as Bob\n    A->>B: Hello\n    B-->>A: Hi\n    Note over A,B: a note\n",
        ),
        (
            "state",
            "stateDiagram-v2\n    [*] --> Idle\n    Idle --> Running: start\n    Running --> Idle: stop\n    Running --> [*]\n",
        ),
        (
            "er",
            "erDiagram\n    CUSTOMER ||--o{ ORDER : places\n    ORDER ||--|{ LINE : contains\n    CUSTOMER {\n        string name\n    }\n",
        ),
        (
            "class",
            "classDiagram\n    class Animal {\n        +String name\n        +eat()\n    }\n    class Dog\n    Animal <|-- Dog\n",
        ),
        (
            "eventmodeling",
            include_str!("../../ev-mermaid/tests/examples/eventmodeling-data.mmd"),
        ),
        (
            "gantt",
            include_str!("../../ev-mermaid/tests/examples/gantt-project.mmd"),
        ),
        (
            "swimlane",
            include_str!("../../ev-mermaid/tests/examples/swimlane-approval.mmd"),
        ),
    ];

    fn ink(raster: &Raster, canvas: Color) -> usize {
        raster
            .rgba
            .chunks_exact(4)
            .filter(|p| {
                p[0].abs_diff(canvas.r) > 3
                    || p[1].abs_diff(canvas.g) > 3
                    || p[2].abs_diff(canvas.b) > 3
            })
            .count()
    }

    #[test]
    fn every_kind_lays_out_and_rasterizes_to_non_empty_tiles_in_both_themes() {
        for (kind, source) in KINDS {
            let diagram = diagram(source);
            let (w, h) = diagram.size();
            assert!(w > 20.0 && h > 20.0, "{kind}: {w}x{h}");
            for colors in [Colors::light(), Colors::dark()] {
                let themed = diagram.themed(colors);
                let grid = diagram.grid(1.0);
                let mut inked = 0;
                for row in 0..grid.rows {
                    for col in 0..grid.cols {
                        let tile = themed
                            .tile(1.0, col, row)
                            .unwrap_or_else(|e| panic!("{kind}: {e}"));
                        let (_, _, tw, th) = grid.tile(col, row).unwrap();
                        assert_eq!((tile.width, tile.height), (tw, th), "{kind}");
                        assert!(tile.premultiplied && tile.rgba.len() == (tw * th * 4) as usize);
                        // the canvas is opaque
                        assert!(tile.rgba.chunks_exact(4).all(|p| p[3] == 255), "{kind}");
                        inked += ink(&tile, colors.get(Role::Canvas));
                    }
                }
                assert!(
                    inked > 200,
                    "{kind}: only {inked} pixels differ from the canvas"
                );
            }
        }
    }

    #[test]
    fn canvas_override_colors_the_background_and_edge_label_patch() {
        let diagram = diagram(KINDS[0].1);
        let canvas = Color::rgb(1, 2, 3);
        for (base, original) in [
            (Colors::light(), Color::rgb(250, 249, 247)),
            (Colors::dark(), Color::rgb(22, 21, 20)),
        ] {
            let colors = base.with_canvas(canvas);
            assert_ne!(base.id(), colors.id());
            for role in ROLES {
                let expected = if role == Role::Canvas {
                    canvas
                } else {
                    base.get(role)
                };
                assert_eq!(colors.get(role), expected);
            }
            assert_eq!(base.get(Role::Canvas), original);
            let svg = to_svg(&diagram.scene, &colors);
            assert!(svg.matches(r#"fill="rgb(1,2,3)" fill-opacity="1""#).count() > 1);
        }
    }

    #[test]
    fn a_parse_error_is_a_failure_with_the_line_and_reason() {
        let error = layout("flowchart LR\n    A --> B\n    this is not an edge ???\n").unwrap_err();
        assert!(error.starts_with("line 3:"), "{error}");
        let error = layout("pie\n  title A\n").unwrap_err();
        assert!(error.contains("pie diagrams are not supported"), "{error}");
        assert!(layout("").is_err());
        let huge = format!("flowchart LR\n{}", "    A --> B\n".repeat(6000));
        assert!(
            layout(&huge)
                .unwrap_err()
                .contains("longer than 50000 bytes")
        );
    }

    #[test]
    fn a_large_diagram_has_several_tiles_and_only_the_asked_ones_are_made() {
        // a chain of 120 nodes laid out top to bottom
        let mut source = String::from("flowchart TD\n");
        for n in 0..120 {
            let _ = writeln!(
                source,
                "    N{n}[\"Step number {n} of the pipeline\"] --> N{}",
                n + 1
            );
        }
        let diagram = diagram(&source);
        let grid = diagram.grid(2.0);
        assert!(grid.cols * grid.rows >= 12, "{grid:?}");
        assert_eq!(grid.cols, grid.width.div_ceil(TILE));
        // the view shows the top 500 pixels: only those tiles are near it
        let view = [0.0, 0.0, grid.width as f32, 500.0];
        let near: Vec<(u32, u32)> = grid.near(view, 0.0).collect();
        assert!(
            near.len() < (grid.cols * grid.rows) as usize / 2,
            "{} of {}",
            near.len(),
            grid.cols * grid.rows
        );
        assert!(near.iter().all(|&(_, row)| row == 0));
        // 256 px ahead pulls in the second row
        let ahead: Vec<_> = grid.near(view, 256.0).collect();
        assert!(ahead.iter().any(|&(_, row)| row == 1) && ahead.len() > near.len());
        let themed = diagram.themed(Colors::dark());
        let tile = themed.tile(2.0, 0, 0).unwrap();
        let (_, _, w, h) = grid.tile(0, 0).unwrap();
        assert_eq!((tile.width, tile.height), (w, h.min(TILE)));
        assert_eq!(tile.height, TILE, "a tall diagram has full rows");
        assert!(themed.tile(2.0, grid.cols, 0).is_err(), "outside the grid");
        // the edge tiles are the remainder
        let (x, y, w, h) = grid.tile(grid.cols - 1, grid.rows - 1).unwrap();
        assert_eq!((x + w, y + h), (grid.width, grid.height));
    }

    #[test]
    fn neighboring_tiles_meet_without_a_seam() {
        // a wide line crossing the border between two tiles
        let diagram = diagram(
            "flowchart LR\n    A[\"A fairly wide label so the box crosses a tile border and more\"] --> B[\"Another equally long label for the second box here\"]\n",
        );
        let grid = diagram.grid(2.0);
        assert!(grid.cols >= 2, "{grid:?}");
        let themed = diagram.themed(Colors::light());
        let (a, b) = (
            themed.tile(2.0, 0, 0).unwrap(),
            themed.tile(2.0, 1, 0).unwrap(),
        );
        // the last column of tile 0 and the first of tile 1 are neighbors in the diagram:
        // both come from one tree and one transform, so rendering tile 0 with
        // a different origin must agree with the shared pixels
        let shifted = {
            let tree = themed.tree().unwrap();
            let mut pixmap = tiny_skia::Pixmap::new(2 * TILE, 8).unwrap();
            resvg::render(
                tree,
                tiny_skia::Transform::from_scale(2.0, 2.0),
                &mut pixmap.as_mut(),
            );
            pixmap
        };
        for y in 0..8usize {
            let whole = |x: usize| &shifted.data()[(y * (2 * TILE as usize) + x) * 4..][..4];
            let left = &a.rgba[(y * TILE as usize + (TILE as usize - 1)) * 4..][..4];
            let right = &b.rgba[(y * b.width as usize) * 4..][..4];
            assert_eq!(whole(TILE as usize - 1), left, "row {y}");
            assert_eq!(whole(TILE as usize), right, "row {y}");
        }
    }

    #[test]
    fn themes_differ_and_ids_follow_the_colors() {
        let diagram = diagram(KINDS[0].1);
        let (light, dark) = (Colors::light(), Colors::dark());
        assert_ne!(light.id(), dark.id());
        assert_eq!(light.id(), Colors::light().id());
        let a = diagram.themed(light).tile(1.0, 0, 0).unwrap();
        let b = diagram.themed(dark).tile(1.0, 0, 0).unwrap();
        assert_ne!(a.rgba, b.rgba);
        assert_eq!(&a.rgba[..3], [0xfa, 0xf9, 0xf7], "the light canvas");
        assert_eq!(&b.rgba[..3], [0x16, 0x15, 0x14], "the dark canvas");
        // the palette comes from the application
        let custom = Colors::new(|role| {
            if role == Role::Canvas {
                Color::rgb(1, 2, 3)
            } else {
                Colors::dark().get(role)
            }
        });
        let c = diagram.themed(custom).tile(1.0, 0, 0).unwrap();
        assert_eq!(&c.rgba[..3], [1, 2, 3]);
    }

    #[test]
    fn preview_limits_and_excerpts() {
        let limits = PreviewLimits::default();
        assert!(limits.check("flowchart LR\n A --> B").is_ok());
        assert!(
            limits
                .check(&"x".repeat(16 * 1024 + 1))
                .unwrap_err()
                .contains("16384")
        );
        assert!(
            limits
                .check(&"A-->B;\n".repeat(200))
                .unwrap_err()
                .contains("768")
        );
        let (short, cut) = excerpt("a\nb\nc");
        assert_eq!((short, cut), ("a\nb\nc", false));
        let long = "line\n".repeat(300);
        let (shown, cut) = excerpt(&long);
        assert!(cut && shown.lines().count() <= 128);
        let wide = "é".repeat(8000);
        let (shown, cut) = excerpt(&wide);
        assert!(cut && shown.len() <= 8 * 1024);
    }

    #[test]
    fn text_with_markup_characters_is_escaped() {
        let scene = Scene {
            width: 100.0,
            height: 40.0,
            items: vec![Item::Text {
                x: 5.0,
                y: 20.0,
                text: "a < b & c \u{1}".into(),
                font: Font::sans(12.0, Weight::Regular),
                role: Role::Text,
                anchor: Anchor::Start,
            }],
        };
        let svg = to_svg(&scene, &Colors::dark());
        assert!(svg.contains("a &lt; b &amp; c \u{fffd}"));
        assert!(usvg::Tree::from_str(&svg, &usvg::Options::default()).is_ok());
    }
}
