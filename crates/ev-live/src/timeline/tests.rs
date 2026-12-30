use std::sync::Arc;

use ev_protocol::{Entry, Event, Transcript};

use super::layout::{Children, Layout};
use super::*;

fn events(name: &str) -> Vec<Event> {
    let path = format!(
        "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(path)
        .expect("fixture")
        .lines()
        .map(|line| serde_json::from_str(line).expect("event"))
        .collect()
}

/// The spans of fixture `name`, derived as a follow derives them.
fn spans(events: &[Event]) -> Arc<SessionTimeline> {
    let t = Transcript::from_events(events);
    let mut log = TimelineLog::default();
    log.watch(true);
    log.current(&t, events.last().expect("events").time)
}

struct None_;

impl Children for None_ {
    fn get(&self, _: &str, _: &str) -> Option<&SessionTimeline> {
        None
    }
}

struct One<'a>(&'a str, &'a SessionTimeline);

impl Children for One<'_> {
    fn get(&self, _: &str, id: &str) -> Option<&SessionTimeline> {
        (self.0 == id).then_some(self.1)
    }
}

fn kinds(snap: &TimelineSnap, row: usize) -> Vec<(Kind, String)> {
    snap.rows[row]
        .iter()
        .map(|s| (s.kind, s.label.to_string()))
        .collect()
}

fn assert_rows_ordered(snap: &TimelineSnap) {
    for row in snap.rows.iter().chain(&snap.processes) {
        let mut last = i64::MIN;
        for span in row {
            assert!(span.start >= last, "a row's spans overlap or go back");
            assert!(span.end >= span.start);
            last = span.end;
        }
    }
}

#[test]
fn turns_lie_on_the_first_row_and_their_steps_under_them() {
    let own = spans(&events("timeline-study"));
    let snap = Layout::default().build(&own, &None_, false, true, None);
    assert_rows_ordered(&snap);
    let top = kinds(&snap, 0);
    assert_eq!(top.len(), 2, "{top:?}");
    assert!(top.iter().all(|(kind, _)| *kind == Kind::Turn));
    assert!(top[0].1.starts_with("Investigate the timeline renderer"));
    let all: Vec<&Span> = snap.rows.iter().flat_map(Tree::iter).collect();
    assert!(
        all.iter()
            .any(|s| s.kind == Kind::Model && &*s.label == "gpt-6.1-sol")
    );
    // a code-mode run counts the calls it made, which sit under it
    let codemode = all
        .iter()
        .find(|s| s.label.starts_with("codemode \u{b7} "))
        .expect("a code-mode run");
    assert!(
        codemode.label.ends_with("nested calls"),
        "{}",
        codemode.label
    );
    // every span knows where the conversation shows it
    assert!(all.iter().all(|s| s.target.is_some()));
    assert!(!snap.running && all.iter().all(|s| !s.open));
    assert_eq!(
        snap.start,
        own.turns.get(0).expect("turn").nodes[0].span.start
    );
    assert!(snap.busy.all > 0 && snap.busy.model > 0 && snap.busy.tools > 0);
}

#[test]
fn an_approval_wait_targets_its_own_row_and_runs_alone_until_decided() {
    let events = events("idle");
    let pending = spans(&events[..6]);
    let turn = pending.turns.get(0).unwrap();
    let open: Vec<_> = turn.nodes.iter().skip(1).filter(|n| n.span.open).collect();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0].span.kind, Kind::Approval);

    let done = spans(&events);
    let turn = done.turns.get(0).unwrap();
    let wait = &turn
        .nodes
        .iter()
        .find(|n| n.span.kind == Kind::Approval)
        .unwrap()
        .span;
    let key = turn_key("t1", turn.entry as usize);
    let row = RowId::of(row::Kind::Approval, row::mix(key, row::text_key("a1")));
    assert_eq!(wait.target, Some(row));
    assert!(!wait.open);
    assert_eq!(turn.busy.waiting, 6000);
    assert_eq!(turn.busy.tools, 20_000);
    assert_eq!(turn.busy.model, 6000);
    assert_eq!(turn.busy.all, 32_000);
}

#[test]
fn split_subagent_expands_its_child_once_per_call() {
    let own = spans(&events("approval"));
    let child = spans(&events("timed-child"));
    let calls: Vec<_> = own
        .turns
        .iter()
        .flat_map(|t| t.nodes.iter())
        .filter(|n| n.span.kind == Kind::Subagent)
        .collect();
    assert_eq!(calls.len(), 2);
    let (_, id) = calls[0].child.as_ref().unwrap();
    assert_eq!(calls[0].child, calls[1].child);
    let snap = Layout::default().build(&own, &One(id, &child), true, true, None);
    let nested = snap
        .rows
        .iter()
        .flat_map(Tree::iter)
        .filter(|s| s.nested && s.kind == Kind::Turn)
        .count();
    assert_eq!(nested, child.turns.len());
    assert_rows_ordered(&snap);
}

#[test]
fn split_code_mode_call_counts_once() {
    let mut log = events("timeline-study");
    let mut wait = events("idle").drain(5..7).collect::<Vec<_>>();
    wait[0].approval.as_mut().unwrap().call_id = "build".into();
    wait[0].time = log[6].time + chrono::Duration::milliseconds(500);
    wait[1].time = log[6].time + chrono::Duration::seconds(1);
    log[7].codemode_result.as_mut().unwrap().run = None;
    log.splice(7..7, wait);
    for (index, event) in log.iter_mut().enumerate() {
        event.seq = index as u64 + 1;
    }
    let own = spans(&log);
    let nodes = &own.turns.get(0).unwrap().nodes;
    assert_eq!(
        nodes
            .iter()
            .filter(|n| n.span.kind == Kind::Shell && n.depth == 2)
            .count(),
        2
    );
    let program = nodes
        .iter()
        .find(|n| n.span.label.starts_with("codemode"))
        .unwrap();
    assert_eq!(&*program.span.label, "codemode \u{b7} 3 nested calls");
}

#[test]
fn split_wait_keeps_the_next_sequential_call_closed_until_the_first_result() {
    let mut log = events("idle");
    let calls = &mut log[4].message.as_mut().unwrap().tool_calls;
    let mut next = calls[0].clone();
    next.id = "next".into();
    calls.push(next);
    for (length, expected) in [(6, Kind::Approval), (7, Kind::Shell), (8, Kind::Shell)] {
        let own = spans(&log[..length]);
        let nodes = &own.turns.get(0).unwrap().nodes;
        let open: Vec<_> = nodes.iter().skip(1).filter(|n| n.span.open).collect();
        assert_eq!(open.len(), 1, "after event {length}");
        assert_eq!(open[0].span.kind, expected);
        if length == 8 {
            assert_eq!(
                open[0].span.target,
                Some(tool_id(turn_key("t1", 0), "next"))
            );
        }
    }
}

#[test]
fn a_walk_covers_what_the_fold_touched_and_keeps_finished_turns() {
    let events = events("timeline-study");
    let t = Transcript::from_events(&events);
    let now = events.last().expect("events").time;
    let mut log = TimelineLog::default();
    assert!(!log.current(&t, now).watched, "unwatched keeps nothing");
    log.watch(true);
    let first = log.current(&t, now);
    assert!(first.watched);
    // nothing touched: the same spans
    assert!(Arc::ptr_eq(&first, &log.current(&t, now)));
    // the last entry touched: the turns before it are kept as they were
    let last = t.entries.len() - 1;
    log.touched(last);
    let second = log.current(&t, now);
    assert!(!Arc::ptr_eq(&first, &second));
    assert!(second.revision > first.revision);
    let (a, b) = (
        first.turns.get(0).expect("turn"),
        second.turns.get(0).expect("turn"),
    );
    assert!(
        Arc::ptr_eq(a, b),
        "a finished turn before the touch was walked again"
    );
    assert_eq!(first.turns.len(), second.turns.len());
}

#[test]
fn a_layout_from_kept_turns_is_the_layout_of_a_fresh_build() {
    let events = events("timeline-study");
    let t = Transcript::from_events(&events);
    let now = events.last().expect("events").time;
    let mut log = TimelineLog::default();
    log.watch(true);
    let first = log.current(&t, now);
    let mut kept = Layout::default();
    kept.build(&first, &None_, false, true, None);
    log.touched(t.entries.len() - 1);
    let second = log.current(&t, now);
    let again = kept.build(&second, &None_, false, true, None);
    let fresh = Layout::default().build(&second, &None_, false, true, None);
    let flat = |s: &TimelineSnap| -> Vec<Vec<Span>> {
        s.rows.iter().map(|r| r.iter().cloned().collect()).collect()
    };
    assert_eq!(flat(&again), flat(&fresh));
    assert_eq!(again.axis, fresh.axis);
}

#[test]
fn an_open_turn_marks_what_runs_open_up_to_the_newest_event() {
    let mut events = events("timed");
    // the turn has not ended
    events.pop();
    let own = spans(&events);
    let snap = Layout::default().build(&own, &None_, false, true, None);
    assert!(snap.running);
    let at = own.at;
    let turn = snap.rows[0].get(0).expect("the turn");
    assert!(turn.open && turn.end == at);
    assert_eq!(turn.end_at(at + 5_000), at + 5_000, "an open span grows");
    assert_eq!(snap.end_at(at + 5_000), at + 5_000);
    let finished: Vec<&Span> = snap.rows[1].iter().filter(|s| !s.open).collect();
    assert!(!finished.is_empty(), "the steps that ended stay closed");
}

#[test]
fn a_model_call_that_ended_at_the_newest_event_is_not_running() {
    let mut events = events("timed");
    events.pop();
    let t = Transcript::from_events(&events);
    // the newest event is the moment the last model call ended
    let Some(Entry::Turn(turn)) = t.entries.last() else {
        panic!("a turn");
    };
    let end = turn
        .calls
        .iter()
        .rev()
        .find_map(|c| c.call)
        .expect("a call")
        .end();
    let mut log = TimelineLog::default();
    log.watch(true);
    let own = log.current(&t, end);
    let snap = Layout::default().build(&own, &None_, false, true, None);
    let last = snap.rows[1].iter().last().expect("a step");
    assert_eq!((last.kind, last.end), (Kind::Model, ms(end)));
    assert!(!last.open, "a recorded model call has ended");
    assert!(snap.rows[0].get(0).expect("the turn").open, "the turn runs");
}

#[test]
fn a_subagent_call_is_one_span_unless_details_open_it_into_its_child() {
    let own = spans(&events("timed"));
    let child = spans(&events("timed-child"));
    let all = |snap: &TimelineSnap| -> Vec<Span> {
        snap.rows.iter().flat_map(|r| r.iter().cloned()).collect()
    };
    let call = own
        .turns
        .iter()
        .flat_map(|t| t.nodes.iter())
        .find(|n| n.span.kind == Kind::Subagent)
        .expect("a subagent call");
    let (_, id) = call.child.clone().expect("the call names its child");
    let closed = Layout::default().build(&own, &One(&id, &child), false, true, None);
    assert!(all(&closed).iter().all(|s| !s.nested));
    let open = Layout::default().build(&own, &One(&id, &child), true, true, None);
    let nested: Vec<Span> = all(&open).into_iter().filter(|s| s.nested).collect();
    assert!(!nested.is_empty(), "details open the child's work");
    // the child's work lies under the call, and a jump goes to the call
    let row_of = |snap: &TimelineSnap, kind: Kind| {
        snap.rows
            .iter()
            .position(|r| r.iter().any(|s| s.kind == kind && !s.nested))
    };
    let call_row = row_of(&open, Kind::Subagent).expect("call row");
    let child_turn_row = open
        .rows
        .iter()
        .position(|r| r.iter().any(|s| s.nested && s.kind == Kind::Turn))
        .expect("the child's turn");
    assert!(child_turn_row > call_row);
    assert!(nested.iter().all(|s| s.target == call.span.target));
    assert!(open.details && !closed.details);
    assert_rows_ordered(&open);
}

#[test]
fn an_open_shell_call_gets_its_result_on_the_next_walk() {
    let events = events("timed");
    let (call, result) = (&events[4], &events[5]);
    let mut transcript = Transcript::from_events(&events[..5]);
    let entry = transcript.entries.len() - 1;
    let mut log = TimelineLog::default();
    log.watch(true);
    log.current(&transcript, call.time);
    let (id, end) = log.shell_calls.iter().next().expect("open shell call");
    assert_eq!(*end, None);
    let id = Arc::clone(id);

    transcript.fold_owned(Box::new(result.clone()));
    log.touched(entry);
    log.current(&transcript, result.time);
    assert_eq!(log.shell_calls.len(), 1);
    assert_eq!(log.shell_calls.get(&id), Some(&Some(ms(result.time))));
}

fn lifetime(t: &mut Transcript, id: &str, start: i64, duration: Option<u64>) {
    let started = chrono::DateTime::from_timestamp_millis(start)
        .expect("time")
        .fixed_offset();
    t.state.shell_processes.insert(
        id.into(),
        ev_protocol::ShellLifetime {
            id: id.into(),
            call_id: format!("call-{id}"),
            command: "synthetic".into(),
            cwd: "/".into(),
            pid: 1,
            started,
            stop_requests: vec![],
            end: duration.map(|duration_ms| ev_protocol::ShellEnd::Exited {
                time: started + chrono::Duration::seconds(300),
                duration_ms,
                exit_code: 0,
            }),
        },
    );
}

#[test]
fn the_processes_lane_shows_what_no_call_waited_for() {
    let events = events("timed");
    let mut t = Transcript::from_events(&events);
    let base = ms(events[0].time);
    lifetime(&mut t, "sh8", base, Some(1000));
    lifetime(&mut t, "sh9", base + 500, None);
    let mut log = TimelineLog::default();
    log.watch(true);
    let own = log.current(&t, events.last().expect("events").time);
    let snap = Layout::default().build(&own, &None_, false, true, None);
    let shown: Vec<Span> = snap
        .processes
        .iter()
        .flat_map(|r| r.iter().cloned())
        .collect();
    assert_eq!(shown.len(), 2, "{shown:?}");
    assert!(shown.iter().all(|s| s.kind == Kind::Process));
    // they overlap, so they take two rows; the running one is open
    assert_eq!(snap.processes.len(), 2);
    assert!(shown.iter().any(|s| s.open && s.label.starts_with("sh9")));
    assert_eq!(snap.row_count(), snap.rows.len() + 2);
    assert!(snap.row(snap.rows.len()).is_some());
}

#[test]
fn long_idle_gaps_fold_into_breaks_and_times_round_trip() {
    let busy = [
        (0, 10_000),
        (10_000 + 3_600_000, 10_000 + 3_600_000 + 10_000),
    ];
    let axis = Axis::new(&busy);
    assert_eq!(axis.breaks.len(), 1);
    let gap = &axis.breaks[0];
    assert!(gap.end - gap.start <= 20_000.0 * 0.06 + 1e-6);
    assert_eq!(gap.idle, 3_600_000);
    let mut hint = 0;
    for t in [0, 5_000, 10_000, 3_610_000, 3_615_000] {
        let at = axis.at(t, &mut hint);
        assert_eq!(axis.time_at(at), t, "{t} at {at}");
    }
    // past the last busy end the axis runs on, for an open span
    assert!(axis.at(3_630_000, &mut hint) > axis.length);
    assert_eq!(layout::idle_label(3_600_000), "1h");
}

#[test]
fn the_children_of_unchanged_spans_are_found_without_a_walk_and_new_spans_walk_again() {
    let root = crate::directory::SessionKey::new("m", "6e71733415291d22666c657e941ab292");
    let with = spans(&events("timed"));
    let without = spans(&events("timeline-study"));
    let mut kids = super::watch::ChildKeys::default();
    let found = kids.of(&with, &root).to_vec();
    assert_eq!(found.len(), 1);
    assert_eq!(&*found[0].id, "3101c761a308c47148089703573fe786");
    assert_eq!(
        &*found[0].machine, "m",
        "the call names no machine: the root's"
    );
    assert_eq!(kids.of(&with, &root), found.as_slice());
    assert!(
        kids.of(&without, &root).is_empty(),
        "other spans are walked"
    );
    assert_eq!(kids.of(&with, &root).len(), 1);
}
