//! Frames of a long review in the window: scrolling it, resizing it, and
//! changing its format. The server sends at most 8,192 lines and 384 KiB
//! of a patch, and 8 KiB of a line; one file of 50,000 lines is past that.

use ev_gauge::Case;
use ev_host::{Event, Scroll, ScrollUnit};

use super::{Bench, CALM, Run, Spec, Sums, WIDTH, finish, quiet, with_world};

/// Files, rows a file, and the least bytes of a line.
type Shape = (usize, usize, usize);

const FILES: Shape = (5000, 10, 0);
const LINES: Shape = (1, 50_000, 100);
const WIDE: Shape = (8, 48, 8 * 1024 - 64);

pub(crate) const CASES: &[Case] = &[
    Case::new("desk.review_scroll.5000_files", 0, |run| scroll(run, FILES)).report_only(),
    Case::new("desk.review_scroll.50k_lines", 0, |run| scroll(run, LINES)).report_only(),
    Case::new("desk.review_scroll.8k_wide", 0, |run| scroll(run, WIDE)).report_only(),
    Case::new("desk.review_resize.5000_files", 0, |run| resize(run, FILES)).report_only(),
    Case::new("desk.review_resize.50k_lines", 0, |run| resize(run, LINES)).report_only(),
    Case::new("desk.review_resize.8k_wide", 0, |run| resize(run, WIDE)).report_only(),
    Case::new("desk.review_format.5000_files", 0, |run| format(run, FILES)).report_only(),
    Case::new("desk.review_format.50k_lines", 0, |run| format(run, LINES)).report_only(),
    Case::new("desk.review_format.8k_wide", 0, |run| format(run, WIDE)).report_only(),
];

fn with_review(
    run: &mut Run,
    (files, rows, wide): Shape,
    body: impl FnOnce(&mut dyn Bench, &mut Run),
) {
    let spec = Spec {
        follows: 1,
        replay: 200,
        ..CALM
    };
    with_world(spec, run, |bench, run| {
        bench.settle(&mut |desk| quiet(desk));
        bench.desk().stage_stack(files, rows, wide);
        settle(bench);
        body(bench, run);
    });
}

fn settle(bench: &mut dyn Bench) {
    bench.nudge();
    bench.settle(&mut |desk| desk.staged_stack().is_some_and(|stack| stack.drawn()));
}

/// Wheel steps through rows that were not on screen before.
fn scroll(run: &mut Run, shape: Shape) {
    with_review(run, shape, |bench, run| {
        let mut sums = Sums::default();
        for _ in 0..200 {
            bench.send(Event::Scroll(
                Scroll::new((0.0, -120.0), ScrollUnit::Pixels).with_position((WIDTH * 0.6, 500.0)),
            ));
            bench.sample(run, &mut sums);
        }
        finish(bench, run, &sums);
    });
}

/// A live resize that stays wide enough for the split format.
fn resize(run: &mut Run, shape: Shape) {
    with_review(run, shape, |bench, run| {
        let mut sums = Sums::default();
        for step in 0_u8..100 {
            bench.resize(run, &mut sums, 1100.0 + 4.0 * f32::from(step % 50));
        }
        finish(bench, run, &sums);
    });
}

/// The frame that changes between the unified and the split format.
fn format(run: &mut Run, shape: Shape) {
    with_review(run, shape, |bench, run| {
        let mut sums = Sums::default();
        for _ in 0..40 {
            let mut stack = bench.desk().staged_stack().expect("staged review");
            let before = stack.rows();
            stack.toggle();
            bench.nudge();
            bench.sample(run, &mut sums);
            let after = bench.desk().staged_stack().expect("staged review").rows();
            assert_ne!(before, after, "the frame took the other format");
            settle(bench);
        }
        finish(bench, run, &sums);
    });
}
