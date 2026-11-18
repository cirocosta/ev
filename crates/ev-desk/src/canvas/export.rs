use std::io::{self, Write};

use ev_live::Image;
use ev_raster::Raster;
use tiny_skia::{Color, LineCap, PathBuilder, Pixmap, Stroke, Transform};

use super::{Arrow, Exported, HEIGHT, INK, STROKE, WIDTH};

pub(super) fn png(
    name: String,
    source: Option<&Raster>,
    arrows: &[Arrow],
    thumbnail: bool,
) -> Result<Exported, String> {
    let (width, height) = source.map_or((WIDTH, HEIGHT), |raster| (raster.width, raster.height));
    let mut layer =
        Pixmap::new(width, height).ok_or_else(|| "Could not create the drawing".to_owned())?;
    if source.is_none() {
        layer.fill(Color::WHITE);
    }
    stroke_arrows(&mut layer, arrows);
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

fn stroke_arrows(layer: &mut Pixmap, arrows: &[Arrow]) {
    let mut paint = tiny_skia::Paint::default();
    paint.set_color_rgba8(INK.r, INK.g, INK.b, INK.a);
    let stroke = Stroke {
        width: STROKE,
        line_cap: LineCap::Round,
        ..Stroke::default()
    };
    for arrow in arrows {
        let Some(segments) = arrow.segments() else {
            continue;
        };
        let mut path = PathBuilder::new();
        for (from, to) in segments {
            path.move_to(from.x, from.y);
            path.line_to(to.x, to.y);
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

    #[test]
    fn png_keeps_straight_source_pixels_and_paints_over_transparency() {
        let source = Raster {
            width: 64,
            height: 32,
            rgba: [12, 34, 56, 64].repeat(64 * 32),
            premultiplied: false,
        };
        let arrows = [Arrow {
            from: Point::new(12.0, 12.0),
            to: Point::new(50.0, 12.0),
        }];
        let export = png("Test-annotated.png".into(), Some(&source), &arrows, false).unwrap();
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
