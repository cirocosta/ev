//! The summaries sessions keep for listings, and the generation that
//! tells a listing whether anything it shows changed.
use super::*;

/// The summary `info` shows, folded now rather than kept.
fn fresh(session: &Session) -> Value {
    let shells = session.shells().iter().filter(|s| s.running).count();
    let owner = lock(&session.inner);
    let mut info = summarize(
        &owner.state,
        &owner.controller,
        owner.subscribers.len(),
        &owner.activity,
        owner.auditing,
    );
    drop(owner);
    info["shells"] = json!(shells);
    info
}

/// `change` moves the generation, and `info` then shows what it did.
fn moves(manager: &Manager, session: &Session, change: impl FnOnce()) {
    session.info();
    let before = manager.listing_generation();
    change();
    assert_ne!(manager.listing_generation(), before);
    assert_eq!(session.info(), fresh(session));
}

#[test]
fn kept_summaries_follow_every_change_a_listing_shows() {
    let script = Script::new(vec![
        Message {
            role: "assistant".into(),
            tool_calls: vec![ToolCall {
                id: "slow".into(),
                name: "shell".into(),
                arguments: json!({"action":"run","command":"sleep 2","yield_ms":1}),
            }],
            ..Default::default()
        },
        Message {
            role: "assistant".into(),
            text: "started".into(),
            ..Default::default()
        },
    ]);
    let (root, manager, session) = fixture(&script);
    // nothing changed: the kept summary stands, and needs no lock.
    session.info();
    let before = manager.listing_generation();
    let owner = lock(&session.inner);
    let (sender, receiver) = std::sync::mpsc::channel();
    thread::scope(|scope| {
        scope.spawn(|| sender.send(session.summary()).unwrap());
        let kept = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(kept["id"], owner.state.session["id"]);
    });
    drop(owner);
    assert_eq!(manager.listing_generation(), before);

    moves(&manager, &session, || session.claim("viewer").unwrap());
    let mut subscription = None;
    moves(&manager, &session, || {
        subscription = Some(session.subscribe(0, "").unwrap());
    });
    assert_eq!(session.info()["watchers"], 1);
    moves(&manager, &session, || drop(subscription.take()));
    assert_eq!(session.info()["watchers"], 0);
    moves(&manager, &session, || session.activity("thinking"));
    assert_eq!(session.info()["activity"], "thinking");
    moves(&manager, &session, || {
        session.submit("viewer", input("start a shell")).unwrap();
        done(&session);
    });
    // the shell outlives the turn; its exit appends nothing.
    assert_eq!(session.info()["shells"], 1);
    let running = manager.listing_generation();
    wait(|| fresh(&session)["shells"] == 0);
    assert_ne!(manager.listing_generation(), running);
    assert_eq!(session.info()["shells"], 0);
    assert_eq!(session.info(), fresh(&session));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn loading_and_unloading_move_the_generation() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    drop(session);
    let loaded = manager.listing_generation();
    wait(|| manager.unload_idle(Duration::ZERO).len() == 1);
    let unloaded = manager.listing_generation();
    assert_ne!(unloaded, loaded);
    // listing an unloaded session leaves the generation alone.
    manager.list().unwrap();
    assert_eq!(manager.listing_generation(), unloaded);
    manager.get(&id).unwrap();
    assert_ne!(manager.listing_generation(), unloaded);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
