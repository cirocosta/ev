use ev_protocol::{Entry, Event, Item, ModeTransition as Mode, Note, Transcript};
use serde_json::{Value, json};

fn history(values: impl IntoIterator<Item = Value>) -> Vec<Event> {
    std::iter::once(json!({"type":"session","session":{"id":"s","cwd":"/synthetic"}}))
        .chain(values)
        .enumerate()
        .map(|(i, mut value)| {
            value["seq"] = json!(i + 1);
            value["time"] = json!("2026-11-08T12:00:00Z");
            serde_json::from_value(value).unwrap()
        })
        .collect()
}

fn notes(transcript: &Transcript) -> Vec<&Note> {
    transcript
        .entries
        .iter()
        .flat_map(|entry| match entry {
            Entry::Note(note) => vec![note],
            Entry::Turn(turn) => turn
                .items
                .iter()
                .filter_map(|item| match item {
                    Item::Note(note) => Some(note),
                    _ => None,
                })
                .collect(),
            Entry::Setup(_) => Vec::new(),
        })
        .collect()
}

fn transitions(transcript: &Transcript) -> Vec<Mode> {
    notes(transcript)
        .into_iter()
        .filter_map(|note| match note {
            Note::ModeTransition { transition, .. } => Some(*transition),
            Note::Error(error) => panic!("unexpected refused event: {error:?}"),
            _ => None,
        })
        .collect()
}

fn replay(events: &[Event]) -> Transcript {
    let expected = Transcript::from_events(events);
    let mut owned = Transcript::default();
    let mut incremental = Transcript::default();
    for event in events {
        owned.push_owned(Box::new(event.clone()));
        incremental.push(event);
        assert_eq!(owned, incremental);
    }
    assert_eq!(expected, owned);
    expected
}

fn plan(enabled: bool) -> Value {
    json!({"type":"planning","planning":{"enabled":enabled}})
}

fn goal(action: &str) -> Value {
    json!({"type":"goal","goal":{"action":action,"id":"g","objective":"Scope"}})
}

fn audit(verdict: &str) -> Value {
    json!({"type":"goal","goal":{"action":"audit","id":"g","verdict":{"verdict":verdict,"reason":"Evidence"}}})
}

fn implement(goal: bool) -> Value {
    json!({"type":"input","input":{"id":"accepted","mode":"steer","text":ev_protocol::IMPLEMENT_PLAN_TEXT,"implementation":{"goal":goal,"version":"v1","content":"# Accepted scope"}}})
}

#[test]
fn plan_changes_are_chronological_transcript_notes() {
    let transcript = replay(&history([plan(true), plan(false)]));
    assert_eq!(
        transitions(&transcript),
        [Mode::PlanEntered, Mode::PlanExited]
    );
    assert!(matches!(
        transcript.entries.as_slice(),
        [Entry::Note(_), Entry::Note(_)]
    ));
}

#[test]
fn initial_off_and_same_state_updates_do_not_add_boundaries() {
    let transcript = replay(&history([
        plan(false),
        plan(false),
        plan(true),
        plan(true),
        plan(false),
        plan(false),
    ]));
    assert_eq!(
        transitions(&transcript),
        [Mode::PlanEntered, Mode::PlanExited]
    );
}

#[test]
fn accepted_plan_is_one_atomic_handoff_for_borrowed_and_owned_replay() {
    for goal in [true, false] {
        let transcript = replay(&history([plan(true), implement(goal)]));
        assert_eq!(
            transitions(&transcript),
            [Mode::PlanEntered, Mode::PlanImplemented { goal }]
        );
        assert!(!transcript.state.planning.as_ref().unwrap().enabled);
    }
}

#[test]
fn retained_fork_implementation_does_not_invent_a_mode_change() {
    let transcript = replay(&history([implement(true)]));
    assert_eq!(transitions(&transcript), [] as [Mode; 0]);
    assert!(transcript.state.goal.is_none());
    assert!(transcript.state.planning.is_none());
}

#[test]
fn lifecycle_ignores_edits_repeated_states_and_ordinary_audits() {
    let transcript = replay(&history([
        goal("set"),
        goal("edit"),
        goal("pause"),
        goal("pause"),
        goal("resume"),
        goal("resume"),
        audit("not_done"),
        audit("verified"),
        audit("verified"),
        goal("clear"),
        goal("clear"),
        goal("set"),
        goal("set"),
    ]));
    assert_eq!(
        transitions(&transcript),
        [
            Mode::GoalStarted,
            Mode::GoalPaused,
            Mode::GoalResumed,
            Mode::GoalVerified,
            Mode::GoalCleared,
            Mode::GoalStarted,
            Mode::GoalReplaced,
        ]
    );
}

#[test]
fn audits_emit_only_actual_lifecycle_changes_including_return_to_working() {
    let transcript = replay(&history([
        goal("set"),
        audit("uncertain"),
        audit("uncertain"),
        audit("not_done"),
        audit("verified"),
        audit("not_done"),
    ]));
    assert_eq!(
        transitions(&transcript),
        [
            Mode::GoalStarted,
            Mode::GoalPaused,
            Mode::GoalResumed,
            Mode::GoalVerified,
            Mode::GoalResumed
        ]
    );
}

#[test]
fn token_limit_edit_and_resume_agree_in_owned_and_borrowed_transcripts() {
    let events = history([
        json!({"type":"goal","goal":{"action":"set","id":"g","objective":"Scope","token_budget":1}}),
        json!({"type":"turn.start","turn_start":{"id":"t"}}),
        json!({"type":"turn.end","turn_end":{"id":"t","status":"done","goal":"g","usage":{"input_tokens":1}}}),
        goal("limit"),
        json!({"type":"goal","goal":{"action":"edit","id":"g","token_budget":0}}),
        goal("resume"),
    ]);
    let borrowed = replay(&events);
    let mut owned = Transcript::default();
    for e in events {
        owned.push_owned(Box::new(e));
    }
    assert_eq!(owned, borrowed);
    assert_eq!(
        transitions(&owned),
        [
            Mode::GoalStarted,
            Mode::GoalBudgetLimited,
            Mode::GoalResumed
        ]
    );
    let goal = owned.state.goal.unwrap();
    assert_eq!((goal.tokens_used, goal.token_budget), (1, None));
}

#[test]
fn refused_and_duplicate_events_do_not_add_mode_notes() {
    let mut transcript = replay(&history([goal("set")]));
    let before = notes(&transcript)
        .into_iter()
        .filter(|n| matches!(n, Note::ModeTransition { .. }))
        .count();
    let mut refused = history([goal("pause")]).pop().unwrap();
    refused.seq = transcript.state.last_seq + 1;
    refused.goal.as_mut().unwrap().id = "other".into();
    transcript.push(&refused);
    let duplicate = history([plan(true)]).pop().unwrap();
    transcript.push(&duplicate);
    let after = notes(&transcript)
        .into_iter()
        .filter(|n| matches!(n, Note::ModeTransition { .. }))
        .count();
    assert_eq!(before, after);
    assert!(
        notes(&transcript)
            .iter()
            .any(|n| matches!(n, Note::Error(_)))
    );
}

#[test]
fn in_turn_boundary_appends_without_changing_existing_item_identity() {
    let events = history([
        json!({"type":"turn.start","turn_start":{"id":"t"}}),
        json!({"type":"message","message":{"role":"assistant","text":"Before"}}),
        goal("set"),
        json!({"type":"message","message":{"role":"assistant","text":"After"}}),
    ]);
    let prefix = Transcript::from_events(&events[..3]);
    let transcript = replay(&events);
    let Entry::Turn(before) = &prefix.entries[0] else {
        panic!("turn");
    };
    let Entry::Turn(after) = &transcript.entries[0] else {
        panic!("turn");
    };
    assert_eq!(before.items[0], after.items[0]);
    assert!(matches!(
        after.items[1],
        Item::Note(Note::ModeTransition {
            transition: Mode::GoalStarted,
            ..
        })
    ));
    assert_eq!(after.items.len(), 3);
}

#[test]
fn model_and_server_terminal_goal_changes_replay_once() {
    for (action, origin, expected) in [
        ("complete", "model", Mode::GoalCompleted),
        ("block", "model", Mode::GoalBlocked),
        ("limit", "server", Mode::GoalBudgetLimited),
    ] {
        let change = json!({"type":"goal","goal":{"id":"g","action":action,"origin":origin,"reason":"Evidence"}});
        let transcript = replay(&history([goal("set"), change.clone(), change]));
        assert_eq!(transitions(&transcript), [Mode::GoalStarted, expected]);
    }
}
