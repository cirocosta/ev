//! What a snapshot carries so a frame never reads a transcript: the
//! pending approval and question, the plan, totals, the controller, the
//! stream gap, activity, model and effort, the parent, and the reset
//! epoch. Each is shared between snapshots while it does not change.

use std::sync::Arc;
use std::time::Duration;

use ev_live::{Folder, SessionKey, SessionSnap, Signal};
use ev_protocol::Event;
use serde_json::{Value, json};

fn load(name: &str) -> Vec<Event> {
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

fn signals(events: &[Event]) -> Vec<Signal> {
    events
        .iter()
        .map(|e| Signal::Event(Box::new(e.clone())))
        .collect()
}

fn frame(value: Value) -> Signal {
    Signal::Event(Box::new(serde_json::from_value(value).expect("frame")))
}

fn at(seq: u64, kind: &str, payload: &Value) -> Signal {
    let mut event = json!({"seq": seq, "time": "2026-10-18T12:00:00Z", "type": kind});
    event[kind] = payload.clone();
    frame(event)
}

fn snap(folder: &mut Folder) -> SessionSnap {
    folder.snapshot(Duration::ZERO)
}

#[test]
fn fork_sequence_uses_recorded_main_chat_and_resets_for_replay() {
    let mut folder = Folder::new("s".into());
    assert_eq!(snap(&mut folder).fork_seq(), None);
    let events = load("idle");
    folder.apply(signals(&events[..8]));
    assert_eq!(snap(&mut folder).fork_seq(), Some(4), "tool-only turn tail");
    folder.apply(signals(&events[8..9]));
    assert_eq!(snap(&mut folder).fork_seq(), Some(9));
    for (seq, message) in [
        json!({"role":"user","text":"generated instructions","planning":true}),
        json!({"role":"assistant","text":" \n"}),
    ]
    .iter()
    .enumerate()
    {
        folder.apply(vec![at(10 + seq as u64, "message", message)]);
        assert_eq!(snap(&mut folder).fork_seq(), Some(9), "{message}");
    }
    folder.apply(vec![at(
        0,
        "message",
        &json!({"role":"assistant","text":"transient"}),
    )]);
    assert_eq!(snap(&mut folder).fork_seq(), Some(9));
    folder.apply(vec![Signal::Reset]);
    assert_eq!(snap(&mut folder).fork_seq(), None);
    folder.apply(signals(&events[..4]));
    assert_eq!(snap(&mut folder).fork_seq(), Some(4));
}

#[test]
fn the_open_turn_entry_distinguishes_reused_ids_at_the_same_time() {
    let mut folder = Folder::new("s".into());
    folder.apply(signals(&load("idle")[..2]));
    let idle = snap(&mut folder);
    assert_eq!(
        (idle.open_turn_entry, idle.open_turn_start_ms),
        (None, None)
    );

    let event = |seq, kind, field, payload| {
        let mut value = json!({"seq":seq,"type":kind,"time":"2026-10-18T10:00:00Z"});
        value[field] = payload;
        frame(value)
    };
    let start = |seq| event(seq, "turn.start", "turn_start", json!({"id":"reuse"}));
    folder.apply(vec![start(3)]);
    let first = snap(&mut folder);
    assert!(first.open_turn_entry.is_some() && first.open_turn_start_ms.is_some());
    folder.apply(vec![event(
        4,
        "turn.end",
        "turn_end",
        json!({"id":"reuse","status":"done"}),
    )]);
    let ended = snap(&mut folder);
    assert_eq!(
        (ended.open_turn_entry, ended.open_turn_start_ms),
        (None, None)
    );
    folder.apply(vec![start(5)]);
    let second = snap(&mut folder);
    assert_eq!(first.open_turn, second.open_turn);
    assert_eq!(first.open_turn_start_ms, second.open_turn_start_ms);
    assert_ne!(first.open_turn_entry, second.open_turn_entry);
}

#[test]
fn a_pending_approval_shows_until_it_is_decided() {
    let events = load("approval");
    let mut folder = Folder::new("s".into());
    // up to the approval request (seq 6).
    folder.apply(signals(&events[..6]));
    let waiting = snap(&mut folder);
    let approval = waiting.approval.as_ref().expect("a pending approval");
    assert_eq!(approval.tool, "subagent");
    assert!(
        approval.effect.starts_with("subagent on xp"),
        "{approval:?}"
    );
    assert_eq!(approval.id, "0d752670d4fbf76a0d2eb0b41ba4e394");
    assert!(waiting.question.is_none());

    // an unrelated event keeps the very same Arc: nothing is cloned.
    folder.apply(vec![at(0, "status", &json!({"activity": "waiting"}))]);
    let again = snap(&mut folder);
    assert!(Arc::ptr_eq(
        approval,
        again.approval.as_ref().expect("still waiting")
    ));

    folder.apply(signals(&events[6..7]));
    assert!(
        snap(&mut folder).approval.is_none(),
        "the decision clears it"
    );
}

#[test]
fn a_pending_question_carries_its_options() {
    let events = load("question");
    let mut folder = Folder::new("s".into());
    folder.apply(signals(&events[..6]));
    let waiting = snap(&mut folder);
    let question = waiting.question.as_ref().expect("a pending question");
    assert_eq!(question.id, "q1");
    assert_eq!(question.questions[0].question, "Which framework?");
    assert_eq!(question.questions[0].options.len(), 2);
    assert_eq!(question.questions[1].options.len(), 3);
    assert!(question.questions[1].multiple);
    assert!(waiting.approval.is_none());
    folder.apply(signals(&events[6..7]));
    assert!(snap(&mut folder).question.is_none(), "the answer clears it");
}

#[test]
fn the_plan_comes_with_its_steps_and_is_shared_while_it_stands() {
    let events = load("plan");
    let mut folder = Folder::new("s".into());
    folder.apply(signals(&events[..16]));
    let first = snap(&mut folder);
    let plan = first.plan.as_ref().expect("a plan");
    assert_ne!(plan.steps.len(), 0);
    assert!(
        plan.steps
            .iter()
            .all(|s| ["pending", "in_progress", "done"].contains(&s.status.as_str()))
    );
    folder.apply(signals(&events[16..]));
    let last = snap(&mut folder);
    let plan_after = last.plan.as_ref().expect("a plan");
    assert!(
        Arc::ptr_eq(plan, plan_after),
        "an event that did not touch the plan shares it"
    );
}

#[test]
fn totals_count_turns_tokens_and_the_cost_when_recorded() {
    let mut folder = Folder::new("s".into());
    folder.apply(signals(&load("multiturn")));
    let snap = snap(&mut folder);
    assert_eq!(snap.totals.turns, 3);
    assert!(snap.totals.input_tokens > 0 && snap.totals.output_tokens > 0);
    assert_eq!(snap.totals.cost_usd, None, "this journal records no cost");

    // the same journal with a cost recorded on its first turn.
    let mut events = load("multiturn");
    let end = events
        .iter_mut()
        .find_map(|e| e.turn_end.as_mut())
        .expect("a turn end");
    end.usage.cost_usd = 0.25;
    let (input, output) = (end.usage.input_tokens, end.usage.output_tokens);
    let mut folder = Folder::new("s".into());
    folder.apply(signals(&events));
    let costed = folder.snapshot(Duration::ZERO);
    assert_eq!(costed.totals.cost_usd, Some(0.25));
    // the totals sum the turns, the first of which had these.
    assert!(costed.totals.input_tokens > input && costed.totals.output_tokens > output);
}

#[test]
fn a_subagent_child_names_its_parent_and_the_model_is_shared() {
    let key = SessionKey::new("alpha", "child");
    let mut folder = Folder::for_session(&key, "me".into());
    let events = load("child");
    folder.apply(signals(&events[..4]));
    let first = snap(&mut folder);
    let parent = first.parent.as_ref().expect("a parent");
    assert_eq!(&*parent.id, "207745e9cfc40af4edcafccf48e5cbf1");
    assert_eq!(&*parent.machine, "alpha", "no machine named: this one's");
    assert_eq!(&*first.model, "gpt-6.1-sol");
    assert_eq!(&*first.effort, "low");
    folder.apply(signals(&events[4..]));
    let second = snap(&mut folder);
    assert!(Arc::ptr_eq(parent, second.parent.as_ref().expect("parent")));
    assert!(Arc::ptr_eq(&first.model, &second.model));
    assert!(Arc::ptr_eq(&first.effort, &second.effort));
    assert_eq!(second.totals.turns, 1);

    // a root session has no parent.
    let mut folder = Folder::new("s".into());
    folder.apply(signals(&load("subagent")));
    assert!(snap(&mut folder).parent.is_none());
}

#[test]
fn the_controller_the_gap_and_the_activity_follow_the_frames() {
    let mut folder = Folder::for_session(&SessionKey::new("m", "s"), "me".into());
    folder.apply(signals(&load("multiturn")[..4]));
    let quiet = snap(&mut folder);
    assert_eq!(&*quiet.controller.client, "");
    assert!(!quiet.controller.ours && !quiet.gap);
    assert_eq!(&*quiet.activity, "");

    folder.apply(vec![
        at(0, "control", &json!({"client": "someone-else"})),
        at(0, "status", &json!({"activity": "running tests"})),
    ]);
    let other = snap(&mut folder);
    assert_eq!(&*other.controller.client, "someone-else");
    assert!(!other.controller.ours);
    assert_eq!(&*other.activity, "running tests");

    folder.apply(vec![at(0, "control", &json!({"client": "me"}))]);
    let ours = snap(&mut folder);
    assert!(ours.controller.ours);
    assert!(
        Arc::ptr_eq(&other.activity, &ours.activity),
        "an unchanged activity is shared"
    );

    // a live frame (as after a reconnect) restates both.
    folder.apply(vec![at(
        0,
        "live",
        &json!({"status": {"activity": "thinking"}, "controller": "", "text": ""}),
    )]);
    let live = snap(&mut folder);
    assert_eq!(&*live.activity, "thinking");
    assert!(!live.controller.ours && live.controller.client.is_empty());

    // a text frame that skips ahead is a gap.
    folder.apply(vec![at(
        0,
        "text",
        &json!({"turn": "t", "offset": 500, "delta": "late"}),
    )]);
    // the frame changed nothing visible but the gap, which still shows.
    folder.apply(vec![at(0, "status", &json!({"activity": "again"}))]);
    assert!(snap(&mut folder).gap);
}

#[test]
fn the_reset_epoch_rises_on_every_reset() {
    let mut folder = Folder::new("s".into());
    folder.apply(signals(&load("shell")));
    assert_eq!(snap(&mut folder).reset_epoch, 0);
    folder.apply(vec![Signal::Reset]);
    assert_eq!(snap(&mut folder).reset_epoch, 1, "shown with the old rows");
    folder.apply(signals(&load("shell")));
    assert_eq!(snap(&mut folder).reset_epoch, 1);
    folder.apply(vec![Signal::Reset, Signal::Reset]);
    assert_eq!(snap(&mut folder).reset_epoch, 3);
}

#[test]
fn a_turn_whose_text_arrives_is_streaming_not_waiting_for_the_model() {
    let mut folder = Folder::new("s".into());
    folder.apply(signals(&load("shell")));
    folder.apply(vec![at(
        0,
        "status",
        &json!({"activity": "waiting for gpt-6.1-sol"}),
    )]);
    assert_eq!(&*snap(&mut folder).activity, "waiting for gpt-6.1-sol");
    folder.apply(vec![at(
        0,
        "text",
        &json!({"turn": "t", "offset": 0, "delta": "Here is"}),
    )]);
    assert_eq!(&*snap(&mut folder).activity, "streaming");
    // any other word of the server's stands
    folder.apply(vec![at(0, "status", &json!({"activity": "thinking"}))]);
    assert_eq!(&*snap(&mut folder).activity, "thinking");
}
