use super::*;
use crate::{Manager, new_id};
use std::io::Write as _;
use std::path::PathBuf;

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn append(s: &Session, owner: &mut Inner, kind: &str, key: &str, payload: Value) {
    s.append(owner, kind, key, payload, AppendClass::Normal)
        .unwrap();
}

fn fixture(
    budget: u32,
    used: u32,
    token_budget: u32,
) -> (Scratch, Manager, Arc<Session>, GoalExtend) {
    let root = Scratch(std::env::temp_dir().join(format!("ev-goal-extension-{}", new_id())));
    std::fs::create_dir(&root.0).unwrap();
    let manager = Manager::open(crate::tests::private_config(root.0.join("sessions"))).unwrap();
    let s = manager
        .create_raw(
            json!({"id":new_id(),"cwd":root.0,"settings":{"provider":"unconfigured-goal-test","permissions":"read-only"}}),
            Vec::new(),
        )
        .unwrap();
    let goal_id = new_id();
    let mut owner = lock(&s.inner);
    append(
        &s,
        &mut owner,
        "goal",
        "goal",
        json!({"action":"set","id":goal_id,"objective":"Verify fixture","budget":budget,"token_budget":token_budget}),
    );
    for _ in 0..used {
        let id = new_id();
        append(&s, &mut owner, "turn.start", "turn_start", json!({"id":id}));
        append(
            &s,
            &mut owner,
            "turn.end",
            "turn_end",
            json!({"id":id,"status":"done","goal":goal_id,"usage":{"input_tokens":1}}),
        );
    }
    s.check_goal_limits(&mut owner, &Value::Null).unwrap();
    let request = GoalExtend {
        goal_id,
        revision: goal_revision(&owner),
        additional_turns: 4,
        operation_id: new_id(),
    };
    drop(owner);
    (root, manager, s, request)
}

fn refused(s: &Arc<Session>, request: &GoalExtend, reason: GoalExtendReason) {
    let before = s.events();
    let controller = s.info()["controller"].clone();
    let error = s.extend_goal("fixture", request).unwrap_err();
    assert_eq!(error.reason, Some(reason.as_str()), "{error}");
    assert_eq!(s.events(), before);
    assert_eq!(s.info()["controller"], controller);
}

#[test]
fn goal_extension_respects_cap_range_tokens_and_target() {
    let (_root, manager, s, mut request) = fixture(99, 99, 0);
    refused(&s, &request, GoalExtendTurnsOutOfRange);
    request.additional_turns = u32::MAX;
    refused(&s, &request, GoalExtendTurnsOutOfRange);
    request.additional_turns = 1;
    let mut stale = request.clone();
    stale.revision -= 1;
    refused(&s, &stale, GoalExtendStale);
    assert_eq!(
        s.extend_goal("fixture", &request).unwrap().1.turn_limit,
        100
    );
    manager.shutdown().unwrap();
    for (budget, used, tokens, reason) in [
        (100, 100, 0, GoalExtendMaxBudget),
        (8, 8, 8, GoalExtendTokenCeiling),
        (8, 3, 3, GoalExtendTokenCeiling),
    ] {
        let (_root, manager, s, request) = fixture(budget, used, tokens);
        s.claim("other").unwrap();
        assert_eq!(
            s.goal_extension_preview().unwrap().eligibility,
            GoalExtensionEligibility::Refused { reason }
        );
        if reason == GoalExtendMaxBudget {
            s.claim("fixture").unwrap();
        }
        refused(&s, &request, reason);
        manager.shutdown().unwrap();
    }
}

#[test]
fn goal_extension_refuses_in_turn_token_stop_and_busy_work() {
    let (_root, manager, s, request) = fixture(8, 0, 5);
    let turn = new_id();
    {
        let mut owner = lock(&s.inner);
        append(
            &s,
            &mut owner,
            "turn.start",
            "turn_start",
            json!({"id":turn}),
        );
        owner.turn_goal = Some(request.goal_id.clone());
    }
    assert!(
        s.limit_goal_tokens(ev_protocol::model::Usage {
            input_tokens: 5,
            ..Default::default()
        })
        .unwrap()
    );
    let mut request = request;
    request.revision = goal_revision(&lock(&s.inner));
    refused(&s, &request, GoalExtendTokenCeiling);
    manager.shutdown().unwrap();

    let (_root, manager, s, request) = fixture(1, 1, 0);
    let input = new_id();
    {
        let mut owner = lock(&s.inner);
        append(
            &s,
            &mut owner,
            "input",
            "input",
            json!({"id":input,"mode":"queue","text":"other"}),
        );
    }
    refused(&s, &request, GoalExtendBusy);
    let mut collision = request.clone();
    collision.operation_id = input;
    refused(&s, &collision, GoalExtendOperationReused);
    {
        let mut owner = lock(&s.inner);
        s.discard_pending(&mut owner, "fixture").unwrap();
        append(
            &s,
            &mut owner,
            "turn.start",
            "turn_start",
            json!({"id":turn}),
        );
    }
    refused(&s, &request, GoalExtendBusy);
    {
        let mut owner = lock(&s.inner);
        append(
            &s,
            &mut owner,
            "delegation",
            "delegation",
            json!({"action":"start","child":ev_protocol::child_id(&s.id(), "call_d"),"call":"call_d","task":"look","permissions":"read-only","status":"starting"}),
        );
        append(
            &s,
            &mut owner,
            "turn.end",
            "turn_end",
            json!({"id":turn,"status":"done"}),
        );
    }
    refused(&s, &request, GoalExtendBusy);
    manager.shutdown().unwrap();
}

#[test]
fn goal_extension_retry_repairs_only_its_exact_pending_write() {
    for sync in [false, true] {
        let (_root, manager, s, request) = fixture(8, 8, 0);
        let before = s.events();
        {
            let mut owner = lock(&s.inner);
            if sync {
                owner.journal.fail_next_sync();
            } else {
                owner.journal.fail_next_write_after(64);
            }
        }
        assert!(s.extend_goal("fixture", &request).is_err());
        let mut wrong = request.clone();
        wrong.additional_turns += 1;
        refused(&s, &wrong, GoalExtendOperationReused);
        wrong.operation_id = new_id();
        assert!(s.extend_goal("fixture", &wrong).is_err());
        assert!(
            s.submit(
                "fixture",
                ev_protocol::Input {
                    id: new_id(),
                    mode: "queue".into(),
                    text: "unrelated work".into(),
                    ..ev_protocol::Input::default()
                }
            )
            .is_err()
        );
        assert_eq!(s.events(), before);
        let receipt = s.extend_goal("fixture", &request).unwrap();
        assert_eq!(s.extend_goal("fixture", &request).unwrap(), receipt);
        assert_eq!(count(&s), 1);
        manager.shutdown().unwrap();
    }
}

fn count(s: &Session) -> usize {
    s.events()
        .iter()
        .filter(|e| e["input"]["goal_extension"].is_object())
        .count()
}

#[test]
fn goal_extension_racing_reviewers_and_lost_reply_after_restart() {
    let (root, manager, s, request) = fixture(8, 8, 0);
    let mut other = request.clone();
    other.operation_id = new_id();
    let (one, two) = std::thread::scope(|scope| {
        let one = scope.spawn(|| s.extend_goal("fixture", &request));
        let two = s.extend_goal("fixture", &other);
        (one.join().unwrap(), two)
    });
    let (winner, receipt, loser) = match (one, two) {
        (Ok(receipt), Err(loser)) => (request, receipt, loser),
        (Err(loser), Ok(receipt)) => (other, receipt, loser),
        result => panic!("expected one acceptance: {result:?}"),
    };
    assert_eq!(loser.reason, Some(GoalExtendStale.as_str()));
    let id = s.id();
    assert_eq!(s.extend_goal("fixture", &winner).unwrap(), receipt);
    assert_eq!(count(&s), 1);
    manager.shutdown().unwrap();
    drop(s);
    drop(manager);
    let manager = Manager::open(crate::tests::private_config(root.0.join("sessions"))).unwrap();
    let s = manager.get(&id).unwrap();
    s.claim("fixture").unwrap();
    s.goal("fixture", json!({"action":"clear"})).unwrap();
    let before = s.events();
    assert_eq!(s.extend_goal("another-client", &winner).unwrap(), receipt);
    assert_eq!(s.events(), before);
    let mut stale = winner.clone();
    stale.operation_id = new_id();
    refused(&s, &stale, GoalExtendStale);
    let mut altered = winner;
    altered.additional_turns += 1;
    refused(&s, &altered, GoalExtendOperationReused);
    manager.shutdown().unwrap();
}

#[test]
fn goal_extension_torn_record_or_full_receipt_on_reopen() {
    for complete in [false, true] {
        let (root, manager, s, request) = fixture(8, 8, 0);
        let event = Session::next_event(
            &lock(&s.inner),
            "input",
            "input",
            json!({
                "id":request.operation_id,"mode":"queue","from":"goal","text":"fixture continuation",
                "goal_extension":{"goal_id":request.goal_id,"revision":request.revision,"additional_turns":4,"turn_limit":12}
            }),
        );
        let encoded = crate::journal::encode(&event).unwrap();
        let id = s.id();
        let path = manager.path(&id);
        manager.shutdown().unwrap();
        drop(s);
        drop(manager);
        let n = if complete {
            encoded.len()
        } else {
            encoded.len() - 1
        };
        std::fs::OpenOptions::new()
            .append(true)
            .open(path)
            .unwrap()
            .write_all(&encoded[..n])
            .unwrap();
        let manager = Manager::open(crate::tests::private_config(root.0.join("sessions"))).unwrap();
        let s = manager.get(&id).unwrap();
        let before = s.info();
        assert_eq!(before["queued"], 0);
        if complete {
            assert_eq!(before["goal"]["budget"], 12);
            assert_eq!(before["goal"]["status"], "paused");
            assert_eq!(
                s.extend_goal("fixture", &request).unwrap().0,
                event["seq"].as_u64().unwrap()
            );
            assert_eq!(s.last_seq(), before["last_seq"].as_u64().unwrap());
        } else {
            assert_eq!(before["goal"]["budget"], 8);
            assert_eq!(before["goal"]["status"], "budget_limited");
            assert_eq!(count(&s), 0);
            s.extend_goal("fixture", &request).unwrap();
        }
        assert_eq!(count(&s), 1);
        manager.shutdown().unwrap();
    }
}
