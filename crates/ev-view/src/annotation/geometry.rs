//! Image-pixel geometry shared by the editor and its lossless export.

use std::io::{Cursor, Write};

use image::{ImageEncoder as _, RgbaImage};
use resvg::tiny_skia;

pub const MAX_SHAPES: usize = 256;
const MAX_BYTES: usize = 8 << 20;
const MAX_PIXELS: u64 = 16_000_000;
pub const MAX_SIDE: u32 = 2048;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tool {
    Arrow,
    Rectangle,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    Red,
    Blue,
    Yellow,
}

impl Color {
    pub fn rgb(self) -> u32 {
        match self {
            Self::Red => 0xef_44_44,
            Self::Blue => 0x3b_82_f6,
            Self::Yellow => 0xfa_cc_15,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Position {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub tool: Tool,
    pub color: Color,
    pub start: Position,
    pub end: Position,
    pub width: f32,
}

impl Shape {
    pub fn valid(&self) -> bool {
        if ![
            self.start.x,
            self.start.y,
            self.end.x,
            self.end.y,
            self.width,
        ]
        .into_iter()
        .all(f32::is_finite)
            || self.width <= 0.
        {
            return false;
        }
        let dx = self.end.x - self.start.x;
        let dy = self.end.y - self.start.y;
        if !dx.is_finite() || !dy.is_finite() {
            return false;
        }
        match self.tool {
            Tool::Arrow => dx.hypot(dy).is_finite() && dx.hypot(dy) >= 1.,
            Tool::Rectangle => dx.abs() >= 1. && dy.abs() >= 1.,
        }
    }

    /// All strokes, including the arrowhead; invalid gestures have no path.
    pub fn segments(&self) -> Vec<(Position, Position)> {
        if !self.valid() {
            return Vec::new();
        }
        match self.tool {
            Tool::Arrow => self.arrow_segments(),
            Tool::Rectangle => {
                let corner_a = Position {
                    x: self.end.x,
                    y: self.start.y,
                };
                let corner_b = Position {
                    x: self.start.x,
                    y: self.end.y,
                };
                vec![
                    (self.start, corner_a),
                    (corner_a, self.end),
                    (self.end, corner_b),
                    (corner_b, self.start),
                ]
            }
        }
    }

    fn arrow_segments(&self) -> Vec<(Position, Position)> {
        let dx = self.end.x - self.start.x;
        let dy = self.end.y - self.start.y;
        let length = dx.hypot(dy);
        let head = (length * 0.35).min(self.width * 4.);
        let (ux, uy) = (dx / length, dy / length);
        let back = head * 0.866_025_4;
        let side = head * 0.5;
        let wing = |sign: f32| Position {
            x: self.end.x - ux * back - sign * uy * side,
            y: self.end.y - uy * back + sign * ux * side,
        };
        vec![
            (self.start, self.end),
            (self.end, wing(1.)),
            (self.end, wing(-1.)),
        ]
    }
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
        for shape in shapes {
            if !shape.valid()
                || shape.width > width.max(height) as f32 * 2.
                || [shape.start, shape.end].into_iter().any(|point| {
                    point.x < 0.
                        || point.y < 0.
                        || point.x > width as f32
                        || point.y > height as f32
                })
            {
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
        width: shape.width,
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
