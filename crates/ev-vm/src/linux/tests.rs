use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;
use tempfile::TempDir;

fn fixture(root: &Path, script: &str) -> Config {
    fn asset(path: PathBuf, content: &[u8]) -> Asset {
        fs::write(&path, content).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
        Asset {
            path,
            sha256: format!("{:x}", Sha256::digest(content)),
        }
    }
    Config {
        firecracker: asset(root.join("vmm"), script.as_bytes()),
        kernel: asset(root.join("kernel"), b"kernel"),
        rootfs: asset(root.join("disk"), b"private disk payload"),
        cpus: 1,
        memory_mib: 128,
        boot_args: "console=ttyS0 reboot=k panic=1 pci=off".into(),
    }
}

#[test]
fn preflight_cancellation_does_not_access_assets_or_spawn() {
    let temp = TempDir::new().unwrap();
    let config = fixture(temp.path(), "#!/bin/sh\nexit 0\n");
    fs::remove_file(&config.firecracker.path).unwrap();
    let owner = Manager::open(&temp.path().join("vm")).unwrap();
    let error = owner.run_checked(&config, &|| true, false).unwrap_err();
    assert_eq!(
        error.downcast_ref::<io::Error>().unwrap().kind(),
        io::ErrorKind::Interrupted
    );
    assert!(!owner.root.join("state.json").exists());
}

#[test]
fn chunk_copy_observes_cancellation_before_writing() {
    use std::cell::Cell;
    struct CancellingReader<'a>(&'a Cell<bool>);
    impl Read for CancellingReader<'_> {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            buffer[0] = 42;
            self.0.set(true);
            Ok(1)
        }
    }
    let cancelled = Cell::new(false);
    let mut output = Vec::new();
    let error = copy_chunks(&mut CancellingReader(&cancelled), &mut output, &|| {
        cancelled.get()
    })
    .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::Interrupted);
    assert_eq!(output, [] as [u8; 0]);
}

#[test]
fn cancelled_disk_preparation_never_publishes_and_can_recover() {
    let temp = TempDir::new().unwrap();
    let config = fixture(temp.path(), "#!/bin/sh\nexit 0\n");
    let owner = Manager::open(&temp.path().join("vm")).unwrap();
    owner
        .save(&interrupted(config.clone(), Phase::Preparing))
        .unwrap();
    let calls = std::cell::Cell::new(0);
    let error = owner
        .disk(
            &config.rootfs.path,
            &|| {
                calls.set(calls.get() + 1);
                calls.get() > 1
            },
            true,
        )
        .unwrap_err();
    assert_eq!(
        error.downcast_ref::<io::Error>().unwrap().kind(),
        io::ErrorKind::Interrupted
    );
    assert!(!owner.root.join("rootfs.ext4").exists());
    assert_eq!(owner.recover().unwrap().phase, Phase::Recovered);
    owner.disk(&config.rootfs.path, &|| false, true).unwrap();
    assert_eq!(
        fs::read(owner.root.join("rootfs.ext4")).unwrap(),
        b"private disk payload"
    );
}

#[test]
fn recovery_cannot_race_active_preparation() {
    let temp = TempDir::new().unwrap();
    let config = fixture(temp.path(), "#!/bin/sh\nexit 0\n");
    let root = temp.path().join("vm");
    let owner = Manager::open(&root).unwrap();
    let barrier = std::sync::Barrier::new(2);
    let paused = AtomicBool::new(false);
    thread::scope(|scope| {
        let run = scope.spawn(|| {
            owner.run_checked(
                &config,
                &|| {
                    if Manager::read(&root).is_ok_and(|r| r.phase == Phase::Preparing)
                        && !paused.swap(true, Ordering::Relaxed)
                    {
                        barrier.wait();
                        barrier.wait();
                        return true;
                    }
                    false
                },
                false,
            )
        });
        barrier.wait();
        let recovered = owner.recover();
        barrier.wait();
        assert!(run.join().unwrap().is_err());
        assert!(
            recovered.is_err(),
            "recovery must not change an active preparation"
        );
    });
}

#[test]
fn cancellation_at_starting_does_not_spawn() {
    let temp = TempDir::new().unwrap();
    let config = fixture(temp.path(), "#!/bin/sh\nexit 7\n");
    let root = temp.path().join("vm");
    let owner = Manager::open(&root).unwrap();
    let result = owner
        .run_checked(
            &config,
            &|| Manager::read(&root).is_ok_and(|r| r.phase == Phase::Starting),
            false,
        )
        .unwrap();
    assert!(
        result.pid.is_none(),
        "cancelled launch must not create a process"
    );
    assert_eq!(result.phase, Phase::Exited);
}

#[test]
fn pins_limits_and_unknown_fields_are_rejected() {
    let temp = TempDir::new().unwrap();
    let mut config = fixture(temp.path(), "#!/bin/sh\nexit 0\n");
    validate(&config, &|| false, true).unwrap();
    config.cpus = 0;
    assert!(
        validate(&config, &|| false, true)
            .unwrap_err()
            .to_string()
            .contains("limits")
    );
    config.cpus = 1;
    config.kernel.sha256 = "bad".into();
    assert!(
        validate(&config, &|| false, true)
            .unwrap_err()
            .to_string()
            .contains("SHA-256")
    );
    let mut json = serde_json::to_value(config).unwrap();
    json["network"] = true.into();
    assert!(serde_json::from_value::<Config>(json).is_err());
}

#[test]
fn state_is_private_and_single_writer_and_symlinks_are_rejected() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("vm");
    let owner = Manager::open(&root).unwrap();
    assert!(Manager::open(&root).is_err());
    drop(owner);
    // a process another test forked holds the lock's descriptor until it
    // execs, so the lock can outlive its owner by a moment.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while let Err(error) = Manager::open(&root) {
        assert!(std::time::Instant::now() < deadline, "{error}");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    let linked = temp.path().join("linked");
    std::os::unix::fs::symlink(&root, &linked).unwrap();
    assert!(Manager::open(&linked).is_err());
    fs::set_permissions(&root, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(Manager::open(&root).is_err());
}

#[test]
fn disk_copy_is_independent_and_preserved_on_restart() {
    let temp = TempDir::new().unwrap();
    let config = fixture(temp.path(), "#!/bin/sh\nexit 7\n");
    let owner = Manager::open(&temp.path().join("vm")).unwrap();
    owner.disk(&config.rootfs.path, &|| false, true).unwrap();
    let path = owner.root.join("rootfs.ext4");
    fs::write(&path, b"guest changes").unwrap();
    owner.disk(&config.rootfs.path, &|| false, true).unwrap();
    assert_eq!(fs::read(path).unwrap(), b"guest changes");
    assert_eq!(
        fs::read(&config.rootfs.path).unwrap(),
        b"private disk payload"
    );
    let path = owner.prepare_manifest(&config, 1).unwrap();
    let manifest: serde_json::Value = serde_json::from_reader(File::open(path).unwrap()).unwrap();
    assert_eq!(manifest["vsock"]["guest_cid"], 3);
    assert!(manifest.get("network-interfaces").is_none());
}

#[test]
fn missing_launched_disk_is_never_recreated_from_the_base() {
    let temp = TempDir::new().unwrap();
    let config = fixture(temp.path(), "#!/bin/sh\nexit 7\n");
    let owner = Manager::open(&temp.path().join("vm")).unwrap();
    owner.run_checked(&config, &|| false, false).unwrap();
    fs::remove_file(owner.root.join("rootfs.ext4")).unwrap();
    let result = owner.run_checked(&config, &|| false, false);
    assert!(
        result.is_err(),
        "restart silently replaced the missing private disk: {result:?}"
    );
    assert!(!owner.root.join("rootfs.ext4").exists());
}

#[test]
fn interrupted_first_preparation_can_still_create_its_disk() {
    let temp = TempDir::new().unwrap();
    let config = fixture(temp.path(), "#!/bin/sh\nexit 7\n");
    let owner = Manager::open(&temp.path().join("vm")).unwrap();
    owner
        .save(&interrupted(config.clone(), Phase::Preparing))
        .unwrap();
    let recovered = owner.recover().unwrap();
    assert_eq!(recovered.disk_prepared, Some(false));
    assert_eq!(
        owner
            .run_checked(&config, &|| false, false)
            .unwrap()
            .exit_code,
        Some(7)
    );
}

#[test]
fn unknown_legacy_disk_history_does_not_authorize_recreation() {
    let temp = TempDir::new().unwrap();
    let config = fixture(temp.path(), "#!/bin/sh\nexit 7\n");
    let owner = Manager::open(&temp.path().join("vm")).unwrap();
    let mut record = interrupted(config.clone(), Phase::Recovered);
    record.disk_prepared = None;
    owner.save(&record).unwrap();
    assert!(owner.run_checked(&config, &|| false, false).is_err());
    assert!(!owner.root.join("rootfs.ext4").exists());
}

#[test]
fn legacy_preparing_restart_is_not_proof_of_an_empty_disk() {
    let temp = TempDir::new().unwrap();
    let config = fixture(temp.path(), "#!/bin/sh\nexit 7\n");
    let owner = Manager::open(&temp.path().join("vm")).unwrap();
    let mut record = interrupted(config.clone(), Phase::Preparing);
    record.disk_prepared = None;
    owner.save(&record).unwrap();
    let recovered = owner.recover().unwrap();
    assert_eq!(recovered.disk_prepared, Some(true));
    assert!(owner.run_checked(&config, &|| false, false).is_err());
    assert!(!owner.root.join("rootfs.ext4").exists());
}

#[test]
fn disk_replacement_is_refused_when_it_disappears_during_launch() {
    let temp = TempDir::new().unwrap();
    let config = fixture(temp.path(), "#!/bin/sh\nexit 7\n");
    let owner = Manager::open(&temp.path().join("vm")).unwrap();
    owner.run_checked(&config, &|| false, false).unwrap();
    let removed = AtomicBool::new(false);
    let result = owner.run_checked(
        &config,
        &|| {
            if Manager::read(&owner.root)
                .is_ok_and(|r| r.generation == 2 && r.phase == Phase::Preparing)
                && !removed.swap(true, Ordering::Relaxed)
            {
                fs::remove_file(owner.root.join("rootfs.ext4")).unwrap();
            }
            false
        },
        false,
    );
    assert!(
        result.is_err(),
        "disk removed during restart was silently replaced"
    );
    assert!(!owner.root.join("rootfs.ext4").exists());
}

#[test]
fn disk_replacement_rejects_a_dangling_destination_symlink() {
    let temp = TempDir::new().unwrap();
    let config = fixture(temp.path(), "#!/bin/sh\nexit 7\n");
    let owner = Manager::open(&temp.path().join("vm")).unwrap();
    let disk = owner.root.join("rootfs.ext4");
    std::os::unix::fs::symlink(temp.path().join("absent"), &disk).unwrap();
    assert!(owner.run_checked(&config, &|| false, false).is_err());
    assert!(fs::symlink_metadata(disk).unwrap().is_symlink());
}

#[test]
fn retained_disk_restart_does_not_require_source_image() {
    let temp = TempDir::new().unwrap();
    let config = fixture(temp.path(), "#!/bin/sh\nexit 7\n");
    let owner = Manager::open(&temp.path().join("vm")).unwrap();
    owner.run_checked(&config, &|| false, false).unwrap();
    fs::remove_file(&config.rootfs.path).unwrap();
    let result = owner.run_checked(&config, &|| false, false);
    assert!(
        result.is_ok(),
        "a private disk must not depend on its copied source: {result:?}"
    );
    assert_eq!(result.unwrap().exit_code, Some(7));
}

#[test]
fn supervisor_reaps_and_records_exit_and_fences_config_changes() {
    let temp = TempDir::new().unwrap();
    let config = fixture(temp.path(), "#!/bin/sh\nexit 7\n");
    let owner = Manager::open(&temp.path().join("vm")).unwrap();
    let first = owner.run_checked(&config, &|| false, false).unwrap();
    assert_eq!(first.phase, Phase::Exited);
    assert_eq!(first.exit_code, Some(7));
    assert_eq!(first.generation, 1);
    let second = owner.run_checked(&config, &|| false, false).unwrap();
    assert_eq!(second.generation, 2);
    let mut changed = config.clone();
    changed.memory_mib = 256;
    assert!(
        owner
            .run_checked(&changed, &|| false, false)
            .unwrap_err()
            .to_string()
            .contains("configuration differs")
    );
}

fn interrupted(config: Config, phase: Phase) -> Record {
    Record {
        generation: 1,
        phase,
        boot_id: boot_id().unwrap(),
        pid: None,
        start_ticks: None,
        exit_code: None,
        disk_prepared: Some(false),
        config,
    }
}

#[test]
fn shutdown_accepts_complete_204_without_waiting_for_eof() {
    use std::os::unix::net::UnixListener;
    let temp = TempDir::new().unwrap();
    let config = fixture(temp.path(), "#!/bin/sh\nexit 0\n");
    let root = temp.path().join("vm");
    let owner = Manager::open(&root).unwrap();
    let mut record = interrupted(config, Phase::Running);
    record.generation = 7;
    record.pid = Some(std::process::id());
    record.start_ticks = Some(ticks(std::process::id()).unwrap());
    owner.save(&record).unwrap();
    let listener = UnixListener::bind(api_socket(&root, 7)).unwrap();
    let (release, wait) = std::sync::mpsc::channel();
    let peer = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut request = [0; 4096];
        let n = stream.read(&mut request).unwrap();
        assert!(request[..n].starts_with(b"PUT /actions HTTP/1.1"));
        stream
            .write_all(b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\n\r\n")
            .unwrap();
        let _ = wait.recv_timeout(Duration::from_secs(5));
    });
    let result = shutdown(&root);
    release.send(()).unwrap();
    peer.join().unwrap();
    assert!(
        result.is_ok(),
        "204 acknowledgement must not require EOF: {result:?}"
    );
    assert_eq!(Manager::read(&root).unwrap().phase, Phase::Running);
}

#[test]
fn unresolved_spawn_without_identity_is_never_reused() {
    let temp = TempDir::new().unwrap();
    let config = fixture(temp.path(), "#!/bin/sh\nexit 0\n");
    let owner = Manager::open(&temp.path().join("vm")).unwrap();
    owner
        .save(&interrupted(config.clone(), Phase::Starting))
        .unwrap();
    assert!(owner.run_checked(&config, &|| false, false).is_err());
    assert!(
        owner
            .recover()
            .unwrap_err()
            .to_string()
            .contains("uncertain")
    );
    assert!(
        stop(&owner.root)
            .unwrap_err()
            .to_string()
            .contains("uncertain")
    );
}

#[test]
fn recovery_resolves_pre_spawn_and_previous_boot_but_not_live_process() {
    let temp = TempDir::new().unwrap();
    let config = fixture(temp.path(), "#!/bin/sh\nexit 0\n");
    let root = temp.path().join("vm");
    let owner = Manager::open(&root).unwrap();
    owner
        .save(&interrupted(config.clone(), Phase::Preparing))
        .unwrap();
    assert_eq!(owner.recover().unwrap().phase, Phase::Recovered);
    let mut record = interrupted(config, Phase::Running);
    record.pid = Some(std::process::id());
    record.start_ticks = Some(ticks(std::process::id()).unwrap());
    owner.save(&record).unwrap();
    assert!(
        owner
            .recover()
            .unwrap_err()
            .to_string()
            .contains("still alive")
    );
    record.boot_id = "previous boot".into();
    owner.save(&record).unwrap();
    assert_eq!(owner.recover().unwrap().phase, Phase::Recovered);
}

#[test]
fn stop_does_not_signal_a_mismatched_process_identity() {
    let temp = TempDir::new().unwrap();
    let config = fixture(temp.path(), "#!/bin/sh\nexit 0\n");
    let owner = Manager::open(&temp.path().join("vm")).unwrap();
    let mut record = interrupted(config, Phase::Running);
    record.pid = Some(std::process::id());
    record.start_ticks = Some(ticks(std::process::id()).unwrap() + 1);
    owner.save(&record).unwrap();
    stop(&owner.root).unwrap();
    assert!(process(&record).unwrap().is_none());
    assert_eq!(Manager::read(&owner.root).unwrap().phase, Phase::Running);
}

#[test]
fn external_stop_targets_the_vmm_and_supervisor_publishes_exit() {
    let temp = TempDir::new().unwrap();
    let config = fixture(temp.path(), "#!/bin/sh\nexec sleep 30\n");
    let root = temp.path().join("vm");
    let owner = Manager::open(&root).unwrap();
    thread::scope(|scope| {
        let run = scope.spawn(|| owner.run_checked(&config, &|| false, false).unwrap());
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if Manager::read(&root).is_ok_and(|r| r.phase == Phase::Running) {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "supervisor did not publish identity"
            );
            thread::sleep(Duration::from_millis(10));
        }
        assert!(Manager::open(&root).is_err());
        stop(&root).unwrap();
        let result = run.join().unwrap();
        assert_eq!(result.phase, Phase::Exited);
        assert_eq!(result.exit_code, None);
    });
}

#[test]
fn cancellation_stops_and_reaps_a_running_child() {
    let temp = TempDir::new().unwrap();
    let config = fixture(temp.path(), "#!/bin/sh\nexec sleep 30\n");
    let root = temp.path().join("vm");
    let owner = Manager::open(&root).unwrap();
    let cancel = AtomicBool::new(false);
    thread::scope(|scope| {
        let run = scope.spawn(|| {
            owner
                .run_checked(&config, &|| cancel.load(Ordering::Relaxed), false)
                .unwrap()
        });
        let deadline = Instant::now() + Duration::from_secs(5);
        while !Manager::read(&root).is_ok_and(|r| r.phase == Phase::Running) {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        }
        cancel.store(true, Ordering::Relaxed);
        assert_eq!(run.join().unwrap().phase, Phase::Exited);
    });
}

#[test]
fn a_state_directory_under_a_missing_parent_is_named() {
    let temp = TempDir::new().unwrap();
    let root = temp.path().join("missing/vm");
    let error = Manager::open(&root).err().expect("parent is missing");
    assert!(
        error.to_string().contains(&*root.to_string_lossy()),
        "{error}"
    );
    assert_eq!(
        error.downcast_ref::<io::Error>().unwrap().kind(),
        io::ErrorKind::NotFound
    );
}
