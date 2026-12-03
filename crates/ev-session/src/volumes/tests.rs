use super::*;
use crate::{Config, fs, new_id};

mod github_issues;
mod jira;

struct Fixture {
    root: PathBuf,
    manager: Manager,
    source: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let root = std::env::temp_dir().join(format!("ev-volumes-{}", new_id()));
        fs::create_dir(&root).unwrap();
        let mut config = Config::new(root.join("sessions"));
        config.user_home = root.join("user");
        config.config_directory = root.join("config");
        config.provider = Arc::new(ev_provider::Factory {
            home: config.config_directory.clone(),
            codex_home: root.join("codex"),
            version: "test".into(),
            environment: BTreeMap::new(),
        });
        fs::create_dir_all(&config.config_directory).unwrap();
        let source = root.join("app");
        fs::create_dir(&source).unwrap();
        git(&source, &["init", "-q", "-b", "main"]);
        fs::write(source.join("README"), "one\n").unwrap();
        git(&source, &["add", "README"]);
        git(&source, &["commit", "-qm", "one"]);
        Self {
            root,
            manager: Manager::open(config).unwrap(),
            source,
        }
    }

    fn create(&self, id: &str, inputs: &Value) -> Result<Arc<Session>> {
        self.manager.create_volumes(
            json!({"id":id,"inputs":inputs,"settings":{"provider":"codex","model":"test-model","permissions":"ask"}}),
            Vec::new(),
            false,
            &CancellationToken::new(),
            &|_| {},
        )
    }

    fn close(&self, session: &Session) {
        let id = text(&session.info(), "id").to_owned();
        self.manager.archive(&id, "client", false, false).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.manager.shutdown();
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[cfg(target_os = "macos")]
#[test]
fn reclaim_waits_for_a_closed_dependents_external_drain() {
    let fixture = Fixture::new();
    let id = new_id();
    let owner = fixture.create(&id, &json!([])).unwrap();
    let cwd = cwd(&owner);
    let incarnation = text(&owner.info(), "incarnation").to_owned();
    let dependent = fixture
        .manager
        .create_raw(
            json!({
                "id": new_id(), "cwd": cwd,
                "settings":{"provider":"codex","model":"test-model","permissions":"ask"},
            }),
            vec![],
        )
        .unwrap();
    let request = || ev_protocol::ArchiveRequest {
        reclaim_volume: true,
        force: true,
        expected_incarnation: Some(incarnation.clone()),
        ..Default::default()
    };
    fixture
        .manager
        .archive_loaded(&dependent, "client", Default::default(), |session| {
            assert!(session.is_closed());
            let refused = fixture
                .manager
                .archive_with(&id, "client", request())
                .unwrap_err();
            assert!(refused.message.contains(&dependent.id()), "{refused}");
            assert!(cwd.is_dir());
        })
        .unwrap();
    fixture
        .manager
        .archive_with(&id, "client", request())
        .unwrap();
    assert!(!cwd.try_exists().unwrap());
}

#[cfg(target_os = "macos")]
#[test]
fn reclaim_requires_an_exact_incarnation_and_consistent_intent() {
    for (pin, keep, review) in [
        (false, false, None),
        (true, true, Some(json!({"summary":"keep"}))),
    ] {
        let fixture = Fixture::new();
        let id = new_id();
        let session = fixture.create(&id, &json!([])).unwrap();
        let request = ev_protocol::ArchiveRequest {
            reclaim_volume: true,
            force: true,
            expected_incarnation: pin.then(|| text(&session.info(), "incarnation").to_owned()),
            keep_workspace: keep,
            review,
            ..Default::default()
        };
        let error = fixture
            .manager
            .archive_with(&id, "client", request)
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Invalid);
        assert!(!session.is_closed());
        assert!(cwd(&session).is_dir());
    }
}

#[cfg(target_os = "macos")]
#[test]
fn keep_finalizes_dirty_archive_before_retirement() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture
        .create(
            &id,
            &json!([{"name":"code","repository":fixture.source,"branch":"main"}]),
        )
        .unwrap();
    let incarnation = text(&session.info(), "incarnation").to_owned();
    let extra = cwd(&session).join("code/local");
    fs::write(&extra, b"keep me").unwrap();
    let request = ev_protocol::ArchiveRequest {
        reclaim_volume: true,
        expected_incarnation: Some(incarnation.clone()),
        ..Default::default()
    };
    assert!(
        fixture
            .manager
            .archive_with(&id, "client", request)
            .is_err()
    );
    assert!(fixture.manager.keep_volume_reclaim(&id, &new_id()).is_err());
    fixture
        .manager
        .keep_volume_reclaim(&id, &incarnation)
        .unwrap();
    assert!(
        fixture
            .manager
            .retry_volume_reclaim(&id, &incarnation)
            .is_err()
    );
    assert_eq!(fs::read(extra).unwrap(), b"keep me");
    let snapshot = fixture.manager.list().unwrap();
    assert_eq!(
        snapshot.iter().find(|v| text(v, "id") == id).unwrap()["archive"]["reclaim_phase"],
        "retained"
    );
}

#[cfg(target_os = "macos")]
#[test]
fn reclaim_inspection_fences_only_matching_session_admissions() {
    use std::sync::mpsc;
    use std::time::Duration;

    let fixture = Fixture::new();
    let owner = fixture
        .create(
            &new_id(),
            &json!([{"name":"code","repository":fixture.source,"branch":"main"}]),
        )
        .unwrap();
    let id = owner.id();
    let path = cwd(&owner);
    let alias = fixture.root.join("alias");
    std::os::unix::fs::symlink(&path, &alias).unwrap();
    let (entered, wait) = mpsc::channel();
    let (release, pause) = mpsc::channel();
    let pause = std::sync::Mutex::new(pause);
    *lock(&fixture.manager.reclaim_inspection_hook) = Some(Arc::new(move || {
        entered.send(()).unwrap();
        lock(&pause).recv_timeout(Duration::from_secs(10)).unwrap();
    }));
    let archive = ev_protocol::ArchiveRequest {
        reclaim_volume: true,
        expected_incarnation: Some(text(&owner.info(), "incarnation").to_owned()),
        ..Default::default()
    };
    std::thread::scope(|scope| {
        let archiving = scope.spawn(|| fixture.manager.archive_with(&id, "client", archive));
        wait.recv_timeout(Duration::from_secs(5)).unwrap();
        let (done, results) = mpsc::channel();
        let (manager, source, path, alias) = (&fixture.manager, &fixture.source, &path, &alias);
        scope.spawn(move || {
            let create = |cwd: &Path| {
                manager.create_raw(
                    json!({"id": new_id(), "cwd":cwd,
                "settings":{"provider":"codex","model":"test-model","permissions":"ask"}}),
                    vec![],
                )
            };
            let unrelated = create(source).is_ok();
            let direct = create(path).err().map(|error| error.code);
            let via_alias = create(alias).err().map(|error| error.code);
            done.send((unrelated, direct, via_alias)).unwrap();
        });
        let observed = results.recv_timeout(Duration::from_secs(5));
        release.send(()).unwrap();
        assert_eq!(
            observed.unwrap(),
            (true, Some(ErrorCode::Conflict), Some(ErrorCode::Conflict))
        );
        archiving.join().unwrap().unwrap();
    });
    assert!(!path.try_exists().unwrap());
}

#[cfg(target_os = "macos")]
#[test]
fn clean_reclaim_retry_preserves_unverified_work() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture
        .create(
            &id,
            &json!([{"name":"code","repository":fixture.source,"branch":"main"}]),
        )
        .unwrap();
    let cwd = cwd(&session);
    let incarnation = text(&session.info(), "incarnation").to_owned();
    let extra = cwd.join("code/local");
    fs::write(&extra, b"local work").unwrap();
    let request = ev_protocol::ArchiveRequest {
        reclaim_volume: true,
        expected_incarnation: Some(incarnation.clone()),
        ..Default::default()
    };
    assert!(
        fixture
            .manager
            .archive_with(&id, "client", request)
            .is_err()
    );
    assert_eq!(fs::read(&extra).unwrap(), b"local work");
    assert!(
        fixture
            .manager
            .retry_volume_reclaim(&id, &incarnation)
            .is_err()
    );
    assert_eq!(fs::read(&extra).unwrap(), b"local work");
    fs::remove_file(extra).unwrap();
    fixture
        .manager
        .retry_volume_reclaim(&id, &incarnation)
        .unwrap();
    assert!(!cwd.try_exists().unwrap());
}

#[cfg(target_os = "macos")]
#[test]
fn explicit_discard_completes_a_dirty_pending_archive() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture
        .create(
            &id,
            &json!([{"name":"code","repository":fixture.source,"branch":"main"}]),
        )
        .unwrap();
    let incarnation = text(&session.info(), "incarnation").to_owned();
    let path = cwd(&session);
    let extra = path.join("code/dirty");
    fs::write(&extra, b"local work").unwrap();
    let request = ev_protocol::ArchiveRequest {
        reclaim_volume: true,
        expected_incarnation: Some(incarnation.clone()),
        ..Default::default()
    };
    assert!(
        fixture
            .manager
            .archive_with(&id, "client", request)
            .is_err()
    );
    assert!(
        fixture
            .manager
            .retry_volume_reclaim(&id, &incarnation)
            .is_err()
    );
    assert!(
        fixture
            .manager
            .resume_volume_reclaim(&id, &new_id(), true)
            .is_err()
    );
    assert_eq!(fs::read(&extra).unwrap(), b"local work");
    fixture
        .manager
        .resume_volume_reclaim(&id, &incarnation, true)
        .unwrap();
    assert!(!path.try_exists().unwrap());
    // The previous server knows these phases and can replay the history.
    let history = fs::read_to_string(fixture.manager.path(&id)).unwrap();
    let phases: Vec<_> = history
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .filter_map(|event| {
            event["archive"]["reclaim_phase"]
                .as_str()
                .map(str::to_owned)
        })
        .collect();
    assert_eq!(phases, ["armed", "retired", "reclaimed"]);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn cleanup_writer_recovers_only_its_exact_settled_fence() {
    use crate::archive_reclaim::{Phase, ReclaimLog};

    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create(&id, &json!([])).unwrap();
    let ready = durable_ready(&session);
    let binding = &ready["creation_ownership"];
    let incarnation = text(binding, "incarnation");
    assert!(!incarnation.is_empty());
    let path = fixture.manager.path(&id);
    let cwd = PathBuf::from(text(binding, "path"));
    fs::write(cwd.join("sentinel"), b"remove me").unwrap();
    let store = fixture.manager.volume_store().unwrap();
    let config = (*fixture.manager.config).clone();
    let payload = b"retained attachment";
    let digest = format!("{:x}", <sha2::Sha256 as sha2::Digest>::digest(payload));
    let blobs = session.blob_directory();
    fs::create_dir(&blobs).unwrap();
    fs::write(blobs.join(&digest), payload).unwrap();
    drop(session);
    fixture.manager.shutdown().unwrap();
    let mut bytes = fs::read(&path).unwrap();
    let seq = bytes.split(|b| *b == b'\n').count();
    let close = json!({"seq":seq,"time":"2026-01-01T00:00:00Z","type":"close",
        "close":{"archive":{"expected_turn":"","keep_workspace":{"version":1,"binding":binding}}}});
    let armed = json!({"seq":seq + 1,"time":close["time"],"type":"archive",
        "archive":{"reclaim_phase":"armed","complete":false}});
    bytes.extend_from_slice(format!("{close}\n{armed}\n{{\"type\":").as_bytes());
    fs::write(&path, &bytes).unwrap();

    assert!(crate::open_journal(&path, || panic!("ordinary writer repaired a fence")).is_err());
    assert!(ReclaimLog::open(&path, &id, &new_id()).is_err());
    assert_eq!(fs::read(&path).unwrap(), bytes);
    let mut cleanup = ReclaimLog::open(&path, &id, incarnation).unwrap();
    assert!(cleanup.append(Phase::Reclaimed).is_err());
    assert!(
        cleanup
            .drive(&store, |point| {
                assert_eq!(point, "retired");
                Err(crate::SessionError::conflict(
                    "interrupted after retirement",
                ))
            })
            .is_err()
    );
    drop(cleanup);
    assert!(!cwd.try_exists().unwrap());
    let tombstone = cwd.ancestors().nth(3).unwrap().join("dead").join(format!(
        "reclaim-v1-{}-{}",
        text(binding, "handle"),
        text(binding, "generation")
    ));
    assert_eq!(
        fs::read(tombstone.join("data/sentinel")).unwrap(),
        b"remove me"
    );
    let restarted = Manager::open(config).unwrap();
    assert_eq!(restarted.stored_blob(&id, &digest).unwrap(), payload);
    assert!(
        tombstone.is_dir(),
        "generic startup sweep removed the tombstone"
    );
    assert!(restarted.retry_volume_reclaim(&id, &new_id()).is_err());
    assert!(restarted.keep_volume_reclaim(&id, incarnation).is_err());
    assert!(restarted.delete(&id).is_err());
    assert!(tombstone.is_dir());
    if cfg!(target_os = "linux") {
        let before = fs::read(&path).unwrap();
        for error in [
            restarted
                .resume_volume_reclaim(&id, incarnation, true)
                .unwrap_err(),
            restarted
                .retry_volume_reclaim(&id, incarnation)
                .unwrap_err(),
            restarted
                .queue_retired_reclaim(&id, incarnation)
                .unwrap_err(),
        ] {
            assert!(
                error
                    .to_string()
                    .contains("guarded volume reclaim is unsupported")
            );
        }
        assert_eq!(fs::read(&path).unwrap(), before);
        assert_eq!(
            fs::read(tombstone.join("data/sentinel")).unwrap(),
            b"remove me"
        );
        restarted.shutdown().unwrap();
        return;
    }
    restarted
        .queue_retired_reclaim(&id, incarnation)
        .unwrap()
        .recv_timeout(std::time::Duration::from_secs(10))
        .unwrap()
        .unwrap();
    restarted.retry_volume_reclaim(&id, incarnation).unwrap();
    assert!(!tombstone.try_exists().unwrap());
    assert!(!cwd.try_exists().unwrap());
    assert_eq!(restarted.stored_blob(&id, &digest).unwrap(), payload);
    assert!(ReclaimLog::open(&path, &id, incarnation).is_err());
    assert!(crate::open_journal(&path, || {}).is_err());
    let replacement = store
        .create(&ev_store::volume::Spec {
            handle: text(binding, "handle").to_owned(),
            labels: Default::default(),
        })
        .unwrap();
    fs::write(replacement.path.join("replacement"), b"keep me").unwrap();
    restarted.delete(&id).unwrap();
    restarted.delete(&id).unwrap();
    assert!(!path.try_exists().unwrap());
    assert!(!blobs.try_exists().unwrap());
    assert_eq!(
        fs::read(replacement.path.join("replacement")).unwrap(),
        b"keep me"
    );
    restarted.shutdown().unwrap();
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn fenced_stored_blob_never_opens_writer_or_publishes() {
    use sha2::{Digest, Sha256};
    use std::sync::atomic::Ordering::Relaxed;

    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create(&id, &json!([])).unwrap();
    let ready = durable_ready(&session);
    let binding = &ready["creation_ownership"];
    assert!(binding.is_object());
    let config = (*fixture.manager.config).clone();
    let path = fixture.manager.path(&id);
    let bytes = b"stored bytes";
    let reference = format!("{:x}", Sha256::digest(bytes));
    let blobs = session.blob_directory();
    fs::create_dir(&blobs).unwrap();
    fs::write(blobs.join(&reference), bytes).unwrap();
    drop(session);
    fixture.manager.shutdown().unwrap();
    let mut journal = fs::read(&path).unwrap();
    let seq = journal.split(|b| *b == b'\n').count();
    let close = json!({"seq":seq,"time":"2026-01-01T00:00:00Z","type":"close",
        "close":{"archive":{"expected_turn":"","keep_workspace":{"version":1,"binding":binding}}}});
    let armed = json!({"seq":seq + 1,"time":close["time"],"type":"archive",
        "archive":{"reclaim_phase":"armed","complete":false}});
    journal.extend_from_slice(format!("{close}\n{armed}\n{{\"type\":").as_bytes());
    fs::write(&path, &journal).unwrap();
    let manager = Manager::open(config).unwrap();
    let folds = assert_blob_proof_cache(&manager, &id, &reference, bytes, &path, &blobs, &journal);

    // Replace the journal with an independently bound incarnation at the same ID.
    let old_incarnation = binding["incarnation"].as_str().unwrap();
    let new_incarnation = new_id();
    let replacement = String::from_utf8(journal)
        .unwrap()
        .replace(old_incarnation, &new_incarnation)
        .into_bytes();
    let temporary = path.with_extension("replacement");
    fs::write(&temporary, &replacement).unwrap();
    fs::rename(temporary, &path).unwrap();
    assert_eq!(manager.stored_blob(&id, &reference).unwrap(), bytes);
    assert_eq!(folds.load(Relaxed), 5);
    let mut journal = replacement;
    let mut close = close;
    close["close"]["archive"]["keep_workspace"]["binding"]["incarnation"] = json!(new_incarnation);

    let unrelated = b"unrelated attachment";
    let second = format!("{:x}", Sha256::digest(unrelated));
    fs::write(blobs.join(&second), unrelated).unwrap();
    let mtime = fs::metadata(&path).unwrap().modified().unwrap();
    let bogus = String::from_utf8(journal.clone())
        .unwrap()
        .replace("\"armed\"", "\"bogus\"");
    assert_eq!(bogus.len(), journal.len());
    assert_ne!(bogus.as_bytes(), journal);
    fs::write(&path, &bogus).unwrap();
    fs::File::open(&path).unwrap().set_modified(mtime).unwrap();
    assert_eq!(fs::metadata(&path).unwrap().modified().unwrap(), mtime);
    assert!(manager.stored_blob(&id, &reference).is_err());
    assert_eq!(folds.load(Relaxed), 6);
    assert_eq!(fs::read(&path).unwrap(), bogus.as_bytes());
    fs::write(&path, &journal).unwrap();
    assert_eq!(manager.stored_blob(&id, &second).unwrap(), unrelated);
    assert_eq!(folds.load(Relaxed), 6);
    assert!(manager.loaded(&id).is_none());

    let staged = path.with_extension("staged");
    fs::write(&staged, &journal).unwrap();
    *crate::lock(&manager.dormancy.hook) = Some(Arc::new({
        let path = path.clone();
        move |_, step| {
            assert_ne!(step, "managed writer open");
            if step == "fenced attachment opened" {
                fs::rename(&staged, &path).unwrap();
            }
        }
    }));
    let error = manager.stored_blob(&id, &second).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("journal changed during attachment classification")
    );
    assert_eq!(fs::read(&path).unwrap(), journal);
    assert_eq!(fs::read(blobs.join(&second)).unwrap(), unrelated);
    assert!(manager.loaded(&id).is_none());

    assert_blob_delete_reservation(&manager, &id, &reference, bytes, &path, &blobs, &journal);

    // A complete illegal record cannot be ignored like the torn tail.
    journal.truncate(journal.len() - b"{\"type\":".len());
    let mut duplicate = close;
    duplicate["seq"] = json!(seq + 2);
    journal.extend_from_slice(format!("{duplicate}\n").as_bytes());
    fs::write(&path, &journal).unwrap();
    let error = manager.stored_blob(&id, &reference).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("archive reclaim receipt cannot be replaced")
    );
    assert!(manager.loaded(&id).is_none());
    assert_eq!(fs::read(&path).unwrap(), journal);
    manager.shutdown().unwrap();
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn assert_blob_proof_cache(
    manager: &Manager,
    id: &str,
    reference: &str,
    bytes: &[u8],
    path: &std::path::Path,
    blobs: &std::path::Path,
    journal: &[u8],
) -> Arc<std::sync::atomic::AtomicUsize> {
    use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

    let hashes = Arc::new(AtomicUsize::new(0));
    let folds = Arc::new(AtomicUsize::new(0));
    *crate::lock(&manager.dormancy.hook) = Some(Arc::new({
        let (hashes, folds) = (hashes.clone(), folds.clone());
        move |_, step| {
            assert_ne!(step, "managed writer open");
            match step {
                "blob proof hashed" => {
                    hashes.fetch_add(1, Relaxed);
                }
                "blob proof fold" => {
                    folds.fetch_add(1, Relaxed);
                }
                _ => {}
            }
        }
    }));
    std::thread::scope(|scope| {
        let workers: Vec<_> = (0..8)
            .map(|_| scope.spawn(|| manager.stored_blob(id, reference)))
            .collect();
        for read in workers {
            assert_eq!(read.join().unwrap().unwrap(), bytes);
        }
    });
    assert_eq!(hashes.load(Relaxed), 8);
    assert_eq!(folds.load(Relaxed), 1);
    assert!(manager.loaded(id).is_none());
    assert_eq!(fs::read(path).unwrap(), journal);
    assert_eq!(fs::read(blobs.join(reference)).unwrap(), bytes);

    // A changed suffix forces a verified reread. Move the journal between
    // passes and prove neither the first hash nor the new bytes are cached.
    let mut changed = journal.to_vec();
    changed.push(b' ');
    fs::write(path, &changed).unwrap();
    *crate::lock(&manager.dormancy.hook) = Some(Arc::new({
        let (path, journal) = (path.to_path_buf(), journal.to_vec());
        move |_, step| {
            assert_ne!(step, "managed writer open");
            assert_ne!(step, "blob proof fold");
            if step == "blob proof reread" {
                fs::write(&path, &journal).unwrap();
            }
        }
    }));
    let error = manager.stored_blob(id, reference).unwrap_err();
    assert!(
        error
            .to_string()
            .contains("journal changed during attachment classification")
    );
    assert_eq!(fs::read(path).unwrap(), journal);
    *crate::lock(&manager.dormancy.hook) = Some(Arc::new({
        let folds = folds.clone();
        move |_, step| {
            assert_ne!(step, "managed writer open");
            if step == "blob proof fold" {
                folds.fetch_add(1, Relaxed);
            }
        }
    }));
    assert_eq!(manager.stored_blob(id, reference).unwrap(), bytes);
    assert_eq!(folds.load(Relaxed), 1);
    fs::write(path, &changed).unwrap();
    assert_eq!(manager.stored_blob(id, reference).unwrap(), bytes);
    assert_eq!(folds.load(Relaxed), 2);
    crate::lock(&manager.blob_proofs).evict_for_test();
    assert_eq!(manager.stored_blob(id, reference).unwrap(), bytes);
    assert_eq!(folds.load(Relaxed), 3);
    let other = Manager::open((*manager.config).clone()).unwrap();
    *crate::lock(&other.dormancy.hook) = crate::lock(&manager.dormancy.hook).clone();
    assert_eq!(other.stored_blob(id, reference).unwrap(), bytes);
    assert_eq!(folds.load(Relaxed), 4);
    other.shutdown().unwrap();
    folds
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn assert_blob_delete_reservation(
    manager: &Manager,
    id: &str,
    reference: &str,
    bytes: &[u8],
    path: &std::path::Path,
    blobs: &std::path::Path,
    journal: &[u8],
) {
    // Delete waits on this cold read's reservation, then refuses the receipt.
    let reserved = Arc::new(std::sync::Barrier::new(2));
    let resume = Arc::new(std::sync::Barrier::new(2));
    *crate::lock(&manager.dormancy.hook) = Some(Arc::new({
        let (reserved, resume) = (reserved.clone(), resume.clone());
        move |_, step| {
            if step == "blob reserved" {
                reserved.wait();
                resume.wait();
            }
        }
    }));
    std::thread::scope(|scope| {
        let read = scope.spawn(|| manager.stored_blob(id, reference));
        reserved.wait();
        let delete = scope.spawn(|| manager.delete(id));
        let waiting = manager.operations.wait_for_admission_waiter(id);
        resume.wait();
        assert!(waiting);
        assert_eq!(read.join().unwrap().unwrap(), bytes);
        assert_eq!(
            delete.join().unwrap().unwrap_err().reason,
            Some("archive_reclaim_disabled")
        );
    });
    *crate::lock(&manager.dormancy.hook) = Some(Arc::new(|_, step| {
        assert_ne!(step, "managed writer open");
    }));
    assert!(manager.loaded(id).is_none());
    assert_eq!(fs::read(path).unwrap(), journal);
    assert_eq!(fs::read(blobs.join(reference)).unwrap(), bytes);
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn creation_ownership_survives_reopening_a_non_git_workspace() {
    let fixture = Fixture::new();
    let input = std::env::temp_dir().join(format!("ev-plain-{}", new_id()));
    fs::create_dir(&input).unwrap();
    fs::write(input.join("large"), vec![0; 8 * 1024 * 1024]).unwrap();
    let id = new_id();
    let session = fixture
        .create(&id, &json!([{"name":"plain","directory":input}]))
        .unwrap();
    assert!(fixture.manager.confirms_volume_creation(&session));
    let mut info = session.event(1).unwrap()["session"].clone();
    let mut ready = durable_ready(&session);
    let binding = serde_json::from_value(ready["creation_ownership"].clone()).unwrap();
    assert!(creation_matches_session(&binding, &info, &ready));
    let original_cwd = info["cwd"].clone();
    info["cwd"] = json!("/other");
    assert!(!creation_matches_session(&binding, &info, &ready));
    info["cwd"] = original_cwd;
    ready["path"] = json!("/other");
    assert!(!creation_matches_session(&binding, &info, &ready));
    info["cwd"] = ready["path"].clone();
    assert!(!creation_matches_session(&binding, &info, &ready));
    assert_eq!(
        fs::metadata(cwd(&session).join("plain/large"))
            .unwrap()
            .len(),
        8 * 1024 * 1024
    );
    let mut config = (*fixture.manager.config).clone();
    config.bugs = None;
    drop(session);
    fixture.manager.shutdown().unwrap();
    let reopened = Manager::open(config).unwrap();
    let session = reopened.get(&id).unwrap();
    let ready = durable_ready(&session);
    let record = &ready["creation_ownership"];
    let header = private_volume_metadata(&session);
    assert!(record.is_object());
    assert_eq!(record, &header["creation_ownership"]);
    assert_eq!(record["session_id"], id);
    assert_eq!(
        record["incarnation"],
        session.event(1).unwrap()["session"]["incarnation"]
    );
    assert_eq!(record["handle"], header["handle"]);
    assert_eq!(record["path"], ready["path"]);
    let generation = record["generation"].as_str().unwrap().as_bytes();
    assert_eq!(generation.len(), 32);
    let mut raw = [0; 32];
    let len = rustix::fs::fgetxattr(
        std::fs::File::open(cwd(&session)).unwrap(),
        "user.ev.creation-ownership",
        &mut raw[..],
    )
    .unwrap();
    assert_eq!(&raw[..len], generation);
    assert!(reopened.confirms_volume_creation(&session));
    assert!(lock(&session.inner).state.workspace_ready());
    reopened.shutdown().unwrap();
    fs::remove_dir_all(input).unwrap();
}

fn durable_ready(session: &Session) -> Value {
    session
        .events()
        .into_iter()
        .find(|event| event["type"] == "workspace_ready")
        .unwrap()["workspace_ready"]
        .clone()
}

fn private_volume_metadata(session: &Session) -> Value {
    let bytes = fs::read(cwd(session).parent().unwrap().join("volume.json")).unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

type PublishHook = Box<dyn FnOnce(&Path)>;

thread_local! {
    pub(super) static BEFORE_PUBLISH: std::cell::Cell<Option<PublishHook>> = const { std::cell::Cell::new(None) };
    pub(super) static INTERRUPT_AFTER_PUBLISH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[test]
fn creation_ownership_is_not_recovered_after_interrupted_publication() {
    let fixture = Fixture::new();
    let input = std::env::temp_dir().join(format!("ev-plain-{}", new_id()));
    fs::create_dir(&input).unwrap();
    let inputs = json!([{"name":"plain","directory":input}]);
    let id = new_id();
    INTERRUPT_AFTER_PUBLISH.with(|flag| flag.set(true));
    let error = fixture
        .create(&id, &inputs)
        .err()
        .expect("injected failure");
    assert!(error.to_string().contains("interrupted after publish"));
    let session = fixture.manager.get(&id).unwrap();
    assert!(cwd(&session).exists());
    assert!(!fixture.manager.confirms_volume_creation(&session));
    drop(session);
    let mut config = (*fixture.manager.config).clone();
    config.bugs = None;
    fixture.manager.shutdown().unwrap();
    let reopened = Manager::open(config).unwrap();
    let session = reopened.create_volumes(
        json!({"id":id,"inputs":inputs,"settings":{"provider":"codex","model":"test-model","permissions":"ask"}}),
        Vec::new(), false, &CancellationToken::new(), &|_| {},
    ).unwrap();
    assert!(lock(&session.inner).state.workspace_ready());
    assert!(!reopened.confirms_volume_creation(&session));
    reopened.shutdown().unwrap();
    fs::remove_dir_all(input).unwrap();
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn creation_ownership_denied_by_filesystem_still_replays_and_reuses() {
    use rustix::{
        fs::{XattrFlags, fsetxattr},
        io::Errno,
    };
    use std::os::unix::fs::PermissionsExt;

    if rustix::process::geteuid().is_root() {
        eprintln!("skipping xattr permission regression: run as an unprivileged user");
        return;
    }
    let fixture = Fixture::new();
    let id = new_id();
    let inputs = json!([]);
    BEFORE_PUBLISH.with(|hook| {
        hook.set(Some(Box::new(|data| {
            fs::set_permissions(data, fs::Permissions::from_mode(0o500)).unwrap();
            let fd = std::fs::File::open(data).unwrap();
            let error = fsetxattr(
                fd,
                "user.ev.creation-ownership",
                b"probe",
                XattrFlags::CREATE,
            )
            .unwrap_err();
            assert!(
                matches!(error, Errno::ACCESS | Errno::PERM),
                "unexpected xattr refusal: {error}"
            );
        })));
    });
    let session = fixture.create(&id, &inputs).unwrap();
    assert!(BEFORE_PUBLISH.with(|hook| hook.take().is_none()));
    let check = |manager: &Manager, session: &Session| {
        assert!(lock(&session.inner).state.workspace_ready());
        assert!(durable_ready(session).get("creation_ownership").is_none());
        assert!(
            private_volume_metadata(session)
                .get("creation_ownership")
                .is_none()
        );
        assert!(!manager.confirms_volume_creation(session));
    };
    check(&fixture.manager, &session);
    // Make the published directory writable before retry to show that reuse
    // cannot add ownership even after the original refusal is gone.
    fs::set_permissions(cwd(&session), fs::Permissions::from_mode(0o700)).unwrap();
    let mut config = (*fixture.manager.config).clone();
    config.bugs = None;
    drop(session);
    fixture.manager.shutdown().unwrap();
    let reopened = Manager::open(config).unwrap();
    check(&reopened, &reopened.get(&id).unwrap());
    let session = reopened.create_volumes(
        json!({"id":id,"inputs":inputs,"settings":{"provider":"codex","model":"test-model","permissions":"ask"}}),
        Vec::new(), false, &CancellationToken::new(), &|_| {},
    ).unwrap();
    check(&reopened, &session);
    reopened.shutdown().unwrap();
}

fn git(directory: &Path, args: &[&str]) -> String {
    let output = std::process::Command::new("git")
        .current_dir(directory)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "fixture")
        .env("GIT_AUTHOR_EMAIL", "fixture@example.invalid")
        .env("GIT_COMMITTER_NAME", "fixture")
        .env("GIT_COMMITTER_EMAIL", "fixture@example.invalid")
        .stdin(std::process::Stdio::null())
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn cwd(session: &Session) -> PathBuf {
    PathBuf::from(text(&lock(&session.inner).state.session, "cwd"))
}

fn header(session: &Session) -> SessionVolume {
    serde_json::from_value(lock(&session.inner).state.session["volume"].clone()).unwrap()
}

#[test]
fn invalid_project_destination_never_resolves_or_materializes_inputs() {
    let fixture = Fixture::new();
    let project = ev_protocol::WorkProject {
        archived: true,
        id: new_id(),
        name: "Archived".into(),
        description: None,
    };
    fixture
        .manager
        .work_projects()
        .unwrap()
        .put(project.clone(), None)
        .unwrap();
    assert!(!fixture.root.join("managed").exists());
    for destination in [new_id(), project.id] {
        let result = fixture.manager.create_volumes(
            json!({"id":new_id(),"project_id":destination,"inputs":[{"name":"app","repository":fixture.source,"branch":"main"}],"settings":{"provider":"codex","model":"test-model","permissions":"ask"}}),
            Vec::new(), false, &CancellationToken::new(), &|_| panic!("invalid placement must never provision"),
        );
        assert!(result.is_err());
        assert!(
            !fixture.root.join("managed").exists(),
            "invalid destination must refuse before invoking the input provisioner"
        );
        assert_eq!(fixture.manager.list().unwrap(), [] as [Value; 0]);
    }
}

#[test]
fn new_root_inputs_are_refused_before_any_acquisition() {
    let fixture = Fixture::new();
    let missing = fixture.root.join("missing");
    for input in [
        json!({"name":".","repository":missing,"branch":"main"}),
        json!({"name":".","directory":missing}),
        json!({"name":".","volume":new_id()}),
    ] {
        let id = new_id();
        let error = fixture
            .manager
            .create_volumes(
                json!({"id":id,"inputs":[input],"settings":{"provider":"codex","model":"test-model","permissions":"ask"}}),
                Vec::new(), false, &CancellationToken::new(),
                &|_| panic!("invalid input must not compose"),
            )
            .err()
            .unwrap();
        assert!(
            error.to_string().contains("named subdirectories"),
            "{error}"
        );
        assert!(!fixture.manager.path(&id).exists());
        assert!(!fixture.root.join("managed").exists());
        assert_eq!(
            fixture.manager.volume_store().unwrap().list().unwrap(),
            Vec::<Volume>::new()
        );
    }
    let error = fixture
        .create(
            &new_id(),
            &json!([
                {"name":"valid","repository":fixture.source,"branch":"main"},
                {"name":".","volume":new_id()}
            ]),
        )
        .err()
        .unwrap();
    assert!(
        error.to_string().contains("named subdirectories"),
        "{error}"
    );
    assert!(!fixture.root.join("managed").exists());
    assert_eq!(fixture.manager.list().unwrap(), Vec::<Value>::new());
}

#[test]
fn historical_root_requests_finish_and_retry_without_resetting_files() {
    let mut fixture = Fixture::new();
    let base = fixture
        .manager
        .volume_store()
        .unwrap()
        .create(&Spec {
            handle: Volumes::new_handle().unwrap(),
            labels: BTreeMap::new(),
        })
        .unwrap();
    fs::write(base.path.join("README"), "one\n").unwrap();
    let directory = std::env::temp_dir().join(format!("ev-legacy-input-{}", new_id()));
    fs::create_dir(&directory).unwrap();
    fs::write(directory.join("README"), "one\n").unwrap();
    for mut input in [
        json!({"name":"legacy","repository":fixture.source,"branch":"main"}),
        json!({"name":"legacy","directory":directory}),
        json!({"name":"legacy","volume":base.handle}),
    ] {
        let named: Vec<VolumeInput> = serde_json::from_value(json!([input])).unwrap();
        let mut resolved = fixture
            .manager
            .resolve_inputs(&named, &CancellationToken::new())
            .unwrap();
        resolved[0].name = ".".into();
        input["name"] = json!(".");
        let id = new_id();
        let raw = json!({"id":id,"inputs":[input],"settings":{"provider":"codex","model":"test-model","permissions":"ask"}});
        let request: Request = serde_json::from_value(raw.clone()).unwrap();
        let handle = Volumes::new_handle().unwrap();
        let path = fixture.manager.volume_store().unwrap().path(&handle);
        let volume = SessionVolume {
            handle,
            request_hash: request.identity_hash(false).unwrap(),
            inputs: resolved,
        };
        fixture.manager.create_raw(json!({"id":id,"cwd":path,"settings":fixture.manager.project_settings(&request.settings).unwrap(),"volume":volume}), Vec::new()).unwrap();
        if raw["inputs"][0].get("directory").is_some() {
            let moved = directory.with_extension("unavailable");
            fs::rename(&directory, &moved).unwrap();
            assert!(fixture.create(&id, &raw["inputs"]).is_err());
            assert!(!lock(&fixture.manager.get(&id).unwrap().inner).saving);
            fs::rename(moved, &directory).unwrap();
        }
        let session = fixture.create(&id, &raw["inputs"]).unwrap();
        assert_eq!(cwd(&session), path);
        assert_eq!(fs::read_to_string(path.join("README")).unwrap(), "one\n");
        if raw["inputs"][0].get("repository").is_some() {
            fs::remove_dir_all(&fixture.source).unwrap();
        }
        if raw["inputs"][0].get("volume").is_some() {
            fixture
                .manager
                .volume_store()
                .unwrap()
                .destroy(&base.handle)
                .unwrap();
        }
        fs::write(path.join("README"), "edited").unwrap();
        let expected = header(&session);
        drop(session);
        let mut config = (*fixture.manager.config).clone();
        config.bugs = None;
        fixture.manager.shutdown().unwrap();
        fixture.manager = Manager::open(config).unwrap();
        let retried = fixture.create(&id, &raw["inputs"]).unwrap();
        assert_eq!(header(&retried), expected);
        assert_eq!(fs::read_to_string(path.join("README")).unwrap(), "edited");
        assert!(fixture.create(&new_id(), &raw["inputs"]).is_err());
    }
    fs::remove_dir_all(directory).unwrap();
}

#[test]
fn uppercase_commit_pins_are_refused_before_acquisition() {
    let fixture = Fixture::new();
    for commit in ["A".repeat(40), "aA".repeat(20)] {
        let error = fixture.create(&new_id(), &json!([{"name":"app","repository":fixture.source,"branch":"main","commit":commit}])).err().unwrap();
        assert!(
            error.to_string().contains("lowercase hexadecimal"),
            "{error}"
        );
        assert!(!fixture.root.join("managed").exists());
        assert_eq!(fixture.manager.list().unwrap(), Vec::<Value>::new());
    }
}

#[test]
fn explicit_git_targets_are_part_of_retry_identity() {
    let fixture = Fixture::new();
    let inputs = json!([{"name":"api","repository":fixture.source,"branch":"main"}]);
    let id = new_id();
    let session = fixture.create(&id, &inputs).unwrap();
    assert!(Arc::ptr_eq(
        &session,
        &fixture.create(&id, &inputs).unwrap()
    ));
    for field in ["repository", "branch", "commit"] {
        let mut changed = inputs.clone();
        changed[0][field] = json!("different");
        let error = fixture.create(&id, &changed).err().unwrap();
        assert!(error.to_string().contains("different request"), "{error}");
    }
    // a new request uses the explicit source, without a settings catalog.
    assert!(
        !fixture
            .manager
            .config
            .config_directory
            .join("settings.json")
            .exists()
    );
    assert!(fixture.create(&new_id(), &inputs).is_ok());
}

#[test]
fn sessions_from_one_version_share_its_volume_and_write_independently() {
    let fixture = Fixture::new();
    let (a, b) = (new_id(), new_id());
    let one = fixture
        .create(
            &a,
            &json!([{"name":"api","repository":fixture.source,"branch":"main"}]),
        )
        .unwrap();
    let two = fixture
        .create(
            &b,
            &json!([{"name":"api","repository":fixture.source,"branch":"main"}]),
        )
        .unwrap();
    assert!(lock(&one.inner).state.runnable());
    let commit = header(&one).inputs[0].commit.clone();
    assert_eq!(header(&two).inputs[0].commit, commit);

    let api = cwd(&one).join("api");
    assert_eq!(fs::read_to_string(api.join("README")).unwrap(), "one\n");
    assert_eq!(
        git(&api, &["rev-parse", "--abbrev-ref", "HEAD"]),
        format!("ev/task/{a}")
    );
    assert_eq!(git(&api, &["status", "--porcelain"]), "");
    fs::write(api.join("README"), "edited\n").unwrap();
    fs::write(cwd(&one).join("notes.md"), "scratch\n").unwrap();
    assert_eq!(
        fs::read_to_string(cwd(&two).join("api/README")).unwrap(),
        "one\n"
    );

    // one version volume plus one volume per session.
    let volumes = fixture.manager.list_volumes().unwrap();
    assert_eq!(volumes.len(), 3);
    assert_eq!(
        volumes
            .iter()
            .filter(|v| v.labels.get("commit") == Some(&commit))
            .count(),
        1
    );

    // a retry after the source advanced keeps the recorded commit and edits.
    fs::write(fixture.source.join("README"), "two\n").unwrap();
    git(&fixture.source, &["commit", "-qam", "two"]);
    let again = fixture
        .create(
            &a,
            &json!([{"name":"api","repository":fixture.source,"branch":"main"}]),
        )
        .unwrap();
    assert!(Arc::ptr_eq(&again, &one));
    assert_eq!(header(&again).inputs[0].commit, commit);
    assert_eq!(fs::read_to_string(api.join("README")).unwrap(), "edited\n");
    assert_eq!(fixture.manager.list_volumes().unwrap().len(), 3);
    assert!(
        fixture
            .create(
                &a,
                &json!([{"name":"web","repository":fixture.source,"branch":"main"}])
            )
            .is_err()
    );

    // a new session sees the new commit; a pinned one sees the old.
    let newer = fixture
        .create(
            &new_id(),
            &json!([{"name":"api","repository":fixture.source,"branch":"main"}]),
        )
        .unwrap();
    assert_eq!(
        fs::read_to_string(cwd(&newer).join("api/README")).unwrap(),
        "two\n"
    );
    assert!(lock(&newer.inner).state.session.get("repository").is_none());
    assert_eq!(
        header(&newer).inputs[0].repository,
        fixture.source.to_str().unwrap()
    );
    let pinned = fixture
        .create(
            &new_id(),
            &json!([{"name":"api","repository":fixture.source,"branch":"main","commit":commit}]),
        )
        .unwrap();
    assert_eq!(
        fs::read_to_string(cwd(&pinned).join("api/README")).unwrap(),
        "one\n"
    );
}

#[test]
fn prefetched_git_version_reuses_only_the_current_upstream_tip() {
    let peer = Fixture::new();
    let receiver = Fixture::new();
    let inputs = json!([{"name":"api","repository":peer.source,"branch":"main"}]);
    let original = peer.create(&new_id(), &inputs).unwrap();
    // Git can also return refs whose tail matches the fully qualified pattern.
    git(&peer.source, &["branch", "other/refs/heads/main"]);
    let commit = &header(&original).inputs[0].commit;
    let version = peer
        .manager
        .list_volumes()
        .unwrap()
        .into_iter()
        .find(|v| v.labels.get("commit") == Some(commit))
        .unwrap();
    let mut archive = Vec::new();
    peer.manager
        .export_volume(&version.handle, &mut archive)
        .unwrap();
    let mut labels = version.labels;
    labels.insert("origin".into(), "peer".into());
    receiver
        .manager
        .import_volume(&version.handle, labels, archive.as_slice())
        .unwrap();

    let id = new_id();
    let session = receiver.create(&id, &inputs).unwrap();
    let checkout = cwd(&session).join("api");
    assert_eq!(git(&checkout, &["rev-parse", "HEAD"]), *commit);
    assert_eq!(
        git(&checkout, &["branch", "--show-current"]),
        format!("ev/task/{id}")
    );
    let definition = Definition {
        repository: peer.source.to_str().unwrap().into(),
        base_branch: "main".into(),
    };
    let cache = receiver
        .root
        .join("managed/repositories")
        .join(format!("{}.git", definition.endpoint_hash()));
    assert!(
        !cache.exists(),
        "reusing a prefetched version must not fetch"
    );

    fs::write(peer.source.join("README"), "two\n").unwrap();
    git(&peer.source, &["commit", "-qam", "two"]);
    let new_tip = git(&peer.source, &["rev-parse", "HEAD"]);
    let session = receiver.create(&new_id(), &inputs).unwrap();
    assert_eq!(header(&session).inputs[0].commit, new_tip);
    assert_eq!(
        git(&cwd(&session).join("api"), &["rev-parse", "HEAD^"]),
        *commit
    );
    assert!(cache.exists(), "a tip miss must fetch full history");
}

#[test]
fn outputs_become_inputs_once_their_session_closes() {
    let fixture = Fixture::new();
    let producer = fixture
        .create(
            &new_id(),
            &json!([{"name":"api","repository":fixture.source,"branch":"main"}]),
        )
        .unwrap();
    fs::create_dir(cwd(&producer).join("report")).unwrap();
    fs::write(cwd(&producer).join("report/findings.md"), "found\n").unwrap();
    let volume = header(&producer).handle;

    let input = json!([{"name":"previous","volume":volume,"path":"report"},{"name":"api","repository":fixture.source,"branch":"main"}]);
    let Err(error) = fixture.create(&new_id(), &input) else {
        panic!("a running session's volume is not an input");
    };
    assert!(error.to_string().contains("close session"), "{error}");

    fixture.close(&producer);
    let id = new_id();
    let missing = json!([{"name":"previous","volume":volume,"path":"missing"}]);
    assert!(fixture.create(&id, &missing).is_err());
    assert!(!fixture.manager.path(&id).exists());
    let consumer = fixture.create(&new_id(), &input).unwrap();
    assert_eq!(
        fs::read_to_string(cwd(&consumer).join("previous/findings.md")).unwrap(),
        "found\n"
    );
    assert!(cwd(&consumer).join("api/README").is_file());
    assert!(!cwd(&consumer).join("previous/api").exists());

    // the output stays after close; export and import carry it elsewhere.
    let mut archive = Vec::new();
    fixture
        .manager
        .export_volume(&volume, &mut archive)
        .unwrap();
    let imported = fixture
        .manager
        .import_volume(&"f".repeat(32), BTreeMap::new(), archive.as_slice())
        .unwrap();
    assert_eq!(
        fs::read_to_string(imported.path.join("report/findings.md")).unwrap(),
        "found\n"
    );
}

#[test]
fn invalid_requests_record_nothing() {
    let fixture = Fixture::new();
    for inputs in [
        json!([{"name":"api","repository":"/missing","branch":"main"}]),
        json!([{"name":"api","repository":fixture.source,"branch":"main","commit":"0".repeat(40)}]),
        json!([{"name":"api","volume":"a".repeat(32)}]),
        json!([{"name":"api"}]),
        json!([{"name":"api","repository":fixture.source,"commit":"a".repeat(40)}]),
        json!([{"name":"api","repository":fixture.source,"branch":"main","commit":"HEAD"}]),
        json!([{"name":"api","repository":fixture.source,"branch":"main","volume":"a".repeat(32)}]),
        json!([{"name":"api","directory":fixture.source,"branch":"main"}]),
        json!([{"name":"api","directory":fixture.source,"commit":"a".repeat(40)}]),
        json!([{"name":"api","directory":fixture.source,"path":"subdir"}]),
        json!([{"name":"api","repository":"/elsewhere","branch":"main"}]),
        json!([{"name":"../up","repository":fixture.source,"branch":"main"}]),
        json!([{"name":"a","repository":fixture.source,"branch":"main"},{"name":"a","repository":fixture.source,"branch":"main"}]),
    ] {
        let id = new_id();
        assert!(fixture.create(&id, &inputs).is_err(), "{inputs}");
        assert!(!fixture.manager.path(&id).exists(), "{inputs}");
    }
    // failures may retain only acquisition caches, never session volumes.
    assert!(
        fixture
            .manager
            .list_volumes()
            .unwrap()
            .iter()
            .all(|v| v.labels.contains_key("commit"))
    );
}

#[test]
fn a_session_volume_lives_and_dies_with_its_session() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create(&id, &json!([])).unwrap();
    let volume = header(&session).handle;
    assert!(cwd(&session).is_dir());
    let error = fixture.manager.destroy_volume(&volume).unwrap_err();
    // the words must not read as a command: ev delete X is a prompt.
    assert!(!error.to_string().contains("delete session"), "{error}");
    assert!(error.to_string().contains("the viewer"), "{error}");
    fixture.close(&session);
    drop(session);
    fixture.manager.delete(&id).unwrap();
    assert!(fixture.manager.get_volume(&volume).is_err());
    let version = fixture
        .create(
            &new_id(),
            &json!([{"name":"api","repository":fixture.source,"branch":"main"}]),
        )
        .unwrap();
    let cache = fixture
        .manager
        .list_volumes()
        .unwrap()
        .into_iter()
        .find(|v| v.labels.contains_key("commit"))
        .unwrap();
    // version volumes are caches: removing one leaves sessions intact.
    fixture.manager.destroy_volume(&cache.handle).unwrap();
    assert!(cwd(&version).join("api/README").is_file());
}

#[test]
fn forks_share_the_source_volume_and_keep_it_from_deletion() {
    let fixture = Fixture::new();
    let id = new_id();
    let source = fixture
        .create(
            &id,
            &json!([{"name":"api","repository":fixture.source,"branch":"main"}]),
        )
        .unwrap();
    let boundary = {
        let mut owner = lock(&source.inner);
        let input = new_id();
        for (kind, key, payload) in [
            (
                "input",
                "input",
                json!({"id":input,"text":"question","mode":"queue"}),
            ),
            ("turn.start", "turn_start", json!({"id":"turn"})),
            (
                "message",
                "message",
                json!({"role":"user","text":"question","input":input}),
            ),
            (
                "message",
                "message",
                json!({"role":"assistant","text":"answer"}),
            ),
        ] {
            source
                .append(&mut owner, kind, key, payload, AppendClass::Normal)
                .unwrap();
        }
        let boundary = owner.state.last_seq;
        source
            .append(
                &mut owner,
                "turn.end",
                "turn_end",
                json!({"id":"turn","status":"done"}),
                AppendClass::Normal,
            )
            .unwrap();
        boundary
    };
    let target = new_id();
    // no fork may start writing while a copy or export reads the volume.
    let reader = fixture
        .manager
        .volume_store()
        .unwrap()
        .reader(&header(&source).handle)
        .unwrap();
    let Err(error) = fixture.manager.fork(&id, &target, boundary) else {
        panic!("a fork started during a read");
    };
    assert_eq!(error.code, ErrorCode::Conflict, "{error}");
    drop(reader);
    let fork = fixture.manager.fork(&id, &target, boundary).unwrap();
    let forked = lock(&fork.inner).state.session.clone();
    assert!(forked["volume"].is_null());
    assert_eq!(PathBuf::from(text(&forked, "cwd")), cwd(&source));
    assert!(lock(&fork.inner).state.runnable());

    fixture.close(&source);
    let volume = header(&source).handle;
    drop(source);
    // the fork still writes there, so the volume is not yet an output.
    let error = fixture
        .manager
        .export_volume(&volume, std::io::sink())
        .unwrap_err();
    assert!(error.to_string().contains("works in"), "{error}");
    let error = fixture.manager.delete(&id).unwrap_err();
    assert!(error.to_string().contains("dependent"), "{error}");
    fixture.close(&fork);
    drop(fork);
    fixture.manager.delete(&target).unwrap();
    fixture.manager.delete(&id).unwrap();
    assert!(
        fixture
            .manager
            .list_volumes()
            .unwrap()
            .iter()
            .all(|v| !v.labels.contains_key("session"))
    );
}

#[test]
fn directory_copies_leave_out_what_git_ignores() {
    let fixture = Fixture::new();
    let checkout = &std::env::temp_dir().join(format!("ev-ignored-{}", new_id()));
    fs::create_dir(checkout).unwrap();
    git(checkout, &["init", "-q", "-b", "main"]);
    fs::write(checkout.join("README"), "one\n").unwrap();
    git(checkout, &["add", "README"]);
    git(checkout, &["commit", "-qm", "one"]);
    fs::write(checkout.join(".gitignore"), "target/\n*.log\n").unwrap();
    fs::create_dir_all(checkout.join("target/debug")).unwrap();
    fs::write(checkout.join("target/debug/ev"), "build output").unwrap();
    fs::write(checkout.join("trace.log"), "noise").unwrap();
    fs::write(checkout.join("new.rs"), "untracked work").unwrap();
    let session = fixture
        .create(
            &new_id(),
            &json!([{"name":"checkout","directory":checkout}]),
        )
        .unwrap();
    let copy = cwd(&session).join("checkout");
    assert!(copy.join(".git/HEAD").is_file());
    assert!(copy.join(".gitignore").is_file());
    assert_eq!(
        fs::read_to_string(copy.join("new.rs")).unwrap(),
        "untracked work"
    );
    assert!(!copy.join("target").exists());
    assert!(!copy.join("trace.log").exists());
    assert_eq!(
        git(&copy, &["status", "--porcelain"]),
        "?? .gitignore\n?? new.rs".trim()
    );
    fixture.close(&session);
    fs::remove_dir_all(checkout).unwrap();
}

#[test]
fn organizational_project_is_part_of_the_volume_request_identity() {
    let fixture = Fixture::new();
    let catalog = fixture.manager.work_projects().unwrap();
    let project = ev_protocol::WorkProject {
        archived: false,
        id: new_id(),
        name: "work".into(),
        description: None,
    };
    catalog.put(project.clone(), None).unwrap();
    let id = new_id();
    let plain = fixture.create(&id, &json!([])).unwrap();
    assert_eq!(
        header(&plain).request_hash,
        hash_json(&json!({"id":id,"inputs":[],"pod":null,"project_id":null})).unwrap()
    );
    let mut request = json!({"id":new_id(),"inputs":[],"project_id":project.id,"settings":{"provider":"codex","model":"test-model","permissions":"ask"}});
    let create = |request| {
        fixture.manager.create_volumes(
            request,
            Vec::new(),
            false,
            &CancellationToken::new(),
            &|_| {},
        )
    };
    let session = create(request.clone()).unwrap();
    assert_eq!(session.info()["project_id"], project.id);
    let events = session.events();
    assert_eq!(
        crate::lifecycle::validate_history(&events).unwrap().session["project_id"],
        project.id
    );
    request["project_id"] = json!(new_id());
    assert!(create(request.clone()).is_err());
    request["project_id"] = json!(project.id);
    catalog.remove(&project).unwrap();
    assert!(Arc::ptr_eq(&session, &create(request.clone()).unwrap()));
    request.as_object_mut().unwrap().remove("project_id");
    assert!(create(request).is_err());
}

/// Fixture GitHub for pull request 1 of `o/r`, whose base repository is a
/// local one. Its head moves once, while the second page of comments is
/// read, when `extra.move_to` names a commit.
fn pull_route(
    world: &mut crate::github::tests::World,
    request: &crate::github::tests::Request,
    _url: &str,
) -> crate::github::tests::Reply {
    use crate::github::tests::Reply;
    let page = request.query.get("page").map_or("1", String::as_str);
    match (request.method.as_str(), request.path.as_str()) {
        ("GET", "/user") => Reply::Json(200, json!({"login": "owner"})),
        ("GET", "/repos/o/r/pulls/1") => Reply::Json(200, world.extra["pull"].clone()),
        ("GET", "/repos/o/r/issues/1/comments") if page == "1" => Reply::Paged(
            json!([{"id": 11, "body": "first page", "user": {"login": "a"}}]),
            Some(2),
        ),
        ("GET", "/repos/o/r/issues/1/comments") => {
            if let Some(next) = world.extra["move_to"].as_str().map(str::to_owned) {
                world.extra["move_to"] = Value::Null;
                world.extra["pull"]["head"]["sha"] = json!(next);
                git(
                    Path::new(text(&world.extra, "source")),
                    &["update-ref", "refs/pull/1/head", &next],
                );
            }
            Reply::Paged(
                json!([{"id": 12, "body": "second page", "user": {"login": "b"}}]),
                None,
            )
        }
        ("GET", "/repos/o/r/pulls/1/reviews") => Reply::Paged(
            json!([{"id": 21, "state": "CHANGES_REQUESTED", "body": "see inline", "user": {"login": "a"}}]),
            None,
        ),
        ("GET", "/repos/o/r/pulls/1/comments") => Reply::Paged(
            json!([
                {"id": 31, "path": "README", "line": null, "original_line": 1, "side": "RIGHT", "commit_id": "x", "original_commit_id": "y", "body": "outdated note", "user": {"login": "a"}},
                {"id": 32, "in_reply_to_id": 31, "body": "reply", "user": {"login": "b"}},
            ]),
            None,
        ),
        _ => Reply::Json(404, json!({"message": "Not Found"})),
    }
}

fn configure_github(fixture: &Fixture, url: &str) {
    let settings = fixture
        .manager
        .config
        .config_directory
        .join(crate::github::SETTINGS_FILE);
    ev_store::fs::replace(
        &settings,
        json!({"token": "fixture-token", "repositories": ["o/r"], "api_url": url})
            .to_string()
            .as_bytes(),
    )
    .unwrap();
}

/// Commits of a topic branch on the fixture's source, and the base.
fn topic(source: &Path, contents: &[&str]) -> (String, Vec<String>) {
    let base = git(source, &["rev-parse", "HEAD"]);
    git(source, &["checkout", "-qb", "topic"]);
    let commits = contents
        .iter()
        .map(|content| {
            fs::write(source.join("README"), content).unwrap();
            git(source, &["commit", "-qam", content]);
            git(source, &["rev-parse", "HEAD"])
        })
        .collect();
    git(source, &["checkout", "-q", "main"]);
    (base, commits)
}

fn pull(source: &Path, base: &str, head: &str) -> Value {
    json!({
        "number": 1, "title": "Fix the README", "body": "please review", "state": "open",
        "html_url": "https://github.com/o/r/pull/1", "user": {"login": "a"},
        "base": {"ref": "main", "sha": base, "repo": {"full_name": "o/r", "clone_url": source}},
        "head": {"ref": "topic", "sha": head, "repo": {"full_name": "fork/r"}},
    })
}

#[test]
fn a_pull_request_input_captures_discussion_and_pins_a_moved_head() {
    let fixture = Fixture::new();
    let source = &fixture.source;
    let (base, commits) = topic(source, &["two\n", "three\n"]);
    let (first, moved) = (&commits[0], &commits[1]);
    // a fork's head is served by the base repository's pull ref.
    git(source, &["update-ref", "refs/pull/1/head", first]);
    let github = crate::github::tests::Fixture::start(pull_route);
    github.world.lock().unwrap().extra =
        json!({"source": source, "move_to": moved, "pull": pull(source, &base, first)});
    configure_github(&fixture, &github.url);
    let inputs = json!([{"name": "pr", "pull_request": "https://github.com/o/r/pull/1"}]);
    let id = new_id();
    let session = fixture.create(&id, &inputs).unwrap();
    let pr = cwd(&session).join("pr");
    // the head moved while page 2 was read: the capture started again.
    assert_eq!(
        github.count("GET", "/repos/o/r/pulls/1"),
        3,
        "a capture that moved, then one read before and after its fetch"
    );
    let checkout = pr.join("checkout");
    assert_eq!(&git(&checkout, &["rev-parse", "HEAD"]), moved);
    assert_eq!(
        git(&checkout, &["symbolic-ref", "HEAD"]),
        format!("refs/heads/ev/task/{id}")
    );
    assert_eq!(
        fs::read_to_string(checkout.join("README")).unwrap(),
        "three\n"
    );
    // the base commit is there for a diff, offline.
    assert!(git(&checkout, &["diff", "--stat", &base, "HEAD"]).contains("README"));
    let read = |name: &str| -> Value {
        serde_json::from_slice(&fs::read(pr.join(name)).unwrap()).unwrap()
    };
    let metadata = read("metadata.json");
    assert_eq!(metadata["head"]["sha"], moved.as_str());
    assert_eq!(metadata["base"]["sha"], base.as_str());
    assert_eq!(
        read("conversation.json").as_array().unwrap().len(),
        2,
        "both pages"
    );
    let reviews = read("reviews.json");
    assert_eq!(reviews["threads"][0]["outdated"], true);
    assert_eq!(reviews["threads"][0]["original_line"], 1);
    assert_eq!(
        reviews["threads"][0]["comments"].as_array().unwrap().len(),
        2
    );
    assert!(
        fs::read_to_string(pr.join("pull-request.md"))
            .unwrap()
            .contains("please review")
    );
    // the token is in no journal, Git configuration or captured file.
    let journal =
        fs::read_to_string(fixture.manager.config.directory.join(format!("{id}.jsonl"))).unwrap();
    assert!(!journal.contains("fixture-token"));
    for file in [
        "pull-request.md",
        "metadata.json",
        "conversation.json",
        "reviews.json",
        "checkout/.git/config",
    ] {
        assert!(
            !fs::read_to_string(pr.join(file))
                .unwrap()
                .contains("fixture-token"),
            "{file}"
        );
    }
}

#[test]
fn a_recorded_pull_request_input_finishes_without_github() {
    let mut fixture = Fixture::new();
    let source = fixture.source.clone();
    let (base, commits) = topic(&source, &["two\n"]);
    let head = &commits[0];
    git(&source, &["update-ref", "refs/pull/1/head", head]);
    let github = crate::github::tests::Fixture::start(pull_route);
    github.world.lock().unwrap().extra =
        json!({"source": source, "pull": pull(&source, &base, head)});
    configure_github(&fixture, &github.url);
    // record the resolved input, as an interrupted creation leaves it.
    let raw_inputs = json!([{"name": "pr", "pull_request": "https://github.com/o/r/pull/1"}]);
    let named: Vec<VolumeInput> = serde_json::from_value(raw_inputs.clone()).unwrap();
    let resolved = fixture
        .manager
        .resolve_inputs(&named, &CancellationToken::new())
        .unwrap();
    let id = new_id();
    let raw = json!({"id": id, "inputs": raw_inputs, "settings": {"provider": "codex", "model": "test-model", "permissions": "ask"}});
    let request: Request = serde_json::from_value(raw.clone()).unwrap();
    let handle = Volumes::new_handle().unwrap();
    let path = fixture.manager.volume_store().unwrap().path(&handle);
    let volume = SessionVolume {
        handle,
        request_hash: request.identity_hash(false).unwrap(),
        inputs: resolved,
    };
    let settings = fixture.manager.project_settings(&request.settings).unwrap();
    fixture
        .manager
        .create_raw(
            json!({"id": id, "cwd": path, "settings": settings, "volume": volume}),
            Vec::new(),
        )
        .unwrap();
    // GitHub goes away and the pull request moves upstream.
    drop(github);
    git(&source, &["checkout", "-q", "topic"]);
    fs::write(source.join("README"), "later\n").unwrap();
    git(&source, &["commit", "-qam", "later"]);
    git(&source, &["update-ref", "refs/pull/1/head", "HEAD"]);
    git(&source, &["checkout", "-q", "main"]);
    let session = fixture.create(&id, &raw["inputs"]).unwrap();
    let checkout = path.join("pr/checkout");
    assert_eq!(&git(&checkout, &["rev-parse", "HEAD"]), head);
    assert!(
        fs::read_to_string(path.join("pr/conversation.json"))
            .unwrap()
            .contains("second page")
    );
    // a retry of the ready session keeps local edits.
    fs::write(checkout.join("README"), "edited\n").unwrap();
    drop(session);
    let mut config = (*fixture.manager.config).clone();
    config.bugs = None;
    fixture.manager.shutdown().unwrap();
    fixture.manager = Manager::open(config).unwrap();
    fixture.create(&id, &raw["inputs"]).unwrap();
    assert_eq!(
        fs::read_to_string(checkout.join("README")).unwrap(),
        "edited\n"
    );
}

#[test]
fn pod_image_provenance_preserves_retry_identity() {
    #[derive(Serialize)]
    struct LegacyPod<'a> {
        context: &'a str,
        #[serde(skip_serializing_if = "str::is_empty")]
        image: &'a str,
        #[serde(skip_serializing_if = "BTreeMap::is_empty")]
        on: &'a BTreeMap<String, String>,
    }
    #[derive(Serialize)]
    struct LegacyIdentity<'a> {
        id: &'a str,
        inputs: &'a [VolumeInput],
        pod: Option<LegacyPod<'a>>,
        project_id: Option<&'a str>,
    }
    let request: Request = serde_json::from_value(json!({
        "id": "a".repeat(32),
        "pod": {"context": "named", "image_hint": "checkout:1"},
    }))
    .unwrap();
    let labels = BTreeMap::new();
    let legacy = |image: &str| {
        hash_json(&LegacyIdentity {
            id: &request.id,
            inputs: &request.inputs,
            pod: Some(LegacyPod {
                context: "named",
                image,
                on: &labels,
            }),
            project_id: None,
        })
        .unwrap()
    };
    assert_eq!(request.identity_hash(false).unwrap(), legacy("checkout:1"));
    assert_eq!(request.identity_hash(true).unwrap(), legacy(""));
    let mut explicit = serde_json::from_value::<Request>(json!({
        "id": request.id,
        "pod": {"context": "named", "image_hint": "checkout:1"},
    }))
    .unwrap();
    let pod = explicit.pod.as_mut().unwrap();
    "explicit:1".clone_into(&mut pod.image);
    assert_eq!(explicit.identity_hash(false).unwrap(), legacy("explicit:1"));
    assert!(
        explicit
            .identity_hash(true)
            .unwrap_err()
            .to_string()
            .contains("remove --image")
    );
}
