//! Facts about a session that the inspector shows: where its time went,
//! which tools it used, which files it touched, and its linked sessions.

use std::cell::OnceCell;
use std::collections::HashMap;
use std::sync::Arc;

mod reads;
pub use reads::ReadActivity;

use ev_protocol::{Item, Time, Transcript};

/// A stretch of a turn spent waiting on the model or running tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Activity {
    Model,
    Tools,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Summary {
    /// Consecutive stretches of all turns, in milliseconds; time between
    /// turns is left out.
    pub activity: Vec<(Activity, i64)>,
    /// `activity` as the inspector draws it, worked out by the first
    /// frame that needs it rather than by every frame.
    bar: OnceCell<Bar>,
    /// Tool names with how often each ran, most used first.
    pub tools: Vec<(String, usize)>,
    /// Files in the order first touched, with what happened to them.
    pub files: Vec<(String, Touch)>,
    /// Successful reads of the finished turns, keyed by lexical
    /// workspace-relative path, shared with the memo: every event
    /// summarizes again, and copying the map cost its table and each path
    /// (delegation.long: 3 allocations an event).
    reads: Arc<HashMap<String, ReadActivity>>,
    /// Those of the turns still running, which every event reads again.
    running_reads: HashMap<String, ReadActivity>,
    /// Subagent sessions: machine (empty for this one), id, status.
    pub children: Vec<(String, String, String)>,
}

/// The strongest thing a session did to a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Touch {
    Read,
    Edited,
    Written,
}

impl Touch {
    pub fn label(self) -> &'static str {
        match self {
            Touch::Read => "read",
            Touch::Edited => "edited",
            Touch::Written => "written",
        }
    }
}

#[cfg(test)]
pub fn summarize(t: &Transcript, now: Time) -> Summary {
    summarize_with(t, now, &mut Memo::default())
}

/// What `summarize_with` keeps of the leading finished turns, which never
/// change. Start a new memo when the transcript starts over.
#[derive(Debug, Default)]
pub struct Memo {
    turns: usize,
    /// Their summary, with tools in the order first used.
    summary: Summary,
    /// The memo before the first finished turn with a subagent call,
    /// whose turns a child's change may alter.
    before_subagents: Option<(usize, Summary)>,
}

impl Memo {
    /// Takes in a change of the session's children, which changes the
    /// results of subagent calls, even in finished turns: the turns
    /// from the first with such a call are summarized again.
    pub fn children_changed(&mut self) {
        if let Some((turns, summary)) = &self.before_subagents {
            self.turns = *turns;
            self.summary = summary.clone();
        }
    }
}

/// Summarizes `t`, adding to `memo` the turns that finished since, so
/// that an event costs the turns that run, not the whole session.
pub fn summarize_with(t: &Transcript, now: Time, memo: &mut Memo) -> Summary {
    if t.turn_count() < memo.turns {
        *memo = Memo::default();
    }
    let mut turns = t.turns_from(memo.turns).peekable();
    // the busy stretches of one turn at a time.
    let mut busy = Vec::new();
    while let Some(turn) = turns.next_if(|turn| turn.end.is_some()) {
        if memo.before_subagents.is_none() && has_subagent(turn) {
            memo.before_subagents = Some((memo.turns, memo.summary.clone()));
        }
        add(
            &mut memo.summary,
            turn,
            memo.turns + 1,
            &t.state.session.cwd,
            now,
            &mut busy,
            false,
        );
        memo.turns += 1;
    }
    let mut summary = memo.summary.clone();
    for (index, turn) in turns.enumerate() {
        add(
            &mut summary,
            turn,
            memo.turns + index + 1,
            &t.state.session.cwd,
            now,
            &mut busy,
            true,
        );
    }
    summary
        .tools
        .sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    summary
}

/// The activity bar of a summary: its segments, and the time spent on
/// each kind.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Bar {
    pub segments: Vec<(Activity, f32)>,
    pub model_ms: i64,
    pub tools_ms: i64,
}

impl Summary {
    /// The successful reads of the file at `path`, lexical and relative to
    /// the workspace.
    pub fn read(&self, path: &str) -> Option<ReadActivity> {
        match (self.reads.get(path), self.running_reads.get(path)) {
            (Some(finished), Some(running)) => Some(finished.then(*running)),
            (finished, running) => finished.or(running).copied(),
        }
    }

    #[cfg(test)]
    pub fn insert_read(&mut self, path: &str, read: ReadActivity) {
        Arc::make_mut(&mut self.reads).insert(path.into(), read);
    }

    pub fn bar(&self) -> &Bar {
        self.bar.get_or_init(|| {
            let time = |kind| {
                let stretches = self.activity.iter().filter(|(k, _)| *k == kind);
                stretches.map(|(_, ms)| ms).sum()
            };
            Bar {
                segments: segments(&self.activity, SEGMENTS),
                model_ms: time(Activity::Model),
                tools_ms: time(Activity::Tools),
            }
        })
    }
}

/// The most segments the activity bar draws; a long session has
/// thousands of stretches, far more than the bar has pixels.
const SEGMENTS: usize = 120;

/// Stretches of time folded into at most `n` equal slices of the whole,
/// each the kind that took most of it, with neighbors of one kind joined:
/// shares of the bar that add up to one.
fn segments(stretches: &[(Activity, i64)], n: usize) -> Vec<(Activity, f32)> {
    let total: i64 = stretches.iter().map(|(_, ms)| *ms).sum();
    if total <= 0 || n == 0 {
        return Vec::new();
    }
    #[allow(clippy::cast_precision_loss)] // shares of a bar need no precision
    let slice = total as f64 / n as f64;
    let mut out: Vec<(Activity, f32)> = Vec::new();
    let (mut stretch, mut used) = (0, 0.0_f64);
    for _ in 0..n {
        // time of each kind within this slice.
        let (mut model, mut tools, mut left) = (0.0_f64, 0.0_f64, slice);
        while left > 1e-9 && stretch < stretches.len() {
            let (kind, ms) = stretches[stretch];
            #[allow(clippy::cast_precision_loss)]
            let rest = ms as f64 - used;
            let take = rest.min(left);
            match kind {
                Activity::Model => model += take,
                Activity::Tools => tools += take,
            }
            left -= take;
            used += take;
            #[allow(clippy::cast_precision_loss)]
            if used >= ms as f64 - 1e-9 {
                stretch += 1;
                used = 0.0;
            }
        }
        let kind = if tools > model {
            Activity::Tools
        } else {
            Activity::Model
        };
        #[allow(clippy::cast_precision_loss)]
        let share = 1.0 / n as f32;
        match out.last_mut() {
            Some((last, part)) if *last == kind => *part += share,
            _ => out.push((kind, share)),
        }
    }
    out
}

fn add(
    summary: &mut Summary,
    turn: &ev_protocol::Turn,
    number: usize,
    cwd: &str,
    now: Time,
    busy: &mut Vec<(Time, Time)>,
    running: bool,
) {
    let end = turn.end.as_ref().map_or(now, |(time, _)| *time);
    busy.clear();
    // the memo's turns add to the map it shares, copied at most once an
    // event; the turns after keep their reads apart, so no event copies it.
    let reads = if running {
        &mut summary.running_reads
    } else {
        Arc::make_mut(&mut summary.reads)
    };
    for item in &turn.items {
        let Item::Tool(tool) = item else { continue };
        let finished = tool.result.as_ref().map_or(end, |r| r.time);
        busy.push((tool.time, finished.min(end)));
        count(&mut summary.tools, &tool.call.name);
        touch(&mut summary.files, &tool.call);
        reads::add(reads, tool, number, cwd);
        if let Some(child) = &tool.child {
            let status = crate::tools::status(&tool.call, tool.result.as_ref()).label();
            summary
                .children
                .push((child.machine.clone(), child.session.clone(), status));
        }
    }
    stretches(&mut summary.activity, turn.start, end, busy);
}

/// Whether a child's change can alter `turn`: it holds a subagent call.
fn has_subagent(turn: &ev_protocol::Turn) -> bool {
    turn.items.iter().any(|item| {
        matches!(item, Item::Tool(tool) if tool.child.is_some() || tool.call.name == "subagent")
    })
}

fn count(tools: &mut Vec<(String, usize)>, name: &str) {
    match tools.iter_mut().find(|(n, _)| n == name) {
        Some((_, n)) => *n += 1,
        None => tools.push((name.to_string(), 1)),
    }
}

fn touch(files: &mut Vec<(String, Touch)>, call: &ev_protocol::ToolCall) {
    let kind = match call.name.as_str() {
        "read_file" => Touch::Read,
        "edit_file" => Touch::Edited,
        "write_file" => Touch::Written,
        _ => return,
    };
    let Some(path) = call
        .arguments
        .get("path")
        .and_then(serde_json::Value::as_str)
    else {
        return;
    };
    match files.iter_mut().find(|(p, _)| p == path) {
        Some((_, touch)) => *touch = (*touch).max(kind),
        None => files.push((path.to_string(), kind)),
    }
}

/// Splits a turn into model and tool stretches, merging tool calls that
/// overlap, such as parallel subagents.
fn stretches(out: &mut Vec<(Activity, i64)>, start: Time, end: Time, busy: &mut [(Time, Time)]) {
    busy.sort();
    let mut push = |activity: Activity, from: Time, to: Time| {
        let ms = (to - from).num_milliseconds();
        if ms <= 0 {
            return;
        }
        match out.last_mut() {
            Some((last, total)) if *last == activity => *total += ms,
            _ => out.push((activity, ms)),
        }
    };
    let mut cursor = start;
    for &(from, to) in busy.iter() {
        if to <= cursor {
            continue;
        }
        let from = from.max(cursor);
        push(Activity::Model, cursor, from);
        push(Activity::Tools, from, to);
        cursor = to;
    }
    push(Activity::Model, cursor, end);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::Event;

    fn transcript(name: &str) -> Transcript {
        let path = format!(
            "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
            env!("CARGO_MANIFEST_DIR")
        );
        let events: Vec<Event> = std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        Transcript::from_events(&events)
    }

    fn now() -> Time {
        chrono::DateTime::parse_from_rfc3339("2030-01-01T00:00:00Z").unwrap()
    }

    #[test]
    fn splits_time_between_model_and_tools() {
        let s = summarize(&transcript("subagent"), now());
        let kinds: Vec<_> = s.activity.iter().map(|(a, _)| *a).collect();
        assert_eq!(
            kinds,
            [
                Activity::Model,
                Activity::Tools,
                Activity::Model,
                Activity::Tools,
                Activity::Model
            ]
        );
        let total: i64 = s.activity.iter().map(|(_, ms)| ms).sum();
        assert!((12_000..13_000).contains(&total), "total {total}");
        assert_eq!(
            s.tools,
            [("machines".to_string(), 1), ("subagent".to_string(), 1)]
        );
        assert_eq!(
            s.children,
            [(
                "xps".into(),
                "5d78c9487205e9d3a984ef650fa028ed".into(),
                "done".into()
            )]
        );
    }

    #[test]
    fn a_memo_summarizes_what_a_fresh_summary_does() {
        for name in ["multiturn", "subagent", "approval", "edge"] {
            let path = format!(
                "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
                env!("CARGO_MANIFEST_DIR")
            );
            let (mut t, mut memo) = (Transcript::default(), Memo::default());
            for line in std::fs::read_to_string(path).unwrap().lines() {
                let e: Event = serde_json::from_str(line).unwrap();
                t.push(&e);
                assert_eq!(
                    summarize_with(&t, now(), &mut memo),
                    summarize(&t, now()),
                    "{name} after event {}",
                    e.seq
                );
            }
        }
    }

    #[test]
    fn a_summary_shares_the_memos_reads() {
        let path = format!(
            "{}/../ev-protocol/tests/fixtures/multiturn.jsonl",
            env!("CARGO_MANIFEST_DIR")
        );
        let (mut t, mut memo) = (Transcript::default(), Memo::default());
        let (mut shared, mut running) = (false, false);
        for line in std::fs::read_to_string(path).unwrap().lines() {
            let e: Event = serde_json::from_str(line).unwrap();
            t.push(&e);
            let summary = summarize_with(&t, now(), &mut memo);
            let seq = e.seq;
            assert!(Arc::ptr_eq(&summary.reads, &memo.summary.reads), "{seq}");
            shared |= !summary.reads.is_empty();
            running |= !summary.running_reads.is_empty();
        }
        assert!(shared && running, "shared {shared}, running {running}");
    }

    #[test]
    fn a_memo_takes_in_a_childs_change_to_a_finished_turn() {
        let mut t = transcript("subagent");
        let mut memo = Memo::default();
        summarize_with(&t, now(), &mut memo);
        let parent = t.state.session.id.clone();
        let call = "call_f399e5bb35ec43649ca870dcad117475";
        for (seq, action, status) in [
            (11, "start", "starting"),
            (12, "update", "running"),
            (13, "update", "error"),
        ] {
            let e: Event = serde_json::from_value(serde_json::json!({
                "seq": seq, "time": "2026-10-18T18:20:00Z", "type": "delegation",
                "delegation": {"action": action, "child": ev_protocol::child_id(&parent, call),
                    "call": call, "task": "Look", "cwd": "/w",
                    "permissions": "full-access", "status": status}
            }))
            .unwrap();
            t.push(&e);
            memo.children_changed();
            assert_eq!(summarize_with(&t, now(), &mut memo), summarize(&t, now()));
        }
    }

    #[test]
    fn overlapping_calls_count_once() {
        let mut out = Vec::new();
        let at = |s: i64| now() + chrono::Duration::seconds(s);
        stretches(
            &mut out,
            at(0),
            at(20),
            &mut [(at(4), at(18)), (at(4), at(19))],
        );
        assert_eq!(
            out,
            [
                (Activity::Model, 4000),
                (Activity::Tools, 15000),
                (Activity::Model, 1000)
            ]
        );
    }

    #[test]
    fn files_keep_the_strongest_touch() {
        let mut files = Vec::new();
        let call = |name: &str, path: &str| ev_protocol::ToolCall {
            id: "c".into(),
            name: name.into(),
            arguments: serde_json::json!({ "path": path }),
        };
        touch(&mut files, &call("read_file", "a.go"));
        touch(&mut files, &call("edit_file", "a.go"));
        touch(&mut files, &call("read_file", "a.go"));
        touch(&mut files, &call("read_file", "b.go"));
        assert_eq!(
            files,
            [("a.go".into(), Touch::Edited), ("b.go".into(), Touch::Read)]
        );
    }

    #[test]
    fn thousands_of_stretches_draw_as_a_few_segments() {
        let stretches: Vec<_> = (0..8000)
            .map(|i| {
                if i % 2 == 0 {
                    (Activity::Model, 900)
                } else {
                    (Activity::Tools, 100)
                }
            })
            .collect();
        let bar = segments(&stretches, 120);
        assert!(bar.len() <= 120);
        let sum: f32 = bar.iter().map(|(_, p)| p).sum();
        assert!((sum - 1.0).abs() < 1e-3, "shares add up to {sum}");
        // one long tool stretch in the middle keeps its place and size.
        let mixed = [
            (Activity::Model, 500),
            (Activity::Tools, 1000),
            (Activity::Model, 500),
        ];
        let bar = segments(&mixed, 100);
        assert_eq!(bar.len(), 3);
        assert!((bar[1].1 - 0.5).abs() < 0.02);
    }
}
