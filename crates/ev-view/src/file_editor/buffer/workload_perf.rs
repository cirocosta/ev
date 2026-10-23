use super::*;
use crate::bench::{Timer, headless};
use std::hint::black_box;

#[test]
#[ignore = "manual headless performance comparison"]
fn bench_workload_buffer_operations() {
    for (name, rows) in [("small", 2), ("large", 4096)] {
        let source = "abc\t😀e\u{301}\r\n".repeat(rows);
        let mut buffer = Buffer::new(source.clone());
        buffer.command("ctrl-v");
        buffer.command("G");
        headless::measure(&format!("editor.visual_copy.{name}"), source.len(), || {
            let timer = Timer::start();
            for _ in 0..4 {
                black_box(buffer.visual_text());
            }
            (timer.stop(), 4)
        });
        let ranges: Vec<_> = (0..rows)
            .map(|row| {
                let at = buffer.row_start(row);
                at..at + 1
            })
            .collect();
        headless::measure(
            &format!("editor.block_edit_roundtrip.{name}"),
            source.len(),
            || {
                let mut changed = Buffer::new(source.clone());
                let timer = Timer::start();
                changed.splice_many(black_box(&ranges), "xyz");
                changed.undo(false);
                changed.undo(true);
                black_box(changed.text());
                let sample = timer.stop();
                assert_eq!(changed.revision(), 3);
                (sample, 1)
            },
        );
    }
}
