use super::*;
use std::sync::Barrier;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
use std::time::Duration;

const ONE: NonZeroUsize = NonZeroUsize::MIN;

#[derive(Default)]
struct Fake {
    starts: AtomicUsize,
    live: AtomicBool,
    lose_reply: bool,
}

impl Supervisor for Fake {
    fn start(&self, _: &Generation, permit: &Path, _: Launch) -> Result<()> {
        assert!(permit.exists());
        self.starts.fetch_add(1, SeqCst);
        self.live.store(true, SeqCst);
        if self.lose_reply {
            return Err("start reply lost".into());
        }
        Ok(())
    }

    fn stop_and_confirm_empty(&self, _: &Generation) -> Result<()> {
        if self.live.load(SeqCst) {
            return Err("still populated".into());
        }
        Ok(())
    }
}

fn sleep() -> Launch {
    Launch {
        program: PathBuf::from("/usr/bin/sleep"),
        args: vec!["60".into()],
    }
}

#[test]
fn capacity_one_serializes_independent_admissions() {
    let root = tempfile::tempdir().unwrap();
    let supervisor = Fake::default();
    let barrier = Barrier::new(2);
    std::thread::scope(|s| {
        let attempt = || {
            barrier.wait();
            launch(root.path(), ONE, &supervisor, |_, _| Ok(sleep()))
        };
        let first = s.spawn(attempt);
        let second = s.spawn(attempt);
        assert_ne!(
            first.join().unwrap().is_ok(),
            second.join().unwrap().is_ok()
        );
    });
    assert_eq!(supervisor.starts.load(SeqCst), 1);
}

#[test]
fn repeated_preparation_errors_do_not_consume_capacity() {
    let root = tempfile::tempdir().unwrap();
    let supervisor = Fake::default();
    for _ in 0..2 {
        let error = launch(root.path(), ONE, &supervisor, |_, state| {
            fs::write(state.join("partial"), b"copy")?;
            Err("prepare interrupted".into())
        })
        .unwrap_err();
        assert_eq!(error.to_string(), "prepare interrupted");
        assert_eq!(generations(root.path()).unwrap(), []);
    }
    assert_eq!(supervisor.starts.load(SeqCst), 0);
}

#[test]
fn uncertain_spawn_and_ready_generation_both_hold_capacity_until_empty() {
    for lose_reply in [false, true] {
        let root = tempfile::tempdir().unwrap();
        let supervisor = Fake {
            lose_reply,
            ..Fake::default()
        };
        assert_eq!(
            launch(root.path(), ONE, &supervisor, |_, _| Ok(sleep())).is_err(),
            lose_reply
        );
        let reservation = generations(root.path()).unwrap().pop().unwrap();
        assert!(reap(root.path(), &supervisor, &reservation).is_err());
        assert!(!root.path().join(reservation.name()).join("permit").exists());
        let error = launch(root.path(), ONE, &supervisor, |_, _| {
            panic!("prepared beyond capacity")
        })
        .unwrap_err();
        assert!(error.is::<AtCapacity>(), "{error}");
        assert_eq!(supervisor.starts.load(SeqCst), 1);
        assert_eq!(
            generations(root.path()).unwrap().as_slice(),
            std::slice::from_ref(&reservation)
        );
        supervisor.live.store(false, SeqCst);
        reap(root.path(), &supervisor, &reservation).unwrap();
        assert_eq!(generations(root.path()).unwrap(), []);
    }
}

#[test]
#[ignore = "requires local systemd user manager and visible cgroup v2"]
fn systemd_user_service_is_accounted_for_and_reaped() {
    let root = tempfile::Builder::new()
        .prefix("ev-pool-")
        .tempdir()
        .unwrap();
    let pool = Pool::open(&root.path().join("pool"), ONE).unwrap();
    let generation = pool.launch(|_, _| Ok(sleep())).unwrap();
    // Evaluate checks before cleanup, but don't panic while the service lives.
    let active = control().args(["is-active", &generation.unit()]).output();
    let blocked = pool.launch(|_, _| Err("prepared beyond capacity".into()));
    pool.reap(&generation).unwrap();
    assert_eq!(active.unwrap().stdout, b"active\n");
    assert!(blocked.unwrap_err().to_string().contains("at capacity"));
    assert_eq!(pool.generations().unwrap(), []);
}

#[test]
#[ignore = "requires local systemd user manager and visible cgroup v2"]
fn systemd_retains_reservations_across_launcher_death() {
    use rustix::process::{Signal, getpid, kill_process};
    use std::os::unix::process::ExitStatusExt as _;

    struct LostReply(Systemd);
    impl Supervisor for LostReply {
        fn start(&self, generation: &Generation, permit: &Path, launch: Launch) -> Result<()> {
            self.0.start(generation, permit, launch)?;
            // The real manager accepted the service; kill before reporting that to launch.
            die();
        }

        fn stop_and_confirm_empty(&self, generation: &Generation) -> Result<()> {
            self.0.stop_and_confirm_empty(generation)
        }
    }

    fn die() -> ! {
        kill_process(getpid(), Signal::KILL).unwrap();
        unreachable!("SIGKILL did not terminate launcher");
    }

    const TEST: &str = "linux::pool::tests::systemd_retains_reservations_across_launcher_death";
    if let Some(root) = std::env::var_os("EV_POOL_CRASH_TEST_ROOT") {
        let pool = Pool::open(Path::new(&root), ONE).unwrap();
        let before_spawn = std::env::var_os("EV_POOL_CRASH_TEST_BEFORE_SPAWN").is_some();
        launch(&pool.root, ONE, &LostReply(pool.supervisor), |_, _| {
            if before_spawn {
                die();
            }
            // bound the fixture even if this test itself is killed.
            Ok(Launch {
                program: PathBuf::from("/usr/bin/sleep"),
                args: vec!["12".into()],
            })
        })
        .unwrap();
        panic!("launcher returned despite injected death");
    }
    for before_spawn in [true, false] {
        let parent = tempfile::Builder::new()
            .prefix("ev-pool-")
            .tempdir()
            .unwrap();
        let root = parent.path().join("pool");
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args(["--ignored", "--exact", TEST])
            .env("EV_POOL_CRASH_TEST_ROOT", &root);
        if before_spawn {
            child.env("EV_POOL_CRASH_TEST_BEFORE_SPAWN", "1");
        } else {
            child.env_remove("EV_POOL_CRASH_TEST_BEFORE_SPAWN");
        }
        let exit = child.status().unwrap();
        let pool = Pool::open(&root, ONE).unwrap();
        let owned = pool.generations().unwrap();
        let generation = owned.first().expect("crash lost reservation");
        let active = control().args(["is-active", &generation.unit()]).output();
        let blocked = pool.launch(|_, _| Err("prepared beyond capacity".into()));
        pool.reap(generation).unwrap();
        assert_eq!(owned.len(), 1);
        assert_eq!(exit.signal(), Some(9));
        assert_eq!(active.unwrap().status.success(), !before_spawn);
        assert!(blocked.unwrap_err().to_string().contains("at capacity"));
        assert_eq!(pool.generations().unwrap(), []);
    }
}

#[test]
fn a_slow_generation_does_not_block_other_ledger_operations() {
    use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

    struct BlockStop {
        name: Generation,
        entered: SyncSender<()>,
        resume: std::sync::Mutex<Receiver<()>>,
    }
    impl Supervisor for BlockStop {
        fn start(&self, _: &Generation, _: &Path, _: Launch) -> Result<()> {
            Ok(())
        }
        fn stop_and_confirm_empty(&self, generation: &Generation) -> Result<()> {
            if generation == &self.name {
                self.entered.send(())?;
                self.resume
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(3))?;
            }
            Ok(())
        }
    }

    let root = tempfile::tempdir().unwrap();
    let path = root.path();
    let two = NonZeroUsize::new(2).unwrap();
    let (entered, waiting) = sync_channel(1);
    let (resume, paused) = sync_channel(1);
    let a = std::thread::scope(|s| {
        let prep = s.spawn(move || {
            launch(path, two, &Fake::default(), |_, _| {
                entered.send(())?;
                paused.recv_timeout(Duration::from_secs(3))?;
                Ok(sleep())
            })
        });
        waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        let b = launch(path, two, &Fake::default(), |_, _| Ok(sleep())).unwrap();
        reap(path, &Fake::default(), &b).unwrap();
        resume.send(()).unwrap();
        prep.join().unwrap().unwrap()
    });
    let (entered, waiting) = sync_channel(1);
    let (resume, paused) = sync_channel(1);
    let supervisor = BlockStop {
        name: a.clone(),
        entered,
        resume: std::sync::Mutex::new(paused),
    };
    std::thread::scope(|s| {
        let stop = s.spawn(|| reap(path, &supervisor, &a));
        waiting.recv_timeout(Duration::from_secs(3)).unwrap();
        let b = launch(path, two, &supervisor, |_, _| Ok(sleep())).unwrap();
        assert_eq!(
            {
                let _ledger = lock(path).unwrap();
                generations(path).unwrap().len()
            },
            2
        );
        reap(path, &supervisor, &b).unwrap();
        resume.send(()).unwrap();
        stop.join().unwrap().unwrap();
    });
}

#[test]
#[ignore = "requires local systemd user manager and visible cgroup v2"]
fn systemd_delayed_start_cannot_run_after_release() {
    struct Delayed(std::sync::Mutex<Option<(Generation, PathBuf, Launch)>>);
    impl Supervisor for Delayed {
        fn start(&self, generation: &Generation, permit: &Path, command: Launch) -> Result<()> {
            *self.0.lock().unwrap() = Some((generation.clone(), permit.to_owned(), command));
            Err("submission delayed and caller lost".into())
        }
        fn stop_and_confirm_empty(&self, _: &Generation) -> Result<()> {
            unreachable!();
        }
    }
    let root = tempfile::Builder::new()
        .prefix("ev-pool-")
        .tempdir()
        .unwrap();
    let pool = Pool::open(&root.path().join("pool"), ONE).unwrap();
    let marker = root.path().join("executed");
    let delayed = Delayed(std::sync::Mutex::new(None));
    assert!(
        launch(&pool.root, ONE, &delayed, |_, _| Ok(Launch {
            program: "/usr/bin/touch".into(),
            args: vec![marker.clone().into_os_string()],
        }))
        .is_err()
    );
    let (generation, permit, command) = delayed.0.into_inner().unwrap().unwrap();
    pool.reap(&generation).unwrap();
    assert_eq!(pool.generations().unwrap(), []);
    pool.supervisor
        .start(&generation, &permit, command)
        .unwrap();
    let skipped = control()
        .args([
            "show",
            "--property=ConditionResult",
            "--value",
            &generation.unit(),
        ])
        .output()
        .unwrap();
    let status = control()
        .args(["is-active", &generation.unit()])
        .output()
        .unwrap();
    pool.supervisor.stop_and_confirm_empty(&generation).unwrap();
    assert!(!status.status.success());
    assert_eq!(skipped.stdout, b"no\n");
    assert!(
        !marker.exists(),
        "delayed start ran after its slot was released"
    );
}
