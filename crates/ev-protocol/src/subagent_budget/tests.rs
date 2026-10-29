//! The authoritative replay paths must enforce the same ledger transitions.
use super::*;
use crate::AuthoritativeState;
use bytes::Bytes;
use serde_json::{Value, json};

fn event(state: &AuthoritativeState, kind: &str, key: &str, payload: Value) -> Value {
    let mut event = json!({"seq":state.last_seq + 1,"time":"2026-01-01T00:00:00Z","type":kind});
    event[key] = payload;
    event
}

fn root() -> AuthoritativeState {
    let mut state = AuthoritativeState::default();
    state
        .apply(&event(
            &state,
            "session",
            "session",
            json!({"id":"a".repeat(32),"cwd":"/tmp"}),
        ))
        .unwrap();
    state
}

fn reservation(call: &str, limit: Option<u32>, decision: &str) -> SubagentReservation {
    SubagentReservation {
        parent: PeerAddress {
            session: "a".repeat(32),
            machine: String::new(),
        },
        child: PeerAddress {
            session: crate::child_id(&"a".repeat(32), call),
            machine: "remote".into(),
        },
        call: call.into(),
        max_active_subagents: limit,
        decision: decision.into(),
    }
}

fn budget_event(state: &AuthoritativeState, change: &SubagentReservation) -> Value {
    event(
        state,
        "delegation.budget",
        "delegation_budget",
        json!(change),
    )
}

fn accept(state: &mut AuthoritativeState, raw: &Value) {
    let before = state.clone();
    state.validate_event(raw).unwrap();
    assert_eq!(*state, before, "preflight must not mutate the ledger");
    let line = Bytes::from(serde_json::to_vec(raw).unwrap());
    let mut from_line = before.clone();
    from_line.apply_line(raw, &line).unwrap();
    let mut from_text = before;
    from_text
        .apply_text(std::str::from_utf8(&line).unwrap(), &line)
        .unwrap();
    state.apply(raw).unwrap();
    assert_eq!(*state, from_line);
    assert_eq!(*state, from_text);
}

fn reject(state: &mut AuthoritativeState, raw: &Value) {
    let before = state.clone();
    assert!(state.validate_event(raw).is_err(), "admitted {raw}");
    assert!(state.apply(raw).is_err(), "folded {raw}");
    assert_eq!(*state, before, "rejection must leave all state unchanged");
    let line = Bytes::from(serde_json::to_vec(raw).unwrap());
    assert!(state.apply_line(raw, &line).is_err());
    assert_eq!(*state, before);
    assert!(
        state
            .apply_text(std::str::from_utf8(&line).unwrap(), &line)
            .is_err()
    );
    assert_eq!(*state, before);
}

fn direct_intent(state: &mut AuthoritativeState, call: &str, marked: bool) {
    let raw = event(
        state,
        "delegation",
        "delegation",
        json!({
            "action":"start", "child":crate::child_id(&state.view.session.id, call),
            "call":call, "machine":"remote", "task":"old task", "cwd":"/tmp",
            "permissions":"full-access", "status":"starting", "tree_budget":marked,
        }),
    );
    accept(state, &raw);
}

#[test]
fn historical_import_counts_above_limit_without_modifying_it_and_releases_normally() {
    let mut state = root();
    let raw = budget_event(&state, &reservation("new", Some(1), "admitted"));
    accept(&mut state, &raw);
    direct_intent(&mut state, "old", false);
    let mut imported = reservation("old", None, "imported");
    let raw = budget_event(&state, &imported);
    accept(&mut state, &raw);
    assert_eq!(state.view.subagent_budget.active(), 2);
    assert_eq!(state.view.subagent_budget.limit, 1);
    let raw = budget_event(&state, &reservation("full", None, "refused"));
    accept(&mut state, &raw);
    imported.decision = "released".into();
    let raw = budget_event(&state, &imported);
    accept(&mut state, &raw);
    assert_eq!(state.view.subagent_budget.active(), 1);
    assert_eq!(state.view.subagent_budget.limit, 1);
}

#[test]
fn historical_import_requires_an_unmarked_exact_root_direct_binding() {
    let mut state = root();
    let raw = budget_event(&state, &reservation("missing", None, "imported"));
    reject(&mut state, &raw);
    direct_intent(&mut state, "old", false);
    direct_intent(&mut state, "marked", true);
    for change in [
        reservation("marked", None, "imported"),
        reservation("old", Some(80), "imported"),
        SubagentReservation {
            child: PeerAddress {
                machine: "other".into(),
                ..reservation("old", None, "imported").child
            },
            ..reservation("old", None, "imported")
        },
        SubagentReservation {
            parent: PeerAddress {
                machine: "other".into(),
                ..reservation("old", None, "imported").parent
            },
            ..reservation("old", None, "imported")
        },
    ] {
        let raw = budget_event(&state, &change);
        reject(&mut state, &raw);
    }
    // even a correctly derived descendant cannot be imported as a root direct child.
    let parent = "b".repeat(32);
    let mut descendant = reservation("nested", None, "imported");
    descendant.parent.session = parent.clone();
    descendant.child.session = crate::child_id(&parent, "nested");
    let raw = budget_event(&state, &descendant);
    reject(&mut state, &raw);
}

#[test]
fn authoritative_replay_retains_admitted_refused_and_released_attempts() {
    let mut state = root();
    let first = reservation("first", Some(1), "admitted");
    let raw = budget_event(&state, &first);
    accept(&mut state, &raw);
    let refusal = reservation("lower", Some(1), "refused");
    let raw = budget_event(&state, &refusal);
    accept(&mut state, &raw);
    let raised = reservation("raise", Some(u32::MAX), "admitted");
    let raw = budget_event(&state, &raised);
    accept(&mut state, &raw);
    for old in [&first, &refusal] {
        let raw = budget_event(&state, old);
        reject(&mut state, &raw);
    }
    assert_eq!(state.view.subagent_budget.limit, u32::MAX);
    assert_eq!(state.view.subagent_budget.active(), 2);
    let mut released = first.clone();
    released.decision = "released".into();
    let raw = budget_event(&state, &released);
    accept(&mut state, &raw);
    assert_eq!(state.view.subagent_budget.active(), 1);
    assert_eq!(state.view.subagent_budget.limit, u32::MAX);
    assert_eq!(
        state.view.subagent_budget.reservations[&first.child.session],
        released
    );
    assert_eq!(
        state.view.subagent_budget.reservations[&refusal.child.session],
        refusal
    );
    let raw = budget_event(&state, &released);
    reject(&mut state, &raw);
}

#[test]
fn authoritative_replay_rejects_forged_decisions_and_release_metadata() {
    let mut state = root();
    for change in [
        reservation("first", None, "refused"),
        reservation("first", Some(0), "admitted"),
        reservation("first", None, "unknown"),
        reservation("missing", None, "released"),
    ] {
        let raw = budget_event(&state, &change);
        reject(&mut state, &raw);
    }
    let first = reservation("first", Some(1), "admitted");
    let raw = budget_event(&state, &first);
    accept(&mut state, &raw);
    let raw = budget_event(&state, &reservation("second", None, "admitted"));
    reject(&mut state, &raw);
    let refused = reservation("second", None, "refused");
    let raw = budget_event(&state, &refused);
    accept(&mut state, &raw);
    let mut changed_parent = first.clone();
    changed_parent.decision = "released".into();
    changed_parent.parent.machine = "other".into();
    let mut refused_release = refused;
    refused_release.decision = "released".into();
    for change in [changed_parent, refused_release] {
        let raw = budget_event(&state, &change);
        reject(&mut state, &raw);
    }
    let mut changed_limit = first.clone();
    changed_limit.decision = "released".into();
    changed_limit.max_active_subagents = Some(2);
    let raw = budget_event(&state, &changed_limit);
    reject(&mut state, &raw);
    let mut changed_route = first;
    changed_route.decision = "released".into();
    changed_route.child.machine = "other".into();
    let raw = budget_event(&state, &changed_route);
    reject(&mut state, &raw);
}

#[test]
fn authoritative_replay_validates_identity_routes_and_wire_limits() {
    let mut state = root();
    let mut good = budget_event(&state, &reservation("call", None, "admitted"));
    good["delegation_budget"]["parent"]["machine"] = json!("parent-route");
    for (path, value) in [
        ("/delegation_budget/parent/session", json!("short")),
        ("/delegation_budget/parent/session", json!("A".repeat(32))),
        ("/delegation_budget/parent/machine", json!("bad/route")),
        ("/delegation_budget/child/machine", json!("bad\nroute")),
        ("/delegation_budget/child/session", json!("b".repeat(32))),
        ("/delegation_budget/call", json!("")),
        ("/delegation_budget/max_active_subagents", json!(0)),
        ("/delegation_budget/max_active_subagents", json!(-1)),
        ("/delegation_budget/max_active_subagents", json!(1.5)),
        (
            "/delegation_budget/max_active_subagents",
            json!(u64::from(u32::MAX) + 1),
        ),
    ] {
        let mut invalid = good.clone();
        *invalid.pointer_mut(path).unwrap() = value;
        reject(&mut state, &invalid);
    }
    for parent in ["short".to_owned(), "A".repeat(32), "g".repeat(32)] {
        let mut invalid = good.clone();
        invalid["delegation_budget"]["child"]["session"] = json!(crate::child_id(&parent, "call"));
        invalid["delegation_budget"]["parent"]["session"] = json!(parent);
        reject(&mut state, &invalid);
    }
    let mut missing = good;
    missing.as_object_mut().unwrap().remove("delegation_budget");
    reject(&mut state, &missing);
}

#[test]
fn authoritative_replay_disallows_child_ledgers_and_closed_root_admission() {
    let mut child = AuthoritativeState::default();
    let parent = "b".repeat(32);
    let header = event(
        &child,
        "session",
        "session",
        json!({
            "id":crate::child_id(&parent,"child"),"cwd":"/tmp",
            "parent":{"session":parent,"call":"child","machine":"remote"}
        }),
    );
    accept(&mut child, &header);
    let raw = budget_event(&child, &reservation("call", None, "admitted"));
    reject(&mut child, &raw);
    let mut state = root();
    let mut change = reservation("call", None, "admitted");
    let raw = budget_event(&state, &change);
    accept(&mut state, &raw);
    let close = event(&state, "close", "close", json!({}));
    accept(&mut state, &close);
    let raw = budget_event(&state, &reservation("later", None, "admitted"));
    reject(&mut state, &raw);
    // terminal proof may settle a reservation after close; close fences come later.
    change.decision = "released".into();
    let raw = budget_event(&state, &change);
    accept(&mut state, &raw);
}

#[test]
fn closed_roots_only_import_verified_existing_work_and_release_it() {
    let mut state = root();
    direct_intent(&mut state, "old", false);
    direct_intent(&mut state, "marked", true);
    let raw = event(&state, "close", "close", json!({}));
    accept(&mut state, &raw);
    for change in [
        reservation("new", None, "admitted"),
        reservation("old", Some(80), "imported"),
        reservation("marked", None, "imported"),
    ] {
        let raw = budget_event(&state, &change);
        reject(&mut state, &raw);
    }
    let mut imported = reservation("old", None, "imported");
    let raw = budget_event(&state, &imported);
    accept(&mut state, &raw);
    assert_eq!(state.view.subagent_budget.limit, 50);
    assert_eq!(state.view.subagent_budget.active(), 1);
    imported.decision = "released".into();
    let raw = budget_event(&state, &imported);
    accept(&mut state, &raw);
    assert_eq!(state.view.subagent_budget.active(), 0);
}
