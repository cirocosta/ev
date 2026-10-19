//! Native editor frames, whole-file block edits, and long-line mapping.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, EntityInputHandler, ScrollDelta, WindowHandle, point, px};
use unicode_segmentation::UnicodeSegmentation as _;

use super::{FileEditor, display_segment};
use crate::bench::{self, Case};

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
fn editor_type(cx: &mut App) -> Vec<Duration> {
    let window = window(cx, 10_000);
    window
        .update(cx, |editor, _, cx| editor.sync_command("o", cx))
        .unwrap();
    bench::draw(cx, window);
    let frames = (0..FRAMES)
        .map(|i| {
            let start = Instant::now();
            window
                .update(cx, |editor, window, cx| {
                    let key = if i % 40 == 39 { "\n" } else { "x" };
                    editor.replace_text_in_range(None, key, window, cx);
                })
                .unwrap();
            start.elapsed() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames while scrolling a block selection that spans the whole file.
fn editor_visual_block(cx: &mut App) -> Vec<Duration> {
    let window = window(cx, 1);
    window
        .update(cx, |editor, _, cx| {
            editor.sync_command("ctrl-v", cx);
            editor.sync_command("G", cx);
        })
        .unwrap();
    let frames = (0..FRAMES)
        .map(|_| {
            let start = Instant::now();
            window
                .update(cx, |editor, _, cx| {
                    editor.scroll(ScrollDelta::Pixels(point(px(0.), px(22.))), cx);
                })
                .unwrap();
            start.elapsed() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Frames after each wheel step down the file, then back up.
fn editor_scroll(cx: &mut App) -> Vec<Duration> {
    let window = window(cx, 10_000);
    let frames = (0..FRAMES)
        .map(|i| {
            let dy = if i < FRAMES / 2 { -22. } else { 22. };
            let start = Instant::now();
            window
                .update(cx, |editor, _, cx| {
                    editor.scroll(ScrollDelta::Pixels(point(px(0.), px(dy))), cx);
                })
                .unwrap();
            start.elapsed() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}

/// Each sample starts with a fresh whole-file selection; setup is untimed.
/// Change includes first-row typing and Escape-time replication/commit.
fn block_edit(cx: &mut App, key: &str) -> Vec<Duration> {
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
            let start = Instant::now();
            window
                .update(cx, |editor, window, cx| {
                    editor.sync_command(key, cx);
                    if key == "c" {
                        editor.replace_text_in_range(None, "NEW", window, cx);
                        editor.sync_command("escape", cx);
                    }
                })
                .unwrap();
            start.elapsed() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    samples
}

/// A 768 KiB Unicode/tab line, with the viewport near its far end.
fn long_line_map(_: &mut App) -> Vec<Duration> {
    let text = "abcd\t😀e\u{301}".repeat(1 << 16);
    let skip = text.graphemes(true).count() - 128;
    (0..20)
        .map(|_| {
            let start = Instant::now();
            std::hint::black_box(display_segment(std::hint::black_box(&text), skip));
            start.elapsed()
        })
        .collect()
}
