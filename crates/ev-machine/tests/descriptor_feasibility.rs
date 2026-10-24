//! Linux feasibility oracle, not the future production launcher. Stdio provides
//! safe borrowed access to inherited locked descriptions without raw-fd adoption.
//! Extra inherited executable/kernel descriptors remain open until process exit.

#[cfg(target_os = "linux")]
mod linux {
    use command_fds::{CommandFdExt, FdMapping};
    use rustix::fs::{FlockOperation, SeekFrom, flock, seek};
    use rustix::io::{FdFlags, fcntl_getfd};
    use rustix::process::{Pid, PidfdFlags, Signal, WaitOptions, pidfd_open, pidfd_send_signal};
    use std::fs::{self, File, OpenOptions};
    use std::io::{Seek, SeekFrom as StdSeekFrom};
    use std::os::fd::{AsFd, AsRawFd, OwnedFd};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    const TIMEOUT: Duration = Duration::from_secs(15);

    fn until(mut predicate: impl FnMut() -> bool) {
        let start = Instant::now();
        while !predicate() {
            assert!(start.elapsed() < TIMEOUT, "fixture timed out");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    fn disk(path: &Path) -> File {
        OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .unwrap()
    }
    fn locked(file: &File) {
        assert_eq!(
            flock(file, FlockOperation::NonBlockingLockExclusive),
            Err(rustix::io::Errno::WOULDBLOCK)
        );
    }
    fn same_inode(a: &Path, b: &Path) {
        let a = fs::metadata(a).unwrap();
        let b = fs::metadata(b).unwrap();
        assert_eq!((a.dev(), a.ino()), (b.dev(), b.ino()));
    }
    fn cloexec(file: impl AsFd) {
        assert!(fcntl_getfd(file).unwrap().contains(FdFlags::CLOEXEC));
    }

    struct Sentinel {
        child: Child,
        process: OwnedFd,
    }
    impl Drop for Sentinel {
        fn drop(&mut self) {
            let _ = pidfd_send_signal(&self.process, Signal::KILL);
            let _ = self.child.wait();
        }
    }

    struct Holder {
        process: OwnedFd,
        unreaped: Option<Pid>,
    }

    struct Cleanup {
        launcher: Child,
        holder: Option<Holder>,
    }
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let group = Pid::from_child(&self.launcher);
            if self.holder.is_none() {
                // before the holder handshake, this unreaped group leader pins
                // the group we created. Never discover signal targets via files.
                let _ = rustix::process::kill_process_group(group, Signal::KILL);
            }
            let _ = self.launcher.kill();
            let _ = self.launcher.wait();
            if let Some(holder) = &self.holder {
                let _ = pidfd_send_signal(&holder.process, Signal::KILL);
                if let Some(pid) = holder.unreaped {
                    let start = Instant::now();
                    while start.elapsed() < TIMEOUT {
                        match rustix::process::waitpid(Some(pid), WaitOptions::NOHANG) {
                            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                            _ => break,
                        }
                    }
                }
            } else {
                let start = Instant::now();
                while start.elapsed() < TIMEOUT {
                    match rustix::process::waitpgid(group, WaitOptions::NOHANG) {
                        Ok(Some(_)) => (),
                        Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                        Err(_) => break,
                    }
                }
            }
        }
    }

    pub fn run() {
        let mut args = std::env::args_os().skip(1);
        match args.next().and_then(|s| s.into_string().ok()).as_deref() {
            Some("launcher") => launcher(Path::new(&args.next().unwrap())),
            Some("holder") => holder(Path::new(&args.next().unwrap())),
            Some("probe") => probe(Path::new(&args.next().unwrap())),
            Some("sentinel") => std::thread::sleep(TIMEOUT * 2),
            _ => oracle(),
        }
    }

    fn oracle() {
        println!("running 1 test");
        // this standalone fixture owns all children, including the adopted holder.
        rustix::process::set_child_subreaper(Pid::from_raw(1)).unwrap();
        let dir = tempfile::Builder::new()
            .permissions(fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        for name in ["root", "data"] {
            fs::write(dir.path().join(name), [0; 8192]).unwrap();
        }
        let launcher = Command::new(std::env::current_exe().unwrap())
            .arg("launcher")
            .arg(dir.path())
            .process_group(0)
            .spawn()
            .unwrap();
        let mut cleanup = Cleanup {
            launcher,
            holder: None,
        };
        until(|| dir.path().join("launcher.ready").exists());
        let pid: i32 = fs::read_to_string(dir.path().join("holder.pid"))
            .unwrap()
            .parse()
            .unwrap();
        let holder = pidfd_open(Pid::from_raw(pid).unwrap(), PidfdFlags::empty()).unwrap();
        cleanup.holder = Some(Holder {
            process: holder.try_clone().unwrap(),
            unreaped: Pid::from_raw(pid),
        });
        let launcher = pidfd_open(Pid::from_child(&cleanup.launcher), PidfdFlags::empty()).unwrap();
        let root = disk(&dir.path().join("root"));
        let data = disk(&dir.path().join("data"));
        locked(&root);
        locked(&data);
        // abrupt launcher death must not release either writer lock.
        pidfd_send_signal(&launcher, Signal::KILL).unwrap();
        assert!(!cleanup.launcher.wait().unwrap().success());
        locked(&root);
        locked(&data);
        assert!(dir.path().join("holder.ready").exists());
        // the retained pidfd, not an unverified PID, targets the fixture we own.
        pidfd_send_signal(&holder, Signal::KILL).unwrap();
        until(|| flock(&root, FlockOperation::NonBlockingLockExclusive).is_ok());
        flock(&data, FlockOperation::NonBlockingLockExclusive).unwrap();
        let status = rustix::process::waitpid(Pid::from_raw(pid), WaitOptions::empty())
            .unwrap()
            .unwrap()
            .1;
        cleanup.holder.as_mut().unwrap().unreaped = None;
        assert_eq!(status.terminating_signal(), Some(Signal::KILL.as_raw()));
        let child = Command::new(std::env::current_exe().unwrap())
            .arg("sentinel")
            .spawn()
            .unwrap();
        let process = pidfd_open(Pid::from_child(&child), PidfdFlags::empty()).unwrap();
        let mut sentinel = Sentinel { child, process };
        // a stale/replaced pidfile must never become cleanup authority. The
        // sentinel is ours, so this regression cannot target unrelated processes.
        fs::write(
            dir.path().join("holder.pid"),
            sentinel.child.id().to_string(),
        )
        .unwrap();
        drop(cleanup);
        let untouched = matches!(sentinel.child.try_wait(), Ok(None));
        drop(sentinel);
        assert!(untouched, "cleanup signaled a pidfile-selected process");
        println!("test inherited_locked_descriptions_pinned_exec_and_parent_cloexec ... ok");
        println!("test result: ok. 1 passed; 0 failed");
    }

    // the oracle subreaper owns this child's reap; waiting here can release its
    // PID before the oracle captures its pidfd and make cleanup target reuse.
    #[allow(clippy::zombie_processes)]
    fn launcher(dir: &Path) {
        let mut root = disk(&dir.join("root"));
        let mut data = disk(&dir.join("data"));
        for file in [&root, &data] {
            flock(file, FlockOperation::NonBlockingLockExclusive).unwrap();
            cloexec(file);
        }
        root.seek(StdSeekFrom::Start(1237)).unwrap();
        data.seek(StdSeekFrom::Start(1238)).unwrap();
        let executable_path = dir.join("executable");
        fs::copy(std::env::current_exe().unwrap(), &executable_path).unwrap();
        let executable = File::open(&executable_path).unwrap();
        fs::write(dir.join("kernel"), "verified-kernel").unwrap();
        let kernel = File::open(dir.join("kernel")).unwrap();
        // replace paths after verification: exec and inherited kernel must still
        // refer to the old inodes. The replacement is deliberately not executable.
        fs::rename(&executable_path, dir.join("pinned-executable")).unwrap();
        fs::write(&executable_path, "wrong executable").unwrap();
        fs::rename(dir.join("kernel"), dir.join("pinned-kernel")).unwrap();
        fs::write(dir.join("kernel"), "wrong kernel").unwrap();
        let inherited: Vec<OwnedFd> = [&root, &data, &executable, &kernel]
            .into_iter()
            .map(|f| f.as_fd().try_clone_to_owned().unwrap())
            .collect();
        for fd in &inherited {
            cloexec(fd);
        }
        let mapping_fds: Vec<_> = inherited.iter().map(AsRawFd::as_raw_fd).collect();
        let probe_dir = dir.to_owned();
        let probe = std::thread::spawn(move || {
            for _ in 0..24 {
                assert!(
                    Command::new(std::env::current_exe().unwrap())
                        .arg("probe")
                        .arg(&probe_dir)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .status()
                        .unwrap()
                        .success()
                );
            }
        });
        // command-fds applies dup/CLOEXEC changes only in its child pre_exec hook.
        // No unsafe code or process-wide CLOEXEC clearing is needed here.
        let mut command = Command::new("/proc/self/fd/3");
        command.arg("holder").arg(dir);
        command
            .fd_mappings(
                inherited
                    .into_iter()
                    .zip([0, 1, 3, 4])
                    .map(|(parent_fd, child_fd)| FdMapping {
                        parent_fd,
                        child_fd,
                    })
                    .collect(),
            )
            .unwrap();
        let mut child = command.spawn().unwrap();
        fs::write(dir.join("holder.pid"), child.id().to_string()).unwrap();
        for fd in mapping_fds {
            // these exact descriptors are now owned by Command, not by the
            // original File handles; inspect without adopting raw ownership.
            let info = fs::read_to_string(format!("/proc/self/fdinfo/{fd}")).unwrap();
            let flags = info
                .lines()
                .find_map(|line| line.strip_prefix("flags:\t"))
                .unwrap();
            assert_ne!(u32::from_str_radix(flags, 8).unwrap() & 0o2_000_000, 0);
        }
        until(|| dir.join("holder.ready").exists());
        // shared offsets plus lock acquisition in the child distinguish dup'd
        // open descriptions from independently reopened matching inodes.
        assert_eq!(root.stream_position().unwrap(), 2468);
        assert_eq!(data.stream_position().unwrap(), 2469);
        for fd in [&root, &data, &executable, &kernel] {
            cloexec(fd);
        }
        probe.join().unwrap();
        fs::write(dir.join("launcher.ready"), "ready").unwrap();
        std::thread::sleep(TIMEOUT * 2);
        // emergency timeout only; the oracle normally kills this launcher.
        // leave the holder unreaped for the oracle's subreaper. Its PID must
        // stay reserved even if the oracle was delayed before opening its pidfd.
        let _ = child.kill();
        panic!("launcher not killed by oracle");
    }

    fn holder(dir: &Path) {
        same_inode(Path::new("/proc/self/exe"), &dir.join("pinned-executable"));
        same_inode(Path::new("/proc/self/fd/0"), &dir.join("root"));
        same_inode(Path::new("/proc/self/fd/1"), &dir.join("data"));
        same_inode(Path::new("/proc/self/fd/4"), &dir.join("pinned-kernel"));
        assert_eq!(
            fs::read_to_string("/proc/self/fd/4").unwrap(),
            "verified-kernel"
        );
        for (fd, offset) in [
            (std::io::stdin().as_fd(), 1237),
            (std::io::stdout().as_fd(), 1238),
        ] {
            flock(fd, FlockOperation::NonBlockingLockExclusive).unwrap();
            assert_eq!(seek(fd, SeekFrom::Current(0)).unwrap(), offset);
            seek(fd, SeekFrom::Start(offset + 1231)).unwrap();
        }
        fs::write(dir.join("holder.ready"), "ready").unwrap();
        std::thread::sleep(TIMEOUT * 2);
    }

    fn probe(dir: &Path) {
        for entry in fs::read_dir("/proc/self/fd").unwrap() {
            let entry = entry.unwrap();
            if let Ok(target) = fs::read_link(entry.path()) {
                assert!(
                    !target.starts_with(dir),
                    "unrelated exec inherited {}",
                    target.display()
                );
            }
        }
    }
}

fn main() {
    #[cfg(target_os = "linux")]
    linux::run();
    #[cfg(not(target_os = "linux"))]
    println!("descriptor feasibility: skipped (requires Linux /proc and pidfd)");
}
