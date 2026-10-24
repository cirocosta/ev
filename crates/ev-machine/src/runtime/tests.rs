use super::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

// exercise the unsupported API on Linux too, without changing platform cfgs.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[allow(dead_code)]
#[path = "unsupported.rs"]
mod unsupported_api;

#[tokio::test]
async fn vsock_ack_exact_and_guest_bytes_retained() {
    for ack in [
        "OK 4294967294\nhello",
        "OK 0\n",
        "OK 01\n",
        "OK +1\n",
        "OK 4294967295\n",
        "NO 1\n",
        "OK 1\r\n",
        "01234567890123",
    ] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("vsock");
        let listener = tokio::net::UnixListener::bind(&path).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut request = [0; 11];
            stream.read_exact(&mut request).await.unwrap();
            assert_eq!(&request, b"CONNECT 52\n");
            stream.write_all(ack.as_bytes()).await.unwrap();
        });
        let result = dial_vsock(&path, 52, &CancellationToken::new()).await;
        if ack.ends_with("hello") {
            let mut stream = result.unwrap();
            let mut bytes = [0; 5];
            stream.read_exact(&mut bytes).await.unwrap();
            assert_eq!(&bytes, b"hello");
        } else {
            assert!(result.is_err(), "accepted {ack:?}");
        }
        server.await.unwrap();
    }
    assert!(
        dial_vsock(
            std::path::Path::new("/unused"),
            0,
            &CancellationToken::new()
        )
        .await
        .is_err()
    );
    assert!(
        dial_vsock(
            std::path::Path::new("/unused"),
            u32::MAX,
            &CancellationToken::new()
        )
        .await
        .is_err()
    );
}
#[tokio::test]
async fn vsock_handshake_cancellation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vsock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    let cancel = CancellationToken::new();
    let token = cancel.clone();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        token.cancel();
        let mut bytes = Vec::new();
        let _ = stream.read_to_end(&mut bytes).await;
    });
    assert!(matches!(
        dial_vsock(&path, 52, &cancel).await,
        Err(Error::Canceled)
    ));
    server.await.unwrap();
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod process {
    use super::*;
    use crate::{fsutil, testutil as t};
    use rustix::fs::{FlockOperation, OFlags, flock};
    use std::fs::{self, File};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    fn config(dir: &std::path::Path, id: &str) -> Config {
        for name in ["root", "data", "kernel"] {
            t::write(&dir.join(name), name.as_bytes());
        }
        Config {
            id: id.repeat(32),
            executable: t::fixture().into(),
            kernel: dir.join("kernel"),
            root_disk: dir.join("root"),
            data_disk: dir.join("data"),
            directory: dir.join("run"),
            cpus: 1,
            memory_mib: 128,
            log: Some(File::create(dir.join("log")).unwrap()),
        }
    }
    fn available(path: &std::path::Path) -> bool {
        let file = fsutil::open(path, OFlags::RDWR).unwrap();
        flock(file, FlockOperation::NonBlockingLockExclusive).is_ok()
    }
    async fn await_available(path: &std::path::Path) {
        // an unrelated concurrent fork can briefly retain CLOEXEC descriptions
        // until exec. Never solve that by unlocking a VMM's shared description.
        tokio::time::timeout(Duration::from_secs(2), async {
            while !available(path) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("disk lock remained after owned child reap");
    }
    #[tokio::test]
    async fn cancellation_concurrent_close_reaps_and_releases() {
        let dir = t::private_dir();
        let c = config(dir.path(), "1");
        let data = c.data_disk.clone();
        let run = c.directory.clone();
        let cancel = CancellationToken::new();
        let runtime = Arc::new(Runtime::start(c, cancel.clone()).await.unwrap());
        assert!(!available(&data));
        fs::rename(&data, dir.path().join("retained")).unwrap();
        assert_eq!(
            fs::read(format!("/proc/{}/fd/4", runtime.pid())).unwrap(),
            b"data"
        );
        cancel.cancel();
        let mut joins = Vec::new();
        for _ in 0..8 {
            let r = runtime.clone();
            joins.push(tokio::spawn(async move {
                r.close().await.unwrap();
            }));
        }
        for join in joins {
            join.await.unwrap();
        }
        assert!(runtime.wait().await.unwrap().forced);
        await_available(&dir.path().join("retained")).await;
        assert!(!run.exists());
        assert!(observe_process(runtime.pid()).is_err());
    }
    #[tokio::test]
    async fn failed_start_kills_joins_and_retains_storage() {
        for id in ["2", "3", "4", "7"] {
            let dir = t::private_dir();
            let c = config(dir.path(), id);
            let run = c.directory.clone();
            let cancel = CancellationToken::new();
            let token = cancel.clone();
            let timer = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(250)).await;
                token.cancel();
            });
            assert!(Runtime::start(c, cancel).await.is_err());
            timer.abort();
            let _ = timer.await;
            assert!(!run.exists());
            await_available(&dir.path().join("root")).await;
            await_available(&dir.path().join("data")).await;
            let log = fs::read_to_string(dir.path().join("log")).unwrap();
            let pid = log.trim().strip_prefix("pid=").unwrap().parse().unwrap();
            assert!(observe_process(pid).is_err(), "child not reaped");
        }
    }
    #[tokio::test]
    async fn missing_link_fifo_alias_and_existing_directory_refused() {
        let dir = t::private_dir();
        let c = config(dir.path(), "1");
        fs::remove_file(&c.data_disk).unwrap();
        assert!(Runtime::start(c, CancellationToken::new()).await.is_err());
        assert!(!dir.path().join("data").exists());
        for kind in ["symlink", "fifo", "alias", "directory"] {
            let dir = t::private_dir();
            let c = config(dir.path(), "1");
            if kind == "directory" {
                fs::create_dir(&c.directory).unwrap();
                t::write(&c.directory.join("foreign"), b"retain");
            } else {
                fs::remove_file(&c.data_disk).unwrap();
                match kind {
                    "symlink" => std::os::unix::fs::symlink(&c.root_disk, &c.data_disk).unwrap(),
                    "fifo" => rustix::fs::mknodat(
                        rustix::fs::CWD,
                        &c.data_disk,
                        rustix::fs::FileType::Fifo,
                        rustix::fs::Mode::from_raw_mode(0o600),
                        0,
                    )
                    .unwrap(),
                    _ => fs::hard_link(&c.root_disk, &c.data_disk).unwrap(),
                }
            }
            assert!(
                Runtime::start(c, CancellationToken::new()).await.is_err(),
                "accepted {kind}"
            );
            if kind == "directory" {
                assert_eq!(fs::read(dir.path().join("run/foreign")).unwrap(), b"retain");
            }
        }
    }
    #[tokio::test]
    async fn dropped_start_and_runtime_keep_dedicated_reap_ownership() {
        let dir = t::private_dir();
        let c = config(dir.path(), "2");
        let future = tokio::spawn(Runtime::start(c, CancellationToken::new()));
        while !dir.path().join("run/api").exists() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        future.abort();
        let _ = future.await;
        // inner startup owns its fixed 10s budget, not the canceled caller.
        tokio::time::timeout(Duration::from_secs(12), async {
            while dir.path().join("run").exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .unwrap();
        await_available(&dir.path().join("data")).await;
        let c = config(dir.path(), "1");
        let runtime = Runtime::start(c, CancellationToken::new()).await.unwrap();
        let pid = runtime.pid();
        drop(runtime);
        tokio::time::timeout(Duration::from_secs(2), async {
            while observe_process(pid).is_ok() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
    }
    #[test]
    fn closed_stdin_preserves_mapped_disks_and_prepared_assets() {
        const MODE: &str = "EV_MACHINE_CLOSED_STDIN_CASE";
        let Ok(mode) = std::env::var(MODE) else {
            for mode in ["root", "kernel", "executable"] {
                let status = std::process::Command::new(std::env::current_exe().unwrap())
                    .args([
                        "--exact",
                        "runtime::tests::process::closed_stdin_preserves_mapped_disks_and_prepared_assets",
                        "--nocapture",
                    ])
                    .env(MODE, mode)
                    .status()
                    .unwrap();
                assert!(status.success(), "closed stdin case {mode} failed");
            }
            return;
        };
        let dir = t::private_dir();
        let c = config(dir.path(), "1");
        let executor = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        // only this isolated subprocess closes stdin, after executor creation.
        // no reader borrows fd 0 here; the test exits without using stdin again.
        #[allow(unsafe_code)]
        unsafe {
            rustix::io::close(0);
        }
        let prepared = if mode == "root" {
            None
        } else {
            let first = File::open(if mode == "kernel" {
                &c.kernel
            } else {
                t::fixture()
            })
            .unwrap();
            assert_eq!(std::os::fd::AsRawFd::as_raw_fd(&first), 0);
            let (kernel, executable) = if mode == "kernel" {
                (first, File::open(t::fixture()).unwrap())
            } else {
                (File::open(&c.kernel).unwrap(), first)
            };
            Some(super::super::linux::LaunchPrepared {
                executable_size: executable.metadata().unwrap().len(),
                kernel_size: kernel.metadata().unwrap().len(),
                executable,
                kernel,
                root: fsutil::identity(&File::open(&c.root_disk).unwrap()).unwrap(),
                data: fsutil::identity(&File::open(&c.data_disk).unwrap()).unwrap(),
            })
        };
        executor.block_on(async {
            let expected = [&c.root_disk, &c.data_disk, &c.kernel, &c.executable]
                .map(|path| fsutil::identity(&File::open(path).unwrap()).unwrap());
            let evidence = RuntimeEvidence {
                id: c.id.clone(),
                directory: c.directory.clone(),
                root: expected[0].clone(),
                data: expected[1].clone(),
            };
            let runtime = if let Some(prepared) = prepared {
                Runtime::start_prepared(c, prepared, CancellationToken::new()).await
            } else {
                Runtime::start(c, CancellationToken::new()).await
            }
            .unwrap();
            let inherited = (3..=6)
                .map(|fd| {
                    fsutil::identity(
                        &File::open(format!("/proc/{}/fd/{fd}", runtime.pid())).unwrap(),
                    )
                    .unwrap()
                })
                .collect::<Vec<_>>();
            let root_busy = !available(&dir.path().join("root"));
            let data_busy = !available(&dir.path().join("data"));
            // the orphan oracle also proves these are the inherited locked open
            // descriptions, not separately opened copies of the same inodes.
            let proof = terminate_orphan(
                &observe_process(runtime.pid()).unwrap(),
                &evidence,
                &CancellationToken::new(),
            )
            .await;
            let _ = runtime.close().await;
            assert_eq!(inherited, expected);
            assert!(root_busy && data_busy);
            proof.unwrap();
            await_available(&dir.path().join("root")).await;
            await_available(&dir.path().join("data")).await;
            assert!(observe_process(runtime.pid()).is_err());
        });
    }

    #[tokio::test]
    async fn pinned_assets_and_replaced_storage_checks() {
        let dir = t::private_dir();
        let c = config(dir.path(), "1");
        let executable = File::open(t::fixture()).unwrap();
        let kernel = File::open(&c.kernel).unwrap();
        let root = fsutil::identity(&File::open(&c.root_disk).unwrap()).unwrap();
        let data = fsutil::identity(&File::open(&c.data_disk).unwrap()).unwrap();
        let prepared = super::super::linux::LaunchPrepared {
            executable_size: executable.metadata().unwrap().len(),
            kernel_size: kernel.metadata().unwrap().len(),
            executable,
            kernel,
            root,
            data,
        };
        let mut c = c;
        c.executable = dir.path().join("missing-executable");
        fs::rename(&c.kernel, dir.path().join("old-kernel")).unwrap();
        t::write(&c.kernel, b"wrong kernel");
        let runtime = Runtime::start_prepared(c, prepared, CancellationToken::new())
            .await
            .unwrap();
        assert_eq!(
            fs::read(format!("/proc/{}/fd/5", runtime.pid())).unwrap(),
            b"kernel"
        );
        runtime.close().await.unwrap();
        let c = config(dir.path(), "1");
        let executable = File::open(t::fixture()).unwrap();
        let kernel = File::open(&c.kernel).unwrap();
        let root = fsutil::identity(&File::open(&c.root_disk).unwrap()).unwrap();
        let mut data = fsutil::identity(&File::open(&c.data_disk).unwrap()).unwrap();
        data.inode += 1;
        let prepared = super::super::linux::LaunchPrepared {
            executable_size: executable.metadata().unwrap().len(),
            kernel_size: kernel.metadata().unwrap().len(),
            executable,
            kernel,
            root,
            data,
        };
        assert!(
            Runtime::start_prepared(c, prepared, CancellationToken::new())
                .await
                .is_err()
        );
    }
    #[tokio::test]
    async fn orphan_mismatch_never_signals_then_verified_pidfd_termination() {
        let dir = t::private_dir();
        let c = config(dir.path(), "1");
        let root = fsutil::identity(&File::open(&c.root_disk).unwrap()).unwrap();
        let data = fsutil::identity(&File::open(&c.data_disk).unwrap()).unwrap();
        let evidence = RuntimeEvidence {
            id: c.id.clone(),
            directory: c.directory.clone(),
            root,
            data,
        };
        let runtime = Runtime::start(c, CancellationToken::new()).await.unwrap();
        let expected = observe_process(runtime.pid()).unwrap();
        for kind in [
            "boot",
            "start",
            "executable",
            "incarnation",
            "directory",
            "disk",
        ] {
            let mut p = expected.clone();
            let mut e = evidence.clone();
            match kind {
                "boot" => p.boot_id = "00000000-0000-0000-0000-000000000001".into(),
                "start" => p.start_ticks += 1,
                "executable" => p.executable.inode += 1,
                "incarnation" => e.id = "2".repeat(32),
                "directory" => e.directory = dir.path().join("foreign"),
                _ => e.data.inode += 1,
            }
            assert!(
                terminate_orphan(&p, &e, &CancellationToken::new())
                    .await
                    .is_err(),
                "accepted {kind}"
            );
            assert_eq!(observe_process(runtime.pid()).unwrap(), expected);
        }
        let canceled = CancellationToken::new();
        canceled.cancel();
        assert!(
            terminate_orphan(&expected, &evidence, &canceled)
                .await
                .is_err()
        );
        assert!(observe_process(runtime.pid()).is_ok());
        terminate_orphan(&expected, &evidence, &CancellationToken::new())
            .await
            .unwrap();
        let exit = runtime.wait().await.unwrap();
        assert_eq!(exit.signal, Some(9));
        assert!(!exit.forced);
        assert!(runtime.close().await.is_err());
    }
    #[test]
    fn reaper_outlives_the_async_executor() {
        let dir = t::private_dir();
        let c = config(dir.path(), "1");
        let executor = tokio::runtime::Runtime::new().unwrap();
        let runtime = executor
            .block_on(Runtime::start(c, CancellationToken::new()))
            .unwrap();
        let pid = runtime.pid();
        drop(executor);
        drop(runtime);
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while observe_process(pid).is_ok() || !available(&dir.path().join("data")) {
            assert!(
                std::time::Instant::now() < deadline,
                "dedicated reaper did not finish"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    #[tokio::test]
    async fn orphan_recovery_refuses_unlocked_and_separately_locked_descriptions() {
        use command_fds::{CommandFdExt, FdMapping};
        use std::process::{Command, Stdio};
        struct Child(std::process::Child);
        impl Drop for Child {
            fn drop(&mut self) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
        let dir = t::private_dir();
        let c = config(dir.path(), "1");
        fs::create_dir(&c.directory).unwrap();
        let root = fsutil::open(&c.root_disk, OFlags::RDWR).unwrap();
        let data = fsutil::open(&c.data_disk, OFlags::RDWR).unwrap();
        let evidence = RuntimeEvidence {
            id: c.id.clone(),
            directory: c.directory.clone(),
            root: fsutil::identity(&root).unwrap(),
            data: fsutil::identity(&data).unwrap(),
        };
        let mut command = Command::new(t::fixture());
        command
            .args(["--id", &c.id, "--api-sock"])
            .arg(c.directory.join("api"))
            .current_dir(&c.directory)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        command
            .fd_mappings(vec![
                FdMapping {
                    parent_fd: root.try_clone().unwrap().into(),
                    child_fd: 3,
                },
                FdMapping {
                    parent_fd: data.try_clone().unwrap().into(),
                    child_fd: 4,
                },
            ])
            .unwrap();
        let mut child = Child(command.spawn().unwrap());
        drop(command);
        let expected = observe_process(child.0.id()).unwrap();
        assert!(
            terminate_orphan(&expected, &evidence, &CancellationToken::new())
                .await
                .is_err()
        );
        let other_root = fsutil::open(&c.root_disk, OFlags::RDWR).unwrap();
        let other_data = fsutil::open(&c.data_disk, OFlags::RDWR).unwrap();
        flock(&other_root, FlockOperation::NonBlockingLockExclusive).unwrap();
        flock(&other_data, FlockOperation::NonBlockingLockExclusive).unwrap();
        assert!(
            terminate_orphan(&expected, &evidence, &CancellationToken::new())
                .await
                .is_err()
        );
        assert_eq!(observe_process(child.0.id()).unwrap(), expected);
        drop((other_root, other_data));
        // locking the actual shared descriptions now supplies inherited proof.
        flock(&root, FlockOperation::NonBlockingLockExclusive).unwrap();
        flock(&data, FlockOperation::NonBlockingLockExclusive).unwrap();
        terminate_orphan(&expected, &evidence, &CancellationToken::new())
            .await
            .unwrap();
        assert!(!child.0.wait().unwrap().success());
    }

    #[tokio::test]
    async fn cleanup_retains_unknown_entries() {
        let dir = t::private_dir();
        let c = config(dir.path(), "1");
        let runtime = Runtime::start(c, CancellationToken::new()).await.unwrap();
        t::write(&runtime.directory().join("foreign"), b"retain");
        assert!(runtime.close().await.is_err());
        assert_eq!(
            fs::read(runtime.directory().join("foreign")).unwrap(),
            b"retain"
        );
        fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    }
}
