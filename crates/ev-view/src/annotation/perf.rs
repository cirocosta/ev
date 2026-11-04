//! Frames at the history limit, including a changing live vector.
use super::*;
use crate::bench::{self, Case, Sample, Timer};
use ev_gui::{App, AppContext as _};

pub const CASES: &[Case] = &[Case::new("annotation.drag_256", 8_333, drag)];

fn drag(cx: &mut App) -> Vec<Sample> {
    let image = Arc::new(RenderImage::new([image::Frame::new(
        image::RgbaImage::new(2048, 1280),
    )]));
    let window = bench::window(cx, |_, cx| {
        cx.new(|cx| {
            let mut editor = Editor::new(image, 2048, 1280, cx);
            editor.shapes = (0..MAX_SHAPES)
                .map(|i| Shape {
                    tool: if i % 2 == 0 {
                        Tool::Arrow
                    } else {
                        Tool::Rectangle
                    },
                    color: [Color::Red, Color::Blue, Color::Yellow][i % 3],
                    start: Position {
                        x: (i % 16) as f32 * 110.,
                        y: (i / 16) as f32 * 65.,
                    },
                    end: Position {
                        x: (i % 16) as f32 * 110. + 180.,
                        y: (i / 16) as f32 * 65. + 100.,
                    },
                    width: 4.,
                })
                .collect();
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
                        tool: Tool::Arrow,
                        color: Color::Red,
                        start: Position { x: 100., y: 100. },
                        end: Position {
                            x: 500. + frame as f32 * 4.,
                            y: 700.,
                        },
                        width: 4.,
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
