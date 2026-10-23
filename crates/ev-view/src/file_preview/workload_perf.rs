//! Preview preparation and worker-to-UI ownership handoff without native frames.

use super::{prepare, prepared::Prepared, syntax};
use crate::bench::{Timer, headless};
use std::{collections::HashMap, fmt::Write as _, hint::black_box};

fn handoff(mut blocks: Vec<Prepared>) {
    let mut highlights = HashMap::new();
    for block in &mut blocks {
        block.highlights(&mut highlights);
    }
    let blocks: Vec<_> = blocks.into_iter().map(Prepared::restore).collect();
    drop(black_box((blocks, highlights)));
}

#[test]
#[ignore = "manual headless performance comparison"]
fn bench_workload_preview_handoff() {
    for (name, source) in [
        (
            "render.handoff_plain",
            "# Plain\n\nA paragraph.".to_string(),
        ),
        (
            "render.handoff_code",
            (0..60).fold(String::new(), |mut text, i| {
                write!(
                    text,
                    "> ```json\n> {{\"value\": {i}, \"text\": \"界\"}}\n> ```\n\n"
                )
                .unwrap();
                text
            }),
        ),
    ] {
        headless::measure(name, source.len(), || {
            let blocks = prepare(&source).unwrap();
            let timer = Timer::start();
            handoff(black_box(blocks));
            (timer.stop(), 1)
        });
    }
}

#[test]
#[ignore = "manual headless performance comparison"]
fn bench_workload_preview_prepare() {
    for (name, source) in [
        (
            "render.prepare_plain",
            "# Plain\n\nA paragraph.".to_string(),
        ),
        (
            "render.prepare_code",
            (0..30).fold(String::new(), |mut text, i| {
                write!(
                    text,
                    "```json\n{{\"value\": {i}, \"text\": \"界\"}}\n```\n\n"
                )
                .unwrap();
                text
            }),
        ),
    ] {
        headless::measure(name, source.len(), || {
            let timer = Timer::start();
            handoff(black_box(prepare(black_box(&source)).unwrap()));
            (timer.stop(), 1)
        });
    }
}

#[test]
#[ignore = "manual headless performance comparison"]
fn bench_workload_fence_highlight() {
    for (name, fence) in [
        ("render.fence_lower", "json"),
        ("render.fence_upper", "JSON"),
        ("render.fence_unknown", "unknown"),
        ("render.fence_unicode", "jSÖn"),
    ] {
        let source = "{\"value\": 42}";
        headless::measure(name, source.len(), || {
            let timer = Timer::start();
            for _ in 0..4 {
                drop(black_box(syntax::highlight(
                    black_box(fence),
                    black_box(source),
                )));
            }
            (timer.stop(), 4)
        });
    }
}
