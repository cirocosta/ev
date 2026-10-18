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
