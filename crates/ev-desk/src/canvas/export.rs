use std::io::{self, Write};

use ev_draw::geom::Size;
use ev_draw::text::Shaper;
use ev_live::Image;
use ev_raster::Raster;
use tiny_skia::{Color, LineCap, PathBuilder, Pixmap, Stroke, Transform};

use super::{Exported, HEIGHT, Mark, WIDTH};

pub(super) fn png(
    name: String,
    source: Option<&Raster>,
    marks: &[Mark],
    thumbnail: bool,
    shaper: &dyn Shaper,
) -> Result<Exported, String> {
    let (width, height) = source.map_or((WIDTH, HEIGHT), |raster| (raster.width, raster.height));
    let mut layer =
        Pixmap::new(width, height).ok_or_else(|| "Could not create the drawing".to_owned())?;
    if source.is_none() {
        layer.fill(Color::WHITE);
    }
    stroke_marks(&mut layer, marks, Size::new(1.0, 1.0), Mark::width, shaper);
    let merged = source.map(|raster| {
        debug_assert!(!raster.premultiplied);
        let mut rgba = raster.rgba.clone();
        for (below, over) in rgba
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(layer.data().as_chunks::<4>().0)
        {
            source_over(below, *over);
        }
        rgba
    });
    let pixels = merged.as_deref().unwrap_or_else(|| layer.data());
    let bytes = encode(width, height, pixels)
        .map_err(|error| format!("Could not encode the drawing: {error}"))?;
    let icon = if thumbnail {
        merged.and_then(|rgba| ev_raster::prepare::icon_from_rgba(width, height, rgba))
    } else {
        None
    };
    Ok(Exported {
        image: Image {
            name,
            mime: "image/png".into(),
            bytes: bytes.into(),
        },
        icon,
    })
}

pub(super) fn stroke_marks<'a>(
    layer: &mut Pixmap,
    marks: impl IntoIterator<Item = &'a Mark>,
    scale: Size,
    width: impl Fn(&Mark) -> f32,
    shaper: &dyn Shaper,
) {
    let mut paint = tiny_skia::Paint::default();
    let mut stroke = Stroke {
        line_cap: LineCap::Round,
        ..Stroke::default()
    };
    for mark in marks {
        let ink = mark.brush.ink.color();
        if let Some(label) = mark.label() {
            label.raster(layer, shaper, ink, scale);
            continue;
        }
        stroke.width = width(mark);
        if stroke.width <= 0.0 {
            continue;
        }
        paint.set_color_rgba8(ink.r, ink.g, ink.b, ink.a);
        let mut path = PathBuilder::new();
        for (from, to) in mark.segments() {
            path.move_to(from.x * scale.w, from.y * scale.h);
            path.line_to(to.x * scale.w, to.y * scale.h);
        }
        if let Some(path) = path.finish() {
            layer.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
        }
    }
}

/// Blends tiny-skia's premultiplied stroke onto the decoder's straight RGBA.
fn source_over(below: &mut [u8; 4], over: [u8; 4]) {
    let a = u32::from(over[3]);
    if a == 0 {
        return;
    }
    let remaining = u32::from(below[3]) * (255 - a);
    let alpha = a * 255 + remaining;
    for channel in 0..3 {
        let color = u32::from(over[channel]) * 255 * 255 + u32::from(below[channel]) * remaining;
        below[channel] = u8::try_from((color + alpha / 2) / alpha).unwrap_or(255);
    }
    below[3] = u8::try_from((alpha + 127) / 255).unwrap_or(255);
}

fn encode(width: u32, height: u32, pixels: &[u8]) -> Result<Vec<u8>, png::EncodingError> {
    let mut bytes = BoundedPng(Vec::new());
    let mut encoder = png::Encoder::new(&mut bytes, width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(pixels)?;
    writer.finish()?;
    Ok(bytes.0)
}

struct BoundedPng(Vec<u8>);

impl Write for BoundedPng {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let available = ev_raster::prepare::MAX_BYTES.saturating_sub(self.0.len());
        if buf.len() > available {
            return Err(io::Error::other("PNG exceeds 8 MiB"));
        }
        self.0.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use ev_draw::geom::Point;
    use ev_raster::decode::{Limits, Target, decode};

    use super::*;
    use crate::canvas::{Brush, Shape};

    #[test]
    fn a_clipped_label_and_stroke_keep_their_mark_order() {
        use ev_draw::color::{Paint, Rgba};
        use ev_draw::text::{FixedShaper, FontId, TextStyle};
        use std::sync::Arc;

        let shaper = FixedShaper;
        let style = TextStyle {
            font: FontId(0),
            size: 20.0,
            line_height: 24.0,
            paint: Paint::Literal(Rgba::new(0, 0, 0, 255)),
            underline: false,
            strike: false,
            background: None,
        };
        let labels = super::super::text::Layout::new(&shaper, style, "é\n界", 64.0)
            .expect("two-line Unicode label");
        let label = Mark {
            geometry: super::super::Geometry::Text(super::super::text::Label {
                origin: Point::new(-2.0, 2.0),
                layout: Arc::new(labels),
            }),
            brush: Brush::default(),
        };
        let blue = super::super::Ink::Blue;
        let line = Mark::shape(
            Shape::Line,
            Brush {
                ink: blue,
                ..Brush::default()
            },
            Point::new(0.0, 12.0),
            Point::new(40.0, 12.0),
        );
        let draw = |marks: &[Mark]| {
            let mut layer = Pixmap::new(64, 64).unwrap();
            stroke_marks(&mut layer, marks, Size::new(1.0, 1.0), Mark::width, &shaper);
            layer
        };
        let labeled = draw(std::slice::from_ref(&label));
        let lined = draw(std::slice::from_ref(&line));
        let at = labeled
            .data()
            .as_chunks::<4>()
            .0
            .iter()
            .zip(lined.data().as_chunks::<4>().0)
            .position(|(label, line)| label[3] == 255 && line[3] == 255)
            .expect("the source-clipped glyph meets the stroke");
        assert!(
            labeled.data()[64 * 24 * 4..]
                .as_chunks::<4>()
                .0
                .iter()
                .any(|pixel| pixel[3] > 0)
        );
        assert_eq!(
            draw(&[label.clone(), line.clone()])
                .data()
                .as_chunks::<4>()
                .0[at],
            lined.data().as_chunks::<4>().0[at],
        );
        assert_eq!(
            draw(&[line, label]).data().as_chunks::<4>().0[at],
            labeled.data().as_chunks::<4>().0[at],
        );
    }

    #[test]
    fn png_keeps_straight_source_pixels_and_paints_over_transparency() {
        let source = Raster {
            width: 64,
            height: 32,
            rgba: [12, 34, 56, 64].repeat(64 * 32),
            premultiplied: false,
        };
        let marks = [Mark::shape(
            Shape::Arrow,
            Brush::default(),
            Point::new(12.0, 12.0),
            Point::new(50.0, 12.0),
        )];
        let export = png(
            "Test-annotated.png".into(),
            Some(&source),
            &marks,
            false,
            &ev_draw::text::FixedShaper,
        )
        .unwrap();
        let decoded = decode(
            &export.image.bytes,
            &Limits::default(),
            Target::default(),
            |_, _| {},
        )
        .unwrap();
        assert_eq!((decoded.width, decoded.height), (64, 32));
        assert_eq!(&decoded.rgba[..4], &[12, 34, 56, 64]);
        assert_eq!(
            &decoded.rgba[(12 * 64 + 22) * 4..][..4],
            &[239, 68, 68, 255]
        );
        let mut pixel = [0, 0, 255, 128];
        source_over(&mut pixel, [128, 0, 0, 128]);
        assert_eq!(pixel, [170, 0, 85, 192]);
    }
}
