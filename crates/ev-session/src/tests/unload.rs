//! Unloading idle sessions against concurrent loads, appends, and
//! subscriptions, and reloading them.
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
        unloaded += manager.unload_idle(Duration::ZERO);
        thread::yield_now();
    }
    unloaded
}

fn title(n: usize) -> MetaChange {
    MetaChange {
        title: Some(format!("title {n}")),
        ..MetaChange::default()
    }
}

fn kinds(events: &[Value], kind: &str) -> usize {
    events.iter().filter(|e| text(e, "type") == kind).count()
}

#[test]
fn an_idle_session_unloads_and_reloads_without_recovery() {
    let (root, manager, id, before) = idle_fixture();
    let held = manager.get(&id).unwrap();
    assert_eq!(manager.unload_idle(Duration::ZERO), 0, "a caller holds it");
    drop(held);
    // the finished turn's worker may still hold the session briefly.
    wait(|| manager.unload_idle(Duration::ZERO) == 1);
    assert!(!lock(&manager.sessions).contains_key(&id));
    // the writer lock and descriptor are released.
    drop(Journal::open(&manager.path(&id)).unwrap());
    // listings use the summary it left, which is what a fold describes.
    assert!(lock(&manager.peeks).map.contains_key(&id));
    let cached = manager.describe(&id).unwrap();
    lock(&manager.peeks).map.clear();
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
    assert_eq!(manager.unload_idle(Duration::ZERO), 0);
    script.release.store(true, Ordering::Release);
    wait(|| {
        weak.upgrade()
            .is_some_and(|s| text(&s.info(), "status") == "idle")
    });
    // a subscriber keeps it loaded without holding it.
    let subscription = manager.get(&id).unwrap().subscribe(0, "").unwrap();
    thread::sleep(Duration::from_millis(20));
    assert_eq!(manager.unload_idle(Duration::ZERO), 0);
    drop(subscription);
    // activity since the bound keeps it loaded.
    assert_eq!(manager.unload_idle(Duration::from_secs(3600)), 0);
    wait(|| manager.unload_idle(Duration::ZERO) == 1);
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
            let mut subscription = manager.get(&id).unwrap().subscribe(0, "").unwrap();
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
