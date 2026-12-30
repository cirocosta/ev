use super::*;
use crate::{
    AppendClass, Arc, Config, Input, Manager, Mutex, Parent, RemoteChildren, RemoteHandle,
    Settings, Value, fs, json, new_id,
};
use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
};

#[derive(Default)]
struct Machines {
    managers: Mutex<HashMap<String, Manager>>,
    offline: Mutex<HashSet<String>>,
    identities: Mutex<HashMap<(String, String), CoordinationIdentity>>,
    calls: Mutex<Vec<(String, String)>>,
    task_not_found: AtomicBool,
    reserve_closed: AtomicBool,
    slow_session: Mutex<Option<String>>,
    root_owner: Mutex<std::sync::Weak<Session>>,
}
impl RemoteChildren for Machines {
    fn coordinate(
        &self,
        machine: &str,
        session: &str,
        request: &Request,
        timeout: Duration,
        cancel: &AtomicBool,
    ) -> Result<Response> {
        assert!(timeout <= HOP_TIMEOUT && !timeout.is_zero());
        if let Some(root) = lock(&self.root_owner).upgrade() {
            assert!(
                root.inner.try_lock().is_ok(),
                "remote work held the root owner lock"
            );
        }
        if cancel.load(Ordering::Acquire) || lock(&self.offline).contains(machine) {
            return Err(SessionError::unavailable("test machine unreachable"));
        }
        lock(&self.calls).push((machine.into(), session.into()));
        if lock(&self.slow_session).as_deref() == Some(session) {
            std::thread::sleep(timeout);
            return Err(SessionError::unavailable(
                "test transport deadline exceeded",
            ));
        }
        if matches!(request, Request::Reserve { .. }) && self.reserve_closed.load(Ordering::Acquire)
        {
            return Err(SessionError::closed());
        }
        if matches!(request, Request::Task { .. }) && self.task_not_found.load(Ordering::Acquire) {
            return Err(SessionError::not_found());
        }
        if matches!(request, Request::Identity {})
            && let Some(identity) = lock(&self.identities)
                .get(&(machine.into(), session.into()))
                .cloned()
        {
            return Ok(Response::Identity(identity));
        }
        let manager = lock(&self.managers)
            .get(machine)
            .cloned()
            .ok_or_else(|| SessionError::unavailable("no test machine"))?;
        manager.coordinate(session, request.clone(), cancel)
    }
    fn models(&self, _: &str, _: &AtomicBool) -> Result<Value> {
        unreachable!()
    }
    fn launch(&self, _: &str, _: Value, _: Input, _: &AtomicBool) -> Result<RemoteHandle> {
        unreachable!()
    }
    fn observe(&self, _: &RemoteHandle, _: &AtomicBool) -> Result<Value> {
        unreachable!()
    }
    fn stop(&self, _: &RemoteHandle, _: &AtomicBool) -> Result<()> {
        unreachable!()
    }
    fn machines(&self, _: &AtomicBool) -> Result<Value> {
        unreachable!()
    }
}
struct Fixture {
    directory: PathBuf,
    machines: Arc<Machines>,
    near: Manager,
    far: Manager,
    root: Arc<Session>,
}
fn settings() -> Settings {
    Settings {
        provider: "test".into(),
        ..Default::default()
    }
}

#[cfg(feature = "perf")]
#[test]
#[ignore = "manual scoped allocation comparison; run on one test thread"]
fn warm_identity_work_does_not_grow_with_message_history() {
    use crate::perf::{self, Mix, Timer};

    let root = perf::scratch("coordination-identity");
    let directory = root.join("sessions");
    fs::create_dir_all(&directory).unwrap();
    let mut measured = Vec::new();
    for events in [1000, 10_000] {
        let id = perf::id(events as u64);
        let records = perf::journal(&id, root.to_str().unwrap(), events, Mix::Real);
        perf::write(&directory, &id, &perf::encode(&records));
        drop(records);
        for loaded in [false, true] {
            let mut config = Config::new(directory.clone());
            config.config_directory = root.join("home");
            config.user_home = root.clone();
            let manager = Manager::open(config).unwrap();
            let session = loaded.then(|| manager.get(&id).unwrap());
            let cancel = cancel();
            manager
                .coordinate(&id, Request::Identity {}, &cancel)
                .unwrap();
            let timer = Timer::start();
            for _ in 0..3 {
                let Response::Identity(identity) = manager
                    .coordinate(&id, Request::Identity {}, &cancel)
                    .unwrap()
                else {
                    panic!("identity response");
                };
                assert_eq!(identity.address.session, id);
            }
            let sample = timer.stop();
            println!(
                "coordination identity loaded={loaded} events={events}: {:?}, {} allocations, {} bytes for three warm reads",
                sample.elapsed, sample.alloc.allocs, sample.alloc.bytes
            );
            measured.push((loaded, events, sample.alloc));
            drop(session);
            manager.shutdown().unwrap();
        }
    }
    fs::remove_dir_all(root).unwrap();
    for loaded in [false, true] {
        let short = measured
            .iter()
            .find(|row| row.0 == loaded && row.1 == 1000)
            .unwrap()
            .2;
        let long = measured
            .iter()
            .find(|row| row.0 == loaded && row.1 == 10_000)
            .unwrap()
            .2;
        assert!(
            long.allocs <= short.allocs * 2 + 100,
            "identity allocates with history: {short:?} -> {long:?}"
        );
        assert!(
            long.bytes <= short.bytes * 2 + 1000,
            "identity copies history: {short:?} -> {long:?}"
        );
    }
}
#[cfg(feature = "perf")]
#[test]
#[ignore = "manual scoped allocation comparison; run on one test thread"]
fn an_admission_does_not_copy_the_finished_children() {
    let measured = [100, 1000].map(|finished| {
        let fixture = Fixture::new();
        for n in 0..finished {
            finished_child(&fixture.root, &format!("done-{n}"));
        }
        intent(&fixture.root, "next", "", None, true);
        let child = ev_protocol::child_id(text(&fixture.root.info(), "id"), "next");
        let child = PeerAddress {
            session: child,
            machine: String::new(),
        };
        let timer = crate::perf::Timer::start();
        let slot = fixture
            .root
            .reserve_subagent_intent(child, "next", &cancel());
        let sample = timer.stop();
        assert_eq!(slot.unwrap().unwrap().decision, "admitted");
        println!(
            "admission after {finished} children: {:?}, {} allocations, {} bytes",
            sample.elapsed, sample.alloc.allocs, sample.alloc.bytes
        );
        sample.alloc.allocs
    });
    assert!(
        measured[1] <= measured[0] * 2,
        "an admission copies earlier children: {measured:?}"
    );
}
impl Fixture {
    fn new() -> Self {
        let directory = std::env::temp_dir().join(format!("ev-coordination-{}", new_id()));
        fs::create_dir(&directory).unwrap();
        let machines = Arc::new(Machines::default());
        let open = |name: &'static str| {
            let root = directory.join(name);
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
            config.machine = Some(Arc::new(move || name.into()));
            config.remote_children = Some(machines.clone());
            let manager = Manager::open(config).unwrap();
            lock(&machines.managers).insert(name.into(), manager.clone());
            manager
        };
        let near = open("near");
        let far = open("far");
        let root = near
            .create(
                &new_id(),
                directory.to_str().unwrap(),
                vec![],
                settings(),
                None,
            )
            .unwrap();
        *lock(&machines.root_owner) = Arc::downgrade(&root);
        Self {
            directory,
            machines,
            near,
            far,
            root,
        }
    }
    fn child(
        &self,
        manager: &Manager,
        parent: &Session,
        parent_machine: &str,
        call: &str,
    ) -> Arc<Session> {
        let parent = Parent {
            session: text(&parent.info(), "id").into(),
            machine: parent_machine.into(),
            call: call.into(),
        };
        manager
            .create(
                &ev_protocol::child_id(&parent.session, call),
                self.directory.to_str().unwrap(),
                vec![],
                settings(),
                Some(parent),
            )
            .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        lock(&self.machines.managers).clear();
        self.near.shutdown().unwrap();
        self.far.shutdown().unwrap();
        fs::remove_dir_all(&self.directory).unwrap();
    }
}
fn record(session: &Session, kind: &str, key: &str, payload: Value) {
    session
        .append(
            &mut lock(&session.inner),
            kind,
            key,
            payload,
            AppendClass::Normal,
        )
        .unwrap();
}
fn intent(
    session: &Session,
    call: &str,
    machine: &str,
    limit: Option<u32>,
    marked: bool,
) -> PeerAddress {
    let child = PeerAddress {
        session: ev_protocol::child_id(text(&session.info(), "id"), call),
        machine: machine.into(),
    };
    let mut intent = json!({"action":"start","child":child.session,"machine":machine,"source_machine":crate::peers::machine_name(&session.config),"call":call,"task":"frozen task","cwd":"/tmp","status":"starting"});
    if marked {
        intent["tree_budget"] = json!(true);
        intent["max_active_subagents"] = json!(limit);
    }
    record(session, "delegation", "delegation", intent);
    child
}
fn update(session: &Session, child: &PeerAddress, status: &str) {
    record(
        session,
        "delegation",
        "delegation",
        json!({"action":"update","child":child.session,"status":status}),
    );
}
fn accepted(session: &Session, task: &str) -> String {
    let input = crate::delegation::derive(&format!("{}/task", text(&session.info(), "id")));
    record(
        session,
        "input",
        "input",
        json!({"id":input,"text":task,"mode":"queue"}),
    );
    input
}
fn finish(session: &Session, input: &str, status: &str, output: &str) {
    let turn = new_id();
    record(session, "turn.start", "turn_start", json!({"id":turn}));
    record(
        session,
        "message",
        "message",
        json!({"role":"user","input":input,"text":"frozen task"}),
    );
    record(
        session,
        "message",
        "message",
        json!({"role":"assistant","text":output}),
    );
    record(
        session,
        "turn.end",
        "turn_end",
        json!({"id":turn,"status":status}),
    );
}
fn cancel() -> AtomicBool {
    AtomicBool::new(false)
}

#[test]
fn multihop_exact_ancestry_ignores_newest_twenty_and_rebases_every_route() {
    let fixture = Fixture::new();
    let child_address = intent(&fixture.root, "oldest", "FAR", None, true);
    let child = fixture.child(&fixture.far, &fixture.root, "NEAR", "oldest");
    let grand_address = intent(&child, "grand", "NEAR", None, true);
    let grand = fixture.child(&fixture.near, &child, "FAR", "grand");
    for n in 0..25 {
        intent(&fixture.root, &format!("newer-{n}"), "", None, true);
    }
    let chain = grand
        .verified_subagent_ancestry(
            &PeerAddress {
                session: grand_address.session.clone(),
                machine: "LOCAL".into(),
            },
            &cancel(),
        )
        .unwrap();
    assert_eq!(
        chain,
        vec![
            PeerAddress {
                machine: String::new(),
                ..grand_address
            },
            PeerAddress {
                machine: "far".into(),
                ..child_address
            },
            PeerAddress {
                session: text(&fixture.root.info(), "id").into(),
                machine: String::new()
            }
        ]
    );
    assert!(lock(&fixture.machines.calls).len() >= 2);
    let chain_far = child
        .verified_subagent_ancestry(
            &PeerAddress {
                session: text(&child.info(), "id").into(),
                machine: "FAR".into(),
            },
            &cancel(),
        )
        .unwrap();
    assert_eq!(chain_far.last().unwrap().machine, "near");
}

#[test]
fn reserve_is_root_owned_and_frozen_retries_do_not_reapply_the_limit() {
    let fixture = Fixture::new();
    intent(&fixture.root, "parent", "far", None, true);
    let parent = fixture.child(&fixture.far, &fixture.root, "near", "parent");
    let child = intent(&parent, "nested", "local", Some(1), true);
    let slot = parent
        .reserve_subagent_intent(child.clone(), "nested", &cancel())
        .unwrap()
        .unwrap();
    assert_eq!(slot.parent.machine, "far");
    assert_eq!(slot.child.machine, "far");
    assert_eq!(slot.decision, "admitted");
    assert_eq!(fixture.root.subagent_budget_snapshot().unwrap().active(), 1);
    assert_eq!(
        parent
            .reserve_subagent_intent(child, "nested", &cancel())
            .unwrap()
            .unwrap(),
        slot
    );
    let effective = parent.reconciled_subagent_budget(&cancel()).unwrap();
    assert_eq!(effective.root.machine, "near");
    assert_eq!(effective.active, 1);
    let passive = parent.passive_subagent_members(&cancel()).unwrap();
    assert_eq!(passive.root.machine, "near");
    assert!(
        passive
            .members
            .iter()
            .any(|member| member.session == slot.child.session && member.machine.is_empty())
    );
    assert!(
        effective
            .members
            .iter()
            .any(|member| member.session == slot.parent.session && member.machine.is_empty())
    );
    let back = intent(&parent, "back-to-root-machine", "NEAR", Some(2), true);
    let back = parent
        .reserve_subagent_intent(back, "back-to-root-machine", &cancel())
        .unwrap()
        .unwrap();
    assert_eq!(back.parent.machine, "far");
    assert_eq!(back.child.machine, "");
    assert_eq!(fixture.root.subagent_budget_snapshot().unwrap().limit, 2);
    assert_eq!(
        parent
            .reserve_subagent_intent(
                PeerAddress {
                    session: slot.child.session.clone(),
                    machine: "LOCAL".into()
                },
                "nested",
                &cancel()
            )
            .unwrap()
            .unwrap(),
        slot
    );
    assert_eq!(fixture.root.subagent_budget_snapshot().unwrap().limit, 2);
    assert_eq!(
        fixture
            .root
            .events()
            .iter()
            .filter(|e| e["type"] == "delegation.budget")
            .count(),
        2
    );
    let mut changed = SubagentAdmission {
        parent: slot.parent.clone(),
        child: slot.child.clone(),
        call: slot.call.clone(),
        max_active_subagents: Some(2),
    };
    assert_eq!(
        fixture
            .root
            .coordinate(
                Request::Reserve {
                    request: changed.clone()
                },
                &cancel()
            )
            .unwrap_err()
            .code,
        ErrorCode::Conflict
    );
    changed.max_active_subagents = Some(1);
    changed.child.machine = String::new();
    assert!(
        fixture
            .root
            .coordinate(Request::Reserve { request: changed }, &cancel())
            .is_err()
    );
}

#[test]
fn root_independent_reconciliation_releases_only_the_actual_first_accepted_task() {
    let fixture = Fixture::new();
    let address = intent(&fixture.root, "task", "far", Some(1), true);
    let child = fixture.child(&fixture.far, &fixture.root, "near", "task");
    fixture
        .root
        .reserve_subagent_intent(address, "task", &cancel())
        .unwrap()
        .unwrap();
    let input = accepted(&child, "frozen task");
    finish(&child, &input, "done", "first outcome");
    let later = new_id();
    record(
        &child,
        "input",
        "input",
        json!({"id":later,"text":"human work","mode":"queue"}),
    );
    finish(&child, &later, ev_protocol::TURN_FAILED, "later outcome");
    let Response::Task(evidence) = child
        .coordinate(
            Request::Task {
                task: "frozen task".into(),
            },
            &cancel(),
        )
        .unwrap()
    else {
        panic!()
    };
    assert!(evidence.accepted);
    assert_eq!(
        evidence.outcome.unwrap(),
        TaskOutcome {
            status: "done".into(),
            text: "first outcome".into()
        }
    );
    assert!(!lock(&fixture.root.inner).state.view.delegations()[0].terminal());
    let status = fixture.root.reconciled_subagent_budget(&cancel()).unwrap();
    assert_eq!(status.active, 0);
    assert!(status.available);
    assert_eq!(status.reservations[0].decision, "released");
    fixture
        .root
        .assert_subagent_tree_settled(&cancel())
        .unwrap();
    assert_eq!(
        fixture
            .root
            .reserve_subagent_intent(
                PeerAddress {
                    session: text(&child.info(), "id").into(),
                    machine: "far".into()
                },
                "task",
                &cancel()
            )
            .unwrap()
            .unwrap()
            .decision,
        "released"
    );
    assert_eq!(
        crate::durable_state(&lock(&fixture.root.inner).journal)
            .unwrap()
            .view
            .subagent_budget
            .active(),
        0
    );
}

#[test]
fn closed_child_without_accepted_task_releases_reserved_capacity_and_can_be_deleted() {
    let fixture = Fixture::new();
    let address = intent(&fixture.root, "closed-before-submit", "far", None, true);
    fixture
        .root
        .reserve_subagent_intent(address.clone(), "closed-before-submit", &cancel())
        .unwrap()
        .unwrap();
    let child = fixture.child(&fixture.far, &fixture.root, "near", "closed-before-submit");
    let status = fixture.root.reconciled_subagent_budget(&cancel()).unwrap();
    assert_eq!(status.active, 1);
    assert!(!status.available);
    child.close("parent").unwrap();
    let Response::Task(evidence) = child
        .coordinate(
            Request::Task {
                task: "frozen task".into(),
            },
            &cancel(),
        )
        .unwrap()
    else {
        panic!("expected passive task evidence")
    };
    assert!(evidence.identity.closed);
    assert!(!evidence.accepted && evidence.outcome.is_none());
    let error = child
        .submit(
            "parent",
            Input {
                id: crate::delegation::derive(&format!("{}/task", address.session)),
                text: "frozen task".into(),
                mode: "queue".into(),
                ..Default::default()
            },
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Closed);
    // an uncertain earlier attempt does not weaken durable closed/no-acceptance proof.
    update(&fixture.root, &address, "unreachable");
    update(&fixture.root, &address, "error");
    let status = fixture.root.reconciled_subagent_budget(&cancel()).unwrap();
    assert_eq!(status.active, 0, "{:?}", status.notes);
    assert!(status.available, "{:?}", status.notes);
    assert_eq!(status.reservations[0].decision, "released");
    fixture.far.delete(&address.session).unwrap();
    assert!(!fixture.far.path(&address.session).exists());
    fixture.root.close("parent").unwrap();
}

#[test]
fn unreachable_and_missing_children_retain_capacity_with_an_availability_note() {
    let fixture = Fixture::new();
    let address = intent(&fixture.root, "uncertain", "far", Some(1), true);
    fixture
        .root
        .reserve_subagent_intent(address.clone(), "uncertain", &cancel())
        .unwrap()
        .unwrap();
    update(&fixture.root, &address, "unreachable");
    update(&fixture.root, &address, ev_protocol::TURN_FAILED);
    let status = fixture.root.reconciled_subagent_budget(&cancel()).unwrap();
    assert_eq!(status.active, 1);
    assert!(!status.available);
    assert!(status.notes[0].contains("capacity retained"));
    assert!(
        fixture
            .root
            .assert_subagent_tree_settled(&cancel())
            .is_err()
    );
    lock(&fixture.machines.offline).insert("far".into());
    let status = fixture.root.reconciled_subagent_budget(&cancel()).unwrap();
    assert_eq!(status.active, 1);
    assert!(status.notes[0].contains("unreachable"));
}

#[test]
fn ambiguous_transport_not_found_is_not_proven_child_absence() {
    let fixture = Fixture::new();
    let address = intent(&fixture.root, "ambiguous", "far", None, true);
    fixture
        .root
        .reserve_subagent_intent(address.clone(), "ambiguous", &cancel())
        .unwrap()
        .unwrap();
    update(&fixture.root, &address, ev_protocol::TURN_FAILED);
    fixture
        .machines
        .task_not_found
        .store(true, Ordering::Release);
    let status = fixture.root.reconciled_subagent_budget(&cancel()).unwrap();
    assert_eq!(status.active, 1);
    assert!(!status.available);
}

#[test]
fn proven_terminal_parent_and_absent_child_release_without_unreachable_history() {
    let fixture = Fixture::new();
    let address = intent(&fixture.root, "not-launched", "far", None, true);
    fixture
        .root
        .reserve_subagent_intent(address.clone(), "not-launched", &cancel())
        .unwrap()
        .unwrap();
    update(&fixture.root, &address, ev_protocol::TURN_FAILED);
    let status = fixture.root.reconciled_subagent_budget(&cancel()).unwrap();
    assert_eq!(status.active, 0);
    assert!(status.available);
}

#[test]
fn absent_child_and_parent_completion_alone_are_not_release_proof() {
    let fixture = Fixture::new();
    let address = intent(&fixture.root, "missing", "far", None, true);
    fixture
        .root
        .reserve_subagent_intent(address, "missing", &cancel())
        .unwrap()
        .unwrap();
    let turn = new_id();
    record(
        &fixture.root,
        "turn.start",
        "turn_start",
        json!({"id":turn}),
    );
    record(
        &fixture.root,
        "turn.end",
        "turn_end",
        json!({"id":turn,"status":"done"}),
    );
    let status = fixture.root.reconciled_subagent_budget(&cancel()).unwrap();
    assert_eq!(status.active, 1);
    assert!(!status.available);
}

#[test]
fn wrong_accepted_input_text_and_later_unrelated_terminal_work_never_free_capacity() {
    let fixture = Fixture::new();
    let address = intent(&fixture.root, "bad-task", "far", None, true);
    let child = fixture.child(&fixture.far, &fixture.root, "near", "bad-task");
    fixture
        .root
        .reserve_subagent_intent(address, "bad-task", &cancel())
        .unwrap()
        .unwrap();
    let input = accepted(&child, "different task");
    finish(&child, &input, "done", "not the delegated intent");
    let status = fixture.root.reconciled_subagent_budget(&cancel()).unwrap();
    assert_eq!(status.active, 1);
    assert!(status.notes[0].contains("differs from immutable task"));
}

/// Admission releases slots on the same proof as status: whatever leaves a
/// task's end unproven keeps its slot, so a full tree refuses the next child.
#[test]
fn an_admission_frees_a_slot_only_on_proof_that_its_task_ended() {
    type Prepare = fn(&Fixture, &PeerAddress);
    fn child(fixture: &Fixture) -> Arc<Session> {
        fixture.child(&fixture.far, &fixture.root, "near", "held")
    }
    let cases: [(&str, bool, Prepare); 8] = [
        ("running", false, |fixture, _| {
            accepted(&child(fixture), "frozen task");
        }),
        ("ended", true, |fixture, _| {
            let child = child(fixture);
            finish(&child, &accepted(&child, "frozen task"), "done", "answer");
        }),
        ("another task", false, |fixture, _| {
            let child = child(fixture);
            finish(&child, &accepted(&child, "other task"), "done", "answer");
        }),
        ("no child", false, |_, _| {}),
        ("never started", true, |fixture, address| {
            update(&fixture.root, address, ev_protocol::TURN_FAILED);
        }),
        ("lost, then failed", false, |fixture, address| {
            update(&fixture.root, address, "unreachable");
            update(&fixture.root, address, ev_protocol::TURN_FAILED);
        }),
        ("ended, now offline", false, |fixture, _| {
            let child = child(fixture);
            finish(&child, &accepted(&child, "frozen task"), "done", "answer");
            lock(&fixture.machines.offline).insert("far".into());
        }),
        ("ended, not found", false, |fixture, _| {
            let child = child(fixture);
            finish(&child, &accepted(&child, "frozen task"), "done", "answer");
            let missing = &fixture.machines.task_not_found;
            missing.store(true, Ordering::Release);
        }),
    ];
    for (case, freed, prepare) in cases {
        let fixture = Fixture::new();
        let root = &fixture.root;
        let held = intent(root, "held", "far", Some(1), true);
        root.reserve_subagent_intent(held.clone(), "held", &cancel())
            .unwrap()
            .unwrap();
        prepare(&fixture, &held);
        let next = intent(root, "next", "", None, true);
        let before = root.events();
        let stopped = root.reserve_subagent_intent(next.clone(), "next", &AtomicBool::new(true));
        assert!(stopped.is_err(), "{case}");
        assert_eq!(root.events(), before, "{case}: a cancelled admission wrote");
        let slot = root
            .reserve_subagent_intent(next.clone(), "next", &cancel())
            .unwrap()
            .unwrap();
        let budget = root.subagent_budget_snapshot().unwrap();
        let decisions =
            [&held, &next].map(|child| budget.reservations[&child.session].decision.clone());
        let expected = if freed {
            ["released", "admitted"]
        } else {
            ["admitted", "refused"]
        };
        assert_eq!(slot.decision, expected[1], "{case}");
        assert_eq!(decisions, expected, "{case}");
        assert_eq!((budget.active(), budget.limit), (1, 1), "{case}");
        // a status finds nothing more to release.
        let status = root.reconciled_subagent_budget(&cancel()).unwrap();
        assert_eq!((status.active, status.limit), (1, 1), "{case}");
        assert_eq!(root.subagent_budget_snapshot().unwrap(), budget, "{case}");
    }
}

/// A child whose slot was admitted and then released, as the journal has it.
fn finished_child(session: &Session, call: &str) -> PeerAddress {
    let child = intent(session, call, "", None, true);
    for decision in [SubagentReservation::ADMITTED, SubagentReservation::RELEASED] {
        let slot = SubagentReservation {
            parent: PeerAddress {
                session: session.id(),
                machine: String::new(),
            },
            child: child.clone(),
            call: call.into(),
            max_active_subagents: None,
            decision: decision.into(),
        };
        let slot = serde_json::to_value(slot).unwrap();
        record(session, "delegation.budget", "delegation_budget", slot);
    }
    child
}

#[test]
fn a_tree_lists_its_root_and_then_each_child_once() {
    let fixture = Fixture::new();
    let mut children: Vec<_> = (0..30)
        .map(|n| finished_child(&fixture.root, &format!("done-{n}")).session)
        .collect();
    children.sort();
    children.insert(0, fixture.root.id());
    let sessions = |members: Vec<PeerAddress>| -> Vec<_> {
        members.into_iter().map(|member| member.session).collect()
    };
    let status = fixture.root.reconciled_subagent_budget(&cancel()).unwrap();
    assert_eq!(sessions(status.members), children);
    assert_eq!((status.active, status.reservations.len()), (0, 30));
    let membership = fixture.root.passive_subagent_members(&cancel()).unwrap();
    assert_eq!(sessions(membership.members), children);
}

#[test]
fn passive_membership_is_complete_and_never_imports_or_reconciles_a_closed_root() {
    let fixture = Fixture::new();
    for n in 0..26 {
        intent(&fixture.root, &format!("old-{n}"), "LOCAL", None, false);
    }
    intent(&fixture.root, "marked-not-reserved", "", Some(10), true);
    record(&fixture.root, "close", "close", json!({}));
    let before = fixture.root.events();
    let membership = fixture.root.passive_subagent_members(&cancel()).unwrap();
    assert_eq!(membership.members.len(), 27);
    assert!(
        membership
            .members
            .iter()
            .all(|member| member.machine.is_empty())
    );
    assert_eq!(fixture.root.events(), before);
    assert!(
        fixture
            .root
            .subagent_budget_snapshot()
            .unwrap()
            .reservations
            .is_empty()
    );
}

#[test]
fn old_direct_children_import_above_limit_without_raising_it_and_marked_intents_wait() {
    let fixture = Fixture::new();
    let first = intent(&fixture.root, "new", "far", Some(1), true);
    fixture
        .root
        .reserve_subagent_intent(first, "new", &cancel())
        .unwrap()
        .unwrap();
    let old = intent(&fixture.root, "old", "FAR", None, false);
    intent(&fixture.root, "old-local", "local", None, false);
    intent(&fixture.root, "not-reserved-yet", "", Some(100), true);
    let before_import = fixture.root.events();
    assert_eq!(
        fixture
            .root
            .passive_subagent_members(&cancel())
            .unwrap()
            .members
            .len(),
        4
    );
    assert_eq!(fixture.root.events(), before_import);
    assert_eq!(fixture.root.subagent_budget_snapshot().unwrap().active(), 1);
    let status = fixture.root.reconciled_subagent_budget(&cancel()).unwrap();
    assert_eq!(status.limit, 1);
    assert_eq!(status.active, 3);
    assert_eq!(
        status
            .reservations
            .iter()
            .filter(|r| r.decision == "imported")
            .count(),
        2
    );
    assert_eq!(
        status
            .members
            .iter()
            .find(|m| m.session == old.session)
            .unwrap()
            .machine,
        "far"
    );
    let before = fixture.root.events();
    assert_eq!(
        fixture
            .root
            .reserve_subagent_intent(old, "old", &cancel())
            .unwrap()
            .unwrap()
            .decision,
        "imported"
    );
    fixture.root.reconciled_subagent_budget(&cancel()).unwrap();
    assert_eq!(fixture.root.events(), before);
    let replay = crate::durable_state(&lock(&fixture.root.inner).journal).unwrap();
    assert_eq!(replay.view.subagent_budget.limit, 1);
    assert_eq!(replay.view.subagent_budget.active(), 3);
}

#[test]
fn forged_cyclic_unreachable_and_unrelated_ancestry_are_rejected() {
    let fixture = Fixture::new();
    intent(&fixture.root, "parent", "far", None, true);
    let child = fixture.child(&fixture.far, &fixture.root, "near", "parent");
    let address = PeerAddress {
        session: text(&child.info(), "id").into(),
        machine: "far".into(),
    };
    let mut forged = child.coordination_identity().unwrap();
    forged.parent.as_mut().unwrap().call = "forged".into();
    lock(&fixture.machines.identities)
        .insert(("far".into(), address.session.clone()), forged.clone());
    assert!(
        fixture
            .root
            .verified_subagent_ancestry(&address, &cancel())
            .is_err()
    );
    // a forged self-cycle cannot satisfy the deterministic reverse binding either.
    forged.parent = Some(Parent {
        session: address.session.clone(),
        machine: "LOCAL".into(),
        call: "parent".into(),
    });
    lock(&fixture.machines.identities).insert(("far".into(), address.session.clone()), forged);
    assert!(
        fixture
            .root
            .verified_subagent_ancestry(&address, &cancel())
            .is_err()
    );
    lock(&fixture.machines.identities).clear();
    lock(&fixture.machines.offline).insert("far".into());
    assert_eq!(
        fixture
            .root
            .verified_subagent_ancestry(&address, &cancel())
            .unwrap_err()
            .code,
        ErrorCode::Unavailable
    );
    let unrelated = fixture
        .far
        .create(
            &new_id(),
            fixture.directory.to_str().unwrap(),
            vec![],
            settings(),
            None,
        )
        .unwrap();
    lock(&fixture.machines.offline).clear();
    assert!(
        fixture
            .root
            .coordinate(
                Request::Status {
                    member: PeerAddress {
                        session: text(&unrelated.info(), "id").into(),
                        machine: "far".into()
                    }
                },
                &cancel()
            )
            .is_err()
    );
}

#[test]
fn passive_exact_ancestry_does_not_load_or_resume_unloaded_pending_or_closed_roots() {
    use std::io::Write as _;
    let fixture = Fixture::new();
    let parent = fixture
        .far
        .create(
            &new_id(),
            fixture.directory.to_str().unwrap(),
            vec![],
            settings(),
            None,
        )
        .unwrap();
    let parent_id = text(&parent.info(), "id").to_owned();
    let next = parent.events().len() + 1;
    drop(parent);
    assert!(fixture.far.unload_idle(Duration::ZERO).contains(&parent_id));
    let child_id = ev_protocol::child_id(&parent_id, "pending");
    let child = fixture
        .near
        .create(
            &child_id,
            fixture.directory.to_str().unwrap(),
            vec![],
            settings(),
            Some(Parent {
                session: parent_id.clone(),
                machine: "far".into(),
                call: "pending".into(),
            }),
        )
        .unwrap();
    // simulate a crash after durable intent, with no loaded owner or follower.
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(fixture.far.path(&parent_id))
        .unwrap();
    let event = json!({"seq":next,"time":"2026-01-01T00:00:00Z","type":"delegation","delegation":{
        "action":"start","child":child_id,"machine":"near","call":"pending","task":"frozen task",
        "cwd":fixture.directory,"status":"starting","tree_budget":true,
    }});
    file.write_all(&crate::journal::encode(&event).unwrap())
        .unwrap();
    file.sync_all().unwrap();
    let address = PeerAddress {
        session: child_id,
        machine: "LOCAL".into(),
    };
    let before = fs::read(fixture.far.path(&parent_id)).unwrap();
    let chain = child
        .verified_subagent_ancestry(&address, &cancel())
        .unwrap();
    assert_eq!(
        chain.last().unwrap(),
        &PeerAddress {
            session: parent_id.clone(),
            machine: "far".into()
        }
    );
    fixture
        .far
        .coordinate(&parent_id, Request::Identity {}, &cancel())
        .unwrap();
    fixture
        .near
        .coordinate(
            text(&child.info(), "id"),
            Request::Task {
                task: "frozen task".into(),
            },
            &cancel(),
        )
        .unwrap();
    assert_eq!(fixture.far.loaded_infos(), [] as [Value; 0]);
    assert_eq!(fs::read(fixture.far.path(&parent_id)).unwrap(), before);
    let close = json!({"seq":next+1,"time":"2026-01-01T00:00:00Z","type":"close","close":{}});
    file.write_all(&crate::journal::encode(&close).unwrap())
        .unwrap();
    file.sync_all().unwrap();
    assert!(
        child
            .verified_subagent_ancestry(&address, &cancel())
            .is_ok()
    );
    assert_eq!(fixture.far.loaded_infos(), [] as [Value; 0]);
}

#[test]
fn passive_identity_invalidates_on_append_and_rejects_invalid_cold_history() {
    use std::io::Write as _;

    let fixture = Fixture::new();
    let parent = fixture
        .far
        .create(
            &new_id(),
            fixture.directory.to_str().unwrap(),
            vec![],
            settings(),
            None,
        )
        .unwrap();
    let id = text(&parent.info(), "id").to_owned();
    let next = parent.events().len() + 1;
    drop(parent);
    assert!(fixture.far.unload_idle(Duration::ZERO).contains(&id));
    let before = fixture.far.passive.folds();
    for _ in 0..2 {
        let Response::Identity(identity) = fixture
            .far
            .coordinate(&id, Request::Identity {}, &cancel())
            .unwrap()
        else {
            panic!("identity response");
        };
        assert_eq!(identity.address.session, id);
        assert_eq!(identity.machine, "far");
        assert!(!identity.closed);
        assert!(!identity.companion);
    }
    assert_eq!(fixture.far.passive.folds(), before + 1);
    assert!(
        fixture.far.passive.kept().1
            > usize::try_from(fs::metadata(fixture.far.path(&id)).unwrap().len()).unwrap()
    );
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(fixture.far.path(&id))
        .unwrap();
    let close = json!({"seq":next,"time":"2026-01-01T00:00:00Z","type":"close","close":{}});
    file.write_all(&crate::journal::encode(&close).unwrap())
        .unwrap();
    file.sync_all().unwrap();
    let Response::Identity(identity) = fixture
        .far
        .coordinate(&id, Request::Identity {}, &cancel())
        .unwrap()
    else {
        panic!("identity response");
    };
    assert!(
        identity.closed,
        "the append invalidates the cached open identity"
    );
    assert_eq!(fixture.far.passive.folds(), before + 2);
    let invalid = json!({"seq":next+99,"time":"2026-01-01T00:00:00Z","type":"future"});
    file.write_all(&crate::journal::encode(&invalid).unwrap())
        .unwrap();
    file.sync_all().unwrap();
    let error = fixture
        .far
        .coordinate(&id, Request::Identity {}, &cancel())
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::Invalid);
    assert_eq!(
        fixture.far.passive.folds(),
        before + 2,
        "invalid folds are not cached"
    );
    assert!(
        fixture.far.loaded_infos().is_empty(),
        "passive reads never load an owner"
    );
}

#[test]
fn deadline_expiry_stops_before_remote_resolution() {
    let fixture = Fixture::new();
    let flag = cancel();
    let mut coordinator = Coordinator::new(&fixture.root, &flag);
    coordinator.deadline = Instant::now();
    assert!(
        coordinator
            .ancestry(&PeerAddress {
                session: new_id(),
                machine: "far".into()
            })
            .is_err()
    );
    assert!(lock(&fixture.machines.calls).is_empty());
}

#[test]
fn cancelled_requests_do_not_mutate_the_root_or_make_remote_calls() {
    let fixture = Fixture::new();
    let address = intent(&fixture.root, "cancelled", "far", None, true);
    let before = fixture.root.events();
    assert!(
        fixture
            .root
            .reserve_subagent_intent(address, "cancelled", &AtomicBool::new(true))
            .is_err()
    );
    assert_eq!(fixture.root.events(), before);
    assert!(lock(&fixture.machines.calls).is_empty());
}

#[test]
fn canonical_and_local_binding_routes_are_equivalent_but_foreign_routes_are_not() {
    let fixture = Fixture::new();
    let mut child = intent(&fixture.root, "same-owner", "NEAR", None, true);
    for machine in ["", "local", "LOCAL", "near", "NEAR"] {
        child.machine = machine.into();
        assert!(
            fixture
                .root
                .direct_delegation_binding(&child, "same-owner")
                .unwrap()
                .is_some()
        );
    }
    child.machine = "far".into();
    assert!(
        fixture
            .root
            .direct_delegation_binding(&child, "same-owner")
            .unwrap()
            .is_none()
    );
}

#[test]
fn closed_remote_child_deletion_requires_root_release_ack_before_manager_fence() {
    let fixture = Fixture::new();
    let address = intent(&fixture.root, "delete", "far", None, true);
    let child = fixture.child(&fixture.far, &fixture.root, "near", "delete");
    fixture
        .root
        .reserve_subagent_intent(address.clone(), "delete", &cancel())
        .unwrap()
        .unwrap();
    let input = accepted(&child, "frozen task");
    finish(&child, &input, "done", "finished");
    child.close("parent").unwrap();
    lock(&fixture.machines.offline).insert("near".into());
    let error = fixture.far.delete(&address.session).unwrap_err();
    assert!(error.message.contains("reconnect"), "{error}");
    assert!(fixture.far.path(&address.session).exists());
    lock(&fixture.machines.offline).clear();
    fixture.far.delete(&address.session).unwrap();
    assert!(!fixture.far.path(&address.session).exists());
    assert_eq!(fixture.root.subagent_budget_snapshot().unwrap().active(), 0);
}

#[test]
fn closed_legacy_root_imports_completed_children_for_status_and_deletion_ack() {
    let fixture = Fixture::new();
    let address = intent(&fixture.root, "legacy-closed", "far", None, false);
    let child = fixture.child(&fixture.far, &fixture.root, "near", "legacy-closed");
    let input = accepted(&child, "frozen task");
    finish(&child, &input, "done", "legacy outcome");
    // emulate a legacy journal closed before shared-tree ledgers existed.
    record(&fixture.root, "close", "close", json!({}));
    child.close("parent").unwrap();
    let status = fixture.root.reconciled_subagent_budget(&cancel()).unwrap();
    assert_eq!(status.active, 0);
    assert!(status.available, "{:?}", status.notes);
    assert_eq!(status.reservations[0].decision, "released");
    assert_eq!(status.limit, 50);
    let root_id = text(&fixture.root.info(), "id").to_owned();
    let before = fs::read(fixture.near.path(&root_id)).unwrap();
    let error = fixture.near.delete(&root_id).unwrap_err();
    assert!(error.message.contains("dependent"), "{error}");
    assert_eq!(fs::read(fixture.near.path(&root_id)).unwrap(), before);
    assert!(fixture.far.path(&address.session).exists());
    fixture.far.delete(&address.session).unwrap();
    lock(&fixture.machines.offline).insert("far".into());
    assert!(fixture.near.delete(&root_id).is_err());
    assert_eq!(fs::read(fixture.near.path(&root_id)).unwrap(), before);
    lock(&fixture.machines.offline).clear();
    fixture
        .machines
        .task_not_found
        .store(true, Ordering::Release);
    assert!(fixture.near.delete(&root_id).is_err());
    assert_eq!(fs::read(fixture.near.path(&root_id)).unwrap(), before);
    fixture
        .machines
        .task_not_found
        .store(false, Ordering::Release);
    fixture.near.delete(&root_id).unwrap();
}

#[test]
fn released_remote_descendants_must_be_deleted_before_intermediate_and_root_journals() {
    let fixture = Fixture::new();
    let address = intent(&fixture.root, "parent", "far", None, true);
    fixture
        .root
        .reserve_subagent_intent(address.clone(), "parent", &cancel())
        .unwrap()
        .unwrap();
    let parent = fixture.child(&fixture.far, &fixture.root, "near", "parent");
    let input = accepted(&parent, "frozen task");
    finish(&parent, &input, "done", "parent task completed");
    update(&fixture.root, &address, "done");
    let grand_address = intent(&parent, "grand", "near", None, true);
    parent
        .reserve_subagent_intent(grand_address.clone(), "grand", &cancel())
        .unwrap()
        .unwrap();
    let grand = fixture.child(&fixture.near, &parent, "far", "grand");
    let input = accepted(&grand, "frozen task");
    finish(&grand, &input, "done", "grand task completed");
    update(&parent, &grand_address, "done");
    grand.close("parent").unwrap();
    parent.close("parent").unwrap();
    fixture.root.close("client").unwrap();
    let root_id = text(&fixture.root.info(), "id").to_owned();
    for (manager, id) in [(&fixture.near, &root_id), (&fixture.far, &address.session)] {
        let before = fs::read(manager.path(id)).unwrap();
        let error = manager.delete(id).unwrap_err();
        assert!(error.message.contains("dependent"), "{error}");
        assert_eq!(fs::read(manager.path(id)).unwrap(), before);
    }
    fixture.near.delete(&grand_address.session).unwrap();
    fixture.far.delete(&address.session).unwrap();
    fixture.near.delete(&root_id).unwrap();
}

#[test]
fn refused_remote_launch_needs_no_remote_absence_before_parent_deletion() {
    let fixture = Fixture::new();
    let address = intent(&fixture.root, "first", "", Some(1), true);
    fixture
        .root
        .reserve_subagent_intent(address.clone(), "first", &cancel())
        .unwrap()
        .unwrap();
    let refused = intent(&fixture.root, "refused", "far", None, true);
    let slot = fixture
        .root
        .reserve_subagent_intent(refused.clone(), "refused", &cancel())
        .unwrap()
        .unwrap();
    assert_eq!(slot.decision, "refused");
    update(&fixture.root, &refused, "error");
    let child = fixture.child(&fixture.near, &fixture.root, "", "first");
    let input = accepted(&child, "frozen task");
    finish(&child, &input, "done", "finished");
    update(&fixture.root, &address, "done");
    child.close("parent").unwrap();
    fixture.near.delete(&address.session).unwrap();
    fixture.root.close("client").unwrap();
    lock(&fixture.machines.offline).insert("far".into());
    let calls = lock(&fixture.machines.calls).len();
    fixture
        .near
        .delete(text(&fixture.root.info(), "id"))
        .unwrap();
    assert_eq!(lock(&fixture.machines.calls).len(), calls);
}

#[test]
fn identity_reports_unknown_shared_budget_when_root_is_unreachable_not_zero() {
    let fixture = Fixture::new();
    intent(&fixture.root, "identity", "far", None, true);
    let child = fixture.child(&fixture.far, &fixture.root, "near", "identity");
    intent(&child, "pending-owned", "near", None, true);
    lock(&fixture.machines.offline).insert("near".into());
    let result = child.session_tool(
        &ev_protocol::model::ToolCall {
            id: "self".into(),
            name: "session_self".into(),
            arguments: json!({}),
        },
        &[],
        &cancel(),
    );
    assert!(!result.failed, "{}", result.text);
    let identity: Value = serde_json::from_str(&result.text).unwrap();
    assert_eq!(identity["active_children"], 1);
    assert_eq!(identity["subagent_tree"]["available"], false);
    for field in ["root", "limit", "active_reservations"] {
        assert!(identity["subagent_tree"][field].is_null());
    }
    assert!(
        identity["subagent_tree"]["notes"][0]
            .as_str()
            .unwrap()
            .contains("unreachable")
    );
}

#[test]
fn reserve_deadline_ignores_unrelated_slow_slot_for_closed_and_retries() {
    let fixture = Fixture::new();
    let slow = intent(&fixture.root, "slow", "far", None, true);
    fixture
        .root
        .reserve_subagent_intent(slow.clone(), "slow", &cancel())
        .unwrap();
    let _slow_child = fixture.child(&fixture.far, &fixture.root, "near", "slow");
    let old = intent(&fixture.root, "old", "", None, true);
    fixture
        .root
        .reserve_subagent_intent(old.clone(), "old", &cancel())
        .unwrap()
        .unwrap();
    let later = intent(&fixture.root, "later", "", None, true);
    for address in [&slow, &old, &later] {
        update(&fixture.root, address, "done");
    }
    record(&fixture.root, "close", "close", json!({}));
    let old_decision = fixture
        .root
        .subagent_budget_snapshot()
        .unwrap()
        .reservations[&old.session]
        .clone();
    *lock(&fixture.machines.slow_session) = Some(slow.session.clone());
    lock(&fixture.machines.calls).clear();
    let start = Instant::now();
    assert_eq!(
        fixture
            .root
            .reserve_subagent_intent(old, "old", &cancel())
            .unwrap()
            .unwrap(),
        old_decision
    );
    assert!(
        fixture
            .root
            .reserve_subagent_intent(later, "later", &cancel())
            .unwrap()
            .is_none()
    );
    assert!(
        start.elapsed() < HOP_TIMEOUT,
        "reserve exceeded transport budget: {:?}",
        start.elapsed()
    );
    assert!(
        !lock(&fixture.machines.calls)
            .iter()
            .any(|(_, session)| session == &slow.session)
    );
}

#[test]
fn reserve_deadline_open_root_retains_slow_slot_and_admits_available_capacity() {
    let fixture = Fixture::new();
    let slow = intent(&fixture.root, "slow", "far", None, true);
    fixture
        .root
        .reserve_subagent_intent(slow.clone(), "slow", &cancel())
        .unwrap();
    *lock(&fixture.machines.slow_session) = Some(slow.session.clone());
    let later = intent(&fixture.root, "later", "", None, true);
    let start = Instant::now();
    let decision = fixture
        .root
        .reserve_subagent_intent(later, "later", &cancel())
        .unwrap()
        .unwrap();
    assert!(
        start.elapsed() < HOP_TIMEOUT,
        "reserve exceeded transport budget: {:?}",
        start.elapsed()
    );
    assert_eq!(decision.decision, "admitted");
    assert_eq!(fixture.root.subagent_budget_snapshot().unwrap().active(), 2);
}

#[test]
fn an_unreachable_machine_does_not_hold_the_slots_of_finished_local_children() {
    let fixture = Fixture::new();
    let root = &fixture.root;
    let id = |call: &str| ev_protocol::child_id(text(&root.info(), "id"), call);
    // the ledger lists slots by child id: the slow one comes first.
    let slow = (0..100)
        .map(|n| format!("slow-{n}"))
        .find(|call| id(call) < id("ended"))
        .unwrap();
    let remote = intent(root, &slow, "far", Some(2), true);
    root.reserve_subagent_intent(remote.clone(), &slow, &cancel())
        .unwrap()
        .unwrap();
    let ended = intent(root, "ended", "", None, true);
    root.reserve_subagent_intent(ended.clone(), "ended", &cancel())
        .unwrap()
        .unwrap();
    let child = fixture.child(&fixture.near, root, "", "ended");
    finish(&child, &accepted(&child, "frozen task"), "done", "answer");
    *lock(&fixture.machines.slow_session) = Some(remote.session.clone());

    let next = intent(root, "next", "", None, true);
    let decision = root
        .reserve_subagent_intent(next, "next", &cancel())
        .unwrap()
        .unwrap();
    assert_eq!(decision.decision, "admitted");
    let budget = root.subagent_budget_snapshot().unwrap();
    assert!(budget.reservations[&ended.session].is_released());
    assert!(budget.reservations[&remote.session].holds_slot());
}

#[test]
fn closed_root_definitively_rejects_later_local_and_remote_descendant_launches() {
    for machine in ["", "near"] {
        let fixture = Fixture::new();
        let address = intent(&fixture.root, "parent", "far", None, true);
        fixture
            .root
            .reserve_subagent_intent(address.clone(), "parent", &cancel())
            .unwrap()
            .unwrap();
        let parent = fixture.child(&fixture.far, &fixture.root, "near", "parent");
        let input = accepted(&parent, "frozen task");
        finish(&parent, &input, "done", "first task completed");
        update(&fixture.root, &address, "done");
        fixture.root.close("client").unwrap();
        // later work in the still-open child cannot start a new task in this tree.
        let child = intent(&parent, "later", machine, Some(90), true);
        parent.resume_delegations();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let binding = parent
                .direct_delegation_binding(&child, "later")
                .unwrap()
                .unwrap();
            if binding.child.terminal() || Instant::now() >= deadline {
                assert_eq!(binding.child.status, "error", "{:?}", binding.child);
                assert!(
                    binding.child.text.contains("fork"),
                    "{}",
                    binding.child.text
                );
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!fixture.near.path(&child.session).exists());
        assert!(!fixture.far.path(&child.session).exists());
        let budget = fixture.root.subagent_budget_snapshot().unwrap();
        assert_eq!(budget.limit, 50);
        assert!(!budget.reservations.contains_key(&child.session));
        assert_eq!(budget.active(), 0);
        // an existing released decision remains replayable even at the closed root.
        assert_eq!(
            fixture
                .root
                .reserve_subagent_intent(address, "parent", &cancel())
                .unwrap()
                .unwrap()
                .decision,
            "released"
        );
        parent.close("parent").unwrap();
    }
}

#[test]
fn generic_closed_error_keeps_unknown_earlier_admission_retryable_and_counted() {
    for machine in ["", "near"] {
        let fixture = Fixture::new();
        intent(&fixture.root, "parent", "far", None, true);
        let parent = fixture.child(&fixture.far, &fixture.root, "near", "parent");
        let child = intent(&parent, "unknown", machine, None, true);
        parent
            .reserve_subagent_intent(child.clone(), "unknown", &cancel())
            .unwrap()
            .unwrap();
        fixture
            .machines
            .reserve_closed
            .store(true, Ordering::Release);
        parent.resume_delegations();
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            let binding = parent
                .direct_delegation_binding(&child, "unknown")
                .unwrap()
                .unwrap();
            if binding.child.status == "unreachable" || Instant::now() >= deadline {
                assert_eq!(binding.child.status, "unreachable");
                assert!(binding.child.text.contains("the session is closed"));
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(fixture.root.subagent_budget_snapshot().unwrap().active(), 1);
        assert!(!fixture.near.path(&child.session).exists());
        assert!(!fixture.far.path(&child.session).exists());
        assert!(parent.close("parent").is_err());
    }
}

#[test]
fn parent_close_fences_unresolved_owned_reservations_even_after_terminal_local_status() {
    let fixture = Fixture::new();
    intent(&fixture.root, "parent", "far", None, true);
    let parent = fixture.child(&fixture.far, &fixture.root, "near", "parent");
    let child = intent(&parent, "uncertain-owned", "near", None, true);
    parent
        .reserve_subagent_intent(child.clone(), "uncertain-owned", &cancel())
        .unwrap()
        .unwrap();
    update(&parent, &child, "unreachable");
    update(&parent, &child, "error");
    assert!(parent.close("parent").is_err());
    let owner = crate::lock(&parent.inner);
    assert!(!owner.closing && !owner.stopping && !owner.state.closed);
}
