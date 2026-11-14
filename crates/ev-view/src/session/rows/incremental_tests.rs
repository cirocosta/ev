//! Rows laid out with a `ToolCache` kept across layouts, as the view and
//! the benches keep it, against rows laid out from scratch and against a
//! reference: the owner and `seen` algorithm that sections were first
//! built with, over a scripted session.

use std::collections::HashMap;

use ev_protocol::{Event, Transcript};
use rustc_hash::{FxHashMap, FxHashSet};
use serde_json::{Value, json};

use super::activity::activity_shape;
use super::*;
use crate::subagent::Child;

/// Sections as they were built before they were kept: every section of
/// every projected turn, mapped item by item, on every layout.
fn reference(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    views: &ToolCache,
    from: usize,
    originals: bool,
) -> Vec<(Row, u64)> {
    let rows: Vec<(Row, u64)> = project_rows(t, folds, children, views, from, originals)
        .into_iter()
        .map(|row| (row, row_shape(t, folds, children, row, views, originals)))
        .collect();
    let mut owners = FxHashMap::default();
    let mut shapes = FxHashMap::default();
    let projected: FxHashSet<_> = rows
        .iter()
        .filter_map(|(row, _)| activity_key(*row).map(|key| (key.call, key.entry)))
        .collect();
    let mut collect = |source: &Transcript, call: Option<(usize, usize)>| {
        if call.is_some_and(|(entry, _)| entry < from) {
            return;
        }
        let skip = if call.is_none() { from } else { 0 };
        for (entry, value) in source.entries.iter().enumerate().skip(skip) {
            if !projected.contains(&(call, entry)) {
                continue;
            }
            let Entry::Turn(turn) = value else { continue };
            for (start, end) in activity_ranges(turn) {
                let key = Key {
                    call,
                    entry,
                    item: start,
                };
                let context = ActivityContext {
                    transcript: source,
                    folds,
                    key,
                    originals,
                };
                if !activity_group(turn, context) {
                    continue;
                }
                shapes.insert(key, activity_shape(turn, context, views));
                for item in start..end {
                    owners.insert(Key { item, ..key }, key);
                }
            }
        }
    };
    collect(t, None);
    for (&call, child) in children {
        collect(&child.transcript, Some(call));
    }
    let mut seen = FxHashSet::default();
    let mut out = Vec::new();
    for (row, shape) in rows {
        let parent = match row {
            Row::Child((e, i), _) => owners.get(&Key::top(e, i)).copied(),
            _ => None,
        };
        let own = activity_key(row).and_then(|key| owners.get(&key).copied());
        let mut hidden = false;
        for key in [parent, own].into_iter().flatten() {
            if seen.insert(key) {
                out.push((activity_header(key), shapes[&key]));
            }
            if !originals && folds.activities.contains(&key) {
                hidden = true;
                break;
            }
        }
        if hidden {
            continue;
        }
        let row = match (own, row) {
            (Some(_), Row::Item(e, i)) => Row::Nested(e, i),
            (Some(_), Row::Child(call, Step::Item(e, i))) => Row::Child(call, Step::Nested(e, i)),
            (Some(_), Row::Diff(row)) => Row::Diff(DiffRow {
                nested: true,
                ..row
            }),
            (Some(_), Row::Test(row)) => Row::Test(TestRow {
                nested: true,
                ..row
            }),
            (_, row) => row,
        };
        out.push((row, shape));
    }
    out
}

/// A session fed one event at a time, laid out after each.
struct Script {
    t: Transcript,
    seq: u64,
    children: HashMap<(usize, usize), Child>,
    /// Kept across every layout of the script, as the view keeps it.
    views: ToolCache,
    folds: Folds,
    layouts: usize,
}

impl Script {
    fn new() -> Self {
        let mut script = Self {
            t: Transcript::default(),
            seq: 0,
            children: HashMap::new(),
            views: ToolCache::default(),
            folds: Folds::default(),
            layouts: 0,
        };
        script.push("session", &json!({"id": "parent", "cwd": "/w"}));
        script
    }

    fn push(&mut self, kind: &str, payload: &Value) {
        self.t.push(&event(&mut self.seq, kind, payload));
        self.check(kind);
    }

    fn turn(&mut self, id: &str) {
        self.push("turn.start", &json!({"id": id}));
        let text = format!("do {id}");
        self.push("message", &json!({"role": "user", "text": text}));
    }

    fn end(&mut self, id: &str, reason: &str) {
        let end = json!({"id": id, "status": "done", "reason": reason, "usage": {}});
        self.push("turn.end", &end);
    }

    fn think(&mut self, turn: &str, segment: &str) {
        let delta = json!({"op": "delta", "turn": turn, "segment": segment, "delta": "weigh"});
        self.push("thinking", &delta);
        let end = json!({"op": "end", "turn": turn, "segment": segment, "duration_ms": 5,
            "truncated": false, "interrupted": false});
        self.push("thinking", &end);
    }

    fn call(&mut self, id: &str, name: &str, arguments: &Value) {
        let call = json!({"id": id, "name": name, "arguments": arguments});
        self.push(
            "message",
            &json!({"role": "assistant", "tool_calls": [call]}),
        );
    }

    fn result(&mut self, id: &str, text: &str, facts: &Value) {
        let message = json!({"role": "tool", "tool_call_id": id, "text": text, "facts": facts});
        self.push("message", &message);
    }

    /// A shell observation of process `sh`.
    fn observed(&mut self, id: &str, sh: &str, running: bool, exit: Option<i64>) {
        let text = json!({"id": sh, "running": running, "exit_code": exit, "output": "ok\n"});
        let facts = json!({"shell": {"id": sh, "exit_code": exit, "background": running}});
        self.result(id, &text.to_string(), &facts);
    }

    fn run(&mut self, id: &str, sh: &str, running: bool, exit: Option<i64>) {
        let command = format!("make {id}");
        self.call(id, "shell", &json!({"action": "run", "command": command}));
        self.observed(id, sh, running, exit);
    }

    fn lifecycle(&mut self, sh: &str, phase: &Value) {
        let mut life = json!({"id": sh, "time": "2026-11-14T10:00:00Z"});
        let fields = phase.as_object().unwrap().clone();
        life.as_object_mut().unwrap().extend(fields);
        self.push("shell.lifecycle", &life);
    }

    fn read(&mut self, id: &str) {
        let path = format!("/w/{id}.rs");
        self.call(id, "read_file", &json!({"path": path}));
        self.result(id, "fn main() {}\n", &Value::Null);
    }

    fn edit(&mut self, id: &str) {
        let path = format!("/w/{id}.rs");
        let arguments = json!({"path": path, "old_string": "a\nb", "new_string": "a\nc\nd"});
        self.call(id, "edit_file", &arguments);
        self.result(id, "edited", &Value::Null);
    }

    fn say(&mut self, text: &str) {
        self.push("message", &json!({"role": "assistant", "text": text}));
    }

    /// Every fold a reader can make that reaches sections, each laid out
    /// with the same kept cache, from the start and from the last entry.
    fn check(&mut self, step: &str) {
        let last = self.t.entries.len().saturating_sub(1);
        let mut base = self.folds.clone();
        let turns =
            (0..self.t.entries.len()).filter(|&e| matches!(self.t.entries[e], Entry::Turn(_)));
        base.open.extend(turns);
        let mut sections = base.clone();
        let mut origins = base.clone();
        for (entry, value) in self.t.entries.iter().enumerate() {
            let Entry::Turn(turn) = value else { continue };
            if let Some((start, _)) = activity_ranges(turn).next() {
                sections.activities.insert(Key::top(entry, start));
            }
            for item in 0..turn.items.len() {
                if let Some(process) = self.t.shells.process((entry, item)) {
                    let (entry, item) = process.origin;
                    origins.shells.insert(Key::top(entry, item));
                }
            }
        }
        let variants = [
            (&base, false),
            (&sections, false),
            (&origins, false),
            (&base, true),
            (&sections, true),
            (&base, false),
        ];
        for (n, (folds, originals)) in variants.into_iter().enumerate() {
            for from in [0, last] {
                let (t, children) = (&self.t, &self.children);
                let kept = shaped_rows(t, folds, children, &self.views, from, originals);
                let fresh = ToolCache::default();
                let scratch = shaped_rows(t, folds, children, &fresh, from, originals);
                let expected = reference(t, folds, children, &fresh, from, originals);
                let at = format!(
                    "after {step} (event {}), variant {n}, from {from}",
                    self.seq
                );
                assert_eq!(kept, scratch, "kept against scratch {at}");
                assert_eq!(kept, expected, "kept against reference {at}");
                self.layouts += 1;
            }
        }
    }
}

fn event(seq: &mut u64, kind: &str, payload: &Value) -> Event {
    *seq += 1;
    let mut value = json!({"seq": *seq, "time": "2026-11-14T10:00:00Z", "type": kind});
    value[kind.replace('.', "_")] = payload.clone();
    serde_json::from_value(value).unwrap()
}

/// The history a child replays, under its spawn call: `reads` calls,
/// prose after those in `breaks`, then prose until it has `texts`.
fn child_events(reads: usize, breaks: &[usize], texts: usize) -> Vec<Event> {
    let mut seq = 0;
    let mut events = vec![
        event(&mut seq, "session", &json!({"id": "child", "cwd": "/w"})),
        event(&mut seq, "turn.start", &json!({"id": "c1"})),
        event(
            &mut seq,
            "message",
            &json!({"role": "user", "text": "look"}),
        ),
    ];
    let text = |text: &str| json!({"role": "assistant", "text": text});
    for n in 0..reads {
        let id = format!("cr{n}");
        let call = json!({"id": id, "name": "read_file", "arguments": {"path": "/w/a"}});
        let call = json!({"role": "assistant", "tool_calls": [call]});
        events.push(event(&mut seq, "message", &call));
        let result = json!({"role": "tool", "tool_call_id": id, "text": "x"});
        events.push(event(&mut seq, "message", &result));
        if breaks.contains(&n) {
            events.push(event(&mut seq, "message", &text("halfway")));
        }
    }
    for _ in breaks.len()..texts {
        events.push(event(&mut seq, "message", &text("done")));
    }
    let end = json!({"id": "c1", "status": "done", "usage": {}});
    events.push(event(&mut seq, "turn.end", &end));
    events
}

/// Shells: a background run left live by its finished turn, polled by a
/// later one, ending after both; then a poll and a stop in one turn.
/// Returns the seq of a message of the second turn.
fn shells(s: &mut Script) -> u64 {
    s.turn("t1");
    s.think("t1", "a");
    s.run("c1", "sh1", false, Some(0));
    s.read("r1");
    s.say("first part");
    let started = json!({"phase": "started", "call_id": "c2", "command": "make c2",
        "cwd": "/w", "pid": 7});
    s.lifecycle("sh2", &started);
    s.run("c2", "sh2", true, None);
    s.read("r2");
    s.end("t1", "done");
    s.turn("t2");
    s.call("p1", "shell", &json!({"action": "poll", "id": "sh2"}));
    s.observed("p1", "sh2", true, None);
    s.edit("e1");
    s.think("t2", "b");
    s.say("waiting");
    let waiting = s.seq;
    s.end("t2", "done");
    // the first turn's second section: the background shell.
    let live = |s: &Script| {
        let Entry::Turn(turn) = &s.t.entries[0] else {
            unreachable!()
        };
        let (start, _) = activity_ranges(turn).nth(1).unwrap();
        let context = ActivityContext {
            transcript: &s.t,
            folds: &s.folds,
            key: Key::top(0, start),
            originals: false,
        };
        let summary = activity_summary(turn, context, &s.views);
        (summary.live, summary.failed)
    };
    assert_eq!(live(s), (true, 0));
    let exited = json!({"phase": "exited", "duration_ms": 900, "exit_code": 1});
    s.lifecycle("sh2", &exited);
    assert_eq!(live(s), (false, 1), "ends after its turn, and failed");
    s.turn("t3");
    // a run that ended in its turn reports another exit: its section
    // there counts a failure.
    s.call("p0", "shell", &json!({"action": "poll", "id": "sh1"}));
    s.observed("p0", "sh1", false, Some(2));
    s.call("p2", "shell", &json!({"action": "poll", "id": "sh2"}));
    s.observed("p2", "sh2", false, Some(1));
    s.call("s1", "shell", &json!({"action": "stop", "id": "sh2"}));
    s.observed("s1", "sh2", false, Some(1));
    s.read("r3");
    s.end("t3", "done");
    let entry = s.t.entries.len() - 1;
    // a lifetime that appears for a run that had none, after its turn.
    let started = json!({"phase": "started", "call_id": "c1", "command": "make c1",
        "cwd": "/w", "pid": 8});
    s.lifecycle("sh1", &started);
    let exited = json!({"phase": "exited", "duration_ms": 900, "exit_code": 0});
    s.lifecycle("sh1", &exited);
    for item in [1, 2, 3] {
        let process = s.t.shells.process((entry, item)).unwrap();
        assert_ne!(process.origin, (entry, item), "polls and a stop");
    }
    waiting
}

/// A fork receipt lands in the finished turn of the message it forks
/// from, after that turn's items.
fn fork(s: &mut Script, message: u64) {
    let entries = s.t.entries.len();
    let items = |s: &Script| s.t.turns().map(|turn| turn.items.len()).sum::<usize>();
    let before = items(s);
    let fork = json!({"session": "0123456789abcdef0123456789abcdef", "seq": message,
        "title": "try again"});
    s.push("fork.created", &fork);
    assert_eq!(items(s), before + 1, "the receipt lands in an earlier turn");
    assert_eq!(s.t.entries.len(), entries);
}

/// A spawn whose card follows its delegation, with its child shown under
/// it, then the child's history replaced.
fn spawn(s: &mut Script) {
    s.turn("t4");
    s.read("r4");
    s.call(
        "spawn",
        "subagent",
        &json!({"task": "look", "machine": "local"}),
    );
    s.result("spawn", "started", &Value::Null);
    s.read("r5");
    s.end("t4", "done");
    let call = (s.t.entries.len() - 1, 2);
    let spawned = |s: &Script, failed: bool| {
        matches!(s.t.item(call.0, call.1), Some(Item::Tool(t))
            if t.call.name == "subagent" && t.result.as_ref().is_some_and(|r| r.failed == failed))
    };
    assert!(spawned(s, false));
    let mut child = Child::new("local".into(), "child".into());
    // three singletons: a turn with no section at all.
    child.transcript = Transcript::from_events(&child_events(3, &[0, 1], 2));
    s.children.insert(call, child);
    s.folds.calls.insert(Key::top(call.0, call.1));
    s.check("a child shown");
    let child_id = ev_protocol::child_id("parent", "spawn");
    for (action, status) in [("start", "starting"), ("update", "error")] {
        let delegation = json!({"action": action, "child": child_id, "call": "spawn",
            "task": "look", "cwd": "/w", "permissions": "full-access", "status": status});
        s.t.push(&event(&mut s.seq, "delegation", &delegation));
        // the view drops the spawn's cards on a delegation event.
        let t = &s.t;
        s.views.retain(|key| {
            key.call.is_some()
                || !matches!(t.tool(key.entry, key.item), Some(t) if t.call.name == "subagent")
        });
        s.check(action);
    }
    assert!(spawned(s, true), "the delegation failed");
    let headers = |s: &Script| {
        let rows = shaped_rows(&s.t, &s.folds, &s.children, &s.views, 0, false);
        rows.iter()
            .filter(|(row, _)| matches!(row, Row::Child(_, Step::Activity(..))))
            .count()
    };
    s.folds.open.insert(call.0);
    assert_eq!(headers(s), 0);
    // as many items, which now make one section.
    let replaced = Transcript::from_events(&child_events(3, &[], 2));
    s.children.get_mut(&call).unwrap().transcript = replaced;
    // as the view's `retain_call_caches` does for a child that starts over.
    s.views.retain(|key| key.call != Some(call));
    s.views.retain_sections(|c| c != Some(call));
    s.check("the child replaced");
    assert_eq!(headers(s), 1);
}

#[test]
fn kept_sections_lay_out_as_sections_built_from_scratch() {
    let mut s = Script::new();
    let message = shells(&mut s);
    fork(&mut s, message);
    spawn(&mut s);
    s.turn("t5");
    s.read("r6");
    s.read("r7");
    s.end("t5", "compaction");
    // a reset: the log replays from its start, with other calls.
    s.t = Transcript::default();
    s.children.clear();
    s.folds = Folds::default();
    s.views.clear();
    s.push("session", &json!({"id": "parent", "cwd": "/w"}));
    s.turn("t1");
    s.read("x1");
    s.edit("x2");
    s.end("t1", "done");
    assert!(s.layouts > 700, "{} layouts", s.layouts);
}

#[test]
fn many_sections_in_one_turn_lay_out_as_from_scratch() {
    let mut s = Script::new();
    s.turn("t1");
    for n in 0..40 {
        s.read(&format!("a{n}"));
        s.read(&format!("b{n}"));
        s.say("next");
    }
    s.end("t1", "done");
    s.folds.open.insert(0);
    let rows = shaped_rows(&s.t, &s.folds, &s.children, &s.views, 0, false);
    let headers = rows
        .iter()
        .filter(|(row, _)| matches!(row, Row::Activity(..)));
    assert_eq!(headers.count(), 40);
}

/// A turn with three spawns, never kept, whose children's rows sit
/// between its own: each layout builds it once, and each child's once.
#[test]
fn a_turn_is_built_once_a_layout_between_its_children() {
    let mut s = Script::new();
    s.turn("t1");
    for n in 0..3 {
        let id = format!("spawn{n}");
        let task = json!({"task": "look", "machine": "local"});
        s.call(&id, "subagent", &task);
        s.result(&id, "started", &Value::Null);
    }
    s.read("r1");
    s.end("t1", "done");
    for item in 1..4 {
        let mut child = Child::new("local".into(), format!("child{item}"));
        child.transcript = Transcript::from_events(&child_events(4, &[1], 1));
        s.children.insert((0, item), child);
        s.folds.calls.insert(Key::top(0, item));
    }
    s.folds.open.insert(0);
    s.check("children shown");
    super::activity::BUILDS.with(|builds| builds.borrow_mut().clear());
    let rows = shaped_rows(&s.t, &s.folds, &s.children, &s.views, 0, false);
    let builds = super::activity::BUILDS.with(std::cell::RefCell::take);
    assert_eq!(builds, [(None, 0)], "only the turn with spawns, once");
    let headers = |call| {
        let header =
            |row: &&(Row, u64)| matches!(row.0, Row::Child(c, Step::Activity(..)) if c == call);
        rows.iter().filter(header).count()
    };
    assert_eq!([headers((0, 1)), headers((0, 2)), headers((0, 3))], [2; 3]);
    let top = rows
        .iter()
        .filter(|(row, _)| matches!(row, Row::Activity(..)));
    assert_eq!(top.count(), 1);
}
