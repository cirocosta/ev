//! Native editor frames, whole-file block edits, and long-line mapping.

use std::fmt::Write as _;

use ev_gui::{App, AppContext as _, EntityInputHandler, ScrollDelta, WindowHandle, point, px};
use unicode_segmentation::UnicodeSegmentation as _;

use super::{FileEditor, display_segment};
use crate::bench::{self, Case, Sample, Timer};

pub const CASES: &[Case] = &[
    // a keystroke edits the text and draws one viewport of it.
    Case::new("editor.type", 8_333, editor_type),
    // a wheel step moves the viewport three rows.
    Case::new("editor.scroll", 8_333, editor_scroll),
    // a selection spanning the file must still paint only the viewport.
    Case::new("editor.visual_block", 8_333, editor_visual_block),
    Case::new("editor.block_delete", 8_333, |cx| block_edit(cx, "d")),
    Case::new("editor.block_change", 8_333, |cx| block_edit(cx, "c")),
    Case::new("editor.block_undo", 8_333, |cx| block_edit(cx, "u")),
    Case::new("editor.block_redo", 8_333, |cx| block_edit(cx, "ctrl-r")),
    // prefix traversal remains linear; this isolates it from shaping.
    Case::new("editor.long_line_map", 8_333, long_line_map),
    // keep plain workloads comparable; syntax readiness is explicit below.
    Case::new("editor.syntax_open", 100_000, |cx| syntax_open(cx, true)),
    Case::new("editor.syntax_type", 8_333, |cx| {
        syntax_type(cx, true, false)
    }),
    Case::new("editor.syntax_scroll", 8_333, |cx| syntax_scroll(cx, true)),
    // readiness may span frames; the worker has a separate 100 ms budget.
    Case::new("editor.syntax_delimiter", 100_000, |cx| {
        syntax_delimiter(cx, true, false)
    }),
    // worker-thread CPU/instructions and Rust allocations, not UI-frame costs.
    Case::new("editor.highlight_worker_type", 100_000, |cx| {
        syntax_type(cx, true, true)
    }),
    Case::new("editor.highlight_worker_delimiter", 100_000, |cx| {
        syntax_delimiter(cx, true, true)
    }),
    // neither immediate frames nor result paints wait for parser completion.
    Case::new("editor.highlight_type_frame", 8_333, |cx| {
        syntax_frame(cx, false, false)
    }),
    Case::new("editor.highlight_type_paint", 8_333, |cx| {
        syntax_frame(cx, false, true)
    }),
    Case::new("editor.highlight_scroll_frame", 8_333, |cx| {
        syntax_frame(cx, true, false)
    }),
    Case::new("editor.highlight_scroll_paint", 8_333, |cx| {
        syntax_frame(cx, true, true)
    }),
    // identical source and two-frame readiness path, without grammar work.
    Case::new("editor.reference_open", 100_000, |cx| {
        syntax_open(cx, false)
    }),
    Case::new("editor.reference_type", 8_333, |cx| {
        syntax_type(cx, false, false)
    }),
    Case::new("editor.reference_scroll", 8_333, |cx| {
        syntax_scroll(cx, false)
    }),
    Case::new("editor.reference_delimiter", 8_333, |cx| {
        syntax_delimiter(cx, false, false)
    }),
];

const FRAMES: usize = 200;

/// About 1 MiB of source code in lines of some 50 bytes.
fn source() -> String {
    let mut text = String::with_capacity(1 << 20);
    let mut i = 0;
    while text.len() < 1 << 20 {
        let _ = writeln!(text, "    let value_{i} = compute(value, {i}); // step");
        i += 1;
    }
    text
}

/// A window of the editor on the file, at `line`, drawn once.
fn window(cx: &mut App, line: usize) -> WindowHandle<FileEditor> {
    let text = source();
    let window = bench::window(cx, |_, cx| cx.new(|cx| FileEditor::new(text, line, cx)));
    bench::draw(cx, window);
    window
}

/// Frames after each keystroke in insert mode, halfway through the file,
/// with a newline every 40 characters.
fn editor_type(cx: &mut App) -> Vec<Sample> {
    let window = window(cx, 10_000);
    window
        .update(cx, |editor, _, cx| editor.sync_command("o", cx))
        .unwrap();
    bench::draw(cx, window);
    let frames = (0..FRAMES)
        .map(|i| {
            let start = Timer::start();
            window
                .update(cx, |editor, window, cx| {
                    let key = if i % 40 == 39 { "\n" } else { "x" };
                    editor.replace_text_in_range(None, key, window, cx);
                })
                .unwrap();
            start.stop() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames while scrolling a block selection that spans the whole file.
fn editor_visual_block(cx: &mut App) -> Vec<Sample> {
    let window = window(cx, 1);
    window
        .update(cx, |editor, _, cx| {
            editor.sync_command("ctrl-v", cx);
            editor.sync_command("G", cx);
        })
        .unwrap();
    let frames = (0..FRAMES)
        .map(|_| {
            let start = Timer::start();
            window
                .update(cx, |editor, window, cx| {
                    editor.scroll(ScrollDelta::Pixels(point(px(0.), px(22.))), window, cx);
                })
                .unwrap();
            start.stop() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames after each wheel step down the file, then back up.
fn editor_scroll(cx: &mut App) -> Vec<Sample> {
    let window = window(cx, 10_000);
    let frames = (0..FRAMES)
        .map(|i| {
            let dy = if i < FRAMES / 2 { -22. } else { 22. };
            let start = Timer::start();
            window
                .update(cx, |editor, window, cx| {
                    editor.scroll(ScrollDelta::Pixels(point(px(0.), px(dy))), window, cx);
                })
                .unwrap();
            start.stop() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Each sample starts with a fresh whole-file selection; setup is untimed.
/// Change includes first-row typing and Escape-time replication/commit.
fn block_edit(cx: &mut App, key: &str) -> Vec<Sample> {
    let source = source();
    let window = window(cx, 1);
    let samples = (0..20)
        .map(|_| {
            window
                .update(cx, |editor, _, cx| {
                    editor.replace(source.clone(), 1, cx);
                    editor.sync_command("ctrl-v", cx);
                    editor.sync_command("G", cx);
                    if matches!(key, "u" | "ctrl-r") {
                        editor.sync_command("d", cx);
                    }
                    if key == "ctrl-r" {
                        editor.sync_command("u", cx);
                    }
                })
                .unwrap();
            bench::draw(cx, window);
            let start = Timer::start();
            window
                .update(cx, |editor, window, cx| {
                    editor.sync_command(key, cx);
                    if key == "c" {
                        editor.replace_text_in_range(None, "NEW", window, cx);
                        editor.sync_command("escape", cx);
                    }
                })
                .unwrap();
            start.stop() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    samples
}

/// A 768 KiB Unicode/tab line, with the viewport near its far end.
fn long_line_map(_: &mut App) -> Vec<Sample> {
    let text = "abcd\t😀e\u{301}".repeat(1 << 16);
    let skip = text.graphemes(true).count() - 128;
    (0..20)
        .map(|_| {
            let start = Timer::start();
            std::hint::black_box(display_segment(std::hint::black_box(&text), skip));
            start.stop()
        })
        .collect()
}

/// Valid Rust below the highlighting size limit, without changing plain fixtures.
fn syntax_source() -> String {
    let mut text = String::with_capacity(1 << 20);
    let unit =
        "fn compute(value: usize) -> usize {\n    let next = value + 42; // step\n    next\n}\n";
    // leave room for typing and delimiter edits without crossing the cap.
    while text.len() + unit.len() <= (1 << 20) - 4096 {
        text.push_str(unit);
    }
    text
}

fn syntax_window(
    cx: &mut App,
    text: String,
    line: usize,
    highlighted: bool,
) -> WindowHandle<FileEditor> {
    bench::window(cx, |_, cx| {
        cx.new(|cx| {
            let mut editor = FileEditor::new(text, line, cx);
            if highlighted {
                editor.set_path("fixture.rs", cx);
            }
            editor
        })
    })
}

/// Prepaint dispatches work; the blocked perf loop cannot poll ev-gui tasks.
/// Call inside the end-to-end timer, never add these nested draw samples.
fn syntax_ready(cx: &mut App, window: WindowHandle<FileEditor>, highlighted: bool) {
    bench::draw(cx, window);
    window
        .update(cx, |editor, _, cx| {
            editor.settle_highlighting();
            assert!(
                !highlighted || editor.highlighted(),
                "current revision must have syntax spans"
            );
            cx.notify();
        })
        .unwrap();
    bench::draw(cx, window);
}

/// Fresh editor/worker readiness, not cold process-wide font/grammar caches.
fn syntax_open(cx: &mut App, highlighted: bool) -> Vec<Sample> {
    let text = syntax_source();
    (0..20)
        .map(|_| {
            let text = text.clone();
            let start = Timer::start();
            let window = syntax_window(cx, text, 10_000, highlighted);
            syntax_ready(cx, window, highlighted);
            let sample = start.stop();
            bench::close(cx, window);
            sample
        })
        .collect()
}

/// Each key includes dispatch, current-revision worker completion and paint.
fn syntax_type(cx: &mut App, highlighted: bool, worker: bool) -> Vec<Sample> {
    let window = syntax_window(cx, syntax_source(), 10_000, highlighted);
    window
        .update(cx, |editor, _, cx| editor.sync_command("o", cx))
        .unwrap();
    syntax_ready(cx, window, highlighted);
    let samples = (0..FRAMES)
        .map(|i| {
            let start = (!worker).then(Timer::start);
            window
                .update(cx, |editor, window, cx| {
                    let key = if i % 40 == 39 { "\n" } else { "x" };
                    editor.replace_text_in_range(None, key, window, cx);
                })
                .unwrap();
            syntax_ready(cx, window, highlighted);
            syntax_sample(cx, window, start)
        })
        .collect();
    bench::close(cx, window);
    samples
}

/// End-to-end viewport readiness; initial parsing is untimed and settled.
fn syntax_scroll(cx: &mut App, highlighted: bool) -> Vec<Sample> {
    let window = syntax_window(cx, syntax_source(), 10_000, highlighted);
    syntax_ready(cx, window, highlighted);
    let samples = (0..FRAMES)
        .map(|i| {
            let dy = if i < FRAMES / 2 { -22. } else { 22. };
            let start = Timer::start();
            window
                .update(cx, |editor, window, cx| {
                    editor.scroll(ScrollDelta::Pixels(point(px(0.), px(dy))), window, cx);
                })
                .unwrap();
            syntax_ready(cx, window, highlighted);
            start.stop()
        })
        .collect();
    bench::close(cx, window);
    samples
}

/// Opening/removing a block comment changes lexical state through the file.
fn syntax_delimiter(cx: &mut App, highlighted: bool, worker: bool) -> Vec<Sample> {
    let window = syntax_window(cx, syntax_source(), 1, highlighted);
    syntax_ready(cx, window, highlighted);
    let samples = (0..20)
        .map(|i| {
            let start = (!worker).then(Timer::start);
            window
                .update(cx, |editor, window, cx| {
                    let (range, text) = if i % 2 == 0 { (0..0, "/*") } else { (0..2, "") };
                    editor.replace_text_in_range(Some(range), text, window, cx);
                })
                .unwrap();
            syntax_ready(cx, window, highlighted);
            syntax_sample(cx, window, start)
        })
        .collect();
    bench::close(cx, window);
    samples
}

// measure the synchronous frame separately from asynchronous coloring latency.
fn syntax_frame(cx: &mut App, scrolling: bool, completion: bool) -> Vec<Sample> {
    let window = syntax_window(cx, syntax_source(), 10_000, true);
    if !scrolling {
        window
            .update(cx, |editor, _, cx| editor.sync_command("o", cx))
            .unwrap();
    }
    syntax_ready(cx, window, true);
    let samples = (0..FRAMES)
        .map(|i| {
            if completion {
                syntax_frame_change(cx, window, scrolling, i);
                bench::draw(cx, window);
                window
                    .update(cx, |editor, _, cx| {
                        assert!(
                            !editor.highlighted(),
                            "completion paint must require a fresh syntax result"
                        );
                        editor.settle_highlighting();
                        assert!(editor.highlighted(), "paint must use current syntax");
                        cx.notify();
                    })
                    .unwrap();
                bench::draw(cx, window)
            } else {
                let start = Timer::start();
                syntax_frame_change(cx, window, scrolling, i);
                let sample = start.stop() + bench::draw(cx, window);
                syntax_ready(cx, window, true);
                sample
            }
        })
        .collect();
    bench::close(cx, window);
    samples
}

fn syntax_frame_change(cx: &mut App, window: WindowHandle<FileEditor>, scrolling: bool, i: usize) {
    window
        .update(cx, |editor, window, cx| {
            if scrolling {
                // exceed the eight-row syntax padding on every sample, including reversal.
                // 100 steps of 16 rows stay near line 10,000 in the 1 MiB fixture.
                let step = editor.line_height * 16.;
                let dy = if i < FRAMES / 2 { -step } else { step };
                editor.scroll(ScrollDelta::Pixels(point(px(0.), dy)), window, cx);
            } else {
                let key = if i % 40 == 39 { "\n" } else { "x" };
                editor.replace_text_in_range(None, key, window, cx);
            }
        })
        .unwrap();
}

// tree-sitter C malloc is not counted by the Rust allocator; process RSS is separate.
// consume only the accepted worker result, never a UI-thread timer or stale revision.
fn syntax_sample(cx: &mut App, window: WindowHandle<FileEditor>, timer: Option<Timer>) -> Sample {
    if let Some(timer) = timer {
        return timer.stop();
    }
    window
        .update(cx, |editor, _, _| {
            editor
                .highlighting
                .take_worker_sample(editor.buffer.revision())
                .expect("current worker sample must be consumed exactly once")
        })
        .unwrap()
}
