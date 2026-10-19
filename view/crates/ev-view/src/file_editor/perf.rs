//! Cases for `ev-view perf` of the native file editor on a 1 MiB file:
//! frames as the reader types in the middle of it, and frames as the
//! reader scrolls through it.

use std::fmt::Write as _;
use std::time::{Duration, Instant};

use gpui::{App, AppContext as _, EntityInputHandler, WindowHandle, point, px};

use super::FileEditor;
use crate::bench::{self, Case};

pub const CASES: &[Case] = &[
    // a keystroke edits the text and draws one viewport of it.
    Case::new("editor.type", 8_333, editor_type),
    // a wheel step moves the viewport three rows.
    Case::new("editor.scroll", 8_333, editor_scroll),
    // a selection spanning the file must still paint only the viewport.
    Case::new("editor.visual_block", 8_333, editor_visual_block),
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
                    editor.scroll(point(px(0.), px(22.)), cx);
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
                .update(cx, |editor, _, cx| editor.scroll(point(px(0.), px(dy)), cx))
                .unwrap();
            start.elapsed() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}
