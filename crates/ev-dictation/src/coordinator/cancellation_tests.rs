use super::*;
use std::{cell::RefCell, sync::atomic::AtomicUsize};

fn policy() -> Policy {
    Policy {
        enabled: Box::leak(Box::new(AtomicBool::new(true))),
        epoch: Box::leak(Box::new(AtomicU64::new(0))),
    }
}

fn coordinator(
    policy: Policy,
    statuses: &RefCell<Vec<Status>>,
    phase: Phase,
) -> Coordinator<impl Fn(u64, Status) + '_> {
    let (outbox, _) = std::sync::mpsc::channel();
    Coordinator {
        policy,
        outbox,
        show: |_, status| statuses.borrow_mut().push(status),
        typist: Typist::new(),
        current: Some(Dictation {
            generation: 7,
            epoch: 0,
            phase,
            target_pid: None,
            reported_error: false,
            session: None,
        }),
        generation: 7,
    }
}

fn revoke(policy: Policy) {
    crate::update_enabled(policy.enabled, policy.epoch, false);
}

#[test]
fn stale_start_after_off_on_never_configures_or_captures() {
    let policy = policy();
    revoke(policy);
    crate::update_enabled(policy.enabled, policy.epoch, true);
    let statuses = RefCell::new(Vec::new());
    let mut actor = coordinator(policy, &statuses, Phase::Starting);
    actor.current = None;
    let (outbox, inbox) = std::sync::mpsc::channel();
    actor.outbox = outbox;
    let configured = Arc::new(AtomicUsize::new(0));
    let calls = configured.clone();
    // even a regressed admission guard cannot reach auth, a device or focus.
    actor.start_with(
        0,
        move || {
            calls.fetch_add(1, Ordering::SeqCst);
            Err("fake configuration stops before any capture".into())
        },
        || None,
    );
    if actor.current.is_some() {
        while !matches!(inbox.recv().unwrap(), Msg::SessionEnded { .. }) {}
    }
    assert_eq!(configured.load(Ordering::SeqCst), 0);
    assert!(actor.current.is_none());
    assert!(statuses.borrow().is_empty());
}

fn revoked_update(update: Update) {
    let policy = policy();
    let statuses = RefCell::new(Vec::new());
    let mut actor = coordinator(policy, &statuses, Phase::Starting);
    revoke(policy);
    actor.on_update(7, update);
    assert_eq!(*statuses.borrow(), vec![Status::Idle]);
    assert!(actor.current.as_ref().unwrap().phase == Phase::Abandoned);
    assert!(!actor.current.as_ref().unwrap().reported_error);
    assert_eq!(actor.typist.on_screen(), "");
    actor.on_update(7, Update::Ready);
    actor.on_update(7, Update::Final("still late".into()));
    assert_eq!(*statuses.borrow(), vec![Status::Idle]);
    actor.on_ended(6);
    assert!(
        actor.current.is_some(),
        "only actual matching End releases ownership"
    );
    actor.on_ended(7);
    assert!(actor.current.is_none());
}

#[test]
fn policy_revocation_rejects_ready_without_focus_error() {
    revoked_update(Update::Ready);
}
#[test]
fn policy_revocation_rejects_preview_without_focus_error() {
    revoked_update(Update::Preview("late".into()));
}
#[test]
fn policy_revocation_rejects_final_without_focus_error() {
    revoked_update(Update::Final("late".into()));
}

#[test]
fn off_on_invalidates_an_existing_attempt_even_when_enabled_again() {
    let policy = policy();
    let statuses = RefCell::new(Vec::new());
    let mut actor = coordinator(policy, &statuses, Phase::Starting);
    revoke(policy);
    crate::update_enabled(policy.enabled, policy.epoch, true);
    actor.on_update(7, Update::Ready);
    assert_eq!(*statuses.borrow(), vec![Status::Idle]);
    assert!(actor.current.as_ref().unwrap().phase == Phase::Abandoned);
}

#[test]
fn ten_thousand_previews_keep_one_latest_hint_then_final_fifo() {
    let policy = policy();
    let latest = Arc::new(Mutex::new(None));
    let (outbox, inbox) = std::sync::mpsc::channel();
    for n in 0..10_000 {
        send_update(
            &outbox,
            7,
            &latest,
            policy,
            0,
            Update::Preview(format!("revision {n}")),
        );
        send_update(&outbox, 7, &latest, policy, 0, Update::Level(0.5));
    }
    send_update(
        &outbox,
        7,
        &latest,
        policy,
        0,
        Update::Final("final".into()),
    );
    let Msg::Preview {
        generation,
        latest: queued,
    } = inbox.try_recv().unwrap()
    else {
        panic!("previews must use one latest-value hint");
    };
    assert_eq!(generation, 7);
    assert!(Arc::ptr_eq(&latest, &queued));
    assert_eq!(
        queued.lock().unwrap().take().as_deref(),
        Some("revision 9999")
    );
    assert!(
        matches!(inbox.try_recv().unwrap(), Msg::Session { generation: 7, update: Update::Final(text) } if text == "final")
    );
    assert!(inbox.try_recv().is_err(), "Level never reaches the actor");
    send_update(
        &outbox,
        7,
        &latest,
        policy,
        0,
        Update::Preview("after take".into()),
    );
    assert!(matches!(
        inbox.try_recv().unwrap(),
        Msg::Preview { generation: 7, .. }
    ));
}

#[test]
fn stale_hint_takes_only_its_own_slot_and_preserves_new_attempt() {
    let policy = policy();
    let statuses = RefCell::new(Vec::new());
    let mut actor = coordinator(policy, &statuses, Phase::Starting);
    let old = Arc::new(Mutex::new(None));
    let current = Arc::new(Mutex::new(None));
    let (outbox, inbox) = std::sync::mpsc::channel();
    for (generation, latest, text) in [(6, &old, "old"), (7, &current, "current")] {
        send_update(
            &outbox,
            generation,
            latest,
            policy,
            0,
            Update::Preview(text.into()),
        );
    }
    actor.on_message(inbox.try_recv().unwrap());
    assert!(old.lock().unwrap().is_none());
    assert_eq!(current.lock().unwrap().as_deref(), Some("current"));
    assert!(statuses.borrow().is_empty());
    assert!(actor.current.as_ref().unwrap().phase == Phase::Starting);
    actor.on_message(inbox.try_recv().unwrap());
    assert!(current.lock().unwrap().is_none());
    assert_eq!(
        *statuses.borrow(),
        vec![Status::Error(
            "focus moved to another app; dictation stopped".into()
        )],
        "the current preview reaches the ordinary unknown-focus guard"
    );
    assert!(actor.current.as_ref().unwrap().phase == Phase::Abandoned);
    assert!(inbox.try_recv().is_err());
}

#[test]
fn revoked_producer_cannot_publish_late_overlay_or_retain_preview() {
    let policy = policy();
    revoke(policy);
    let latest = Arc::new(Mutex::new(None));
    let (outbox, inbox) = std::sync::mpsc::channel();
    let published = RefCell::new(Vec::new());
    for update in [
        Update::Ready,
        Update::Preview("late".into()),
        Update::Final("late".into()),
        Update::Stopped,
    ] {
        send_update_with(&outbox, 7, &latest, policy, 0, update, |generation, _| {
            published.borrow_mut().push(generation);
        });
    }
    assert!(published.borrow().is_empty());
    assert!(latest.lock().unwrap().is_none());
    assert_eq!(
        inbox.try_iter().count(),
        3,
        "lifecycle and Final still drain in FIFO; Preview is dropped"
    );
}

#[test]
fn valid_lifecycle_publication_and_preview_take_do_not_hold_the_slot_lock() {
    let policy = policy();
    let latest = Arc::new(Mutex::new(None));
    let (outbox, inbox) = std::sync::mpsc::channel();
    let published = RefCell::new(Vec::new());
    send_update_with(
        &outbox,
        7,
        &latest,
        policy,
        0,
        Update::Ready,
        |generation, _| {
            assert!(latest.try_lock().is_ok());
            published.borrow_mut().push(generation);
        },
    );
    assert_eq!(*published.borrow(), vec![7]);
    assert!(matches!(
        inbox.try_recv().unwrap(),
        Msg::Session {
            generation: 7,
            update: Update::Ready
        }
    ));
    let statuses = RefCell::new(Vec::new());
    let fixture = coordinator(policy, &statuses, Phase::Recording);
    let mut actor = Coordinator {
        show: |_, status| {
            assert!(
                latest
                    .try_lock()
                    .expect("unlocked during consumption")
                    .is_none(),
                "the preview was taken before its update is handled"
            );
            statuses.borrow_mut().push(status);
        },
        policy: fixture.policy,
        outbox: fixture.outbox,
        typist: fixture.typist,
        current: fixture.current,
        generation: fixture.generation,
    };
    send_update(
        &outbox,
        7,
        &latest,
        policy,
        0,
        Update::Preview("revision".into()),
    );
    actor.on_message(inbox.try_recv().unwrap());
    assert!(latest.try_lock().unwrap().is_none());
    assert!(
        actor.current.as_ref().unwrap().phase == Phase::Abandoned,
        "unknown focus still stops the revision"
    );
    assert_eq!(
        *statuses.borrow(),
        vec![Status::Error(
            "focus moved to another app; dictation stopped".into()
        )],
        "the in-consumption lock assertion actually ran"
    );
}

#[test]
fn policy_cancel_and_finish_wait_for_actual_matching_end() {
    for gesture in [Gesture::Cancel, Gesture::Finish] {
        let policy = policy();
        let statuses = RefCell::new(Vec::new());
        let mut actor = coordinator(policy, &statuses, Phase::Recording);
        revoke(policy);
        actor.on_message(Msg::Hotkey { gesture, epoch: 1 });
        assert_eq!(*statuses.borrow(), vec![Status::Idle]);
        assert!(actor.current.as_ref().unwrap().phase == Phase::Abandoned);
        assert!(!actor.current.as_ref().unwrap().reported_error);
        // a new Start cannot take ownership while the old worker still exists.
        crate::update_enabled(policy.enabled, policy.epoch, true);
        actor.start_with(2, || Err("must not configure while owned".into()), || None);
        assert_eq!(actor.generation, 7);
        actor.on_ended(6);
        assert!(actor.current.is_some());
        actor.on_ended(7);
        assert!(actor.current.is_none());
    }
}

#[test]
fn off_on_before_worker_configuration_does_not_call_configure() {
    let policy = policy();
    let calls = AtomicUsize::new(0);
    revoke(policy);
    crate::update_enabled(policy.enabled, policy.epoch, true);
    let result = configure_for_attempt(policy, 0, || {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(())
    });
    assert!(
        result.is_err(),
        "a delayed worker cannot configure an old attempt"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn off_on_while_configuration_runs_rejects_its_result_before_capture() {
    let policy = policy();
    let (entered, started) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        configure_for_attempt(policy, 0, || {
            entered.send(()).unwrap();
            held.recv().unwrap();
            // a sentinel result exercises the exact production guard without
            // creating any audio, provider configuration or native capture.
            Ok(())
        })
    });
    started.recv().unwrap();
    revoke(policy);
    crate::update_enabled(policy.enabled, policy.epoch, true);
    release.send(()).unwrap();
    assert!(
        worker.join().unwrap().is_err(),
        "revoked configuration must not reach capture"
    );
}

#[test]
fn unchanged_attempt_configuration_is_returned_and_errors_are_preserved() {
    let policy = policy();
    assert_eq!(configure_for_attempt(policy, 0, || Ok(42)).unwrap(), 42);
    let error = configure_for_attempt(policy, 0, || Err::<(), _>("configuration refused".into()))
        .unwrap_err();
    assert_eq!(error.to_string(), "configuration refused");
}
