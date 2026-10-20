//! Real-platform frames while scrolling bounded file previews.
use super::{FilePreview, prepare, prepared::Prepared};
use crate::bench::{self, Case};
use gpui::{App, AppContext as _};
use std::time::{Duration, Instant};

pub const CASES: &[Case] = &[
    Case::new("preview.markdown_scroll", 8_333, |cx| scroll(cx, false)),
    Case::new("preview.mermaid_scroll", 8_333, |cx| scroll(cx, true)),
];

fn scroll(cx: &mut App, mermaid: bool) -> Vec<Duration> {
    let source = if mermaid {
        "# Diagram\n\n```mermaid\nflowchart LR\nA --> B\nB --> C\n```\n\nA paragraph.\n\n".repeat(8)
    } else {
        "## Heading\n\nA paragraph with **bold**, `code`, and [a link](https://example.com).\n\n"
            .repeat(1000)
    };
    // parsing is untimed: these cases measure scrolling, not task scheduling.
    let blocks = prepare(&source).unwrap();
    let window = bench::window(cx, |_, cx| {
        cx.new(|cx| {
            let mut preview = FilePreview::new(String::new(), cx);
            preview.parsing = None;
            preview.blocks = blocks.into_iter().map(Prepared::restore).collect();
            preview.status = None;
            preview.list.reset(preview.blocks.len());
            preview
        })
    });
    bench::draw(cx, window);
    let frames = (0..200)
        .map(|i| {
            let start = Instant::now();
            window
                .update(cx, |preview, _, cx| {
                    let count = preview.blocks.len();
                    let index = if i < 100 { i } else { 199 - i };
                    preview.list.scroll_to_reveal_item(index % count);
                    cx.notify();
                })
                .unwrap();
            start.elapsed() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}
