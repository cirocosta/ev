//! Perf cases of the terminal replica: what the runtime pays to take a
//! state from the server and make the snapshot the UI reads.
//!
//! The states are built before the clock starts (decoding is the
//! client's, measured by `live.client.*`); a sample is `Replica::apply`
//! and the snapshot fill, which is everything between a decoded state
//! and a publish. Neither case is `zero_alloc`: a line that changed is a
//! new `Arc<Line>`, and that is the work.

// counts of a few thousand lines, far below any precision limit
#![allow(clippy::cast_precision_loss)]

use ev_gauge::{Run, measure};
use ev_protocol::terminal as wire;

use crate::terminal::replica::Replica;
use crate::terminal::snap::{Size, TerminalSnap};
use crate::terminal::synthetic::default_colors;

const SAMPLES: usize = 60;

fn snap() -> TerminalSnap {
    TerminalSnap::connecting(
        "perf".into(),
        "perf".into(),
        "perf".into(),
        Size::new(200, 60),
    )
}

/// A row of `cols` cells in three runs, the middle one colored, with a
/// few characters that depend on `salt`, so two rows differ.
fn row(id: u64, version: u64, cols: u16, salt: u64) -> wire::Row {
    let third = cols / 3;
    let text = |n: u16, seed: u64| -> String {
        (0..n)
            .map(|i| char::from(b'a' + u8::try_from((seed + u64::from(i) * 7) % 26).unwrap_or(0)))
            .collect()
    };
    let run = |x: u16, width: u16, text: String, fg: u32| wire::Run {
        x,
        width,
        text,
        glyphs: Vec::new(),
        fg,
        bg: 1,
        flags: 0,
    };
    wire::Row {
        id,
        version,
        width: cols,
        copy_width: cols,
        continues: false,
        spacer: false,
        runs: vec![
            run(0, third, text(third, salt), 0),
            run(third, third, text(third, salt + 1), wire::INDEX + 2),
            run(
                2 * third,
                cols - 2 * third,
                text(cols - 2 * third, salt + 2),
                wire::INDEX + 4,
            ),
        ],
    }
}

fn state(
    revision: u64,
    base: u64,
    size: (u16, u16),
    live: Vec<u64>,
    rows: Vec<wire::Row>,
) -> wire::State {
    wire::State {
        attachment: 1,
        epoch: 1,
        revision,
        base,
        size: wire::Size {
            cols: size.0,
            rows: size.1,
            cell_width: 0,
            cell_height: 0,
        },
        history_drop: 0,
        history_add: Vec::new(),
        live,
        rows,
        cursor: wire::Cursor {
            row: 0,
            col: 0,
            shape: 1,
        },
        title: String::new(),
        reverse: false,
        colors: if base == 0 {
            default_colors(true)
        } else {
            Vec::new()
        },
    }
}

/// One batch of 2,000 changed lines taken into a scrollback of 10,000:
/// 2,000 lines scroll in, the 2,000 oldest go, and the snapshot is made.
pub(super) fn burst(run: &mut Run) {
    const HISTORY: u64 = 10_000;
    const BATCH: u64 = 2_000;
    let (cols, rows) = (100u16, 24u16);
    let mut replica = Replica::new(Size::new(cols, rows), 10_000);
    let live: Vec<u64> = (1..=u64::from(rows)).collect();
    let mut baseline = state(
        1,
        0,
        (cols, rows),
        live.clone(),
        live.iter().map(|id| row(*id, 1, cols, *id)).collect(),
    );
    let mut next = 1000u64;
    for _ in 0..HISTORY {
        baseline.history_add.push(next);
        baseline.rows.push(row(next, 1, cols, next));
        next += 1;
    }
    assert!(replica.apply(baseline));
    let mut out = snap();
    let (mut revision, mut oldest) = (1u64, 1000u64);
    let states: Vec<wire::State> = (0..SAMPLES)
        .map(|_| {
            revision += 1;
            let mut s = state(
                revision,
                revision - 1,
                (cols, rows),
                live.clone(),
                Vec::new(),
            );
            s.history_drop = u32::try_from(BATCH).unwrap_or(0);
            for _ in 0..BATCH {
                s.history_add.push(next);
                s.rows.push(row(next, 1, cols, next));
                next += 1;
            }
            oldest += BATCH;
            s
        })
        .collect();
    let before = replica.built;
    for s in states {
        let (ok, sample) = measure(|| {
            let ok = replica.apply(s);
            replica.fill(&mut out);
            ok
        });
        assert!(ok);
        run.record(sample);
    }
    assert_eq!(out.history_len(), 10_000);
    assert!(oldest > 1000);
    run.note(
        "lines_rebuilt_per_state",
        (replica.built - before) as f64 / SAMPLES as f64,
    );
    run.note("scrollback_lines", 10_000.0);
}

/// A full-screen redraw of 200 x 60 where 10% of the cells change: the
/// server resends every row that has a changed cell, so all 60 lines are
/// built again and nothing else is.
pub(super) fn redraw(run: &mut Run) {
    let (cols, rows) = (200u16, 60u16);
    let mut replica = Replica::new(Size::new(cols, rows), 5000);
    let live: Vec<u64> = (1..=u64::from(rows)).collect();
    assert!(replica.apply(state(
        1,
        0,
        (cols, rows),
        live.clone(),
        live.iter().map(|id| row(*id, 1, cols, *id)).collect(),
    )));
    let mut out = snap();
    let states: Vec<wire::State> = (0..SAMPLES as u64)
        .map(|n| {
            state(
                n + 2,
                n + 1,
                (cols, rows),
                live.clone(),
                live.iter()
                    .map(|id| row(*id, n + 2, cols, n * 97 + id))
                    .collect(),
            )
        })
        .collect();
    let before = replica.built;
    for s in states {
        let (ok, sample) = measure(|| {
            let ok = replica.apply(s);
            replica.fill(&mut out);
            ok
        });
        assert!(ok);
        run.record(sample);
    }
    run.note(
        "lines_rebuilt_per_state",
        (replica.built - before) as f64 / SAMPLES as f64,
    );
    run.note("cells_changed_share", 0.10);
}
