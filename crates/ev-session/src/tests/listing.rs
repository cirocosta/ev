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
        lock(&session.subscribers).senders.len(),
        &owner.activity,
    );
    drop(owner);
    info["shells"] = json!(shells);
    info
}

/// `change` moves the generation, and `info` then shows what it did, as
/// does a listing that shares what the one before it listed.
fn moves(manager: &Manager, session: &Session, change: impl FnOnce()) {
    session.info();
    manager.list_shared().unwrap();
    let before = manager.listing_generation();
    change();
    assert_ne!(manager.listing_generation(), before);
    assert_eq!(session.info(), fresh(session));
    shares_what_it_would_build(manager);
}

/// A listing that shares what the one before it listed shows what one
/// built afresh does.
fn shares_what_it_would_build(manager: &Manager) {
    let shared: Vec<Value> = manager
        .list_shared()
        .unwrap()
        .into_iter()
        .map(Arc::unwrap_or_clone)
        .collect();
    assert_eq!(shared, manager.list_fresh().unwrap());
}

#[test]
fn loaded_row_and_reuse_key_share_one_shell_count() {
    // Model a shell finishing or starting between each observation.
    #[derive(Default)]
    struct ChangingRunner(std::sync::atomic::AtomicUsize);
    impl ev_tools::worker::Runner for ChangingRunner {
        fn run(
            &self,
            _: &ToolCall,
            _: &AtomicBool,
            _: ev_tools::Returns,
        ) -> ev_tools::Result<(ev_tools::ToolResult, ev_tools::codemode::Data)> {
            unreachable!("the listing does not execute tools")
        }
        fn shells(&self) -> Vec<ev_tools::shell::Info> {
            Vec::new()
        }
        fn running_shells(&self) -> usize {
            1 - self.0.fetch_add(1, Ordering::Relaxed) % 2
        }
        fn reserve_shell_id(&self, _: &str) {}
        fn close(&self) {}
    }
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let runner = Arc::new(ChangingRunner::default());
    let tools = ev_tools::ToolSet::new(root.clone(), BTreeMap::new()).with_runner(runner.clone());
    assert!(session.tools.set(Arc::new(tools)).is_ok());
    let id = session.id();
    let mut shared = Shared::default();
    for (index, expected) in [1, 0, 1].into_iter().enumerate() {
        let (row, _) = manager
            .describe_kept_as(&id, true, Some(&mut shared))
            .unwrap()
            .unwrap();
        assert_eq!(row["shells"], expected);
        assert!(
            matches!(&shared.summaries[&id].1, Source::Loaded { shells, .. } if *shells == expected)
        );
        assert_eq!(runner.0.load(Ordering::Relaxed), index + 1);
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn summaries_name_the_default_provider_for_legacy_sessions() {
    for (provider, expected) in [
        (None, "codex"),
        (Some(""), "codex"),
        (Some("custom"), "custom"),
    ] {
        let mut state = AuthoritativeState::default();
        state.session = json!({"id":"a", "cwd":"/work", "settings":{"model":"m", "effort":"low"}});
        if let Some(provider) = provider {
            state.session["settings"]["provider"] = json!(provider);
        }
        let summary = summarize_durable(&state);
        assert_eq!(summary["provider"], expected);
    }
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
    assert_eq!(session.info()["provider"], "test");
    assert_eq!(session.info()["model"], "test-model");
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
        subscription = Some(session.subscribe(0).unwrap());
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
    shares_what_it_would_build(&manager);
    let running = manager.listing_generation();
    wait(|| fresh(&session)["shells"] == 0);
    assert_ne!(manager.listing_generation(), running);
    assert_eq!(session.info()["shells"], 0);
    assert_eq!(session.info(), fresh(&session));
    shares_what_it_would_build(&manager);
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
    shares_what_it_would_build(&manager);
    // listing an unloaded session leaves the generation alone.
    manager.list().unwrap();
    assert_eq!(manager.listing_generation(), unloaded);
    let session = manager.get(&id).unwrap();
    assert_ne!(manager.listing_generation(), unloaded);
    shares_what_it_would_build(&manager);
    session.claim("viewer").unwrap();
    shares_what_it_would_build(&manager);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn heads_order_as_their_times_do() {
    let long = "2026-11-10T07:22:34.123456789+02:00";
    let times = [
        "",
        "a",
        "a\0",
        "ab",
        "2026-11-10T07:22:34.123456789Z",
        "2026-11-10T07:22:34.123456790Z",
        "2026-11-10T07:22:34Z",
        // as long as a head holds, then one byte more, then alike past it.
        &long[..32],
        &long[..33],
        long,
        "2026-11-10T07:22:34.123456789+02:30",
    ];
    for a in times {
        for b in times {
            let (head_a, head_b) = (head(&json!({"updated": a})), head(&json!({"updated": b})));
            let by_head = head_a.cmp(&head_b).then_with(|| {
                if head_a.1 < LONGER {
                    std::cmp::Ordering::Equal
                } else {
                    a.cmp(b)
                }
            });
            assert_eq!(by_head, a.cmp(b), "{a:?} and {b:?}");
        }
    }
}

#[test]
fn a_write_leaves_the_summary_current_for_readers_without_the_lock() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let kept = |session: &Session| {
        let kept = lock(&session.summary);
        let (version, summary) = kept.as_ref().expect("a kept summary");
        (*version, summary.clone())
    };
    let title = |text: &str| MetaChange {
        title: Some(text.into()),
        ..MetaChange::default()
    };
    // nobody read a summary yet: a write keeps none.
    session.set_meta("client", title("unread")).unwrap();
    assert!(lock(&session.summary).is_none());
    // once one was read, a write leaves the one a reader would build, so
    // a listing does not wait for the session's next write to sync.
    session.info();
    session.claim("client").unwrap();
    session.set_meta("client", title("read")).unwrap();
    let (version, mut summary) = kept(&session);
    assert_eq!(version, session.state_version.load(Ordering::Acquire));
    summary["shells"] = json!(0);
    assert_eq!(summary, fresh(&session));
    assert_eq!(summary["meta"]["title"]["text"], "read");
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn journal_ids_are_kept_while_the_directory_stands() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    let directory = root.join("sessions");
    let stand = |ago: Duration| {
        let time = std::time::SystemTime::now() - ago;
        fs::File::open(&directory)
            .unwrap()
            .set_modified(time)
            .unwrap();
    };
    let aged = |manager: &Manager, by: Duration| {
        let mut kept = lock(&manager.ids);
        let kept = kept.kept.as_mut().unwrap();
        kept.read = Instant::now().checked_sub(by).unwrap();
        kept.settled
    };
    // ids read from a directory that just changed stand, unsettled, for
    // two seconds past their read.
    let first = manager.journal_ids().unwrap();
    assert_eq!(*first, *std::slice::from_ref(&id));
    assert!(Arc::ptr_eq(&first, &manager.journal_ids().unwrap()));
    assert!(!aged(&manager, RACY));
    assert!(!Arc::ptr_eq(&first, &manager.journal_ids().unwrap()));
    // ids read from one that stood a while stand for a minute.
    stand(Duration::from_secs(10));
    let kept = manager.journal_ids().unwrap();
    assert!(aged(&manager, RACY));
    assert!(Arc::ptr_eq(&kept, &manager.journal_ids().unwrap()));
    assert!(aged(&manager, RESTAMP_EVERY));
    assert!(!Arc::ptr_eq(&kept, &manager.journal_ids().unwrap()));
    // a journal another process adds moves the directory's time: the ids
    // are read again.
    let other = new_id();
    fs::copy(
        directory.join(format!("{id}.jsonl")),
        directory.join(format!("{other}.jsonl")),
    )
    .unwrap();
    let mut both = vec![id.clone(), other.clone()];
    both.sort();
    assert_eq!(*manager.journal_ids().unwrap(), both);
    // a session this manager creates or deletes is in the kept ids
    // without another read, and unsettles them.
    stand(Duration::from_secs(10));
    manager.journal_ids().unwrap();
    assert!(aged(&manager, Duration::ZERO));
    let created = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            settings_for_test(),
            None,
        )
        .unwrap();
    let created = text(&created.info(), "id").to_owned();
    let read = lock(&manager.ids).kept.as_ref().unwrap().read;
    let mut all = vec![id, other, created.clone()];
    all.sort();
    assert_eq!(*manager.journal_ids().unwrap(), all);
    manager.archive(&created, "client", false, false).unwrap();
    manager.delete(&created).unwrap();
    all.retain(|id| *id != created);
    assert_eq!(*manager.journal_ids().unwrap(), all);
    {
        let kept = lock(&manager.ids);
        let kept = kept.kept.as_ref().unwrap();
        assert_eq!(kept.read, read, "the directory was read again");
        assert!(!kept.settled);
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// A journal this manager creates, forks, deletes or removes as empty in
/// the tick of the last read of the directory leaves the directory's
/// time as the kept ids have it. Read before the change is noted, the
/// ids still show the directory as it is.
#[test]
fn journal_ids_show_a_change_made_within_their_tick() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    let directory = root.join("sessions");
    let noted = Arc::new(Mutex::new(Vec::new()));
    BEFORE_NOTE.set(Some(Box::new({
        let (manager, directory, noted) = (manager.clone(), directory.clone(), noted.clone());
        move |changed: &str| {
            // the change lands in the tick of the kept read.
            let modified = lock(&manager.ids).kept.as_ref().map(|kept| kept.modified);
            if let Some(modified) = modified {
                fs::File::open(&directory)
                    .unwrap()
                    .set_modified(modified)
                    .unwrap();
            }
            let ids = manager.journal_ids().unwrap();
            let held = directory.join(format!("{changed}.jsonl")).exists();
            assert_eq!(ids.iter().any(|id| id == changed), held, "{changed}");
            lock(&noted).push(changed.to_owned());
        }
    })));
    manager.journal_ids().unwrap();
    let created = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            settings_for_test(),
            None,
        )
        .unwrap();
    let created = text(&created.info(), "id").to_owned();
    let message = {
        let mut owner = lock(&session.inner);
        for (kind, key, payload) in [
            ("turn.start", "turn_start", json!({"id":"turn"})),
            (
                "message",
                "message",
                json!({"role":"assistant","text":"answer"}),
            ),
            ("turn.end", "turn_end", json!({"id":"turn","status":"done"})),
        ] {
            session
                .append(&mut owner, kind, key, payload, AppendClass::Normal)
                .unwrap();
        }
        owner.state.last_seq - 1
    };
    let fork = manager.fork(&id, &new_id(), message).unwrap();
    let fork = text(&fork.info(), "id").to_owned();
    manager.archive(&created, "client", false, false).unwrap();
    manager.delete(&created).unwrap();
    // an empty journal a crash left behind goes at its first load.
    let empty = new_id();
    fs::File::create(directory.join(format!("{empty}.jsonl"))).unwrap();
    manager.journal_ids().unwrap();
    assert!(
        manager
            .get(&empty)
            .is_err_and(|e| e.code == ErrorCode::NotFound)
    );
    BEFORE_NOTE.take();
    assert_eq!(*lock(&noted), [created.clone(), fork, created, empty]);
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// A listing on another thread while this manager creates a session,
/// whose journal the directory holds in the tick of the kept read, lists
/// what the directory holds; so does the next one.
#[test]
fn a_listing_during_a_create_lists_its_journal() {
    let script = Script::new(vec![]);
    let (root, manager, _session) = fixture(&script);
    let directory = root.join("sessions");
    manager.list().unwrap();
    let listed = |manager: &Manager, id: &str| {
        let list = std::thread::scope(|scope| scope.spawn(|| manager.list().unwrap()).join());
        list.unwrap().iter().any(|row| row["id"] == id)
    };
    BEFORE_NOTE.set(Some(Box::new({
        let (manager, directory) = (manager.clone(), directory.clone());
        move |changed: &str| {
            let modified = lock(&manager.ids).kept.as_ref().map(|kept| kept.modified);
            if let Some(modified) = modified {
                fs::File::open(&directory)
                    .unwrap()
                    .set_modified(modified)
                    .unwrap();
            }
            let folds = manager.describe_folded(changed).is_ok();
            assert_eq!(listed(&manager, changed), folds);
        }
    })));
    let created = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            settings_for_test(),
            None,
        )
        .unwrap();
    BEFORE_NOTE.take();
    assert!(listed(&manager, text(&created.info(), "id")));
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn unloaded_sessions_list_no_shells_rather_than_none() {
    let script = Script::new(vec![]);
    let (root, manager, session) = fixture(&script);
    let id = text(&session.info(), "id").to_owned();
    assert_eq!(manager.list().unwrap()[0]["shells"], 0);
    drop(session);
    wait(|| manager.unload_idle(Duration::ZERO).len() == 1);
    assert_eq!(manager.list().unwrap()[0]["shells"], 0);
    assert_eq!(manager.describe(&id).unwrap()["shells"], 0);
    // a manager that only folds the journal.
    let observer = Manager::open(private_config(root.join("sessions"))).unwrap();
    assert_eq!(observer.describe_folded(&id).unwrap()["shells"], 0);
    observer.shutdown().unwrap();
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_listing_shows_kept_stale_and_unkept_journals_as_folds_do() {
    let script = Script::new(vec![]);
    let (root, manager, first) = fixture(&script);
    let mut sessions = vec![first];
    for _ in 0..11 {
        let settings = Settings {
            provider: "test".into(),
            model: "test-model".into(),
            permissions: "full-access".into(),
            ..Settings::default()
        };
        let cwd = root.to_str().unwrap();
        sessions.push(
            manager
                .create(&new_id(), cwd, Vec::new(), settings, None)
                .unwrap(),
        );
    }
    let observer = Manager::open(private_config(root.join("sessions"))).unwrap();
    let (ids, cold) = observer.describe_journals().unwrap();
    assert_eq!(ids.len(), sessions.len());
    // stale: the journal changed since its summary was kept.
    for session in [&sessions[2], &sessions[7]] {
        let mut owner = lock(&session.inner);
        let turn = json!({"id":"later"});
        session
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                turn,
                AppendClass::Normal,
            )
            .unwrap();
    }
    // unkept: nothing is kept for the journal, so only a fold describes it.
    let unkept = text(&sessions[5].info(), "id").to_owned();
    observer.summaries().map.remove(&unkept);
    // a minute on, when a listing reads every journal's metadata again.
    lock(&observer.stamped).at = None;
    let (listed_ids, mixed) = observer.describe_journals().unwrap();
    assert_eq!(listed_ids, ids);
    let folds: Vec<_> = ids
        .iter()
        .map(|id| observer.describe_folded(id).unwrap())
        .collect();
    let mixed: Vec<_> = mixed
        .into_iter()
        .map(|m| Arc::unwrap_or_clone(m.unwrap()))
        .collect();
    assert_eq!(mixed, folds);
    let cold: Vec<_> = cold
        .into_iter()
        .map(|c| Arc::unwrap_or_clone(c.unwrap()))
        .collect();
    let changed: Vec<_> = (0..ids.len()).filter(|&n| cold[n] != mixed[n]).collect();
    let later: Vec<_> = (0..ids.len())
        .filter(|&n| mixed[n]["turn"] == "later")
        .collect();
    assert_eq!(changed, later);
    assert_eq!(later.len(), 2);
    observer.shutdown().unwrap();
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn listings_share_the_summaries_that_did_not_change() {
    let script = Script::new(vec![]);
    let (root, manager, first) = fixture(&script);
    let settings = Settings {
        provider: "test".into(),
        model: "test-model".into(),
        permissions: "full-access".into(),
        ..Settings::default()
    };
    let second = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            Vec::new(),
            settings,
            None,
        )
        .unwrap();
    let by_id = |list: Vec<Arc<Value>>| -> HashMap<String, Arc<Value>> {
        list.into_iter()
            .map(|s| (text(&s, "id").to_owned(), s))
            .collect()
    };
    let (a, b) = (
        text(&first.info(), "id").to_owned(),
        text(&second.info(), "id").to_owned(),
    );
    let before = by_id(manager.list_shared().unwrap());
    let again = by_id(manager.list_shared().unwrap());
    assert!(
        Arc::ptr_eq(&before[&a], &again[&a]),
        "an unchanged loaded session"
    );
    {
        let mut owner = lock(&first.inner);
        first
            .append(
                &mut owner,
                "turn.start",
                "turn_start",
                json!({"id":"later"}),
                AppendClass::Normal,
            )
            .unwrap();
    }
    let after = by_id(manager.list_shared().unwrap());
    assert!(!Arc::ptr_eq(&again[&a], &after[&a]), "a changed session");
    assert_eq!(after[&a]["turn"], "later");
    assert!(Arc::ptr_eq(&again[&b], &after[&b]), "the other session");
    // a session another manager keeps unloaded.
    let observer = Manager::open(private_config(root.join("sessions"))).unwrap();
    let kept = by_id(observer.list_shared().unwrap());
    assert!(Arc::ptr_eq(
        &kept[&b],
        &by_id(observer.list_shared().unwrap())[&b]
    ));
    // with no watchers, the listing shares the summary it keeps.
    assert!(Arc::ptr_eq(&kept[&b], &observer.summaries().map[&b].1));
    observer.shutdown().unwrap();
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// The id and journal of another session of `manager`, which it closes
/// so a test can damage that journal.
fn closed_second_session(manager: &Manager, root: &Path) -> (String, PathBuf) {
    let session = manager
        .create(
            &new_id(),
            root.to_str().unwrap(),
            vec![],
            settings_for_test(),
            None,
        )
        .unwrap();
    let id = text(&session.info(), "id").to_owned();
    manager.shutdown().unwrap();
    let path = root.join("sessions").join(format!("{id}.jsonl"));
    (id, path)
}

#[test]
fn a_damaged_journal_lists_as_a_row_and_stays_strict_to_load() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let directory = root.join("sessions");
    let healthy = text(&session.info(), "id").to_owned();
    let (damaged, path) = closed_second_session(&manager, &root);
    let whole = fs::read(&path).unwrap();
    let mut broken = b"not a record\n".to_vec();
    broken.extend_from_slice(&whole);
    fs::write(&path, &broken).unwrap();

    let reopened = Manager::open(private_config(directory.clone())).unwrap();
    let listed = reopened.list().unwrap();
    assert_eq!(listed.len(), 2);
    let row = listed.iter().find(|info| info["id"] == damaged.as_str());
    let row = row.unwrap();
    assert!(text(row, "damaged").contains("line 1"));
    // clients decode rows; this one must take a place in their lists.
    let info: ev_client::SessionInfo = serde_json::from_value(row.clone()).unwrap();
    assert_eq!(info.status, "closed");
    assert!(info.damaged.contains("line 1"));
    assert!(listed.iter().any(|info| info["id"] == healthy.as_str()));

    // a listing is no way into the session: both stay strict.
    assert_eq!(
        reopened.get(&damaged).err().unwrap().code,
        ErrorCode::Invalid
    );
    assert_eq!(
        reopened.describe(&damaged).unwrap_err().code,
        ErrorCode::Invalid
    );
    let peers = reopened.peer_list(0, 10).unwrap();
    assert_eq!(peers.sessions.len(), 1);

    fs::write(&path, &whole).unwrap();
    lock(&reopened.stamped).at = None;
    assert!(
        reopened
            .list()
            .unwrap()
            .iter()
            .all(|info| info.get("damaged").is_none())
    );
    reopened.shutdown().unwrap();

    // the row is never saved: another build may read the journal.
    fs::write(&path, &broken).unwrap();
    fs::remove_file(directory.join(".summaries.json")).unwrap();
    let again = Manager::open(private_config(directory.clone())).unwrap();
    again.list().unwrap();
    again.shutdown().unwrap();
    let saved = fs::read_to_string(directory.join(".summaries.json")).unwrap();
    assert!(saved.contains(&healthy));
    assert!(!saved.contains(&damaged));
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_damaged_journal_blocks_no_delete_or_archive_of_another_session() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let directory = root.join("sessions");
    let healthy = text(&session.info(), "id").to_owned();
    let (damaged, path) = closed_second_session(&manager, &root);
    fs::write(&path, "not a record\n").unwrap();

    let reopened = Manager::open(private_config(directory)).unwrap();
    // the check that removing a workspace goes through.
    reopened
        .check_dependents(&healthy, &json!({}), true)
        .unwrap();
    reopened.archive(&healthy, "client", true, false).unwrap();
    reopened.delete(&healthy).unwrap();
    assert_eq!(
        reopened.get(&healthy).err().unwrap().code,
        ErrorCode::NotFound
    );

    // the damaged journal is evidence: nothing here removes it.
    assert_eq!(
        reopened.delete(&damaged).unwrap_err().code,
        ErrorCode::Invalid
    );
    assert!(path.exists());
    reopened.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_damaged_journal_still_holds_the_workspace_it_works_in() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let directory = root.join("sessions");
    let owner = text(&session.info(), "id").to_owned();
    let (damaged, path) = closed_second_session(&manager, &root);
    let whole = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("{whole}not a record\n")).unwrap();

    let reopened = Manager::open(private_config(directory)).unwrap();
    let volume = |path: &Path| json!({"volume":{"handle":"v"},"cwd":path});
    let workspace = |path: &Path| json!({"workspace":{"path":path}});
    let other = root.join("other");
    let refused = reopened
        .check_dependents(&owner, &volume(&root), false)
        .unwrap_err();
    assert!(refused.message.contains(&damaged), "{refused:?}");
    // its records before the damage say it works elsewhere.
    reopened
        .check_dependents(&owner, &volume(&other), false)
        .unwrap();
    // with nothing readable, it could work anywhere.
    fs::write(&path, "not a record\n").unwrap();
    for (description, archive) in [(volume(&other), false), (workspace(&other), true)] {
        let refused = reopened
            .check_dependents(&owner, &description, archive)
            .unwrap_err();
        assert!(refused.message.contains(&damaged), "{refused:?}");
    }
    // deleting a session leaves a workspace in place, so nothing is at risk.
    reopened
        .check_dependents(&owner, &workspace(&other), false)
        .unwrap();
    reopened.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

/// Runs `check` with session `other` loaded, then unloaded with no
/// summary kept for any session, then unloaded with the summary a
/// listing kept for it. A shutdown keeps summaries for the next start, so
/// the second state needs the saved file removed.
fn in_each_state(root: &Path, manager: &Manager, other: &str, check: impl Fn(&Manager)) {
    let directory = root.join("sessions");
    // which path answers for `other`: memory, the journal, or a summary
    assert!(manager.with_links(other, |_, _| ()).is_some());
    check(manager);
    manager.shutdown().unwrap();
    fs::remove_file(directory.join(".summaries.json")).unwrap();
    let reopened = Manager::open(private_config(directory)).unwrap();
    assert!(reopened.summaries().map.is_empty());
    assert!(reopened.with_links(other, |_, _| ()).is_none());
    check(&reopened);
    reopened.list().unwrap();
    assert!(reopened.loaded(other).is_none());
    assert!(reopened.summaries().map.contains_key(other));
    assert!(reopened.with_links(other, |_, _| ()).is_some());
    check(&reopened);
    reopened.shutdown().unwrap();
}

/// A session created from `description`, left open or archived (closed).
fn made(manager: &Manager, mut description: Value, closed: bool) -> String {
    let id = new_id();
    description["id"] = json!(id);
    description["settings"] = json!(settings_for_test());
    manager.create_raw(description, vec![]).unwrap();
    if closed {
        manager.archive(&id, "client", false, false).unwrap();
    }
    id
}

fn refusal(error: &SessionError, message: &str) {
    assert_eq!(error.code, ErrorCode::Invalid);
    assert_eq!(error.message, message);
}

#[test]
fn a_workspace_removal_is_held_by_sessions_in_it_in_every_state() {
    for closed in [false, true] {
        let (root, manager, session) = fixture(&Script::new(vec![]));
        let owner = text(&session.info(), "id").to_owned();
        let workspace = root.join("workspace");
        let inside = workspace.join("inside");
        fs::create_dir_all(&inside).unwrap();
        let other = made(&manager, json!({"cwd":inside}), closed);
        // an open session elsewhere never holds the removal
        let elsewhere = root.join("elsewhere");
        fs::create_dir_all(&elsewhere).unwrap();
        made(&manager, json!({"cwd":elsewhere}), false);
        let description = json!({"workspace":{"path":workspace}});

        in_each_state(&root, &manager, &other, |manager| {
            // an archive skips a closed session; a delete never does.
            let archive = manager.check_dependents(&owner, &description, true);
            if closed {
                archive.unwrap();
            } else {
                let message = format!(
                    "archive active dependent session {other} before removing its workspace"
                );
                refusal(&archive.unwrap_err(), &message);
            }
            let delete = manager.check_dependents(&owner, &description, false);
            let message = format!(
                "delete dependent session {other} before deleting its parent or workspace owner"
            );
            refusal(&delete.unwrap_err(), &message);
        });
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn deleting_a_parent_is_held_by_its_children_in_every_state() {
    for closed in [false, true] {
        let (root, manager, session) = fixture(&Script::new(vec![]));
        let owner = text(&session.info(), "id").to_owned();
        // a remote parent keeps the child from loading the owner.
        let parent = json!({"session":owner,"machine":"mac","call":"c"});
        let child = made(&manager, json!({"cwd":root,"parent":parent}), closed);
        manager.archive(&owner, "client", false, false).unwrap();

        in_each_state(&root, &manager, &child, |manager| {
            let message = format!(
                "delete dependent session {child} before deleting its parent or workspace owner"
            );
            refusal(&manager.delete(&owner).unwrap_err(), &message);
            assert!(manager.path(&owner).exists());
        });
        fs::remove_dir_all(root).unwrap();
    }
}

#[test]
fn a_replaced_journal_cannot_reuse_its_cached_links() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let owner = session.id();
    let (other, path) = closed_second_session(&manager, &root);
    let reopened = Manager::open(private_config(root.join("sessions"))).unwrap();
    reopened.list().unwrap();
    assert!(reopened.with_links(&other, |_, _| ()).is_some());

    let moved = root.join("moved");
    let mut records = reopened.capture_lifecycle(&other).unwrap();
    records[0]["session"]["cwd"] = json!(moved);
    let replacement = root.join("replacement.jsonl");
    let mut bytes = Vec::new();
    for record in &records {
        serde_json::to_writer(&mut bytes, record).unwrap();
        bytes.push(b'\n');
    }
    fs::write(&replacement, bytes).unwrap();
    fs::rename(&replacement, &path).unwrap();
    assert!(reopened.with_links(&other, |_, _| ()).is_none());
    let description = json!({"volume": {"handle": "v"}, "cwd": moved});
    let error = reopened
        .check_dependents(&owner, &description, false)
        .unwrap_err();
    refusal(
        &error,
        &format!("delete dependent session {other} before deleting its parent or workspace owner"),
    );
    assert!(path.exists());

    reopened.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}

#[test]
fn a_journal_that_cannot_be_opened_is_not_skipped_as_a_dependent() {
    let (root, manager, session) = fixture(&Script::new(vec![]));
    let owner = text(&session.info(), "id").to_owned();
    // the journal opens without following links: a dangling one reads as a
    // missing session, one to a real journal as an I/O failure. Neither is
    // skipped.
    let journal = root.join("sessions").join(format!("{owner}.jsonl"));
    for (target, code) in [
        (root.join("nowhere"), ErrorCode::NotFound),
        (journal, ErrorCode::Unavailable),
    ] {
        let link = root.join("sessions").join(format!("{}.jsonl", new_id()));
        std::os::unix::fs::symlink(target, &link).unwrap();
        for archive in [true, false] {
            let error = manager
                .check_dependents(&owner, &json!({}), archive)
                .unwrap_err();
            assert_eq!(error.code, code, "{error:?}");
        }
        fs::remove_file(link).unwrap();
    }
    manager.shutdown().unwrap();
    fs::remove_dir_all(root).unwrap();
}
