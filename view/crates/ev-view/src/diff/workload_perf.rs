//! Complete diff model construction, excluding fixture setup.

use super::{from_facts, from_texts};
use crate::bench::{Timer, headless};
use ev_protocol::{DiffFacts, Hunk};
use std::{fmt::Write as _, hint::black_box};

#[test]
#[ignore = "manual headless performance comparison"]
fn bench_workload_diff_facts() {
    for count in [1, 500] {
        let facts = DiffFacts {
            path: "source.rs".into(),
            hunks: vec![Hunk {
                old_start: 1,
                old_lines: count,
                new_start: 1,
                new_lines: count,
                section: "fn source() {".into(),
                lines: (0..count).map(|i| format!(" line {i}\t界")).collect(),
            }],
            more: 3,
        };
        let name = format!("render.diff_facts_{count}");
        let bytes = facts.hunks[0].lines.iter().map(String::len).sum();
        headless::measure(&name, bytes, || {
            let timer = Timer::start();
            for _ in 0..4 {
                drop(black_box(from_facts(black_box(&facts))));
            }
            (timer.stop(), 4)
        });
    }
}

#[test]
#[ignore = "manual headless performance comparison"]
fn bench_workload_diff_texts() {
    for (name, count, common) in [
        ("render.diff_text_small", 4, true),
        ("render.diff_text_prefix", 400, true),
        ("render.diff_text_no_prefix", 400, false),
        ("render.diff_text_fallback", 501, true),
    ] {
        let old = (0..count).fold(String::new(), |mut text, i| {
            writeln!(text, "line {i} old").unwrap();
            text
        });
        let new = (0..count).fold(String::new(), |mut text, i| {
            let version = if common && i + 1 < count {
                "old"
            } else {
                "new"
            };
            writeln!(text, "line {i} {version}").unwrap();
            text
        });
        headless::measure(name, old.len() + new.len(), || {
            let timer = Timer::start();
            drop(black_box(from_texts(black_box(&old), black_box(&new))));
            (timer.stop(), 1)
        });
    }
}
