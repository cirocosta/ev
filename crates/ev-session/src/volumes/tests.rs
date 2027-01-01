use super::*;
use super::{capture::ISSUE_FILE, users::missing_cwd_disjoint};
use crate::{Config, fs, new_id};

mod early;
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
            json!({"id":id,"inputs":inputs,"settings":{"provider":"codex","model":"test-model"}}),
            Vec::new(),
            &CancellationToken::new(),
            &|_| {},
        )
    }

    fn close(&self, session: &Session) {
        let id = text(&session.info(), "id").to_owned();
        self.manager.archive(&id, "client", false).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = self.manager.shutdown();
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn project_settings_resolve_empty_provider_model_list() {
    let fixture = Fixture::new();
    let store = fixture.manager.config.provider.store();
    let (mut config, revision) = store.config().unwrap();
    config
        .connections
        .iter_mut()
        .find(|c| c.id == "claude")
        .unwrap()
        .models
        .clear();
    store.save(&revision, config).unwrap();
    let request: Request =
        serde_json::from_value(json!({"id":new_id(),"inputs":[],"settings":{"provider":"claude"}}))
            .unwrap();
    let settings = fixture.manager.project_settings(&request.settings).unwrap();
    assert_eq!(settings.model, "claude-sonnet-5-5");
    let invalid: Request = serde_json::from_value(
        json!({"id":new_id(),"inputs":[],"settings":{"provider":"claude","effort":"minimal"}}),
    )
    .unwrap();
    assert!(fixture.manager.project_settings(&invalid.settings).is_err());
    let alias: Request = serde_json::from_value(
        json!({"id":new_id(),"inputs":[],"settings":{"provider":"claude","model":"sonnet"}}),
    )
    .unwrap();
    assert!(fixture.manager.project_settings(&alias.settings).is_err());
}

#[test]
fn project_settings_keep_native_provider_model_inheritance() {
    let fixture = Fixture::new();
    let store = fixture.manager.config.provider.store();
    let (mut config, revision) = store.config().unwrap();
    config.defaults.work.model = "gpt-6.2-sol".into();
    config
        .connections
        .iter_mut()
        .find(|c| c.id == "codex")
        .unwrap()
        .models
        .clear();
    store.save(&revision, config).unwrap();
    let request: Request =
        serde_json::from_value(json!({"id":new_id(),"inputs":[],"settings":{"provider":"codex"}}))
            .unwrap();
    let settings = fixture.manager.project_settings(&request.settings).unwrap();
    assert_eq!(settings.model, "");
    // A regular session still snapshots the configured work assignment.
    assert_eq!(
        store.session_settings("codex", "", "").unwrap().model,
        "gpt-6.2-sol"
    );
    let explicit: Request = serde_json::from_value(
        json!({"id":new_id(),"inputs":[],"settings":{"provider":"codex","model":"gpt-6.1-terra"}}),
    )
    .unwrap();
    assert_eq!(
        fixture
            .manager
            .project_settings(&explicit.settings)
            .unwrap()
            .model,
        "gpt-6.1-terra"
    );
    let invalid: Request = serde_json::from_value(
        json!({"id":new_id(),"inputs":[],"settings":{"provider":"codex","effort":"unsupported"}}),
    )
    .unwrap();
    assert!(fixture.manager.project_settings(&invalid.settings).is_err());

    let (mut config, revision) = store.config().unwrap();
    config
        .connections
        .iter_mut()
        .find(|c| c.id == "codex")
        .unwrap()
        .models = vec!["gpt-6.1-terra".into()];
    store.save(&revision, config).unwrap();
    let settings = fixture.manager.project_settings(&request.settings).unwrap();
    assert_eq!(settings.model, "gpt-6.1-terra");
    let default: Request =
        serde_json::from_value(json!({"id":new_id(),"inputs":[],"settings":{}})).unwrap();
    assert_eq!(
        fixture
            .manager
            .project_settings(&default.settings)
            .unwrap()
            .model,
        "gpt-6.2-sol"
    );

    assert!(fixture.manager.project_settings(&invalid.settings).is_err());
}

#[test]
fn project_settings_accept_a_native_chat_fallback_without_a_model_list() {
    let fixture = Fixture::new();
    let store = fixture.manager.config.provider.store();
    let (mut config, revision) = store.config().unwrap();
    config.connections.push(ev_provider::config::Connection {
        id: "local-chat".into(),
        name: "local chat".into(),
        adapter: "chat".into(),
        base_url: "https://example.com/v1".into(),
        ..Default::default()
    });
    store.save(&revision, config).unwrap();
    let request: Request = serde_json::from_value(
        json!({"id":new_id(),"inputs":[],"settings":{"provider":"local-chat"}}),
    )
    .unwrap();
    let settings = fixture.manager.project_settings(&request.settings).unwrap();
    assert_eq!(settings.provider, "local-chat");
    assert_eq!(settings.model, "");
    assert!(store.session_settings("local-chat", "", "").is_err());
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn attach_respects_a_reclaim_receipt_even_if_it_arrives_after_the_summary() {
    for racing in [false, true] {
        let fixture = Fixture::new();
        let id = new_id();
        let session = fixture.create(&id, &json!([])).unwrap();
        let binding = durable_ready(&session)["creation_ownership"].clone();
        assert!(binding.is_object());
        let path = fixture.manager.path(&id);
        drop(session);
        fixture.manager.shutdown().unwrap();
        let mut journal = fs::read(&path).unwrap();
        let seq = journal.split(|b| *b == b'\n').count();
        let time = "2026-01-01T00:00:00Z";
        // an unfinished shell would normally require recovery on attach.
        let shell = json!({"seq":seq,"time":time,"type":ev_protocol::TYPE_SHELL_LIFECYCLE,
            "shell_lifecycle":{"id":"sh40","time":time,"phase":"started",
                "call_id":"interrupted","command":"sleep 30","cwd":"/","pid":1}});
        let close = json!({"seq":seq+1,"time":time,"type":"close",
            "close":{"archive":{"expected_turn":"","keep_workspace":{"version":1,"binding":binding}}}});
        journal.extend_from_slice(format!("{shell}\n").as_bytes());
        let suffix = format!("{close}\n{{\"type\":");
        fs::write(&path, &journal).unwrap();
        journal.extend_from_slice(suffix.as_bytes());
        if !racing {
            fs::write(&path, &journal).unwrap();
        }
        let manager = Manager::open((*fixture.manager.config).clone()).unwrap();
        let summary = manager.describe(&id).unwrap();
        assert_eq!(summary["settled"], false);
        assert_eq!(summary["status"], if racing { "idle" } else { "closed" });
        *lock(&manager.dormancy.hook) = Some(Arc::new({
            let path = path.clone();
            move |_, step| {
                if step == "managed writer open" {
                    use std::io::Write as _;
                    assert!(racing, "a fenced journal must stay dormant");
                    fs::OpenOptions::new()
                        .append(true)
                        .open(&path)
                        .unwrap()
                        .write_all(suffix.as_bytes())
                        .unwrap();
                }
            }
        }));
        let attached = manager.attach(&id, 0);
        if racing {
            assert_eq!(
                attached.err().unwrap().reason,
                Some("archive_reclaim_disabled")
            );
        } else {
            assert!(matches!(attached, Ok(crate::Attached::Dormant(_))));
        }
        assert!(manager.loaded(&id).is_none());
        assert_eq!(
            fs::read(path).unwrap(),
            journal,
            "repaired the partial tail"
        );
        manager.shutdown().unwrap();
    }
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
    let session = reopened
        .create_volumes(
            json!({"id":id,"inputs":inputs,"settings":{"provider":"codex","model":"test-model"}}),
            Vec::new(),
            &CancellationToken::new(),
            &|_| {},
        )
        .unwrap();
    assert!(lock(&session.inner).state.workspace_ready());
    assert!(!reopened.confirms_volume_creation(&session));
    reopened.shutdown().unwrap();
    fs::remove_dir_all(input).unwrap();
}

fn interrupted_workspace(fixture: &Fixture) -> Arc<Session> {
    let inputs = json!([{"name":"app","repository":fixture.source,"branch":"main"}]);
    let id = new_id();
    INTERRUPT_AFTER_PUBLISH.with(|flag| flag.set(true));
    assert!(fixture.create(&id, &inputs).is_err());
    fixture.create(&id, &inputs).unwrap()
}

fn pending_archive(fixture: &Fixture, session: &Arc<Session>) -> SessionError {
    let archive = ev_protocol::ArchiveRequest {
        discard_owned_volume: true,
        expected_incarnation: Some(text(&session.info(), "incarnation").to_owned()),
        ..Default::default()
    };
    let error = fixture
        .manager
        .archive_session(session, "client", archive, |_| {})
        .unwrap_err();
    assert!(session.is_closed());
    assert_eq!(
        lock(&session.inner).state.archive_volume_cleanup(),
        Some("pending")
    );
    error
}

#[test]
fn delete_removes_a_workspace_that_archive_cannot_prove() {
    let fixture = Fixture::new();
    let session = interrupted_workspace(&fixture);
    let id = session.id();
    let path = cwd(&session);
    for _ in 0..2 {
        let error = pending_archive(&fixture, &session);
        assert!(error.message.contains("Delete the session"), "{error}");
        assert!(path.exists());
    }
    drop(session);
    fixture.manager.delete(&id).unwrap();
    assert!(!path.parent().unwrap().exists());
    assert_eq!(
        fixture.manager.get(&id).err().unwrap().code,
        ErrorCode::NotFound
    );
}

#[test]
fn delete_rechecks_a_workspace_replaced_after_admission() {
    let fixture = Fixture::new();
    let session = interrupted_workspace(&fixture);
    pending_archive(&fixture, &session);
    let handle = header(&session).handle;
    let store = fixture.manager.volume_store().unwrap();
    BEFORE_FENCED_VOLUME_LOCK.set(Some(Box::new(move || {
        store.destroy(&handle).unwrap();
        let upload = store
            .create(&Spec {
                handle,
                labels: BTreeMap::from([("origin".into(), "upload".into())]),
            })
            .unwrap();
        fs::write(upload.path.join("keep"), "new checkout").unwrap();
    })));
    for _ in 0..2 {
        assert!(fixture.manager.delete(&session.id()).is_err());
        assert_eq!(
            fs::read_to_string(cwd(&session).join("keep")).unwrap(),
            "new checkout"
        );
    }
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
    let session = reopened
        .create_volumes(
            json!({"id":id,"inputs":inputs,"settings":{"provider":"codex","model":"test-model"}}),
            Vec::new(),
            &CancellationToken::new(),
            &|_| {},
        )
        .unwrap();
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
                json!({"id":id,"inputs":[input],"settings":{"provider":"codex","model":"test-model"}}),
                Vec::new(), &CancellationToken::new(),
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
            .resolve_inputs(&named, &CancellationToken::new(), &|_| {})
            .unwrap();
        resolved[0].name = ".".into();
        input["name"] = json!(".");
        let id = new_id();
        let raw =
            json!({"id":id,"inputs":[input],"settings":{"provider":"codex","model":"test-model"}});
        let request: Request = serde_json::from_value(raw.clone()).unwrap();
        let handle = Volumes::new_handle().unwrap();
        let path = fixture.manager.volume_store().unwrap().path(&handle);
        let volume = SessionVolume {
            handle,
            request_hash: request.identity_hash().unwrap(),
            requested: Vec::new(),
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
fn a_default_branch_is_fetched_only_when_its_tip_is_new() {
    let fixture = Fixture::new();
    let inputs = json!([{"name":"api","repository":fixture.source}]);
    let first = fixture.create(&new_id(), &inputs).unwrap();
    let recorded = header(&first).inputs[0].clone();
    assert_eq!(recorded.branch, "main");
    let definition = Definition {
        repository: recorded.repository.clone(),
        base_branch: recorded.branch.clone(),
    };
    // every fetch writes this file.
    let fetched = fixture
        .root
        .join("managed/repositories")
        .join(format!("{}.git/FETCH_HEAD", definition.endpoint_hash()));
    fs::remove_file(&fetched).unwrap();

    let second = fixture.create(&new_id(), &inputs).unwrap();
    assert_eq!(header(&second).inputs[0], recorded);
    assert!(!fetched.exists(), "the remote's tip is already here");

    fs::write(fixture.source.join("README"), "two\n").unwrap();
    git(&fixture.source, &["commit", "-qam", "two"]);
    let third = fixture.create(&new_id(), &inputs).unwrap();
    assert_eq!(
        header(&third).inputs[0].commit,
        git(&fixture.source, &["rev-parse", "HEAD"])
    );
    assert!(fetched.exists());
}

#[test]
fn volumes_retained_by_historical_archives_are_inputs() {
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
    assert!(error.to_string().contains("ev close discards"), "{error}");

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

    // this fixture retains the workspace, unlike a new public archive.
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
    assert!(error.to_string().contains("ev close discards"), "{error}");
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
fn archive_reclaims_owned_workspace_but_preserves_history_and_sources() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture
        .create(
            &id,
            &json!([
                {"name":"api","repository":fixture.source,"branch":"main"},
                {"name":"ui","repository":fixture.source,"branch":"main"},
            ]),
        )
        .unwrap();
    let path = cwd(&session);
    let handle = header(&session).handle;
    let incarnation = text(&session.info(), "incarnation").to_owned();
    fs::write(path.join("root.txt"), "scratch").unwrap();
    fs::write(path.join("api/README"), "modified").unwrap();
    let error = fixture
        .manager
        .archive_session(
            &session,
            "client",
            ev_protocol::ArchiveRequest::default(),
            |_| {},
        )
        .unwrap_err();
    assert_eq!(error.code, crate::ErrorCode::Invalid);
    assert!(!session.is_closed());
    assert!(path.join("root.txt").is_file());
    let request = || ev_protocol::ArchiveRequest {
        discard_owned_volume: true,
        expected_incarnation: Some(incarnation.clone()),
        ..Default::default()
    };
    fixture
        .manager
        .archive_session(&session, "client", request(), |_| {})
        .unwrap();
    assert!(session.is_closed());
    assert!(!path.exists());
    assert!(fixture.manager.get_volume(&handle).is_err());
    assert_eq!(
        fs::read_to_string(fixture.source.join("README")).unwrap(),
        "one\n"
    );
    assert_eq!(fixture.manager.list_volumes().unwrap().len(), 1);
    assert!(fixture.manager.read_transcript(&id, &incarnation).is_ok());
    assert!(session.verify_workspace().is_err());
    fixture
        .manager
        .archive_session(&session, "client", request(), |_| {})
        .unwrap();
    assert!(fixture.manager.read_transcript(&id, &incarnation).is_ok());
}

#[test]
fn archive_cleanup_is_retryable_after_volume_reader_finishes() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create(&id, &json!([])).unwrap();
    let path = cwd(&session);
    let handle = header(&session).handle;
    let incarnation = text(&session.info(), "incarnation").to_owned();
    fs::write(path.join("root.txt"), "keep until safe").unwrap();
    let store = fixture.manager.volume_store().unwrap();
    let reader = store.reader(&handle).unwrap();
    let error = fixture
        .manager
        .archive_session(
            &session,
            "client",
            ev_protocol::ArchiveRequest {
                discard_owned_volume: true,
                expected_incarnation: Some(incarnation.clone()),
                ..Default::default()
            },
            |_| {},
        )
        .unwrap_err();
    assert_eq!(error.reason, Some("archive_closed"));
    assert!(session.is_closed());
    assert_eq!(
        lock(&session.inner).state.archive_volume_cleanup(),
        Some("pending")
    );
    assert!(path.join("root.txt").is_file());
    assert!(fixture.manager.delete(&id).is_err());
    assert!(fixture.manager.read_transcript(&id, &incarnation).is_ok());
    drop(reader);
    fixture
        .manager
        .confirm_archive_cleanup_loaded(&session)
        .unwrap();
    assert_eq!(
        lock(&session.inner).state.archive_volume_cleanup(),
        Some("reclaimed")
    );
    assert!(!path.exists());
    assert!(fixture.manager.read_transcript(&id, &incarnation).is_ok());
    drop(session);
    fixture.manager.unload_idle(Duration::ZERO);
    assert!(fixture.manager.read_transcript(&id, &incarnation).is_ok());
    fixture.manager.delete(&id).unwrap();
}

#[test]
fn archive_cleanup_confirm_replays_the_interrupted_retirement_receipt() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create(&id, &json!([])).unwrap();
    let path = cwd(&session);
    let incarnation = text(&session.info(), "incarnation").to_owned();
    fs::write(path.join("root.txt"), "scratch").unwrap();
    lock(&session.inner).journal.fail_sync_for("archive");
    let error = fixture
        .manager
        .archive_session(
            &session,
            "client",
            ev_protocol::ArchiveRequest {
                discard_owned_volume: true,
                expected_incarnation: Some(incarnation.clone()),
                ..Default::default()
            },
            |_| {},
        )
        .unwrap_err();
    assert_eq!(error.reason, Some("archive_closed"));
    assert!(session.is_closed());
    assert!(!path.exists());
    assert_eq!(
        lock(&session.inner).state.archive_volume_cleanup(),
        Some("pending")
    );
    fixture
        .manager
        .confirm_archive_cleanup_loaded(&session)
        .unwrap();
    assert_eq!(
        lock(&session.inner).state.archive_volume_cleanup(),
        Some("reclaimed")
    );
    assert!(fixture.manager.read_transcript(&id, &incarnation).is_ok());
}

#[test]
fn archive_cleanup_retries_unrecorded_retirement_with_missing_disjoint_cwd() {
    let fixture = Fixture::new();
    let historical_parent = fixture.root.join("historical-parent");
    fs::create_dir(&historical_parent).unwrap();
    let historical_path = historical_parent.join("historical");
    fs::create_dir(&historical_path).unwrap();
    let historical_id = new_id();
    let historical = fixture
        .manager
        .create(
            &historical_id,
            historical_path.to_str().unwrap(),
            Vec::new(),
            crate::Settings {
                provider: "codex".into(),
                model: "test-model".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    let journal_before = fs::read(fixture.manager.path(&historical_id)).unwrap();
    fs::remove_dir(&historical_path).unwrap();
    let id = new_id();
    let session = fixture.create(&id, &json!([])).unwrap();
    let path = cwd(&session);
    let incarnation = text(&session.info(), "incarnation").to_owned();
    fs::write(path.join("root.txt"), "scratch").unwrap();
    let store = fixture.manager.volume_store().unwrap();
    let reader = store.reader(&header(&session).handle).unwrap();
    let error = fixture
        .manager
        .archive_session(
            &session,
            "client",
            ev_protocol::ArchiveRequest {
                discard_owned_volume: true,
                expected_incarnation: Some(incarnation.clone()),
                ..Default::default()
            },
            |_| {},
        )
        .unwrap_err();
    assert_eq!(error.reason, Some("archive_closed"));
    assert!(session.is_closed());
    assert!(path.exists());
    assert_eq!(
        lock(&session.inner).state.archive_volume_cleanup(),
        Some("pending")
    );
    drop(reader);
    // Model a crash after the verified rename and before its journal receipt.
    let binding = Manager::archive_creation_binding(&lock(&session.inner).state).unwrap();
    drop(store.retire_created_now(&binding).unwrap().unwrap());
    assert!(!path.exists());
    fixture
        .manager
        .confirm_archive_cleanup_loaded(&session)
        .unwrap();
    assert_eq!(
        lock(&session.inner).state.archive_volume_cleanup(),
        Some("reclaimed")
    );
    assert!(fixture.manager.read_transcript(&id, &incarnation).is_ok());
    assert!(!historical.is_closed());
    assert_eq!(
        fs::read(fixture.manager.path(&historical_id)).unwrap(),
        journal_before
    );
}

#[test]
fn absent_workspace_still_blocks_known_consumer() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create(&id, &json!([])).unwrap();
    let path = cwd(&session);
    let dependent = fixture
        .manager
        .create(
            &new_id(),
            path.to_str().unwrap(),
            Vec::new(),
            crate::Settings {
                provider: "codex".into(),
                model: "test-model".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    let binding = Manager::archive_creation_binding(&lock(&session.inner).state).unwrap();
    let store = fixture.manager.volume_store().unwrap();
    let retired = store.retire_created_now(&binding).unwrap().unwrap();
    assert!(!path.exists());
    assert!(fixture.manager.check_reclaim_users(&id, &path).is_err());
    assert!(!dependent.is_closed());
    drop(retired);
}

#[test]
fn missing_cwd_disjoint_requires_unambiguous_ancestry() {
    let fixture = Fixture::new();
    let workspace = fixture.root.join("workspace");
    let sibling = fixture.root.join("sibling");
    fs::create_dir(&workspace).unwrap();
    fs::create_dir(&sibling).unwrap();
    assert!(missing_cwd_disjoint(&sibling.join("missing"), &workspace));
    assert!(!missing_cwd_disjoint(
        &workspace.join("missing"),
        &workspace
    ));
    assert!(!missing_cwd_disjoint(
        &fixture.root.join("missing"),
        &workspace
    ));
    assert!(!missing_cwd_disjoint(Path::new("relative"), &workspace));
    let absent_workspace = workspace.join("retired/data");
    assert!(missing_cwd_disjoint(
        &sibling.join("missing"),
        &absent_workspace
    ));
    assert!(!missing_cwd_disjoint(
        &workspace.join("missing"),
        &absent_workspace
    ));
    assert!(!missing_cwd_disjoint(
        &sibling.join("missing"),
        Path::new("relative")
    ));
    assert!(!missing_cwd_disjoint(
        &sibling.join("missing"),
        &workspace.join("../other")
    ));
    assert!(!missing_cwd_disjoint(
        &sibling.join("missing/../other"),
        &workspace
    ));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(workspace.join("absent"), sibling.join("dangling")).unwrap();
        assert!(!missing_cwd_disjoint(
            &sibling.join("dangling/child"),
            &workspace
        ));
        assert!(!missing_cwd_disjoint(
            &workspace.join("missing"),
            &sibling.join("dangling/child")
        ));
    }
}

#[test]
fn a_failed_create_never_unlinks_a_preexisting_or_replacement_journal() {
    let fixture = Fixture::new();
    let path = fixture.manager.path(&new_id());
    let writer = crate::Journal::create(&path).unwrap();
    let saved = fixture.root.join("original");
    fs::rename(&path, &saved).unwrap();
    fs::write(&path, "existing").unwrap();
    assert!(crate::Journal::create(&path).is_err());
    let cause = crate::SessionError::invalid("first record refused");
    let error = writer.abort_create(&path, cause.clone());
    assert_eq!(error.code, cause.code);
    assert!(error.message.starts_with(&cause.message));
    assert!(error.message.contains("journal was replaced"));
    assert_eq!(fs::read(&path).unwrap(), b"existing");

    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink(&saved, &path).unwrap();
    assert!(
        writer
            .abort_create(&path, cause)
            .message
            .contains("journal was replaced")
    );
    assert!(path.is_symlink());
}

#[test]
fn startup_leaves_an_active_empty_journal_alone() {
    let fixture = Fixture::new();
    let path = fixture.manager.path(&new_id());
    let writer = crate::Journal::create(&path).unwrap();
    fixture.manager.recover_lifecycle().unwrap();
    assert!(path.exists());
    drop(writer);
    fixture.manager.recover_lifecycle().unwrap();
    assert!(!path.exists());
}

#[test]
fn a_session_that_was_never_recorded_keeps_no_workspace() {
    let mut fixture = Fixture::new();
    let journals = |fixture: &Fixture| {
        fs::read_dir(&fixture.manager.config.directory)
            .unwrap()
            .filter(|entry| {
                let path = entry.as_ref().unwrap().path();
                path.extension()
                    .is_some_and(|extension| extension == "jsonl")
            })
            .count()
    };
    // a directory sync can fail before the first record is attempted.
    crate::journal::FAIL_CREATE_SYNC.set(true);
    let error = fixture
        .manager
        .create_raw(json!({"id":new_id(),"cwd":fixture.root}), Vec::new())
        .err()
        .unwrap();
    assert_eq!(
        error.message,
        std::io::Error::from_raw_os_error(libc::EIO).to_string()
    );
    assert_eq!(journals(&fixture), 0);
    // the journal exists when its first record is refused, as by a full disk.
    let refused = json!({"id":new_id(),"cwd":fixture.root,"settings":{"model":5}});
    fixture
        .manager
        .create_raw(refused, Vec::new())
        .err()
        .unwrap();
    assert_eq!(journals(&fixture), 0);
    let discard = |fixture: &Fixture, session: &Arc<Session>| {
        let request = ev_protocol::ArchiveRequest {
            discard_owned_volume: true,
            expected_incarnation: Some(text(&session.info(), "incarnation").to_owned()),
            ..Default::default()
        };
        fixture
            .manager
            .archive_session(session, "client", request, |_| {})
            .unwrap();
        assert!(!cwd(session).exists());
    };
    let first = fixture.create(&new_id(), &json!([])).unwrap();
    discard(&fixture, &first);

    // a server that stops just before the record leaves an empty journal.
    let second = fixture.create(&new_id(), &json!([])).unwrap();
    let id = text(&second.info(), "id").to_owned();
    drop((first, second));
    fixture.manager.shutdown().unwrap();
    drop(crate::Journal::create(&fixture.manager.path(&new_id())).unwrap());
    let mut config = (*fixture.manager.config).clone();
    config.bugs = None;
    fixture.manager = Manager::open(config).unwrap();
    assert_eq!(journals(&fixture), 2);
    let second = fixture.manager.get(&id).unwrap();
    discard(&fixture, &second);
}

/// Archives `session`, discarding its workspace.
fn discard_owned(fixture: &Fixture, session: &Arc<Session>) -> Result<()> {
    let incarnation = text(&session.info(), "incarnation").to_owned();
    fixture.manager.archive_session(
        session,
        "client",
        ev_protocol::ArchiveRequest {
            discard_owned_volume: true,
            expected_incarnation: Some(incarnation),
            ..Default::default()
        },
        |_| {},
    )
}

/// A session recorded before the Git source failed.
fn unprepared(fixture: &Fixture, inputs: &Value) -> Arc<Session> {
    let id = new_id();
    let error = fixture
        .manager
        .create_volumes_early(
            json!({"id":id,"inputs":inputs,"settings":{"provider":"codex","model":"test-model"}}),
            Vec::new(),
            &CancellationToken::new(),
            &|_| {},
            &|_| {},
        )
        .err();
    assert!(error.is_some());
    let session = fixture
        .manager
        .get(&id)
        .expect("recorded before preparation");
    assert!(!cwd(&session).exists());
    session
}

#[test]
fn archive_reclaims_beside_a_session_whose_source_failed() {
    let mut fixture = Fixture::new();
    let missing = reqwest::Url::from_file_path(fixture.root.join("missing repo")).unwrap();
    unprepared(
        &fixture,
        &json!([{"name":"app","repository":missing.as_str(),"branch":"main"}]),
    );
    let failed = unprepared(
        &fixture,
        &json!([{"name":"app","repository":fixture.source,"branch":"missing"}]),
    );
    let first = fixture.create(&new_id(), &json!([])).unwrap();
    let path = cwd(&first);
    discard_owned(&fixture, &first).unwrap();
    assert!(!path.exists());

    // the same from the failed session's catalog row.
    let (id, second) = (text(&failed.info(), "id").to_owned(), new_id());
    drop(failed);
    drop(first);
    drop(fixture.create(&second, &json!([])).unwrap());
    fixture.manager.shutdown().unwrap();
    let old = &fixture.manager.config;
    let mut config = Config::new(old.directory.clone());
    config.user_home.clone_from(&old.user_home);
    config.config_directory.clone_from(&old.config_directory);
    config.provider = old.provider.clone();
    fixture.manager = Manager::open(config).unwrap();
    let session = fixture.manager.get(&second).unwrap();
    assert!(fixture.manager.loaded(&id).is_none());
    let path = cwd(&session);
    discard_owned(&fixture, &session).unwrap();
    assert!(!path.exists());
}

#[test]
fn archive_keeps_a_workspace_that_an_unprepared_session_reads() {
    let fixture = Fixture::new();
    let session = fixture
        .create(
            &new_id(),
            &json!([{"name":"app","repository":fixture.source,"branch":"main"}]),
        )
        .unwrap();
    let path = cwd(&session);
    let checkout = path.join("app");
    let handle = text(&session.info()["volume"], "handle").to_owned();
    let url = format!("file://{}", checkout.display());
    let local = format!("file://localhost{}", checkout.display());
    let alias = fixture.root.join("alias");
    std::os::unix::fs::symlink(&path, &alias).unwrap();
    let parent = format!("file://{}/../data/app", alias.display());
    let encoded = format!("file://{}/%2e%2E/data/app", alias.display());
    for inputs in [
        json!([{"name":"app","repository":checkout,"branch":"missing"}]),
        json!([{"name":"app","repository":url,"branch":"missing"}]),
        json!([{"name":"app","repository":local,"branch":"missing"}]),
        json!([{"name":"app","repository":parent,"branch":"missing"}]),
        json!([{"name":"app","repository":encoded,"branch":"missing"}]),
        json!([{"name":"app","repository":alias.join("missing"),"branch":"main"}]),
        json!([
            {"name":"copy","volume":handle,"path":"app"},
            {"name":"app","repository":fixture.source,"branch":"missing"},
        ]),
    ] {
        let reader = unprepared(&fixture, &inputs);
        let error = discard_owned(&fixture, &session).unwrap_err();
        assert!(
            error.message.contains(text(&reader.info(), "id")),
            "{error}"
        );
        assert!(path.exists());
        fixture.close(&reader);
    }
    discard_owned(&fixture, &session).unwrap();
    assert!(!path.exists());
}

#[test]
fn archive_reclaims_with_missing_disjoint_in_place_cwd() {
    let fixture = Fixture::new();
    let historical_parent = fixture.root.join("historical-parent");
    fs::create_dir(&historical_parent).unwrap();
    let historical_path = historical_parent.join("historical");
    fs::create_dir(&historical_path).unwrap();
    let historical_id = new_id();
    let historical = fixture
        .manager
        .create(
            &historical_id,
            historical_path.to_str().unwrap(),
            Vec::new(),
            crate::Settings {
                provider: "codex".into(),
                model: "test-model".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    let before = historical.info();
    let journal_before = fs::read(fixture.manager.path(&historical_id)).unwrap();
    fs::remove_dir(&historical_path).unwrap();
    let id = new_id();
    let session = fixture.create(&id, &json!([])).unwrap();
    let path = cwd(&session);
    let incarnation = text(&session.info(), "incarnation").to_owned();
    fixture
        .manager
        .archive_session(
            &session,
            "client",
            ev_protocol::ArchiveRequest {
                discard_owned_volume: true,
                expected_incarnation: Some(incarnation.clone()),
                ..Default::default()
            },
            |_| {},
        )
        .unwrap();
    assert!(!path.exists());
    assert_eq!(historical.info(), before);
    assert_eq!(
        fs::read(fixture.manager.path(&historical_id)).unwrap(),
        journal_before
    );
    assert!(!historical.is_closed());
    assert!(fixture.manager.read_transcript(&id, &incarnation).is_ok());
}

#[test]
fn archive_reclamation_waits_for_other_session_using_the_workspace() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create(&id, &json!([])).unwrap();
    let path = cwd(&session);
    let incarnation = text(&session.info(), "incarnation").to_owned();
    let dependent_id = new_id();
    let dependent = fixture
        .manager
        .create(
            &dependent_id,
            path.to_str().unwrap(),
            Vec::new(),
            crate::Settings {
                provider: "codex".into(),
                model: "test-model".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    fs::write(path.join("root.txt"), "shared until dependent closes").unwrap();
    let error = fixture
        .manager
        .archive_session(
            &session,
            "client",
            ev_protocol::ArchiveRequest {
                discard_owned_volume: true,
                expected_incarnation: Some(incarnation),
                ..Default::default()
            },
            |_| {},
        )
        .unwrap_err();
    assert_eq!(error.reason, Some("archive_closed"));
    assert!(path.join("root.txt").is_file());
    assert!(!dependent.is_closed());
    fixture
        .manager
        .archive(&dependent_id, "client", false)
        .unwrap();
    fixture
        .manager
        .confirm_archive_cleanup_loaded(&session)
        .unwrap();
    assert!(!path.exists());
}

#[test]
fn archive_cleanup_confirm_replays_the_interrupted_final_receipt() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create(&id, &json!([])).unwrap();
    let path = cwd(&session);
    let handle = header(&session).handle;
    let incarnation = text(&session.info(), "incarnation").to_owned();
    fs::write(path.join("root.txt"), "scratch").unwrap();
    let store = fixture.manager.volume_store().unwrap();
    let reader = store.reader(&handle).unwrap();
    let error = fixture
        .manager
        .archive_session(
            &session,
            "client",
            ev_protocol::ArchiveRequest {
                discard_owned_volume: true,
                expected_incarnation: Some(incarnation.clone()),
                ..Default::default()
            },
            |_| {},
        )
        .unwrap_err();
    assert_eq!(error.reason, Some("archive_closed"));
    drop(reader);

    // Model the durable boundary after retirement, before deleting the
    // tombstone. Only this disposable fixture's volume is involved.
    let binding = Manager::archive_creation_binding(&lock(&session.inner).state).unwrap();
    let retired = store.retire_created_now(&binding).unwrap().unwrap();
    session
        .append(
            &mut lock(&session.inner),
            "archive",
            "archive",
            json!({"keep_workspace":false,"complete":false,"volume_cleanup":"retired"}),
            AppendClass::Finalization,
        )
        .unwrap();
    drop(retired);
    lock(&session.inner).journal.fail_sync_for("archive");
    assert!(
        fixture
            .manager
            .confirm_archive_cleanup_loaded(&session)
            .is_err()
    );
    assert!(!path.exists());
    assert_eq!(
        lock(&session.inner).state.archive_volume_cleanup(),
        Some("retired")
    );
    fixture
        .manager
        .confirm_archive_cleanup_loaded(&session)
        .unwrap();
    assert_eq!(
        lock(&session.inner).state.archive_volume_cleanup(),
        Some("reclaimed")
    );
    assert!(fixture.manager.read_transcript(&id, &incarnation).is_ok());
}

#[test]
fn archive_reclamation_resumes_durable_retirement_after_restart() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create(&id, &json!([])).unwrap();
    let path = cwd(&session);
    let handle = header(&session).handle;
    let incarnation = text(&session.info(), "incarnation").to_owned();
    fs::write(path.join("root.txt"), "scratch").unwrap();
    let store = fixture.manager.volume_store().unwrap();
    let reader = store.reader(&handle).unwrap();
    assert!(
        fixture
            .manager
            .archive_session(
                &session,
                "client",
                ev_protocol::ArchiveRequest {
                    discard_owned_volume: true,
                    expected_incarnation: Some(incarnation.clone()),
                    ..Default::default()
                },
                |_| {}
            )
            .is_err()
    );
    drop(reader);
    let binding = Manager::archive_creation_binding(&lock(&session.inner).state).unwrap();
    let retirement = store.retire_created_now(&binding).unwrap().unwrap();
    session
        .append(
            &mut lock(&session.inner),
            "archive",
            "archive",
            json!({"keep_workspace":false,"complete":false,"volume_cleanup":"retired"}),
            AppendClass::Finalization,
        )
        .unwrap();
    drop(retirement);
    drop(session);
    fixture.manager.shutdown().unwrap();
    let mut config = (*fixture.manager.config).clone();
    config.bugs = None;
    let restarted = Manager::open(config).unwrap();
    assert!(restarted.read_transcript(&id, &incarnation).is_ok());
    restarted.confirm_archive_cleanup(&id).unwrap();
    let closed = restarted.get(&id).unwrap();
    assert_eq!(closed.info()["archive"]["volume_cleanup"], "reclaimed");
    assert!(!path.exists());
    assert!(restarted.read_transcript(&id, &incarnation).is_ok());
    restarted.shutdown().unwrap();
}

#[test]
fn archive_physical_removal_does_not_hold_session_admission_fence() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create(&id, &json!([])).unwrap();
    let incarnation = text(&session.info(), "incarnation").to_owned();
    let (at_remove, reached) = std::sync::mpsc::sync_channel(0);
    let (release, continue_removal) = std::sync::mpsc::sync_channel(1);
    let manager = fixture.manager.clone();
    let archive = std::thread::spawn(move || {
        BEFORE_OWNED_REMOVAL.set(Some(Box::new(move || {
            at_remove.send(()).unwrap();
            continue_removal
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
        })));
        manager
            .archive_session(
                &session,
                "client",
                ev_protocol::ArchiveRequest {
                    discard_owned_volume: true,
                    expected_incarnation: Some(incarnation),
                    ..Default::default()
                },
                |_| {},
            )
            .unwrap();
    });
    reached.recv_timeout(Duration::from_secs(5)).unwrap();
    let manager = fixture.manager.clone();
    let source = fixture.source.clone();
    let (done, admitted) = std::sync::mpsc::sync_channel(1);
    let unrelated = std::thread::spawn(move || {
        let result = manager.create(
            &new_id(),
            source.to_str().unwrap(),
            Vec::new(),
            crate::Settings {
                provider: "codex".into(),
                model: "test-model".into(),
                ..Default::default()
            },
            None,
        );
        done.send(result.map(drop)).unwrap();
    });
    let result = admitted.recv_timeout(Duration::from_secs(2));
    release.send(()).unwrap();
    archive.join().unwrap();
    unrelated.join().unwrap();
    result
        .expect("unrelated admission waited for physical removal")
        .unwrap();
}

// A held volume reader is not an excuse to block all session admission.
#[test]
fn busy_session_volume_fork_does_not_stall_unrelated_loads() {
    busy_session_volume(false);
}

#[test]
fn busy_session_volume_delete_does_not_stall_unrelated_loads() {
    busy_session_volume(true);
}

fn record_volume_fork_boundary(source: &Session) -> u64 {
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
}

fn busy_session_volume(delete: bool) {
    use std::sync::mpsc::sync_channel;
    use std::time::Instant;
    let fixture = Fixture::new();
    let manager = &fixture.manager;
    let dormant_id = new_id();
    manager
        .create(
            &dormant_id,
            fixture.source.to_str().unwrap(),
            Vec::new(),
            crate::Settings {
                provider: "codex".into(),
                model: "test-model".into(),
                ..Default::default()
            },
            None,
        )
        .unwrap();
    assert_eq!(
        manager.unload_idle(Duration::ZERO),
        vec![dormant_id.clone()]
    );
    let id = new_id();
    let session = fixture.create(&id, &json!([])).unwrap();
    let boundary = record_volume_fork_boundary(&session);
    if delete {
        fixture.close(&session);
    }
    let volume = header(&session).handle;
    let original = cwd(&session).join("retirement-proof");
    fs::write(&original, b"preserved").unwrap();
    let volumes = manager.volume_store().unwrap();
    let reader = volumes.reader(&volume).unwrap();
    let target = new_id();
    let (reached, at_lock) = sync_channel(0);
    let (release, resume) = sync_channel(1);
    let (done, result) = sync_channel(1);
    let owner = manager.clone();
    let from = id.clone();
    let to = target.clone();
    let lifecycle = std::thread::spawn(move || {
        BEFORE_FENCED_VOLUME_LOCK.set(Some(Box::new(move || {
            reached.send(()).unwrap();
            resume.recv_timeout(Duration::from_secs(10)).unwrap();
        })));
        let result = if delete {
            owner.delete(&from)
        } else {
            owner.fork(&from, &to, boundary).map(drop)
        };
        let _ = done.send(result);
    });
    let at_lock = at_lock.recv_timeout(Duration::from_secs(5));
    let (arrival, arriving) = sync_channel(0);
    let unrelated = manager.clone();
    let other = dormant_id.clone();
    let load = std::thread::spawn(move || {
        let start = Instant::now();
        arrival.send(()).unwrap();
        let loaded = unrelated.get(&other);
        (loaded, start.elapsed())
    });
    let arrived = arriving.recv_timeout(Duration::from_secs(5));
    let start = Instant::now();
    let _ = release.send(());
    let operation = result.recv_timeout(Duration::from_secs(5));
    let op_elapsed = start.elapsed();
    // Keep the reader through the observed result. It still owns the volume.
    assert!(volumes.get(&volume).unwrap().is_some());
    assert_eq!(fs::read(&original).unwrap(), b"preserved");
    drop(reader);
    lifecycle.join().unwrap();
    let (loaded, cold_elapsed) = load.join().unwrap();
    at_lock.unwrap();
    arrived.unwrap();
    assert_eq!(loaded.unwrap().id(), dormant_id);
    let error = operation.unwrap().unwrap_err();
    assert_eq!(error.code, ErrorCode::Conflict, "{error}");
    assert!(!manager.path(&target).exists());
    println!("busy volume delete={delete} lifecycle={op_elapsed:?} cold_get={cold_elapsed:?}");
    assert!(
        cold_elapsed < Duration::from_millis(1500),
        "unrelated cold load waited for volume reader: {cold_elapsed:?}"
    );
    if delete {
        assert!(manager.path(&id).exists());
        assert!(
            session
                .events()
                .iter()
                .any(|event| text(event, "type") == "delete")
        );
        manager.delete(&id).unwrap();
        assert!(!manager.path(&id).exists());
        assert!(volumes.get(&volume).unwrap().is_none());
    } else {
        let fork = manager.fork(&id, &target, boundary).unwrap();
        assert_eq!(cwd(&fork), cwd(&session));
        assert_eq!(fs::read(&original).unwrap(), b"preserved");
    }
}

#[test]
fn first_export_after_restart_uses_persisted_workspace_links() {
    let fixture = Fixture::new();
    let id = new_id();
    let source = fixture
        .create(
            &id,
            &json!([{"name":"api","repository":fixture.source,"branch":"main"}]),
        )
        .unwrap();
    let handle = header(&source).handle;
    fixture.close(&source);
    drop(source);
    fixture.manager.shutdown().unwrap();

    let restarted = Manager::open((*fixture.manager.config).clone()).unwrap();
    assert!(restarted.with_links(&id, |_, _| ()).is_none());
    BEFORE_WORKING_REPLAY.set(Some(Box::new(|| {
        panic!("first export replayed a journal with persisted workspace links");
    })));
    let result = restarted.export_volume(&handle, std::io::sink());
    BEFORE_WORKING_REPLAY.take();
    result.unwrap();
    assert!(restarted.with_links(&id, |_, _| ()).is_some());
    restarted.shutdown().unwrap();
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
    let boundary = record_volume_fork_boundary(&source);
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
fn a_volume_request_keeps_the_retry_identity_older_sessions_recorded() {
    let fixture = Fixture::new();
    let id = new_id();
    let session = fixture.create(&id, &json!([])).unwrap();
    assert_eq!(
        header(&session).request_hash,
        hash_json(&json!({"id":id,"inputs":[],"pod":null,"project_id":null})).unwrap()
    );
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
    let prompt = crate::prompts::compose(&lock(&session.inner).state.session, &[], None);
    let told = format!("- {}: {}", checkout.display(), source.display());
    assert!(prompt.contains(&told), "{prompt}");
    // one fetch brought the base and the head: a second would replace this.
    let endpoint = ev_store::project::Provisioner::pull_definition(source.to_str().unwrap(), 1)
        .endpoint_hash();
    let cache = fixture.root.join("managed/repositories");
    let fetched = fs::read_to_string(cache.join(format!("{endpoint}.git/FETCH_HEAD"))).unwrap();
    assert!(fetched.contains("branch 'main'"), "{fetched}");
    assert!(fetched.contains("refs/pull/1/head"), "{fetched}");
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
        .resolve_inputs(&named, &CancellationToken::new(), &|_| {})
        .unwrap();
    let id = new_id();
    let raw = json!({"id": id, "inputs": raw_inputs, "settings": {"provider": "codex", "model": "test-model"}});
    let request: Request = serde_json::from_value(raw.clone()).unwrap();
    let handle = Volumes::new_handle().unwrap();
    let path = fixture.manager.volume_store().unwrap().path(&handle);
    let volume = SessionVolume {
        handle,
        request_hash: request.identity_hash().unwrap(),
        requested: Vec::new(),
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

/// Compare ordinary archive closure with reclamation on the same scratch
/// fixture. Admission timing includes the unrelated create's journal sync.
#[cfg(feature = "perf")]
#[test]
#[ignore = "manual archive latency and admission measurement"]
fn bench_owned_volume_archive() {
    use std::time::Instant;
    let fixture = Fixture::new();
    let count = 20;
    let files = 1024;
    let mode = std::env::var("EV_ARCHIVE_BENCH").unwrap_or_else(|_| "reclaim".into());
    assert!(matches!(mode.as_str(), "reclaim" | "retain"));
    for _ in 0..128 {
        fixture
            .manager
            .create(
                &new_id(),
                fixture.source.to_str().unwrap(),
                Vec::new(),
                crate::Settings {
                    provider: "codex".into(),
                    model: "test-model".into(),
                    ..Default::default()
                },
                None,
            )
            .unwrap();
    }
    let mut archive_times = Vec::with_capacity(count);
    let mut admission_times = Vec::with_capacity(count);
    for _ in 0..count {
        let id = new_id();
        let session = fixture.create(&id, &json!([])).unwrap();
        let path = cwd(&session);
        let incarnation = text(&session.info(), "incarnation").to_owned();
        for i in 0..files {
            fs::write(path.join(format!("{i:04}")), [b'x'; 1024]).unwrap();
        }
        let (ready, start) = std::sync::mpsc::sync_channel(0);
        let (archive_time, admission_time) = std::thread::scope(|scope| {
            let manager = &fixture.manager;
            let source = &fixture.source;
            let create = scope.spawn(move || {
                start.recv().unwrap();
                let start = Instant::now();
                manager
                    .create(
                        &new_id(),
                        source.to_str().unwrap(),
                        Vec::new(),
                        crate::Settings {
                            provider: "codex".into(),
                            model: "test-model".into(),
                            ..Default::default()
                        },
                        None,
                    )
                    .unwrap();
                start.elapsed()
            });
            ready.send(()).unwrap();
            let start = Instant::now();
            if mode == "reclaim" {
                fixture
                    .manager
                    .archive_session(
                        &session,
                        "client",
                        ev_protocol::ArchiveRequest {
                            discard_owned_volume: true,
                            expected_incarnation: Some(incarnation),
                            ..Default::default()
                        },
                        |_| {},
                    )
                    .unwrap();
            } else {
                fixture.manager.archive(&id, "client", false).unwrap();
            }
            let elapsed = start.elapsed();
            (elapsed, create.join().unwrap())
        });
        assert_eq!(path.exists(), mode == "retain");
        archive_times.push(archive_time.as_micros());
        admission_times.push(admission_time.as_micros());
        // Remove the scratch owner journal in both modes outside the
        // measured interval. Keep the same history count between rounds.
        fixture.manager.delete(&id).unwrap();
    }
    archive_times.sort_unstable();
    admission_times.sort_unstable();
    let p = |xs: &[u128], percent| xs[(xs.len() - 1) * percent / 100];
    println!(
        "mode={mode} rounds={count} files={files} archive_p50_us={} archive_p95_us={} admission_p50_us={} admission_p95_us={} archive_max_us={} admission_max_us={}",
        p(&archive_times, 50),
        p(&archive_times, 95),
        p(&admission_times, 50),
        p(&admission_times, 95),
        archive_times[count - 1],
        admission_times[count - 1]
    );
}
