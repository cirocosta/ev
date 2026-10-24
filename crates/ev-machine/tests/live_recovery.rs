//! Isolated subreaper: no process-global adoption policy in the library/tests.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "support/live.rs"]
mod live;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod linux {
    use super::live;
    use ev_machine::runtime::{Runtime, RuntimeEvidence, observe_process, terminate_orphan};
    use ev_protocol::machine::{FileIdentity, ProcessIdentity};
    use rustix::process::{
        Pid, PidfdFlags, Signal, WaitOptions, pidfd_open, pidfd_send_signal, waitpid,
    };
    use serde::{Deserialize, Serialize};
    use std::fs::{self, File};
    use std::os::fd::OwnedFd;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};
    use tokio_util::sync::CancellationToken;
    #[derive(Serialize, Deserialize)]
    struct Record {
        process: ProcessIdentity,
        id: String,
        directory: PathBuf,
        root: FileIdentity,
        data: FileIdentity,
    }
    struct Cleanup {
        launcher: Child,
        vmm: Option<(Pid, OwnedFd)>,
    }
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = self.launcher.kill();
            let _ = self.launcher.wait();
            if let Some((pid, fd)) = &self.vmm {
                let _ = pidfd_send_signal(fd, Signal::KILL);
                let _ = waitpid(Some(*pid), WaitOptions::empty());
            }
            // this isolated subreaper starts no other long-lived tasks. Even a
            // launcher failure before publishing its record leaves descendants
            // as directly owned children, not unverified orphan PIDs.
            let me = std::process::id();
            if let Ok(children) = fs::read_to_string(format!("/proc/{me}/task/{me}/children")) {
                for child in children.split_whitespace() {
                    let Some(pid) = child.parse::<i32>().ok().and_then(Pid::from_raw) else {
                        continue;
                    };
                    let Ok(fd) = pidfd_open(pid, PidfdFlags::empty()) else {
                        continue;
                    };
                    let status =
                        fs::read_to_string(format!("/proc/{child}/status")).unwrap_or_default();
                    if status.lines().any(|line| {
                        line.strip_prefix("PPid:")
                            .is_some_and(|p| p.trim() == me.to_string())
                    }) {
                        let _ = pidfd_send_signal(&fd, Signal::KILL);
                        let _ = waitpid(Some(pid), WaitOptions::empty());
                    }
                }
            }
        }
    }
    fn pin_recorded_process(
        expected: &ProcessIdentity,
    ) -> Result<(Pid, OwnedFd), Box<dyn std::error::Error>> {
        let pid = Pid::from_raw(i32::try_from(expected.pid)?)
            .ok_or_else(|| std::io::Error::other("invalid recorded PID"))?;
        let process = pidfd_open(pid, PidfdFlags::empty())?;
        // verify after pinning so PID reuse cannot redirect cleanup.
        if observe_process(expected.pid)? != *expected {
            return Err(std::io::Error::other("recorded process identity changed").into());
        }
        Ok((pid, process))
    }
    fn pinning_regression() {
        let mut expected = observe_process(std::process::id()).unwrap();
        drop(pin_recorded_process(&expected).unwrap());
        expected.start_ticks += 1;
        assert!(
            pin_recorded_process(&expected).is_err(),
            "a recorded PID is not process ownership"
        );
        println!("test recorded_process_pinning_rejects_stale_identity ... ok");
    }
    fn wait(mut predicate: impl FnMut() -> bool) {
        let start = Instant::now();
        while !predicate() {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "live recovery fixture timeout"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn busy(path: &Path) -> bool {
        let file = File::options().read(true).write(true).open(path).unwrap();
        rustix::fs::flock(file, rustix::fs::FlockOperation::NonBlockingLockExclusive).is_err()
    }
    fn supervise(dir: &Path) {
        tokio::runtime::Runtime::new().unwrap().block_on(async {
            let input = live::inputs();
            let cfg = live::retained_config(&input, dir, "1");
            let id = cfg.id.clone();
            let directory = cfg.directory.clone();
            let root = live::identity(&cfg.root_disk);
            let data = live::identity(&cfg.data_disk);
            let runtime = Runtime::start(cfg, CancellationToken::new()).await.unwrap();
            let record = Record {
                process: observe_process(runtime.pid()).unwrap(),
                id,
                directory,
                root,
                data,
            };
            let file = File::create(dir.join("record.json")).unwrap();
            serde_json::to_writer(&file, &record).unwrap();
            file.sync_all().unwrap();
            live::ready(dir, 1).await;
            fs::write(dir.join("ready"), b"ready").unwrap();
            let _ = runtime.wait().await;
            let _ = runtime.close().await;
        });
    }
    pub fn run() {
        let mut args = std::env::args_os().skip(1);
        if args.next().as_deref() == Some(std::ffi::OsStr::new("supervise")) {
            let dir = PathBuf::from(args.next().unwrap());
            supervise(&dir);
            return;
        }
        pinning_regression();
        if std::env::var_os("EV_MICROVM_LIVE_RECOVERY").as_deref()
            != Some(std::ffi::OsStr::new("1"))
        {
            println!(
                "live recovery: skipped (set EV_MICROVM_LIVE_RECOVERY=1 with explicit verified inputs)"
            );
            return;
        }
        println!("running 1 test");
        rustix::process::set_child_subreaper(Pid::from_raw(1)).unwrap();
        let input = live::inputs();
        let dir = live::private();
        let _ = live::config(&input, dir.path(), "1");
        let launcher = Command::new(std::env::current_exe().unwrap())
            .arg("supervise")
            .arg(dir.path())
            .stdin(Stdio::null())
            .stdout(File::create(dir.path().join("launcher.log")).unwrap())
            .stderr(File::create(dir.path().join("launcher.err")).unwrap())
            .spawn()
            .unwrap();
        let mut cleanup = Cleanup {
            launcher,
            vmm: None,
        };
        wait(|| dir.path().join("record.json").exists() && dir.path().join("ready").exists());
        let record: Record =
            serde_json::from_slice(&fs::read(dir.path().join("record.json")).unwrap()).unwrap();
        let (pid, pidfd) = pin_recorded_process(&record.process).unwrap();
        cleanup.vmm = Some((pid, pidfd));
        assert!(busy(&dir.path().join("root.ext4")));
        assert!(busy(&dir.path().join("data.ext4")));
        cleanup.launcher.kill().unwrap();
        assert!(!cleanup.launcher.wait().unwrap().success());
        let before = fs::read_to_string(dir.path().join("log"))
            .unwrap()
            .matches("EV_MICROVM_WRITE")
            .count();
        wait(|| {
            fs::read_to_string(dir.path().join("log"))
                .unwrap()
                .matches("EV_MICROVM_WRITE")
                .count()
                > before
        });
        assert!(busy(&dir.path().join("root.ext4")));
        assert!(busy(&dir.path().join("data.ext4")));
        assert_eq!(observe_process(record.process.pid).unwrap(), record.process);
        let evidence = RuntimeEvidence {
            id: record.id,
            directory: record.directory,
            root: record.root,
            data: record.data,
        };
        let executor = tokio::runtime::Runtime::new().unwrap();
        executor.block_on(async {
            let mut wrong = record.process.clone();
            wrong.start_ticks += 1;
            assert!(
                terminate_orphan(&wrong, &evidence, &CancellationToken::new())
                    .await
                    .is_err()
            );
            assert!(observe_process(record.process.pid).is_ok());
            // recovery must not rely on a responsive or even present API socket.
            fs::remove_file(evidence.directory.join("api")).unwrap();
            tokio::time::timeout(
                Duration::from_secs(5),
                terminate_orphan(&record.process, &evidence, &CancellationToken::new()),
            )
            .await
            .unwrap()
            .unwrap();
        });
        let (_, status) = waitpid(Some(pid), WaitOptions::empty()).unwrap().unwrap();
        assert_eq!(status.terminating_signal(), Some(Signal::KILL.as_raw()));
        cleanup.vmm = None;
        assert!(!busy(&dir.path().join("root.ext4")));
        assert!(!busy(&dir.path().join("data.ext4")));
        println!(
            "test live_supervisor_death_preserves_writer_and_verified_pidfd_orphan_recovery ... ok"
        );
        println!("test result: ok. 1 passed; 0 failed");
    }
}
fn main() {
    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    linux::run();
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
    println!("live recovery: skipped (Linux x86_64 required)");
}
