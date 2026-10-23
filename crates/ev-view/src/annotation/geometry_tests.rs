use super::*;
use image::Rgba;

fn shape(tool: Tool, start: (f32, f32), end: (f32, f32)) -> Shape {
    Shape {
        tool,
        color: Color::Red,
        start: Position {
            x: start.0,
            y: start.1,
        },
        end: Position { x: end.0, y: end.1 },
        width: 3.,
    }
}

fn png(pixels: &RgbaImage) -> Vec<u8> {
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(
            pixels.as_raw(),
            pixels.width(),
            pixels.height(),
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
    bytes
}

fn exported(source: &Source, shapes: &[Shape]) -> RgbaImage {
    let bytes = source.export(shapes).unwrap();
    assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
    image::load_from_memory(&bytes).unwrap().to_rgba8()
}

#[test]
fn geometry_handles_every_drag_direction() {
    for end in [(4., 5.), (28., 5.), (4., 27.), (28., 27.)] {
        for tool in [Tool::Arrow, Tool::Rectangle] {
            let mark = shape(tool, (16., 16.), end);
            assert!(mark.valid());
            let segments = mark.segments();
            assert_eq!(segments.len(), if tool == Tool::Arrow { 3 } else { 4 });
            assert_eq!(segments[0].0, mark.start);
            for (start, end) in segments {
                assert!(start.x.is_finite() && start.y.is_finite());
                assert!(end.x.is_finite() && end.y.is_finite());
            }
            if tool == Tool::Arrow {
                let segments = mark.segments();
                assert_eq!(segments[0].1, mark.end);
                assert_eq!(segments[1].0, mark.end);
                assert_eq!(segments[2].0, mark.end);
                let (dx, dy) = (mark.end.x - mark.start.x, mark.end.y - mark.start.y);
                for (_, wing) in &segments[1..] {
                    assert!((wing.x - mark.end.x) * dx + (wing.y - mark.end.y) * dy < 0.);
                }
            }
        }
    }
}

#[test]
fn degenerate_and_nonfinite_gestures_have_no_segments() {
    for mark in [
        shape(Tool::Arrow, (5., 5.), (5., 5.)),
        shape(Tool::Arrow, (5., 5.), (5.1, 5.1)),
        shape(Tool::Rectangle, (5., 5.), (5., 20.)),
        shape(Tool::Rectangle, (5., 5.), (20., 5.)),
        shape(Tool::Arrow, (f32::NAN, 5.), (20., 20.)),
        shape(Tool::Arrow, (5., 5.), (f32::INFINITY, 20.)),
        Shape {
            width: 0.,
            ..shape(Tool::Arrow, (5., 5.), (20., 20.))
        },
    ] {
        assert!(!mark.valid());
        assert_eq!(mark.segments(), vec![]);
    }
}

#[test]
fn exports_exact_colors_and_preserves_original_and_dimensions() {
    let source = Source {
        pixels: RgbaImage::from_pixel(32, 24, Rgba([40, 80, 120, 255])),
    };
    let original = source.clone();
    for color in [Color::Red, Color::Blue, Color::Yellow] {
        let mark = Shape {
            color,
            ..shape(Tool::Rectangle, (5., 5.), (25., 19.))
        };
        let output = exported(&source, &[mark]);
        assert_eq!(output.dimensions(), (32, 24));
        let [_, r, g, b] = color.rgb().to_be_bytes();
        assert_eq!(output.get_pixel(12, 5).0, [r, g, b, 255]);
        assert_eq!(output.get_pixel(12, 12), source.pixels.get_pixel(12, 12));
        assert_eq!(source, original);
    }
    assert_eq!(exported(&source, &[]), source.pixels);
}

#[test]
fn transparent_pixels_and_antialiased_edges_use_straight_alpha() {
    let source = Source {
        pixels: RgbaImage::from_pixel(32, 32, Rgba([17, 99, 201, 0])),
    };
    let output = exported(&source, &[shape(Tool::Arrow, (6., 7.), (25., 22.))]);
    assert_eq!(output.get_pixel(0, 0).0, [17, 99, 201, 0]);
    let edge = output
        .pixels()
        .find(|pixel| pixel[3] > 40 && pixel[3] < 220)
        .unwrap();
    // A premultiplied RGB accidentally encoded as straight would darken this edge.
    assert!(edge[0] > 220);
    assert!(edge[1] > 50 && edge[1] < 85);
    assert!(edge[2] > 50 && edge[2] < 85);
}

#[test]
fn composition_includes_destination_alpha() {
    let mut destination = [0, 0, 255, 128];
    composite(&mut destination, &[128, 0, 0, 128]);
    assert_eq!(destination, [170, 0, 85, 192]);
    let mut opaque = [0, 0, 255, 255];
    composite(&mut opaque, &[128, 0, 0, 128]);
    assert_eq!(opaque, [128, 0, 127, 255]);
}

#[test]
fn strokes_clip_at_image_edges_instead_of_changing_dimensions() {
    let source = Source {
        pixels: RgbaImage::new(16, 16),
    };
    let output = exported(&source, &[shape(Tool::Rectangle, (0., 0.), (16., 16.))]);
    assert_eq!(output.dimensions(), (16, 16));
    assert_eq!(output.get_pixel(0, 8)[3], 255);
    assert_eq!(output.get_pixel(15, 8)[3], 255);
    assert_eq!(output.get_pixel(8, 8)[3], 0);
    let arrow = exported(&source, &[shape(Tool::Arrow, (8., 8.), (16., 0.))]);
    assert!(arrow.pixels().any(|pixel| pixel[3] != 0));
}

#[test]
fn export_rejects_unbounded_and_invalid_inputs() {
    let source = Source {
        pixels: RgbaImage::new(16, 16),
    };
    let valid = shape(Tool::Arrow, (1., 1.), (15., 15.));
    assert!(source.export(&vec![valid.clone(); MAX_SHAPES]).is_ok());
    assert!(source.export(&vec![valid; MAX_SHAPES + 1]).is_err());
    for mark in [
        shape(Tool::Arrow, (-1., 1.), (15., 15.)),
        shape(Tool::Arrow, (1., 1.), (17., 15.)),
        shape(Tool::Arrow, (1., 1.), (1., 1.)),
        Shape {
            width: f32::INFINITY,
            ..shape(Tool::Arrow, (1., 1.), (15., 15.))
        },
        Shape {
            width: 1000.,
            ..shape(Tool::Arrow, (1., 1.), (15., 15.))
        },
    ] {
        assert!(source.export(&[mark]).is_err());
    }
    assert!(
        Source {
            pixels: RgbaImage::new(2049, 1)
        }
        .export(&[])
        .is_err()
    );
}

#[test]
fn decode_bounds_compressed_and_source_dimensions() {
    assert!(
        Source::decode(&vec![0; MAX_BYTES + 1])
            .unwrap_err()
            .contains("8 MiB")
    );
    // A BMP header declares >16m pixels without providing or allocating a raster.
    let mut bmp = vec![0_u8; 54];
    bmp[..2].copy_from_slice(b"BM");
    bmp[2..6].copy_from_slice(&48_016_054_u32.to_le_bytes());
    bmp[10..14].copy_from_slice(&54_u32.to_le_bytes());
    bmp[14..18].copy_from_slice(&40_u32.to_le_bytes());
    bmp[18..22].copy_from_slice(&4001_u32.to_le_bytes());
    bmp[22..26].copy_from_slice(&4000_u32.to_le_bytes());
    bmp[26..28].copy_from_slice(&1_u16.to_le_bytes());
    bmp[28..30].copy_from_slice(&24_u16.to_le_bytes());
    assert!(Source::decode(&bmp).unwrap_err().contains("16 million"));
    assert!(Source::decode(b"not an image").is_err());
}

#[test]
fn decode_normalizes_once_and_keeps_straight_rgba() {
    let pixels = RgbaImage::from_pixel(4, 3, Rgba([200, 100, 50, 128]));
    assert_eq!(Source::decode(&png(&pixels)).unwrap().pixels, pixels);
    let large = RgbaImage::from_pixel(4096, 1024, Rgba([200, 100, 50, 255]));
    let source = Source::decode(&png(&large)).unwrap();
    assert_eq!(source.pixels.dimensions(), (2048, 512));
}

#[test]
fn png_output_writer_never_exceeds_limit() {
    let mut output = BoundedOutput(Vec::new());
    output.write_all(&vec![0; MAX_BYTES]).unwrap();
    assert!(output.write_all(&[1]).is_err());
    assert_eq!(output.0.len(), MAX_BYTES);
}
