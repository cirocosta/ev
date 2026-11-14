use std::rc::Rc;

use super::super::fixture;
use super::activity::{ActivitySummary, activity_shape};
use super::shape::{item_shape, plan_shape};
use super::*;
use ev_protocol::Event;

impl ToolCache {
    pub(in crate::session) fn failure_cache_size(&self) -> usize {
        self.failures.borrow().len()
    }
}

/// What an explicitly inspected test card shows, from the cache or built once.
pub(in crate::session) fn inspected_tool_view(
    views: &ToolCache,
    key: Key,
    tool: &ev_protocol::ToolCallItem,
) -> Rc<ToolView> {
    tool_view(views, key, tool, true)
}

pub(in crate::session) fn rows_with(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    views: &ToolCache,
    from: usize,
) -> Vec<Row> {
    project_rows(t, folds, children, views, from, false)
}

pub(in crate::session) fn shape(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    row: Row,
) -> u64 {
    row_shape(t, folds, children, row, &ToolCache::default(), false)
}

/// The summary of a turn with no shells or children around it.
fn lone_summary(turn: &Turn, start: usize) -> ActivitySummary<Vec<&ev_protocol::ToolCallItem>> {
    let (t, folds) = (Transcript::default(), Folds::default());
    let context = ActivityContext {
        transcript: &t,
        folds: &folds,
        key: Key::top(0, start),
        originals: false,
    };
    activity_summary(turn, context, &ToolCache::default())
}

#[test]
fn peer_note_shape_tracks_delivery_and_disclosure() {
    let mut t = Transcript::default();
    let time = chrono::Utc::now().fixed_offset();
    t.entries.push(Entry::Note(ev_protocol::Note::PeerMail {
        time,
        mail: Box::default(),
        delivered: false,
    }));
    let mut folds = Folds::default();
    assert_eq!(child_steps(&t, &folds, (1, 0), false), vec![Step::Note(0)]);
    let initial = shape(&t, &folds, &HashMap::new(), Row::Note(0));
    folds.full.insert(Key::top(0, 0));
    assert_ne!(initial, shape(&t, &folds, &HashMap::new(), Row::Note(0)));
    if let Entry::Note(ev_protocol::Note::PeerMail { delivered, .. }) = &mut t.entries[0] {
        *delivered = true;
    }
    assert_ne!(
        initial,
        shape(&t, &Folds::default(), &HashMap::new(), Row::Note(0))
    );
}

#[test]
fn singleton_primary_items_are_direct_despite_activity_fold() {
    for name in ["skill", "read_file", "edit_file", "shell", "subagent"] {
        let mut t = foreground_shells(1);
        let Entry::Turn(turn) = &mut t.entries[0] else {
            panic!("turn")
        };
        let Item::Tool(tool) = &mut turn.items[0] else {
            panic!("tool")
        };
        tool.call.name = name.into();
        let mut folds = Folds::default();
        folds.open.insert(0);
        folds.activities.insert(Key::top(0, 0));
        let rows = shaped_rows(&t, &folds, &HashMap::new(), &ToolCache::default(), 0, false);
        assert!(
            rows.iter().any(|r| r.0 == Row::Item(0, 0)),
            "{name}: {rows:?}"
        );
        assert!(
            !rows
                .iter()
                .any(|r| matches!(r.0, Row::Activity(..) | Row::Nested(..))),
            "{name}: {rows:?}"
        );
    }
}

#[test]
fn thinking_singleton_promotes_and_demotes_without_changing_source_key() {
    let mut t = foreground_shells(1);
    let Entry::Turn(turn) = &mut t.entries[0] else {
        panic!("turn")
    };
    let tool = turn.items[0].clone();
    turn.items = vec![Item::Thinking {
        segment: "reason".into(),
        text: "considering".into(),
        duration_ms: None,
        ended: true,
        truncated: false,
        interrupted: false,
    }];
    let mut folds = Folds::default();
    folds.open.insert(0);
    let project = |t: &Transcript, folds: &Folds| {
        shaped_rows(t, folds, &HashMap::new(), &ToolCache::default(), 0, false)
            .into_iter()
            .map(|r| r.0)
            .collect::<Vec<_>>()
    };
    assert!(project(&t, &folds).contains(&Row::Item(0, 0)));
    let Entry::Turn(turn) = &mut t.entries[0] else {
        unreachable!()
    };
    turn.items.push(tool);
    assert!(project(&t, &folds).contains(&Row::Activity(0, 0)));
    assert!(project(&t, &folds).contains(&Row::Nested(0, 0)));
    folds.activities.insert(Key::top(0, 0));
    assert!(!project(&t, &folds).contains(&Row::Nested(0, 0)));
    let Entry::Turn(turn) = &mut t.entries[0] else {
        unreachable!()
    };
    turn.items.pop();
    assert_eq!(activity_ranges(turn).collect::<Vec<_>>(), [(0, 1)]);
    assert!(project(&t, &folds).contains(&Row::Item(0, 0)));
    assert!(folds.activities.contains(&Key::top(0, 0)));
}

#[test]
fn merged_shell_poll_singleton_uses_visible_count_and_search_originals() {
    let events: Vec<Event> =
        include_str!("../../../../ev-protocol/tests/fixtures/continuous-shell.jsonl")
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
    let t = Transcript::from_events(&events);
    let mut folds = Folds::default();
    folds.open.insert(0);
    let project = |originals| {
        shaped_rows(
            &t,
            &folds,
            &HashMap::new(),
            &ToolCache::default(),
            0,
            originals,
        )
        .into_iter()
        .map(|r| r.0)
        .collect::<Vec<_>>()
    };
    assert!(!project(false).contains(&Row::Activity(0, 2)));
    assert!(project(false).contains(&Row::Item(0, 2)));
    assert!(project(true).contains(&Row::Activity(0, 2)));
}

#[test]
fn mode_notes_stay_visible_between_collapsed_activity_and_in_child_feeds() {
    let note = ev_protocol::Note::ModeTransition {
        time: ev_protocol::Time::default(),
        transition: ev_protocol::ModeTransition::GoalPaused,
    };
    let mut transcript = foreground_shells(4);
    let Entry::Turn(turn) = &mut transcript.entries[0] else {
        panic!("turn");
    };
    turn.items.insert(2, Item::Note(note.clone()));
    assert_eq!(activity_ranges(turn).collect::<Vec<_>>(), [(0, 2), (3, 5)]);
    transcript.entries.push(Entry::Note(note));
    let mut folds = Folds::default();
    folds.open.insert(0);
    folds.activities.extend([Key::top(0, 0), Key::top(0, 3)]);
    for originals in [false, true] {
        let rows: Vec<_> = shaped_rows(
            &transcript,
            &folds,
            &HashMap::new(),
            &ToolCache::default(),
            0,
            originals,
        )
        .into_iter()
        .map(|row| row.0)
        .collect();
        for expected in [
            Row::Activity(0, 0),
            Row::Item(0, 2),
            Row::Activity(0, 3),
            Row::Note(1),
        ] {
            assert!(rows.contains(&expected), "{rows:?}");
        }
        let suffix = project_rows(
            &transcript,
            &folds,
            &HashMap::new(),
            &ToolCache::default(),
            1,
            originals,
        );
        assert_eq!(suffix, [Row::Note(1)]);
        let child = child_steps(&transcript, &folds, (4, 0), originals);
        assert!(child.contains(&Step::Item(0, 2)));
        assert!(child.contains(&Step::Note(1)));
    }
}

#[test]
fn fork_receipts_follow_their_message() {
    let mut t = separated_tool_group();
    let Entry::Turn(turn) = &mut t.entries[0] else {
        panic!("turn")
    };
    let original = turn.items.len();
    for anchor in [1, 1, 4] {
        turn.items.push(Item::Note(ev_protocol::Note::ForkCreated {
            time: ev_protocol::Time::default(),
            fork: ev_protocol::ForkCreated::default(),
            anchor: Some(anchor),
        }));
    }
    let mut steps = Vec::new();
    turn_steps(turn, 0, &mut steps);
    let anchor = steps
        .iter()
        .position(|step| *step == Step::Item(0, 1))
        .unwrap();
    assert_eq!(
        &steps[anchor + 1..anchor + 4],
        &[
            Step::Item(0, original),
            Step::Item(0, original + 1),
            Step::Item(0, 2),
        ]
    );
    assert_eq!(steps.last(), Some(&Step::Item(0, original + 2)));
    let answer = steps
        .iter()
        .position(|step| *step == Step::Item(0, 4))
        .unwrap();
    assert_eq!(steps[answer + 1], Step::Item(0, original + 2));
    assert_eq!(turn.items.len(), original + 3);
}

#[test]
fn thinking_only_activity_tracks_liveness_and_metadata_shape() {
    let mut t = foreground_shells(1);
    let Entry::Turn(turn) = &mut t.entries[0] else {
        panic!("turn")
    };
    turn.items = vec![Item::Thinking {
        segment: "reason".into(),
        text: "considering".into(),
        duration_ms: None,
        ended: false,
        truncated: false,
        interrupted: false,
    }];
    let folds = Folds::default();
    let summary = lone_summary(turn, 0);
    assert_eq!(summary.calls, [] as [&ev_protocol::ToolCallItem; 0]);
    assert_eq!(summary.thinking, 1);
    assert!(summary.live);
    let context = ActivityContext {
        transcript: &t,
        folds: &folds,
        key: Key::top(0, 0),
        originals: false,
    };
    let before = activity_shape(t.turns().next().unwrap(), context, &ToolCache::default());
    let Entry::Turn(turn) = &mut t.entries[0] else {
        unreachable!()
    };
    let Item::Thinking { ended, .. } = &mut turn.items[0] else {
        unreachable!()
    };
    *ended = true;
    let summary = lone_summary(turn, 0);
    assert!(!summary.live);
    let context = ActivityContext {
        transcript: &t,
        folds: &folds,
        key: Key::top(0, 0),
        originals: false,
    };
    assert_ne!(
        before,
        activity_shape(t.turns().next().unwrap(), context, &ToolCache::default())
    );

    let mut t = foreground_shells(1);
    let before = shape(&t, &folds, &HashMap::new(), Row::Activity(0, 0));
    let Entry::Turn(turn) = &mut t.entries[0] else {
        unreachable!()
    };
    let Item::Tool(tool) = &mut turn.items[0] else {
        unreachable!()
    };
    tool.result.as_mut().unwrap().run = Some(ev_protocol::Run {
        start: tool.time,
        duration_ms: 9999,
    });
    assert_ne!(
        before,
        shape(&t, &folds, &HashMap::new(), Row::Activity(0, 0))
    );
}

#[test]
fn activity_nesting_preserves_child_scope_details_and_search_originals() {
    let t = Transcript::from_events(&crate::session::fixture::headers(false, true));
    let Entry::Turn(turn) = &t.entries[0] else {
        panic!("turn")
    };
    let call = (
        0,
        turn.items
            .iter()
            .position(|item| matches!(item, Item::Tool(tool) if tool.call.name == "subagent"))
            .unwrap(),
    );
    let mut child = Child::new("offline-study".into(), "synthetic-child".into());
    child.transcript = Transcript::from_events(&crate::session::fixture::headers(false, false));
    let Entry::Turn(turn) = &mut child.transcript.entries[0] else {
        panic!("child turn")
    };
    // keep this fixture's child section a real multi-item group.
    turn.items.insert(2, turn.items[1].clone());
    let children = HashMap::from([(call, child)]);
    let mut folds = Folds::default();
    folds.open.insert(0);
    folds.calls.insert(Key::top(call.0, call.1));
    let project = |folds: &Folds, originals| {
        shaped_rows(&t, folds, &children, &ToolCache::default(), 0, originals)
            .into_iter()
            .map(|r| r.0)
            .collect::<Vec<_>>()
    };
    let opened = project(&folds, false);
    assert!(opened.contains(&Row::Nested(call.0, call.1)));
    assert!(opened.contains(&Row::Child(call, Step::Activity(0, 1))));
    assert!(opened.contains(&Row::Child(call, Step::Nested(0, 1))));
    assert!(
        opened.contains(&Row::Child(call, Step::Item(0, 0))),
        "child prose is not nested again just because its parent owns an activity group"
    );
    assert!(
        opened
            .iter()
            .any(|row| matches!(row, Row::Child(c, Step::Plan(..)) if *c == call))
    );
    assert!(
        opened
            .iter()
            .any(|row| matches!(row, Row::Diff(DiffRow { nested: true, .. })))
    );
    assert!(
        opened
            .iter()
            .any(|row| matches!(row, Row::Test(TestRow { nested: true, .. })))
    );
    let child_key = Key::child(call, 0, 1);
    folds.activities.insert(child_key);
    let closed_child = project(&folds, false);
    assert!(closed_child.contains(&Row::Child(call, Step::Activity(0, 1))));
    assert!(!closed_child.contains(&Row::Child(call, Step::Nested(0, 1))));
    assert!(closed_child.contains(&Row::Nested(call.0, call.1)));
    assert_eq!(
        project(&folds, true),
        opened,
        "search originals reveal folds without changing containment or source identity"
    );
    folds.activities.remove(&child_key);
    assert_eq!(project(&folds, false), opened);
    folds.activities.insert(Key::top(0, 0));
    assert!(
        !project(&folds, false)
            .iter()
            .any(|row| matches!(row, Row::Child(..)))
    );
    assert_eq!(project(&folds, true), opened);
}

#[test]
fn activity_plan_updates_stay_transparent_to_nested_rows() {
    let plans = transcript("plan");
    let plan = plans.turns().next().unwrap().items[1].clone();
    let mut t = foreground_shells(1);
    let Entry::Turn(turn) = &mut t.entries[0] else {
        panic!("turn")
    };
    let mut call = turn.items[0].clone();
    let Item::Tool(tool) = &mut call else {
        panic!("tool")
    };
    tool.call.name = "read_file".into();
    turn.items = vec![
        plan.clone(),
        call.clone(),
        call.clone(),
        plan,
        call.clone(),
        call,
    ];
    let mut folds = Folds::default();
    folds.open.insert(0);
    assert_eq!(activity_ranges(turn).collect::<Vec<_>>(), [(1, 6)]);
    let summary = lone_summary(turn, 1);
    assert_eq!(
        (summary.calls.len(), summary.thinking, summary.failed),
        (4, 0, 0)
    );
    assert!(!summary.live);
    let project = |folds: &Folds| {
        shaped_rows(&t, folds, &HashMap::new(), &ToolCache::default(), 0, false)
            .into_iter()
            .map(|r| r.0)
            .collect::<Vec<_>>()
    };
    let direct = [
        Row::Turn(0),
        Row::Plan(0, 0),
        Row::Activity(0, 1),
        Row::Nested(0, 1),
        Row::Nested(0, 2),
        Row::Nested(0, 4),
        Row::Nested(0, 5),
    ];
    assert_eq!(project(&folds), direct);
    folds.activities.insert(Key::top(0, 1));
    assert_eq!(
        project(&folds),
        [Row::Turn(0), Row::Plan(0, 0), Row::Activity(0, 1)]
    );
}

#[test]
fn activity_summary_tracks_merged_shells_and_pending_children() {
    let events: Vec<Event> =
        include_str!("../../../../ev-protocol/tests/fixtures/continuous-shell.jsonl")
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
    for (count, running) in [(6, true), (8, true), (events.len(), false)] {
        let t = Transcript::from_events(&events[..count]);
        let Entry::Turn(turn) = &t.entries[0] else {
            panic!("turn")
        };
        let folds = Folds::default();
        let summary = activity_summary(
            turn,
            ActivityContext {
                transcript: &t,
                folds: &folds,
                key: Key::top(0, 2),
                originals: false,
            },
            &ToolCache::default(),
        );
        assert_eq!(summary.calls.len(), 1);
        assert_eq!(summary.live, running, "{count} events");
    }
    let mut t = foreground_shells(1);
    let Entry::Turn(turn) = &mut t.entries[0] else {
        panic!("turn")
    };
    let Item::Tool(tool) = &mut turn.items[0] else {
        panic!("tool")
    };
    tool.call.name = "subagent".into();
    tool.result.as_mut().unwrap().text = "running".into();
    assert!(lone_summary(turn, 0).live);
    let Item::Tool(tool) = &mut turn.items[0] else {
        unreachable!()
    };
    tool.result.as_mut().unwrap().text = "done".into();
    assert!(!lone_summary(turn, 0).live);
}

#[test]
fn activity_chronology_boundaries_counts_and_sticky_folds() {
    let mut t = foreground_shells(2);
    let Entry::Turn(turn) = &mut t.entries[0] else {
        panic!("turn")
    };
    let tool = turn
        .items
        .iter()
        .find(|i| matches!(i, Item::Tool(_)))
        .unwrap()
        .clone();
    let thinking = Item::Thinking {
        segment: "a".into(),
        text: "reason".into(),
        duration_ms: Some(35),
        ended: true,
        truncated: false,
        interrupted: false,
    };
    let prose = Item::Assistant {
        seq: 0,
        time: turn.start,
        text: "answer".into(),
        interrupted: false,
        marks: vec![],
    };
    turn.items = vec![
        thinking.clone(),
        tool.clone(),
        prose.clone(),
        thinking.clone(),
        tool.clone(),
    ];
    let mut folds = Folds::default();
    folds.open.insert(0);
    let project = |t: &Transcript, folds: &Folds| {
        shaped_rows(t, folds, &HashMap::new(), &ToolCache::default(), 0, false)
            .into_iter()
            .map(|r| r.0)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        project(&t, &folds),
        vec![
            Row::Turn(0),
            Row::Activity(0, 0),
            Row::Nested(0, 0),
            Row::Nested(0, 1),
            Row::Item(0, 2),
            Row::Activity(0, 3),
            Row::Nested(0, 3),
            Row::Nested(0, 4)
        ]
    );
    folds.activities.insert(Key::top(0, 0));
    let collapsed = project(&t, &folds);
    assert!(!collapsed.contains(&Row::Nested(0, 1)));
    assert!(collapsed.contains(&Row::Item(0, 2)));
    let Entry::Turn(turn) = &mut t.entries[0] else {
        unreachable!()
    };
    let summary = lone_summary(turn, 0);
    assert_eq!(
        (summary.calls.len(), summary.thinking, summary.failed),
        (1, 1, 0)
    );
    assert!(!summary.live);
    if let Item::Tool(tool) = &mut turn.items[1] {
        tool.result.as_mut().unwrap().failed = true;
    }
    assert_eq!(lone_summary(turn, 0).failed, 1);
    if let Item::Tool(tool) = &mut turn.items[1] {
        tool.result = None;
    }
    assert!(lone_summary(turn, 0).live);
    turn.items.push(tool);
    assert_eq!(
        project(&t, &folds),
        collapsed
            .iter()
            .copied()
            .chain([Row::Nested(0, 5)])
            .collect::<Vec<_>>()
    );
    let mut legacy = serde_json::to_value(&folds).unwrap();
    legacy.as_object_mut().unwrap().remove("activities");
    assert!(
        serde_json::from_value::<Folds>(legacy)
            .unwrap()
            .activities
            .is_empty()
    );
    let json = serde_json::to_value(&folds).unwrap();
    assert_eq!(serde_json::from_value::<Folds>(json).unwrap(), folds);
}

#[test]
fn compact_mode_collapses_every_section_but_its_exceptions() {
    let mut t = foreground_shells(2);
    let Entry::Turn(turn) = &mut t.entries[0] else {
        panic!("turn")
    };
    let tool = (turn.items.iter())
        .find(|i| matches!(i, Item::Tool(_)))
        .unwrap()
        .clone();
    let prose = Item::Assistant {
        seq: 0,
        time: turn.start,
        text: "answer".into(),
        interrupted: false,
        marks: vec![],
    };
    let thinking = Item::Thinking {
        segment: "a".into(),
        text: "reason".into(),
        duration_ms: Some(35),
        ended: true,
        truncated: false,
        interrupted: false,
    };
    turn.items = vec![
        thinking.clone(),
        tool.clone(),
        prose.clone(),
        thinking.clone(),
        tool.clone(),
    ];
    let mut folds = Folds::default();
    folds.open.insert(0);
    let project = |t: &Transcript, folds: &Folds| {
        shaped_rows(t, folds, &HashMap::new(), &ToolCache::default(), 0, false)
            .into_iter()
            .map(|r| r.0)
            .collect::<Vec<_>>()
    };
    let (first, second) = (Key::top(0, 0), Key::top(0, 3));
    let header_shapes = |t: &Transcript, folds: &Folds| {
        shaped_rows(t, folds, &HashMap::new(), &ToolCache::default(), 0, false)
            .into_iter()
            .filter(|(row, _)| matches!(row, Row::Activity(..)))
            .map(|r| r.1)
            .collect::<Vec<_>>()
    };
    let open = header_shapes(&t, &folds);

    // on, every section folds to its header; the answer and the turn stay.
    folds.set_compact(true, None);
    assert!(folds.activity_collapsed(first) && folds.activity_collapsed(second));
    assert_eq!(
        project(&t, &folds),
        vec![
            Row::Turn(0),
            Row::Activity(0, 0),
            Row::Item(0, 2),
            Row::Activity(0, 3)
        ]
    );
    let compact = header_shapes(&t, &folds);
    assert!(open.iter().zip(&compact).all(|(a, b)| a != b));

    // a section added later needs no entry to start collapsed.
    let Entry::Turn(turn) = &mut t.entries[0] else {
        unreachable!()
    };
    turn.items.extend([prose, thinking, tool]);
    let third = Key::top(0, 6);
    assert!(folds.activity_collapsed(third));
    let rows = project(&t, &folds);
    assert!(rows.contains(&Row::Activity(0, 6)) && !rows.contains(&Row::Nested(0, 7)));

    // a reveal is an exception; the mode holds for the others.
    folds.reveal_activity(second);
    assert!(folds.compact && !folds.activity_collapsed(second));
    assert!(folds.activity_collapsed(first) && folds.activity_collapsed(third));

    // keeping what shows: the revealed one stays open, the rest collapsed,
    // and later sections start open.
    folds.set_compact(false, Some(&[first, second, third]));
    assert!(!folds.compact);
    assert!(folds.activity_collapsed(first) && folds.activity_collapsed(third));
    assert!(!folds.activity_collapsed(second));
    assert!(!folds.activity_collapsed(Key::top(0, 9)));

    // turning the mode on or off clears every exception.
    folds.set_compact(true, None);
    assert!(folds.activities.is_empty());
    folds.set_compact(false, None);
    assert!(folds.activities.is_empty());
    assert_eq!(header_shapes(&t, &folds)[..2], open[..]);

    // a state saved before the mode loads as off, its set as collapses.
    folds.activities.insert(first);
    let mut legacy = serde_json::to_value(&folds).unwrap();
    legacy.as_object_mut().unwrap().remove("compact");
    let legacy = serde_json::from_value::<Folds>(legacy).unwrap();
    assert!(!legacy.compact && legacy.activity_collapsed(first));
    assert!(!legacy.activity_collapsed(second));
    folds.set_compact(true, None);
    let json = serde_json::to_value(&folds).unwrap();
    assert_eq!(serde_json::from_value::<Folds>(json).unwrap(), folds);
}

fn foreground_events(count: usize) -> Vec<Event> {
    let base = include_str!("../../../../ev-protocol/tests/fixtures/continuous-shell.jsonl");
    let mut events: Vec<Event> = base
        .lines()
        .take(2)
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    for i in 0..count {
        let id = format!("call{i}");
        for message in [
            serde_json::json!({"role":"assistant", "tool_calls":[{"id":id,"name":"shell","arguments":{"command":"echo exact"}}]}),
            serde_json::json!({"role":"tool","tool_call_id":id,"text":format!(r#"{{"id":"sh{i}","running":false,"exit_code":0,"output":"exact\n"}}"#),"facts":{"shell":{"id":format!("sh{i}"),"exit_code":0,"background":false}}}),
        ] {
            events.push(serde_json::from_value(serde_json::json!({"type":"message", "message":message,"seq":events.len()+1,"time":"2026-10-20T12:00:00Z"})).unwrap());
        }
    }
    events
}

fn foreground_shells(count: usize) -> Transcript {
    Transcript::from_events(&foreground_events(count))
}

fn separated_tool_group() -> Transcript {
    let mut transcript = Transcript::from_events(&fixture::diff_session(1, 1));
    let turn = transcript
        .entries
        .iter_mut()
        .find_map(|entry| match entry {
            Entry::Turn(turn) => Some(turn),
            _ => None,
        })
        .unwrap();
    let mut tool = turn
        .items
        .iter()
        .find(|item| matches!(item, Item::Tool(_)))
        .unwrap()
        .clone();
    if let Item::Tool(tool) = &mut tool {
        tool.call.name = "read_file".into();
        tool.result = None;
    }
    turn.items = vec![tool; 4];
    turn.items.push(Item::Assistant {
        seq: 0,
        time: turn.start,
        text: "next group".into(),
        interrupted: false,
        marks: Vec::new(),
    });
    transcript
}

#[test]
fn shells_without_success_or_origin_evidence_keep_their_row() {
    for scenario in [
        "pending",
        "failed",
        "interrupted",
        "skipped",
        "attachment",
        "missing",
        "nonzero",
        "background",
        "failed-tests",
        "poll",
        "stop",
        "list",
        "unknown",
        "invalid-action",
        "not-origin",
    ] {
        let mut t = foreground_shells(4);
        if scenario == "not-origin" {
            t.shells = Transcript::default().shells;
        }
        let Entry::Turn(turn) = &mut t.entries[0] else {
            unreachable!()
        };
        let Item::Tool(tool) = &mut turn.items[1] else {
            unreachable!()
        };
        match scenario {
            "pending" => tool.result = None,
            "poll" | "stop" | "list" | "unknown" => {
                tool.call.arguments["action"] = scenario.into();
            }
            "invalid-action" => tool.call.arguments["action"] = serde_json::Value::Null,
            "not-origin" => {}
            _ => {
                let r = tool.result.as_mut().unwrap();
                match scenario {
                    "failed" => r.failed = true,
                    "interrupted" => r.interrupted = true,
                    "skipped" => r.skipped = true,
                    "attachment" => r.attachments = Some(Box::default()),
                    "missing" => r.facts = None,
                    "nonzero" => {
                        r.facts.as_mut().unwrap().shell.as_mut().unwrap().exit_code = Some(1);
                    }
                    "background" => {
                        r.facts.as_mut().unwrap().shell.as_mut().unwrap().background = true;
                    }
                    "failed-tests" => {
                        r.facts.as_mut().unwrap().tests = Some(
                            serde_json::from_value(serde_json::json!({"totals":{"failed":1}}))
                                .unwrap(),
                        );
                    }
                    _ => unreachable!(),
                }
            }
        }
        let mut folds = Folds::default();
        folds.open.insert(0);
        assert!(
            rows(&t, &folds, &no_children(), 0).contains(&Row::Item(0, 1)),
            "{scenario}"
        );
        assert!(
            child_steps(&t, &folds, (2, 3), false).contains(&Step::Item(0, 1)),
            "child {scenario}"
        );
    }
}

#[test]
fn observed_running_shells_keep_their_row_despite_success_facts() {
    let mut events = foreground_events(4);
    let mut value = serde_json::to_value(&events[5]).unwrap();
    value["message"]["text"] =
        serde_json::json!(r#"{"id":"sh1","running":true,"exit_code":0,"output":"exact\n"}"#);
    value["message"].as_object_mut().unwrap().remove("facts");
    events[5] = serde_json::from_value(value).unwrap();
    let mut t = Transcript::from_events(&events);
    let original = foreground_shells(4);
    let Entry::Turn(original_turn) = &original.entries[0] else {
        unreachable!()
    };
    let Item::Tool(original_tool) = &original_turn.items[1] else {
        unreachable!()
    };
    let Entry::Turn(turn) = &mut t.entries[0] else {
        unreachable!()
    };
    let Item::Tool(tool) = &mut turn.items[1] else {
        unreachable!()
    };
    tool.result.as_mut().unwrap().facts = original_tool.result.as_ref().unwrap().facts.clone();
    let mut folds = Folds::default();
    folds.open.insert(0);
    assert!(rows(&t, &folds, &no_children(), 0).contains(&Row::Item(0, 1)));
}

fn foreground_with_consumed_poll(count: usize, poll: usize) -> Transcript {
    let mut events = foreground_events(count);
    let at = 2 + poll * 2;
    let mut call = serde_json::to_value(&events[at]).unwrap();
    call["message"]["tool_calls"][0]["arguments"] =
        serde_json::json!({"action":"poll", "id":"sh0"});
    events[at] = serde_json::from_value(call).unwrap();
    let mut result = serde_json::to_value(&events[at + 1]).unwrap();
    result["message"]["text"] =
        serde_json::json!(r#"{"id":"sh0","running":false,"exit_code":0,"output":""}"#);
    result["message"]["facts"]["shell"]["id"] = "sh0".into();
    events[at + 1] = serde_json::from_value(result).unwrap();
    Transcript::from_events(&events)
}

#[test]
fn consumed_polls_are_transparent_to_groups() {
    let t = foreground_with_consumed_poll(7, 3);
    let mut folds = Folds::default();
    folds.open.insert(0);
    assert!(super::super::terminal::consumed(
        &t,
        &folds,
        Key::top(0, 3),
        false
    ));
    assert!(!rows(&t, &folds, &no_children(), 0).contains(&Row::Item(0, 3)));
    assert!(!child_steps(&t, &folds, (2, 3), false).contains(&Step::Item(0, 3)));
    let originals = project_rows(&t, &folds, &no_children(), &ToolCache::default(), 0, true);
    assert!(originals.contains(&Row::Item(0, 3)));
    folds.shells.insert(Key::top(0, 0));
    assert!(rows(&t, &folds, &no_children(), 0).contains(&Row::Item(0, 3)));
}

fn failure_tool() -> ev_protocol::ToolCallItem {
    let t = Transcript::from_events(&fixture::diff_session(1, 1));
    let Item::Tool(mut tool) = t.turns().next().unwrap().items[1].clone() else {
        panic!("edit call")
    };
    tool.call.name = "shell".into();
    let result = tool.result.as_mut().unwrap();
    result.facts = None;
    result.text =
        serde_json::json!({"id": "shell", "exit_code": 7, "output": "large output".repeat(1000)})
            .to_string();
    tool
}

#[test]
fn failure_cache_waits_for_results_without_building_views_or_diffs() {
    let mut tool = failure_tool();
    let result = tool.result.take();
    let cache = ToolCache::default();
    let key = Key::top(0, 1);
    assert!(!cache.failed(key, &tool));
    assert!(cache.failures.borrow().is_empty());
    tool.result = result;
    assert!(cache.failed(key, &tool));
    assert_eq!(cache.failures.borrow().get(&key), Some(&true));
    // changing this test input proves a repeat lookup does not parse it again.
    tool.result.as_mut().unwrap().text = "{}".into();
    assert!(cache.failed(key, &tool));
    assert_eq!(cache.failures.borrow().len(), 1);
    assert!(cache.views.borrow().is_empty());
    assert!(cache.diff_lens.borrow().is_empty());
    assert!(cache.diff_inside.borrow().is_empty());
    cache.retain(|_| false);
    assert!(cache.failures.borrow().is_empty());
    assert!(!cache.failed(key, &tool));
    cache.clear();
    assert!(cache.failures.borrow().is_empty());
}

#[test]
fn shell_and_experiment_without_facts_never_parse_output() {
    for name in ["shell", "experiment"] {
        let mut t = Transcript::from_events(&fixture::diff_session(1, 1));
        let Entry::Turn(turn) = &mut t.entries[0] else {
            panic!("turn")
        };
        let mut tool = failure_tool();
        tool.call.name = name.into();
        tool.result.as_mut().unwrap().text = serde_json::json!({
            "id":"shell", "exit_code":0, "output":"large output\n".repeat(100_000)
        })
        .to_string();
        turn.items = vec![Item::Tool(tool); 8];
        let views = ToolCache::default();
        let mut folds = Folds::default();
        folds.open.insert(0);
        rows_with(&t, &folds, &no_children(), &views, 0);
        child_steps(&t, &folds, (2, 3), false);
        assert!(views.views.borrow().is_empty());
    }
}

#[test]
fn failure_cache_preserves_skipped_interrupted_and_exit_status() {
    for (skipped, interrupted, failed, code, expected) in [
        (false, false, false, 0, false),
        (false, false, false, 7, true),
        (true, false, true, 7, false),
        (true, true, false, 0, true),
        (false, false, true, 0, true),
    ] {
        let mut tool = failure_tool();
        let result = tool.result.as_mut().unwrap();
        result.skipped = skipped;
        result.interrupted = interrupted;
        result.failed = failed;
        result.text = serde_json::json!({"id":"shell","exit_code":code,"output":"out"}).to_string();
        assert_eq!(ToolCache::default().failed(Key::top(0, 1), &tool), expected);
    }
}

#[test]
fn shell_hint_cache_reuses_labels_and_follows_the_cache_lifecycle() {
    let mut tool = failure_tool();
    tool.call.arguments = serde_json::json!({"command": "set -e\ncargo test"});
    let cache = ToolCache::default();
    let key = Key::top(0, 1);
    let first = cache.shell_hint(key, &tool.call);
    assert_eq!(first, "cargo test");
    assert_eq!(cache.shell_hints.borrow().len(), 1);
    let second = cache.shell_hint(key, &tool.call);
    assert_eq!(
        first.as_str().as_ptr(),
        second.as_str().as_ptr(),
        "a cached label is cloned, not parsed again"
    );
    let other = Key::top(0, 2);
    assert_eq!(cache.shell_hint(other, &tool.call), "cargo test");
    cache.retain(|key| *key == other);
    {
        let hints = cache.shell_hints.borrow();
        assert_eq!(hints.len(), 1);
        assert!(hints.contains_key(&other));
    }
    cache.clear();
    assert!(cache.shell_hints.borrow().is_empty());
}

#[test]
fn activity_header_preview_shares_the_last_call_cache_key() {
    let t = foreground_shells(2);
    let views = ToolCache::default();
    let turn = t.turns().next().unwrap();
    let context = ActivityContext {
        transcript: &t,
        folds: &Folds::default(),
        key: Key::top(0, 0),
        originals: false,
    };
    let summary = activity_summary(turn, context, &views);
    let last = summary.calls.last().expect("two calls");
    let item = turn
        .items
        .iter()
        .position(|item| matches!(item, Item::Tool(tool) if std::ptr::eq(tool, *last)))
        .expect("the last call's item");
    // the header repeats that call: one key, so one cached preview.
    let key = summary.last.expect("a call key");
    assert_eq!(key, Key::top(0, item));
    let header = views.shell_hint(key, &last.call);
    let row = views.shell_hint(Key::top(0, item), &last.call);
    assert_eq!(header.as_str().as_ptr(), row.as_str().as_ptr());
}

#[test]
fn program_results_replace_pending_cache_and_keep_individual_rows() {
    let events: Vec<Event> = include_str!("../programs.jsonl")
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let mut transcript = Transcript::from_events(&events[..5]);
    let Item::Tool(pending) = transcript.turns().next().unwrap().items[2].clone() else {
        panic!("program");
    };
    let cache = ToolCache::default();
    let key = Key::top(0, 2);
    let before = tool_view(&cache, key, &pending, false);
    assert_eq!(before.status, tools::Status::Running);
    transcript.push(&events[5]);
    let Item::Tool(done) = &transcript.turns().next().unwrap().items[2] else {
        panic!("program")
    };
    let after = tool_view(&cache, key, done, false);
    assert!(!Rc::ptr_eq(&before, &after));
    assert_eq!(after.status, tools::Status::Done);
    assert!(matches!(&after.body, tools::Body::Program(p) if !p.inline.is_empty()));
    assert!(Rc::ptr_eq(&after, &tool_view(&cache, key, done, false)));
}

#[test]
fn mcp_inspection_is_lazy_cached_and_changes_on_result() {
    let events = fixture::mcp_session(64 * 1024, false);
    let call_at = events
        .iter()
        .position(|event| {
            event
                .message
                .as_ref()
                .is_some_and(|message| message.tool_calls.iter().any(|call| call.id == "ticket"))
        })
        .expect("MCP call");
    let mut transcript = Transcript::from_events(&events[..=call_at]);
    let Item::Tool(pending) = transcript.turns().next().unwrap().items[3].clone() else {
        panic!("MCP call after prompt, discovery and selection");
    };
    let cache = ToolCache::default();
    let key = Key::top(0, 3);
    let collapsed = tool_view(&cache, key, &pending, false);
    assert!(matches!(&collapsed.body, tools::Body::Text(text) if text.is_empty()));
    let expanded = tool_view(&cache, key, &pending, true);
    assert!(matches!(&expanded.body, tools::Body::Mcp { output, .. } if output.is_empty()));
    assert!(Rc::ptr_eq(
        &expanded,
        &tool_view(&cache, key, &pending, true)
    ));
    transcript.push(&events[call_at + 1]);
    let Item::Tool(done) = &transcript.turns().next().unwrap().items[3] else {
        panic!("MCP call");
    };
    let result = tool_view(&cache, key, done, true);
    assert!(!Rc::ptr_eq(&expanded, &result));
    assert!(matches!(&result.body, tools::Body::Mcp { output, .. }
        if !output.is_empty() && output.len() <= 32 * 1024));
    assert!(Rc::ptr_eq(&result, &tool_view(&cache, key, done, true)));
    assert!(Rc::ptr_eq(
        &collapsed,
        &tool_view(&cache, key, &pending, false)
    ));
}

#[test]
fn mcp_sections_have_independent_row_shapes_and_do_not_group() {
    let t = Transcript::from_events(&fixture::mcp_session(0, false));
    let turn = t.turns().next().unwrap();
    let mut folds = Folds::default();
    let key = Key::top(0, 3);
    let original = item_shape(turn, &folds, key);
    for section in 0..3 {
        folds.mcp_sections.insert((key, section));
        assert_ne!(item_shape(turn, &folds, key), original);
        assert!(!folds.calls.contains(&key));
        folds.mcp_sections.remove(&(key, section));
        assert_eq!(item_shape(turn, &folds, key), original);
    }
}

fn rows(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    from: usize,
) -> Vec<Row> {
    rows_with(t, folds, children, &ToolCache::default(), from)
}

fn events(name: &str) -> Vec<Event> {
    let path = format!(
        "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

/// Showing all of an approval's effect changes its row's shape, so
/// the list measures it again rather than drawing it over the next.
#[test]
fn an_unfolded_effect_measures_its_row_again() {
    let t = transcript("approval");
    let (entry, item) = t
        .entries
        .iter()
        .enumerate()
        .find_map(|(e, entry)| match entry {
            Entry::Turn(turn) => turn
                .items
                .iter()
                .position(|i| matches!(i, Item::Approval { .. }))
                .map(|i| (e, i)),
            Entry::Note(_) | Entry::Setup(_) => None,
        })
        .expect("an approval");
    let row = Row::Item(entry, item);
    let mut folds = Folds::default();
    let folded = shape(&t, &folds, &HashMap::new(), row);
    folds.full.insert(Key::top(entry, item));
    assert_ne!(shape(&t, &folds, &HashMap::new(), row), folded);
}

#[test]
fn assistant_full_disclosures_use_independent_parent_and_child_shapes() {
    let transcript = transcript("plan");
    let (entry, turn) = transcript
        .entries
        .iter()
        .enumerate()
        .find_map(|(e, entry)| match entry {
            Entry::Turn(turn) => Some((e, turn)),
            _ => None,
        })
        .unwrap();
    let item = turn
        .items
        .iter()
        .position(|item| matches!(item, Item::Assistant { .. }))
        .unwrap();
    let parent = Key::top(entry, item);
    let child = Key::child((0, 2), entry, item);
    let mut folds = Folds::default();
    let parent_shape = item_shape(turn, &folds, parent);
    let child_shape = item_shape(turn, &folds, child);
    folds.full.insert(parent);
    assert_ne!(item_shape(turn, &folds, parent), parent_shape);
    assert_eq!(item_shape(turn, &folds, child), child_shape);
    folds.full.insert(child);
    assert_ne!(item_shape(turn, &folds, child), child_shape);
}

fn transcript(name: &str) -> Transcript {
    Transcript::from_events(&events(name))
}

fn streaming_transcript() -> (Transcript, Folds, usize) {
    let mut events = events("plan");
    events.pop();
    let transcript = Transcript::from_events(&events);
    let entry = transcript.entries.len() - 1;
    let mut folds = Folds::default();
    folds.open.insert(entry);
    (transcript, folds, entry)
}

fn stream_text(blocks: usize, nested: bool, diagram_at: Option<usize>) -> String {
    use std::fmt::Write as _;

    let mut text = String::with_capacity(blocks * 80 + 32);
    for block in 0..blocks {
        if nested {
            let _ = writeln!(text, "> - section {block}");
            let _ = writeln!(text, ">   - nested {block}");
            if diagram_at == Some(block) {
                text.push_str(">     ```mermaid\n>     graph TD\n>       A --> B\n>     ```\n");
            }
            text.push_str(">\n\n");
        } else {
            let _ = writeln!(text, "plain paragraph {block}\n");
        }
    }
    text.push_str("streaming tail");
    text
}

#[test]
fn collapsed_stream_shape_follows_what_its_preview_shows() {
    let (transcript, folds, _) = streaming_transcript();
    let shape = |text: &str| {
        let streamed = Streamed {
            text: text.into(),
            gap: false,
        };
        super::stream_rows(&transcript, &folds, &streamed, &mut Growing::default())[0].1
    };
    let long = stream_text(40, false, None);
    assert_eq!(shape(&long), shape(&format!("{long} and more")));
    assert_ne!(shape("the text"), shape("the text and more"));
    assert_ne!(
        shape(&long),
        shape(&long.replacen("paragraph", "Paragraph", 1)),
        "same length, other text"
    );
    let diagram = format!("{long}\n\n```mermaid\ngraph TD\n  A --> B\n```\n\n");
    assert_ne!(
        shape(&long),
        shape(&diagram),
        "the message's diagrams scale"
    );
}

fn open_all(t: &Transcript, folds: &mut Folds) {
    folds.open.extend(
        t.entries
            .iter()
            .enumerate()
            .filter(|(_, e)| matches!(e, Entry::Turn(_)))
            .map(|(i, _)| i),
    );
}

/// The subagent call of the parent fixture, by entry and item.
fn subagent_call(t: &Transcript) -> (usize, usize) {
    t.entries
        .iter()
        .enumerate()
        .find_map(|(entry, e)| match e {
            Entry::Turn(turn) => turn
                .items
                .iter()
                .position(|i| matches!(i, Item::Tool(tool) if tool.child.is_some()))
                .map(|item| (entry, item)),
            Entry::Note(_) | Entry::Setup(_) => None,
        })
        .expect("the fixture has a subagent call")
}

fn busy_child() -> Transcript {
    let mut t = Transcript::from_events(&generic_child_events());
    let Entry::Turn(turn) = &mut t.entries[0] else {
        panic!("turn")
    };
    for _ in 0..2 {
        turn.items.insert(1, turn.items[1].clone());
    }
    t
}

// exercise ordinary grouped tools; shell commands now have dedicated terminals.
fn generic_child_events() -> Vec<ev_protocol::Event> {
    let mut events = events("child");
    for event in &mut events {
        if let Some(message) = &mut event.message {
            for call in &mut message.tool_calls {
                if call.name == "shell" {
                    call.name = "read_file".into();
                }
            }
        }
    }
    events
}

fn no_children() -> HashMap<(usize, usize), Child> {
    HashMap::new()
}

#[test]
fn a_diff_shows_its_lines_under_its_call_until_folded() {
    let t = Transcript::from_events(&fixture::diff_session(4, 3));
    let mut folds = Folds::default();
    let views = ToolCache::default();
    let shaped = |folds: &Folds| -> Vec<Row> {
        shaped_rows(&t, folds, &no_children(), &views, 0, false)
            .into_iter()
            .map(|(row, _)| row)
            .collect()
    };
    let shown = shaped(&folds);
    assert!(!shown.iter().any(|r| matches!(r, Row::Diff(_))));
    assert!(views.diff_lens.borrow().is_empty());
    assert!(views.views.borrow().is_empty());
    assert!(views.diff_inside.borrow().is_empty());
    open_all(&t, &mut folds);
    let shown = shaped(&folds);
    let lines = |rows: &[Row], item: usize| -> Vec<DiffRow> {
        rows.iter()
            .filter_map(|r| match r {
                Row::Diff(d) if d.item == item => Some(*d),
                _ => None,
            })
            .collect()
    };
    let Some(Row::Nested(entry, item)) = shown
        .iter()
        .find(|r| matches!(r, Row::Nested(_, i) if !lines(&shown, *i).is_empty()))
        .copied()
    else {
        panic!("no diff rows: {shown:?}");
    };
    let first = lines(&shown, item);
    assert_eq!(first.len(), 11);
    assert!(first.iter().all(|row| row.nested));
    assert!(first[0].edge.first && first.last().unwrap().edge.last);
    assert_eq!(first[9].line, DiffLine::Line(9));
    assert_eq!(first[10].line, DiffLine::ShowAll(3 * 24 - 10));
    // laying out keeps the line counts and builds no diff.
    let counted = views.diff_lens.borrow().len();
    assert!(counted > 0);
    shaped(&folds);
    assert_eq!(views.diff_lens.borrow().len(), counted);
    assert!(views.views.borrow().is_empty());
    folds.full.insert(Key::top(entry, item));
    assert_eq!(lines(&shaped(&folds), item).len(), 3 * 24);
    folds.calls.insert(Key::top(entry, item));
    assert_eq!(lines(&shaped(&folds), item), []);
}

fn edited_transcript(cwd: &str, path: &str) -> Transcript {
    let mut transcript = Transcript::from_events(&fixture::diff_session(1, 1));
    transcript.state.session.cwd = cwd.into();
    let Entry::Turn(turn) = &mut transcript.entries[0] else {
        panic!("fixture starts with a turn")
    };
    let Item::Tool(tool) = &mut turn.items[1] else {
        panic!("fixture has a file edit after the prompt")
    };
    tool.call.arguments["path"] = path.into();
    let facts = tool.result.as_mut().unwrap().facts.as_mut().unwrap();
    facts.edit.as_mut().unwrap().path = path.into();
    facts.diff.as_mut().unwrap().path = path.into();
    transcript
}

#[test]
fn file_edit_diff_rows_follow_workspace_containment_and_overrides() {
    for (cwd, path, open) in [
        ("/work/app", "/work/app/src/file.rs", true),
        ("/work/app", "src/file.rs", true),
        ("/work/app", "/work/app/nested/", true),
        ("/work/app/", "/work/app", true),
        ("/work/app", "/work/app/src/../file.rs", true),
        ("/work/app", "src/../file.rs", true),
        ("/work/app", "/work/app/./src/file.rs", true),
        ("/work/app", "/work/app//src/file.rs", true),
        ("/work/app", "/work/app/.hidden/file.rs", true),
        ("/work/app", "/work/./other/file.rs", false),
        ("/work/app", "/tmp/file.rs", false),
        ("/work/app", "/work/app-other/file.rs", false),
        ("/work/app", "../app/file.rs", false),
        ("/work/app", "/work/app/../app/file.rs", false),
        ("/work/app", "", false),
        ("relative", "src/file.rs", false),
    ] {
        let transcript = edited_transcript(cwd, path);
        let mut folds = Folds::default();
        open_all(&transcript, &mut folds);
        let shown = rows(&transcript, &folds, &no_children(), 0);
        assert!(shown.contains(&Row::Item(0, 1)), "header for {path:?}");
        assert_eq!(
            shown.iter().any(|row| matches!(row, Row::Diff(_))),
            open,
            "diff rows for {path:?} from {cwd:?}"
        );
    }

    // an explicit toggle overrides the default either way, and undoing it restores that.
    let key = Key::top(0, 1);
    for (path, default) in [("/tmp/file.rs", false), ("/work/app/src/file.rs", true)] {
        let transcript = edited_transcript("/work/app", path);
        let mut folds = Folds::default();
        open_all(&transcript, &mut folds);
        let shows_diff = |folds: &Folds| {
            rows(&transcript, folds, &no_children(), 0)
                .iter()
                .any(|row| matches!(row, Row::Diff(_)))
        };
        assert_eq!(shows_diff(&folds), default, "{path}");
        folds.calls.insert(key);
        assert_eq!(shows_diff(&folds), !default, "{path}");
        folds.calls.remove(&key);
        assert_eq!(shows_diff(&folds), default, "{path}");
    }
}

#[test]
fn failed_test_runs_open_to_their_failures() {
    let t = transcript("tests");
    let mut folds = Folds::default();
    open_all(&t, &mut folds);
    let kids = no_children();
    let shown = rows(&t, &folds, &kids, 0);
    let tests: Vec<TestRow> = shown
        .iter()
        .filter_map(|r| match r {
            Row::Test(row) => Some(*row),
            _ => None,
        })
        .collect();
    // the failed run stands apart from the call before it, its file
    // opens to its three cases, and the failed case to its message.
    let (entry, item) = (tests[0].entry, tests[0].item);
    assert!(shown.contains(&Row::Item(entry, item)));
    let cases: Vec<_> = tests.iter().map(|r| (r.file, r.case)).collect();
    assert_eq!(cases, [(0, None), (0, Some(0)), (0, Some(1)), (0, Some(2))]);
    let failed = tests[3];
    let shape = |folds: &Folds, row| shape(&t, folds, &kids, Row::Test(row));
    assert_eq!(shape(&folds, failed), 1);
    assert_eq!(shape(&folds, tests[1]), 0);

    // folding the file hides its cases; folding the call, its files.
    folds.tests.insert((failed.key(), 0, None));
    assert_eq!(
        rows(&t, &folds, &kids, 0)
            .iter()
            .filter(|r| matches!(r, Row::Test(_)))
            .count(),
        1
    );
    folds.calls.insert(failed.key());
    assert!(
        !rows(&t, &folds, &kids, 0)
            .iter()
            .any(|r| matches!(r, Row::Test(_)))
    );
}

#[test]
fn an_ask_call_shows_as_its_questions() {
    let t = transcript("question");
    let mut folds = Folds::default();
    open_all(&t, &mut folds);
    let shown: Vec<&Item> = rows(&t, &folds, &no_children(), 0)
        .into_iter()
        .filter_map(|row| match row {
            Row::Item(e, i) => match &t.entries[e] {
                Entry::Turn(turn) => turn.items.get(i),
                Entry::Note(_) | Entry::Setup(_) => None,
            },
            _ => None,
        })
        .collect();
    assert!(
        !shown
            .iter()
            .any(|i| matches!(i, Item::Tool(tool) if tool.call.name == ASK)),
        "an ask call with questions is hidden"
    );
    assert_eq!(
        shown
            .iter()
            .filter(|i| matches!(i, Item::Question { .. }))
            .count(),
        2
    );
}

#[test]
fn folds_hide_turns() {
    let t = busy_child();
    let kids = no_children();
    let mut folds = Folds::default();
    assert!(
        rows(&t, &folds, &kids, 0)
            .iter()
            .all(|r| matches!(r, Row::Turn(_))),
        "turns start folded"
    );
    open_all(&t, &mut folds);
    let open = rows(&t, &folds, &kids, 0);
    let entry = match open[0] {
        Row::Turn(entry) => entry,
        other => panic!("first row: {other:?}"),
    };
    assert!(open.len() > 1);

    folds.open.remove(&entry);
    let folded = rows(&t, &folds, &kids, 0);
    assert!(
        !folded
            .iter()
            .any(|r| row_entry(*r) == entry && *r != Row::Turn(entry)),
        "a folded turn shows only its header"
    );
}

#[test]
fn completed_agent_wait_receipts_do_not_keep_finished_activity_live() {
    use serde_json::json;
    let child = ev_protocol::child_id("parent", "launch");
    for observed in ["starting", "running", "unreachable"] {
        let values = vec![
            json!({"type":"session","session":{"id":"parent"}}),
            json!({"type":"turn.start","turn_start":{"id":"turn"}}),
            json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"launch","name":"subagent","arguments":{"task":"Review labels"}}]}}),
            json!({"type":"delegation","delegation":{"action":"start","call":"launch","child":child,"task":"Review labels","permissions":"ask","status":"starting"}}),
            json!({"type":"message","message":{"role":"tool","tool_call_id":"launch","text":"scheduled","facts":{"subagent":{"child":child,"status":"starting"}}}}),
            json!({"type":"delegation","delegation":{"action":"update","child":child,"status":"running"}}),
            json!({"type":"message","message":{"role":"assistant","tool_calls":[{"id":"wait","name":"subagent","arguments":{"session":child}}]}}),
            json!({"type":"message","message":{"role":"tool","tool_call_id":"wait","text":"results arrive automatically","facts":{"subagent":{"child":child,"status":observed}}}}),
            json!({"type":"delegation","delegation":{"action":"update","child":child,"status":"done","text":"Review complete"}}),
            json!({"type":"turn.end","turn_end":{"id":"turn","status":"done"}}),
        ];
        let events: Vec<Event> = values
            .into_iter()
            .enumerate()
            .map(|(i, mut value)| {
                value["seq"] = json!(i + 1);
                value["time"] = json!("2026-10-18T12:00:00Z");
                serde_json::from_value(value).unwrap()
            })
            .collect();
        let transcript = Transcript::from_events(&events);
        assert_eq!(transcript.state.delegations.len(), 1);
        assert!(transcript.state.delegations[0].terminal());
        let turn = transcript.turns().next().unwrap();
        let context = ActivityContext {
            transcript: &transcript,
            folds: &Folds::default(),
            key: Key::top(0, 0),
            originals: false,
        };
        let summary = activity_summary(turn, context, &ToolCache::default());
        assert_eq!(summary.calls.len(), 2, "keep the wait receipt visible");
        assert!(
            !summary.live,
            "historical {observed} receipt is not live child state"
        );
    }
}

#[test]
fn an_open_subagent_call_shows_its_child_under_it() {
    let t = transcript("subagent");
    let call = subagent_call(&t);
    let mut folds = Folds::default();
    open_all(&t, &mut folds);
    let mut kids = no_children();
    let mut child = Child::new("xps".into(), "5d78c9487205".into());
    child.transcript = busy_child();
    kids.insert(call, child);

    let folded = rows(&t, &folds, &kids, 0);
    assert!(
        !folded.iter().any(|r| matches!(r, Row::Child(..))),
        "a folded call hides its child"
    );

    folds.calls.insert(Key::top(call.0, call.1));
    let open = rows(&t, &folds, &kids, 0);
    let at = open
        .iter()
        .position(|r| *r == Row::Item(call.0, call.1))
        .unwrap();
    let steps: Vec<Step> = open[at + 1..]
        .iter()
        .map_while(|r| match r {
            Row::Child(c, s) if *c == call => Some(*s),
            _ => None,
        })
        .collect();
    let child = &kids[&call].transcript;
    let Some(Entry::Turn(turn)) = child.entries.first() else {
        panic!("the child fixture starts with a turn")
    };
    let (start, end) = activity_ranges(turn).next().unwrap();
    assert_eq!(
        steps,
        (start..=end).map(|i| Step::Item(0, i)).collect::<Vec<_>>(),
        "the child's calls show, its answer follows, its task does not show"
    );
    assert_eq!(
        open.len(),
        folded.len() + steps.len(),
        "the child's rows are the only new rows"
    );
}

#[test]
fn a_growing_child_changes_its_rows() {
    let t = transcript("subagent");
    let call = subagent_call(&t);
    let mut folds = Folds::default();
    open_all(&t, &mut folds);
    folds.calls.insert(Key::top(call.0, call.1));
    let mut kids = no_children();
    kids.insert(call, Child::new("xps".into(), "5d78c9487205".into()));
    let empty = rows(&t, &folds, &kids, 0);
    assert!(
        empty.contains(&Row::Child(call, Step::Empty)),
        "a child with no steps says what it does"
    );

    // the child's calls arrive one at a time; each adds a row.
    let mut child_transcript = busy_child();
    let Entry::Turn(turn) = &mut child_transcript.entries[0] else {
        panic!("turn")
    };
    turn.items.pop();
    kids.get_mut(&call).unwrap().transcript = child_transcript.clone();
    let before = rows(&t, &folds, &kids, 0);
    assert!(before.contains(&Row::Child(call, Step::Item(0, 1))));
    let Entry::Turn(turn) = &mut child_transcript.entries[0] else {
        panic!("turn")
    };
    turn.items.push(turn.items[1].clone());
    let added = Row::Child(call, Step::Item(0, turn.items.len() - 1));
    kids.get_mut(&call).unwrap().transcript = child_transcript;
    assert!(!before.contains(&added));
    assert!(rows(&t, &folds, &kids, 0).contains(&added));
}

#[test]
fn only_open_or_live_running_children_are_followed() {
    let all = events("subagent");
    // stop before the subagent's result: the call runs.
    let result = all
        .iter()
        .rposition(|e| e.message.as_ref().is_some_and(|m| m.role == "tool"))
        .unwrap();
    let running = Transcript::from_events(&all[..result]);
    let folds = Folds::default();
    assert!(
        wanted_children(&running, &folds, false, false, false).is_empty(),
        "a replay does not load every child it passes"
    );
    assert_eq!(
        wanted_children(&running, &folds, true, false, false).len(),
        1
    );

    let done = transcript("subagent");
    assert!(
        wanted_children(&done, &folds, true, false, false).is_empty(),
        "a finished child shows only when opened"
    );
    assert_eq!(
        wanted_children(&done, &folds, false, true, false).len(),
        1,
        "the open timeline follows every child"
    );
    let mut folds = Folds::default();
    let call = subagent_call(&done);
    folds.calls.insert(Key::top(call.0, call.1));
    let wanted = wanted_children(&done, &folds, false, false, false);
    assert_eq!(wanted.len(), 1);
    assert_eq!(wanted[0].1.machine, "xps");
}

#[test]
fn a_turn_shows_its_plan_once_where_it_began() {
    let t = transcript("plan");
    let kids = no_children();
    let mut folds = Folds::default();
    open_all(&t, &mut folds);
    let e = t
        .entries
        .iter()
        .position(|e| matches!(e, Entry::Turn(_)))
        .unwrap();
    // items: prompt, plan, write, failed plan, plan, shell, plan, answer.
    assert_eq!(
        rows(&t, &folds, &kids, 0),
        [
            Row::Turn(e),
            Row::Item(e, 0),
            Row::Plan(e, 1),
            Row::Item(e, 2),
            Row::Item(e, 5),
            Row::Item(e, 7),
            Row::TurnEnd(e)
        ],
        "later plan calls stay hidden; shell commands keep their own surface"
    );
}

#[test]
fn folding_a_plan_changes_its_shape() {
    let t = transcript("plan");
    let turn = t.turns().next().unwrap();
    let key = Key::top(0, 1);
    let mut folds = Folds::default();
    let closed = plan_shape(turn, &folds, key);
    folds.plans.insert(key);
    assert_ne!(closed, plan_shape(turn, &folds, key));
}

#[test]
fn streamed_text_shows_at_the_end_of_the_open_running_turn() {
    let mut events = events("plan");
    let ended = transcript("plan");
    events.pop();
    let running = Transcript::from_events(&events);
    let streamed = Streamed {
        text: "## So far".into(),
        gap: false,
    };
    let mut folds = Folds::default();
    open_all(&ended, &mut folds);
    let e = running.entries.len() - 1;
    assert_eq!(stream_entry(&running, &folds, &streamed), Some(e));
    assert_eq!(
        stream_entry(&ended, &folds, &streamed),
        None,
        "the turn ended"
    );
    assert_eq!(stream_entry(&running, &folds, &Streamed::default()), None);
    folds.open.clear();
    assert_eq!(stream_entry(&running, &folds, &streamed), None, "folded");
}

#[test]
fn whitespace_stream_reserves_no_rows_and_preserves_chunks() {
    let mut events = events("plan");
    events.pop();
    let running = Transcript::from_events(&events);
    let mut folds = Folds::default();
    open_all(&running, &mut folds);
    let mut growing = Growing::default();
    let mut streamed = Streamed {
        text: " \n\t".into(),
        gap: false,
    };
    assert_eq!(stream_entry(&running, &folds, &streamed), None);
    assert_eq!(
        stream_rows(&running, &folds, &streamed, &mut growing),
        [] as [(Row, u64); 0]
    );
    streamed.text.push_str("hello ");
    assert_ne!(
        stream_rows(&running, &folds, &streamed, &mut growing),
        [] as [(Row, u64); 0]
    );
}

#[test]
fn expanded_streamed_text_shows_a_row_per_final_block() {
    let mut events = events("plan");
    events.pop();
    let running = Transcript::from_events(&events);
    let mut folds = Folds::default();
    open_all(&running, &mut folds);
    let e = running.entries.len() - 1;
    let mut growing = Growing::default();
    let mut streamed = Streamed {
        text: "## So far".into(),
        gap: false,
    };
    let rows = stream_rows(&running, &folds, &streamed, &mut growing);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].0, Row::Stream(e, usize::MAX));
    let key = stream_key(&running).unwrap();
    streamed.text.push_str("\n\nOne.\n\nTwo.\n\nThree");
    let collapsed = stream_rows(&running, &folds, &streamed, &mut growing);
    assert_eq!(
        collapsed.len(),
        1,
        "the whole response shares one collapsed viewport"
    );
    folds.full.insert(key);
    streamed.text.push_str("\n\nOne.\n\nTwo.\n\nThree");
    let rows = stream_rows(&running, &folds, &streamed, &mut growing);
    let parts: Vec<Row> = rows.iter().map(|(row, _)| *row).collect();
    assert_eq!(parts.len(), growing.parts()[0].len() + 1);
    assert!(parts.len() > 1, "final blocks get rows of their own");
    assert_eq!(
        rows.last(),
        Some(&(Row::Stream(e, parts.len() - 1), streamed.text.len() as u64))
    );
    assert!(
        rows[..rows.len() - 1].iter().all(|(_, shape)| *shape == 0),
        "final blocks never change"
    );
}

/// A streamed diagram shown as source re-measures only its own row, keyed
/// as the message will land, so the choice survives the message.
#[test]
fn a_streamed_diagram_shown_as_source_changes_its_row() {
    for text in [
        "Look:\n\n```mermaid\nflowchart LR\n  A --> B\n```\n\nMore.\n\nAnd more".to_owned(),
        stream_text(12, true, Some(6)),
    ] {
        let (running, mut folds, entry) = streaming_transcript();
        let key = stream_key(&running).expect("a running turn");
        folds.full.insert(key);
        let streamed = Streamed { text, gap: false };
        let [hash] = markdown::diagram_hashes(&markdown::parse(&streamed.text))[..] else {
            panic!("the fixture has one diagram");
        };
        let rows = |folds: &Folds| stream_rows(&running, folds, &streamed, &mut Growing::default());
        let before = rows(&folds);
        folds.sources.insert((Key::top(entry, usize::MAX), hash));
        assert_eq!(rows(&folds), before, "another key's choice has no effect");
        folds.sources.clear();
        folds.sources.insert((key, hash));
        let after = rows(&folds);
        let changed: Vec<_> = before
            .iter()
            .zip(&after)
            .filter(|(a, b)| a != b)
            .map(|(_, b)| b.1)
            .collect();
        assert_eq!(changed, [hash], "only the diagram's row changes");
    }
}

mod setup_tests {
    use super::*;

    struct SetupDisclosure {
        view: ev_gui::Entity<crate::session::SessionView>,
        setup: ev_protocol::Setup,
    }

    impl ev_gui::Render for SetupDisclosure {
        fn render(
            &mut self,
            _: &mut ev_gui::Window,
            cx: &mut ev_gui::Context<Self>,
        ) -> impl ev_gui::IntoElement {
            crate::cards::setup(
                0,
                0,
                &self.setup,
                self.view.read(cx).folds.setup.contains(&0),
                &self.view,
            )
        }
    }
    #[test]
    fn setup_toggle_remeasures_the_view() {
        use ev_gui::AppContext as _;
        let mut cx = ev_gui::TestAppContext::single();
        let view = cx.new(|cx| {
            let mut view = crate::session::closed_view("test", "test", cx);
            let session = serde_json::from_value(serde_json::json!({
                "seq":1,"time":"2026-10-18T12:00:00Z","type":"session",
                "session":{"id":"test","cwd":"/work","workspace":{"repository":"repo","base_ref":"main","alias":"origin","endpoint":"local","endpoint_hash":"hash","request_hash":"hash","id":"test","path":"/work","branch":"ev/task/test"}}
            })).unwrap();
            view.transcript.push(&session);
            view.relayout(false);
            view
        });
        view.update(&mut cx, |v, cx| {
            assert_eq!(v.rows.len(), 1);
            v.toggle_setup(0, cx);
            assert_eq!(v.rows.len(), 2);
            assert_eq!(v.rows[1].0, Row::SetupDetails(0));
            v.transcript.unreadable(2, "broken event".into());
            v.transcript.unreadable(3, "another broken event".into());
            v.relayout(false);
            for (seq, kind, payload) in [
                (4, "workspace_base", serde_json::json!({"commit":"def","recipe_key":"recipe"})),
                (5, "workspace_error", serde_json::json!({"phase":"volume","message":"disk full"})),
                (6, "workspace_ready", serde_json::json!({"id":"test","path":"/work","branch":"ev/task/test","commit":"def"})),
            ] {
                let before = v.rows[1].1;
                let mut event = serde_json::json!({"seq":seq,"time":"2026-10-18T12:00:04Z","type":kind});
                event[kind] = payload;
                let event = serde_json::from_value(event).unwrap();
                v.apply(vec![crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(event)))], cx);
                assert_ne!(before, v.rows[1].1, "{kind} must refresh expanded setup past unreadable entries");
            }
            v.toggle_setup(0, cx);
            assert_eq!(v.rows.len(), 3);
        });
        let setup = view.update(&mut cx, |v, _| {
            v.transcript
                .entries
                .iter()
                .find_map(|entry| {
                    if let Entry::Setup(setup) = entry {
                        Some(setup.as_ref().clone())
                    } else {
                        None
                    }
                })
                .unwrap()
        });
        let (_, visual) = cx.add_window_view(|_, _| SetupDisclosure {
            view: view.clone(),
            setup,
        });
        visual.update(|window, cx| {
            window.draw(cx).clear();
            window.focus_next();
        });
        crate::cards::press(visual, "enter");
        view.update(visual, |v, _| assert!(v.folds.setup.contains(&0)));
        crate::cards::press(visual, "space");
        view.update(visual, |v, _| assert!(!v.folds.setup.contains(&0)));
    }
}
