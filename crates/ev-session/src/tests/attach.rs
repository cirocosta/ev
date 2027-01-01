//! Viewers attach without loading settled sessions, and follow them
//! across loads and unloads without missing or repeating a record.
use super::*;
use ev_protocol::command::SessionGuard;
use std::io::Write as _;

/// An idle session after one finished turn, unloaded.
fn unloaded() -> (PathBuf, Manager, String) {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    session.submit("client", input("hello")).unwrap();
    done(&session);
    drop(session);
    wait(|| manager.unload_idle(Duration::ZERO).len() == 1);
    (root, manager, id)
}

fn lines(bytes: &[u8]) -> Vec<Vec<u8>> {
    bytes
        .split_inclusive(|byte| *byte == b'\n')
        .map(<[u8]>::to_vec)
        .collect()
}

/// What a viewer's stream received: each record's line, in order.
#[derive(Default)]
struct Followed {
    next: u64,
    /// `next`, for the writer to wait on.
    progress: Arc<std::sync::atomic::AtomicU64>,
    records: Vec<Vec<u8>>,
    attaches: usize,
    dormant: usize,
}
impl Followed {
    fn record(&mut self, line: &[u8]) {
        let seq = serde_json::from_slice::<Value>(line).unwrap()["seq"]
            .as_u64()
            .unwrap();
        assert_eq!(seq, self.next + 1, "a record missed or repeated");
        self.next = seq;
        self.progress.store(seq, Ordering::Release);
        self.records.push(line.to_vec());
    }
    fn replay(&mut self, replay: &[u8], next: u64) {
        for line in lines(replay) {
            self.record(&line);
        }
        assert_eq!(self.next, next);
    }
}

/// Follow `id` as the server's stream does until `stop`, then attach
/// once more for the records written last.
fn follow(
    manager: &Manager,
    id: &str,
    stop: &AtomicBool,
    progress: Arc<std::sync::atomic::AtomicU64>,
) -> Followed {
    let mut followed = Followed {
        progress,
        ..Followed::default()
    };
    loop {
        let stopping = stop.load(Ordering::Acquire);
        let attached = match manager.attach(id, followed.next) {
            Ok(attached) => attached,
            Err(error) if error.code == ErrorCode::Unavailable => continue,
            Err(error) => panic!("attach: {error}"),
        };
        followed.attaches += 1;
        match attached {
            Attached::Live(subscription) => {
                followed.replay(&subscription.replay.concat(), subscription.next);
                if stopping {
                    return followed;
                }
                loop {
                    match subscription.receiver.recv_timeout(Duration::from_millis(5)) {
                        Ok(published) => {
                            if published["seq"].as_u64().unwrap_or(0) > 0 {
                                followed.record(&published.line);
                            }
                        }
                        Err(flume::RecvTimeoutError::Timeout) if stop.load(Ordering::Acquire) => {
                            break;
                        }
                        Err(flume::RecvTimeoutError::Timeout) => {}
                        Err(flume::RecvTimeoutError::Disconnected) => break,
                    }
                }
            }
            Attached::Dormant(dormant) => {
                followed.dormant += 1;
                followed.replay(&dormant.replay.concat(), dormant.next);
                if stopping {
                    return followed;
                }
                while !stop.load(Ordering::Acquire) {
                    match dormant.changed.recv_timeout(Duration::from_millis(5)) {
                        Err(flume::RecvTimeoutError::Timeout) => {}
                        _ => break,
                    }
                }
            }
        }
    }
}

#[test]
fn a_viewer_reads_a_settled_session_without_loading_it() {
    let (root, manager, id) = unloaded();
    let journal = fs::read(manager.path(&id)).unwrap();
    let Attached::Dormant(dormant) = manager.attach(&id, 0).unwrap() else {
        panic!("a settled session loaded");
    };
    assert_eq!(dormant.replay.concat(), journal);
    assert_eq!(dormant.next, lines(&journal).len() as u64);
    assert!(!lock(&manager.sessions).contains_key(&id));
    // from a cursor, and past the end.
    let Attached::Dormant(tail) = manager.attach(&id, 2).unwrap() else {
        panic!("a settled session loaded");
    };
    assert_eq!(tail.replay.concat(), lines(&journal)[2..].concat());
    let error = manager.attach(&id, dormant.next + 1).err().unwrap();
    assert_eq!(error.code, ErrorCode::Cursor);
    // a load signals the viewer, which then subscribes from its cursor.
    let session = manager.get(&id).unwrap();
    dormant
        .changed
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    session.set_meta("client", title(1)).unwrap();
    let Attached::Live(live) = manager.attach(&id, dormant.next).unwrap() else {
        panic!("a loaded session attached dormant");
    };
    assert_eq!(lines(&live.replay.concat()).len(), 1);
    assert_eq!(live.next, dormant.next + 1);
    // the viewer does not keep it loaded; the unload ends its queue.
    drop(session);
    wait(|| manager.unload_idle(Duration::ZERO).len() == 1);
    assert!(live.receiver.recv().is_err());
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn an_unsettled_session_loads_and_recovers_on_attach() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    {
        let mut owner = lock(&session.inner);
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":"unfinished"}),
                AppendClass::Normal,
            )
            .unwrap();
    }
    // the journal as a server that stopped mid-turn left it.
    let crashed = root.join("crashed");
    fs::create_dir(&crashed).unwrap();
    fs::copy(manager.path(&id), crashed.join(format!("{id}.jsonl"))).unwrap();
    let restarted = Manager::open(private_config(crashed.clone())).unwrap();
    *lock(&restarted.dormancy.hook) = Some(Arc::new(|_, step| {
        assert_ne!(
            step, "attach reclaim check",
            "extra fold of an open journal"
        );
    }));
    let Attached::Live(live) = restarted.attach(&id, 0).unwrap() else {
        panic!("an unsettled session attached dormant");
    };
    let replayed: Vec<Value> = lines(&live.replay.concat())
        .iter()
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect();
    assert_eq!(replayed.last().unwrap()["type"], "turn.end");
    drop(live);
    restarted.shutdown().unwrap();
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// A first attach, after a restart, to a journal that got `records` and then
/// the bytes `torn`: whether it loaded, the types replayed after the header,
/// and how many times the catalog folded the journal.
fn first_attach(records: &[(&str, &str, Value)], torn: &[u8]) -> (bool, Vec<String>, u64) {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let id = text(&session.info(), "id").to_owned();
    {
        let mut owner = lock(&session.inner);
        for (kind, key, payload) in records {
            session
                .append(&mut owner, kind, key, payload.clone(), AppendClass::Normal)
                .unwrap();
        }
    }
    let stopped = root.join("stopped");
    fs::create_dir(&stopped).unwrap();
    let mut journal = fs::read(manager.path(&id)).unwrap();
    let whole = lines(&journal).len() as u64;
    journal.extend(torn);
    fs::write(stopped.join(format!("{id}.jsonl")), journal).unwrap();
    let restarted = Manager::open(private_config(stopped)).unwrap();
    let before = restarted.catalog.stats().folds;
    let attached = restarted.attach(&id, 0).unwrap();
    let folds = restarted.catalog.stats().folds - before;
    let (live, replay, next) = match &attached {
        Attached::Live(live) => (true, live.replay.concat(), live.next),
        Attached::Dormant(dormant) => (false, dormant.replay.concat(), dormant.next),
    };
    let replayed: Vec<Value> = lines(&replay)
        .iter()
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect();
    let seqs: Vec<_> = replayed
        .iter()
        .filter_map(|event| event["seq"].as_u64())
        .collect();
    assert_eq!(seqs, (1..=seqs.len() as u64).collect::<Vec<_>>());
    assert!(seqs.len() as u64 >= whole, "a whole record was lost");
    assert_eq!(next, seqs.len() as u64);
    drop(attached);
    restarted.shutdown().unwrap();
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
    let kinds = replayed[1..]
        .iter()
        .map(|event| text(event, "type").to_owned());
    (live, kinds.collect(), folds)
}

#[test]
fn a_first_attach_folds_only_a_journal_that_does_not_end_in_a_message() {
    let start = ("turn.start", "turn_start", json!({"id":"unfinished"}));
    let message = ("message", "message", json!({"role":"user","text":"hello"}));
    let end = (
        "turn.end",
        "turn_end",
        json!({"id":"unfinished","status":"completed"}),
    );
    let open = [start.clone(), message.clone()];
    let recovered = ["turn.start", "message", "turn.end"].map(String::from);
    assert_eq!(first_attach(&open, b""), (true, recovered.to_vec(), 0));
    // the torn record was never acknowledged; the load drops it.
    assert_eq!(
        first_attach(&open, b"{\"message\":{\"role\""),
        (true, recovered.to_vec(), 1)
    );
    let (live, kinds, folds) = first_attach(std::slice::from_ref(&start), b"");
    assert_eq!(
        (live, kinds.last().unwrap().as_str(), folds),
        (true, "turn.end", 1)
    );
    assert_eq!(
        first_attach(&[start, message, end], b""),
        (false, recovered.to_vec(), 1)
    );
    assert_eq!(first_attach(&[], b""), (false, Vec::new(), 1));
}

/// Sets its flag when dropped, as a panic unwinds too.
struct Stop<'a>(&'a AtomicBool);
impl Drop for Stop<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

#[test]
fn viewers_follow_loads_appends_and_unloads_without_gaps() {
    let (root, manager, id) = unloaded();
    let stop = AtomicBool::new(false);
    let progress: Vec<Arc<std::sync::atomic::AtomicU64>> = (0..2).map(|_| Arc::default()).collect();
    let (followers, appended) = thread::scope(|scope| {
        let followers: Vec<_> = progress
            .iter()
            .map(|progress| {
                let progress = progress.clone();
                scope.spawn(|| follow(&manager, &id, &stop, progress))
            })
            .collect();
        // a failed check stops the viewers too, rather than hanging.
        let stopping = Stop(&stop);
        let mut appended = 0;
        for n in 0..200 {
            let session = manager.get(&id).unwrap();
            session.set_meta("client", title(n)).unwrap();
            appended += 1;
            // each viewer gets the record while it follows, not only when
            // it attaches at the end.
            let last = session.info()["last_seq"].as_u64().unwrap();
            wait(|| {
                progress
                    .iter()
                    .all(|progress| progress.load(Ordering::Acquire) >= last)
            });
            drop(session);
            if n % 3 == 0 {
                manager.unload_idle(Duration::ZERO);
            }
            if n % 7 == 0 {
                thread::yield_now();
            }
        }
        manager.unload_idle(Duration::ZERO);
        drop(stopping);
        let followers: Vec<_> = followers.into_iter().map(|f| f.join().unwrap()).collect();
        (followers, appended)
    });
    let journal = lines(&fs::read(manager.path(&id)).unwrap());
    assert!(appended == 200 && journal.len() > 200);
    for followed in followers {
        assert_eq!(followed.records, journal);
        // both kinds of attach ran.
        assert!(followed.dormant > 0, "{} attaches", followed.attaches);
        assert!(followed.attaches > followed.dormant);
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn viewers_follow_grouped_turns_across_unloads_without_gaps() {
    // each turn opens with a group and records a read group of two results.
    let turns = 40;
    let replies = (0..turns)
        .flat_map(|turn| {
            let call = |n: usize| ToolCall {
                id: format!("call_{turn}_{n}"),
                name: "read_file".into(),
                arguments: json!({"path": format!("{n}.txt")}),
            };
            [
                Message {
                    role: "assistant".into(),
                    tool_calls: vec![call(0), call(1)],
                    ..Message::default()
                },
                Message {
                    role: "assistant".into(),
                    text: "read".into(),
                    ..Message::default()
                },
            ]
        })
        .collect();
    let (root, manager, session) = fixture(&Script::new(replies));
    for n in 0..2 {
        fs::write(root.join(format!("{n}.txt")), "text\n").unwrap();
    }
    let id = text(&session.info(), "id").to_owned();
    drop(session);
    let stop = AtomicBool::new(false);
    let progress: Vec<Arc<std::sync::atomic::AtomicU64>> = (0..2).map(|_| Arc::default()).collect();
    let followers = thread::scope(|scope| {
        let followers: Vec<_> = progress
            .iter()
            .map(|progress| {
                let progress = progress.clone();
                scope.spawn(|| follow(&manager, &id, &stop, progress))
            })
            .collect();
        let stopping = Stop(&stop);
        for turn in 1..=turns {
            let session = manager.get(&id).unwrap();
            session
                .submit("client", input(&format!("turn {turn}")))
                .unwrap();
            wait(|| {
                text(&session.info(), "status") == "idle"
                    && session
                        .events()
                        .iter()
                        .filter(|e| text(e, "type") == "turn.end")
                        .count()
                        == turn
            });
            let last = session.info()["last_seq"].as_u64().unwrap();
            wait(|| {
                progress
                    .iter()
                    .all(|progress| progress.load(Ordering::Acquire) >= last)
            });
            drop(session);
            if turn % 2 == 0 {
                // the worker may still hold the session briefly.
                wait(|| manager.unload_idle(Duration::ZERO).len() == 1);
            }
        }
        drop(stopping);
        followers
            .into_iter()
            .map(|f| f.join().unwrap())
            .collect::<Vec<_>>()
    });
    let journal = lines(&fs::read(manager.path(&id)).unwrap());
    let results = journal
        .iter()
        .filter(|line| serde_json::from_slice::<Value>(line).unwrap()["message"]["role"] == "tool")
        .count();
    assert_eq!(results, 2 * turns);
    for followed in followers {
        assert_eq!(followed.records, journal);
        assert!(followed.dormant > 0, "{} attaches", followed.attaches);
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn deleting_a_session_wakes_its_waiting_viewers() {
    let (root, manager, id) = unloaded();
    manager.get(&id).unwrap().close("client").unwrap();
    manager.shutdown().unwrap();
    // after a restart the closed session is not loaded.
    let manager = Manager::open(private_config(root.join("sessions"))).unwrap();
    let Attached::Dormant(dormant) = manager.attach(&id, 0).unwrap() else {
        panic!("a settled session loaded");
    };
    manager.delete(&id).unwrap();
    dormant
        .changed
        .recv_timeout(Duration::from_secs(5))
        .unwrap();
    let error = manager.attach(&id, dormant.next).err().unwrap();
    assert_eq!(error.code, ErrorCode::NotFound);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

fn dormant(manager: &Manager, id: &str, after: u64) -> Dormant {
    match manager.attach(id, after).unwrap() {
        Attached::Dormant(dormant) => dormant,
        Attached::Live(_) => panic!("a settled unloaded session attached live"),
    }
}

/// Load `id`, append a title change, and drop the session.
fn touch(manager: &Manager, id: &str, n: usize) {
    manager
        .get(id)
        .unwrap()
        .set_meta("client", title(n))
        .unwrap();
}

#[test]
fn reads_stop_at_the_first_line_that_is_not_the_next_record() {
    let root = std::env::temp_dir().join(format!("ev-read-after-{}", new_id()));
    fs::create_dir(&root).unwrap();
    let path = root.join("log");
    let record = |seq: u64| format!("{}\n", json!({"seq":seq,"type":"meta"}));
    let cases: [(String, u64, std::result::Result<u64, ErrorCode>); 8] = [
        (String::new(), 0, Ok(0)),
        (String::new(), 1, Err(ErrorCode::Cursor)),
        // a torn tail, and a damaged last line that has its newline.
        (format!("{}{}{{\"seq\":3", record(1), record(2)), 0, Ok(2)),
        (
            format!("{}{}{{\"seq\":3,]\n", record(1), record(2)),
            1,
            Ok(2),
        ),
        // a gap in the middle: the records after it wait.
        (format!("{}{}{}", record(1), record(3), record(4)), 0, Ok(1)),
        (format!("{}{}", record(1), record(1)), 0, Ok(1)),
        (format!("{}{}", record(1), record(2)), 2, Ok(2)),
        (
            format!("{}{}", record(1), record(2)),
            3,
            Err(ErrorCode::Cursor),
        ),
    ];
    for (n, (journal, after, expected)) in cases.into_iter().enumerate() {
        fs::write(&path, &journal).unwrap();
        match (Journal::read_after(&path, after), expected) {
            (Ok((lines, next)), Ok(want)) => {
                assert_eq!(next, want, "case {n}");
                let skipped: usize = lines_before(&journal, after);
                let kept: usize = journal
                    .split_inclusive('\n')
                    .skip(usize::try_from(after).unwrap())
                    .take(usize::try_from(want - after).unwrap())
                    .map(str::len)
                    .sum();
                assert_eq!(
                    lines,
                    journal.as_bytes()[skipped..skipped + kept],
                    "case {n}"
                );
            }
            (Err(error), Err(code)) => assert_eq!(error.code, code, "case {n}"),
            (got, want) => panic!("case {n}: {:?} for {want:?}", got.map(|(_, n)| n)),
        }
    }
    fs::remove_dir_all(root).unwrap();
}
fn lines_before(journal: &str, after: u64) -> usize {
    journal
        .split_inclusive('\n')
        .take(usize::try_from(after).unwrap())
        .map(str::len)
        .sum()
}

#[test]
fn a_load_in_either_attach_window_reaches_the_viewer_once() {
    for step in ["described", "read"] {
        let (root, manager, id) = unloaded();
        let fired = Arc::new(AtomicBool::new(false));
        let writer = Arc::new(Mutex::new(None));
        {
            // a weak link: the hook lives in the manager it loads from.
            let link = Arc::downgrade(&manager.0);
            let (id, fired, writer) = (id.clone(), fired.clone(), writer.clone());
            *lock(&manager.dormancy.hook) = Some(Arc::new(move |_, at| {
                if at == step && !fired.swap(true, Ordering::AcqRel) {
                    // the load waits for the attach's reservation.
                    let (manager, id) = (Manager(link.upgrade().unwrap()), id.clone());
                    *lock(&writer) = Some(thread::spawn(move || touch(&manager, &id, 1)));
                }
            }));
        }
        let before = lines(&fs::read(manager.path(&id)).unwrap()).len() as u64;
        let first = dormant(&manager, &id, 0);
        // the attach read the journal before the load could append.
        assert_eq!(first.next, before, "{step}");
        first.changed.recv_timeout(Duration::from_secs(5)).unwrap();
        lock(&writer).take().unwrap().join().unwrap();
        *lock(&manager.dormancy.hook) = None;
        let Attached::Live(live) = manager.attach(&id, first.next).unwrap() else {
            panic!("the loaded session attached dormant");
        };
        let mut followed = Followed::default();
        followed.replay(&first.replay.concat(), first.next);
        followed.replay(&live.replay.concat(), live.next);
        assert_eq!(
            followed.records,
            lines(&fs::read(manager.path(&id)).unwrap()),
            "{step}"
        );
        drop(live);
        manager.shutdown().unwrap();
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn a_dormant_read_syncs_what_no_sync_made_durable_first() {
    let (root, manager, id) = unloaded();
    // the unload left the journal synced: nothing to sync.
    let first = dormant(&manager, &id, 0);
    assert_eq!(manager.dormancy.syncs.load(Ordering::Relaxed), 0);
    drop(first);
    // a record a writer completed without syncing, as a crash leaves it.
    let journal = lines(&fs::read(manager.path(&id)).unwrap());
    let next = journal.len() as u64 + 1;
    let tail = format!(
        "{}\n",
        json!({"seq":next,"time":now(),"type":"meta","meta":{"title":"unsynced"}})
    );
    fs::OpenOptions::new()
        .append(true)
        .open(manager.path(&id))
        .unwrap()
        .write_all(tail.as_bytes())
        .unwrap();
    let second = dormant(&manager, &id, journal.len() as u64);
    assert_eq!(manager.dormancy.syncs.load(Ordering::Relaxed), 1);
    assert_eq!(second.replay.concat(), tail.as_bytes());
    // synced once, it reads without syncing again.
    drop(second);
    dormant(&manager, &id, next);
    assert_eq!(manager.dormancy.syncs.load(Ordering::Relaxed), 1);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn mail_to_an_unloaded_session_reaches_its_viewers() {
    let (root, manager, id) = unloaded();
    let first = dormant(&manager, &id, 0);
    let from = new_id();
    let mail = ev_protocol::peer::Mail {
        id: ev_protocol::peer::mail_id(&from, "k", &id),
        key: "k".into(),
        from: ev_protocol::peer::PeerAddress {
            machine: String::new(),
            session: from,
        },
        to: ev_protocol::peer::PeerAddress {
            machine: String::new(),
            session: id.clone(),
        },
        text: "while you were away".into(),
        evidence: Vec::new(),
    };
    manager.receive_mail(&mail).unwrap();
    first.changed.recv_timeout(Duration::from_secs(5)).unwrap();
    let second = dormant(&manager, &id, first.next);
    let records = lines(&second.replay.concat());
    assert_eq!(records.len(), 1);
    assert_eq!(
        serde_json::from_slice::<Value>(&records[0]).unwrap()["type"],
        "mail"
    );
    assert!(!lock(&manager.sessions).contains_key(&id));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_listing_that_takes_the_last_rows_follows_watchers_and_refolds() {
    let (root, manager, id) = unloaded();
    let row = |manager: &Manager| {
        let listed = manager.list_shared().unwrap();
        let row = listed.iter().find(|row| text(row, "id") == id).unwrap();
        Arc::clone(row)
    };
    // the first listing describes every session; those after it take
    // its rows where nothing is noted about them.
    row(&manager);
    assert_eq!(row(&manager)["watchers"], 0);
    let viewer = dormant(&manager, &id, 0);
    assert_eq!(row(&manager)["watchers"], 1);
    drop(viewer);
    assert_eq!(row(&manager)["watchers"], 0);
    // a record another process appended, found by a read of that session
    // alone, shows in the next listing.
    let next = manager.raw_events(&id).unwrap().len() + 1;
    let record = json!({"seq":next,"time":now(),"type":"meta","meta":{"title":"appended"}});
    fs::OpenOptions::new()
        .append(true)
        .open(manager.path(&id))
        .unwrap()
        .write_all(&crate::journal::encode(&record).unwrap())
        .unwrap();
    let title = |summary: &Value| summary["meta"]["title"]["text"].clone();
    assert_eq!(title(&manager.describe(&id).unwrap()), "appended");
    assert_eq!(title(&row(&manager)), "appended");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_dormant_read_decodes_only_records_no_read_has_seen() {
    let (root, manager, id) = unloaded();
    let decoded = || crate::journal::DECODED.with(std::cell::Cell::get);
    let records = manager.raw_events(&id).unwrap().len();
    // the unload marked where every record ends.
    let before = decoded();
    let viewer = dormant(&manager, &id, 0);
    assert_eq!(lines(&viewer.replay.concat()).len(), records);
    assert_eq!(decoded() - before, 0);
    drop(viewer);
    // a record another process appended is checked once, then known.
    let record = json!({"seq":records + 1,"time":now(),"type":"meta","meta":{"title":"appended"}});
    fs::OpenOptions::new()
        .append(true)
        .open(manager.path(&id))
        .unwrap()
        .write_all(&crate::journal::encode(&record).unwrap())
        .unwrap();
    let before = decoded();
    let viewer = dormant(&manager, &id, 0);
    assert_eq!(lines(&viewer.replay.concat()).len(), records + 1);
    assert_eq!(decoded() - before, 1);
    drop(viewer);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_journal_grown_after_its_length_was_checked_is_read_to_that_length() {
    let (root, manager, id) = unloaded();
    let path = manager.path(&id);
    let journal = fs::read(&path).unwrap();
    // another process leaves a hole far past the bound of a log.
    let grown = path.clone();
    *lock(&manager.dormancy.hook) = Some(Arc::new(move |_, at| {
        if at == "opened" {
            let file = fs::OpenOptions::new().write(true).open(&grown).unwrap();
            file.set_len(1 << 40).unwrap();
        }
    }));
    let read = manager.dormancy.read.load(Ordering::Relaxed);
    let first = dormant(&manager, &id, 0);
    *lock(&manager.dormancy.hook) = None;
    assert_eq!(first.replay.concat(), journal);
    let read = manager.dormancy.read.load(Ordering::Relaxed) - read;
    assert_eq!(read, journal.len() as u64);
    // the next open checks the new length, and refuses it.
    assert!(manager.attach(&id, 0).is_err());
    fs::OpenOptions::new()
        .write(true)
        .open(&path)
        .unwrap()
        .set_len(journal.len() as u64)
        .unwrap();
    drop(first);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_dormant_read_stops_at_the_length_it_synced() {
    let (root, manager, id) = unloaded();
    let records = manager.raw_events(&id).unwrap().len();
    let record = json!({"seq":records + 1,"time":now(),"type":"meta","meta":{"title":"appended"}});
    let line = crate::journal::encode(&record).unwrap();
    // another process appends a whole line after the read synced.
    let (path, appended) = (manager.path(&id), Arc::new(AtomicBool::new(false)));
    let flag = Arc::clone(&appended);
    *lock(&manager.dormancy.hook) = Some(Arc::new(move |_, at| {
        if at == "synced" && !flag.swap(true, Ordering::AcqRel) {
            fs::OpenOptions::new()
                .append(true)
                .open(&path)
                .unwrap()
                .write_all(&line)
                .unwrap();
        }
    }));
    let first = dormant(&manager, &id, 0);
    *lock(&manager.dormancy.hook) = None;
    assert!(appended.load(Ordering::Acquire));
    assert_eq!(lines(&first.replay.concat()).len(), records);
    assert_eq!(first.next, records as u64);
    // the next read syncs it, then returns it once.
    let syncs = manager.dormancy.syncs.load(Ordering::Relaxed);
    let next = dormant(&manager, &id, first.next);
    assert_eq!(manager.dormancy.syncs.load(Ordering::Relaxed), syncs + 1);
    assert_eq!(lines(&next.replay.concat()).len(), 1);
    assert_eq!(next.next, records as u64 + 1);
    let all = dormant(&manager, &id, 0);
    assert_eq!(lines(&all.replay.concat()).len(), records + 1);
    drop((first, next, all));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn many_viewers_attach_again_from_the_end_without_reading_the_journal() {
    let (root, manager, id) = unloaded();
    let viewers: Vec<_> = (0..8).map(|_| dormant(&manager, &id, 0)).collect();
    assert_eq!(manager.describe(&id).unwrap()["watchers"], 8);
    let read = manager.dormancy.read.load(Ordering::Relaxed);
    touch(&manager, &id, 1);
    wait(|| manager.unload_idle(Duration::ZERO).len() == 1);
    let size = fs::metadata(manager.path(&id)).unwrap().len();
    let again: Vec<_> = viewers
        .iter()
        .map(|viewer| {
            viewer.changed.recv_timeout(Duration::from_secs(5)).unwrap();
            dormant(&manager, &id, viewer.next)
        })
        .collect();
    // the unload's summary serves each, and each reads only the new record.
    for viewer in &again {
        assert_eq!(lines(&viewer.replay.concat()).len(), 1);
    }
    let reread = manager.dormancy.read.load(Ordering::Relaxed) - read;
    assert!(reread < size, "8 viewers read {reread} bytes of {size}");
    drop(viewers);
    assert_eq!(manager.describe(&id).unwrap()["watchers"], 8);
    let generation = manager.listing_generation();
    drop(again);
    assert_eq!(manager.describe(&id).unwrap()["watchers"], 0);
    assert_ne!(manager.listing_generation(), generation);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn the_controller_survives_an_unload_with_a_viewer_attached() {
    let (root, manager, id) = unloaded();
    let session = manager.get(&id).unwrap();
    session.claim("controller").unwrap();
    let Attached::Live(live) = manager.attach(&id, 0).unwrap() else {
        panic!("a loaded session attached dormant");
    };
    drop(session);
    wait(|| manager.unload_idle(Duration::ZERO).len() == 1);
    assert!(live.receiver.recv().is_err());
    let viewer = dormant(&manager, &id, live.next);
    assert_eq!(viewer.live["live"]["controller"], "controller");
    let session = manager.get(&id).unwrap();
    assert_eq!(session.info()["controller"], "controller");
    // a passive subscriber's coming and going is not activity.
    let before = lock(&session.subscribers).active;
    let passive = session.subscribe_passive(0).unwrap();
    drop(passive);
    assert_eq!(lock(&session.subscribers).active, before);
    drop(session);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn only_the_controller_gives_control_back() {
    let (root, manager, id) = unloaded();
    let session = manager.get(&id).unwrap();
    session.claim("terminal").unwrap();
    let viewer = session.subscribe(0).unwrap();
    let any = SessionGuard::default();
    let other = SessionGuard {
        expected_incarnation: Some("another life".into()),
    };
    session.release("desk", &any).unwrap();
    assert_eq!(session.info()["controller"], "terminal");
    assert!(session.release("terminal", &other).is_err());
    assert_eq!(session.info()["controller"], "terminal");

    session.release("terminal", &any).unwrap();
    assert_eq!(session.info()["controller"], "");
    let told = std::iter::from_fn(|| viewer.receiver.try_recv().ok())
        .filter(|frame| frame.event["type"] == "control")
        .map(|frame| frame.event["control"]["client"].clone())
        .collect::<Vec<_>>();
    assert_eq!(told, [""], "one frame, for the release that counted");
    drop((viewer, session));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn dormant_attach_keeps_its_controller_when_the_session_loads() {
    let (root, manager, id) = unloaded();
    manager.get(&id).unwrap().claim("controller").unwrap();
    wait(|| manager.unload_idle(Duration::ZERO).len() == 1);

    let link = Arc::downgrade(&manager.0);
    *lock(&manager.dormancy.hook) = Some(Arc::new(move |id, at| {
        if at == "released" {
            let manager = Manager(link.upgrade().unwrap());
            let session = manager.get(id).unwrap();
            assert_eq!(session.info()["controller"], "controller");
        }
    }));
    let viewer = dormant(&manager, &id, 0);
    *lock(&manager.dormancy.hook) = None;
    viewer.changed.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(viewer.live["live"]["controller"], "controller");
    drop(viewer);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn viewers_far_behind_read_from_a_sparse_mark_what_a_full_read_returns() {
    let (root, manager, id) = unloaded();
    {
        let session = manager.get(&id).unwrap();
        for n in 0..120 {
            session.set_meta("client", title(n)).unwrap();
        }
    }
    wait(|| manager.unload_idle(Duration::ZERO).len() == 1);
    let path = manager.path(&id);
    let size = fs::metadata(&path).unwrap().len();
    let (_, count) = Journal::read_after(&path, 0).unwrap();
    // marks from the unload, then those a first read after a restart
    // finds as it reads from the start.
    let restarted = Manager::open(private_config(root.join("sessions"))).unwrap();
    for (manager, first) in [(&manager, count / 2), (&restarted, 0)] {
        drop(dormant(manager, &id, first));
        for after in [
            0,
            1,
            15,
            16,
            17,
            40,
            count - 65,
            count - 64,
            count - 1,
            count,
        ] {
            let read = manager.dormancy.read.load(Ordering::Relaxed);
            let viewer = dormant(manager, &id, after);
            let (replay, next) = Journal::read_after(&path, after).unwrap();
            assert_eq!(viewer.next, next, "after {after}");
            assert_eq!(viewer.replay.concat(), replay, "after {after}");
            // from the mark at 32 records, not the start.
            if after == 40 {
                let behind = lines_before(&fs::read_to_string(&path).unwrap(), 32) as u64;
                let read = manager.dormancy.read.load(Ordering::Relaxed) - read;
                assert_eq!(read, size - behind, "after {after}");
            }
        }
    }
    restarted.shutdown().unwrap();
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
