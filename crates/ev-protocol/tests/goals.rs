use ev_protocol::{Event, State};

#[test]
fn legacy_audit_journal_keeps_original_state() {
    let mut state = State::default();
    for line in include_str!("fixtures/goals/legacy-goal.jsonl").lines() {
        let event: Event = serde_json::from_str(line).unwrap();
        state.apply(&event).unwrap();
        if event.seq == 4 {
            let goal = state.goal.as_ref().unwrap();
            assert_eq!(goal.status, "paused");
            assert_eq!(goal.reason, "Used its 2 turns; Jev: tests did not run");
        }
    }
    let goal = state.goal.unwrap();
    assert_eq!(goal.id, "abc123");
    assert_eq!(goal.objective, "Ship");
    assert_eq!(goal.since, 2);
    assert_eq!(goal.status, "verified");
    assert_eq!(goal.reason, "Tests passed");
    assert_eq!((goal.used, goal.budget), (3, 2));
    assert_eq!(goal.audits.len(), 3);
    assert_eq!(goal.last().unwrap().turn, "three");
    assert_eq!(goal.token_budget, None);
    assert_eq!(goal.tokens_used, 0);
}
