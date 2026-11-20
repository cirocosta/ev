//! Perf cases of the editor, for `ev-gauge`, under the `perf` feature.
//!
//! Every sample that names a frame is one full frame through the driver
//! (input, build, layout, hash, paint, null render) with the fixed-metrics
//! shaper. Work that keeps the fixture the same size (the backspace after a
//! typed character) runs between samples, not in them.

#![allow(clippy::cast_precision_loss)]

use std::time::Instant;

use ev_gauge::{Case, Run};
use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, TextEvent, Time};

use crate::buffer::{Buffer, Change};
use crate::doc::Document;
use crate::highlight::{Engine, Language};
use crate::testing::Rig;

const SAMPLES: usize = 300;

/// The cases of this module, with p95 budgets in microseconds.
pub const CASES: &[Case] = &[
    Case::new("edit.type", 100, typing),
    Case::new("edit.scroll", 60, scroll).zero_alloc(),
    Case::new("edit.open_50mb", 500_000, open_50mb),
    Case::new("edit.long_line", 500, long_line),
    Case::new("edit.long_line_selected", 500, long_line_selected),
    Case::new("edit.long_line_caret_frame", 500, long_line_caret_frame),
    Case::new("edit.long_line_column", 5, long_line_column).zero_alloc(),
    Case::new("edit.block_selected", 100, block_selected).zero_alloc(),
    Case::new("edit.highlight_edit", 15_000, highlight_edit),
];

fn rust_lines(n: usize) -> String {
    use std::fmt::Write as _;
    let mut s = String::with_capacity(n * 50);
    for i in 0..n {
        let _ = writeln!(s, "fn f{i}(a: u32) -> u32 {{ a + {i} }} // line {i}");
    }
    s
}

fn step(rig: &mut Rig, event: Event) {
    rig.script.send(rig.window, event);
    rig.script.frame(rig.window);
}

fn key(key: Key) -> Event {
    Event::Key(KeyEvent::new(KeyState::Down, key).with_modifiers(Modifiers::NONE))
}

fn commit(text: &str) -> Event {
    Event::Text(TextEvent::Commit(text.to_owned()), Time::default())
}

/// One character typed mid-file in a 10,000-line Rust file.
fn typing(run: &mut Run) {
    let mut rig = Rig::new("a.rs", &rust_lines(10_000), 900.0, 600.0);
    rig.editor_mut().document_mut().goto_line(5000);
    rig.press('i');
    rig.settle();
    for _ in 0..40 {
        step(&mut rig, commit("x"));
        step(&mut rig, key(Key::Backspace));
    }
    for _ in 0..SAMPLES {
        run.sample(|| step(&mut rig, commit("x")));
        step(&mut rig, key(Key::Backspace));
    }
    run.note("cells_built", f64::from(rig.editor().stats().cells_built));
}

/// A steady scroll over lines that are built: no frame allocates.
fn scroll(run: &mut Run) {
    let mut rig = Rig::new("a.txt", &rust_lines(10_000), 900.0, 600.0);
    rig.settle();
    let down = |rig: &mut Rig, n: usize| {
        for _ in 0..n {
            rig.editor_mut().scroll_by(3.0);
            rig.script.send(rig.window, Event::Visibility(true));
            rig.script.frame(rig.window);
        }
    };
    // build the region the samples cross, then come back
    down(&mut rig, SAMPLES + 20);
    rig.editor_mut().scroll_by(-3.0 * (SAMPLES + 20) as f32);
    down(&mut rig, 0);
    rig.script.send(rig.window, Event::Visibility(true));
    rig.script.frame(rig.window);
    for _ in 0..SAMPLES {
        run.sample(|| {
            rig.editor_mut().scroll_by(3.0);
            rig.script.send(rig.window, Event::Visibility(true));
            rig.script.frame(rig.window);
        });
    }
}

/// Time to the first frame of a 50 MiB file: the text is given as a string
/// and the sample covers opening it and drawing the first screen.
fn open_50mb(run: &mut Run) {
    let line = "the quick brown fox jumps over the lazy dog 0123456789\n";
    let text = line.repeat(50 * 1024 * 1024 / line.len());
    let rounds = if run.warming() { 1 } else { 3 };
    for _ in 0..rounds {
        run.sample(|| {
            let rig = Rig::new("big.txt", &text, 900.0, 600.0);
            assert!(rig.editor().visible_lines().len() > 10);
            drop(std::hint::black_box(rig));
        });
    }
    run.note("megabytes", text.len() as f64 / 1_048_576.0);
}

/// A 1 MiB JSON line.
fn long_text() -> String {
    use std::fmt::Write as _;
    let mut text = String::new();
    let mut i = 0;
    while text.len() < (1 << 20) {
        let _ = write!(text, "{{\"id\":{i},\"v\":\"abc\"}},");
        i += 1;
    }
    text.push('\n');
    text
}

/// A steady frame with a 1 MiB line in view, wrapped.
fn long_line(run: &mut Run) {
    let text = long_text();
    let mut rig = Rig::new("a.json", &text, 900.0, 600.0);
    rig.editor_mut().scroll_by(2000.0);
    for _ in 0..40 {
        rig.nudge();
    }
    for _ in 0..SAMPLES {
        run.sample(|| rig.nudge());
    }
    run.note("rows_in_line", (text.len() / 100) as f64);
}

/// The same frame with the whole line selected: the selection's rectangles
/// are the rows in view, not the thousands the line has.
fn long_line_selected(run: &mut Run) {
    let text = long_text();
    let mut rig = Rig::new("a.json", &text, 900.0, 600.0);
    rig.press('V');
    rig.editor_mut().scroll_by(2000.0);
    for _ in 0..40 {
        rig.nudge();
    }
    let mut rects = 0;
    rig.editor().selection_rects(&mut |_| rects += 1);
    for _ in 0..SAMPLES {
        run.sample(|| rig.nudge());
    }
    run.note("rows_in_line", (text.len() / 100) as f64);
    run.note("selection_rects", f64::from(rects));
}

/// An arrow key near the end of a wrapped line changes the footer every frame.
fn long_line_caret_frame(run: &mut Run) {
    let text = format!("header\n{}", long_text());
    let mut rig = Rig::new("a.txt", &text, 900.0, 600.0);
    let offset = text.len() - 6;
    rig.editor_mut().document_mut().place_cursor(offset);
    rig.nudge();
    let left = format!("Ln 2, Col {}", offset - "header\n".len() + 1);
    let right = format!("Ln 2, Col {}", offset - "header\n".len() + 2);
    for i in 0..40 + SAMPLES {
        let (arrow, label) = if i % 2 == 0 {
            (Key::Right, &right)
        } else {
            (Key::Left, &left)
        };
        if i < 40 {
            step(&mut rig, key(arrow));
        } else {
            run.sample(|| step(&mut rig, key(arrow)));
        }
        assert_eq!(rig.editor().footer_text().1, label);
    }
}

/// Isolate column lookup from input, footer formatting and drawing.
fn long_line_column(run: &mut Run) {
    let text = format!("header\n{}", long_text());
    let mut doc = Document::new(&text);
    for i in 0..SAMPLES {
        let offset = text.len() - 6 + i % 2;
        doc.place_cursor(offset);
        let column = run.sample(|| std::hint::black_box(&doc).column());
        assert_eq!(column, offset - "header\n".len());
    }
}

/// A steady frame with a block selection of 100,000 lines of which the view
/// shows about 30: painting computes ranges for those only, and allocates
/// nothing.
fn block_selected(run: &mut Run) {
    let text = "abcdefghij\n".repeat(100_000);
    let mut rig = Rig::new("a.txt", &text, 900.0, 600.0);
    rig.key(Key::char('v'), Modifiers::CTRL);
    rig.press('G');
    rig.press('l');
    rig.editor_mut().scroll_to_line(50_000);
    for _ in 0..40 {
        rig.nudge();
    }
    for _ in 0..SAMPLES {
        run.sample(|| rig.nudge());
    }
    run.note("selected_lines", 100_001.0);
    run.note(
        "lines_computed",
        f64::from(rig.editor().stats().selection_lines),
    );
}

/// Reparse and re-span after one edit in a 10,000-line file. This runs on
/// the highlighter's worker thread; the case times the worker's work and
/// reports the lines it re-spanned.
fn highlight_edit(run: &mut Run) {
    let mut b = Buffer::new(&rust_lines(10_000));
    let mut engine = Engine::new(Language::Rust).expect("grammar");
    // the window the view asks for: its lines and the margin around them
    let window = 4850..5150;
    engine.sync(&b.snapshot(), b.revision(), None, window.clone());
    let mut respanned = 0;
    let mut lag = 0.0;
    let mut parse = 0.0;
    for k in 0..SAMPLES.min(100) {
        let at = b.line_start(5000) + 3;
        let r = b.revision();
        b.replace(at..at, if k % 2 == 0 { "x" } else { "" });
        if k % 2 == 1 {
            b.replace(at..at + 1, "");
        }
        let changes: Vec<Change> = b
            .changes_since(r)
            .map(|c| c.copied().collect())
            .unwrap_or_default();
        let snapshot = b.snapshot();
        let t = Instant::now();
        let stats = run.sample(|| {
            engine
                .sync(&snapshot, b.revision(), Some(&changes), window.clone())
                .1
        });
        lag = t.elapsed().as_secs_f64() * 1e6;
        respanned = stats.lines_respanned;
        parse = stats.parse.as_secs_f64() * 1e6;
    }
    run.note("lines_respanned", respanned as f64);
    run.note("last_us", lag);
    run.note("parse_us", parse);
}
