use super::*;
use std::sync::Barrier;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};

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
fn interrupted_preparation_leaves_a_reapable_reservation() {
    let root = tempfile::tempdir().unwrap();
    let supervisor = Fake::default();
    assert!(
        launch(root.path(), ONE, &supervisor, |_, _| Err(
            "prepare interrupted".into()
        ))
        .is_err()
    );
    let reservation = generations(root.path()).unwrap().pop().unwrap();
    assert_eq!(supervisor.starts.load(SeqCst), 0);
    reap(root.path(), &supervisor, &reservation).unwrap();
    assert_eq!(generations(root.path()).unwrap(), []);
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
        assert!(error.to_string().contains("at capacity"));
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
