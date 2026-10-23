//! Headless parsing operations; no font shaping or native frame claims.

use super::{code_spans, inline};
use crate::bench::{Timer, headless};
use std::hint::black_box;

#[test]
#[ignore = "manual headless performance comparison"]
fn bench_workload_inline() {
    for (name, source) in [
        ("render.inline_plain", "a short fact".to_string()),
        (
            "render.inline_styled",
            "**bold** and *italic* with [safe](https://example.test) and `code` ".repeat(40),
        ),
        ("render.inline_fallback", "- first\n- second\n".repeat(8)),
    ] {
        headless::measure(name, source.len(), || {
            let timer = Timer::start();
            for _ in 0..8 {
                drop(black_box(inline(black_box(&source))));
            }
            (timer.stop(), 8)
        });
    }
}

#[test]
#[ignore = "manual headless performance comparison"]
fn bench_workload_code_spans() {
    for (name, source) in [
        (
            "render.code_plain",
            "ordinary prompt without code".to_string(),
        ),
        ("render.code_small", "check `source.rs` now".to_string()),
        (
            "render.code_many",
            "界 **literal** [label](https://example.test) `small code` and ``contains ` tick`` "
                .repeat(80),
        ),
        (
            "render.code_unmatched",
            format!("{} `unmatched", "界 literal \\`escaped\\` ".repeat(20)),
        ),
    ] {
        headless::measure(name, source.len(), || {
            let timer = Timer::start();
            for _ in 0..8 {
                drop(black_box(code_spans(black_box(&source))));
            }
            (timer.stop(), 8)
        });
    }
}
