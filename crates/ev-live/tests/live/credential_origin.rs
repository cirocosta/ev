//! credential recovery retains the machine of the Folder that derived its body.

use std::sync::Arc;
use std::time::Duration;

use ev_live::{ChildAction, Folder, Row, RowBody, SessionKey, SessionSnap, Signal};
use ev_protocol::{Event, State, child_id};
use serde_json::{Value, json};

const ID: &str = "0123456789abcdef0123456789abcdef";
const CONNECTION: &str = "same-connection-id";

fn journal(id: &str, child: Option<(&str, &str)>, reason: &str, connection: &str) -> Vec<Event> {
    let mut events = Vec::new();
    let mut authority = State::default();
    let mut push = |kind: &str, payload: Value| {
        let seq = events.len() + 1;
        let mut raw = json!({"seq":seq,"time":"2026-11-01T12:00:00Z","type":kind});
        raw[kind.replace('.', "_")] = payload;
        let event: Event = serde_json::from_value(raw).expect("event");
        authority.apply(&event).expect("valid complete journal");
        events.push(event);
    };
    push(
        "session",
        json!({"id":id,"cwd":"/w","settings":{"model":"m","permissions":"ask"}}),
    );
    push("turn.start", json!({"id":"turn"}));
    push(
        "message",
        json!({"role":"user","text":"check the connection"}),
    );
    if let Some((machine, child)) = child {
        push(
            "message",
            json!({"role":"assistant","tool_calls":[{"id":"child-call","name":"subagent","arguments":{"task":"inspect","machine":machine}}]}),
        );
        push(
            "delegation",
            json!({"action":"start","child":child,"call":"child-call","machine":machine,"task":"inspect","permissions":"ask","status":"starting"}),
        );
        push(
            "message",
            json!({"role":"tool","tool_call_id":"child-call","text":"started"}),
        );
    }
    let (status, error) = if reason.is_empty() {
        ("done", "")
    } else {
        ("error", "no key")
    };
    push(
        "turn.end",
        json!({"id":"turn","status":status,"reason":reason,"connection":connection,"error":error}),
    );
    events
}

fn derive(mut folder: Folder, events: &[Event], incremental: bool) -> (Folder, Arc<SessionSnap>) {
    let signals = |events: &[Event]| {
        events
            .iter()
            .cloned()
            .map(|e| Signal::Event(Box::new(e)))
            .collect::<Vec<_>>()
    };
    if incremental {
        folder.apply(signals(&events[..events.len() - 1]));
        let before = folder.snapshot(Duration::ZERO);
        assert!(
            !before
                .rows
                .iter()
                .any(|r| matches!(&*r.body, RowBody::TurnEnd(_)))
        );
        folder.apply(signals(&events[events.len() - 1..]));
    } else {
        folder.apply(signals(events));
    }
    let snap = Arc::new(folder.snapshot(Duration::ZERO));
    if incremental {
        assert!(!snap.full, "end insertion used the incremental path");
    }
    (folder, snap)
}

fn end(snap: &SessionSnap) -> &Row {
    snap.rows
        .iter()
        .find(|r| matches!(&*r.body, RowBody::TurnEnd(_)))
        .expect("end row")
}

fn assert_origin(row: &Row, key: &SessionKey) {
    let RowBody::TurnEnd(e) = &*row.body else {
        panic!("end body");
    };
    assert_eq!(e.missing_key.as_deref(), Some(CONNECTION));
    let machine = e.missing_key_machine.as_ref().expect("known origin");
    assert_eq!(&**machine, &*key.machine);
    assert!(
        Arc::ptr_eq(machine, &key.machine),
        "the Folder's existing machine Arc is retained"
    );
}

#[test]
fn full_replay_and_incremental_end_keep_the_known_machine_with_the_connection() {
    let key = SessionKey::new("alpha", ID);
    let events = journal(ID, None, "credentials", CONNECTION);
    let (_, full) = derive(Folder::for_session(&key, "".into()), &events, false);
    let (_, incremental) = derive(Folder::for_session(&key, "".into()), &events, true);
    assert_origin(end(&full), &key);
    assert_origin(end(&incremental), &key);
    assert_eq!(end(&full).body, end(&incremental).body);
}

#[test]
fn ordinary_ends_and_unknown_folders_do_not_invent_recovery_origins() {
    let key = SessionKey::new("alpha", ID);
    for incremental in [false, true] {
        for (reason, connection) in [("", CONNECTION), ("credentials", "")] {
            let events = journal(ID, None, reason, connection);
            let (_, snap) = derive(Folder::for_session(&key, "".into()), &events, incremental);
            let RowBody::TurnEnd(e) = &*end(&snap).body else {
                panic!("end");
            };
            assert_eq!(e.missing_key, None);
            assert_eq!(e.missing_key_machine, None);
        }
        let events = journal(ID, None, "credentials", CONNECTION);
        let (_, unknown) = derive(Folder::new(ID.into()), &events, incremental);
        let RowBody::TurnEnd(e) = &*end(&unknown).body else {
            panic!("end");
        };
        assert_eq!(e.missing_key.as_deref(), Some(CONNECTION));
        assert_eq!(e.missing_key_machine, None);
    }
}

fn child(snap: &SessionSnap) -> ev_live::RowId {
    snap.rows
        .iter()
        .find(|r| matches!(&*r.body, RowBody::Child(_)))
        .expect("child row")
        .id
}

#[test]
fn nested_inline_bodies_share_the_exact_alpha_beta_gamma_origins_for_the_same_connection() {
    let alpha = SessionKey::new("alpha", ID);
    let beta = SessionKey::new("beta", &child_id(ID, "child-call"));
    let gamma = SessionKey::new("gamma", &child_id(&beta.id, "child-call"));
    for incremental in [false, true] {
        let (mut root, root_own) = derive(
            Folder::for_session(&alpha, "".into()),
            &journal(
                &alpha.id,
                Some((&beta.machine, &beta.id)),
                "credentials",
                CONNECTION,
            ),
            incremental,
        );
        let (mut middle, middle_own) = derive(
            Folder::for_session(&beta, "".into()),
            &journal(
                &beta.id,
                Some((&gamma.machine, &gamma.id)),
                "credentials",
                CONNECTION,
            ),
            incremental,
        );
        let (_, leaf) = derive(
            Folder::for_session(&gamma, "".into()),
            &journal(&gamma.id, None, "credentials", CONNECTION),
            incremental,
        );
        middle.inline_child(child(&middle_own), true);
        assert_eq!(middle.take_actions(), [ChildAction::Follow(gamma.clone())]);
        middle.child_snapshot(&gamma, &leaf);
        let middle_open = Arc::new(middle.snapshot(Duration::ZERO));
        root.inline_child(child(&root_own), true);
        assert_eq!(root.take_actions(), [ChildAction::Follow(beta.clone())]);
        root.child_snapshot(&beta, &middle_open);
        let combined = root.snapshot(Duration::ZERO);
        let ends: Vec<_> = combined
            .rows
            .iter()
            .filter(|r| matches!(&*r.body, RowBody::TurnEnd(_)))
            .collect();
        assert_eq!(ends.len(), 3);
        for (key, original) in [
            (&alpha, end(&root_own)),
            (&beta, end(&middle_own)),
            (&gamma, end(&leaf)),
        ] {
            let row = ends
                .iter()
                .find(|r| Arc::ptr_eq(&r.body, &original.body))
                .expect("shared body survived both inline levels");
            assert_origin(row, key);
            assert_eq!(row.rev, original.rev);
            if key != &alpha {
                assert_ne!(
                    row.id, original.id,
                    "inline IDs are remapped, body origin is not"
                );
            }
        }
    }
}

#[test]
fn a_known_parent_does_not_supply_the_origin_of_an_unknown_inline_folder() {
    let alpha = SessionKey::new("alpha", ID);
    let beta = SessionKey::new("beta", &child_id(ID, "child-call"));
    let (mut root, own) = derive(
        Folder::for_session(&alpha, "".into()),
        &journal(
            ID,
            Some((&beta.machine, &beta.id)),
            "credentials",
            CONNECTION,
        ),
        false,
    );
    let (_, unknown) = derive(
        Folder::new(Arc::clone(&beta.id)),
        &journal(&beta.id, None, "credentials", CONNECTION),
        false,
    );
    root.inline_child(child(&own), true);
    assert_eq!(root.take_actions(), [ChildAction::Follow(beta.clone())]);
    root.child_snapshot(&beta, &unknown);
    let combined = root.snapshot(Duration::ZERO);
    let body = &end(&unknown).body;
    let row = combined
        .rows
        .iter()
        .find(|r| Arc::ptr_eq(&r.body, body))
        .expect("unknown child body shared");
    let RowBody::TurnEnd(e) = &*row.body else {
        panic!("end");
    };
    assert_eq!(e.missing_key.as_deref(), Some(CONNECTION));
    assert_eq!(e.missing_key_machine, None);
}

#[test]
fn an_incremental_credential_end_reaches_both_already_open_inline_levels_without_restarting() {
    let alpha = SessionKey::new("alpha", ID);
    let beta = SessionKey::new("beta", &child_id(ID, "child-call"));
    let gamma = SessionKey::new("gamma", &child_id(&beta.id, "child-call"));
    let (mut root, root_own) = derive(
        Folder::for_session(&alpha, "".into()),
        &journal(
            ID,
            Some((&beta.machine, &beta.id)),
            "credentials",
            CONNECTION,
        ),
        false,
    );
    let (mut middle, middle_own) = derive(
        Folder::for_session(&beta, "".into()),
        &journal(
            &beta.id,
            Some((&gamma.machine, &gamma.id)),
            "credentials",
            CONNECTION,
        ),
        false,
    );
    let events = journal(&gamma.id, None, "credentials", CONNECTION);
    let mut leaf = Folder::for_session(&gamma, "".into());
    leaf.apply(
        events[..events.len() - 1]
            .iter()
            .cloned()
            .map(|e| Signal::Event(Box::new(e))),
    );
    let prefix = Arc::new(leaf.snapshot(Duration::ZERO));
    assert!(
        !prefix
            .rows
            .iter()
            .any(|r| matches!(&*r.body, RowBody::TurnEnd(_)))
    );
    middle.inline_child(child(&middle_own), true);
    assert_eq!(middle.take_actions(), [ChildAction::Follow(gamma.clone())]);
    middle.child_snapshot(&gamma, &prefix);
    let middle_open = Arc::new(middle.snapshot(Duration::ZERO));
    root.inline_child(child(&root_own), true);
    assert_eq!(root.take_actions(), [ChildAction::Follow(beta.clone())]);
    root.child_snapshot(&beta, &middle_open);
    let before = root.snapshot(Duration::ZERO);
    assert_eq!(
        before
            .rows
            .iter()
            .filter(|r| matches!(&*r.body, RowBody::TurnEnd(_)))
            .count(),
        2
    );
    leaf.apply([Signal::Event(Box::new(
        events.last().expect("credential end").clone(),
    ))]);
    let leaf_end = Arc::new(leaf.snapshot(Duration::ZERO));
    assert!(!leaf_end.full);
    let original = end(&leaf_end);
    assert_origin(original, &gamma);
    middle.child_snapshot(&gamma, &leaf_end);
    let middle_new = Arc::new(middle.snapshot(Duration::ZERO));
    let nested = middle_new
        .rows
        .iter()
        .find(|r| Arc::ptr_eq(&r.body, &original.body))
        .expect("new gamma body in beta");
    root.child_snapshot(&beta, &middle_new);
    let after = root.snapshot(Duration::ZERO);
    assert!(after.generation > before.generation);
    assert_eq!(
        after
            .rows
            .iter()
            .filter(|r| matches!(&*r.body, RowBody::TurnEnd(_)))
            .count(),
        3
    );
    let row = after
        .rows
        .iter()
        .find(|r| Arc::ptr_eq(&r.body, &original.body))
        .expect("new gamma body in alpha");
    assert_origin(row, &gamma);
    assert_eq!(row.rev, original.rev);
    assert_ne!(row.id, original.id);
    assert_ne!(row.id, nested.id);
    assert_eq!(root.take_actions(), []);
    assert_eq!(middle.take_actions(), []);
    assert_eq!(leaf.take_actions(), []);
}
