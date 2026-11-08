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

/// What a shape draws.
#[derive(Clone, Debug, PartialEq)]
pub enum Mark {
    Arrow(Stroke),
    Line(Stroke),
    Rectangle(Stroke),
    Ellipse(Stroke),
    Freehand(Stroke, Arc<Vec<Position>>),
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

    /// Every point of the mark: the ones the export bounds rule checks.
    pub fn points(&self) -> Vec<Position> {
        match &self.mark {
            Mark::Arrow(stroke)
            | Mark::Line(stroke)
            | Mark::Rectangle(stroke)
            | Mark::Ellipse(stroke) => vec![stroke.start, stroke.end],
            Mark::Freehand(_, points) => points.to_vec(),
        }
    }

    /// The stroke width of the line that draws the mark.
    pub fn stroke_width(&self) -> f32 {
        match &self.mark {
            Mark::Arrow(stroke)
            | Mark::Line(stroke)
            | Mark::Rectangle(stroke)
            | Mark::Ellipse(stroke)
            | Mark::Freehand(stroke, _) => stroke.width,
        }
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
            let wide = shape.stroke_width() <= width.max(height) as f32 * 2.;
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
        width: shape.stroke_width(),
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
