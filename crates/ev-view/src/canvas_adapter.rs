//! Conversion between the durable canvas marks and the native editor's shapes.
//!
//! IDs and array order belong to the document, not to the rendering geometry.

use std::sync::Arc;

use ev_protocol::{CanvasColor, CanvasMark, CanvasMarkKind, CanvasPoint, CanvasStroke};

use crate::annotation::geometry::{Color, Mark, Position, Shape, Stroke, Text};

fn position(point: CanvasPoint) -> Position {
    Position {
        x: point.x,
        y: point.y,
    }
}

fn point(position: Position) -> CanvasPoint {
    CanvasPoint {
        x: position.x,
        y: position.y,
    }
}

fn stroke(value: CanvasStroke) -> Stroke {
    Stroke {
        start: position(value.start),
        end: position(value.end),
        width: value.width,
    }
}

fn wire_stroke(value: Stroke) -> CanvasStroke {
    CanvasStroke {
        start: point(value.start),
        end: point(value.end),
        width: value.width,
    }
}

/// Preserve the supplied IDs and stacking order when opening a revision.
pub(crate) fn into_shapes(marks: Vec<CanvasMark>) -> Vec<(String, Shape)> {
    marks
        .into_iter()
        .map(|mark| {
            let color = match mark.color {
                CanvasColor::Red => Color::Red,
                CanvasColor::Blue => Color::Blue,
                CanvasColor::Yellow => Color::Yellow,
                CanvasColor::Green => Color::Green,
                CanvasColor::Black => Color::Black,
            };
            let kind = match mark.mark {
                CanvasMarkKind::Arrow(value) => Mark::Arrow(stroke(value)),
                CanvasMarkKind::Line(value) => Mark::Line(stroke(value)),
                CanvasMarkKind::Rectangle(value) => Mark::Rectangle(stroke(value)),
                CanvasMarkKind::Ellipse(value) => Mark::Ellipse(stroke(value)),
                CanvasMarkKind::Freehand {
                    stroke: value,
                    points,
                } => Mark::Freehand(
                    stroke(value),
                    Arc::new(points.into_iter().map(position).collect()),
                ),
                CanvasMarkKind::Text {
                    at,
                    size,
                    body,
                    width,
                } => Mark::Text(Text {
                    at: position(at),
                    size,
                    body: Arc::from(body),
                    width,
                }),
            };
            (mark.id, Shape { color, mark: kind })
        })
        .collect()
}

/// Serialize the editor's ordered scene without generating or replacing IDs.
pub(crate) fn from_shapes(shapes: Vec<(String, Shape)>) -> Vec<CanvasMark> {
    shapes
        .into_iter()
        .map(|(id, shape)| {
            let color = match shape.color {
                Color::Red => CanvasColor::Red,
                Color::Blue => CanvasColor::Blue,
                Color::Yellow => CanvasColor::Yellow,
                Color::Green => CanvasColor::Green,
                Color::Black => CanvasColor::Black,
            };
            let mark = match shape.mark {
                Mark::Arrow(value) => CanvasMarkKind::Arrow(wire_stroke(value)),
                Mark::Line(value) => CanvasMarkKind::Line(wire_stroke(value)),
                Mark::Rectangle(value) => CanvasMarkKind::Rectangle(wire_stroke(value)),
                Mark::Ellipse(value) => CanvasMarkKind::Ellipse(wire_stroke(value)),
                Mark::Freehand(value, points) => CanvasMarkKind::Freehand {
                    stroke: wire_stroke(value),
                    points: points.iter().copied().map(point).collect(),
                },
                Mark::Text(value) => CanvasMarkKind::Text {
                    at: point(value.at),
                    size: value.size,
                    body: value.body.to_string(),
                    width: value.width,
                },
            };
            CanvasMark { id, color, mark }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[ev_gui::test]
    fn saved_marks_reopen_in_editor_with_their_ids(cx: &mut ev_gui::TestAppContext) {
        let shape = Shape {
            color: Color::Blue,
            mark: Mark::Line(Stroke {
                start: Position { x: 10., y: 20. },
                end: Position { x: 80., y: 90. },
                width: 4.,
            }),
        };
        let original = vec![("a".repeat(32), shape)];
        let saved = from_shapes(original.clone());
        let image = Arc::new(ev_gui::RenderImage::new(image::RgbaImage::new(128, 128)));
        let (editor, cx) =
            cx.add_window_view(|_, cx| crate::annotation::Editor::new(image, 128, 128, cx));
        editor.update(cx, |editor, cx| {
            editor.load_scene(into_shapes(saved.clone()), cx).unwrap();
            let reopened = editor
                .scene()
                .map(|(id, shape)| (id.to_owned(), shape.clone()))
                .collect();
            assert_eq!(from_shapes(reopened), saved);
        });
    }

    #[test]
    fn round_trip_preserves_ids_order_and_all_geometry() {
        let p = Position { x: 1.25, y: 2.5 };
        let q = Position { x: 9., y: 7. };
        let s = Stroke {
            start: p,
            end: q,
            width: 4.,
        };
        let shapes: Vec<(String, Shape)> = vec![
            (
                "a".into(),
                Shape {
                    color: Color::Red,
                    mark: Mark::Arrow(s),
                },
            ),
            (
                "b".into(),
                Shape {
                    color: Color::Blue,
                    mark: Mark::Line(s),
                },
            ),
            (
                "c".into(),
                Shape {
                    color: Color::Yellow,
                    mark: Mark::Rectangle(s),
                },
            ),
            (
                "d".into(),
                Shape {
                    color: Color::Green,
                    mark: Mark::Ellipse(s),
                },
            ),
            (
                "e".into(),
                Shape {
                    color: Color::Black,
                    mark: Mark::Freehand(s, Arc::new(vec![p, q])),
                },
            ),
            (
                "f".into(),
                Shape {
                    color: Color::Red,
                    mark: Mark::Text(Text {
                        at: p,
                        size: 32.,
                        body: Arc::from("é 🌍"),
                        width: 123.5,
                    }),
                },
            ),
        ];
        let shapes: Vec<_> = shapes
            .into_iter()
            .enumerate()
            .map(|(index, (_, shape))| (format!("{index:032x}"), shape))
            .collect();
        let marks = from_shapes(shapes.clone());
        let scene = ev_protocol::CanvasScene {
            schema: ev_protocol::CANVAS_SCHEMA,
            id: "a".repeat(32),
            name: "Drawing".into(),
            width: 128,
            height: 128,
            revision: 1,
            marks: marks.clone(),
            preview: ev_protocol::Attachment {
                reference: "b".repeat(64),
                mime: "image/png".into(),
                width: 128,
                height: 128,
                ..Default::default()
            },
        };
        scene.validate().unwrap();
        let reopened = into_shapes(marks);
        assert_eq!(reopened, shapes);

        // Reloading a document must not bake its marks into the background.
        // The same ordered geometry must produce the same exported bytes.
        let blank = crate::annotation::geometry::Source::blank(128, 128);
        let original: Vec<_> = shapes.into_iter().map(|(_, shape)| shape).collect();
        let restored: Vec<_> = reopened.into_iter().map(|(_, shape)| shape).collect();
        assert_eq!(
            blank.export(&original).unwrap(),
            blank.export(&restored).unwrap()
        );
    }
}
