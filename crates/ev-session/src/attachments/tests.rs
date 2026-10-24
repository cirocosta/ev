use super::*;
use crate::{Arc, Config, Manager, Settings, json, new_id};
use ev_protocol::{GitSource, SourceMutation};

#[test]
fn nested_destination_is_rejected_before_reservation_even_if_parent_moves() {
    let f = Fixture::new();
    let root = PathBuf::from(f.session.attachment_inspect().unwrap().workspace.root);
    fs::create_dir(root.join("services")).unwrap();
    fs::write(root.join("scratch"), "unchanged").unwrap();
    let mut request = Fixture::request();
    request.destination = "services/api".into();
    assert!(
        f.session
            .attachment_admit("client", request.clone())
            .is_err()
    );
    fs::rename(root.join("services"), f.root.join("moved-services")).unwrap();
    assert!(f.session.attachment_admit("client", request).is_err());
    assert!(f.session.attachment_inspect().unwrap().operation.is_none());
    assert!(fs::symlink_metadata(f.root.join("moved-services/api")).is_err());
    assert!(f.session.attachment_inspect().unwrap().allocation.is_none());
    assert_eq!(
        fs::read_to_string(root.join("scratch")).unwrap(),
        "unchanged"
    );
    assert_eq!(f.admit().request.destination, "api");
}

struct Fixture {
    root: PathBuf,
    manager: Manager,
    session: Arc<Session>,
}
impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("ev-attachments-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let mut config = Config::new(root.join("sessions"));
        config.user_home = root.join("home");
        config.config_directory = root.join("config");
        config.machine = Some(Arc::new(|| "test-server".into()));
        fs::create_dir(&config.config_directory).unwrap();
        let manager = Manager::open(config).unwrap();
        let session = manager
            .create_blank(
                &new_id(),
                vec![],
                Settings {
                    permissions: "ask".into(),
                    ..Settings::default()
                },
            )
            .unwrap();
        session
            .attachment_backend()
            .unwrap()
            .sources
            .mutate(
                SourceMutation::Create {
                    source: Self::request().source,
                },
                true,
            )
            .unwrap();
        Self {
            root,
            manager,
            session,
        }
    }
    fn request() -> AttachRequest {
        AttachRequest {
            operation: "operation".into(),
            source: GitSource {
                id: "source".into(),
                revision: 1,
                alias: "api".into(),
                endpoint: "https://example.invalid/api.git".into(),
                default_branch: "main".into(),
            },
            server: "test-server".into(),
            branch: "main".into(),
            destination: "api".into(),
        }
    }
    fn admit(&self) -> AttachmentOperation {
        self.session
            .attachment_admit("client", Self::request())
            .unwrap()
    }
    // Cross-journal crash fixture: storage completed before session publication.
    // Acquisition itself is covered by ev-store's real local Git fixtures.
    fn storage_ready(&self) -> Allocation {
        let backend = self.session.attachment_backend().unwrap();
        let id = self.session.info()["id"].as_str().unwrap().to_owned();
        let mut a = run(backend
            .store
            .reserve_admitted(&backend.sources, &id, Self::request()))
        .unwrap();
        let area = backend
            .gates
            .parent()
            .unwrap()
            .join("volumes")
            .join(&a.instance);
        let attempt = area.join("attempt-0");
        fs::create_dir_all(&attempt).unwrap();
        fs::write(attempt.join("file"), "retained checkout").unwrap();
        let m = fs::symlink_metadata(&attempt).unwrap();
        a.phase = StoragePhase::Ready;
        a.commit = Some("a".repeat(40));
        a.attempts.push(attempt);
        a.ready_identity = Some((m.dev(), m.ino()));
        fs::write(area.with_extension("json"), serde_json::to_vec(&a).unwrap()).unwrap();
        a
    }
    fn remove_source(&self) {
        self.session
            .attachment_backend()
            .unwrap()
            .sources
            .mutate(
                SourceMutation::Remove {
                    id: "source".into(),
                    expected_revision: 1,
                },
                true,
            )
            .unwrap();
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.manager.shutdown();
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn transcript(session: &Session) -> u64 {
    transcript_call(
        session,
        &ev_protocol::model::ToolCall {
            id: "call".into(),
            name: "volume_attach".into(),
            arguments: json!({}),
        },
    )
}
fn transcript_call(session: &Session, call: &ev_protocol::model::ToolCall) -> u64 {
    let mut owner = lock(&session.inner);
    let id = new_id();
    for (kind, payload, value) in [
        (
            "input",
            "input",
            json!({"id":id,"text":"question","mode":"queue"}),
        ),
        (
            "turn.start",
            "turn_start",
            json!({"id":"attachment-test-turn"}),
        ),
        (
            "message",
            "message",
            json!({"role":"user","text":"question","input":id}),
        ),
        (
            "message",
            "message",
            json!({"role":"assistant","text":"proposal","tool_calls":[call]}),
        ),
    ] {
        session
            .append(&mut owner, kind, payload, value, AppendClass::Normal)
            .unwrap();
    }
    owner.state.last_seq
}

#[test]
fn admission_reserves_single_slot_and_scratch_remains_available() {
    let f = Fixture::new();
    let cwd = f.session.cwd();
    fs::write(Path::new(&cwd).join("notes"), "scratch").unwrap();
    let first = f.admit();
    assert_eq!(f.admit(), first);
    assert!(first.binding.is_some());
    let mut changed = Fixture::request();
    changed.destination = "other".into();
    assert!(
        f.session
            .attachment_admit("client", changed.clone())
            .unwrap_err()
            .message
            .contains("payload")
    );
    changed.operation = "new".into();
    assert!(
        f.session
            .attachment_admit("client", changed)
            .unwrap_err()
            .message
            .contains("slot")
    );
    f.session.verify_workspace().unwrap();
    assert_eq!(f.session.cwd(), cwd);
    assert_eq!(
        fs::read_to_string(Path::new(&cwd).join("notes")).unwrap(),
        "scratch"
    );
    assert!(f.session.attachment_inspect().unwrap().allocation.is_none());
}

#[test]
fn ready_storage_is_not_session_ready_and_binding_reconciles_lost_publication() {
    let f = Fixture::new();
    f.admit();
    let storage = f.storage_ready();
    assert_eq!(
        f.session
            .attachment_inspect()
            .unwrap()
            .operation
            .unwrap()
            .phase,
        Phase::Accepted
    );
    // Simulate a crash after bind intent and effect, before Ready append.
    let mut owner = lock(&f.session.inner);
    for change in [
        Change::Start {
            operation: "operation".into(),
        },
        Change::Pin {
            operation: "operation".into(),
            commit: "a".repeat(40),
        },
        Change::Bind {
            operation: "operation".into(),
            target: storage.attempts[0].to_string_lossy().into_owned(),
        },
    ] {
        f.session.attachment_event(&mut owner, change).unwrap();
    }
    let gate = owner
        .state
        .attachment
        .as_ref()
        .unwrap()
        .binding
        .as_ref()
        .unwrap()
        .gate
        .clone();
    drop(owner);
    symlink(&storage.attempts[0], gate).unwrap();
    let op = f.session.attachment_advance("client").unwrap();
    assert_eq!(op.phase, Phase::Ready);
    let path = PathBuf::from(f.session.cwd()).join("api/file");
    fs::write(&path, "edits").unwrap();
    f.remove_source();
    assert_eq!(
        f.session.attachment_retry("client").unwrap().phase,
        Phase::Ready
    );
    assert_eq!(fs::read_to_string(path).unwrap(), "edits");
    assert_eq!(
        f.session.attachment_cancel("client").unwrap().phase,
        Phase::Ready
    );
    f.session.close("client").unwrap();
    let inspection = f.session.attachment_inspect().unwrap();
    assert!(inspection.retained);
    assert_eq!(inspection.allocation.unwrap().instance, storage.instance);
    assert!(f.session.attachment_advance("client").is_err());
}

#[test]
fn cancel_before_session_ready_wins_even_when_storage_is_ready() {
    let f = Fixture::new();
    f.admit();
    let storage = f.storage_ready();
    assert_eq!(
        f.session.attachment_cancel("client").unwrap().phase,
        Phase::Canceled
    );
    assert_eq!(
        f.session.attachment_retry("client").unwrap().phase,
        Phase::Canceled
    );
    assert!(storage.attempts[0].join("file").exists());
    assert!(!Path::new(&f.session.cwd()).join("api/file").exists());
    let mut request = Fixture::request();
    request.operation = "new".into();
    assert!(f.session.attachment_admit("client", request).is_err());
    f.session.close("client").unwrap();
    assert!(f.session.attachment_inspect().unwrap().retained);
}

#[test]
fn removal_blocks_acquisition_and_inspection_never_starts_it() {
    let f = Fixture::new();
    f.admit();
    f.remove_source();
    for _ in 0..3 {
        assert_eq!(
            f.session
                .attachment_inspect()
                .unwrap()
                .operation
                .unwrap()
                .phase,
            Phase::Accepted
        );
    }
    assert_eq!(
        f.session.attachment_advance("client").unwrap().phase,
        Phase::Failed
    );
    assert!(f.session.attachment_retry("client").is_err());
    assert!(f.session.attachment_inspect().unwrap().allocation.is_none());
    f.session.close("client").unwrap();
}

#[test]
fn path_attacks_and_replaced_reservations_fail_closed() {
    for destination in [
        "../outside",
        "/absolute",
        "x/../api",
        "x//api",
        ".git",
        "link/api",
        "notes",
    ] {
        let f = Fixture::new();
        let cwd = PathBuf::from(f.session.cwd());
        fs::write(cwd.join("notes"), "keep").unwrap();
        symlink(&f.root, cwd.join("link")).unwrap();
        let mut request = Fixture::request();
        request.destination = destination.into();
        assert!(
            f.session.attachment_admit("client", request).is_err(),
            "{destination}"
        );
        assert!(lock(&f.session.inner).state.attachment.is_none());
        assert_eq!(fs::read_to_string(cwd.join("notes")).unwrap(), "keep");
    }
    let f = Fixture::new();
    f.admit();
    let path = PathBuf::from(f.session.cwd()).join("api");
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("scratch"), "keep").unwrap();
    assert!(f.session.attachment_advance("client").is_err());
    assert!(f.session.attachment_inspect().unwrap().allocation.is_none());
    assert_eq!(fs::read_to_string(path.join("scratch")).unwrap(), "keep");
}

#[test]
fn unrecorded_reservation_fences_crash_recovery_and_can_be_canceled() {
    let f = Fixture::new();
    let mut owner = lock(&f.session.inner);
    f.session
        .attachment_event(
            &mut owner,
            Change::Accept {
                request: Fixture::request(),
            },
        )
        .unwrap();
    drop(owner);
    assert!(
        f.session
            .attachment_advance("client")
            .unwrap_err()
            .message
            .contains("uncertain")
    );
    assert!(f.session.attachment_inspect().unwrap().allocation.is_none());
    f.session.close("client").unwrap();
    assert_eq!(
        f.session
            .attachment_inspect()
            .unwrap()
            .operation
            .unwrap()
            .phase,
        Phase::Canceled
    );
}

#[test]
fn fork_can_inspect_but_not_mutate_and_blocks_owner_close() {
    let f = Fixture::new();
    f.admit();
    let boundary = transcript(&f.session);
    let fork = f
        .manager
        .fork(
            f.session.info()["id"].as_str().unwrap(),
            &new_id(),
            boundary,
        )
        .unwrap();
    assert_eq!(
        fork.attachment_inspect().unwrap().operation,
        f.session.attachment_inspect().unwrap().operation
    );
    for result in [
        fork.attachment_admit("client", Fixture::request()),
        fork.attachment_advance("client"),
        fork.attachment_retry("client"),
        fork.attachment_cancel("client"),
    ] {
        assert!(result.unwrap_err().message.contains("owner-only"));
    }
    assert!(f.session.close("client").is_err());
    fork.close("client").unwrap();
    assert_eq!(
        f.session
            .attachment_inspect()
            .unwrap()
            .operation
            .unwrap()
            .phase,
        Phase::Accepted
    );
    f.session.close("client").unwrap();
}

#[test]
fn controller_source_revision_and_server_are_checked_before_effects() {
    let f = Fixture::new();
    f.session.claim("controller").unwrap();
    assert!(
        f.session
            .attachment_admit("other", Fixture::request())
            .is_err()
    );
    for server in [true, false] {
        let mut request = Fixture::request();
        if server {
            request.server = "other".into();
        } else {
            request.source.revision += 1;
        }
        assert!(f.session.attachment_admit("controller", request).is_err());
    }
    assert!(lock(&f.session.inner).state.attachment.is_none());
    assert!(!Path::new(&f.session.cwd()).join("api").exists());
}

#[test]
fn tool_denial_has_no_reservation_or_storage_effects() {
    let f = Fixture::new();
    transcript(&f.session);
    let session = f.session.clone();
    let call = ev_protocol::model::ToolCall {
        id: "call".into(),
        name: "volume_attach".into(),
        arguments: json!({}),
    };
    let thread = std::thread::spawn(move || {
        session.attachment_admit_tool(
            &call,
            Fixture::request(),
            &std::sync::atomic::AtomicBool::new(false),
        )
    });
    for _ in 0..1000 {
        if f.session.events().iter().any(|e| e["type"] == "approval") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    {
        let mut owner = lock(&f.session.inner);
        assert!(
            owner
                .journal
                .records
                .iter()
                .any(|e| e["type"] == "approval")
        );
        owner.decision = Some(false);
        f.session.changed.notify_all();
    }
    assert_eq!(
        thread.join().unwrap().unwrap_err().code,
        ErrorCode::Forbidden
    );
    assert!(lock(&f.session.inner).state.attachment.is_none());
    assert!(f.session.attachment_inspect().unwrap().allocation.is_none());
}

#[test]
fn concurrent_admissions_allocate_one_slot() {
    let f = Fixture::new();
    let barrier = Arc::new(std::sync::Barrier::new(3));
    let handles: Vec<_> = (0..2)
        .map(|i| {
            let session = f.session.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                let mut request = Fixture::request();
                request.operation = format!("operation-{i}");
                request.destination = format!("repo-{i}");
                barrier.wait();
                session.attachment_admit("client", request)
            })
        })
        .collect();
    barrier.wait();
    assert_eq!(
        handles.into_iter().flat_map(|h| h.join().unwrap()).count(),
        1
    );
    assert_eq!(fs::read_dir(f.session.cwd()).unwrap().count(), 1);
}

#[test]
fn restart_retains_intent_and_inspection_does_not_recover_by_fetching() {
    let f = Fixture::new();
    let accepted = f.admit();
    let allocation = f.storage_ready();
    let id = f.session.info()["id"].as_str().unwrap().to_owned();
    f.manager.shutdown().unwrap();
    let mut config = (*f.manager.config).clone();
    config.bugs = None;
    let reopened = Manager::open(config).unwrap();
    let session = reopened.get(&id).unwrap();
    assert_eq!(
        session.attachment_inspect().unwrap().operation.unwrap(),
        accepted
    );
    assert_eq!(
        session.attachment_inspect().unwrap().allocation.unwrap(),
        allocation
    );
    assert_eq!(
        session.attachment_advance("client").unwrap().phase,
        Phase::Ready
    );
    session.close("client").unwrap();
    reopened.shutdown().unwrap();
}

#[test]
fn catalog_edit_preserves_durable_snapshot_before_storage_reservation() {
    let f = Fixture::new();
    f.admit();
    let backend = f.session.attachment_backend().unwrap();
    let mut source = Fixture::request().source;
    source.revision = 2;
    source.endpoint = "https://other.invalid/replacement.git".into();
    backend
        .sources
        .mutate(
            SourceMutation::Update {
                expected_revision: 1,
                source,
            },
            true,
        )
        .unwrap();
    let allocation = run(backend.store.reserve_admitted(
        &backend.sources,
        f.session.info()["id"].as_str().unwrap(),
        Fixture::request(),
    ))
    .unwrap();
    assert_eq!(allocation.request, Fixture::request());
    f.session.close("client").unwrap();
}

#[test]
fn session_publication_failpoints_fence_effects_at_cross_journal_boundaries() {
    for phase in ["accept", "reserve", "bind", "ready"] {
        let f = Fixture::new();
        if matches!(phase, "bind" | "ready") {
            f.admit();
            f.storage_ready();
        }
        *lock(&f.session.attachment_backend().unwrap().fail_event) = Some(phase);
        let result = if matches!(phase, "accept" | "reserve") {
            f.session.attachment_admit("client", Fixture::request())
        } else {
            f.session.attachment_advance("client")
        };
        assert!(result.is_err(), "{phase}");
        assert!(lock(&f.session.inner).broken.is_some(), "{phase}");
        assert!(
            lock(&f.session.inner)
                .state
                .attachment
                .as_ref()
                .is_none_or(|op| op.phase != Phase::Ready)
        );
        assert!(f.session.attachment_advance("client").is_err(), "{phase}");
        if matches!(phase, "accept" | "reserve") {
            assert!(f.session.attachment_inspect().unwrap().allocation.is_none());
        }
        if phase == "bind" {
            assert!(!Path::new(&f.session.cwd()).join("api/file").exists());
        }
        if phase == "ready" {
            assert!(Path::new(&f.session.cwd()).join("api/file").exists());
        }
    }
}

#[test]
fn cancellation_waits_for_active_owner_work_after_durable_cancel() {
    let f = Fixture::new();
    f.admit();
    f.storage_ready();
    let work = lock(&f.session.attachment_work);
    let session = f.session.clone();
    let thread = std::thread::spawn(move || session.attachment_cancel("client"));
    for _ in 0..1000 {
        if lock(&f.session.inner)
            .state
            .attachment
            .as_ref()
            .unwrap()
            .phase
            == Phase::CancelRequested
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(
        lock(&f.session.inner)
            .state
            .attachment
            .as_ref()
            .unwrap()
            .phase,
        Phase::CancelRequested
    );
    assert!(!thread.is_finished());
    drop(work);
    assert_eq!(thread.join().unwrap().unwrap().phase, Phase::Canceled);
    assert_eq!(
        f.session
            .attachment_inspect()
            .unwrap()
            .allocation
            .unwrap()
            .phase,
        StoragePhase::Ready
    );
}

#[test]
fn tool_identity_is_invocation_bound_and_cannot_mutate_from_idle() {
    let f = Fixture::new();
    lock(&f.session.inner).state.session["settings"]["permissions"] = json!("full-access");
    let call = ev_protocol::model::ToolCall {
        id: "call".into(),
        name: "volume_attach".into(),
        arguments: json!({}),
    };
    let cancel = std::sync::atomic::AtomicBool::new(false);
    assert_eq!(
        f.session
            .attachment_admit_tool(&call, Fixture::request(), &cancel)
            .unwrap_err()
            .code,
        ErrorCode::Forbidden
    );
    transcript(&f.session);
    let admitted = f
        .session
        .attachment_admit_tool(&call, Fixture::request(), &cancel)
        .unwrap();
    assert_ne!(admitted.request.operation, Fixture::request().operation);
    assert_eq!(
        f.session
            .attachment_admit_tool(&call, Fixture::request(), &cancel)
            .unwrap(),
        admitted
    );
    let mut changed = Fixture::request();
    changed.destination = "other".into();
    assert!(
        f.session
            .attachment_admit_tool(&call, changed, &cancel)
            .is_err()
    );
}

#[test]
fn bounded_owner_worker_finishes_without_a_connected_observer() {
    let f = Fixture::new();
    f.admit();
    f.storage_ready();
    let observer = f.session.subscribe(0, "").unwrap();
    f.session.attachment_start("client").unwrap();
    drop(observer);
    let mut owner = lock(&f.session.inner);
    while f.session.attachment_running.load(Ordering::Acquire) {
        owner = f
            .session
            .changed
            .wait_timeout(owner, std::time::Duration::from_secs(5))
            .unwrap()
            .0;
    }
    assert_eq!(owner.state.attachment.as_ref().unwrap().phase, Phase::Ready);
    drop(owner);
    f.session.close("client").unwrap();
}

#[test]
fn unloaded_archived_inspection_does_not_acquire_a_writer_or_change_history() {
    let f = Fixture::new();
    f.admit();
    f.session.close("client").unwrap();
    let id = f.session.info()["id"].as_str().unwrap().to_owned();
    f.manager.shutdown().unwrap();
    let mut config = (*f.manager.config).clone();
    config.bugs = None;
    let reopened = Manager::open(config).unwrap();
    let before = fs::read(reopened.path(&id)).unwrap();
    assert!(reopened.attachment_inspect(&id).unwrap().retained);
    assert!(lock(&reopened.sessions).is_empty());
    assert_eq!(fs::read(reopened.path(&id)).unwrap(), before);
    reopened.shutdown().unwrap();
}

#[test]
fn child_cwd_in_ready_attachment_is_verified_before_and_after_restart() {
    let f = Fixture::new();
    f.admit();
    let allocation = f.storage_ready();
    f.session.attachment_advance("client").unwrap();
    fs::create_dir(allocation.attempts[0].join("src")).unwrap();
    let id = f.session.info()["id"].as_str().unwrap().to_owned();
    let root = f.session.cwd();
    for cwd in [
        root.clone(),
        format!("{root}/api"),
        format!("{root}/api/src"),
    ] {
        f.manager
            .create(
                &new_id(),
                &cwd,
                vec![],
                Settings {
                    permissions: "full-access".into(),
                    ..Settings::default()
                },
                Some(crate::Parent {
                    session: id.clone(),
                    call: "child-call".into(),
                    ..crate::Parent::default()
                }),
            )
            .unwrap();
    }
    let outside = f.root.join("outside");
    fs::create_dir(&outside).unwrap();
    symlink(&outside, Path::new(&root).join("escape")).unwrap();
    assert!(
        f.manager
            .create(
                &new_id(),
                &format!("{root}/escape"),
                vec![],
                Settings {
                    permissions: "full-access".into(),
                    ..Settings::default()
                },
                Some(crate::Parent {
                    session: id.clone(),
                    call: "child-call".into(),
                    ..crate::Parent::default()
                })
            )
            .is_err()
    );
    f.manager.shutdown().unwrap();
    let mut config = (*f.manager.config).clone();
    config.bugs = None;
    let reopened = Manager::open(config).unwrap();
    for cwd in [
        root.clone(),
        format!("{root}/api"),
        format!("{root}/api/src"),
    ] {
        reopened
            .create(
                &new_id(),
                &cwd,
                vec![],
                Settings {
                    permissions: "full-access".into(),
                    ..Settings::default()
                },
                Some(crate::Parent {
                    session: id.clone(),
                    call: "child-call".into(),
                    ..crate::Parent::default()
                }),
            )
            .unwrap();
    }
    reopened.shutdown().unwrap();
}

#[test]
fn local_child_cannot_duplicate_allocation_or_cancel_owner() {
    let f = Fixture::new();
    f.admit();
    let id = f.session.info()["id"].as_str().unwrap().to_owned();
    let child = f
        .manager
        .create(
            &new_id(),
            &f.session.cwd(),
            vec![],
            Settings {
                permissions: "full-access".into(),
                ..Settings::default()
            },
            Some(crate::Parent {
                session: id.clone(),
                call: "child-call".into(),
                ..crate::Parent::default()
            }),
        )
        .unwrap();
    assert!(child.attachment_inspect().unwrap().operation.is_some());
    for result in [
        child.attachment_admit("client", Fixture::request()),
        child.attachment_advance("client"),
        child.attachment_retry("client"),
        child.attachment_cancel("client"),
    ] {
        assert_eq!(result.unwrap_err().code, ErrorCode::Forbidden);
    }
    assert!(f.session.close("client").is_err());
    child.close("client").unwrap();
    assert_eq!(
        f.session
            .attachment_inspect()
            .unwrap()
            .operation
            .unwrap()
            .phase,
        Phase::Accepted
    );
    f.session.close("client").unwrap();
    assert!(
        f.manager
            .delete(&id)
            .unwrap_err()
            .message
            .contains("retain")
    );
}

#[test]
#[ignore = "saturates process-wide permits; run alone with --ignored"]
fn four_workers_bound_server_wide_admission_without_a_queue() {
    let f = Fixture::new();
    let mut sessions = vec![];
    for _ in 0..5 {
        let session = f
            .manager
            .create_blank(
                &new_id(),
                vec![],
                Settings {
                    permissions: "full-access".into(),
                    ..Settings::default()
                },
            )
            .unwrap();
        session
            .attachment_admit("client", Fixture::request())
            .unwrap();
        // Removal before start makes all workers finish without network access.
        sessions.push(session);
    }
    f.remove_source();
    let guards: Vec<_> = sessions
        .iter()
        .map(|session| lock(&session.attachment_work))
        .collect();
    for session in &sessions[..4] {
        session.attachment_start("client").unwrap();
    }
    assert_eq!(
        ACTIVE.load(Ordering::Acquire),
        ev_protocol::MAX_PROVISIONING
    );
    assert_eq!(
        sessions[4].attachment_start("client").unwrap_err().code,
        ErrorCode::Unavailable
    );
    assert!(!sessions[4].attachment_running.load(Ordering::Acquire));
    drop(guards);
    for session in &sessions {
        let mut owner = lock(&session.inner);
        while session.attachment_running.load(Ordering::Acquire) {
            let (next, timeout) = session
                .changed
                .wait_timeout(owner, std::time::Duration::from_secs(5))
                .unwrap();
            owner = next;
            assert!(!timeout.timed_out() || !session.attachment_running.load(Ordering::Acquire));
        }
    }
    assert_eq!(ACTIVE.load(Ordering::Acquire), 0);
}

#[test]
fn default_execution_context_rejects_a_forged_server_identity() {
    let f = Fixture::new();
    let id = f.session.info()["id"].as_str().unwrap().to_owned();
    f.manager.shutdown().unwrap();
    let mut config = (*f.manager.config).clone();
    config.bugs = None;
    config.machine = None;
    let manager = Manager::open(config).unwrap();
    let session = manager.get(&id).unwrap();
    assert_eq!(
        session
            .attachment_admit("client", Fixture::request())
            .unwrap_err()
            .code,
        ErrorCode::Invalid
    );
    assert!(session.attachment_inspect().unwrap().operation.is_none());
    let mut local = Fixture::request();
    local.server = "local".into();
    session.attachment_admit("client", local).unwrap();
    session.close("client").unwrap();
    manager.shutdown().unwrap();
}

#[test]
fn registered_workspace_tool_denial_uses_concrete_permission_pipeline() {
    use ev_tools::ToolExtension as _;
    let f = Fixture::new();
    let call = ev_protocol::model::ToolCall {
        id: "native-call".into(),
        name: "volume_attach".into(),
        arguments: json!({"source":"source","source_revision":1,"destination":"api"}),
    };
    transcript_call(&f.session, &call);
    let tools = crate::workspace_tools::WorkspaceTools(Arc::downgrade(&f.session));
    assert_eq!(tools.specs().len(), 4);
    let task = std::thread::spawn(move || {
        tools
            .execute(&call, &std::sync::atomic::AtomicBool::new(false))
            .unwrap()
    });
    for _ in 0..1000 {
        if f.session.events().iter().any(|e| e["type"] == "approval") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    {
        let mut owner = lock(&f.session.inner);
        assert!(
            owner
                .journal
                .records
                .iter()
                .any(|e| e["type"] == "approval")
        );
        owner.decision = Some(false);
        f.session.changed.notify_all();
    }
    let result = task.join().unwrap();
    assert!(result.failed);
    assert!(result.text.contains("denied"));
    assert!(f.session.attachment_inspect().unwrap().operation.is_none());
    assert!(!Path::new(&f.session.cwd()).join("api").exists());
}

#[test]
fn workspace_tools_reject_idle_and_arbitrary_target_arguments() {
    use ev_tools::ToolExtension as _;
    let f = Fixture::new();
    let tools = crate::workspace_tools::WorkspaceTools(Arc::downgrade(&f.session));
    let call = ev_protocol::model::ToolCall {
        id: "read".into(),
        name: "workspace_inspect".into(),
        arguments: json!({"session":"other","host":"other"}),
    };
    assert!(
        tools
            .execute(&call, &std::sync::atomic::AtomicBool::new(false))
            .unwrap()
            .failed
    );
    transcript_call(&f.session, &call);
    let result = tools
        .execute(&call, &std::sync::atomic::AtomicBool::new(false))
        .unwrap();
    assert!(result.failed);
    assert!(result.text.contains("unknown field"));
}

#[test]
fn native_attach_reuses_invocation_snapshot_after_source_removal() {
    use ev_tools::ToolExtension as _;
    let f = Fixture::new();
    lock(&f.session.inner).state.session["settings"]["permissions"] = json!("full-access");
    let call = ev_protocol::model::ToolCall {
        id: "snapshot-call".into(),
        name: "volume_attach".into(),
        arguments: json!({"source":"source","source_revision":1,"destination":"api"}),
    };
    transcript_call(&f.session, &call);
    let tools = crate::workspace_tools::WorkspaceTools(Arc::downgrade(&f.session));
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let first = tools.execute(&call, &cancel).unwrap();
    assert!(!first.failed, "{}", first.text);
    let submission: ev_protocol::AttachmentSubmission = serde_json::from_str(&first.text).unwrap();
    assert_ne!(submission.operation.request.operation, "snapshot-call");
    f.session.attachment_cancel("client").unwrap();
    f.remove_source();
    let repeated = tools.execute(&call, &cancel).unwrap();
    assert!(!repeated.failed, "{}", repeated.text);
    let repeated: ev_protocol::AttachmentSubmission = serde_json::from_str(&repeated.text).unwrap();
    assert_eq!(repeated.operation.request, submission.operation.request);
    assert_eq!(repeated.operation.phase, Phase::Canceled);
}
