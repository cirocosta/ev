//! Image-pixel geometry shared by the editor and its lossless export.
//!
//! One model feeds both renderers: [`Shape::segments`] is the only source of
//! stroke geometry, so what the window paints and what the export rasterizes
//! cannot drift apart.

use std::io::{Cursor, Write};
use std::sync::Arc;

use image::{ImageEncoder as _, RgbaImage};
use resvg::tiny_skia;

pub const MAX_SHAPES: usize = 256;
/// The drawn segments a sheet may hold: each costs a path op per frame.
pub const MAX_SEGMENTS: usize = 24_000;
/// The points one freehand stroke keeps; denser input adds nothing visible.
pub const MAX_POINTS: usize = 1024;
/// The bytes one label keeps.
pub const MAX_TEXT: usize = 512;
/// How tall a label's box is per pixel of size: the face's ascent and
/// descent reach past its em square, and a press must reach them too.
pub const LABEL_LINE: f32 = 1.3;
/// The closest two kept points of a stroke may be, in image pixels.
pub const POINT_GAP: f32 = 1.5;
const MAX_BYTES: usize = 8 << 20;
const MAX_PIXELS: u64 = 16_000_000;
pub const MAX_SIDE: u32 = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    /// Not a mark: selects, moves and resizes what is already drawn.
    Select,
    Arrow,
    Rectangle,
    Ellipse,
    Line,
    Freehand,
    Text,
}

impl Tool {
    /// The tools that draw, in toolbar order.
    pub const DRAWING: [Tool; 6] = [
        Tool::Arrow,
        Tool::Rectangle,
        Tool::Ellipse,
        Tool::Line,
        Tool::Freehand,
        Tool::Text,
    ];

    /// Every tool a reader can pick, in toolbar order.
    pub const ALL: [Tool; 7] = [
        Tool::Select,
        Tool::Arrow,
        Tool::Rectangle,
        Tool::Ellipse,
        Tool::Line,
        Tool::Freehand,
        Tool::Text,
    ];

    /// The key that picks the tool, for tooltips and tests.
    pub fn key(self) -> char {
        match self {
            Self::Select => 'v',
            Self::Arrow => 'a',
            Self::Rectangle => 'r',
            Self::Ellipse => 'e',
            Self::Line => 'l',
            Self::Freehand => 'p',
            Self::Text => 't',
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    Red,
    Blue,
    Yellow,
    Green,
    Black,
}

impl Color {
    pub const ALL: [Color; 5] = [
        Color::Red,
        Color::Blue,
        Color::Yellow,
        Color::Green,
        Color::Black,
    ];

    pub fn rgb(self) -> u32 {
        match self {
            Self::Red => 0xef_44_44,
            Self::Blue => 0x3b_82_f6,
            Self::Yellow => 0xfa_cc_15,
            Self::Green => 0x22_c5_5e,
            Self::Black => 0x11_18_27,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Red => "Red",
            Self::Blue => "Blue",
            Self::Yellow => "Yellow",
            Self::Green => "Green",
            Self::Black => "Black",
        }
    }
}

/// How thick a stroke is, in image pixels.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    Thin,
    Medium,
    Thick,
}

impl Weight {
    pub const ALL: [Weight; 3] = [Weight::Thin, Weight::Medium, Weight::Thick];

    pub fn width(self) -> f32 {
        match self {
            Self::Thin => 2.,
            Self::Medium => 4.,
            Self::Thick => 8.,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Thin => "Thin",
            Self::Medium => "Medium",
            Self::Thick => "Thick",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Position {
    pub x: f32,
    pub y: f32,
}

impl Position {
    pub fn distance(self, other: Self) -> f32 {
        (self.x - other.x).hypot(self.y - other.y)
    }
}

/// A two-point mark: its box, and the width of the line that draws it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stroke {
    pub start: Position,
    pub end: Position,
    pub width: f32,
}

/// A label: the top-left corner, the font size, and the width it sets at
/// that size. The width lives here so geometry needs no font metrics.
#[derive(Clone, Debug, PartialEq)]
pub struct Text {
    pub at: Position,
    pub size: f32,
    pub body: Arc<str>,
    pub width: f32,
}

/// What a shape draws.
#[derive(Clone, Debug, PartialEq)]
pub enum Mark {
    Arrow(Stroke),
    Line(Stroke),
    Rectangle(Stroke),
    Ellipse(Stroke),
    Freehand(Stroke, Arc<Vec<Position>>),
    Text(Text),
}

/// A drawn mark and the color it draws in.
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub color: Color,
    pub mark: Mark,
}

impl Shape {
    pub fn stroke(tool: Tool, color: Color, stroke: Stroke) -> Option<Self> {
        let mark = match tool {
            Tool::Arrow => Mark::Arrow(stroke),
            Tool::Line => Mark::Line(stroke),
            Tool::Rectangle => Mark::Rectangle(stroke),
            Tool::Ellipse => Mark::Ellipse(stroke),
            Tool::Select | Tool::Freehand | Tool::Text => return None,
        };
        Some(Self { color, mark })
    }

    pub fn freehand(color: Color, start: Position, width: f32) -> Self {
        Self {
            color,
            mark: Mark::Freehand(
                Stroke {
                    start,
                    end: start,
                    width,
                },
                Arc::new(vec![start]),
            ),
        }
    }

    pub fn text(color: Color, at: Position, size: f32, body: Arc<str>, width: f32) -> Self {
        Self {
            color,
            mark: Mark::Text(Text {
                at,
                size,
                body,
                width,
            }),
        }
    }

    /// The label of a text mark, for the layer that sets and measures it.
    pub fn label(&self) -> Option<&Text> {
        match &self.mark {
            Mark::Text(text) => Some(text),
            _ => None,
        }
    }

    /// The box the mark covers, with zero size for a single point.
    pub fn bounds(&self) -> (Position, Position) {
        match &self.mark {
            Mark::Arrow(stroke)
            | Mark::Line(stroke)
            | Mark::Rectangle(stroke)
            | Mark::Ellipse(stroke) => box_of(stroke.start, stroke.end),
            Mark::Text(text) => box_of(
                text.at,
                Position {
                    x: text.at.x + text.width,
                    y: text.at.y + text.size * LABEL_LINE,
                },
            ),
            Mark::Freehand(_, points) => points.iter().fold(
                match points.first() {
                    Some(first) => (*first, *first),
                    None => (Position { x: 0., y: 0. }, Position { x: 0., y: 0. }),
                },
                |(low, high), point| {
                    (
                        Position {
                            x: low.x.min(point.x),
                            y: low.y.min(point.y),
                        },
                        Position {
                            x: high.x.max(point.x),
                            y: high.y.max(point.y),
                        },
                    )
                },
            ),
        }
    }

    pub fn translate(&mut self, dx: f32, dy: f32) {
        let shift = |p: &mut Position| {
            p.x += dx;
            p.y += dy;
        };
        match &mut self.mark {
            Mark::Arrow(stroke)
            | Mark::Line(stroke)
            | Mark::Rectangle(stroke)
            | Mark::Ellipse(stroke) => {
                shift(&mut stroke.start);
                shift(&mut stroke.end);
            }
            Mark::Freehand(stroke, points) => {
                shift(&mut stroke.start);
                shift(&mut stroke.end);
                for point in Arc::make_mut(points) {
                    shift(point);
                }
            }
            Mark::Text(text) => shift(&mut text.at),
        }
    }

    /// Fits the mark into the box `from`..`to`, keeping its proportions
    /// relative to the box it covers now.
    pub fn set_bounds(&mut self, from: Position, to: Position) {
        let (low, high) = self.bounds();
        let (old_w, old_h) = (high.x - low.x, high.y - low.y);
        let (new_w, new_h) = (to.x - from.x, to.y - from.y);
        let scale = |value: f32, old: f32, new: f32, origin: f32, target: f32| {
            if old.abs() < f32::EPSILON {
                target
            } else {
                target + (value - origin) / old * new
            }
        };
        match &mut self.mark {
            Mark::Arrow(stroke) | Mark::Line(stroke) => {
                stroke.start = Position {
                    x: scale(stroke.start.x, old_w, new_w, low.x, from.x),
                    y: scale(stroke.start.y, old_h, new_h, low.y, from.y),
                };
                stroke.end = Position {
                    x: scale(stroke.end.x, old_w, new_w, low.x, from.x),
                    y: scale(stroke.end.y, old_h, new_h, low.y, from.y),
                };
            }
            Mark::Rectangle(stroke) | Mark::Ellipse(stroke) => {
                stroke.start = from;
                stroke.end = to;
            }
            Mark::Freehand(stroke, points) => {
                for point in Arc::make_mut(points) {
                    point.x = scale(point.x, old_w, new_w, low.x, from.x);
                    point.y = scale(point.y, old_h, new_h, low.y, from.y);
                }
                if let Some(first) = points.first() {
                    stroke.start = *first;
                }
                if let Some(last) = points.last() {
                    stroke.end = *last;
                }
            }
            Mark::Text(text) => {
                text.at = from;
                text.size =
                    (text.size * new_h / old_h.max(f32::EPSILON)).clamp(1., MAX_SIDE as f32);
                text.width = (text.width * new_w / old_w.max(f32::EPSILON)).max(0.);
            }
        }
    }

    /// How thick the stroke of a mark that draws lines is.
    pub fn set_width(&mut self, width: f32) {
        match &mut self.mark {
            Mark::Arrow(stroke)
            | Mark::Line(stroke)
            | Mark::Rectangle(stroke)
            | Mark::Ellipse(stroke)
            | Mark::Freehand(stroke, _) => stroke.width = width,
            Mark::Text(_) => {}
        }
    }

    /// Whether `at` is on the mark, within `tolerance` image pixels.
    pub fn hit(&self, at: Position, tolerance: f32) -> bool {
        if !self.valid() {
            return false;
        }
        if matches!(self.mark, Mark::Text(_)) {
            let (low, high) = self.bounds();
            return at.x >= low.x - tolerance
                && at.x <= high.x + tolerance
                && at.y >= low.y - tolerance
                && at.y <= high.y + tolerance;
        }
        let reach = self.stroke_width().unwrap_or(0.) / 2. + tolerance;
        self.segments()
            .into_iter()
            .any(|(start, end)| distance_to_segment(at, start, end) <= reach)
    }

    /// Every point of the mark: the ones the export bounds rule checks.
    pub fn points(&self) -> Vec<Position> {
        match &self.mark {
            Mark::Arrow(stroke)
            | Mark::Line(stroke)
            | Mark::Rectangle(stroke)
            | Mark::Ellipse(stroke) => vec![stroke.start, stroke.end],
            Mark::Freehand(_, points) => points.to_vec(),
            Mark::Text(text) => vec![text.at],
        }
    }

    /// The stroke width of the line that draws the mark, if it draws one.
    pub fn stroke_width(&self) -> Option<f32> {
        match &self.mark {
            Mark::Arrow(stroke)
            | Mark::Line(stroke)
            | Mark::Rectangle(stroke)
            | Mark::Ellipse(stroke)
            | Mark::Freehand(stroke, _) => Some(stroke.width),
            Mark::Text(_) => None,
        }
    }

    /// The named weight nearest this mark's stroke, for the toolbar.
    pub fn weight(&self) -> Option<Weight> {
        let width = self.stroke_width()?;
        Weight::ALL
            .into_iter()
            .find(|weight| (weight.width() - width).abs() < f32::EPSILON)
    }

    pub fn valid(&self) -> bool {
        let finite =
            |points: &[Position]| points.iter().all(|p| p.x.is_finite() && p.y.is_finite());
        match &self.mark {
            Mark::Arrow(stroke) | Mark::Line(stroke) => {
                stroke.width > 0.
                    && stroke.width.is_finite()
                    && finite(&[stroke.start, stroke.end])
                    && stroke.start.distance(stroke.end) >= 1.
            }
            Mark::Rectangle(stroke) | Mark::Ellipse(stroke) => {
                stroke.width > 0.
                    && stroke.width.is_finite()
                    && finite(&[stroke.start, stroke.end])
                    && (stroke.end.x - stroke.start.x).abs() >= 1.
                    && (stroke.end.y - stroke.start.y).abs() >= 1.
            }
            Mark::Freehand(stroke, points) => {
                stroke.width > 0. && stroke.width.is_finite() && points.len() >= 2 && finite(points)
            }
            Mark::Text(text) => {
                !text.body.is_empty()
                    && text.body.len() <= MAX_TEXT
                    && text.size > 0.
                    && text.size <= MAX_SIDE as f32
                    && text.width.is_finite()
                    && text.width >= 0.
                    && finite(&[text.at])
            }
        }
    }

    /// All strokes, including an arrowhead.
    pub fn segments(&self) -> Vec<(Position, Position)> {
        if !self.valid() {
            return Vec::new();
        }
        match &self.mark {
            Mark::Arrow(stroke) => arrow_segments(stroke),
            Mark::Line(stroke) => vec![(stroke.start, stroke.end)],
            Mark::Rectangle(stroke) => rect_segments(stroke.start, stroke.end),
            Mark::Ellipse(stroke) => ellipse_segments(stroke.start, stroke.end),
            Mark::Freehand(_, points) => points.windows(2).map(|pair| (pair[0], pair[1])).collect(),
            Mark::Text(_) => Vec::new(),
        }
    }

    /// How many path segments the mark paints, without building them.
    pub fn segment_count(&self) -> usize {
        match &self.mark {
            Mark::Arrow(_) => 3,
            Mark::Line(_) => 1,
            Mark::Rectangle(_) => 4,
            Mark::Ellipse(stroke) => ellipse_steps(&box_of(stroke.start, stroke.end)),
            Mark::Freehand(_, points) => points.len().saturating_sub(1),
            Mark::Text(_) => 0,
        }
    }
}

fn rect_segments(start: Position, end: Position) -> Vec<(Position, Position)> {
    let corner_a = Position {
        x: end.x,
        y: start.y,
    };
    let corner_b = Position {
        x: start.x,
        y: end.y,
    };
    vec![
        (start, corner_a),
        (corner_a, end),
        (end, corner_b),
        (corner_b, start),
    ]
}

/// An ellipse as a polygon: ev-gui's path builder has no curves, so both
/// renderers would otherwise disagree. The step count follows the size, so a
/// large ellipse keeps its roundness and a small one stays cheap.
fn ellipse_segments(start: Position, end: Position) -> Vec<(Position, Position)> {
    let (low, high) = box_of(start, end);
    let center = Position {
        x: low.x.midpoint(high.x),
        y: low.y.midpoint(high.y),
    };
    let (a, b) = ((high.x - low.x) / 2., (high.y - low.y) / 2.);
    let steps = ellipse_steps(&(low, high));
    let at = |i: usize| {
        #[allow(clippy::cast_precision_loss)] // bounded by the canvas side
        let angle = std::f32::consts::TAU * i as f32 / steps as f32;
        Position {
            x: center.x + a * angle.cos(),
            y: center.y + b * angle.sin(),
        }
    };
    (0..steps).map(|i| (at(i), at(i + 1))).collect()
}

/// How many segments an ellipse of this box takes: one per ~2 pixels of the
/// sides added, between 48 and 512.
fn ellipse_steps((low, high): &(Position, Position)) -> usize {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let sides = ((high.x - low.x).abs() + (high.y - low.y).abs()) as usize;
    (sides / 2).clamp(48, 512)
}

fn arrow_segments(stroke: &Stroke) -> Vec<(Position, Position)> {
    let dx = stroke.end.x - stroke.start.x;
    let dy = stroke.end.y - stroke.start.y;
    let length = dx.hypot(dy);
    let head = (length * 0.35).min(stroke.width * 4.);
    let (ux, uy) = (dx / length, dy / length);
    let back = head * 0.866_025_4;
    let side = head * 0.5;
    let wing = |sign: f32| Position {
        x: stroke.end.x - ux * back - sign * uy * side,
        y: stroke.end.y - uy * back + sign * ux * side,
    };
    vec![
        (stroke.start, stroke.end),
        (stroke.end, wing(1.)),
        (stroke.end, wing(-1.)),
    ]
}

/// The distance from `at` to the segment `start`..`end`.
fn distance_to_segment(at: Position, start: Position, end: Position) -> f32 {
    let (dx, dy) = (end.x - start.x, end.y - start.y);
    let length = dx * dx + dy * dy;
    if length < f32::EPSILON {
        return at.distance(start);
    }
    let t = (((at.x - start.x) * dx + (at.y - start.y) * dy) / length).clamp(0., 1.);
    at.distance(Position {
        x: start.x + t * dx,
        y: start.y + t * dy,
    })
}

/// The two corners of a two-point mark, lowest first.
fn box_of(start: Position, end: Position) -> (Position, Position) {
    (
        Position {
            x: start.x.min(end.x),
            y: start.y.min(end.y),
        },
        Position {
            x: start.x.max(end.x),
            y: start.y.max(end.y),
        },
    )
}

#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    /// Straight (not premultiplied) RGBA, normalized once before editing.
    pub pixels: RgbaImage,
}

impl Source {
    /// An empty white sheet, for a canvas that starts with no image.
    pub fn blank(width: u32, height: u32) -> Self {
        let (width, height) = (width.clamp(1, MAX_SIDE), height.clamp(1, MAX_SIDE));
        Self {
            pixels: RgbaImage::from_pixel(width, height, image::Rgba([255, 255, 255, 255])),
        }
    }

    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_BYTES {
            return Err("Image exceeds 8 MiB; choose a smaller image".into());
        }
        let mut reader = image::ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|error| error.to_string())?;
        let mut limits = image::Limits::default();
        limits.max_alloc = Some(64 << 20);
        reader.limits(limits.clone());
        let (width, height) = reader
            .into_dimensions()
            .map_err(|error| error.to_string())?;
        if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
            return Err("Image exceeds 16 million pixels; choose a smaller image".into());
        }
        let mut reader = image::ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .map_err(|error| error.to_string())?;
        reader.limits(limits);
        let decoded = reader.decode().map_err(|error| error.to_string())?;
        let decoded = if width.max(height) > MAX_SIDE {
            decoded.resize(MAX_SIDE, MAX_SIDE, image::imageops::FilterType::Triangle)
        } else {
            decoded
        };
        Ok(Self {
            pixels: decoded.to_rgba8(),
        })
    }

    pub fn export(&self, shapes: &[Shape]) -> Result<Vec<u8>, String> {
        self.check_export(shapes)?;
        let (width, height) = self.pixels.dimensions();
        let mut overlay = tiny_skia::Pixmap::new(width, height)
            .ok_or("Could not allocate annotation image; try a smaller image")?;
        for shape in shapes {
            draw(&mut overlay, shape);
        }
        let mut pixels = self.pixels.clone();
        for (destination, source) in pixels.pixels_mut().zip(overlay.data().as_chunks::<4>().0) {
            composite(&mut destination.0, source);
        }
        let mut output = BoundedOutput(Vec::new());
        image::codecs::png::PngEncoder::new(&mut output)
            .write_image(
                pixels.as_raw(),
                width,
                height,
                image::ExtendedColorType::Rgba8,
            )
            .map_err(|error| {
                format!("Could not export PNG; simplify the image and retry: {error}")
            })?;
        Ok(output.0)
    }

    #[allow(clippy::cast_precision_loss)] // source dimensions are bounded to 2048
    fn check_export(&self, shapes: &[Shape]) -> Result<(), String> {
        let (width, height) = self.pixels.dimensions();
        if width == 0 || height == 0 || width.max(height) > MAX_SIDE {
            return Err("Image must be normalized before annotation".into());
        }
        if shapes.len() > MAX_SHAPES {
            return Err("Too many annotations; remove a mark and retry".into());
        }
        if shapes.iter().map(Shape::segment_count).sum::<usize>() > MAX_SEGMENTS {
            return Err("The drawing holds too many strokes; remove a mark and retry".into());
        }
        for shape in shapes {
            let wide = shape
                .stroke_width()
                .is_none_or(|stroke| stroke <= width.max(height) as f32 * 2.);
            let inside = shape.points().into_iter().all(|point| {
                point.x >= 0.
                    && point.y >= 0.
                    && point.x <= width as f32
                    && point.y <= height as f32
            });
            if !shape.valid() || !wide || !inside {
                return Err(
                    "Annotation is invalid or outside the image; redraw it and retry".into(),
                );
            }
        }
        Ok(())
    }
}

fn draw(pixmap: &mut tiny_skia::Pixmap, shape: &Shape) {
    if let Some(text) = shape.label() {
        draw_text(pixmap, shape, text);
        return;
    }
    let mut builder = tiny_skia::PathBuilder::new();
    for (start, end) in shape.segments() {
        builder.move_to(start.x, start.y);
        builder.line_to(end.x, end.y);
    }
    let Some(path) = builder.finish() else { return };
    let [_, red, green, blue] = shape.color.rgb().to_be_bytes();
    let mut paint = tiny_skia::Paint::default();
    paint.set_color_rgba8(red, green, blue, 255);
    paint.anti_alias = true;
    let stroke = tiny_skia::Stroke {
        width: shape.stroke_width().unwrap_or(0.),
        line_cap: tiny_skia::LineCap::Round,
        line_join: tiny_skia::LineJoin::Round,
        ..tiny_skia::Stroke::default()
    };
    pixmap.stroke_path(
        &path,
        &paint,
        &stroke,
        tiny_skia::Transform::identity(),
        None,
    );
}

/// Sets one label on the sheet. Its own small pixmap keeps the marks in the
/// order they were drawn, and bounds what a long label can allocate.
fn draw_text(pixmap: &mut tiny_skia::Pixmap, shape: &Shape, text: &Text) {
    let Some((left, wide)) = span(text.at.x, text.width, pixmap.width()) else {
        return;
    };
    let Some((top, tall)) = span(text.at.y, text.size * 1.4, pixmap.height()) else {
        return;
    };
    let [_, red, green, blue] = shape.color.rgb().to_be_bytes();
    let label = crate::annotation::text::Label {
        text: &text.body,
        x: text.at.x - left as f32,
        y: text.at.y - top as f32,
        size: text.size,
        color: u32::from_be_bytes([0, red, green, blue]),
    };
    let Some(layer) = crate::annotation::text::raster(&[label], wide, tall) else {
        return;
    };
    pixmap.draw_pixmap(
        left,
        top,
        layer.as_ref(),
        &tiny_skia::PixmapPaint::default(),
        tiny_skia::Transform::identity(),
        None,
    );
}

/// The on-sheet part of `start`..`start + extent`, as first pixel and count.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn span(start: f32, extent: f32, limit: u32) -> Option<(i32, u32)> {
    let low = start.max(0.).floor();
    let high = (start + extent).min(limit as f32).ceil();
    if !low.is_finite() || !high.is_finite() || high <= low {
        return None;
    }
    Some((low as i32, (high - low) as u32))
}

// tiny-skia stores premultiplied channels; PNG and image store straight channels.
#[allow(clippy::cast_possible_truncation)] // rounded channels are clamped to a byte
fn composite(destination: &mut [u8; 4], source: &[u8]) {
    let source_alpha = u32::from(source[3]);
    if source_alpha == 0 {
        return; // preserve even hidden RGB in untouched transparent pixels
    }
    let remainder = u32::from(destination[3]) * (255 - source_alpha);
    let alpha = source_alpha * 255 + remainder;
    for channel in 0..3 {
        let value =
            u32::from(source[channel]) * 255 * 255 + u32::from(destination[channel]) * remainder;
        destination[channel] = ((value + alpha / 2) / alpha).min(255) as u8;
    }
    destination[3] = ((alpha + 127) / 255) as u8;
}

struct BoundedOutput(Vec<u8>);

impl Write for BoundedOutput {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.len() > MAX_BYTES.saturating_sub(self.0.len()) {
            return Err(std::io::Error::other("PNG exceeds 8 MiB"));
        }
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
#[path = "geometry_tests.rs"]
mod tests;
