#![cfg(all(target_os = "linux", target_arch = "x86_64"))]

use ev_machine::cluster::{
    Assets, Launch, Supervisor,
    image::{Content, Recipe, Recipes},
    journal::{self, Journal},
};
use ev_machine::runtime::{self, Runtime};
use ev_protocol::machine::{Create, Phase, State, Stop, Storage, Transition};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_util::sync::CancellationToken;

mod support {
    pub mod live;
    pub mod owned;
}
use support::live::{config, identity, inputs, private, ready};

#[test]
#[ignore = "requires explicit EV_MICROVM_ASSETS and EV_MICROVM_ROOTFS; boots disposable KVM guests"]
fn independent_disks_dirty_restart_and_real_vsock() {
    support::owned::run(|fixture| {
        Box::pin(async move {
            let input = inputs();
            let a = fixture.private();
            let b = fixture.private();
            let first = config(&input, &a, "1");
            let sibling = config(&input, &b, "2");
            let first = fixture.runtime(
                Runtime::start(first, CancellationToken::new())
                    .await
                    .unwrap(),
            );
            let sibling = fixture.runtime(
                Runtime::start(sibling, CancellationToken::new())
                    .await
                    .unwrap(),
            );
            ready(&a, 1).await;
            ready(&b, 1).await;
            let mut stream = tokio::time::timeout(Duration::from_secs(15), async {
                loop {
                    match first.dial(52, &CancellationToken::new()).await {
                        Ok(stream) => break stream,
                        Err(_) => tokio::time::sleep(Duration::from_millis(25)).await,
                    }
                }
            })
            .await
            .unwrap();
            let mut greeting = [0; 15];
            stream.read_exact(&mut greeting).await.unwrap();
            assert_eq!(&greeting, b"EV_VSOCK_HELLO\n");
            let payload = "rust-vsock-transport-".repeat(3000).into_bytes();
            stream.write_all(&payload).await.unwrap();
            let mut echo = vec![0; payload.len()];
            stream.read_exact(&mut echo).await.unwrap();
            assert_eq!(echo, payload);
            drop(stream);
            let root = identity(&a.join("root.ext4"));
            let data = identity(&a.join("data.ext4"));
            first.close().await.unwrap();
            fs::write(a.join("log"), b"").unwrap();
            let mut next = support::live::retained_config(&input, &a, "3");
            next.directory = a.join("next");
            let next = fixture.runtime(
                Runtime::start(next, CancellationToken::new())
                    .await
                    .unwrap(),
            );
            ready(&a, 2).await;
            assert_eq!(identity(&a.join("root.ext4")), root);
            assert_eq!(identity(&a.join("data.ext4")), data);
            assert!(
                fs::read_to_string(b.join("log"))
                    .unwrap()
                    .contains("EV_MICROVM_READY 1")
            );
            println!(
                "live evidence: 2 guests; dirty restart boot count 1 -> 2; {} vsock bytes plus immediate greeting",
                payload.len()
            );
            next.close().await.unwrap();
            sibling.close().await.unwrap();
            assert!(runtime::observe_process(first.pid()).is_err());
            assert!(runtime::observe_process(next.pid()).is_err());
            assert!(runtime::observe_process(sibling.pid()).is_err());
        })
    });
}
#[test]
#[ignore = "requires explicit EV_MICROVM_ASSETS and EV_MICROVM_ROOTFS; boots disposable KVM guest"]
fn journal_assets_prepared_launch_and_owner_two_generations() {
    support::owned::run(|fixture| {
        Box::pin(async move {
            let input = inputs();
            let state = fixture.private();
            let runtime = fixture.private();
            let machine = "2".repeat(32);
            let disks = layout(&state, &runtime, &machine);
            let _ = config(&input, &disks, "1");
            fs::remove_file(disks.join("log")).unwrap();
            let cache = Assets::open(&state.join("assets")).unwrap();
            let vmm = content(&input.vmm);
            let kernel = content(&input.kernel);
            let root = content(&input.root);
            for (content, path) in [(&vmm, &input.vmm), (&kernel, &input.kernel)] {
                cache
                    .import(
                        content,
                        &File::open(path).unwrap(),
                        &CancellationToken::new(),
                    )
                    .await
                    .unwrap();
            }
            let recipe = Recipe {
                schema: 1,
                platform: "linux/amd64".into(),
                boot_api: 1,
                vmm_version: runtime::VERSION.into(),
                vmm,
                kernel,
                root,
                guest_build: "rust-fixture-v1".into(),
                guest_api: 1,
            };
            let image = Recipes::open(&state.join("images"))
                .unwrap()
                .publish(&recipe)
                .unwrap();
            let create = Create {
                id: machine.clone(),
                store_id: "3".repeat(32),
                operation: "1".repeat(32),
                name: "fixture".into(),
                image,
                root_disk: disks.join("root.ext4").to_str().unwrap().into(),
                data_disk: disks.join("data.ext4").to_str().unwrap().into(),
                cpus: 1,
                memory_mib: 128,
                build: recipe.guest_build,
                api: recipe.guest_api,
            };
            let storage = Storage {
                machine: machine.clone(),
                operation: create.operation.clone(),
                root: identity(Path::new(&create.root_disk)),
                data: identity(Path::new(&create.data_disk)),
            };
            let journal_path = state.join("machine.jsonl");
            let mut j = Journal::create(&journal_path, create).unwrap();
            j.append(Transition::Storage(storage.clone())).unwrap();
            assert!(Journal::recover(&journal_path).is_err());
            let launch = Launch::open(&state, &runtime, &machine).unwrap();
            let owner = fixture.supervisor(Supervisor::new(j, launch).unwrap());
            let mut last = None;
            for previous in 0..2 {
                owner
                    .start(uuid::Uuid::new_v4().simple().to_string(), previous)
                    .await
                    .unwrap();
                let running = until(&owner, Phase::Running).await;
                let start = running.start().unwrap();
                let log = disks.join("logs").join(format!("{}.log", start.run.id));
                support::live::ready_log(&log, previous + 1).await;
                assert_exclusive(&disks);
                assert!(owner.status().await.unwrap().fenced);
                assert!(running.ready().is_none());
                owner
                    .stop(Stop {
                        run: start.run.clone(),
                        operation: uuid::Uuid::new_v4().simple().to_string(),
                    })
                    .await
                    .unwrap();
                let stopped = until(&owner, Phase::Stopped).await;
                assert!(!stopped.stopped().unwrap().clean);
                assert_eq!(stopped.storage(), Some(&storage));
                last = Some(stopped);
            }
            owner.close().await.unwrap();
            assert_eq!(journal::read_state(&journal_path).unwrap(), last.unwrap());
            println!(
                "live evidence: canonical cache + prepared launch + durable owner; 2 generations, same inodes, boot count 1 -> 2, unclean stops, no Ready, replay equals owner"
            );
        })
    });
}
fn assert_exclusive(disks: &Path) {
    for name in ["root.ext4", "data.ext4"] {
        let file = File::options()
            .read(true)
            .write(true)
            .open(disks.join(name))
            .unwrap();
        assert!(
            rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive).is_err()
        );
    }
}
fn layout(state: &Path, runtime: &Path, machine: &str) -> std::path::PathBuf {
    for path in [
        state.join("images"),
        state.join("assets"),
        state.join("machines"),
        state.join(format!("machines/{machine}")),
        state.join(format!("machines/{machine}/logs")),
        runtime.join("machines"),
    ] {
        fs::create_dir(&path).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
    }
    state.join(format!("machines/{machine}"))
}
fn content(path: &Path) -> Content {
    let mut file = File::open(path).unwrap();
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 65536];
    loop {
        let n = file.read(&mut buffer).unwrap();
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    Content {
        sha256: format!("{:x}", hash.finalize()),
        bytes: file.metadata().unwrap().len(),
    }
}
async fn until(owner: &Supervisor, phase: Phase) -> State {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let status = owner.status().await.unwrap();
            assert!(status.error.is_none(), "{:?}", status.error);
            if status.recorded.phase() == Some(phase) {
                return status.recorded;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
#[ignore = "requires explicit verified inputs and authorizes HTTPS asset downloads"]
async fn pinned_https_downloads_and_existing_cache_winner() {
    let input = inputs();
    let assets = input.kernel.parent().unwrap();
    let directory = private();
    let cache = Assets::open(directory.path()).unwrap();
    for (name, source) in [
        (
            "firecracker.tgz",
            "https://github.com/firecracker-microvm/firecracker/releases/download/v1.17.0/firecracker-v1.17.0-x86_64.tgz",
        ),
        (
            "vmlinux",
            "https://s3.amazonaws.com/spec.ccfc.min/firecracker-ci/20261008-40f3a4819490-0/x86_64/vmlinux-6.18.51",
        ),
        (
            "alpine.tar.gz",
            "https://dl-cdn.alpinelinux.org/alpine/v3.24/releases/x86_64/alpine-minirootfs-3.24.2-x86_64.tar.gz",
        ),
    ] {
        let expected = content(&assets.join(name));
        let file = cache
            .download(&expected, source, &CancellationToken::new())
            .await
            .unwrap();
        let winner = support::live::file_identity(&file);
        let cached = cache
            .download(
                &expected,
                "https://must-not-contact.invalid/",
                &CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(winner, support::live::file_identity(&cached));
        println!(
            "live evidence: HTTPS pin verified and cached winner retained: {name}, {} bytes",
            expected.bytes
        );
    }
}

fn prepared_cleanup_fixture(
    fixture: &mut support::owned::Fixture,
) -> (
    Supervisor,
    std::path::PathBuf,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    let state = fixture.private();
    let runtime_dir = fixture.private();
    let machine = "2".repeat(32);
    let disks = layout(&state, &runtime_dir, &machine);
    for name in ["root.ext4", "data.ext4", "kernel"] {
        fs::write(disks.join(name), name).unwrap();
    }
    let journal_path = state.join("machine.jsonl");
    let create = Create {
        id: machine.clone(),
        store_id: "3".repeat(32),
        operation: "1".repeat(32),
        name: "fixture".into(),
        image: "a".repeat(64),
        root_disk: disks.join("root.ext4").to_str().unwrap().into(),
        data_disk: disks.join("data.ext4").to_str().unwrap().into(),
        cpus: 1,
        memory_mib: 128,
        build: "fixture-v1".into(),
        api: 1,
    };
    let storage = Storage {
        machine: machine.clone(),
        operation: create.operation.clone(),
        root: identity(Path::new(&create.root_disk)),
        data: identity(Path::new(&create.data_disk)),
    };
    let mut journal = Journal::create(&journal_path, create).unwrap();
    journal.append(Transition::Storage(storage)).unwrap();
    let owner = fixture.supervisor(
        Supervisor::new(
            journal,
            Launch::open(&state, &runtime_dir, &machine).unwrap(),
        )
        .unwrap(),
    );
    (owner, state, runtime_dir, disks)
}

#[test]
fn panic_and_failed_readiness_join_cleanup_before_backing_removal() {
    use std::sync::{Arc, Mutex};
    let compiler_output = private();
    let executable = compiler_output.path().join("firecracker");
    assert!(
        std::process::Command::new("rustc")
            .args(["--edition=2024", "-o"])
            .arg(&executable)
            .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support/firecracker.rs"))
            .status()
            .unwrap()
            .success()
    );
    for mode in ["panic", "readiness", "cleanup-error"] {
        let observed = Arc::new(Mutex::new(None));
        let record = observed.clone();
        let executable = executable.clone();
        let result = std::panic::catch_unwind(move || {
            support::owned::run(|fixture| {
                Box::pin(async move {
                    let (owner, state, runtime_dir, disks) = prepared_cleanup_fixture(fixture);
                    let journal_path = state.join("machine.jsonl");
                    assert_eq!(
                        owner.status().await.unwrap().recorded.phase(),
                        Some(Phase::Prepared)
                    );
                    let runtime = fixture.runtime(
                        Runtime::start(
                            runtime::Config {
                                id: "1".repeat(32),
                                executable,
                                kernel: disks.join("kernel"),
                                root_disk: disks.join("root.ext4"),
                                data_disk: disks.join("data.ext4"),
                                directory: runtime_dir.join("run"),
                                cpus: 1,
                                memory_mib: 128,
                                log: Some(File::create(disks.join("log")).unwrap()),
                            },
                            CancellationToken::new(),
                        )
                        .await
                        .unwrap(),
                    );
                    *record.lock().unwrap() =
                        Some((runtime.pid(), state, runtime_dir, journal_path));
                    if mode == "cleanup-error" {
                        fs::write(runtime.directory().join("foreign"), b"retain").unwrap();
                    }
                    if mode == "readiness" {
                        support::live::ready_log_with_timeout(
                            &disks.join("log"),
                            1,
                            Duration::from_millis(1),
                        )
                        .await;
                        unreachable!("fixture cannot emit guest readiness");
                    }
                    panic!("intentional live fixture panic");
                })
            });
        });
        let panic = result.expect_err("failure path did not panic");
        let message = panic
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| panic.downcast_ref::<&str>().copied())
            .unwrap();
        assert!(
            message.contains(if mode == "readiness" {
                "guest did not reach synthetic readiness"
            } else {
                "intentional live fixture panic"
            }),
            "{message}"
        );
        let (pid, state, runtime_dir, journal_path) = observed.lock().unwrap().take().unwrap();
        assert!(
            runtime::observe_process(pid).is_err(),
            "cleanup did not reap child"
        );
        if mode == "cleanup-error" {
            assert!(state.exists() && runtime_dir.join("run/foreign").exists());
            // the cleanup owner joined even though endpoint cleanup failed. The
            // retained journal can be exclusively recovered before any removal.
            Journal::recover(&journal_path).unwrap().close().unwrap();
            for name in ["root.ext4", "data.ext4"] {
                let disk = File::options()
                    .read(true)
                    .write(true)
                    .open(state.join(format!("machines/{}/{name}", "2".repeat(32))))
                    .unwrap();
                rustix::fs::flock(&disk, rustix::fs::FlockOperation::NonBlockingLockExclusive)
                    .unwrap();
            }
            fs::remove_dir_all(state).unwrap();
            fs::remove_dir_all(runtime_dir).unwrap();
        } else {
            assert!(!state.exists() && !runtime_dir.exists());
        }
        println!("live fixture failure evidence: {mode}; child reaped, cleanup owner joined");
    }
}
