use super::*;
use crate::{Arc, Config, ErrorCode, Manager, Settings, fs, json, new_id, text};
use std::{collections::BTreeMap, path::PathBuf, sync::Barrier, thread};

struct Fixture {
    root: PathBuf,
    manager: Manager,
    session: Arc<Session>,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("ev-root-ledger-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let mut config = Config::new(root.join("sessions"));
        config.config_directory = root.join("home");
        config.user_home = root.clone();
        config.provider = Arc::new(ev_provider::Factory {
            home: root.join("home"),
            codex_home: root.join("codex"),
            environment: BTreeMap::new(),
            version: "test".into(),
        });
        let manager = Manager::open(config).unwrap();
        let session = manager
            .create(
                &new_id(),
                root.to_str().unwrap(),
                vec![],
                Settings {
                    provider: "test".into(),
                    permissions: "full-access".into(),
                    ..Settings::default()
                },
                None,
            )
            .unwrap();
        Self {
            root,
            manager,
            session,
        }
    }
    fn request(&self, call: &str, limit: Option<u32>) -> AdmissionRequest {
        request(text(&self.session.info(), "id"), call, limit)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.manager.shutdown().unwrap();
        fs::remove_dir_all(&self.root).unwrap();
    }
}
fn request(parent: &str, call: &str, limit: Option<u32>) -> AdmissionRequest {
    AdmissionRequest {
        parent: PeerAddress {
            session: parent.into(),
            machine: String::new(),
        },
        child: PeerAddress {
            session: ev_protocol::child_id(parent, call),
            machine: String::new(),
        },
        call: call.into(),
        max_active_subagents: limit,
    }
}
fn record(session: &Session, kind: &str, key: &str, value: Value) {
    session
        .append(
            &mut lock(&session.inner),
            kind,
            key,
            value,
            AppendClass::Normal,
        )
        .unwrap();
}
fn start(session: &Session, call: &str, machine: &str) -> (PeerAddress, Value) {
    let child = PeerAddress {
        session: ev_protocol::child_id(text(&session.info(), "id"), call),
        machine: machine.into(),
    };
    let intent = json!({"action":"start","child":child.session,"call":call,"machine":machine,
        "task":"original task","cwd":"/tmp","permissions":"full-access","status":"starting",
        "source_machine":"original-parent-route","provider":"test","model":"original-model","effort":"high"});
    record(session, "delegation", "delegation", intent.clone());
    (child, intent)
}
fn budget_events(session: &Session) -> usize {
    session
        .events()
        .iter()
        .filter(|e| e["type"] == "delegation.budget")
        .count()
}

#[test]
fn admission_is_one_durable_decision_and_retry_never_reapplies_an_old_limit() {
    let fixture = Fixture::new();
    let session = &fixture.session;
    assert_eq!(session.subagent_budget_snapshot().unwrap().limit, 50);
    let first = fixture.request("first", Some(1));
    let admitted = session.admit_subagent(&first).unwrap().unwrap();
    let lower = fixture.request("lower", Some(1));
    let refused = session.admit_subagent(&lower).unwrap().unwrap();
    assert_eq!(refused.decision, "refused");
    let raise = fixture.request("raise", Some(75));
    session.admit_subagent(&raise).unwrap().unwrap();
    let before = session.events();
    assert_eq!(session.admit_subagent(&first).unwrap().unwrap(), admitted);
    assert_eq!(session.admit_subagent(&lower).unwrap().unwrap(), refused);
    assert_eq!(session.events(), before);
    let ledger = session.subagent_budget_snapshot().unwrap();
    assert_eq!(ledger.limit, 75);
    assert_eq!(ledger.active(), 2);
    let replay = crate::durable_state(&lock(&session.inner).journal).unwrap();
    assert_eq!(ledger, replay.view.subagent_budget);
    assert_eq!(budget_events(session), 3);
    let disk = fs::read(fixture.manager.path(text(&session.info(), "id"))).unwrap();
    let lines: Vec<_> = disk
        .split(|b| *b == b'\n')
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_slice::<Value>(line).unwrap())
        .collect();
    assert_eq!(
        lines
            .iter()
            .filter(|line| line["type"] == "delegation.budget")
            .count(),
        3
    );
}

#[test]
fn retries_require_immutable_routes_call_and_budget_metadata() {
    let fixture = Fixture::new();
    let original = fixture.request("first", Some(1));
    fixture.session.admit_subagent(&original).unwrap().unwrap();
    let mut changed_parent = original.clone();
    changed_parent.parent.machine = "elsewhere".into();
    let mut changed_child = original.clone();
    changed_child.child.machine = "elsewhere".into();
    let mut changed_call = original.clone();
    changed_call.call = "other".into();
    let mut changed_limit = original.clone();
    changed_limit.max_active_subagents = None;
    let before = fixture.session.events();
    for changed in [changed_parent, changed_child, changed_call, changed_limit] {
        assert_eq!(
            fixture.session.admit_subagent(&changed).unwrap_err().code,
            ErrorCode::Conflict
        );
    }
    assert_eq!(fixture.session.events(), before);
}

#[test]
fn a_late_admission_cannot_change_the_budget_after_local_stop() {
    let fixture = Fixture::new();
    let session = &fixture.session;
    let mut request = fixture.request("worker", Some(1));
    request.child.machine = "far".into();
    let child = &request.child.session;
    record(
        session,
        "delegation",
        "delegation",
        json!({"action":"start","child":child,"call":"worker","machine":"far","task":"wait","permissions":"full-access","status":"starting","tree_budget":true,"max_active_subagents":1,"remote_launch":"pending"}),
    );
    record(
        session,
        "delegation",
        "delegation",
        json!({"action":"update","child":child,"status":"starting","remote_reservation_ready":true}),
    );
    session
        .stop_child(
            child,
            true,
            &crate::AtomicBool::new(false),
            &std::time::Instant::now,
        )
        .unwrap();

    // resume an admission that validated the binding before Stop won the owner lock.
    let before = session.subagent_budget_snapshot().unwrap();
    assert_eq!(
        session.admit_subagent(&request).unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(session.subagent_budget_snapshot().unwrap(), before);
}

#[test]
fn siblings_racing_for_the_last_slot_share_the_root_owner() {
    let fixture = Fixture::new();
    let barrier = Arc::new(Barrier::new(3));
    let mut workers = Vec::new();
    for parent in ["b".repeat(32), "c".repeat(32)] {
        let session = fixture.session.clone();
        let barrier = barrier.clone();
        workers.push(thread::spawn(move || {
            // these are already-validated descendants at this primitive boundary.
            let request = request(&parent, "same-call", Some(1));
            barrier.wait();
            session.admit_subagent(&request).unwrap().unwrap()
        }));
    }
    barrier.wait();
    let decisions: Vec<_> = workers
        .into_iter()
        .map(|worker| worker.join().unwrap())
        .collect();
    assert_eq!(
        decisions
            .iter()
            .filter(|slot| slot.decision == "admitted")
            .count(),
        1
    );
    assert_eq!(
        decisions
            .iter()
            .filter(|slot| slot.decision == "refused")
            .count(),
        1
    );
    assert_ne!(decisions[0].child.session, decisions[1].child.session);
    assert_eq!(
        fixture.session.subagent_budget_snapshot().unwrap().active(),
        1
    );
    assert_eq!(budget_events(&fixture.session), 2);
}

#[test]
fn only_matching_admitted_slots_release_and_retries_remain_released() {
    let fixture = Fixture::new();
    let request = fixture.request("first", Some(1));
    let admitted = fixture.session.admit_subagent(&request).unwrap().unwrap();
    let refusal = fixture
        .session
        .admit_subagent(&fixture.request("second", None))
        .unwrap()
        .unwrap();
    assert!(fixture.session.release_verified_subagent(&refusal).is_err());
    let mut unknown = admitted.clone();
    unknown.child.session = "d".repeat(32);
    assert!(fixture.session.release_verified_subagent(&unknown).is_err());
    let mut mismatched = admitted.clone();
    mismatched.max_active_subagents = Some(2);
    assert_eq!(
        fixture
            .session
            .release_verified_subagent(&mismatched)
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    let released = fixture
        .session
        .release_verified_subagent(&admitted)
        .unwrap();
    assert_eq!(released.decision, "released");
    let before = fixture.session.events();
    assert_eq!(
        fixture
            .session
            .release_verified_subagent(&admitted)
            .unwrap(),
        released
    );
    assert_eq!(
        fixture.session.admit_subagent(&request).unwrap().unwrap(),
        released
    );
    assert_eq!(fixture.session.events(), before);
    assert_eq!(
        fixture.session.subagent_budget_snapshot().unwrap().active(),
        0
    );
    assert_eq!(
        fixture
            .session
            .subagent_budget_snapshot()
            .unwrap()
            .reservations
            .len(),
        2
    );
}

#[test]
fn failed_admission_append_never_publishes_a_limit_or_decision() {
    let fixture = Fixture::new();
    let session = &fixture.session;
    let path = fixture.manager.path(text(&session.info(), "id"));
    let before = fs::read(&path).unwrap();
    let original_size = {
        let mut owner = lock(&session.inner);
        let size = owner.journal.size;
        owner.journal.size = crate::journal::MAX_LOG_BYTES;
        size
    };
    let request = fixture.request("first", Some(1));
    assert_eq!(
        session.admit_subagent(&request).unwrap_err().code,
        ErrorCode::Conflict
    );
    assert_eq!(
        session.subagent_budget_snapshot().unwrap(),
        SubagentBudget::default()
    );
    assert_eq!(fs::read(&path).unwrap(), before);
    lock(&session.inner).journal.size = original_size;
    assert_eq!(
        session.admit_subagent(&request).unwrap().unwrap().decision,
        "admitted"
    );
}

#[test]
fn invalid_new_admission_does_not_change_the_ledger() {
    let fixture = Fixture::new();
    let zero = fixture.request("zero", Some(0));
    let mut invalid_parent = fixture.request("bad-parent", Some(1));
    invalid_parent.parent.session = "not-a-session".into();
    invalid_parent.child.session =
        ev_protocol::child_id(&invalid_parent.parent.session, &invalid_parent.call);
    let mut invalid_route = fixture.request("bad-route", Some(1));
    invalid_route.child.machine = "bad/route".into();
    let mut invalid_child = fixture.request("bad-child", Some(1));
    invalid_child.child.session = "b".repeat(32);
    let before = fixture.session.events();
    for invalid in [zero, invalid_parent, invalid_route, invalid_child] {
        assert_eq!(
            fixture.session.admit_subagent(&invalid).unwrap_err().code,
            ErrorCode::Invalid
        );
    }
    assert_eq!(fixture.session.events(), before);
    assert_eq!(
        fixture.session.subagent_budget_snapshot().unwrap(),
        SubagentBudget::default()
    );
}

#[test]
fn release_can_use_finalization_headroom_without_reapplying_the_limit() {
    let fixture = Fixture::new();
    let admitted = fixture
        .session
        .admit_subagent(&fixture.request("first", Some(1)))
        .unwrap()
        .unwrap();
    fixture
        .session
        .admit_subagent(&fixture.request("raise", Some(75)))
        .unwrap()
        .unwrap();
    let original_size = {
        let mut owner = lock(&fixture.session.inner);
        let size = owner.journal.size;
        owner.journal.size = crate::journal::MAX_LOG_BYTES;
        size
    };
    let before = lock(&fixture.session.inner).journal.size;
    fixture
        .session
        .release_verified_subagent(&admitted)
        .unwrap();
    let delta = lock(&fixture.session.inner).journal.size - before;
    lock(&fixture.session.inner).journal.size = original_size + delta;
    let ledger = fixture.session.subagent_budget_snapshot().unwrap();
    assert_eq!(ledger.limit, 75);
    assert_eq!(ledger.active(), 1);
}

#[test]
fn root_restart_replays_all_decisions_and_uncertain_members_stay_counted() {
    let fixture = Fixture::new();
    let first = fixture.request("uncertain", Some(1));
    let admitted = fixture.session.admit_subagent(&first).unwrap().unwrap();
    let refused_request = fixture.request("refused", None);
    let refused = fixture
        .session
        .admit_subagent(&refused_request)
        .unwrap()
        .unwrap();
    let ledger = fixture.session.subagent_budget_snapshot().unwrap();
    let id = text(&fixture.session.info(), "id").to_owned();
    fixture.manager.shutdown().unwrap();
    let mut config = (*fixture.manager.config).clone();
    config.bugs = None;
    let reloaded_manager = Manager::open(config).unwrap();
    let reloaded = reloaded_manager.get(&id).unwrap();
    assert_eq!(reloaded.subagent_budget_snapshot().unwrap(), ledger);
    assert_eq!(reloaded.admit_subagent(&first).unwrap().unwrap(), admitted);
    assert_eq!(
        reloaded.admit_subagent(&refused_request).unwrap().unwrap(),
        refused
    );
    assert_eq!(reloaded.subagent_budget_snapshot().unwrap().active(), 1);
    reloaded_manager.shutdown().unwrap();
}

#[test]
fn direct_binding_uses_complete_journal_intent_and_retains_uncertainty_history() {
    let fixture = Fixture::new();
    let (oldest, intent) = start(&fixture.session, "oldest", "remote");
    record(
        &fixture.session,
        "delegation",
        "delegation",
        json!({
        "action":"update","child":oldest.session,"status":"unreachable","text":"timeout"}),
    );
    record(
        &fixture.session,
        "delegation",
        "delegation",
        json!({
        "action":"update","child":oldest.session,"status":ev_protocol::TURN_FAILED,"text":"later failure"}),
    );
    for n in 0..25 {
        start(&fixture.session, &format!("newer-{n}"), "");
    }
    let binding = fixture
        .session
        .direct_delegation_binding(&oldest, "oldest")
        .unwrap()
        .unwrap();
    assert_eq!(binding.address.session, text(&fixture.session.info(), "id"));
    assert_eq!(binding.address.machine, "");
    assert!(binding.parent.is_none());
    assert_eq!(binding.intent, intent);
    assert_eq!(binding.child.call, "oldest");
    assert_eq!(binding.child.machine, "remote");
    assert_eq!(binding.child.status, ev_protocol::TURN_FAILED);
    assert!(binding.had_unreachable);
    assert!(
        fixture
            .session
            .direct_delegation_binding(&oldest, "wrong-call")
            .unwrap()
            .is_none()
    );
    let wrong_route = PeerAddress {
        machine: "elsewhere".into(),
        ..oldest.clone()
    };
    assert!(
        fixture
            .session
            .direct_delegation_binding(&wrong_route, "oldest")
            .unwrap()
            .is_none()
    );
    let missing = PeerAddress {
        session: "e".repeat(32),
        machine: String::new(),
    };
    assert!(
        fixture
            .session
            .direct_delegation_binding(&missing, "missing")
            .unwrap()
            .is_none()
    );
    let newest = PeerAddress {
        session: ev_protocol::child_id(&binding.address.session, "newer-24"),
        machine: String::new(),
    };
    assert!(
        !fixture
            .session
            .direct_delegation_binding(&newest, "newer-24")
            .unwrap()
            .unwrap()
            .had_unreachable
    );
}

#[test]
fn child_cannot_own_a_ledger_but_binding_reports_its_own_parent() {
    let fixture = Fixture::new();
    let parent = Parent {
        session: "b".repeat(32),
        machine: "parent-route".into(),
        call: "child".into(),
    };
    let child_id = ev_protocol::child_id(&parent.session, &parent.call);
    let child = fixture
        .manager
        .create(
            &child_id,
            fixture.root.to_str().unwrap(),
            vec![],
            Settings {
                provider: "test".into(),
                permissions: "full-access".into(),
                ..Settings::default()
            },
            Some(parent.clone()),
        )
        .unwrap();
    let request = request(&child_id, "grandchild", None);
    assert!(child.admit_subagent(&request).is_err());
    assert!(child.subagent_budget_snapshot().is_err());
    assert!(
        child
            .release_verified_subagent(&reservation(&request, "admitted"))
            .is_err()
    );
    let (grandchild, _) = start(&child, "grandchild", "");
    let binding = child
        .direct_delegation_binding(&grandchild, "grandchild")
        .unwrap()
        .unwrap();
    assert_eq!(binding.parent, Some(parent));
    assert_eq!(binding.address.session, child_id);
}

#[test]
fn independent_fork_starts_with_a_fresh_root_budget() {
    let fixture = Fixture::new();
    fixture
        .session
        .admit_subagent(&fixture.request("source-member", Some(2)))
        .unwrap()
        .unwrap();
    record(
        &fixture.session,
        "turn.start",
        "turn_start",
        json!({"id":"source-turn"}),
    );
    record(
        &fixture.session,
        "message",
        "message",
        json!({"role":"assistant","text":"fork here"}),
    );
    let boundary = lock(&fixture.session.inner).state.last_seq;
    let source_id = text(&fixture.session.info(), "id").to_owned();
    let fork = fixture
        .manager
        .fork(&source_id, &new_id(), boundary)
        .unwrap();
    assert_eq!(
        fork.subagent_budget_snapshot().unwrap(),
        SubagentBudget::default()
    );
    assert_eq!(budget_events(&fork), 0);
    let request = request(text(&fork.info(), "id"), "fork-member", None);
    assert_eq!(
        fork.admit_subagent(&request).unwrap().unwrap().decision,
        "admitted"
    );
    assert_eq!(
        fixture.session.subagent_budget_snapshot().unwrap().active(),
        1
    );
    assert_eq!(fixture.session.subagent_budget_snapshot().unwrap().limit, 2);
}

#[test]
fn root_close_and_new_reservation_share_the_same_owner_fence() {
    for _ in 0..10 {
        let fixture = Fixture::new();
        let request = fixture.request("race-close", None);
        let barrier = Arc::new(Barrier::new(2));
        let root = fixture.session.clone();
        let start = barrier.clone();
        let admit = thread::spawn(move || {
            start.wait();
            root.admit_subagent(&request)
        });
        barrier.wait();
        let closed = fixture.session.close("owner");
        let admitted = admit
            .join()
            .unwrap()
            .is_ok_and(|decision| decision.is_some());
        assert_ne!(
            closed.is_ok(),
            admitted,
            "close and fresh admission must be mutually exclusive"
        );
        if admitted {
            let owner = lock(&fixture.session.inner);
            assert!(!owner.closing && !owner.stopping && !owner.state.closed);
            assert_eq!(owner.state.view.subagent_budget.active(), 1);
        }
    }
}

#[test]
fn closed_authority_returns_no_admission_only_without_a_prior_decision() {
    let fixture = Fixture::new();
    let admitted_request = fixture.request("admitted", Some(1));
    let admitted = fixture
        .session
        .admit_subagent(&admitted_request)
        .unwrap()
        .unwrap();
    let refused_request = fixture.request("refused", None);
    let refused = fixture
        .session
        .admit_subagent(&refused_request)
        .unwrap()
        .unwrap();
    let released_request = fixture.request("released", Some(2));
    let released = fixture
        .session
        .admit_subagent(&released_request)
        .unwrap()
        .unwrap();
    let released = fixture
        .session
        .release_verified_subagent(&released)
        .unwrap();
    // old closed roots can still contain unresolved prior decisions.
    record(&fixture.session, "close", "close", json!({}));
    let before = fixture.session.events();
    for (request, expected) in [
        (admitted_request, admitted),
        (refused_request, refused),
        (released_request, released),
    ] {
        assert_eq!(
            fixture.session.admit_subagent(&request).unwrap(),
            Some(expected)
        );
    }
    assert_eq!(
        fixture
            .session
            .admit_subagent(&fixture.request("new", Some(90)))
            .unwrap(),
        None
    );
    assert_eq!(fixture.session.events(), before);
    assert_eq!(fixture.session.subagent_budget_snapshot().unwrap().limit, 2);
}

#[test]
fn transient_closing_or_shutdown_is_not_definitive_no_admission() {
    let fixture = Fixture::new();
    let request = fixture.request("new", None);
    for closing in [false, true] {
        {
            let mut owner = lock(&fixture.session.inner);
            owner.closing = closing;
            owner.stopping = !closing;
        }
        assert_eq!(
            fixture.session.admit_subagent(&request).unwrap_err().code,
            ErrorCode::Closed
        );
    }
    let mut owner = lock(&fixture.session.inner);
    owner.closing = false;
    owner.stopping = false;
}
