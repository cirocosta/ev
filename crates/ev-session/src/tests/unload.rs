//! Unloading idle sessions against concurrent loads, appends, and
//! subscriptions, and reloading them.
use super::settings_for_test as settings;
use super::*;

/// An idle session after one finished turn, with no reference held.
fn idle_fixture() -> (PathBuf, Manager, String, Vec<Value>) {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    session.submit("client", input("hello")).unwrap();
    done(&session);
    let events = session.events();
    drop(session);
    (root, manager, id, events)
}

/// Unload whatever is idle until `stop`; returns how many unloads ran.
fn unloader(manager: &Manager, stop: &AtomicBool) -> usize {
    let mut unloaded = 0;
    while !stop.load(Ordering::Acquire) {
        unloaded += manager.unload_idle(Duration::ZERO).len();
        thread::yield_now();
    }
    unloaded
}

#[test]
fn an_idle_session_unloads_and_reloads_without_recovery() {
    let (root, manager, id, before) = idle_fixture();
    let held = manager.get(&id).unwrap();
    assert_eq!(
        manager.unload_idle(Duration::ZERO).len(),
        0,
        "a caller holds it"
    );
    drop(held);
    // the finished turn's worker may still hold the session briefly.
    wait(|| manager.unload_idle(Duration::ZERO).len() == 1);
    assert!(!lock(&manager.sessions).contains_key(&id));
    // the writer lock and descriptor are released.
    drop(Journal::open(&manager.path(&id)).unwrap());
    // listings use the summary it left, which is what a fold describes.
    assert!(manager.summaries().map.contains_key(&id));
    let cached = manager.describe(&id).unwrap();
    manager.summaries().map.clear();
    assert_eq!(cached, manager.describe(&id).unwrap());
    let reloaded = manager.get(&id).unwrap();
    // recovery had nothing to record.
    assert_eq!(reloaded.events(), before);
    reloaded.submit("client", input("again")).unwrap();
    wait(|| {
        text(&reloaded.info(), "status") == "idle" && kinds(&reloaded.events(), "turn.end") == 2
    });
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn closed_and_archived_sessions_unload_without_replaying_finalization() {
    for archive in [false, true] {
        let (root, manager, session) = fixture(&Script::new(vec![]));
        let id = session.id();
        if archive {
            manager.archive(&id, "client", false, false).unwrap();
        } else {
            session.close("client").unwrap();
        }
        let before = session.events();
        assert_eq!(kinds(&before, "close"), 1);
        assert_eq!(kinds(&before, "archive"), usize::from(archive));
        assert_eq!(text(&session.info(), "status"), "closed");
        {
            let mut owner = lock(&session.inner);
            assert!(owner.resource_cleanup == ResourceCleanup::Complete);
            for unfinished in [ResourceCleanup::Pending, ResourceCleanup::Running] {
                owner.resource_cleanup = unfinished;
                assert!(!session.idle(&owner, Duration::ZERO));
            }
            owner.resource_cleanup = ResourceCleanup::Complete;
        }
        drop(session);

        assert_eq!(
            manager.unload_idle(Duration::ZERO).as_slice(),
            std::slice::from_ref(&id)
        );
        assert!(!lock(&manager.sessions).contains_key(&id));
        drop(Journal::open(&manager.path(&id)).unwrap());

        let reloaded = manager.get(&id).unwrap();
        assert_eq!(text(&reloaded.info(), "status"), "closed");
        assert_eq!(reloaded.events(), before);
        let refused = reloaded
            .submit("client", input("must not run"))
            .unwrap_err();
        assert_eq!(refused.code, ErrorCode::Closed);
        assert_eq!(reloaded.events(), before);
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn busy_or_recent_sessions_stay_loaded() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    script.release.store(false, Ordering::Release);
    session.submit("client", input("slow")).unwrap();
    wait(|| lock(&session.inner).state.turn.is_some());
    let weak = Arc::downgrade(&session);
    drop(session);
    // the turn's worker holds the session; a running turn stays loaded.
    assert_eq!(manager.unload_idle(Duration::ZERO).len(), 0);
    script.release.store(true, Ordering::Release);
    wait(|| {
        weak.upgrade()
            .is_some_and(|s| text(&s.info(), "status") == "idle")
    });
    // a subscriber keeps it loaded without holding it.
    let subscription = manager.get(&id).unwrap().subscribe(0).unwrap();
    thread::sleep(Duration::from_millis(20));
    assert_eq!(manager.unload_idle(Duration::ZERO).len(), 0);
    drop(subscription);
    // activity since the bound keeps it loaded.
    assert_eq!(manager.unload_idle(Duration::from_secs(3600)).len(), 0);
    wait(|| manager.unload_idle(Duration::ZERO).len() == 1);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unloads_racing_gets_never_open_a_second_writer() {
    let (root, manager, id, before) = idle_fixture();
    let stop = AtomicBool::new(false);
    let unloaded = thread::scope(|scope| {
        let unloads = scope.spawn(|| unloader(&manager, &stop));
        for n in 0..300 {
            // a load never meets the journal still held by an unload.
            let session = manager.get(&id).unwrap();
            assert!(
                !lock(&session.inner).unloaded,
                "get returned an unloaded session"
            );
            assert_eq!(session.events().len(), before.len());
            drop(session);
            if n % 10 == 0 {
                thread::sleep(Duration::from_millis(1));
            }
        }
        stop.store(true, Ordering::Release);
        unloads.join().unwrap()
    });
    assert!(unloaded > 0, "the race never unloaded");
    assert_eq!(manager.get(&id).unwrap().events(), before);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unloads_racing_appends_lose_no_record() {
    let (root, manager, id, before) = idle_fixture();
    let stop = AtomicBool::new(false);
    let unloaded = thread::scope(|scope| {
        let unloads = scope.spawn(|| unloader(&manager, &stop));
        for n in 0..300 {
            manager
                .get(&id)
                .unwrap()
                .set_meta("client", title(n))
                .unwrap();
            if n % 10 == 0 {
                thread::sleep(Duration::from_millis(1));
            }
        }
        stop.store(true, Ordering::Release);
        unloads.join().unwrap()
    });
    assert!(unloaded > 0, "the race never unloaded");
    let session = manager.get(&id).unwrap();
    let events = session.events();
    assert_eq!(events.len(), before.len() + 300);
    assert_eq!(kinds(&events, "meta"), 300);
    for (n, event) in events.iter().enumerate() {
        assert_eq!(event["seq"].as_u64(), Some(n as u64 + 1));
    }
    assert_eq!(
        session.info()["meta"]["title"]["text"],
        json!("title 299"),
        "{}",
        session.info()["meta"]
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unloads_racing_subscriptions_keep_subscribers_on_the_loaded_session() {
    let (root, manager, id, before) = idle_fixture();
    let stop = AtomicBool::new(false);
    let unloaded = thread::scope(|scope| {
        let unloads = scope.spawn(|| unloader(&manager, &stop));
        let mut records = before.len();
        for n in 0..200 {
            let mut subscription = manager.get(&id).unwrap().subscribe(0).unwrap();
            assert_eq!(subscription.take_replay().unwrap().len(), records);
            // an append while subscribed reaches this subscriber: the
            // session it listens to stays the loaded one.
            manager
                .get(&id)
                .unwrap()
                .set_meta("client", title(n))
                .unwrap();
            records += 1;
            let delivered = subscription
                .receiver
                .recv_timeout(Duration::from_secs(5))
                .expect("live record");
            assert_eq!(delivered["seq"].as_u64(), Some(records as u64));
            drop(subscription);
            if n % 10 == 0 {
                thread::sleep(Duration::from_millis(1));
            }
        }
        stop.store(true, Ordering::Release);
        unloads.join().unwrap()
    });
    assert!(unloaded > 0, "the race never unloaded");
    assert_eq!(manager.get(&id).unwrap().events().len(), before.len() + 200);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_reload_keeps_the_environment_the_session_was_created_with() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let id = new_id();
    let created = manager
        .create(
            &id,
            root.to_str().unwrap(),
            vec!["PATH=/usr/bin:/bin".into(), "EV_UNLOAD_TEST=kept".into()],
            settings(),
            None,
        )
        .unwrap();
    let environment = lock(&created.inner).environment.clone();
    drop((created, session));
    wait(|| {
        manager.unload_idle(Duration::ZERO);
        !lock(&manager.sessions).contains_key(&id)
    });
    let reloaded = manager.get(&id).unwrap();
    // not the server's own environment.
    assert_eq!(lock(&reloaded.inner).environment, environment);
    assert!(!lock(&manager.environments).contains_key(&id));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_shell_with_unread_output_keeps_its_session_loaded() {
    let (root, manager, id, _) = idle_fixture();
    let session = manager.get(&id).unwrap();
    let tools = session.toolset();
    let call = |arguments: Value| ToolCall {
        id: new_id(),
        name: "shell".into(),
        arguments,
    };
    let started = tools.execute(
        &call(json!({"action":"run","command":"sleep 0.2; printf unread","yield_ms":0})),
        &AtomicBool::new(false),
    );
    let shell: Value = serde_json::from_str(&started.text).unwrap();
    wait(|| tools.shells().iter().all(|shell| !shell.running));
    drop(session);
    thread::sleep(Duration::from_millis(20));
    assert_eq!(manager.unload_idle(Duration::ZERO).len(), 0);
    let polled = tools.execute(
        &call(json!({"action":"poll","id":shell["id"],"yield_ms":0})),
        &AtomicBool::new(false),
    );
    assert!(polled.text.contains("unread"), "{}", polled.text);
    drop(tools);
    wait(|| manager.unload_idle(Duration::ZERO).len() == 1);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

struct Held(AtomicBool);
impl ev_tools::ToolExtension for Held {
    fn specs(&self) -> Vec<ev_protocol::model::ToolSpec> {
        Vec::new()
    }
    fn effect(&self, _: &ToolCall) -> Option<ev_tools::Result<Option<String>>> {
        None
    }
    fn execute(&self, _: &ToolCall, _: &AtomicBool) -> Option<ev_tools::ToolResult> {
        None
    }
    fn in_use(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

#[test]
fn an_open_integration_keeps_its_session_loaded() {
    let root = std::env::temp_dir().join(format!("ev-unload-held-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let held = Arc::new(Held(AtomicBool::new(true)));
    let mut config = private_config(root.join("sessions"));
    let extension = held.clone();
    config.tool_extensions = Some(Arc::new(move |_| {
        vec![extension.clone() as Arc<dyn ev_tools::ToolExtension>]
    }));
    let manager = Manager::open(config).unwrap();
    let id = new_id();
    drop(
        manager
            .create(&id, root.to_str().unwrap(), vec![], settings(), None)
            .unwrap()
            .toolset(),
    );
    assert_eq!(manager.unload_idle(Duration::ZERO).len(), 0);
    held.0.store(false, Ordering::Release);
    assert_eq!(manager.unload_idle(Duration::ZERO), [id]);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// A change that keeps a session from being idle.
type Gate = dyn Fn(&Session, &mut Inner);

#[test]
fn each_idle_gate_keeps_a_session_loaded() {
    let (root, manager, _session) = fixture(&Script::new(vec![]));
    let cases: Vec<(&str, Box<Gate>)> = vec![
        ("unloaded", Box::new(|_, o| o.unloaded = true)),
        ("stopping", Box::new(|_, o| o.stopping = true)),
        ("closing", Box::new(|_, o| o.closing = true)),
        ("saving", Box::new(|_, o| o.saving = true)),
        ("forwarding", Box::new(|_, o| o.forwarding = true)),
        (
            "broken",
            Box::new(|_, o| o.broken = Some(SessionError::unavailable("x"))),
        ),
        (
            "turn worker",
            Box::new(|_, o| o.cancel = Some(Arc::default())),
        ),
        (
            "cleanup",
            Box::new(|_, o| o.resource_cleanup = ResourceCleanup::Running),
        ),
        (
            "subscriber",
            Box::new(|s, _| {
                drop(
                    lock(&s.subscribers)
                        .senders
                        .insert(0, crate::Subscriber::active()),
                );
            }),
        ),
        ("turn", Box::new(|_, o| o.state.turn = Some("t".into()))),
        (
            "queued input",
            Box::new(|s, o| {
                s.append(
                    o,
                    "input",
                    "input",
                    json!({"id":new_id(),"mode":"queue","text":"later"}),
                    AppendClass::Normal,
                )
                .unwrap();
            }),
        ),
        (
            "voice",
            Box::new(|_, o| o.state.voice_live = Some(json!({}))),
        ),
        (
            "child",
            Box::new(|s, o| {
                s.append(
                    o,
                    "delegation",
                    "delegation",
                    json!({"action":"start","call":"call","task":"test","permissions":"ask",
                        "child":ev_protocol::child_id(&o.state.view.session.id, "call"),"status":"starting"}),
                    AppendClass::Normal,
                )
                .unwrap();
            }),
        ),
        (
            "working goal",
            Box::new(|_, o| {
                o.state.view.goal = Some(ev_protocol::Goal {
                    status: "working".into(),
                    ..Default::default()
                });
            }),
        ),
        (
            "bug report",
            Box::new(|_, o| o.state.bug_reports.push(json!({"phase":"queued"}))),
        ),
        (
            "workspace",
            Box::new(|_, o| o.state.workspace = Some(json!({"ready":false}))),
        ),
        ("pod", Box::new(|_, o| o.state.session["pod"] = json!({}))),
    ];
    for (gate, close) in cases {
        let id = new_id();
        let session = manager
            .create(&id, root.to_str().unwrap(), vec![], settings(), None)
            .unwrap();
        let mut owner = lock(&session.inner);
        assert!(session.idle(&owner, Duration::ZERO), "{gate}: idle before");
        close(&session, &mut owner);
        assert!(!session.idle(&owner, Duration::ZERO), "{gate}");
        // a shutdown would wait for the work these gates stand for.
        lock(&manager.sessions).remove(&id);
    }
    let session = manager
        .create(&new_id(), root.to_str().unwrap(), vec![], settings(), None)
        .unwrap();
    assert!(
        !session.idle(&lock(&session.inner), Duration::from_secs(3600)),
        "recent"
    );
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_unloaded_session_object_writes_nothing() {
    let (root, manager, id, _) = idle_fixture();
    let session = manager.get(&id).unwrap();
    let before = fs::read(manager.path(&id)).unwrap();
    {
        // what an unload leaves for a reference upgraded after its check.
        let mut owner = lock(&session.inner);
        owner.unloaded = true;
        owner.stopping = true;
        owner.journal.detach();
    }
    let closed = |result: Result<()>| assert_eq!(result.unwrap_err().code, ErrorCode::Closed);
    closed(session.set_meta("client", title(0)));
    closed(session.claim("client"));
    {
        let mut owner = lock(&session.inner);
        closed(session.append(&mut owner, "meta", "meta", json!({}), AppendClass::Normal));
        closed(session.repair_storage(&mut owner));
    }
    closed(session.subscribe(0).map(drop));
    assert_eq!(fs::read(manager.path(&id)).unwrap(), before);
    // another owner may open the journal.
    drop(Journal::open(&manager.path(&id)).unwrap());
    lock(&manager.sessions).remove(&id);
    drop(session);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn weak_references_upgraded_across_unloads_write_nothing_stale() {
    let (root, manager, id, before) = idle_fixture();
    let stop = AtomicBool::new(false);
    let (written, unloaded) = thread::scope(|scope| {
        let unloads = scope.spawn(|| unloader(&manager, &stop));
        let mut written = 0;
        let mut weak = Arc::downgrade(&manager.get(&id).unwrap());
        for n in 0..400 {
            let Some(session) = weak.upgrade() else {
                weak = Arc::downgrade(&manager.get(&id).unwrap());
                continue;
            };
            match session.set_meta("client", title(n)) {
                Ok(()) => written += 1,
                Err(error) => assert_eq!(error.code, ErrorCode::Closed, "{error:?}"),
            }
            if let Err(error) = session.subscribe(0) {
                assert_eq!(error.code, ErrorCode::Closed, "{error:?}");
            }
            drop(session);
            // the unloader takes the session only between two upgrades,
            // which a busy machine may never give it: now and then, leave
            // the session alone until it is gone.
            if n % 40 == 0 {
                wait(|| weak.upgrade().is_none());
            }
            thread::yield_now();
        }
        stop.store(true, Ordering::Release);
        (written, unloads.join().unwrap())
    });
    assert!(unloaded > 0, "the race never unloaded");
    let events = manager.get(&id).unwrap().events();
    assert_eq!(events.len(), before.len() + written);
    assert_eq!(kinds(&events, "meta"), written);
    for (n, event) in events.iter().enumerate() {
        assert_eq!(event["seq"].as_u64(), Some(n as u64 + 1));
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sessions_with_one_environment_share_it_loaded_and_unloaded() {
    let (root, manager, _, _) = idle_fixture();
    let create = |environment: &str| {
        let session = manager
            .create(
                &new_id(),
                root.to_str().unwrap(),
                vec![environment.into()],
                settings_for_test(),
                None,
            )
            .unwrap();
        let id = text(&session.info(), "id").to_owned();
        let environment = lock(&session.inner).environment.clone();
        (id, environment)
    };
    let (first, shared) = create("SOAK=1");
    let (_, again) = create("SOAK=1");
    let (_, other) = create("SOAK=2");
    assert!(Arc::ptr_eq(&shared, &again));
    assert!(!Arc::ptr_eq(&shared, &other));
    assert_eq!(shared["SOAK"], "1");
    // unloaded, a session waits with the same copy, and loads with it.
    wait(|| !manager.unload_idle(Duration::ZERO).is_empty() && manager.loaded(&first).is_none());
    assert!(Arc::ptr_eq(&lock(&manager.environments)[&first], &shared));
    let loaded = manager.get(&first).unwrap();
    assert!(Arc::ptr_eq(&lock(&loaded.inner).environment, &shared));
    drop(loaded);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_session_unloaded_again_lists_its_new_summary() {
    let (root, manager, id, _) = idle_fixture();
    wait(|| manager.unload_idle(Duration::ZERO).len() == 1);
    manager
        .get(&id)
        .unwrap()
        .set_meta("client", title(7))
        .unwrap();
    wait(|| manager.unload_idle(Duration::ZERO).len() == 1);
    let listed = manager.describe(&id).unwrap();
    assert_eq!(listed["meta"]["title"]["text"], "title 7");
    manager.summaries().map.clear();
    assert_eq!(manager.describe(&id).unwrap(), listed);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn sweeps_alongside_lifecycle_work_and_shutdown() {
    let (root, manager, id, before) = idle_fixture();
    let message = before
        .iter()
        .find(|e| text(e, "type") == "message")
        .and_then(|e| e["seq"].as_u64())
        .unwrap();
    let stop = AtomicBool::new(false);
    thread::scope(|scope| {
        let unloads = scope.spawn(|| unloader(&manager, &stop));
        for count in 1..=10 {
            let fork = new_id();
            drop(manager.fork(&id, &fork, message).unwrap());
            manager.archive(&fork, "client", false, false).unwrap();
            manager.delete(&fork).unwrap();
            assert_eq!(
                manager.describe(&fork).unwrap_err().code,
                ErrorCode::NotFound
            );
            let events = manager.get(&id).unwrap().events();
            assert_eq!(&events[..before.len()], before);
            assert_eq!(events.len(), before.len() + count);
            assert!(
                events[before.len()..]
                    .iter()
                    .all(|event| text(event, "type") == ev_protocol::TYPE_FORK_CREATED)
            );
        }
        // shutdown while the sweep runs: later sweeps unload nothing.
        manager.shutdown().unwrap();
        thread::sleep(Duration::from_millis(20));
        assert_eq!(manager.unload_idle(Duration::ZERO), [] as [String; 0]);
        stop.store(true, Ordering::Release);
        unloads.join().unwrap();
    });
    fs::remove_dir_all(root).unwrap();
}
