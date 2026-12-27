//! Rows from real journals: the fixtures of `ev-protocol`, folded the way
//! a follow folds them.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use ev_live::row::{NoteKind, Role, TurnState};
use ev_live::{Fold, Folder, Row, RowBody, SessionSnap, Signal, ToolState, Tree};
use ev_protocol::Event;
use serde_json::json;

fn fixtures_dir() -> String {
    format!(
        "{}/../ev-protocol/tests/fixtures",
        env!("CARGO_MANIFEST_DIR")
    )
}

fn load(name: &str) -> Vec<Event> {
    let path = format!("{}/{name}.jsonl", fixtures_dir());
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{path}: {e}"))
        .lines()
        .map(|line| serde_json::from_str(line).expect("a fixture line is an event"))
        .collect()
}

fn fixture_names() -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(fixtures_dir())
        .expect("fixtures")
        .filter_map(|entry| {
            let name = entry.ok()?.file_name().into_string().ok()?;
            name.strip_suffix(".jsonl").map(str::to_owned)
        })
        .collect();
    names.sort();
    assert!(names.len() >= 15, "found the fixtures: {names:?}");
    names
}

fn event(value: serde_json::Value) -> Signal {
    Signal::Event(Box::new(serde_json::from_value(value).expect("an event")))
}

fn signals(events: &[Event]) -> Vec<Signal> {
    events
        .iter()
        .map(|e| Signal::Event(Box::new(e.clone())))
        .collect()
}

fn fold_at_once(events: &[Event]) -> SessionSnap {
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(events));
    folder.snapshot(Duration::ZERO)
}

/// One letter per row: G setup, T turn, U user text, A answer text, k
/// thinking text, K thinking head, X tool, R group, o output, d diff, P
/// approval, Q question, L plan, e tests, f test file, c test case, C
/// child, N note, E turn end.
fn shape(rows: &Tree<Row>) -> String {
    rows.iter()
        .map(|row| match &*row.body {
            RowBody::Setup(_) => 'G',
            RowBody::Turn(_) => 'T',
            RowBody::Text(b) => match b.role {
                Role::User => 'U',
                Role::Answer => 'A',
                Role::Thinking => 'k',
                Role::Note | Role::Said | Role::Voice => 'N',
            },
            RowBody::Thinking(_) => 'K',
            RowBody::Tool(_) => 'X',
            RowBody::Group(_) => 'R',
            RowBody::Output(_) => 'o',
            RowBody::Diff(_) => 'd',
            RowBody::Approval(_) => 'P',
            RowBody::Question(_) => 'Q',
            RowBody::AsyncQuestion(_) => 'q',
            RowBody::Plan(_) => 'L',
            RowBody::Tests(_) => 'e',
            RowBody::TestFile(_) => 'f',
            RowBody::TestCase(_) => 'c',
            RowBody::Child(_) => 'C',
            RowBody::Attachments(_) => 'F',
            RowBody::Originals(_) => 'g',
            RowBody::Note(_) => 'N',
            RowBody::TurnEnd(_) => 'E',
        })
        .collect()
}

fn row(snap: &SessionSnap, at: usize) -> &Row {
    snap.rows.get(at).expect("row")
}

/// The text of the output rows that follow row `at`, which is a tool.
fn output_of(snap: &SessionSnap, at: usize) -> String {
    let depth = row(snap, at).depth;
    snap.rows
        .range(at + 1..snap.rows.len())
        .take_while(|r| r.depth > depth)
        .filter_map(|r| match &*r.body {
            RowBody::Output(chunk) => Some(chunk.text().to_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn a_multi_turn_journal_becomes_its_rows() {
    let snap = fold_at_once(&load("multiturn"));
    let turns: Vec<u32> = snap
        .rows
        .iter()
        .filter_map(|r| match &*r.body {
            RowBody::Turn(head) => Some(head.number),
            _ => None,
        })
        .collect();
    assert_eq!(turns, [1, 2, 3]);
    assert_eq!(snap.seq, 40);
    assert_eq!(snap.events, 40);
    assert!(!snap.running, "every turn ended");
    assert!(snap.title.starts_with("Run the tests in this module"));
    // a turn is depth 0 and everything of it is deeper.
    let mut in_turn = false;
    for r in &snap.rows {
        match &*r.body {
            RowBody::Turn(_) => {
                assert_eq!(r.depth, 0);
                in_turn = true;
            }
            RowBody::Note(_) => {
                assert_eq!(r.depth, 0, "a note after the turns");
                in_turn = false;
            }
            _ => assert!(!in_turn || r.depth >= 1),
        }
    }
    let RowBody::Turn(first) = &*row(&snap, 0).body else {
        panic!("turn");
    };
    assert_eq!(first.state, TurnState::Done);
    assert!(first.prompt.starts_with("Run the tests"));
    let end = snap
        .rows
        .iter()
        .find_map(|r| match &*r.body {
            RowBody::TurnEnd(end) => Some(end),
            _ => None,
        })
        .expect("a turn end");
    assert_eq!(end.state, TurnState::Done);
    assert!(end.label.starts_with("Worked for "), "{}", end.label);
}

#[test]
fn a_tool_call_carries_its_result() {
    let snap = fold_at_once(&load("shell"));
    let at = snap
        .rows
        .iter()
        .position(|r| matches!(&*r.body, RowBody::Tool(_)))
        .expect("a tool");
    let RowBody::Tool(tool) = &*row(&snap, at).body else {
        panic!("tool");
    };
    assert_eq!(&*tool.name, "shell");
    assert_eq!(&*tool.hint, "pwd; command -v luna || true; ls -a");
    assert_eq!(tool.state, ToolState::Done);
    assert_eq!(tool.verb, "Ran");
    assert!(output_of(&snap, at).contains(".golangci.yml"));
    // the process's surface: the exact command, then the kept output,
    // whose first 12 lines are the preview and the rest follow as `more`.
    assert_eq!(tool.process, Some(ev_live::row::ProcessStatus::Completed));
    let chunks: Vec<_> = snap
        .rows
        .range(at + 1..snap.rows.len())
        .filter_map(|r| match &*r.body {
            RowBody::Output(chunk) => Some(chunk.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(chunks[0].kind, ev_live::row::OutputKind::Command);
    assert_eq!(chunks[0].text(), "pwd; command -v luna || true; ls -a");
    let (preview, more) = (&chunks[1], &chunks[2]);
    assert_eq!(preview.kind, ev_live::row::OutputKind::Terminal);
    assert_eq!(
        (preview.first_line, preview.lines, preview.preview),
        (1, 12, true)
    );
    assert!(preview.remaining > 0, "bytes the preview leaves out");
    assert_eq!((more.first_line, more.more), (13, true));
}

#[test]
fn a_subagent_tool_row_keeps_approval_history_separate() {
    let snap = fold_at_once(&load("approval"));
    let at = snap
        .rows
        .iter()
        .position(|r| matches!(&*r.body, RowBody::Tool(_)))
        .expect("subagent call");
    let RowBody::Tool(tool) = &*row(&snap, at).body else {
        panic!("tool");
    };
    assert_eq!((&*tool.name, tool.state), ("subagent", ToolState::Done));
    assert!(
        snap.rows
            .iter()
            .any(|row| matches!(&*row.body, RowBody::Approval(a)
        if a.decision == ev_live::row::Decision::Approved && &*a.tool == "subagent"))
    );
    assert!(output_of(&snap, at).contains("c3a1ab727d78"));
    let RowBody::Child(child) = &*row(&snap, at + 1).body else {
        panic!("a child row under the call");
    };
    assert!(child.key.starts_with("c3a1ab727d78"));
    assert_eq!((&*child.machine, &*child.status), ("xps", "done"));

    let snap = fold_at_once(&load("subagent"));
    let hint = snap
        .rows
        .iter()
        .find_map(|r| match &*r.body {
            RowBody::Tool(t) if &*t.name == "subagent" => Some(t.hint.clone()),
            _ => None,
        })
        .expect("subagent call");
    assert!(hint.contains("xps"), "{hint}");
}

#[test]
fn ids_are_unique_in_every_fixture() {
    for name in fixture_names() {
        let snap = fold_at_once(&load(&name));
        let ids: HashSet<_> = snap.rows.iter().map(|r| r.id).collect();
        assert_eq!(ids.len(), snap.rows.len(), "{name}: duplicate row id");
        assert!(!snap.rows.is_empty(), "{name}: no rows");
    }
}

fn same_content(a: &SessionSnap, b: &SessionSnap, name: &str) {
    assert_eq!(a.rows.len(), b.rows.len(), "{name}: row count");
    for (at, (x, y)) in a.rows.iter().zip(b.rows.iter()).enumerate() {
        // revs differ where a row was built in steps: that is their use.
        assert_eq!(
            (x.id, x.depth, x.fold),
            (y.id, y.depth, y.fold),
            "{name}: row {at}"
        );
        assert_eq!(x.body, y.body, "{name}: row {at} body");
    }
    assert_eq!(
        (a.seq, a.events, a.running),
        (b.seq, b.events, b.running),
        "{name}"
    );
    assert_eq!(a.title, b.title, "{name}");
}

#[test]
fn one_batch_and_event_by_event_give_equal_rows() {
    for name in fixture_names() {
        let events = load(&name);
        let whole = fold_at_once(&events);
        let mut folder = Folder::new(Arc::from("s"));
        let mut last = folder.snapshot(Duration::ZERO);
        for e in &events {
            folder.apply(signals(std::slice::from_ref(e)));
            last = folder.snapshot(Duration::ZERO);
        }
        same_content(&whole, &last, &name);
        // and in uneven batches.
        let mut folder = Folder::new(Arc::from("s"));
        for chunk in events.chunks(3) {
            folder.apply(signals(chunk));
            last = folder.snapshot(Duration::ZERO);
        }
        same_content(&whole, &last, &name);
    }
}

/// Fixtures whose later reports update the surface of a process an earlier
/// turn started, so that rows before the open turn change by design.
const MERGING: &[&str] = &["continuous-shell", "timeline-study"];

#[test]
fn consecutive_snapshots_differ_only_in_the_open_turn() {
    for name in fixture_names() {
        let merging = MERGING.contains(&name.as_str());
        let mut folder = Folder::new(Arc::from("s"));
        let mut previous = folder.snapshot(Duration::ZERO);
        for e in load(&name) {
            folder.apply(vec![Signal::Event(Box::new(e))]);
            let next = folder.snapshot(Duration::ZERO);
            // rows from the last turn start of the previous snapshot may
            // change; nothing before it may.
            let open_from = (0..previous.rows.len())
                .rev()
                .find(|&at| matches!(&*row(&previous, at).body, RowBody::Turn(_)))
                .unwrap_or(0);
            let mut regions = Vec::new();
            next.rows
                .diff(&previous.rows, Row::same, |c| regions.push(c));
            for region in &regions {
                if merging {
                    // only the surface of a process may change before the
                    // open turn: its line, its output, and the head of its
                    // group; rows after it move.
                    let end = region.old.end.min(open_from);
                    for at in region.old.start..end {
                        assert!(
                            matches!(
                                &*row(&previous, at).body,
                                RowBody::Tool(_)
                                    | RowBody::Output(_)
                                    | RowBody::Group(_)
                                    | RowBody::Originals(_)
                                    | RowBody::Tests(_)
                                    | RowBody::TestFile(_)
                                    | RowBody::TestCase(_)
                            ),
                            "{name}: row {at} before the open turn is not a process surface"
                        );
                    }
                    continue;
                }
                assert!(
                    region.old.start >= open_from,
                    "{name}: change {region:?} reaches before the open turn at {open_from}"
                );
            }
            if !merging {
                for at in 0..open_from {
                    assert!(
                        row(&previous, at).same(row(&next, at)),
                        "{name}: row {at} was rebuilt"
                    );
                }
            }
            previous = next;
        }
    }
}

/// The first four events of a journal: session, input, turn start, prompt.
fn opening() -> Vec<Event> {
    load("multiturn")[..4].to_vec()
}

fn text_frame(offset: usize, delta: &str) -> Signal {
    event(
        json!({"seq": 0, "time": "2026-10-18T22:21:56.587848+02:00", "type": "text",
        "text": {"turn": "t", "offset": offset, "delta": delta}}),
    )
}

fn assistant(seq: u64, text: &str) -> Signal {
    event(
        json!({"seq": seq, "time": "2026-10-18T22:21:57.000000+02:00", "type": "message",
        "message": {"role": "assistant", "text": text}}),
    )
}

#[test]
fn the_stream_tail_grows_and_the_recorded_message_takes_its_id() {
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&opening()));
    let base = folder.snapshot(Duration::ZERO);
    assert_eq!(shape(&base.rows), "TUK");

    folder.apply(vec![text_frame(0, "Hello")]);
    let first = folder.snapshot(Duration::ZERO);
    assert_eq!(shape(&first.rows), "TUA");
    let tail = row(&first, 2).clone();
    folder.apply(vec![text_frame(5, ", world")]);
    let grown = folder.snapshot(Duration::ZERO);
    let RowBody::Text(block) = &*row(&grown, 2).body else {
        panic!("stream tail");
    };
    assert_eq!(&*block.text, "Hello, world");
    assert!(block.live, "streamed text is live");
    assert_eq!(
        row(&grown, 2).id,
        tail.id,
        "the tail keeps its id as it grows"
    );
    assert_eq!(
        row(&grown, 2).rev,
        tail.rev + 1,
        "growth raises the revision"
    );
    assert!(
        row(&grown, 1).same(row(&first, 1)),
        "earlier rows are untouched"
    );

    // an idle snapshot rebuilds nothing.
    let again = folder.snapshot(Duration::ZERO);
    assert!(row(&again, 2).same(row(&grown, 2)));

    folder.apply(vec![assistant(5, "Hello, world!")]);
    let done = folder.snapshot(Duration::ZERO);
    assert_eq!(shape(&done.rows), "TUA", "the stream is gone");
    let message = row(&done, 2);
    assert_eq!(
        message.id, tail.id,
        "the recorded message replaces the tail"
    );
    assert!(message.rev > row(&grown, 2).rev);
    let RowBody::Text(block) = &*message.body else {
        panic!("answer");
    };
    assert_eq!((&*block.text, block.live), ("Hello, world!", false));

    let mut regions = Vec::new();
    done.rows.diff(&grown.rows, Row::same, |c| regions.push(c));
    assert_eq!(regions.len(), 1);
    assert_eq!(regions[0].new, 2..3);
}

#[test]
fn a_tool_result_raises_only_its_own_rows() {
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&opening()));
    folder.apply(vec![event(
        json!({"seq": 5, "time": "2026-10-18T22:21:57.000000+02:00",
        "type": "message", "message": {"role": "assistant", "tool_calls": [
            {"id": "c1", "name": "shell", "arguments": {"command": "ls"}}]}}),
    )]);
    let running = folder.snapshot(Duration::ZERO);
    // a command that runs is a process with no report yet: its surface
    // shows the command.
    assert_eq!(shape(&running.rows), "TUXo");
    let RowBody::Tool(tool) = &*row(&running, 2).body else {
        panic!("tool");
    };
    assert_eq!(tool.state, ToolState::Running);
    assert_eq!(tool.verb, "Starting");
    assert_eq!(tool.process, Some(ev_live::row::ProcessStatus::Awaiting));
    assert_eq!(row(&running, 2).fold, ev_live::Fold::Closed);

    folder.apply(vec![event(
        json!({"seq": 6, "time": "2026-10-18T22:21:58.000000+02:00",
        "type": "message", "message": {"role": "tool", "tool_call_id": "c1",
            "text": "{\"id\":\"sh1\",\"running\":false,\"exit_code\":0,\"output\":\"a\\nb\"}"}}),
    )]);
    let done = folder.snapshot(Duration::ZERO);
    // the command and the kept output.
    assert_eq!(shape(&done.rows), "TUXoo");
    let (before, after) = (row(&running, 2), row(&done, 2));
    assert_eq!(before.id, after.id, "a result does not change the id");
    assert!(after.rev > before.rev);
    assert_eq!(after.fold, ev_live::Fold::Closed, "it has a result to show");
    let RowBody::Tool(now) = &*after.body else {
        panic!("tool");
    };
    assert_eq!((&*now.name, now.state), ("shell", ToolState::Done));
    assert_eq!(output_of(&done, 2), "ls\na\nb");
    assert!(row(&running, 1).same(row(&done, 1)));
    assert!(
        Arc::ptr_eq(&now.name, &tool.name) && Arc::ptr_eq(&now.hint, &tool.hint),
        "the name and the hint are not allocated again"
    );
}

#[test]
fn unchanged_rows_keep_their_text_allocation() {
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&load("multiturn")[..14]));
    let first = folder.snapshot(Duration::ZERO);
    folder.apply(signals(&load("multiturn")[14..16]));
    let second = folder.snapshot(Duration::ZERO);
    // the events added rows to the open turn: only its last rows and
    // the head of its group may have changed.
    let mut changed = 0;
    second.rows.diff(&first.rows, Row::same, |c| {
        changed += c.old.len().max(c.new.len());
    });
    assert!(changed <= 4, "{changed} rows changed");
    assert!(row(&first, 1).same(row(&second, 1)), "the prompt is kept");
}

#[test]
fn a_reset_starts_the_rows_over_once_the_replay_shows() {
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&load("multiturn")));
    let before = folder.snapshot(Duration::ZERO);
    assert!(before.rows.len() > 20);
    folder.apply(vec![Signal::Reset]);
    // no empty feed between the reset and the replay.
    let held = folder.snapshot(Duration::ZERO);
    assert_eq!(held.rows.len(), before.rows.len());
    assert_eq!(held.status, ev_live::Status::Replaying);
    folder.apply(signals(&load("shell")));
    let replayed = folder.snapshot(Duration::ZERO);
    assert_eq!(shape(&replayed.rows), "TUXoooAXooAAE");
    assert_eq!((replayed.seq, replayed.events), (10, 10));
}

fn local(name: &str) -> Vec<Event> {
    let path = format!("{}/tests/fixtures/{name}.jsonl", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("{path}: {e}"))
        .lines()
        .map(|line| serde_json::from_str(line).expect("a fixture line is an event"))
        .collect()
}

/// A user message's images follow its text, and a tool result's images
/// sit open under the call; neither loads bytes.
#[test]
fn attachments_follow_the_text_and_open_under_a_result() {
    let snap = fold_at_once(&local("attachments"));
    assert_eq!(shape(&snap.rows), "TUFXoFFAE");
    let rows: Vec<&Row> = snap.rows.iter().collect();
    let RowBody::Attachments(user) = &*rows[2].body else {
        panic!("attachments")
    };
    assert_eq!(rows[2].depth, 1, "beside the message's text");
    assert_eq!(user.items.len(), 2);
    let first = &user.items[0];
    assert_eq!(
        (
            &*first.name,
            &*first.mime,
            first.size,
            first.width,
            first.height
        ),
        ("Screenshot 1", "image/png", 20480, 640, 480)
    );
    assert_eq!(first.blob.len(), 64, "the blob reference to load");
    assert_eq!(rows[3].fold, ev_live::Fold::Open, "a screenshot shows");
    assert_eq!(rows[5].depth, 2, "under the tool's details");
    // a message with images and no text is only its images.
    assert!(matches!(&*rows[6].body, RowBody::Attachments(a) if a.items.len() == 1));
}

/// The targets of the links of the answer in `events`, in order.
fn link_targets(
    events: &[Event],
) -> (
    Vec<Option<ev_live::row::LinkTarget>>,
    Option<ev_live::RowId>,
) {
    let snap = fold_at_once(events);
    let tool = snap
        .rows
        .iter()
        .find(|r| matches!(&*r.body, RowBody::Tool(_)))
        .map(|r| r.id);
    let targets = snap
        .rows
        .iter()
        .filter_map(|r| match &*r.body {
            RowBody::Text(b) if b.role == Role::Answer => Some(b),
            _ => None,
        })
        .flat_map(|b| b.spans.iter())
        .filter(|s| s.link.is_some())
        .map(|s| s.target.as_deref().cloned())
        .collect();
    (targets, tool)
}

/// Marks give link spans a file target with its line, a session target and
/// a shell target that names the row of the cited call; an invalid mark
/// and a ref to a call the session does not hold leave nothing to open.
#[test]
fn marks_resolve_links_to_files_sessions_and_rows() {
    use ev_live::row::LinkTarget;
    let events = local("refs");
    let (targets, tool) = link_targets(&events);
    assert_eq!(
        targets,
        [
            Some(LinkTarget::Shell {
                id: "sh1".into(),
                row: tool,
            }),
            Some(LinkTarget::File {
                path: "x.go".into(),
                line: 2,
                end_line: 0
            }),
            None,
            Some(LinkTarget::Session {
                id: "abc123".into()
            }),
        ]
    );
    assert!(tool.is_some());

    // the same answer with a ref to a call the session lacks.
    let missing: Vec<Event> = events
        .iter()
        .map(|e| {
            let mut value = serde_json::to_value(e).expect("event");
            if let Some(calls) = value.pointer_mut("/message/marks/0/calls") {
                *calls = json!(["nope"]);
            }
            serde_json::from_value(value).expect("event")
        })
        .collect();
    let (targets, _) = link_targets(&missing);
    assert_eq!(
        targets[0],
        Some(LinkTarget::Shell {
            id: "sh1".into(),
            row: None
        })
    );

    // a journal with no marks has no targets.
    let plain: Vec<Event> = events
        .iter()
        .map(|e| {
            let mut value = serde_json::to_value(e).expect("event");
            if let Some(message) = value.get_mut("message").and_then(|m| m.as_object_mut()) {
                message.remove("marks");
            }
            serde_json::from_value(value).expect("event")
        })
        .collect();
    assert!(link_targets(&plain).0.iter().all(Option::is_none));
}

/// "When you open a session, the viewer opens every turn once. Later it
/// opens only each new turn as it starts." The model carries the default
/// the application applies the first time it sees a turn's id: every turn
/// row is open, and an older turn's row does not change when a turn
/// starts.
#[test]
fn every_turn_row_opens_once_and_a_new_turn_opens_as_it_starts() {
    let events = load("multiturn");
    let snap = fold_at_once(&events);
    let turns = snap
        .rows
        .iter()
        .filter(|r| matches!(&*r.body, RowBody::Turn(_)))
        .count();
    assert_eq!(turns, 3);

    // the same turns as they arrive: each shows up open, and the earlier
    // ones keep their id and their default.
    let mut folder = Folder::new(Arc::from("s"));
    let mut seen: Vec<(ev_live::RowId, ev_live::Fold)> = Vec::new();
    for event in &events {
        folder.apply(signals(std::slice::from_ref(event)));
        let now = folder.snapshot(Duration::ZERO);
        let heads: Vec<(ev_live::RowId, ev_live::Fold)> = now
            .rows
            .iter()
            .filter(|r| matches!(&*r.body, RowBody::Turn(_)))
            .map(|r| (r.id, r.fold))
            .collect();
        assert!(heads.iter().all(|(_, fold)| *fold == ev_live::Fold::Open));
        assert_eq!(heads.get(..seen.len()), Some(&seen[..]), "ids are stable");
        seen = heads;
    }
    assert_eq!(seen.len(), turns);
}

/// A nonblocking question card is a row of its own, open while the turn
/// goes on and after it ends; a reply, which may come after the turn,
/// changes that row in place and leaves no card waiting.
#[test]
fn an_async_question_card_is_a_row_that_its_reply_updates() {
    use ev_protocol::async_question::Status;
    let question = "fedcba9876543210fedcba9876543210";
    let at = |seq: u64, kind: &str, field: &str, body: serde_json::Value| {
        let mut value = json!({"seq": seq, "time": "2026-11-29T00:00:00Z", "type": kind});
        value[field] = body;
        event(value)
    };
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(vec![
        at(1, "session", "session", json!({"id": "s", "cwd": "/w"})),
        at(2, "turn.start", "turn_start", json!({"id": "t"})),
        at(
            3,
            "message",
            "message",
            json!({"role": "user", "text": "draft it"}),
        ),
        at(
            4,
            "message",
            "message",
            json!({"role": "assistant", "tool_calls": [
            {"id": "c", "name": "ask_async", "arguments": {}}]}),
        ),
        at(
            5,
            "question.async",
            "async_question",
            json!({"kind": "posted", "id": question,
            "turn": "t", "call_id": "c", "questions": [{"question": "Who reads it?",
            "options": [{"title": "Users"}, {"title": "Maintainers"}]}]}),
        ),
        at(
            6,
            "message",
            "message",
            json!({"role": "tool", "tool_call_id": "c", "text": "posted"}),
        ),
        at(
            7,
            "message",
            "message",
            json!({"role": "assistant", "text": "kept drafting"}),
        ),
        at(
            8,
            "turn.end",
            "turn_end",
            json!({"id": "t", "status": "done"}),
        ),
    ]);
    let snap = folder.snapshot(Duration::ZERO);
    let card = |snap: &SessionSnap| {
        snap.rows
            .iter()
            .find_map(|row| match &*row.body {
                RowBody::AsyncQuestion(card) => {
                    Some((row.id, card.status, card.queries[0].answer.clone()))
                }
                _ => None,
            })
            .expect("a card row")
    };
    let (id, status, answer) = card(&snap);
    assert_eq!((status, answer.as_ref()), (Status::Open, ""));
    assert_eq!(snap.questions_waiting, 1);
    assert!(shape(&snap.rows).contains('q'), "{}", shape(&snap.rows));

    folder.apply(vec![at(
        9,
        "question.async",
        "async_question",
        json!({"kind": "operation",
        "question": question, "operation_id": "0123456789abcdef0123456789abcdef",
        "action": {"action": "reply", "answers": [{"options": [1]}]},
        "input": "00112233445566778899aabbccddeeff"}),
    )]);
    let replied = folder.snapshot(Duration::ZERO);
    let (same, status, answer) = card(&replied);
    assert_eq!(same, id, "the reply changes the card's row, not another");
    assert_eq!(status, Status::ReplyQueued);
    assert_eq!(answer.as_ref(), "Maintainers");
    assert_eq!(replied.questions_waiting, 0);
}

#[test]
fn a_card_the_assistant_answered_says_so() {
    let question = "fedcba9876543210fedcba9876543210";
    let at = |seq: u64, kind: &str, field: &str, body: serde_json::Value| {
        let mut value = json!({"seq": seq, "time": "2026-11-29T00:00:00Z", "type": kind});
        value[field] = body;
        event(value)
    };
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(vec![
        at(1, "session", "session", json!({"id": "s", "cwd": "/w"})),
        at(2, "turn.start", "turn_start", json!({"id": "t"})),
        at(
            3,
            "message",
            "message",
            json!({"role": "user", "text": "draft it"}),
        ),
        at(
            4,
            "message",
            "message",
            json!({"role": "assistant", "tool_calls": [
            {"id": "c", "name": "ask_async", "arguments": {}}]}),
        ),
        at(
            5,
            "question.async",
            "async_question",
            json!({"kind": "posted", "id": question, "turn": "t", "call_id": "c",
                "questions": [{"question": "Who reads it?",
                "options": [{"title": "Users"}, {"title": "Maintainers"}]}]}),
        ),
        at(
            6,
            "question.async",
            "async_question",
            json!({"kind": "operation", "question": question,
                "operation_id": "0123456789abcdef0123456789abcdef",
                "action": {"action": "reply", "answers": [{"options": [1]}]},
                "origin": format!("delegated/{}/{}", "a".repeat(32), "b".repeat(32)),
                "input": "00112233445566778899aabbccddeeff"}),
        ),
    ]);
    let answer = folder
        .snapshot(Duration::ZERO)
        .rows
        .iter()
        .find_map(|row| match &*row.body {
            RowBody::AsyncQuestion(card) => Some(card.queries[0].answer.to_string()),
            _ => None,
        });
    assert_eq!(answer.as_deref(), Some("From the assistant: Maintainers"));
}

/// A turn that has shown nothing says at once that the model is on it, on
/// the row the first thing it shows takes over.
#[test]
fn a_running_turn_says_it_is_thinking_until_it_shows_something() {
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&opening()[..3]));
    assert_eq!(
        shape(&folder.snapshot(Duration::ZERO).rows),
        "TK",
        "started"
    );
    folder.apply(signals(&opening()[3..]));
    let waiting = folder.snapshot(Duration::ZERO);
    assert_eq!(shape(&waiting.rows), "TUK");
    let line = row(&waiting, 2).clone();
    let RowBody::Thinking(head) = &*line.body else {
        panic!("the waiting line");
    };
    assert_eq!(&*head.label, "Thinking...");
    assert_eq!(line.depth, 1, "as deep as what follows it");
    let again = folder.snapshot(Duration::ZERO);
    assert!(row(&again, 2).same(&line));

    folder.apply(vec![text_frame(0, "Hello")]);
    let answering = folder.snapshot(Duration::ZERO);
    assert_eq!(shape(&answering.rows), "TUA", "the answer takes its place");
    folder.apply(vec![assistant(5, "Hello")]);
    assert_eq!(shape(&folder.snapshot(Duration::ZERO).rows), "TUA");
}

#[test]
fn an_ended_turn_and_a_shell_turn_say_nothing_of_thinking() {
    let mut events = opening();
    events.truncate(3);
    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&events));
    folder.apply(vec![event(
        json!({"seq": 4, "time": "2026-10-18T22:21:57Z",
        "type": "turn.end",
        "turn_end": {"id": "b759a1d4996d5a6ef8331af3046493bd", "status": "interrupted"}}),
    )]);
    let ended = folder.snapshot(Duration::ZERO);
    assert!(!shape(&ended.rows).contains('K'), "{}", shape(&ended.rows));

    let mut folder = Folder::new(Arc::from("s"));
    folder.apply(signals(&opening()[..2]));
    folder.apply(vec![event(
        json!({"seq": 3, "time": "2026-10-18T22:21:57Z",
        "type": "turn.start", "turn_start": {"id": "sh", "human_shell": true}}),
    )]);
    let shell = folder.snapshot(Duration::ZERO);
    assert!(!shape(&shell.rows).contains('K'), "{}", shape(&shell.rows));
}

/// An input nobody typed just then is one closed line over its text, not a
/// message that reads as the person's.
#[test]
fn an_automatic_input_is_a_line_that_opens_to_its_text() {
    let text = ev_protocol::scheduled_message("nightly", "Check the build\nthen report.");
    for (from, sent, label, detail, under) in [
        (
            "schedule",
            text.as_str(),
            "Scheduled run",
            "Check the build",
            "Check the build\nthen report.",
        ),
        ("goal", "Continue.", "Goal continuation", "", "Continue."),
        (
            "plan",
            "Implement it.",
            "Implement the accepted plan",
            "",
            "Implement it.",
        ),
    ] {
        let events = [
            json!({"seq": 1, "type": "session", "session": {"id": "s", "cwd": "/w"}}),
            json!({"seq": 2, "type": "input", "input":
                {"id": "in1", "from": from, "mode": "queue", "text": "as queued"}}),
            json!({"seq": 3, "type": "turn.start", "turn_start": {"id": "t"}}),
            json!({"seq": 4, "type": "message", "message":
                {"role": "user", "from": from, "input": "in1", "text": sent}}),
        ]
        .map(|mut value| {
            value["time"] = json!("2026-12-23T00:00:00Z");
            serde_json::from_value(value).expect("an event")
        });
        let snap = fold_at_once(&events);
        let at = snap
            .rows
            .iter()
            .position(|row| match &*row.body {
                RowBody::Note(note) => matches!(note.kind, NoteKind::Automatic(_)),
                _ => false,
            })
            .unwrap_or_else(|| panic!("{from}: {}", shape(&snap.rows)));
        let head = row(&snap, at);
        let RowBody::Note(note) = &*head.body else {
            unreachable!()
        };
        assert_eq!((&*note.text, &*note.detail), (label, detail), "{from}");
        assert_eq!(head.fold, Fold::Closed, "{from}");
        assert_eq!(snap.latest_user_row, Some(head.id), "{from}");
        let nested: Vec<_> = snap
            .rows
            .iter()
            .skip(at + 1)
            .take_while(|row| row.depth > head.depth)
            .filter_map(|row| match &*row.body {
                RowBody::Text(block) => Some(block.text.to_string()),
                _ => None,
            })
            .collect();
        assert_eq!(nested.join("\n"), under, "{from}");
        let RowBody::Turn(turn) = &*row(&snap, 0).body else {
            panic!("{from}: {}", shape(&snap.rows))
        };
        assert!(!turn.prompt.contains("ev schedule"), "{}", turn.prompt);
    }
}

#[test]
fn review_regression_saved_approval_does_not_replace_edit_failure() {
    let events: Vec<Event> = [
        json!({"type":"session", "session":{"id":"11111111111111111111111111111111", "cwd":"/work"}}),
        json!({"type":"input", "input":{"id":"i", "mode":"queue", "text":"edit"}}),
        json!({"type":"turn.start", "turn_start":{"id":"t"}}),
        json!({"type":"message", "message":{"role":"assistant", "tool_calls":[{"id":"c", "name":"edit_file", "arguments":{"path":"file"}}]}}),
        json!({"type":"approval", "approval":{"id":"a", "call_id":"c", "tool":"edit_file"}}),
        json!({"type":"decision", "decision":{"approval":"a", "approved":true}}),
        json!({"type":"message", "message":{"role":"tool", "tool_call_id":"c", "failed":true, "text":"file not found"}}),
    ].into_iter().enumerate().map(|(at, mut value)| {
        value["seq"] = json!(at + 1);
        value["time"] = json!("2026-10-18T12:00:00Z");
        serde_json::from_value(value).unwrap()
    }).collect();
    let snap = fold_at_once(&events);
    let tool = snap
        .rows
        .iter()
        .find_map(|row| match &*row.body {
            RowBody::Tool(tool) => Some(&tool.reason),
            _ => None,
        })
        .expect("edit row");
    assert_eq!(tool.as_deref(), Some("file not found"));
}
