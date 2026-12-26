use super::*;
use crate::LinkedStatus::{self, ObservedRunning, Unknown, WaitingApproval, WaitingQuestion};

struct Scope {
    parent: String,
    incarnation: String,
    lineage: String,
}

impl Scope {
    fn new(parent: &Session) -> Self {
        let owner = lock(&parent.inner);
        Self {
            parent: owner.state.view.session.id.clone(),
            incarnation: owner.state.view.session.incarnation.clone().unwrap(),
            lineage: owner.journal.lineage.clone(),
        }
    }

    fn statuses(&self, manager: &Manager, children: &[&str]) -> Vec<LinkedStatus> {
        manager
            .observe_linked(&self.parent, &self.incarnation, &self.lineage, children)
            .unwrap()
            .into_iter()
            .map(|row| row.status)
            .collect()
    }
}

fn record(parent: &Session, child: &str, call: &str, machine: &str) {
    let mut owner = lock(&parent.inner);
    parent.append(
        &mut owner, "delegation", "delegation",
        json!({"action":"start","child":child,"call":call,"task":"task","permissions":"full-access","status":"starting","machine":machine}),
        AppendClass::Normal,
    ).unwrap();
}

fn wait_worker(script: &Script) {
    wait(|| !lock(&script.requests).is_empty());
}

#[test]
fn linked_observation_is_read_only_and_samples_real_worker() {
    let fixture = Fixture::new();
    let parent = fixture.session("root", &new_id(), None);
    let scope = Scope::new(&parent);
    let child = fixture.child(&parent, "worker", "call");
    let script = fixture.script("worker");
    let id = child.id();
    let absent = new_id();
    assert_eq!(
        scope.statuses(&fixture.manager, &[&id, &absent]),
        [Unknown, Unknown]
    );
    script.release.store(false, Ordering::Release);
    child.submit("client", input("work")).unwrap();
    wait_worker(&script);
    let before = (
        parent.events(),
        child.events(),
        lock(&fixture.manager.sessions).len(),
    );
    for _ in 0..32 {
        assert_eq!(
            scope.statuses(&fixture.manager, &[&absent, &id]),
            [Unknown, ObservedRunning]
        );
    }
    assert_eq!(
        before,
        (
            parent.events(),
            child.events(),
            lock(&fixture.manager.sessions).len()
        )
    );
    assert_eq!(lock(&script.requests).len(), 1);

    let mut stale = Scope::new(&parent);
    stale.lineage = new_id();
    assert_eq!(stale.statuses(&fixture.manager, &[&id]), [Unknown]);
    stale.lineage.clone_from(&scope.lineage);
    stale.incarnation = new_id();
    assert_eq!(stale.statuses(&fixture.manager, &[&id]), [Unknown]);
    script.release.store(true, Ordering::Release);
}

#[test]
fn linked_observation_distinguishes_blocking_waits_from_real_work() {
    let fixture = Fixture::new();
    let parent = fixture.session("root", &new_id(), None);
    let scope = Scope::new(&parent);
    let question = fixture.child(&parent, "question", "q");
    let approval_id = ev_protocol::child_id(&scope.parent, "a");
    record(&parent, &approval_id, "a", "");
    let approval = fixture.session_with_permissions(
        "approval",
        &approval_id,
        Some(Parent {
            session: scope.parent.clone(),
            call: "a".into(),
            machine: String::new(),
        }),
        "ask",
    );
    let script = fixture.script("question");
    let queries =
        json!([{"question":"Which scope?","options":[{"title":"small"},{"title":"large"}]}]);
    script.reply(call("ask", "ask", json!({"questions":queries})));
    question.submit("client", input("ask")).unwrap();
    idle_after_turns(&question, 1);
    assert!(
        question
            .events()
            .iter()
            .all(|event| event["type"] != "question")
    );
    let refused = result_of(&question, "ask");
    assert_eq!(refused["failed"], true, "{refused}");
    assert_eq!(
        scope.statuses(&fixture.manager, &[&question.id()]),
        [Unknown]
    );

    // Native children cannot ask directly, but the journal protocol
    // accepts this record (e.g. from another runtime or legacy history).
    // Exercise the defensive status on a real gated worker with that
    // protocol-valid recorded state; no claim of a native child ask.
    let previous_calls = lock(&script.requests).len();
    script.release.store(false, Ordering::Release);
    question.submit("client", input("work")).unwrap();
    wait(|| lock(&script.requests).len() > previous_calls);
    {
        let mut owner = lock(&question.inner);
        question
            .append(
                &mut owner,
                "question",
                "question",
                json!({"id":new_id(),"call_id":"legacy-question","questions":queries}),
                AppendClass::Normal,
            )
            .unwrap();
    }
    fixture.script("approval").reply(call(
        "write",
        "write_file",
        json!({"path":"not-approved","content":"fixture"}),
    ));
    approval.submit("client", input("ask permission")).unwrap();
    wait(|| question.info()["question"].is_object() && approval.info()["approval"].is_object());
    wait(|| {
        scope.statuses(&fixture.manager, &[&question.id(), &approval_id])
            == [WaitingQuestion, WaitingApproval]
    });
    assert!(!fixture.root.join("not-approved").exists());
    script.release.store(true, Ordering::Release);
}

#[test]
fn linked_observation_unavailable_on_locks_or_unrelated_binding() {
    let fixture = Fixture::new();
    let parent = fixture.session("root", &new_id(), None);
    let scope = Scope::new(&parent);
    let child = fixture.child(&parent, "worker", "call");
    let id = child.id();
    let script = fixture.script("worker");
    script.release.store(false, Ordering::Release);
    child.submit("client", input("work")).unwrap();
    wait_worker(&script);
    assert_eq!(scope.statuses(&fixture.manager, &[&id]), [ObservedRunning]);

    // A blocking implementation cannot satisfy this while the guard is
    // held; release before asserting so a regression does not deadlock.
    thread::scope(|threads| {
        for mutex in [&parent.inner, &child.inner] {
            let held = lock(mutex);
            let (send, receive) = std::sync::mpsc::channel();
            let manager = &fixture.manager;
            let id = &id;
            let scope = &scope;
            let handle = threads.spawn(move || send.send(scope.statuses(manager, &[id])).unwrap());
            let sampled = receive.recv_timeout(Duration::from_secs(1));
            drop(held);
            handle.join().unwrap();
            assert_eq!(sampled.unwrap(), [Unknown]);
        }
        let held = lock(&fixture.manager.sessions);
        let (send, receive) = std::sync::mpsc::channel();
        let manager = &fixture.manager;
        let id = &id;
        let scope = &scope;
        let handle = threads.spawn(move || send.send(scope.statuses(manager, &[id])).unwrap());
        let sampled = receive.recv_timeout(Duration::from_secs(1));
        drop(held);
        handle.join().unwrap();
        assert_eq!(sampled.unwrap(), [Unknown]);
    });
    // The parent's indexed call is the binding, not just child id or
    // a loaded worker. Different call, remote child and overlong call.
    let wrong = ev_protocol::child_id(&scope.parent, "wrong");
    record(&parent, &wrong, "wrong", "");
    let remote = ev_protocol::child_id(&scope.parent, "remote");
    record(&parent, &remote, "remote", "another-machine");
    let long_call = "x".repeat(256);
    let long = ev_protocol::child_id(&scope.parent, &long_call);
    record(&parent, &long, &long_call, "");
    for (child_id, binding_call) in [
        (&wrong, "not-the-binding"),
        (&remote, "remote"),
        (&long, long_call.as_str()),
    ] {
        let other = fixture.session(
            "worker",
            child_id,
            Some(Parent {
                session: scope.parent.clone(),
                call: binding_call.into(),
                machine: String::new(),
            }),
        );
        other.submit("client", input("work too")).unwrap();
        wait(|| lock(&other.inner).cancel.is_some());
    }
    assert_eq!(
        scope.statuses(&fixture.manager, &[&wrong, &remote, &long, &id]),
        [Unknown, Unknown, Unknown, ObservedRunning]
    );
    script.release.store(true, Ordering::Release);
}

/// Keep a real provider call open even after its cancellation token is set.
struct ReleaseOnDrop(crate::tests::Gated);
impl Drop for ReleaseOnDrop {
    fn drop(&mut self) {
        self.0.release();
    }
}

#[test]
fn linked_observation_rejects_cancelled_owned_worker_and_stale_final_parent() {
    let provider = crate::tests::Gated::default();
    let fixture = Fixture::with(|config| config.runtime = Some(Arc::new(provider.clone())));
    let _release = ReleaseOnDrop(provider);
    let parent = fixture.session("root", &new_id(), None);
    let scope = Scope::new(&parent);
    let child = fixture.child(&parent, "worker", "call");
    let id = child.id();
    child.submit("client", input("work")).unwrap();
    wait(|| {
        fixture
            .manager
            .timing()
            .sessions
            .iter()
            .any(|row| row.id == id && row.turn.model_ns > 0)
    });
    assert_eq!(scope.statuses(&fixture.manager, &[&id]), [ObservedRunning]);

    let output = fixture
        .manager
        .observe_linked_after(
            &scope.parent,
            &scope.incarnation,
            &scope.lineage,
            &[&id],
            || lock(&parent.inner).journal.lineage = new_id(),
        )
        .unwrap();
    assert_eq!(output[0].status, Unknown);
    let scope = Scope::new(&parent);
    assert_eq!(scope.statuses(&fixture.manager, &[&id]), [ObservedRunning]);
    // Same parent identity, but the child became terminal after sampling.
    let output = fixture
        .manager
        .observe_linked_after(
            &scope.parent,
            &scope.incarnation,
            &scope.lineage,
            &[&id],
            || {
                let mut owner = lock(&parent.inner);
                parent
                    .append(
                        &mut owner,
                        "delegation",
                        "delegation",
                        json!({"action":"update","child":id,"status":"done"}),
                        AppendClass::Normal,
                    )
                    .unwrap();
            },
        )
        .unwrap();
    assert_eq!(output[0].status, Unknown);

    // A second genuine provider worker remains blocked on the same gate.
    let second = fixture.child(&parent, "other", "second");
    let second_id = second.id();
    second.submit("client", input("another task")).unwrap();
    wait(|| {
        fixture
            .manager
            .timing()
            .sessions
            .iter()
            .any(|row| row.id == second_id && row.turn.model_ns > 0)
    });
    assert_eq!(
        scope.statuses(&fixture.manager, &[&second_id]),
        [ObservedRunning]
    );
    let cancelled = {
        let owner = lock(&second.inner);
        let cancel = owner.cancel.as_ref().unwrap().clone();
        cancel.store(true, Ordering::Release);
        cancel
    };
    assert_eq!(scope.statuses(&fixture.manager, &[&second_id]), [Unknown]);
    let owner = lock(&second.inner);
    assert!(owner.state.turn.is_some());
    assert!(Arc::ptr_eq(owner.cancel.as_ref().unwrap(), &cancelled));
}

#[test]
fn linked_observation_leaves_an_abandoned_cold_turn_unloaded() {
    let root = std::env::temp_dir().join(format!("ev-linked-cold-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let router = Arc::new(Router::default());
    let parent_id = new_id();
    let child_id = ev_protocol::child_id(&parent_id, "call");
    let settings = Settings {
        provider: "test".into(),
        model: "fixture".into(),
        permissions: "full-access".into(),
        ..Settings::default()
    };
    {
        let manager = Manager::open(config(&root, router.clone())).unwrap();
        manager
            .create(
                &parent_id,
                root.to_str().unwrap(),
                vec![],
                settings.clone(),
                None,
            )
            .unwrap();
        let child = manager
            .create(
                &child_id,
                root.to_str().unwrap(),
                vec![],
                settings,
                Some(Parent {
                    session: parent_id.clone(),
                    call: "call".into(),
                    machine: String::new(),
                }),
            )
            .unwrap();
        let mut owner = lock(&child.inner);
        child
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":"unfinished"}),
                AppendClass::Normal,
            )
            .unwrap();
        drop(owner);
        manager.shutdown().unwrap();
    }
    let manager = Manager::open(config(&root, router)).unwrap();
    let parent = manager.get(&parent_id).unwrap();
    // Record the binding without launching its worker, so the cold
    // abandoned child's open turn remains in its journal.
    record(&parent, &child_id, "call", "");
    let scope = Scope::new(&parent);
    let before = fs::read(manager.path(&child_id)).unwrap();
    assert_eq!(manager.describe(&child_id).unwrap()["status"], "running");
    assert!(manager.loaded(&child_id).is_none());
    assert_eq!(scope.statuses(&manager, &[&child_id]), [Unknown]);
    assert!(manager.loaded(&child_id).is_none());
    assert_eq!(fs::read(manager.path(&child_id)).unwrap(), before);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
