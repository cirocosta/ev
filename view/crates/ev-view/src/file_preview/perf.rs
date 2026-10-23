//! Real-platform frames while scrolling bounded file previews.
use super::{FilePreview, prepare, prepared::Prepared};
use crate::bench::{self, Case, Sample, Timer};
use gpui::{App, AppContext as _};

pub const CASES: &[Case] = &[
    Case::new("preview.markdown_scroll", 8_333, |cx| {
        scroll(cx, &MARKDOWN.repeat(1000))
    }),
    Case::new("preview.mermaid_scroll", 8_333, |cx| {
        scroll(cx, &MERMAID.repeat(8))
    }),
    Case::new("preview.rich_scroll", 8_333, |cx| {
        scroll(cx, &RICH.repeat(40))
    }),
];

const MARKDOWN: &str =
    "## Heading\n\nA paragraph with **bold**, `code`, and [a link](https://example.com).\n\n";
const MERMAID: &str =
    "# Diagram\n\n```mermaid\nflowchart LR\nA --> B\nB --> C\n```\n\nA paragraph.\n\n";
/// Tables fitted to the pane and colored code fences, as previews draw them.
const RICH: &str = "| Work | State and role | Owner |\n|---|---|---|\n| SHOP-4662 | a long description that the preview fits to its pane instead of the prose column | someone |\n| SHOP-1 | short | x |\n\n```rust\nfn main() {\n    let answer = 42; // the answer\n    println!(\"{answer}\");\n}\n```\n\n";

fn scroll(cx: &mut App, source: &str) -> Vec<Sample> {
    // parsing is untimed: these cases measure scrolling, not task scheduling.
    let mut blocks = prepare(source).unwrap();
    let window = bench::window(cx, |_, cx| {
        cx.new(|cx| {
            let mut preview = FilePreview::new(String::new(), cx);
            preview.parsing = None;
            let highlights = std::rc::Rc::make_mut(&mut preview.highlights);
            for block in &mut blocks {
                block.highlights(highlights);
            }
            preview.blocks = blocks.into_iter().map(Prepared::restore).collect();
            preview.status = None;
            preview.list.reset(preview.blocks.len());
            preview
        })
    });
    bench::draw(cx, window);
    let frames = (0..200)
        .map(|i| {
            let start = Timer::start();
            window
                .update(cx, |preview, _, cx| {
                    let count = preview.blocks.len();
                    let index = if i < 100 { i } else { 199 - i };
                    preview.list.scroll_to_reveal_item(index % count);
                    cx.notify();
                })
                .unwrap();
            start.stop() + bench::draw(cx, window)
        })
        .collect();
    bench::close(cx, window);
    frames
}
