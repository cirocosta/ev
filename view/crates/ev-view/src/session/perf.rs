//! Timing of what a session view does for each event, on a long session
//! built from a recorded one. Run it with `make view-perf` on a quiet
//! machine: it fails when an update would take a noticeable part of a
//! frame.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::hint::black_box;
use std::time::{Duration, Instant};

use ev_protocol::{Entry, Event, TYPE_TURN_START, Transcript};
use serde_json::Value;

use super::{Child, Folds, Row, rows, shape, wanted_children};
use crate::{flame, summary};

/// Copies of the recorded turns: 38001 events in 3000 turns, longer than
/// any real session, so that work growing faster than the log fails.
const REPEATS: usize = 1000;
/// The events timed one by one at the end of the session.
const TIMED: usize = 400;
/// Half a frame at 120 Hz, leaving the rest to layout and paint. On an
/// Apple M2 laptop an update takes about 0.6 ms as a reader follows along,
/// 1.2 ms with every turn open, and 2.2 ms with the timeline open; each
/// grows with the length of the log.
const UPDATE_BUDGET: Duration = Duration::from_millis(4);
/// Opening a long session should feel instant; it takes about 25 ms.
const LOAD_BUDGET: Duration = Duration::from_millis(150);

#[test]
#[ignore = "timing; run in release with make view-perf"]
fn long_session_updates_fit_in_a_frame() {
    let events = long_session(REPEATS);
    let turns = Transcript::from_events(&events).turns().count();

    let load = (0..5)
        .map(|_| {
            let start = Instant::now();
            black_box(Transcript::from_events(&events));
            start.elapsed()
        })
        .min()
        .unwrap();
    println!(
        "perf events={} turns={turns} load_ms={:.2}",
        events.len(),
        load.as_secs_f64() * 1e3
    );
    assert!(load < LOAD_BUDGET, "loading took {load:?}");
    for case in [Case::Live, Case::Open, Case::Timeline] {
        // the best of three runs, so that another process does not fail it.
        let t = (0..3)
            .map(|_| updates(&events, case))
            .min_by_key(|t| t.p95)
            .unwrap();
        println!(
            "perf {case:?} p50_us={} p95_us={} max_us={}",
            t.p50.as_micros(),
            t.p95.as_micros(),
            t.max.as_micros()
        );
        assert!(t.p95 < UPDATE_BUDGET, "an update in case {case:?}: {t:?}");
    }
}

/// The bytes a text frame adds: a model writes about 100 tokens a second,
/// and the server sends a frame every 40 ms.
const FRAME_BYTES: usize = 16;
/// Parsing the streaming row's Markdown must leave room for the rest of
/// the frame on the longest answer.
const STREAM_BUDGET: Duration = Duration::from_millis(1);

#[test]
#[ignore = "timing; run in release with make view-perf"]
fn streaming_markdown_fits_in_a_frame() {
    for sections in [6, 60] {
        let answer = long_answer(sections);
        let full = stream(&answer, |text, _| {
            black_box(crate::markdown::parse(text));
        });
        let grown = stream(&answer, |text, growing| {
            growing.update(text);
            black_box(growing.parts());
        });
        for (name, t) in [("reparse", &full), ("growing", &grown)] {
            println!(
                "perf stream bytes={} frames={} {name} p50_us={} p95_us={} max_us={}",
                answer.len(),
                answer.len().div_ceil(FRAME_BYTES),
                t.p50.as_micros(),
                t.p95.as_micros(),
                t.max.as_micros()
            );
        }
        assert!(grown.p95 < STREAM_BUDGET, "a streamed frame: {grown:?}");
    }
}

/// Parsing and laying out a long table, which a message does once, must
/// fit in a frame with room to spare; it takes about 0.1 ms.
const TABLE_BUDGET: Duration = Duration::from_millis(2);

#[test]
#[ignore = "timing; run in release with make view-perf"]
fn tables_fit_in_a_frame() {
    let answer = table_answer(40);
    let once = (0..5)
        .map(|_| {
            let start = Instant::now();
            for _ in 0..20 {
                let blocks = crate::markdown::parse(&answer);
                black_box(table_columns(&blocks));
            }
            start.elapsed() / 20
        })
        .min()
        .unwrap();
    println!(
        "perf table columns=6 rows=40 parse_layout_us={}",
        once.as_micros()
    );
    assert!(once < TABLE_BUDGET, "a table took {once:?}");
    let t = (0..3)
        .map(|_| {
            stream(&answer, |text, growing| {
                growing.update(text);
                for part in growing.parts() {
                    black_box(table_columns(part));
                }
            })
        })
        .min_by_key(|t| t.p95)
        .unwrap();
    println!(
        "perf stream table bytes={} frames={} p50_us={} p95_us={} max_us={}",
        answer.len(),
        answer.len().div_ceil(FRAME_BYTES),
        t.p50.as_micros(),
        t.p95.as_micros(),
        t.max.as_micros()
    );
    assert!(t.p95 < STREAM_BUDGET, "a streamed table frame: {t:?}");
}

/// The column widths of each table in `blocks`, as a frame draws them.
fn table_columns(blocks: &[crate::markdown::Block]) -> Vec<Vec<f32>> {
    blocks
        .iter()
        .filter_map(|block| match block {
            crate::markdown::Block::Table {
                head, rows, widths, ..
            } => Some(widths.columns(head, rows)),
            _ => None,
        })
        .collect()
}

/// A paragraph and a table of six columns and `rows` rows, with code,
/// bold, links, and numbers in its cells.
fn table_answer(rows: usize) -> String {
    let mut answer = String::from(
        "The runs compare as follows.\n\n\
         | Machine | Command | Runs | p50 | Cost | Note |\n\
         |---|---|---:|---:|---:|---|\n",
    );
    for i in 0..rows {
        let _ = writeln!(
            answer,
            "| `xps-{i}` | `go test ./internal/...` | {} | {}.{} ms | ${},{:03} | **ok**, see [log](https://example.com/{i}) |",
            i * 7,
            i % 13,
            i % 10,
            i % 4,
            i * 37 % 1000
        );
    }
    answer.push_str("\nThe slowest runs were on the smallest machine.\n");
    answer
}

/// Times `parse` on each prefix of `answer` that a text frame ends.
fn stream(answer: &str, mut parse: impl FnMut(&str, &mut crate::markdown::Growing)) -> Timings {
    let mut growing = crate::markdown::Growing::default();
    let mut times = Vec::new();
    let mut end = 0;
    while end < answer.len() {
        end = (end + FRAME_BYTES).min(answer.len());
        while !answer.is_char_boundary(end) {
            end += 1;
        }
        let start = Instant::now();
        parse(&answer[..end], &mut growing);
        times.push(start.elapsed());
    }
    times.sort();
    Timings {
        p50: times[times.len() / 2],
        p95: times[times.len() * 95 / 100],
        max: times[times.len() - 1],
    }
}

/// An answer of `sections` parts with headings, lists, code, and prose,
/// about 650 bytes each.
fn long_answer(sections: usize) -> String {
    (0..sections).fold(String::new(), |mut answer, i| {
        let _ = write!(
            answer,
            "## Part {i}\n\nThe server sends **coalesced** frames, and the viewer keeps the \
                 blocks that cannot change. It parses only the `tail` of the answer, so a long \
                 answer costs no more per frame than a short one.\n\n\
                 1. First, the frame arrives with an *offset*.\n\
                 2. Then the text grows and the row is measured again.\n\
                 3. Last, the message replaces the row in place.\n\n\
                 - a bullet with [a link](https://example.com)\n\
                 - another bullet\n  - nested under it\n\n\
                 ```rust\nfn frame(offset: usize) -> usize {{\n    offset + {i}\n}}\n```\n\n\
                 > A quote that spans\n> two lines.\n\n\
                 A closing paragraph that is long enough to wrap over more than one line in \
                 the transcript column of the window, as answers do.\n\n"
        );
        answer
    })
}

/// What the reader has open while events arrive.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Case {
    /// Following along: each turn opens as it starts and stays open, as
    /// in `apply` once live.
    Live,
    /// Every turn open.
    Open,
    /// Following along with the timeline open, whose flame layout the
    /// next frame builds again after each event.
    Timeline,
}

#[derive(Debug)]
struct Timings {
    p50: Duration,
    p95: Duration,
    max: Duration,
}

/// Replays the session and times the work of `SessionView::apply` for
/// each of its last events: the fold, the children it follows, rows and
/// their shapes, the splice of the rows that changed, and the summary.
/// With the timeline open, it adds the flame layout.
fn updates(events: &[Event], case: Case) -> Timings {
    let split = events.len() - TIMED;
    let mut t = Transcript::from_events(&events[..split]);
    let mut folds = Folds::default();
    if case == Case::Open {
        folds.open.extend(
            t.entries
                .iter()
                .enumerate()
                .filter(|(_, e)| matches!(e, Entry::Turn(_)))
                .map(|(i, _)| i),
        );
    }
    let children = HashMap::new();
    let mut shown = layout(&t, &folds, &children);
    let mut memo = flame::Memo::default();
    let mut times = Vec::with_capacity(TIMED);
    for e in &events[split..] {
        let start = Instant::now();
        t.push(e);
        let pushed = start.elapsed();
        if e.kind == TYPE_TURN_START {
            folds.open.insert(t.entries.len() - 1);
        }
        let start = Instant::now();
        let timeline = case == Case::Timeline;
        black_box(wanted_children(&t, &folds, true, timeline));
        let rows = layout(&t, &folds, &children);
        black_box(changed(&shown, &rows));
        shown = rows;
        let now = chrono::Utc::now().fixed_offset();
        black_box(summary::summarize(&t, now));
        if timeline {
            black_box(flame::build_with(
                &t,
                &flame::Children::new(),
                now,
                &mut memo,
                false,
            ));
        }
        times.push(pushed + start.elapsed());
    }
    times.sort();
    Timings {
        p50: times[times.len() / 2],
        p95: times[times.len() * 95 / 100],
        max: times[times.len() - 1],
    }
}

fn layout(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
) -> Vec<(Row, u64)> {
    rows(t, folds, children)
        .into_iter()
        .map(|row| (row, shape(t, folds, children, row)))
        .collect()
}

/// Counts the rows that stay at the start and at the end, as `relayout`
/// does to splice only the middle.
fn changed(old: &[(Row, u64)], new: &[(Row, u64)]) -> (usize, usize) {
    let prefix = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let room = old.len().min(new.len()) - prefix;
    let suffix = old
        .iter()
        .rev()
        .zip(new.iter().rev())
        .take(room)
        .take_while(|(a, b)| a == b)
        .count();
    (prefix, suffix)
}

/// Repeats the turns of the recorded multi-turn session, with ids made
/// unique and each copy later than the one before, after an idle gap, so
/// that it folds and lays out in time like one long session.
fn long_session(repeats: usize) -> Vec<Event> {
    let path = format!(
        "{}/../ev-protocol/tests/fixtures/multiturn.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    let recorded: Vec<Value> = std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    // keep the session event; leave out the close, so turns can follow.
    let (head, body) = recorded.split_first().unwrap();
    let body = &body[..body.len() - 1];
    let time =
        |v: &Value| chrono::DateTime::parse_from_rfc3339(v["time"].as_str().unwrap()).unwrap();
    // longer than flame::IDLE_MS, so the gaps fold into breaks.
    let gap = chrono::Duration::seconds(90);
    let step = time(&body[body.len() - 1]) - time(head) + gap;
    let mut values = vec![head.clone()];
    for copy in 0..repeats {
        let shift = step * i32::try_from(copy).unwrap();
        for e in body {
            let mut e = e.clone();
            suffix_ids(&mut e, copy);
            e["time"] = (time(&e) + shift).to_rfc3339().into();
            // turns of a real session have prompts of their own.
            let prompt = if e["type"] == "input" {
                Some(&mut e["input"]["text"])
            } else if e["message"]["role"] == "user" {
                Some(&mut e["message"]["text"])
            } else {
                None
            };
            if let Some(Value::String(text)) = prompt {
                text.insert_str(0, &format!("({copy}) "));
            }
            values.push(e);
        }
    }
    values
        .into_iter()
        .enumerate()
        .map(|(i, mut v)| {
            v["seq"] = (i as u64 + 1).into();
            serde_json::from_value(v).unwrap()
        })
        .collect()
}

/// Makes the ids of inputs, turns and tool calls unique to one
/// copy of the recorded turns.
fn suffix_ids(v: &mut Value, copy: usize) {
    match v {
        Value::Object(map) => {
            for (key, value) in map.iter_mut() {
                match (key.as_str(), value) {
                    ("id" | "input" | "tool_call_id", Value::String(id)) => {
                        *id = format!("{id}-{copy}");
                    }
                    (_, value) => suffix_ids(value, copy),
                }
            }
        }
        Value::Array(items) => items.iter_mut().for_each(|item| suffix_ids(item, copy)),
        _ => {}
    }
}

/// Laying out a diagram happens once per source, on the frame that first
/// draws it, so it must fit in that frame. Text is measured at a fixed
/// advance here, as the window's fonts are not at hand; shaping adds
/// about as much again in the window. On an Apple M2 laptop the examples
/// take 5 to 70 us.
const DIAGRAM_BUDGET: Duration = Duration::from_millis(1);
/// A diagram near the input limits may take a frame or two, once; the
/// flowchart takes about 13 ms and the sequence diagram about 1 ms.
const LARGE_DIAGRAM_BUDGET: Duration = Duration::from_millis(60);
/// A frame that draws diagrams already laid out only tessellates their
/// paths, about 0.15 ms for three; text shaping is cached from frame to
/// frame.
const DIAGRAM_FRAME_BUDGET: Duration = Duration::from_millis(1);

/// The diagrams of edson's examples, and the two that Pele's site uses
/// to show off groups.
fn example_diagrams() -> Vec<(String, String)> {
    let mut out = Vec::new();
    for kind in ["flowchart", "sequence"] {
        let dir = format!(
            "{}/../ev-mermaid/tests/edson/{kind}",
            env!("CARGO_MANIFEST_DIR")
        );
        let mut paths: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "mmd"))
            .collect();
        paths.sort();
        for path in paths {
            let name = format!("{kind}/{}", path.file_stem().unwrap().to_string_lossy());
            out.push((name, std::fs::read_to_string(path).unwrap()));
        }
    }
    out.push((
        "pele/subgraphs".into(),
        "flowchart LR\n  outside --> subgraph1\n  outside --> top2\n  subgraph subgraph1\n    top1[top] --> bottom1[bottom]\n  end\n  subgraph subgraph2\n    top2[top] --> bottom2[bottom]\n  end\n".into(),
    ));
    out.push((
        "pele/services".into(),
        "flowchart LR\n  subgraph Client\n    web[Web app] --> cache[(Local cache)]\n  end\n  subgraph Services\n    api[API gateway] --> orders[Order service]\n    api --> auth[Auth service]\n  end\n  subgraph Storage\n    db[(Orders DB)]\n  end\n  web --> api\n  orders --> db\n  auth -. token .-> web\n".into(),
    ));
    out
}

/// A flowchart near the limits: 500 nodes in 20 subgraphs and 1000
/// edges, a tenth of them labeled.
fn large_flowchart() -> String {
    let mut state = 7u64;
    let mut next = |n: u64| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1);
        (state >> 33) % n
    };
    let mut s = String::from("flowchart TD\n");
    for g in 0..20 {
        let _ = writeln!(s, "  subgraph g{g} [Group {g}]");
        for n in 0..20 {
            let _ = writeln!(s, "    n{}[Node {}]", g * 20 + n, g * 20 + n);
        }
        s.push_str("  end\n");
    }
    for n in 400..500 {
        let _ = writeln!(s, "  n{n}([Step {n}])");
    }
    for e in 0..1000 {
        let a = next(500);
        let b = (a + 1 + next(30)) % 500;
        if e % 10 == 0 {
            let _ = writeln!(s, "  n{a} -->|edge {e}| n{b}");
        } else {
            let _ = writeln!(s, "  n{a} --> n{b}");
        }
    }
    s
}

/// A sequence diagram near the limits: 30 participants and 1000
/// messages, in fragments.
fn large_sequence() -> String {
    let mut s = String::from("sequenceDiagram\n  autonumber\n");
    for m in 0..1000 {
        if m % 50 == 0 {
            s.push_str("  loop Batch\n");
        }
        let (a, b) = (m % 30, (m * 7 + 3) % 30);
        let _ = writeln!(s, "  P{a}->>P{b}: message {m}");
        if m % 50 == 49 {
            s.push_str("  end\n");
        }
    }
    s
}

fn best_of(runs: usize, mut f: impl FnMut()) -> Duration {
    (0..runs)
        .map(|_| {
            let start = Instant::now();
            f();
            start.elapsed()
        })
        .min()
        .unwrap()
}

#[test]
#[ignore = "timing; run in release with make view-perf"]
fn diagram_layouts_fit_in_a_frame() {
    let measure = ev_mermaid::FixedWidth(0.56);
    for (name, source) in example_diagrams() {
        let diagram = ev_mermaid::parse(&source).unwrap();
        let took = best_of(20, || {
            black_box(diagram.layout(&measure));
        });
        println!("perf diagram {name} layout_us={}", took.as_micros());
        assert!(took < DIAGRAM_BUDGET, "laying out {name} took {took:?}");
    }
    for (name, source) in [
        ("large/flowchart", large_flowchart()),
        ("large/sequence", large_sequence()),
    ] {
        let diagram = ev_mermaid::parse(&source).unwrap();
        let took = best_of(3, || {
            black_box(diagram.layout(&measure));
        });
        println!(
            "perf diagram {name} bytes={} layout_ms={:.1}",
            source.len(),
            took.as_secs_f64() * 1e3
        );
        assert!(
            took < LARGE_DIAGRAM_BUDGET,
            "laying out {name} took {took:?}"
        );
    }
}

/// Scrolls through an answer with every example diagram: each frame
/// draws the two or three on screen. The first frame that shows one lays
/// it out; after that no frame lays anything out, and a frame costs only
/// the tessellation of the paths it paints.
#[test]
#[ignore = "timing; run in release with make view-perf"]
fn scrolling_past_diagrams_lays_none_out_again() {
    let measure = ev_mermaid::FixedWidth(0.56);
    let answer = example_diagrams()
        .iter()
        .fold(String::new(), |mut answer, (name, source)| {
            let _ = write!(answer, "The {name} diagram:\n\n```mermaid\n{source}```\n\n");
            answer
        });
    let blocks = crate::markdown::parse(&answer);
    let sources: Vec<&str> = blocks
        .iter()
        .filter_map(|b| match b {
            crate::markdown::Block::Diagram {
                source,
                problem: None,
                ..
            } => Some(source.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        sources.len(),
        example_diagrams().len(),
        "every example draws"
    );
    let before = crate::diagram::layouts();
    let mut times = Vec::new();
    // down and back up, three diagrams in view, a frame per step.
    for pass in 0..6 {
        for step in 0..sources.len() * 4 {
            let first = (step / 4).min(sources.len() - 1);
            let start = Instant::now();
            for source in sources.iter().skip(first).take(3) {
                let scene = crate::diagram::scene_of(source, &measure).unwrap();
                black_box(crate::diagram::tessellate(&scene, 1.));
            }
            if pass > 0 {
                times.push(start.elapsed());
            }
        }
    }
    let laid_out = crate::diagram::layouts() - before;
    times.sort();
    let t = Timings {
        p50: times[times.len() / 2],
        p95: times[times.len() * 95 / 100],
        max: times[times.len() - 1],
    };
    println!(
        "perf diagram scroll diagrams={} layouts={laid_out} p50_us={} p95_us={} max_us={}",
        sources.len(),
        t.p50.as_micros(),
        t.p95.as_micros(),
        t.max.as_micros()
    );
    assert_eq!(laid_out, sources.len(), "each diagram is laid out once");
    assert!(t.p95 < DIAGRAM_FRAME_BUDGET, "a frame of diagrams: {t:?}");
}
