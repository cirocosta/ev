//! Frames at the history limit, including a changing live vector.
use super::*;
use crate::bench::{self, Case, Sample, Timer};
use ev_gui::{App, AppContext as _};

pub const CASES: &[Case] = &[
    Case::new("annotation.drag_256", 8_333, drag),
    Case::new("annotation.freehand_256", 16_667, freehand),
];

fn arrow(i: usize) -> Shape {
    let start = Position {
        x: (i % 16) as f32 * 110.,
        y: (i / 16) as f32 * 65.,
    };
    let stroke = Stroke {
        start,
        end: Position {
            x: start.x + 180.,
            y: start.y + 100.,
        },
        width: 4.,
    };
    let mark = if i.is_multiple_of(2) {
        Mark::Arrow(stroke)
    } else {
        Mark::Rectangle(stroke)
    };
    Shape {
        color: [Color::Red, Color::Blue, Color::Yellow][i % 3],
        mark,
    }
}

fn drag(cx: &mut App) -> Vec<Sample> {
    let image = Arc::new(RenderImage::new(image::RgbaImage::new(2048, 1280)));
    let window = bench::window(cx, |_, cx| {
        cx.new(|cx| {
            let mut editor = Editor::new(image, 2048, 1280, cx);
            editor.shapes = (0..MAX_SHAPES).map(arrow).collect();
            editor
        })
    });
    bench::draw(cx, window);
    let samples = (0..200)
        .map(|frame| {
            let timer = Timer::start();
            window
                .update(cx, |editor, _, cx| {
                    // deliberately includes the live path at the cap: a worst-case
                    // frame, even though new gestures are refused at the cap.
                    editor.live = Some(Shape {
                        color: Color::Red,
                        mark: Mark::Arrow(Stroke {
                            start: Position { x: 100., y: 100. },
                            end: Position {
                                x: 500. + frame as f32 * 4.,
                                y: 700.,
                            },
                            width: 4.,
                        }),
                    });
                    cx.notify();
                })
                .unwrap();
            timer.stop() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    samples
}

/// The same frame budget with a full-length freehand stroke on top: 1024
/// points are 1023 path segments from one mark.
fn freehand(cx: &mut App) -> Vec<Sample> {
    let image = Arc::new(RenderImage::new(image::RgbaImage::new(2048, 1280)));
    let window = bench::window(cx, |_, cx| {
        cx.new(|cx| {
            let mut editor = Editor::new(image, 2048, 1280, cx);
            editor.shapes = (0..MAX_SHAPES).map(arrow).collect();
            editor
        })
    });
    let points: Arc<Vec<Position>> = Arc::new(
        (0..MAX_POINTS)
            .map(|i| Position {
                x: 100. + (i % 64) as f32 * 30.,
                y: 200. + (i / 64) as f32 * 60.,
            })
            .collect(),
    );
    bench::draw(cx, window);
    let samples = (0..200)
        .map(|frame| {
            let timer = Timer::start();
            window
                .update(cx, |editor, _, cx| {
                    let mut stroke = points.clone();
                    Arc::make_mut(&mut stroke).push(Position {
                        x: 100. + frame as f32 * 3.,
                        y: 900.,
                    });
                    editor.live = Some(Shape {
                        color: Color::Black,
                        mark: Mark::Freehand(
                            Stroke {
                                start: points[0],
                                end: points[MAX_POINTS - 1],
                                width: 4.,
                            },
                            stroke,
                        ),
                    });
                    cx.notify();
                })
                .unwrap();
            timer.stop() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    samples
}
