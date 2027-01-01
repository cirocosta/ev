use super::*;

const ID: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SESSION: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const INCARNATION: &str = "cccccccccccccccccccccccccccccccc";
const OTHER: &str = "dddddddddddddddddddddddddddddddd";

fn empty() -> (tempfile::TempDir, Store) {
    let root = tempfile::tempdir().unwrap();
    let parent = root.path().join("schedule");
    fs::private_dir(&parent).unwrap();
    let store = Store::open(parent.join("state.json"));
    (root, store)
}

/// The creation of a schedule for the fixture's session.
fn creation(
    first_due: i64,
    interval: i64,
    revision: u64,
    instruction: &str,
    expires: i64,
) -> Creation {
    Creation {
        first_due,
        interval,
        grant: Grant {
            revision,
            instruction: instruction.into(),
            session: SESSION.into(),
            incarnation: INCARNATION.into(),
            expires,
        },
    }
}

fn grant(store: &Store, session: &str, incarnation: &str, expires: i64) {
    store
        .grant(
            &store.read().unwrap().unwrap(),
            "deliver".into(),
            session.into(),
            incarnation.into(),
            expires,
            0,
        )
        .unwrap();
}

/// A schedule due every 10 seconds from 0, with consent until 100.
fn granted() -> (tempfile::TempDir, Store) {
    let (root, store) = empty();
    store.create(0, 10, 1).unwrap();
    grant(&store, SESSION, INCARNATION, 100);
    (root, store)
}

fn bind(store: &Store, now: i64, input_id: &str) -> Result<Binding> {
    let record = store.read()?.unwrap();
    store
        .bind_granted(
            &record,
            now,
            input_id.into(),
            SESSION.into(),
            INCARNATION.into(),
        )
        .map(|(binding, _)| binding)
}

#[test]
fn creation_holds_owner_guard_through_publication() {
    struct OwnerGuard<'a>(&'a Store, &'a std::sync::atomic::AtomicBool);
    impl Drop for OwnerGuard<'_> {
        fn drop(&mut self) {
            assert!(self.0.read().unwrap().is_some());
            self.1.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }
    let (_root, store) = empty();
    let dropped = std::sync::atomic::AtomicBool::new(false);
    store
        .create_granted(creation(0, 10, 1, "ok", 10), 0, || {
            let lock = fs::open_file(
                &store.path.with_extension("lock"),
                fs::OpenMode::ReadWriteCreate,
            )?;
            assert!(
                lock.try_lock().is_err(),
                "validation must hold the schedule lock"
            );
            Ok(OwnerGuard(&store, &dropped))
        })
        .unwrap();
    assert!(dropped.load(std::sync::atomic::Ordering::SeqCst));
}

#[test]
fn declined_owner_validation_leaves_no_record() {
    let (_root, store) = empty();
    let result = store.create_granted(creation(0, 10, 1, "ok", 10), 0, || -> Result<()> {
        Err(Error::Conflict("owner declined".into()))
    });
    assert!(matches!(result, Err(Error::Conflict(_))));
    assert_eq!(store.read().unwrap(), None);
}

#[test]
fn deleted_schedule_cannot_recover_revoked_consent() {
    let (_root, store) = empty();
    let create = |store: &Store, instruction: &str| {
        store.create_granted(creation(100, 60, 1, instruction, 1000), 10, || Ok(()))
    };
    let replay = |store: &Store, instruction: &str| {
        store.creation_replay(&creation(100, 60, 1, instruction, 1000))
    };
    create(&store, "private instruction").unwrap();
    store.revoke(&store.read().unwrap().unwrap()).unwrap();
    assert!(replay(&store, "private instruction").unwrap());
    assert_eq!(store.read().unwrap().unwrap().state(20), "cancelled");
    assert!(store.delete(20).unwrap());

    let store = Store::open(&store.path);
    assert_eq!(store.read().unwrap(), None);
    for instruction in ["private instruction", "different instruction"] {
        assert!(
            matches!(replay(&store, instruction), Err(Error::Conflict(_))),
            "deleted identity cannot admit a create retry"
        );
        assert!(
            matches!(create(&store, instruction), Err(Error::Conflict(_))),
            "the creation path must check again under the lock"
        );
    }
    assert!(matches!(store.create(100, 60, 1), Err(Error::Conflict(_))));
    assert!(!store.delete(20).unwrap());
    assert_eq!(store.read().unwrap(), None);
    let bytes = std::fs::read(&store.path).unwrap();
    assert_eq!(
        fs::unique_json(&bytes).unwrap(),
        serde_json::json!({"version":1,"deleted":true})
    );
    let fresh = Store::open(store.path.with_file_name("fresh.json"));
    create(&fresh, "another schedule").unwrap();
    assert_eq!(fresh.read().unwrap().unwrap().state(20), "active");
}

#[test]
fn deletion_fences_creation_during_publish() {
    let (_root, store) = empty();
    store
        .create_granted(creation(100, 60, 1, "test", 1000), 10, || Ok(()))
        .unwrap();
    store.revoke(&store.read().unwrap().unwrap()).unwrap();

    std::thread::scope(|scope| {
        let (published, publication) = std::sync::mpsc::channel();
        let (release, held) = std::sync::mpsc::channel();
        let deleting = scope.spawn(|| {
            fs::before_next_replace_sync(move || {
                published.send(()).unwrap();
                held.recv().unwrap();
            });
            store.delete(20)
        });
        publication
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
        // The replacement is visible, but the durable directory sync is held.
        let marker_visible = store.read().unwrap().is_none();
        let (attempted, attempt) = std::sync::mpsc::channel();
        let replay_store = &store;
        let retry = scope.spawn(move || {
            let lock = fs::open_file(
                &replay_store.path.with_extension("lock"),
                fs::OpenMode::ReadWriteCreate,
            )
            .unwrap();
            // Probe the actual writer lock in the competing replay lane,
            // then announce that it has reached the publication fence.
            let blocked = matches!(lock.try_lock(), Err(std::fs::TryLockError::WouldBlock));
            drop(lock);
            attempted.send(blocked).unwrap();
            replay_store.creation_replay(&creation(100, 60, 1, "test", 1000))
        });
        let writer_fenced = attempt.recv_timeout(std::time::Duration::from_secs(5));
        release.send(()).unwrap();
        assert!(marker_visible && writer_fenced.unwrap());
        assert!(deleting.join().unwrap().unwrap());
        assert!(matches!(retry.join().unwrap(), Err(Error::Conflict(_))));
    });
    assert_eq!(Store::open(&store.path).read().unwrap(), None);
}

#[test]
fn malformed_markers_fail_closed_without_hiding_unreadable_records() {
    let (_root, store) = empty();
    for bytes in [
        br#"{"version":1,"deleted":true,"instruction":"unexpected"}"#.as_slice(),
        br#"{"version":2,"deleted":true}"#,
        br#"{"version":1,"deleted":false}"#,
    ] {
        fs::replace(&store.path, bytes).unwrap();
        assert!(store.read().is_err());
        assert!(store.create(100, 60, 1).is_err());
        assert!(
            store
                .creation_replay(&creation(100, 60, 1, "test", 1000))
                .is_err()
        );
        assert_eq!(std::fs::read(&store.path).unwrap(), bytes);
    }
}

#[test]
fn create_granted_reopens_with_authorized_delivery() {
    let (_root, created) = empty();
    created
        .create_granted(creation(5, 10, 7, "authorized", 20), 0, || Ok(()))
        .unwrap();
    let store = Store::open(&created.path);
    let record = store.read().unwrap().unwrap();
    assert_eq!(record.interval.next_due(), Some(5));
    let (binding, revision) = store
        .bind_granted(&record, 5, ID.into(), SESSION.into(), INCARNATION.into())
        .unwrap();
    assert_eq!(binding.instruction, "authorized");
    assert_eq!(revision, 7);
    let _guard = store.dispatch_guard(&binding, revision, 5).unwrap();
}

#[test]
fn concurrent_granted_creation_keeps_only_the_winning_grant() {
    let (_root, store) = empty();
    let start = std::sync::Barrier::new(2);
    let results = std::thread::scope(|scope| {
        let launch = |instruction: &'static str| {
            let store = &store;
            let start = &start;
            scope.spawn(move || {
                start.wait();
                let result =
                    store.create_granted(creation(5, 10, 1, instruction, 20), 0, || Ok(()));
                (instruction, result)
            })
        };
        let first = launch("first");
        let second = launch("second");
        [first.join().unwrap(), second.join().unwrap()]
    });
    let [(winner, Ok(())), (_, Err(Error::Conflict(_)))] = (if results[0].1.is_ok() {
        results
    } else {
        let [first, second] = results;
        [second, first]
    }) else {
        panic!("exactly one creation must succeed");
    };
    let record = store.read().unwrap().unwrap();
    let (binding, _) = store
        .bind_granted(&record, 5, ID.into(), SESSION.into(), INCARNATION.into())
        .unwrap();
    assert_eq!(binding.instruction, winner);
}

#[test]
fn create_granted_rejects_invalid_and_existing_records() {
    let (_root, store) = empty();
    for (interval, instruction, session, incarnation, expires) in [
        (-1, "ok".to_string(), SESSION.into(), INCARNATION.into(), 10),
        (10, " ".to_string(), SESSION.into(), INCARNATION.into(), 10),
        (
            10,
            "x".repeat(65537),
            SESSION.into(),
            INCARNATION.into(),
            10,
        ),
        (10, "ok".to_string(), String::new(), INCARNATION.into(), 10),
        (10, "ok".to_string(), SESSION.into(), String::new(), 10),
        (10, "ok".to_string(), SESSION.into(), INCARNATION.into(), 0),
    ] {
        assert!(
            store
                .create_granted(
                    Creation {
                        first_due: 0,
                        interval,
                        grant: Grant {
                            revision: 1,
                            instruction,
                            session,
                            incarnation,
                            expires
                        }
                    },
                    0,
                    || Ok(())
                )
                .is_err()
        );
        assert_eq!(store.read().unwrap(), None);
    }
    store
        .create_granted(creation(0, 10, 1, "ok", 10), 0, || Ok(()))
        .unwrap();
    let original = store.read().unwrap();
    store
        .create_granted(creation(0, 10, 1, "ok", 10), 100, || -> Result<()> {
            panic!("replay must not reauthorize")
        })
        .unwrap();
    assert_eq!(store.read().unwrap(), original);
    assert!(
        store
            .create_granted(creation(1, 20, 2, "other", 20), 0, || Ok(()))
            .is_err()
    );
    assert_eq!(store.read().unwrap(), original);
}

#[test]
fn expired_guard_requires_exact_expired_binding() {
    let (_root, store) = granted();
    let binding = bind(&store, 0, ID).unwrap();
    let mut other = binding.clone();
    other.input_id = OTHER.into();
    assert!(store.expired_binding_guard(&binding, 9).is_err());
    assert!(store.expired_binding_guard(&other, 10).is_err());
    let guard = store.expired_binding_guard(&binding, 10).unwrap();
    guard.complete(&binding, None).unwrap();
    assert!(store.expired_binding_guard(&binding, 10).is_err());
    assert_eq!(store.read().unwrap().unwrap().history.len(), 0);
    assert_eq!(bind(&store, 10, OTHER).unwrap().occurrence.due, 10);
}

#[test]
fn binding_requires_current_grant_and_uses_its_instruction() {
    let (_root, store) = empty();
    store.create(0, 10, 1).unwrap();
    let initial = store.read().unwrap().unwrap();
    let bind = |record: &Record, now| {
        store.bind_granted(record, now, ID.into(), SESSION.into(), INCARNATION.into())
    };
    assert!(bind(&initial, 0).is_err());
    assert_eq!(store.read().unwrap(), Some(initial.clone()));
    store
        .grant(
            &initial,
            "authorized".into(),
            SESSION.into(),
            INCARNATION.into(),
            10,
            0,
        )
        .unwrap();
    let granted = store.read().unwrap().unwrap();
    assert!(bind(&granted, 10).is_err());
    assert!(
        store
            .bind_granted(&granted, 0, ID.into(), OTHER.into(), INCARNATION.into())
            .is_err()
    );
    assert!(
        store
            .bind_granted(&granted, 0, ID.into(), SESSION.into(), OTHER.into())
            .is_err()
    );
    assert_eq!(store.read().unwrap(), Some(granted.clone()));
    let (binding, revision) = bind(&granted, 0).unwrap();
    assert_eq!(binding.instruction, "authorized");
    assert_eq!(revision, 1);
    drop(store.dispatch_guard(&binding, revision, 0).unwrap());
}

#[test]
fn revise_preserves_admissions_and_replays_before_checking_a_binding() {
    let (_root, store) = empty();
    let session: String = SESSION.into();
    let incarnation: String = INCARNATION.into();
    store
        .create_granted(
            Creation {
                first_due: 0,
                interval: 10,
                grant: Grant {
                    revision: 1,
                    instruction: "old".into(),
                    session: session.clone(),
                    incarnation: incarnation.clone(),
                    expires: 200,
                },
            },
            -1,
            || Ok(()),
        )
        .unwrap();
    let initial = store.read().unwrap().unwrap();
    let (old, revision) = store
        .bind_granted(&initial, 0, ID.into(), session.clone(), incarnation.clone())
        .unwrap();
    let edit = Revision {
        revision,
        first_due: 20,
        interval: 10,
        expires: 220,
        instruction: "new".into(),
    };
    let bound = store.read().unwrap().unwrap();
    assert!(store.revise(edit.clone(), 0).is_err());
    assert_eq!(store.read().unwrap(), Some(bound));
    store
        .dispatch_guard(&old, 1, 0)
        .unwrap()
        .complete(
            &old,
            Some(AdmissionReceipt {
                seq: 3,
                lineage: None,
            }),
        )
        .unwrap();
    assert_eq!(store.revise(edit.clone(), 1).unwrap(), 2);
    let reopened = Store::open(&store.path);
    let updated = reopened.read().unwrap().unwrap();
    assert_eq!(
        std::fs::read(&store.path).unwrap(),
        serde_json::to_vec_pretty(&updated).unwrap()
    );
    assert_eq!(updated.history[0].input_id, old.input_id);
    assert_eq!(updated.history[0].revision, 1);
    assert_eq!(updated.budget.admitted, 1);
    assert_eq!(updated.interval.next_due(), Some(20));
    let (next, revision) = reopened
        .bind_granted(&updated, 20, OTHER.into(), session, incarnation)
        .unwrap();
    assert_eq!((next.instruction.as_str(), revision), ("new", 2));
    let before = reopened.read().unwrap().unwrap();
    assert_eq!(reopened.revise(edit.clone(), 21).unwrap(), 2);
    let different = Revision {
        revision: 2,
        first_due: 22,
        ..edit.clone()
    };
    assert!(reopened.revise(different.clone(), 21).is_err());
    assert_eq!(reopened.read().unwrap(), Some(before.clone()));
    reopened.revoke(&before).unwrap();
    let revoked = reopened.read().unwrap().unwrap();
    assert_eq!(reopened.revise(edit, 230).unwrap(), 2);
    assert!(reopened.revise(different, 22).is_err());
    assert_eq!(reopened.read().unwrap(), Some(revoked));
}

#[test]
fn recovered_admission_counts_once_and_exhausts_budget_across_restart() {
    let (_root, store) = empty();
    store.create(0, 10, 1).unwrap();
    let session: String = SESSION.into();
    let incarnation: String = INCARNATION.into();
    let initial = store.read().unwrap().unwrap();
    store
        .grant(
            &initial,
            "authorized".into(),
            session.clone(),
            incarnation.clone(),
            100,
            0,
        )
        .unwrap();
    let granted = store.read().unwrap().unwrap();
    store
        .update(Some(&granted), |record| {
            record.as_mut().unwrap().budget.limit = 1;
            Ok(())
        })
        .unwrap();
    let one = store.read().unwrap().unwrap();
    let (binding, _) = store
        .bind_granted(&one, 0, ID.into(), session.clone(), incarnation.clone())
        .unwrap();
    // The journal admitted that input, but publication of schedule state did not happen.
    let receipt = AdmissionReceipt {
        seq: 4,
        lineage: Some(OTHER.into()),
    };
    let reopened = Store::open(&store.path);
    let bound = reopened.read().unwrap().unwrap();
    assert!(
        reopened
            .bind_granted(
                &bound,
                10,
                "e".repeat(32),
                session.clone(),
                incarnation.clone()
            )
            .is_err()
    );
    reopened
        .complete(&bound, &binding, receipt.clone())
        .unwrap();
    assert!(reopened.complete(&bound, &binding, receipt).is_err());
    let reopened = Store::open(&store.path);
    let exhausted = reopened.read().unwrap().unwrap();
    assert_eq!(
        exhausted.budget,
        RunBudget {
            limit: 1,
            admitted: 1
        }
    );
    assert_eq!(exhausted.history.len(), 1);
    assert!(exhausted.active_target(10).is_none());
    assert!(
        reopened
            .bind_granted(&exhausted, 10, "e".repeat(32), session, incarnation)
            .is_err()
    );
}

#[test]
fn dispatch_completion_preserves_intervening_schedule_changes() {
    let (_root, store) = granted();
    let binding = bind(&store, 0, ID).unwrap();
    let stale = store.read().unwrap().unwrap();
    store.set_paused(&stale, 1, true, 0).unwrap();
    let paused = store.read().unwrap().unwrap();
    store.set_paused(&paused, 1, false, 10).unwrap();
    let changed = store.read().unwrap().unwrap();
    assert_ne!(changed.interval, stale.interval);
    let admission = AdmissionReceipt {
        seq: 4,
        lineage: Some("e".repeat(32)),
    };
    assert!(store.complete(&stale, &binding, admission.clone()).is_err());
    store
        .dispatch_guard(&binding, 1, 0)
        .unwrap()
        .complete(&binding, Some(admission.clone()))
        .unwrap();
    let completed = store.read().unwrap().unwrap();
    assert_eq!(completed.interval, changed.interval);
    assert!(completed.bound.is_none());
    assert_eq!(completed.history.len(), 1);
    assert_eq!(completed.history[0].admission, admission);
    assert_eq!(completed.history[0].input_id, binding.input_id);
    assert_eq!(completed.history[0].revision, 1);
}

#[test]
fn a_record_names_its_format_version() {
    let (_root, store) = empty();
    store.create(0, 60, 1).unwrap();
    let mut value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&store.path).unwrap()).unwrap();
    assert_eq!(value["version"], 1);
    value["version"] = 2.into();
    value["field_from_the_future"] = true.into();
    fs::replace(&store.path, &serde_json::to_vec(&value).unwrap()).unwrap();
    let error = store.read().unwrap_err().to_string();
    assert!(error.contains("format version"), "{error}");
}

#[test]
fn a_clock_that_goes_backward_does_not_run_a_tick_twice() {
    let (_root, store) = empty();
    store
        .create_granted(creation(10, 60, 1, "ok", 600), 0, || Ok(()))
        .unwrap();
    let bind = |now| {
        let record = store.read().unwrap().unwrap();
        store.bind_granted(&record, now, ID.into(), SESSION.into(), INCARNATION.into())
    };
    let (binding, _) = bind(70).unwrap();
    let record = store.read().unwrap().unwrap();
    let receipt = AdmissionReceipt {
        seq: 1,
        lineage: None,
    };
    store.complete(&record, &binding, receipt).unwrap();
    // neither the tick that ran nor an earlier one is offered again.
    for now in [10, 69, 70, 129] {
        assert!(bind(now).is_err(), "{now}");
    }
    assert_eq!(bind(130).unwrap().0.occurrence.due, 130);
}

#[test]
fn creation_requires_existing_private_parent() {
    let root = tempfile::tempdir().unwrap();
    let parent = root.path().join("schedule");
    let store = Store::open(parent.join("state.json"));
    assert!(store.create(0, 10, 1).is_err());
    assert!(!parent.exists());
    fs::private_dir(&parent).unwrap();
    store.create(0, 10, 1).unwrap();
}

#[test]
fn bound_tick_cannot_be_recreated_and_completion_is_exact() {
    let (_root, store) = granted();
    let first = bind(&store, 0, ID).unwrap();
    let reopened = Store::open(&store.path);
    let bound = reopened.read().unwrap().unwrap();
    assert_eq!(bound.bound.as_ref(), Some(&first));
    let mut wrong = first.clone();
    wrong.instruction.push('!');
    let receipt = AdmissionReceipt {
        seq: 3,
        lineage: Some(OTHER.into()),
    };
    assert!(reopened.complete(&bound, &wrong, receipt.clone()).is_err());
    assert!(bind(&reopened, 0, ID).is_err());
    reopened.complete(&bound, &first, receipt.clone()).unwrap();
    let completed = reopened.read().unwrap().unwrap();
    assert_eq!(completed.history.len(), 1);
    assert_eq!(completed.history[0].admission, receipt);
    assert!(bind(&reopened, 0, ID).is_err());
    assert!(reopened.complete(&bound, &first, receipt.clone()).is_err());
    assert_eq!(bind(&reopened, 10, ID).unwrap().occurrence.due, 10);
    let second_bound = reopened.read().unwrap().unwrap();
    assert!(reopened.complete(&second_bound, &first, receipt).is_err());
    assert_eq!(reopened.read().unwrap(), Some(second_bound));
}

#[test]
fn dispatch_guard_needs_the_exact_binding_under_current_consent() {
    let (_root, store) = granted();
    let binding = bind(&store, 0, ID).unwrap();
    let refused = |revision, now| store.dispatch_guard(&binding, revision, now).is_err();
    drop(store.dispatch_guard(&binding, 1, 0).unwrap());
    assert!(refused(2, 0), "another revision");
    assert!(refused(1, 10), "an expired occurrence");
    let mut wrong = binding.clone();
    wrong.instruction.push('!');
    assert!(store.dispatch_guard(&wrong, 1, 0).is_err());
    for (session, incarnation) in [(OTHER, INCARNATION), (SESSION, OTHER)] {
        grant(&store, session, incarnation, 100);
        assert!(refused(1, 0), "consent for {session}/{incarnation}");
    }
    grant(&store, SESSION, INCARNATION, 5);
    assert!(refused(1, 5), "expired consent");
    grant(&store, SESSION, INCARNATION, 100);
    drop(store.dispatch_guard(&binding, 1, 0).unwrap());
    store
        .set_paused(&store.read().unwrap().unwrap(), 1, true, 0)
        .unwrap();
    assert!(refused(1, 0), "a paused schedule");
    store
        .set_paused(&store.read().unwrap().unwrap(), 1, false, 0)
        .unwrap();
    drop(store.dispatch_guard(&binding, 1, 0).unwrap());
    store.revoke(&store.read().unwrap().unwrap()).unwrap();
    assert!(refused(1, 0), "withdrawn consent");
}

#[test]
fn invalid_binding_does_not_consume_occurrence() {
    let (_root, store) = granted();
    let before = store.read().unwrap();
    assert!(bind(&store, 0, "bad").is_err());
    assert_eq!(store.read().unwrap(), before);
}

fn receipt(seq: u64) -> AdmissionReceipt {
    AdmissionReceipt { seq, lineage: None }
}

fn timer(due: i64, expires: i64) -> (tempfile::TempDir, Store) {
    let (root, store) = empty();
    store
        .create_granted(creation(due, 0, 1, "check the rollout", expires), 0, || {
            Ok(())
        })
        .unwrap();
    (root, store)
}

#[test]
fn a_timer_waits_past_its_due_time_and_runs_once() {
    let (_root, store) = timer(100, 1000);
    let read = || store.read().unwrap().unwrap();
    assert!(read().interval.is_timer());
    assert_eq!(read().next_run(50), Some(100));
    // the server was down, or the session busy, long after it was due.
    assert_eq!(read().next_run(700), Some(100));
    let binding = bind(&store, 700, ID).unwrap();
    assert_eq!(binding.occurrence.due, 100);
    // given back while the session is busy, it still waits.
    store
        .binding_guard(&binding)
        .unwrap()
        .release(&binding, 800)
        .unwrap();
    let binding = bind(&store, 900, ID).unwrap();
    store
        .dispatch_guard(&binding, 1, 900)
        .unwrap()
        .complete(&binding, Some(receipt(3)))
        .unwrap();
    assert_eq!(read().state(900), "done");
    assert_eq!(read().state(5000), "done");
    assert_eq!(read().next_run(900), None);
    assert_eq!(read().active_target(900), None);
    assert!(store.delete(900).unwrap());
}

#[test]
fn a_timer_that_never_ran_expires() {
    let (_root, store) = timer(100, 200);
    let record = store.read().unwrap().unwrap();
    assert_eq!(record.state(200), "expired");
    assert_eq!(record.next_run(200), None);
    assert!(bind(&store, 200, ID).is_err());
}

#[test]
fn a_timer_cannot_pause_or_become_a_ticker() {
    let (_root, store) = timer(100, 1000);
    let record = store.read().unwrap().unwrap();
    assert!(store.set_paused(&record, 1, true, 0).is_err());
    let edit = |interval, first_due| Revision {
        revision: 1,
        first_due,
        interval,
        expires: 900,
        instruction: "later".into(),
    };
    assert!(store.revise(edit(60, 300), 10).is_err());
    assert_eq!(store.read().unwrap().unwrap(), record);
    store.revise(edit(0, 300), 10).unwrap();
    assert_eq!(store.read().unwrap().unwrap().next_run(10), Some(300));
    let (_root, ticker) = granted();
    assert!(ticker.revise(edit(0, 300), 10).is_err());
}

#[test]
fn an_ended_schedule_says_why_and_stays_ended() {
    let (_root, store) = timer(100, 1000);
    let record = store.read().unwrap().unwrap();
    store.end(&record, "its session was archived").unwrap();
    let record = store.read().unwrap().unwrap();
    assert_eq!(record.state(10), "cancelled");
    assert_eq!(record.ended(), Some("its session was archived"));
    assert_eq!(record.terms().unwrap().0, "check the rollout");
    assert_eq!(record.active_target(10), None);
    assert!(bind(&store, 100, ID).is_err());
}

#[test]
fn anchored_ticks_coalesce_and_expire() {
    let mut state = Interval::new(10, 5, 1).unwrap();
    assert_eq!(state.take(9), None);
    assert_eq!(
        state.take(22),
        Some(Occurrence {
            due: 20,
            expires: Some(25)
        })
    );
    assert_eq!(state.next_due(), Some(25));
    assert_eq!(state.take(22), None);
    assert_eq!(
        state.take(25),
        Some(Occurrence {
            due: 25,
            expires: Some(30)
        })
    );
}

#[test]
fn next_run_projects_elapsed_ticks_without_advancing_the_stored_cursor() {
    let (_root, store) = granted();
    let record = store.read().unwrap().unwrap();
    assert_eq!(record.interval.next_due(), Some(0));
    assert_eq!(record.interval.pending(), None);

    assert_eq!(record.next_run(22), Some(20));
    assert_eq!(store.read().unwrap().unwrap().interval, record.interval);
}

#[test]
fn pause_is_revision_aware_and_skips_ticks() {
    let mut state = Interval::new(0, 10, 1).unwrap();
    assert!(!state.set_paused(0, true, 0));
    assert!(state.set_paused(1, true, 0));
    assert_eq!(state.take(25), None);
    assert!(state.set_paused(1, false, 25));
    assert_eq!(state.take(29), None);
    assert_eq!(
        state.take(30),
        Some(Occurrence {
            due: 30,
            expires: Some(40)
        })
    );
}

#[test]
fn resume_skips_ticks_without_an_intervening_advance() {
    let mut state = Interval::new(0, 10, 1).unwrap();
    assert!(state.set_paused(1, true, 0));
    assert!(state.set_paused(1, false, 25));
    assert_eq!(state.take(25), None);
    assert_eq!(state.take(30).unwrap().due, 30);
}

#[test]
fn pause_discards_pending() {
    let mut state = Interval::new(0, 10, 1).unwrap();
    state.advance(0);
    assert!(state.set_paused(1, true, 0));
    assert!(state.set_paused(1, false, 0));
    assert_eq!(state.take(1), None);
}

#[test]
fn validates_and_handles_extreme_clock_values() {
    assert!(Interval::new(0, -1, 0).is_none());
    for (first, period, due) in [(i64::MIN, 2, i64::MAX - 1), (i64::MAX, 1, i64::MAX)] {
        let mut state = Interval::new(first, period, 0).unwrap();
        let final_tick = Some(Occurrence { due, expires: None });
        state.advance(i64::MAX);
        assert_eq!(state.next_due(), None, "first tick {first}");
        assert_eq!(state.pending(), final_tick, "first tick {first}");
        assert_eq!(state.take(i64::MAX), final_tick, "first tick {first}");
        assert_eq!(state.take(i64::MAX), None, "first tick {first}");
    }
}
