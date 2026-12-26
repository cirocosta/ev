use super::*;
use std::os::unix::fs::symlink;

fn store() -> (tempfile::TempDir, Volumes) {
    let dir = tempfile::tempdir().unwrap();
    let volumes = Volumes::open(dir.path().join("volumes")).unwrap();
    (dir, volumes)
}

fn spec() -> Spec {
    Spec {
        handle: Volumes::new_handle().unwrap(),
        labels: BTreeMap::new(),
    }
}

fn copy(stage: &mut Staged, volumes: &Volumes, handle: &str, from: &str, to: &str) -> Result<()> {
    let reader = volumes.reader(handle)?;
    stage.copy_in(&reader, Path::new(from), Path::new(to), &|| false)
}

fn staged(volumes: &Volumes) -> Staged {
    let Stage::Staged(staged) = volumes.stage(&spec()).unwrap() else {
        panic!("new handle");
    };
    staged
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn created_retirement_keeps_source_and_retries_only_its_generation() {
    let (_dir, volumes) = store();
    let input = volumes.create(&spec()).unwrap();
    stdfs::write(input.path.join("source"), "keep").unwrap();
    let mut workspace = staged(&volumes);
    copy(&mut workspace, &volumes, &input.handle, "", "repo").unwrap();
    stdfs::write(workspace.data().join("root.txt"), "discard").unwrap();
    symlink(&input.path, workspace.data().join("link")).unwrap();
    let binding = workspace
        .publish_session(&"a".repeat(32), &"b".repeat(32))
        .unwrap()
        .unwrap();
    let reader = volumes.reader(&binding.handle).unwrap();
    assert!(volumes.retire_created_now(&binding).is_err());
    drop(reader);
    assert!(volumes.get(&binding.handle).unwrap().is_some());
    let retired = volumes.retire_created_now(&binding).unwrap().unwrap();
    assert!(volumes.get(&binding.handle).unwrap().is_none());
    // Retirement was durable but the caller had not recorded its receipt.
    drop(retired);
    let retired = volumes.retire_created_now(&binding).unwrap().unwrap();
    retired.remove().unwrap();
    assert_eq!(
        stdfs::read_to_string(input.path.join("source")).unwrap(),
        "keep"
    );
    assert!(volumes.retire_created_now(&binding).unwrap().is_none());
    // A completed retirement may be retried even after a separate creation
    // uses the handle. The retry never retires that live volume.
    let replacement = volumes
        .create(&Spec {
            handle: binding.handle.clone(),
            labels: BTreeMap::new(),
        })
        .unwrap();
    stdfs::write(replacement.path.join("replacement"), "keep").unwrap();
    volumes
        .resume_created_retirement(&binding)
        .unwrap()
        .remove()
        .unwrap();
    assert!(volumes.retire_created_now(&binding).is_err());
    assert_eq!(
        stdfs::read_to_string(replacement.path.join("replacement")).unwrap(),
        "keep"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn creation_ownership_does_not_follow_transfers_or_replacements() {
    let (_dir, volumes) = store();
    let stage = staged(&volumes);
    stdfs::write(stage.data().join("large"), vec![0; 8 * 1024 * 1024]).unwrap();
    let binding = stage
        .publish_session(&"a".repeat(32), &"b".repeat(32))
        .unwrap()
        .unwrap();
    assert!(confirms_creation(&volumes.root, &binding));
    let reader = volumes.reader(&binding.handle).unwrap();
    assert!(
        serde_json::to_value(reader.volume())
            .unwrap()
            .get("creation_ownership")
            .is_none()
    );
    let mut archive = Vec::new();
    volumes.export(&reader, &mut archive).unwrap();
    drop(reader);
    assert!(
        !archive
            .windows(CREATION_XATTR.len())
            .any(|bytes| bytes == CREATION_XATTR.as_bytes())
    );
    assert!(
        !archive
            .windows(METADATA.len())
            .any(|bytes| bytes == METADATA.as_bytes())
    );
    let imported = volumes.import(&spec(), archive.as_slice()).unwrap();
    assert!(!nonce_matches(
        &data_fd(&imported.path).unwrap(),
        &binding.generation
    ));
    let mut copied = staged(&volumes);
    copy(&mut copied, &volumes, &binding.handle, "", "nested").unwrap();
    let copied = copied.publish().unwrap();
    assert!(!nonce_matches(
        &data_fd(&copied.path.join("nested")).unwrap(),
        &binding.generation
    ));
    let header = binding.path.parent().unwrap().join(METADATA);
    let original = stdfs::read(&header).unwrap();
    for (key, wrong) in [
        ("version", serde_json::json!(2)),
        ("generation", serde_json::json!("c".repeat(32))),
        ("session_id", serde_json::json!("c".repeat(32))),
        ("incarnation", serde_json::json!("c".repeat(32))),
        ("handle", serde_json::json!("c".repeat(32))),
        ("path", serde_json::json!("/elsewhere")),
    ] {
        let mut modified: serde_json::Value = serde_json::from_slice(&original).unwrap();
        modified["creation_ownership"][key] = wrong;
        stdfs::write(&header, serde_json::to_vec(&modified).unwrap()).unwrap();
        assert!(!confirms_creation(&volumes.root, &binding), "{key}");
        assert!(volumes.get(&binding.handle).unwrap().is_some());
    }
    let mut modified: serde_json::Value = serde_json::from_slice(&original).unwrap();
    modified
        .as_object_mut()
        .unwrap()
        .remove("creation_ownership");
    stdfs::write(&header, serde_json::to_vec(&modified).unwrap()).unwrap();
    assert!(!confirms_creation(&volumes.root, &binding));
    stdfs::write(&header, &original).unwrap();
    let mut injected = tar::Builder::new(Vec::new());
    injected
        .append_pax_extensions([(
            "SCHILY.xattr.user.ev.creation-ownership",
            binding.generation.as_bytes(),
        )])
        .unwrap();
    let mut entry = tar::Header::new_ustar();
    entry.set_entry_type(tar::EntryType::Directory);
    entry.set_mode(0o700);
    entry.set_size(0);
    injected
        .append_data(&mut entry, "nested", io::empty())
        .unwrap();
    let mut injected = injected.into_inner().unwrap();
    injected.extend_from_slice(END);
    let imported = volumes.import(&spec(), injected.as_slice()).unwrap();
    assert!(!nonce_matches(
        &data_fd(&imported.path.join("nested")).unwrap(),
        &binding.generation
    ));
    // A different directory at the same path is not the one published by
    // the session, even if its metadata still names the original creation.
    // This is an isolated temporary store, not a live replacement API.
    stdfs::rename(&binding.path, binding.path.with_extension("original")).unwrap();
    stdfs::create_dir(&binding.path).unwrap();
    assert_eq!(stdfs::read(&header).unwrap(), original);
    assert!(!confirms_creation(&volumes.root, &binding));
}

#[cfg(target_os = "linux")]
#[test]
fn creation_inspection_does_not_create_store_or_lock() {
    let (dir, volumes) = store();
    let stage = staged(&volumes);
    let binding = stage
        .publish_session(&"a".repeat(32), &"b".repeat(32))
        .unwrap()
        .unwrap();
    let missing = dir.path().join("missing");
    assert!(!confirms_creation(&missing, &binding));
    assert!(!missing.exists());
    let lock = volumes.root.join("locks").join(&binding.handle);
    stdfs::rename(&binding.path, binding.path.with_extension("away")).unwrap();
    assert!(!confirms_creation(&volumes.root, &binding));
    assert!(!binding.path.exists());
    stdfs::remove_file(&lock).unwrap();
    assert!(!confirms_creation(&volumes.root, &binding));
    assert!(!lock.exists());
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn failed_nonce_write_still_publishes() {
    let (_dir, volumes) = store();
    let stage = staged(&volumes);
    let handle = stage.volume.handle.clone();
    rustix::fs::fsetxattr(
        data_fd(&stage.data()).unwrap(),
        CREATION_XATTR,
        b"occupied",
        rustix::fs::XattrFlags::CREATE,
    )
    .unwrap();
    assert!(
        stage
            .publish_session(&"a".repeat(32), &"b".repeat(32))
            .unwrap()
            .is_none()
    );
    assert!(volumes.reader(&handle).is_ok());
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn creation_inspection_rejects_store_aliases() {
    for component in ["handle", "live", "locks"] {
        let (dir, volumes) = store();
        let binding = staged(&volumes)
            .publish_session(&"a".repeat(32), &"b".repeat(32))
            .unwrap()
            .unwrap();
        assert!(confirms_creation(&volumes.root, &binding));
        let original = match component {
            "handle" => binding.path.parent().unwrap().to_owned(),
            _ => volumes.root.join(component),
        };
        let moved = dir.path().join("moved");
        stdfs::rename(&original, &moved).unwrap();
        symlink(moved, original).unwrap();
        assert!(
            !confirms_creation(&volumes.root, &binding),
            "followed {component} alias"
        );
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[test]
fn creation_inspection_shares_readers_but_does_not_wait_for_writers() {
    let (_dir, volumes) = store();
    let binding = staged(&volumes)
        .publish_session(&"a".repeat(32), &"b".repeat(32))
        .unwrap()
        .unwrap();
    let header = binding.path.parent().unwrap().join(METADATA);
    let before = stdfs::read(&header).unwrap();
    let reader = volumes.reader(&binding.handle).unwrap();
    assert!(confirms_creation(&volumes.root, &binding));
    drop(reader);
    let writer = volumes.hold_now(&binding.handle).unwrap().unwrap();
    assert!(!confirms_creation(&volumes.root, &binding));
    drop(writer);
    assert!(confirms_creation(&volumes.root, &binding));
    assert_eq!(stdfs::read(&header).unwrap(), before);
    stdfs::rename(&binding.path, binding.path.with_extension("saved")).unwrap();
    stdfs::write(&binding.path, b"not a directory").unwrap();
    assert!(!confirms_creation(&volumes.root, &binding));
}

fn mode(path: &Path) -> u32 {
    stdfs::symlink_metadata(path).unwrap().mode() & 0o7777
}

#[cfg(target_os = "macos")]
#[test]
fn macos_copies_follow_clone_policy_and_preserve_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let probe = dir.path().join("probe");
    stdfs::write(&source, vec![b'x'; 1024 * 1024]).unwrap();
    let original = stdfs::read(&source).unwrap();
    let from = File::open(&source).unwrap();
    // files created by this process may carry attributes that intentionally disable cloning.
    let expected = if rustix::fs::flistxattr(&from, &mut [0_u8; 0][..]).unwrap() == 0 {
        Copy::Reflink
    } else {
        eprintln!(
            "clone-path coverage unavailable: the fixture has extended attributes; checking byte-copy fallback"
        );
        Copy::Copy
    };
    if rustix::fs::fclonefileat(
        &from,
        rustix::fs::CWD,
        &probe,
        rustix::fs::CloneFlags::NOOWNERCOPY,
    )
    .is_err()
    {
        eprintln!("skipping clone assertion: filesystem does not support cloning");
        return;
    }
    let past = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    from.set_modified(past).unwrap();
    for mode in [0o444, 0o755, 0o4755] {
        stdfs::set_permissions(&source, stdfs::Permissions::from_mode(mode)).unwrap();
        let destination = dir.path().join(format!("copy-{mode}"));
        let mut copier = Copier::default();
        copier.file(&source, &destination).unwrap();
        assert_eq!(copier.result(), expected);
        let metadata = stdfs::metadata(&destination).unwrap();
        assert_eq!(metadata.mode() & 0o7777, mode);
        assert_eq!(metadata.modified().unwrap(), past);
        assert_ne!(metadata.ino(), from.metadata().unwrap().ino());
        assert_eq!(stdfs::read(&destination).unwrap(), original);
        stdfs::set_permissions(&destination, stdfs::Permissions::from_mode(0o600)).unwrap();
        stdfs::write(&destination, "changed").unwrap();
        assert_eq!(stdfs::read(&source).unwrap(), original);
    }
    let mut mixed = Copier::default();
    mixed.file(&source, &dir.path().join("large")).unwrap();
    assert_eq!(mixed.result(), expected);
    let small = dir.path().join("small");
    stdfs::write(&small, "small").unwrap();
    mixed.file(&small, &dir.path().join("small-copy")).unwrap();
    assert_eq!(mixed.result(), Copy::Copy);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_clone_errors_fall_back_without_losing_data_or_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let data = vec![9; 1024 * 1024];
    stdfs::write(&source, &data).unwrap();
    stdfs::set_permissions(&source, stdfs::Permissions::from_mode(0o444)).unwrap();
    let modified = stdfs::metadata(&source).unwrap().modified().unwrap();
    for (index, error) in [rustix::io::Errno::XDEV, rustix::io::Errno::NOTSUP]
        .into_iter()
        .enumerate()
    {
        let mut copier = Copier {
            clone_error: Some(error),
            ..Default::default()
        };
        let destination = dir.path().join(index.to_string());
        copier.file(&source, &destination).unwrap();
        assert_eq!(copier.result(), Copy::Copy);
        assert_eq!(stdfs::read(&destination).unwrap(), data);
        assert_eq!(mode(&destination), 0o444);
        assert_eq!(
            stdfs::metadata(&destination).unwrap().modified().unwrap(),
            modified
        );
    }
}

#[test]
fn file_copies_refuse_existing_destinations_and_source_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let destination = dir.path().join("destination");
    stdfs::write(&source, vec![b'x'; 1024 * 1024]).unwrap();
    stdfs::write(&destination, "keep").unwrap();
    assert!(Copier::default().file(&source, &destination).is_err());
    assert_eq!(stdfs::read_to_string(&destination).unwrap(), "keep");
    let dangling = dir.path().join("dangling");
    symlink("missing", &dangling).unwrap();
    assert!(Copier::default().file(&source, &dangling).is_err());
    assert_eq!(stdfs::read_link(&dangling).unwrap(), Path::new("missing"));
    let source_link = dir.path().join("source-link");
    symlink(&source, &source_link).unwrap();
    let absent = dir.path().join("absent");
    assert!(Copier::default().file(&source_link, &absent).is_err());
    assert!(!absent.exists());
    assert!(Copier::default().file(dir.path(), &absent).is_err());
    assert!(!absent.exists());
}

#[cfg(target_os = "macos")]
#[test]
fn macos_files_with_extended_attributes_use_byte_copy() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    stdfs::write(&source, vec![b'x'; 1024 * 1024]).unwrap();
    let from = File::open(&source).unwrap();
    rustix::fs::fsetxattr(
        &from,
        "com.ev.copy-test",
        b"not copied",
        rustix::fs::XattrFlags::empty(),
    )
    .unwrap();
    let destination = dir.path().join("destination");
    let mut copier = Copier::default();
    copier.file(&source, &destination).unwrap();
    assert_eq!(copier.result(), Copy::Copy);
    assert_eq!(
        stdfs::read(&source).unwrap(),
        stdfs::read(&destination).unwrap()
    );
    let to = File::open(&destination).unwrap();
    assert!(rustix::fs::fgetxattr(&to, "com.ev.copy-test", &mut [0; 32][..]).is_err());
}

#[cfg(target_os = "macos")]
#[test]
fn macos_files_with_flags_use_byte_copy() {
    use std::os::macos::fs::MetadataExt;

    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    stdfs::write(&source, vec![b'x'; 1024 * 1024]).unwrap();
    assert!(
        std::process::Command::new("/usr/bin/chflags")
            .arg("hidden")
            .arg(&source)
            .status()
            .unwrap()
            .success()
    );
    assert_ne!(stdfs::metadata(&source).unwrap().st_flags(), 0);
    let destination = dir.path().join("destination");
    let mut copier = Copier::default();
    copier.file(&source, &destination).unwrap();
    assert_eq!(copier.result(), Copy::Copy);
    assert_eq!(stdfs::metadata(&destination).unwrap().st_flags(), 0);
    assert_eq!(
        stdfs::read(&source).unwrap(),
        stdfs::read(&destination).unwrap()
    );
}

#[test]
fn parallel_copy_failure_and_cancellation_join_before_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    stdfs::create_dir(&source).unwrap();
    for n in 0..128 {
        stdfs::write(source.join(n.to_string()), "data").unwrap();
    }
    let destination = dir.path().join("destination");
    let block = |path: &Path| {
        stdfs::write(destination.join(path.file_name().unwrap()), "keep").unwrap();
        false
    };
    let error = Copier::default()
        .tree_with_workers(&source, &destination, &block, &|| false, 2)
        .unwrap_err();
    assert!(matches!(error, Error::Io(ref cause) if cause.kind() == io::ErrorKind::AlreadyExists));
    remove_tree(&destination).unwrap();
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let cancel = || calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= 8;
    assert!(matches!(
        Copier::default().tree_with_workers(&source, &destination, &|_| false, &cancel, 2),
        Err(Error::Cancelled)
    ));
    remove_tree(&destination).unwrap();
    Copier::default()
        .tree_with_workers(&source, &destination, &|_| false, &|| false, 2)
        .unwrap();
    assert_eq!(stdfs::read_dir(&destination).unwrap().count(), 128);
}

#[test]
fn parallel_directory_modes_finish_after_file_work() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let destination = dir.path().join("destination");
    stdfs::create_dir_all(source.join("nested")).unwrap();
    stdfs::write(source.join("nested/file"), "data").unwrap();
    stdfs::set_permissions(&source, stdfs::Permissions::from_mode(0o2750)).unwrap();
    stdfs::set_permissions(source.join("nested"), stdfs::Permissions::from_mode(0o2555)).unwrap();
    let producer = std::thread::current().id();
    let check = || {
        if std::thread::current().id() != producer {
            assert_eq!(mode(&destination) & 0o2000, 0);
        }
        false
    };
    Copier::default()
        .tree_with_workers(&source, &destination, &|_| false, &check, 2)
        .unwrap();
    assert_eq!(mode(&destination), mode(&source) | 0o700);
    assert_eq!(
        mode(&destination.join("nested")),
        mode(&source.join("nested")) | 0o700
    );
    assert_eq!(
        stdfs::read_to_string(destination.join("nested/file")).unwrap(),
        "data"
    );
}

#[test]
fn partial_worker_spawn_failure_joins_and_allows_retry() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    let destination = dir.path().join("destination");
    stdfs::create_dir(&source).unwrap();
    stdfs::write(source.join("file"), "kept").unwrap();
    let mut copier = Copier {
        fail_spawn_after: Some(1),
        ..Default::default()
    };
    let error = copier
        .tree_with_workers(&source, &destination, &|_| false, &|| false, 4)
        .unwrap_err();
    assert!(error.to_string().contains("thread spawn failure"));
    remove_tree(&destination).unwrap();
    copier.fail_spawn_after = None;
    copier
        .tree_with_workers(&source, &destination, &|_| false, &|| false, 4)
        .unwrap();
    assert_eq!(
        stdfs::read_to_string(destination.join("file")).unwrap(),
        "kept"
    );
}

#[test]
fn parallel_worker_panics_disconnect_and_join_without_publication() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("source");
    stdfs::create_dir(&source).unwrap();
    for n in 0..32 {
        stdfs::write(source.join(n.to_string()), "data").unwrap();
    }
    let producer = std::thread::current().id();
    let cancelled = || {
        assert_eq!(
            std::thread::current().id(),
            producer,
            "injected worker panic"
        );
        false
    };
    let error = Copier::default()
        .tree_with_workers(
            &source,
            &dir.path().join("destination"),
            &|_| false,
            &cancelled,
            2,
        )
        .unwrap_err();
    assert!(error.to_string().contains("worker panicked"), "{error}");
}

#[test]
fn creation_is_idempotent_for_the_same_spec_only() {
    let (_dir, volumes) = store();
    let mut spec = spec();
    spec.labels.insert("session".into(), "a".into());
    let volume = volumes.create(&spec).unwrap();
    assert!(volume.path.is_dir());
    stdfs::write(volume.path.join("notes.md"), "kept").unwrap();
    assert_eq!(volumes.create(&spec).unwrap(), volume);
    assert_eq!(
        stdfs::read_to_string(volume.path.join("notes.md")).unwrap(),
        "kept"
    );
    spec.labels.insert("session".into(), "b".into());
    assert!(matches!(volumes.create(&spec), Err(Error::Conflict(_))));
    assert_eq!(volumes.list().unwrap(), vec![volume]);
}

#[test]
fn copies_are_independent_of_their_source() {
    let (_dir, volumes) = store();
    let base = volumes.create(&spec()).unwrap();
    stdfs::create_dir(base.path.join("src")).unwrap();
    stdfs::write(base.path.join("src/main.rs"), "fn main() {}").unwrap();
    stdfs::set_permissions(
        base.path.join("src/main.rs"),
        stdfs::Permissions::from_mode(0o755),
    )
    .unwrap();
    symlink("src/main.rs", base.path.join("link")).unwrap();

    let mut stage = staged(&volumes);
    copy(&mut stage, &volumes, &base.handle, "", "").unwrap();
    let child = stage.publish().unwrap();
    assert_ne!(child.copy, Copy::None);
    assert_eq!(
        stdfs::read_to_string(child.path.join("src/main.rs")).unwrap(),
        "fn main() {}"
    );
    assert_eq!(mode(&child.path.join("src/main.rs")), 0o755);
    assert_eq!(
        stdfs::read_link(child.path.join("link")).unwrap(),
        Path::new("src/main.rs")
    );

    stdfs::write(child.path.join("src/main.rs"), "changed").unwrap();
    assert_eq!(
        stdfs::read_to_string(base.path.join("src/main.rs")).unwrap(),
        "fn main() {}"
    );
    // copies never depend on their parent.
    volumes.destroy(&base.handle).unwrap();
    assert_eq!(
        stdfs::read_to_string(child.path.join("src/main.rs")).unwrap(),
        "changed"
    );
}

#[test]
fn staged_volumes_compose_inputs_and_publish_atomically() {
    let (_dir, volumes) = store();
    let api = volumes.create(&spec()).unwrap();
    stdfs::write(api.path.join("README"), "api").unwrap();
    let other = volumes.create(&spec()).unwrap();
    stdfs::create_dir_all(other.path.join("docs/guide")).unwrap();
    stdfs::write(other.path.join("docs/guide/a.md"), "a").unwrap();
    stdfs::write(other.path.join("outside"), "no").unwrap();

    let session = spec();
    let Stage::Staged(mut staged) = volumes.stage(&session).unwrap() else {
        panic!("new handle");
    };
    copy(&mut staged, &volumes, &api.handle, "", "api").unwrap();
    copy(&mut staged, &volumes, &other.handle, "docs", "docs").unwrap();
    assert!(matches!(
        copy(&mut staged, &volumes, &api.handle, "", "api"),
        Err(Error::Conflict(_))
    ));
    for (from, to) in [("../x", "x"), ("", "../x"), ("", "/abs"), ("missing", "m")] {
        assert!(copy(&mut staged, &volumes, &other.handle, from, to).is_err());
    }
    assert!(volumes.get(&session.handle).unwrap().is_none());
    let volume = staged.publish().unwrap();
    assert_eq!(
        stdfs::read_to_string(volume.path.join("api/README")).unwrap(),
        "api"
    );
    assert_eq!(
        stdfs::read_to_string(volume.path.join("docs/guide/a.md")).unwrap(),
        "a"
    );
    assert!(!volume.path.join("docs/outside").exists());
    assert_ne!(volume.copy, Copy::None);
}

#[test]
fn copies_refuse_to_follow_links_out_of_a_volume() {
    let (dir, volumes) = store();
    let source = volumes.create(&spec()).unwrap();
    stdfs::create_dir(dir.path().join("secret")).unwrap();
    symlink(dir.path().join("secret"), source.path.join("away")).unwrap();
    let mut stage = staged(&volumes);
    assert!(copy(&mut stage, &volumes, &source.handle, "away", "x").is_err());
}

#[test]
fn a_dropped_stage_leaves_nothing_behind() {
    let (_dir, volumes) = store();
    let spec = spec();
    let Stage::Staged(staged) = volumes.stage(&spec).unwrap() else {
        panic!("new handle");
    };
    stdfs::write(staged.data().join("partial"), "x").unwrap();
    drop(staged);
    assert!(volumes.get(&spec.handle).unwrap().is_none());
    assert_eq!(
        stdfs::read_dir(volumes.root.join("init")).unwrap().count(),
        0
    );
}

#[test]
fn export_and_import_round_trip() {
    let (_dir, volumes) = store();
    let source = volumes.create(&spec()).unwrap();
    stdfs::create_dir_all(source.path.join("a/b")).unwrap();
    stdfs::write(source.path.join("a/b/run.sh"), "#!/bin/sh\n").unwrap();
    stdfs::set_permissions(
        source.path.join("a/b/run.sh"),
        stdfs::Permissions::from_mode(0o4755),
    )
    .unwrap();
    symlink("b/run.sh", source.path.join("a/link")).unwrap();
    stdfs::write(source.path.join("a/shared"), "x").unwrap();
    stdfs::set_permissions(
        source.path.join("a/shared"),
        stdfs::Permissions::from_mode(0o666),
    )
    .unwrap();
    stdfs::set_permissions(source.path.join("a"), stdfs::Permissions::from_mode(0o2775)).unwrap();
    let mut archive = Vec::new();
    volumes
        .export(&volumes.reader(&source.handle).unwrap(), &mut archive)
        .unwrap();

    let (_other, target) = store();
    let imported = target.import(&spec(), archive.as_slice()).unwrap();
    assert_eq!(
        stdfs::read_to_string(imported.path.join("a/b/run.sh")).unwrap(),
        "#!/bin/sh\n"
    );
    // execute bits survive; setuid does not.
    assert_eq!(mode(&imported.path.join("a/b/run.sh")), 0o755);
    // group and world write survive; setgid does not.
    assert_eq!(mode(&imported.path.join("a/shared")), 0o666);
    assert_eq!(mode(&imported.path.join("a")), 0o775);
    assert_eq!(
        stdfs::read_link(imported.path.join("a/link")).unwrap(),
        Path::new("b/run.sh")
    );
    let existing = Spec {
        handle: imported.handle.clone(),
        ..spec()
    };
    // a retried copy returns the live volume without reading the stream.
    assert_eq!(target.import(&existing, &b"garbage"[..]).unwrap(), imported);
}

fn archive(build: impl FnOnce(&mut tar::Builder<Vec<u8>>)) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    build(&mut builder);
    let mut bytes = builder.into_inner().unwrap();
    bytes.extend_from_slice(END);
    bytes
}

fn link(builder: &mut tar::Builder<Vec<u8>>, path: &str, target: &str) {
    let mut header = tar::Header::new_gnu();
    header.set_entry_type(tar::EntryType::Symlink);
    header.set_size(0);
    builder.append_link(&mut header, path, target).unwrap();
}

#[test]
fn import_rejects_escaping_and_special_entries() {
    let (_dir, volumes) = store();
    let escaping = archive(|builder| {
        let mut header = tar::Header::new_gnu();
        header.set_size(1);
        header.set_mode(0o644);
        header.set_entry_type(tar::EntryType::Regular);
        header.as_gnu_mut().unwrap().name[..9].copy_from_slice(b"../escape");
        header.set_cksum();
        builder.append(&header, &b"x"[..]).unwrap();
    });
    let absolute = archive(|builder| link(builder, "out", "/etc"));
    let upward = archive(|builder| link(builder, "a/out", "../../x"));
    let fifo = archive(|builder| {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Fifo);
        header.set_size(0);
        builder
            .append_data(&mut header, "fifo", io::empty())
            .unwrap();
    });
    for bytes in [escaping, absolute, upward, fifo] {
        assert!(volumes.import(&spec(), bytes.as_slice()).is_err());
    }
    let inside = archive(|builder| link(builder, "a/up", "../b"));
    volumes.import(&spec(), inside.as_slice()).unwrap();
    assert_eq!(volumes.list().unwrap().len(), 1);
    assert_eq!(
        stdfs::read_dir(volumes.root.join("init")).unwrap().count(),
        0
    );
}

#[test]
fn recovery_discards_unpublished_and_dying_volumes_only_when_unlocked() {
    let (dir, volumes) = store();
    let abandoned = spec();
    let Stage::Staged(staged) = volumes.stage(&abandoned).unwrap() else {
        panic!("new handle");
    };
    // a crash: the stage never publishes and never cleans up.
    std::mem::forget(staged);
    let held = spec();
    let Stage::Staged(running) = volumes.stage(&held).unwrap() else {
        panic!("new handle");
    };
    let dying = volumes.create(&spec()).unwrap();
    stdfs::rename(
        volumes.root.join("live").join(&dying.handle),
        volumes.root.join("dead").join(&dying.handle),
    )
    .unwrap();
    // the forgotten stage still holds its lock in this process; a new lock
    // file stands in for the lock a crashed process would have released.
    stdfs::remove_file(volumes.root.join("locks").join(&abandoned.handle)).unwrap();

    let reopened = Volumes::open(dir.path().join("volumes")).unwrap();
    reopened.recover().unwrap();
    assert!(!reopened.root.join("init").join(&abandoned.handle).exists());
    assert!(!reopened.root.join("dead").join(&dying.handle).exists());
    assert!(running.data().is_dir());
    let volume = running.publish().unwrap();
    assert_eq!(reopened.list().unwrap(), vec![volume]);
}

#[test]
fn links_are_followed_through_other_links() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    stdfs::create_dir_all(root.join("a/b")).unwrap();
    for (path, target) in [
        ("a/b/up", "../c"),
        ("a/dot", "./b/../b"),
        ("self", "."),
        ("out", "../x"),
        ("a/b/far", "../../../x"),
        ("abs", "/etc"),
        ("deep", "self/self/self/../x"),
        ("a/hop", "../self/.."),
    ] {
        symlink(target, root.join(path)).unwrap();
    }
    for (path, inside) in [
        ("a/b/up", true),
        ("a/dot", true),
        ("self", true),
        ("out", false),
        ("a/b/far", false),
        ("abs", false),
        ("deep", false),
        ("a/hop", false),
    ] {
        assert_eq!(resolves_inside(root, Path::new(path)), inside, "{path}");
    }
}

#[test]
fn import_rejects_dangling_links_that_climb_through_links() {
    let (_dir, volumes) = store();
    let bytes = archive(|builder| {
        link(builder, "a", ".");
        link(builder, "x", "a/a/a/../../.ssh/authorized_keys");
    });
    assert!(volumes.import(&spec(), bytes.as_slice()).is_err());
    let bytes = archive(|builder| link(builder, "./x", "../volume.json"));
    assert!(volumes.import(&spec(), bytes.as_slice()).is_err());
    assert_eq!(volumes.list().unwrap(), []);
}

#[test]
fn a_failed_export_never_writes_a_trailer() {
    let (_dir, volumes) = store();
    let source = volumes.create(&spec()).unwrap();
    stdfs::write(source.path.join("a"), "a").unwrap();
    let reader = volumes.reader(&source.handle).unwrap();
    stdfs::create_dir(source.path.join("locked")).unwrap();
    stdfs::write(source.path.join("locked/b"), "b").unwrap();
    stdfs::set_permissions(
        source.path.join("locked"),
        stdfs::Permissions::from_mode(0o000),
    )
    .unwrap();
    // root (a container's, say) reads a mode-000 directory anyway: the
    // export cannot be made to fail this way there
    if stdfs::read_dir(source.path.join("locked")).is_ok() {
        eprintln!("skipped: this user can read a mode-000 directory");
        return;
    }
    let mut out = Vec::new();
    assert!(volumes.export(&reader, &mut out).is_err());
    stdfs::set_permissions(
        source.path.join("locked"),
        stdfs::Permissions::from_mode(0o700),
    )
    .unwrap();
    // a reader that saw these bytes and then the failure cannot mistake them
    // for a complete archive: no end-of-archive blocks were written.
    assert!(!out.ends_with(&[0; 1024]));
}

#[test]
fn read_only_trees_are_still_removed() {
    let (dir, volumes) = store();
    let volume = volumes.create(&spec()).unwrap();
    stdfs::create_dir_all(volume.path.join("out/deep")).unwrap();
    stdfs::write(volume.path.join("out/deep/file"), "x").unwrap();
    for path in ["out/deep", "out"] {
        stdfs::set_permissions(volume.path.join(path), stdfs::Permissions::from_mode(0o555))
            .unwrap();
    }
    volumes.destroy(&volume.handle).unwrap();
    assert!(!volume.path.exists());

    // the same for an interrupted creation found at startup.
    let stage = staged(&volumes);
    stdfs::create_dir(stage.data().join("locked")).unwrap();
    stdfs::set_permissions(
        stage.data().join("locked"),
        stdfs::Permissions::from_mode(0o500),
    )
    .unwrap();
    let handle = stage.volume().handle.clone();
    std::mem::forget(stage);
    stdfs::remove_file(volumes.root.join("locks").join(&handle)).unwrap();
    let reopened = Volumes::open(dir.path().join("volumes")).unwrap();
    reopened.recover().unwrap();
    assert!(!reopened.root.join("init").join(&handle).exists());
}

#[test]
fn readers_share_a_volume_and_keep_it_from_destruction() {
    let (_dir, volumes) = store();
    let source = volumes.create(&spec()).unwrap();
    stdfs::write(source.path.join("a"), "a").unwrap();
    let reader = volumes.lock(&source.handle, true).unwrap();
    // another reader copies while the first holds its lock.
    let mut stage = staged(&volumes);
    copy(&mut stage, &volumes, &source.handle, "", "copy").unwrap();
    assert!(matches!(
        volumes.destroy(&source.handle),
        Err(Error::Conflict(_))
    ));
    drop(reader);
    volumes.destroy(&source.handle).unwrap();
    assert!(stage.data().join("copy/a").is_file());
}

#[test]
fn import_rejects_links_that_escape_through_other_links() {
    let (_dir, volumes) = store();
    let bytes = archive(|builder| {
        link(builder, "x", "d/l/..");
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Directory);
        header.set_size(0);
        header.set_mode(0o755);
        builder.append_data(&mut header, "d", io::empty()).unwrap();
        link(builder, "d/l", "..");
    });
    assert!(volumes.import(&spec(), bytes.as_slice()).is_err());
    assert_eq!(volumes.list().unwrap(), []);
}

#[test]
fn host_directories_copy_into_a_staged_volume() {
    let (dir, volumes) = store();
    let checkout = dir.path().join("checkout");
    stdfs::create_dir_all(checkout.join("src")).unwrap();
    stdfs::write(checkout.join("src/lib.rs"), "x").unwrap();
    let mut stage = staged(&volumes);
    stdfs::create_dir_all(checkout.join("target/debug")).unwrap();
    stdfs::write(checkout.join("target/debug/big"), "x").unwrap();
    stdfs::write(checkout.join("src/notes.log"), "x").unwrap();
    let skip = BTreeSet::from(["target".into(), "src/notes.log".into()]);
    stage
        .copy_dir(&checkout, Path::new(""), &skip, &|| false)
        .unwrap();
    let volume = stage.publish().unwrap();
    assert_eq!(
        stdfs::read_to_string(volume.path.join("src/lib.rs")).unwrap(),
        "x"
    );
    assert!(!volume.path.join("target").exists());
    assert!(!volume.path.join("src/notes.log").exists());
}

#[test]
fn archives_cut_short_are_refused_even_at_a_block_boundary() {
    let (_dir, volumes) = store();
    let source = volumes.create(&spec()).unwrap();
    for n in 0..4 {
        stdfs::write(source.path.join(format!("file{n}")), vec![b'x'; 512]).unwrap();
    }
    let mut whole = Vec::new();
    volumes
        .export(&volumes.reader(&source.handle).unwrap(), &mut whole)
        .unwrap();
    for cut in [512, 1024, 2048, whole.len() - END.len(), whole.len() - 1] {
        assert!(
            volumes.import(&spec(), &whole[..cut]).is_err(),
            "accepted {cut} of {} bytes",
            whole.len()
        );
    }
    volumes.import(&spec(), whole.as_slice()).unwrap();
}

#[test]
fn read_only_directories_import_with_their_children() {
    let (_dir, volumes) = store();
    let source = volumes.create(&spec()).unwrap();
    stdfs::create_dir(source.path.join("locked")).unwrap();
    stdfs::write(source.path.join("locked/inner"), "x").unwrap();
    stdfs::set_permissions(
        source.path.join("locked"),
        stdfs::Permissions::from_mode(0o555),
    )
    .unwrap();
    let mut bytes = Vec::new();
    volumes
        .export(&volumes.reader(&source.handle).unwrap(), &mut bytes)
        .unwrap();
    let imported = volumes.import(&spec(), bytes.as_slice()).unwrap();
    assert_eq!(
        stdfs::read_to_string(imported.path.join("locked/inner")).unwrap(),
        "x"
    );
}

#[test]
fn copies_keep_modification_times() {
    let (_dir, volumes) = store();
    let source = volumes.create(&spec()).unwrap();
    let file = source.path.join("old.txt");
    stdfs::write(&file, "x").unwrap();
    let past = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    stdfs::File::options()
        .write(true)
        .open(&file)
        .unwrap()
        .set_modified(past)
        .unwrap();
    let mut stage = staged(&volumes);
    copy(&mut stage, &volumes, &source.handle, "", "copy").unwrap();
    let copied = stage.data().join("copy/old.txt");
    assert_eq!(stdfs::metadata(copied).unwrap().modified().unwrap(), past);
}

#[tokio::test]
async fn exports_leave_out_what_git_ignores() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    stdfs::create_dir_all(work.join("target/debug")).unwrap();
    stdfs::write(work.join("target/debug/ev"), "build output").unwrap();
    stdfs::write(work.join(".gitignore"), "target/\n").unwrap();
    stdfs::write(work.join("lib.rs"), "code").unwrap();
    let git = |args: &[&str]| {
        let status = std::process::Command::new("git")
            .arg("-C")
            .arg(&work)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .status()
            .unwrap();
        assert!(status.success());
    };
    git(&["init", "-q"]);
    let ignored = git_ignored(&work);
    assert_eq!(ignored, BTreeSet::from([PathBuf::from("target")]));
    let cancellation = tokio_util::sync::CancellationToken::new();
    assert_eq!(
        git_ignored_cancellable(&work, &cancellation).await.unwrap(),
        ignored
    );
    cancellation.cancel();
    assert!(matches!(
        git_ignored_cancellable(&work, &cancellation).await,
        Err(Error::Cancelled)
    ));
    let mut archive = Vec::new();
    export_dir(&work, &ignored, &mut archive).unwrap();
    let back = dir.path().join("back");
    stdfs::create_dir(&back).unwrap();
    import_dir(archive.as_slice(), &back, false).unwrap();
    assert!(back.join(".git/HEAD").is_file());
    assert_eq!(stdfs::read_to_string(back.join("lib.rs")).unwrap(), "code");
    assert!(!back.join("target").exists());
}

#[test]
fn a_strict_export_rejects_growth_or_disappearance_without_a_trailer() {
    struct ChangeOnFirstWrite<F> {
        bytes: Vec<u8>,
        change: Option<F>,
    }
    impl<F: FnOnce() -> io::Result<()>> Write for ChangeOnFirstWrite<F> {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            // The first file has been opened and its header prepared, and
            // the directory entries have been collected before this write.
            if let Some(change) = self.change.take() {
                change()?;
            }
            self.bytes.write(bytes)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    for grow in [true, false] {
        let work = tempfile::tempdir().unwrap();
        let first = work.path().join("a");
        let second = work.path().join("b");
        stdfs::write(&first, "first").unwrap();
        stdfs::write(&second, "second").unwrap();
        let mut out = ChangeOnFirstWrite {
            bytes: Vec::new(),
            change: Some(|| {
                if grow {
                    stdfs::OpenOptions::new()
                        .append(true)
                        .open(&first)?
                        .write_all(b" more")
                } else {
                    stdfs::remove_file(&second)
                }
            }),
        };
        let result = export_dir(work.path(), &BTreeSet::new(), &mut out);
        assert!(
            out.change.is_none(),
            "fixture changed after the first header was prepared"
        );
        assert!(
            result.is_err(),
            "growth={grow}: an incomplete export succeeded"
        );
        assert!(!out.bytes.ends_with(END));
        assert!(!out.bytes.ends_with(&[0; 1024]));
        if grow {
            assert_eq!(stdfs::read_to_string(&first).unwrap(), "first more");
        } else {
            assert!(!second.exists());
        }
    }
}

#[test]
fn git_objects_are_archived_after_the_refs_that_name_them() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    for path in [".git/objects/ab", ".git/refs/heads"] {
        stdfs::create_dir_all(work.join(path)).unwrap();
    }
    stdfs::write(work.join(".git/objects/ab/cdef"), "object").unwrap();
    stdfs::write(work.join(".git/refs/heads/main"), "abcdef\n").unwrap();
    stdfs::write(work.join(".git/packed-refs"), "").unwrap();
    let mut archive = Vec::new();
    export_dir(&work, &BTreeSet::new(), &mut archive).unwrap();
    let names: Vec<String> = tar::Archive::new(archive.as_slice())
        .entries()
        .unwrap()
        .map(|entry| entry.unwrap().path().unwrap().display().to_string())
        .collect();
    let at = |name: &str| {
        names
            .iter()
            .position(|n| n.trim_end_matches('/') == name)
            .unwrap()
    };
    assert!(at(".git/refs/heads/main") < at(".git/objects"), "{names:?}");
    assert!(at(".git/packed-refs") < at(".git/objects"), "{names:?}");
}

#[test]
fn checkouts_from_elsewhere_drop_links_that_leave_them() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    stdfs::create_dir(&work).unwrap();
    stdfs::write(work.join("lib.rs"), "code").unwrap();
    symlink("/usr/bin/python3", work.join("python")).unwrap();
    symlink("lib.rs", work.join("inside")).unwrap();
    let mut archive = Vec::new();
    export_dir(&work, &BTreeSet::new(), &mut archive).unwrap();
    let (_store, volumes) = store();
    let strict = Spec {
        handle: "a".repeat(32),
        ..spec()
    };
    assert!(volumes.import(&strict, archive.as_slice()).is_err());
    let checkout = Spec {
        handle: "b".repeat(32),
        ..spec()
    };
    let volume = volumes
        .import_checkout(&checkout, archive.as_slice())
        .unwrap();
    assert!(stdfs::symlink_metadata(volume.path.join("python")).is_err());
    assert_eq!(
        stdfs::read_to_string(volume.path.join("inside")).unwrap(),
        "code"
    );
}

#[test]
#[cfg_attr(
    target_os = "macos",
    ignore = "APFS rejects non-UTF-8 filenames before the archive runs"
)]
fn archives_round_trip_non_utf8_paths() {
    use std::os::unix::ffi::OsStrExt as _;
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    stdfs::create_dir(&work).unwrap();
    let raw = std::ffi::OsStr::from_bytes(b"bytes-\xff");
    stdfs::write(work.join(raw), "raw").unwrap();
    let mut archive = Vec::new();
    export_dir(&work, &BTreeSet::new(), &mut archive).unwrap();
    let back = dir.path().join("back");
    stdfs::create_dir(&back).unwrap();
    import_dir(archive.as_slice(), &back, false).unwrap();
    assert_eq!(stdfs::read_to_string(back.join(raw)).unwrap(), "raw");
}

#[test]
fn archives_round_trip_awkward_trees() {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    let long = "d".repeat(120);
    let deep = work.join(&long).join("e".repeat(60));
    stdfs::create_dir_all(&deep).unwrap();
    stdfs::create_dir_all(work.join("empty")).unwrap();
    let wide = "n".repeat(110);
    let odd = ["with space", "line\nbreak", "-leading-dash", wide.as_str()];
    for name in odd {
        stdfs::write(work.join(name), name).unwrap();
    }
    stdfs::write(deep.join("f"), [b'x'; 512]).unwrap();
    stdfs::write(work.join("big"), vec![b'y'; 512 * 3 + 1]).unwrap();
    stdfs::write(work.join("zero"), "").unwrap();
    let tool = work.join("tool");
    stdfs::write(&tool, "#!/bin/sh\n").unwrap();
    stdfs::set_permissions(&tool, stdfs::Permissions::from_mode(0o755)).unwrap();
    let past = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
    stdfs::File::options()
        .write(true)
        .open(&tool)
        .unwrap()
        .set_modified(past)
        .unwrap();
    stdfs::hard_link(work.join("zero"), work.join("zero-link")).unwrap();
    symlink("with space", work.join("relative")).unwrap();
    symlink(
        work.canonicalize().unwrap().join("big"),
        work.join("absolute"),
    )
    .unwrap();
    let mut archive = Vec::new();
    export_dir(&work, &BTreeSet::new(), &mut archive).unwrap();

    let back = dir.path().join("back");
    stdfs::create_dir(&back).unwrap();
    import_dir(archive.as_slice(), &back, false).unwrap();
    for name in odd {
        assert_eq!(stdfs::read_to_string(back.join(name)).unwrap(), name);
    }
    let deep_back = back.join(&long).join("e".repeat(60)).join("f");
    assert_eq!(stdfs::read(deep_back).unwrap().len(), 512);
    assert_eq!(stdfs::read(back.join("big")).unwrap().len(), 512 * 3 + 1);
    assert!(back.join("empty").is_dir());
    let meta = stdfs::metadata(back.join("tool")).unwrap();
    assert_eq!(meta.mode() & 0o777, 0o755);
    assert_eq!(meta.modified().unwrap(), past);
    // hard links come back as independent files.
    assert_ne!(
        stdfs::metadata(back.join("zero")).unwrap().ino(),
        stdfs::metadata(back.join("zero-link")).unwrap().ino()
    );
    assert_eq!(
        stdfs::read_to_string(back.join("relative")).unwrap(),
        "with space"
    );
    // an absolute link into the tree still resolves after relocation.
    assert_eq!(
        stdfs::read_link(back.join("absolute")).unwrap(),
        Path::new("big")
    );
    assert_eq!(
        stdfs::read(back.join("absolute")).unwrap().len(),
        512 * 3 + 1
    );

    // every cut at a block boundary is refused.
    let tiny = dir.path().join("tiny");
    stdfs::create_dir(&tiny).unwrap();
    stdfs::write(tiny.join("a"), "a").unwrap();
    let mut small = Vec::new();
    export_dir(&tiny, &BTreeSet::new(), &mut small).unwrap();
    for cut in (0..small.len()).step_by(512) {
        let target = dir.path().join(format!("cut-{cut}"));
        stdfs::create_dir(&target).unwrap();
        assert!(
            import_dir(&small[..cut], &target, false).is_err(),
            "cut at {cut}"
        );
    }
}

// the copies reach into the private lock fields.
#[allow(clippy::used_underscore_binding)]
#[test]
fn dropped_locks_release_volumes_while_a_forked_child_keeps_a_copy() {
    let (_dir, volumes) = store();
    // a cloned descriptor stands in for a child forked by another thread,
    // which shares the open file and its lock until it execs.
    let stage = staged(&volumes);
    let staged_copy = stage._lock.0.try_clone().unwrap();
    let dying = stage.publish().unwrap();
    stdfs::rename(
        volumes.root.join("live").join(&dying.handle),
        volumes.root.join("dead").join(&dying.handle),
    )
    .unwrap();
    volumes.recover().unwrap();
    assert!(!volumes.root.join("dead").join(&dying.handle).exists());

    let read = volumes.create(&spec()).unwrap();
    let reader = volumes.reader(&read.handle).unwrap();
    let reader_copy = reader._lock.0.try_clone().unwrap();
    drop(reader);
    volumes.destroy(&read.handle).unwrap();
    drop((staged_copy, reader_copy));
}
