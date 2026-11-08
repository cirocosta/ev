use super::*;
use image::Rgba;

fn shape(tool: Tool, start: (f32, f32), end: (f32, f32)) -> Shape {
    let stroke = Stroke {
        start: Position {
            x: start.0,
            y: start.1,
        },
        end: Position { x: end.0, y: end.1 },
        width: 3.,
    };
    let mark = match tool {
        Tool::Arrow => Mark::Arrow(stroke),
        Tool::Line => Mark::Line(stroke),
        Tool::Rectangle => Mark::Rectangle(stroke),
        Tool::Ellipse => Mark::Ellipse(stroke),
        _ => Mark::Freehand(stroke, Arc::new(vec![stroke.start, stroke.end])),
    };
    Shape {
        color: Color::Red,
        mark,
    }
}

/// The two ends of a two-point mark, for the assertions below.
fn ends(shape: &Shape) -> (Position, Position) {
    match &shape.mark {
        Mark::Arrow(stroke)
        | Mark::Line(stroke)
        | Mark::Rectangle(stroke)
        | Mark::Ellipse(stroke) => (stroke.start, stroke.end),
        Mark::Freehand(..) | Mark::Text(_) => panic!("not a two-point mark"),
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
            assert_eq!(segments[0].0, ends(&mark).0);
            for (start, end) in segments {
                assert!(start.x.is_finite() && start.y.is_finite());
                assert!(end.x.is_finite() && end.y.is_finite());
            }
            if tool == Tool::Arrow {
                let (start, tip) = ends(&mark);
                let segments = mark.segments();
                assert_eq!(segments[0].1, tip);
                assert_eq!(segments[1].0, tip);
                assert_eq!(segments[2].0, tip);
                let (dx, dy) = (tip.x - start.x, tip.y - start.y);
                for (_, wing) in &segments[1..] {
                    assert!((wing.x - tip.x) * dx + (wing.y - tip.y) * dy < 0.);
                }
            }
        }
    }
}

#[test]
fn lines_are_one_segment_and_ellipses_close_on_themselves() {
    let line = shape(Tool::Line, (5., 5.), (25., 20.));
    assert_eq!(line.segments(), vec![(ends(&line).0, ends(&line).1)]);
    for (start, end) in [((5., 5.), (25., 20.)), ((25., 20.), (5., 5.))] {
        let ellipse = shape(Tool::Ellipse, start, end);
        assert!(ellipse.valid());
        let segments = ellipse.segments();
        assert_eq!(segments.len(), ellipse.segment_count());
        assert!(segments.len() >= 48);
        // the polygon closes: the last point is the first one again.
        assert!(segments.last().unwrap().1.distance(segments[0].0) < 0.01);
        for (from, to) in segments {
            assert!(from.x.is_finite() && from.y.is_finite());
            assert!(to.x.is_finite() && to.y.is_finite());
        }
    }
}

#[test]
fn ellipses_scale_their_step_count_with_their_size() {
    let small = shape(Tool::Ellipse, (0., 0.), (40., 30.)).segment_count();
    let large = shape(Tool::Ellipse, (0., 0.), (1800., 1200.)).segment_count();
    assert_eq!(small, 48, "a small ellipse stays cheap");
    assert_eq!(large, 512, "a large one keeps its roundness");
}

#[test]
fn text_marks_have_a_box_but_no_segments() {
    let mark = Shape::text(
        Color::Black,
        Position { x: 20., y: 30. },
        24.,
        "hi".into(),
        35.,
    );
    assert!(mark.valid());
    assert_eq!(mark.segments(), vec![]);
    assert_eq!(mark.segment_count(), 0);
    assert_eq!(mark.stroke_width(), None);
    assert_eq!(mark.weight(), None);
    let (low, high) = mark.bounds();
    // the box is the label's line, not its em square: the face's descent
    // sits below it and a press has to reach that far.
    assert_eq!((low.x, low.y, high.x), (20., 30., 55.));
    assert!((high.y - (30. + 24. * LABEL_LINE)).abs() < 0.01);
    assert!(mark.hit(Position { x: 30., y: 40. }, 0.));
    assert!(!mark.hit(Position { x: 10., y: 40. }, 2.));
    assert!(mark.hit(Position { x: 10., y: 40. }, 12.));

    let mut moved = mark.clone();
    moved.translate(-5., 5.);
    let (low, high) = moved.bounds();
    assert_eq!((low.x, low.y, high.x), (15., 35., 50.));
    assert!((high.y - (35. + 24. * LABEL_LINE)).abs() < 0.01);

    let mut empty = mark;
    if let Mark::Text(text) = &mut empty.mark {
        text.body = "".into();
    }
    assert!(!empty.valid(), "an empty label draws nothing");
}

#[test]
fn degenerate_and_nonfinite_gestures_have_no_segments() {
    for mark in [
        shape(Tool::Arrow, (5., 5.), (5., 5.)),
        shape(Tool::Arrow, (5., 5.), (5.1, 5.1)),
        shape(Tool::Rectangle, (5., 5.), (5., 20.)),
        shape(Tool::Rectangle, (5., 5.), (20., 5.)),
        shape(Tool::Ellipse, (5., 5.), (20., 5.)),
        shape(Tool::Arrow, (f32::NAN, 5.), (20., 20.)),
        shape(Tool::Arrow, (5., 5.), (f32::INFINITY, 20.)),
        Shape {
            color: Color::Red,
            mark: Mark::Arrow(Stroke {
                width: 0.,
                ..match shape(Tool::Arrow, (5., 5.), (20., 20.)).mark {
                    Mark::Arrow(stroke) => stroke,
                    _ => unreachable!(),
                }
            }),
        },
        Shape {
            color: Color::Red,
            mark: Mark::Freehand(
                Stroke {
                    start: Position { x: 5., y: 5. },
                    end: Position { x: 5., y: 5. },
                    width: 2.,
                },
                Arc::new(vec![Position { x: 5., y: 5. }]),
            ),
        },
    ] {
        assert!(!mark.valid(), "{mark:?}");
        assert_eq!(mark.segments(), vec![]);
    }
}

#[test]
fn exports_exact_colors_and_preserves_original_and_dimensions() {
    let source = Source {
        pixels: RgbaImage::from_pixel(32, 24, Rgba([40, 80, 120, 255])),
    };
    let original = source.clone();
    for color in Color::ALL {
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
fn every_drawing_tool_reaches_the_export() {
    let source = Source {
        pixels: RgbaImage::from_pixel(64, 48, Rgba([255, 255, 255, 255])),
    };
    for tool in Tool::DRAWING {
        let mark = match tool {
            Tool::Freehand => Shape {
                color: Color::Black,
                mark: Mark::Freehand(
                    Stroke {
                        start: Position { x: 8., y: 8. },
                        end: Position { x: 40., y: 30. },
                        width: 4.,
                    },
                    Arc::new(vec![
                        Position { x: 8., y: 8. },
                        Position { x: 24., y: 20. },
                        Position { x: 40., y: 30. },
                    ]),
                ),
            },
            // a label draws through the text layer, not through segments.
            Tool::Text => Shape::text(
                Color::Black,
                Position { x: 8., y: 8. },
                24.,
                "a note".into(),
                crate::annotation::text::width("a note", 24.),
            ),
            _ => shape(tool, (8., 8.), (40., 30.)),
        };
        let output = exported(&source, &[mark]);
        let ink = output
            .pixels()
            .filter(|pixel| pixel.0 != [255, 255, 255, 255])
            .count();
        assert!(ink > 10, "{tool:?} drew nothing");
    }
}

#[test]
fn exported_text_keeps_overhanging_ink_and_clips_only_at_sheet_edges() {
    use crate::annotation::text;

    let source = Source {
        pixels: RgbaImage::new(160, 128),
    };
    for (x, y) in [
        (50., 20.),
        (0., 20.),
        (150., 20.),
        (50., 0.),
        (50., 100.),
        (50.25, 20.75),
    ] {
        let label = text::Label {
            text: "î",
            x,
            y,
            size: 64.,
            color: Color::Black.rgb(),
        };
        let reference = text::raster(&[label], 160, 128).unwrap();
        assert!(reference.pixels().iter().any(|pixel| pixel.alpha() > 0));
        let mark = Shape::text(
            Color::Black,
            Position { x, y },
            label.size,
            label.text.into(),
            text::width(label.text, label.size),
        );
        let output = exported(&source, &[mark]);
        let mismatches = output
            .pixels()
            .zip(reference.pixels())
            .filter(|(actual, expected)| actual[3] != expected.alpha())
            .count();
        let samples: Vec<_> = output
            .pixels()
            .zip(reference.pixels())
            .enumerate()
            .filter(|(_, (actual, expected))| actual[3] != expected.alpha())
            .take(12)
            .map(|(i, (actual, expected))| (i % 160, i / 160, actual[3], expected.alpha()))
            .collect();
        assert_eq!(mismatches, 0, "alpha mismatches at ({x}, {y}): {samples:?}");
    }
}

#[test]
fn a_blank_sheet_is_white_and_inside_the_source_limits() {
    let source = Source::blank(64, 48);
    assert_eq!(source.pixels.dimensions(), (64, 48));
    assert!(source.pixels.pixels().all(|p| p.0 == [255, 255, 255, 255]));
    let clamped = Source::blank(0, 5000);
    assert_eq!(clamped.pixels.dimensions(), (1, MAX_SIDE));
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
            color: Color::Red,
            mark: Mark::Arrow(Stroke {
                width: f32::INFINITY,
                ..match shape(Tool::Arrow, (1., 1.), (15., 15.)).mark {
                    Mark::Arrow(stroke) => stroke,
                    _ => unreachable!(),
                }
            }),
        },
        Shape {
            color: Color::Red,
            mark: Mark::Arrow(Stroke {
                width: 1000.,
                ..match shape(Tool::Arrow, (1., 1.), (15., 15.)).mark {
                    Mark::Arrow(stroke) => stroke,
                    _ => unreachable!(),
                }
            }),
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
fn export_refuses_more_segments_than_a_frame_can_paint() {
    let source = Source {
        pixels: RgbaImage::new(16, 16),
    };
    let stroke_points = Arc::new(vec![
        Position { x: 1., y: 1. },
        Position { x: 2., y: 2. },
        Position { x: 3., y: 1. },
    ]);
    let dense = Shape {
        color: Color::Red,
        mark: Mark::Freehand(
            Stroke {
                start: Position { x: 1., y: 1. },
                end: Position { x: 3., y: 1. },
                width: 2.,
            },
            stroke_points,
        ),
    };
    assert_eq!(dense.segment_count(), 2);
    // every mark is valid on its own; together they pass the frame budget.
    let marks = vec![dense; MAX_SHAPES];
    assert!(source.export(&marks).is_ok());
    let dense = Shape {
        color: Color::Red,
        mark: Mark::Freehand(
            Stroke {
                start: Position { x: 1., y: 1. },
                end: Position { x: 15., y: 1. },
                width: 2.,
            },
            Arc::new(
                (0..MAX_POINTS)
                    .map(|i| Position {
                        #[allow(clippy::cast_precision_loss)]
                        x: 1. + (i % 14) as f32,
                        #[allow(clippy::cast_precision_loss)]
                        y: 1. + (i / 14) as f32,
                    })
                    .collect(),
            ),
        ),
    };
    let marks = vec![dense; (MAX_SEGMENTS / MAX_POINTS) + 1];
    assert!(source.export(&marks).is_err());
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
}

#[test]
fn labels_and_strokes_export_in_creation_order() {
    let source = Source::blank(160, 128);
    let label = Shape::text(
        Color::Black,
        Position { x: 50., y: 20. },
        64.,
        "I".into(),
        crate::annotation::text::width("I", 64.),
    );
    let line = Shape::stroke(
        Tool::Line,
        Color::Blue,
        Stroke {
            start: Position { x: 30., y: 60. },
            end: Position { x: 100., y: 60. },
            width: 16.,
        },
    )
    .unwrap();
    let text_on_top = exported(&source, &[line.clone(), label.clone()]);
    let stroke_on_top = exported(&source, &[label, line]);
    let [_, red, green, blue] = Color::Black.rgb().to_be_bytes();
    let x = (30..100)
        .find(|&x| text_on_top.get_pixel(x, 60).0 == [red, green, blue, 255])
        .unwrap();
    let [_, red, green, blue] = Color::Blue.rgb().to_be_bytes();
    assert_eq!(stroke_on_top.get_pixel(x, 60).0, [red, green, blue, 255]);
}

#[test]
fn label_export_does_not_trust_the_display_width_cache() {
    let source = Source::blank(320, 100);
    let original = Shape::text(
        Color::Black,
        Position { x: 12., y: 8. },
        32.,
        Arc::from("MMMMMM AV"),
        280.,
    );
    let expected = source.export(std::slice::from_ref(&original)).unwrap();
    for width in [1., 0., 1_000_000.] {
        let mut changed = original.clone();
        let Mark::Text(text) = &mut changed.mark else {
            unreachable!()
        };
        text.width = width;
        assert!(
            source.export(&[changed]).unwrap() == expected,
            "width {width} changed exported ink"
        );
    }
}
