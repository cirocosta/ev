//! Viewers attach without loading settled sessions, and follow them
//! across loads and unloads without missing or repeating a record.
use super::*;

fn title(n: usize) -> MetaChange {
    MetaChange {
        title: Some(format!("title {n}")),
        ..MetaChange::default()
    }
}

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
                followed.replay(&subscription.replay, subscription.next);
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
                followed.replay(&dormant.replay, dormant.next);
                if stopping {
                    return followed;
                }
                while !stop.load(Ordering::Acquire) {
                    match dormant.loaded.recv_timeout(Duration::from_millis(5)) {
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
    assert_eq!(dormant.replay, journal);
    assert_eq!(dormant.next, lines(&journal).len() as u64);
    assert!(!lock(&manager.sessions).contains_key(&id));
    // from a cursor, and past the end.
    let Attached::Dormant(tail) = manager.attach(&id, 2).unwrap() else {
        panic!("a settled session loaded");
    };
    assert_eq!(tail.replay, lines(&journal)[2..].concat());
    let error = manager.attach(&id, dormant.next + 1).err().unwrap();
    assert_eq!(error.code, ErrorCode::Cursor);
    // a load signals the viewer, which then subscribes from its cursor.
    let session = manager.get(&id).unwrap();
    dormant.loaded.recv_timeout(Duration::from_secs(5)).unwrap();
    session.set_meta("client", title(1)).unwrap();
    let Attached::Live(live) = manager.attach(&id, dormant.next).unwrap() else {
        panic!("a loaded session attached dormant");
    };
    assert_eq!(lines(&live.replay).len(), 1);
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
    let Attached::Live(live) = restarted.attach(&id, 0).unwrap() else {
        panic!("an unsettled session attached dormant");
    };
    let replayed: Vec<Value> = lines(&live.replay)
        .iter()
        .map(|line| serde_json::from_slice(line).unwrap())
        .collect();
    assert_eq!(replayed.last().unwrap()["type"], "turn.end");
    drop(live);
    restarted.shutdown().unwrap();
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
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
    dormant.loaded.recv_timeout(Duration::from_secs(5)).unwrap();
    let error = manager.attach(&id, dormant.next).err().unwrap();
    assert_eq!(error.code, ErrorCode::NotFound);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
