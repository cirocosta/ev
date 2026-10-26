//! Records one step admits together share one write and one sync: they
//! are admitted in order, published once each after the sync, repaired as
//! a unit after a failed write, and torn by a crash only at a record end.
use super::*;
use std::io::Write as _;

fn start(turn: &str) -> (&'static str, &'static str, Value) {
    ("turn.start", "turn_start", json!({"id":turn}))
}
fn user(text: &str) -> (&'static str, &'static str, Value) {
    ("message", "message", json!({"role":"user","text":text}))
}
fn end(turn: &str) -> (&'static str, &'static str, Value) {
    let usage = serde_json::to_value(Usage::default()).unwrap();
    let ended = json!({"id":turn,"status":"done","error":"","reason":"","usage":usage});
    ("turn.end", "turn_end", ended)
}

/// The durable records `subscription` received so far, in order.
fn received(subscription: &Subscription) -> Vec<Published> {
    subscription
        .receiver
        .try_iter()
        .filter(|published| published["seq"].as_u64().unwrap_or(0) > 0)
        .collect()
}
fn seqs(published: &[Published]) -> Vec<u64> {
    published
        .iter()
        .map(|published| published["seq"].as_u64().unwrap())
        .collect()
}
fn bytes(published: &[Published]) -> Vec<u8> {
    published.iter().flat_map(|p| p.line.to_vec()).collect()
}
fn tool_call(id: &str, path: &str) -> ToolCall {
    ToolCall {
        id: id.into(),
        name: "read_file".into(),
        arguments: json!({"path": path}),
    }
}
/// A reply that asks for one read group of `paths`.
fn reads(turn: usize, paths: &[&str]) -> Message {
    Message {
        role: "assistant".into(),
        tool_calls: paths
            .iter()
            .enumerate()
            .map(|(n, path)| tool_call(&format!("call_{turn}_{n}"), path))
            .collect(),
        ..Message::default()
    }
}
fn answer() -> Message {
    Message {
        role: "assistant".into(),
        text: "done".into(),
        ..Message::default()
    }
}
fn contiguous(events: &[Value]) {
    for (n, event) in events.iter().enumerate() {
        assert_eq!(event["seq"], n as u64 + 1, "records stay contiguous");
    }
}

#[test]
fn a_group_publishes_each_record_once_in_order_after_one_sync() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let path = manager.path(text(&session.info(), "id"));
    let before = lock(&session.inner).state.last_seq;
    let subscription = session.subscribe(before, "").unwrap();
    let size = fs::metadata(&path).unwrap().len();
    {
        let mut owner = lock(&session.inner);
        let syncs = owner.journal.syncs;
        // the end is admitted against the state the start leaves.
        session
            .append_group(
                &mut owner,
                vec![start("one"), user("grouped"), end("one")],
                AppendClass::Normal,
            )
            .unwrap();
        assert_eq!(owner.journal.syncs, syncs + 1);
        assert!(owner.state.turn.is_none());
    }
    let published = received(&subscription);
    assert_eq!(seqs(&published), [before + 1, before + 2, before + 3]);
    let journal = fs::read(&path).unwrap();
    assert_eq!(journal[usize::try_from(size).unwrap()..], bytes(&published));
    // each record once: nothing more arrives.
    assert!(received(&subscription).is_empty());
    contiguous(&session.events());
    drop(subscription);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_refused_record_ends_the_group_after_writing_the_ones_before_it() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let path = manager.path(text(&session.info(), "id"));
    let before = lock(&session.inner).state.last_seq;
    let subscription = session.subscribe(before, "").unwrap();
    {
        let mut owner = lock(&session.inner);
        // a second start while the first turn runs is refused, as it would
        // be appended alone.
        let error = session
            .append_group(
                &mut owner,
                vec![start("two"), start("three"), user("never")],
                AppendClass::Normal,
            )
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Invalid);
        assert_eq!(owner.state.last_seq, before + 1);
        assert_eq!(owner.state.turn.as_deref(), Some("two"));
        assert!(owner.broken.is_none() && !owner.journal.pending());
        // a refused first record writes nothing.
        let size = fs::metadata(&path).unwrap().len();
        let error = session
            .append_group(
                &mut owner,
                vec![start("four"), end("two")],
                AppendClass::Normal,
            )
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Invalid);
        assert_eq!(fs::metadata(&path).unwrap().len(), size);
        session
            .append(
                &mut owner,
                "turn.end",
                "turn_end",
                end("two").2,
                AppendClass::Normal,
            )
            .unwrap();
    }
    let published = received(&subscription);
    assert_eq!(seqs(&published), [before + 1, before + 2]);
    assert_eq!(text(&published[0], "type"), "turn.start");
    assert!(fs::read(&path).unwrap().ends_with(&bytes(&published)));
    contiguous(&session.events());
    drop(subscription);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_failed_group_sync_holds_the_group_until_repair_writes_it_as_a_unit() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let id = text(&session.info(), "id").to_owned();
    let path = manager.path(&id);
    let before = lock(&session.inner).state.last_seq;
    let subscription = session.subscribe(before, "").unwrap();
    let durable = fs::read(&path).unwrap();
    {
        let mut owner = lock(&session.inner);
        let messages = owner.state.message_records.len();
        owner.journal.fail_next_sync();
        assert!(
            session
                .append_group(
                    &mut owner,
                    vec![start("five"), user("uncertain")],
                    AppendClass::Normal,
                )
                .is_err()
        );
        // the uncertain write of today: fenced, the state of the durable
        // records, nothing published.
        assert!(owner.broken.is_some());
        assert!(owner.journal.pending());
        assert_eq!(owner.state.last_seq, before);
        assert!(owner.state.turn.is_none());
        assert_eq!(owner.state.message_records.len(), messages);
        assert!(!session.idle(&owner, Duration::ZERO));
        let error = session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                start("six").2,
                AppendClass::Normal,
            )
            .unwrap_err();
        assert_eq!(error.code, owner.broken.as_ref().unwrap().code);
        assert!(received(&subscription).is_empty());
        // the group's bytes may have reached the file; repair replaces them.
        assert!(fs::read(&path).unwrap().starts_with(&durable));
        session.repair_storage(&mut owner).unwrap();
        assert!(owner.broken.is_none() && !owner.journal.pending());
    }
    let repaired = received(&subscription);
    assert_eq!(seqs(&repaired), [before + 1, before + 2, before + 3]);
    assert_eq!(
        repaired.iter().map(|p| text(p, "type")).collect::<Vec<_>>(),
        ["turn.start", "message", "turn.end"]
    );
    assert_eq!(repaired[2]["turn_end"]["status"], "error");
    assert_eq!(
        fs::read(&path).unwrap(),
        [durable, bytes(&repaired)].concat()
    );
    contiguous(&session.events());

    // settled again, it unloads, and a viewer reads every record once.
    drop(subscription);
    drop(session);
    wait(|| manager.unload_idle(Duration::ZERO).len() == 1);
    let Attached::Dormant(dormant) = manager.attach(&id, 0).unwrap() else {
        panic!("the unloaded session attached live");
    };
    assert_eq!(dormant.replay, fs::read(&path).unwrap());
    assert_eq!(dormant.next, before + 3);
    drop(dormant);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_turn_whose_opening_sync_fails_starts_no_work_until_repair() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let first = input("first");
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "input",
                "input",
                json!(first),
                AppendClass::Normal,
            )
            .unwrap();
        owner.journal.fail_next_sync();
    }
    session.start_turn();
    {
        let owner = lock(&session.inner);
        assert!(owner.broken.is_some());
        assert!(owner.state.turn.is_none() && owner.cancel.is_none());
        assert_eq!(owner.state.queue().len(), 1);
    }
    assert!(lock(&script.requests).is_empty());
    // the next submission repairs: the opening becomes durable as one
    // unit, its turn ends with the storage failure, and the new input runs.
    session.submit("client", input("second")).unwrap();
    wait(|| kinds(&session.events(), "turn.end") == 2 && session.info()["status"] == "idle");
    let events = session.events();
    contiguous(&events);
    let ended: Vec<_> = events.iter().filter_map(|e| e.get("turn_end")).collect();
    assert_eq!(ended[0]["status"], "error");
    assert_eq!(ended[1]["status"], "done");
    assert_eq!(
        events
            .iter()
            .filter(|e| e["message"]["input"] == first.id)
            .count(),
        1
    );
    assert!(!events.iter().any(|e| e["discard"]["input"] == first.id));
    assert_eq!(lock(&script.requests).len(), 1);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

fn kinds(events: &[Value], kind: &str) -> usize {
    events.iter().filter(|e| text(e, "type") == kind).count()
}

#[test]
fn a_read_group_records_its_results_with_one_sync() {
    let script = Script::new(vec![reads(0, &["a.txt", "b.txt", "c.txt"]), answer()]);
    let (root, manager, session) = fixture(&script);
    for name in ["a.txt", "b.txt", "c.txt"] {
        fs::write(root.join(name), format!("{name}\n")).unwrap();
    }
    let before = lock(&session.inner).state.last_seq;
    let subscription = session.subscribe(before, "").unwrap();
    let syncs = lock(&session.inner).journal.syncs;
    session.submit("client", input("read three files")).unwrap();
    done(&session);
    let events = session.events();
    contiguous(&events);
    let results: Vec<_> = events
        .iter()
        .filter(|e| e["message"]["role"] == "tool")
        .collect();
    assert_eq!(results.len(), 3);
    assert!(results.iter().all(|e| e["message"]["failed"] == false));
    let first = results[0]["seq"].as_u64().unwrap();
    assert_eq!(
        results
            .iter()
            .map(|e| e["seq"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [first, first + 1, first + 2]
    );
    // the input alone; then the turn start and its input as one write; the
    // prompt; the call; the three results as one write; the answer; the end.
    let appended = events.len() as u64 - before;
    assert_eq!(appended, 10);
    assert_eq!(lock(&session.inner).journal.syncs - syncs, 7);
    let published = received(&subscription);
    assert_eq!(
        seqs(&published),
        (before + 1..=before + appended).collect::<Vec<_>>()
    );
    let path = manager.path(text(&session.info(), "id"));
    assert!(fs::read(&path).unwrap().ends_with(&bytes(&published)));
    drop(subscription);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_group_torn_by_a_crash_keeps_its_whole_records_for_viewers_and_loads() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let id = text(&session.info(), "id").to_owned();
    let path = manager.path(&id);
    session.submit("client", input("hello")).unwrap();
    done(&session);
    drop(session);
    wait(|| manager.unload_idle(Duration::ZERO).len() == 1);
    let durable = fs::read(&path).unwrap();
    let last = memchr::memchr_iter(b'\n', &durable).count() as u64;
    // a crashed writer's group: two whole records and part of a third,
    // never synced.
    let record = |seq: u64| {
        format!(
            "{}\n",
            json!({"seq":seq,"time":now(),"type":"meta","meta":{"title":format!("title {seq}")}})
        )
    };
    let whole = format!("{}{}", record(last + 1), record(last + 2));
    let torn = &record(last + 3)[..20];
    fs::OpenOptions::new()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(format!("{whole}{torn}").as_bytes())
        .unwrap();
    // a viewer reads the whole records, synced first, and stops at the tear.
    let Attached::Dormant(dormant) = manager.attach(&id, last).unwrap() else {
        panic!("the unloaded session attached live");
    };
    assert_eq!(dormant.replay, whole.as_bytes());
    assert_eq!(dormant.next, last + 2);
    assert_eq!(manager.dormancy.syncs.load(Ordering::Relaxed), 1);
    drop(dormant);
    // a load keeps the same records and drops the tear.
    let loaded = manager.get(&id).unwrap();
    assert_eq!(loaded.info()["last_seq"], last + 2);
    assert_eq!(
        fs::read(&path).unwrap(),
        [durable, whole.into_bytes()].concat()
    );
    contiguous(&loaded.events());
    assert_eq!(
        loaded.events().last().unwrap()["meta"]["title"],
        format!("title {}", last + 2)
    );
    drop(loaded);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
