//! Owner-local lifecycle for one explicitly authorized interval schedule.
//!
//! The schedule store owns the grant and the manager resolves each chapter.
#[cfg(test)]
use crate::Session;
use crate::{IntervalDispatchError, Manager};
use std::{
    sync::{Arc, Condvar, Mutex, Weak},
    thread::{self, JoinHandle},
    time::Duration,
};

/// Why the last attempt did not run. It lives only with the worker: the
/// first attempt after a restart finds the reason again.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PutOff {
    pub at: i64,
    pub reason: String,
}

/// What one attempt of a schedule came to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Tick {
    /// Nothing is left for a worker to do.
    Retire,
    /// The grant ran out by this clock. A clock that ran ahead and is set
    /// back revives it, so the worker stays, looking rarely.
    Expired,
    /// Nothing is due.
    Waiting,
    Ran,
    /// Expected to pass by itself, and cheap to try again.
    PutOff(String),
    /// Trying again costs a journal read or more, so tries spread out.
    Failed(String),
}

/// What the worker does after an attempt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Next {
    Retire,
    Again,
    Back,
}

impl From<bool> for Next {
    fn from(active: bool) -> Self {
        if active { Self::Again } else { Self::Retire }
    }
}

const MAX_BACKOFF: Duration = Duration::from_secs(60);

/// How long to wait after `failures` consecutive failed attempts.
fn delay(poll: Duration, failures: u32) -> Duration {
    if failures == 0 {
        return poll;
    }
    poll.saturating_mul(1 << failures.min(16))
        .min(MAX_BACKOFF.max(poll))
}

type Slot = Arc<Mutex<Option<PutOff>>>;

/// Make one attempt at `now`.
fn attempt(manager: &Manager, store: &ev_store::interval::Store, now: i64, slot: &Slot) -> Next {
    let tick = manager
        .tick_assistant_interval(store, now)
        .unwrap_or_else(|error| match error {
            IntervalDispatchError::Busy => Tick::PutOff(error.reason()),
            error => Tick::Failed(error.reason()),
        });
    let (next, reason) = match tick {
        Tick::Retire => return Next::Retire,
        Tick::Expired => return Next::Back,
        Tick::Waiting => return Next::Again,
        Tick::Ran => {
            *crate::lock(slot) = None;
            return Next::Again;
        }
        Tick::PutOff(reason) => (Next::Again, reason),
        Tick::Failed(reason) => (Next::Back, reason),
    };
    *crate::lock(slot) = Some(PutOff { at: now, reason });
    next
}

#[derive(Default)]
struct Control {
    stopped: bool,
    wake: bool,
}

pub struct IntervalRunner {
    control: Arc<(Mutex<Control>, Condvar)>,
    thread: Option<JoinHandle<()>>,
    put_off: Slot,
}

impl IntervalRunner {
    /// One worker follows a schedule ID, never a fixed chapter.
    pub fn start_assistant(manager: Weak<Manager>, store: ev_store::interval::Store) -> Self {
        let put_off = Slot::default();
        let slot = Arc::clone(&put_off);
        let mut runner = Self::spawn(Duration::from_secs(1), move || {
            let Some(manager) = manager.upgrade() else {
                return Next::Retire;
            };
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .ok()
                .and_then(|d| i64::try_from(d.as_secs()).ok());
            // Conflicts and unavailable evidence defer, never issue a fresh input.
            now.map_or(Next::Again, |now| attempt(&manager, &store, now, &slot))
        });
        runner.put_off = put_off;
        runner
    }

    /// Why the last attempt did not run, if none has run since.
    pub fn put_off(&self) -> Option<PutOff> {
        crate::lock(&self.put_off).clone()
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)] // fixture supplies its own clock and observations
    fn start(
        session: std::sync::Arc<Session>,
        store: ev_store::interval::Store,
        client: String,
        incarnation: String,
        revision: u64,
        poll: Duration,
        clock: impl Fn() -> i64 + Send + 'static,
        report: impl Fn(std::result::Result<crate::Admission, IntervalDispatchError>) + Send + 'static,
    ) -> Self {
        Self::spawn(poll, move || {
            let now = clock();
            match store.read() {
                Ok(Some(record)) => {
                    if record.active_target(now)
                        != Some((session.id().as_str(), incarnation.as_str(), revision))
                    {
                        return false;
                    }
                    // A pause does not revoke the grant or retire the runner.
                    if record.interval.is_paused() {
                        return true;
                    }
                }
                Ok(None) => return false,
                Err(error) => {
                    report(Err(IntervalDispatchError::Store(error)));
                    return true;
                }
            }
            report(session.tick_interval(&client, &store, &incarnation, revision, now));
            true
        })
    }

    fn spawn<N: Into<Next>>(poll: Duration, mut tick: impl FnMut() -> N + Send + 'static) -> Self {
        assert!(!poll.is_zero(), "poll interval must be positive");
        let control = Arc::new((Mutex::new(Control::default()), Condvar::new()));
        let worker = Arc::clone(&control);
        let thread = thread::spawn(move || {
            let (flags, changed) = &*worker;
            let mut state = flags.lock().unwrap();
            let mut failures = 0_u32;
            while !state.stopped {
                // a wake means something changed, so try at the usual pace.
                if std::mem::take(&mut state.wake) {
                    failures = 0;
                }
                drop(state);
                let next: Next = tick().into();
                failures = if next == Next::Back {
                    failures.saturating_add(1)
                } else {
                    0
                };
                state = flags.lock().unwrap();
                // A wake published after this tick began might follow a new
                // revision. Observe it before retiring on the old record.
                if next == Next::Retire && !state.wake {
                    state.stopped = true;
                    break;
                }
                (state, _) = changed
                    .wait_timeout_while(state, delay(poll, failures), |s| !s.stopped && !s.wake)
                    .unwrap();
            }
        });
        Self {
            control,
            thread: Some(thread),
            put_off: Slot::default(),
        }
    }

    /// Request a new tick, or return false if the runner cannot tick again.
    pub fn wake(&self) -> bool {
        let (flags, changed) = &*self.control;
        let mut state = flags.lock().unwrap();
        if state.stopped || self.thread.as_ref().is_none_or(JoinHandle::is_finished) {
            return false;
        }
        state.wake = true;
        changed.notify_one();
        true
    }

    fn request_stop(&self) {
        let (flags, changed) = &*self.control;
        flags.lock().unwrap().stopped = true;
        changed.notify_one();
    }

    /// Wait for an in-flight attempt to finish. It does not cancel admitted work.
    pub fn stop(mut self) -> thread::Result<()> {
        self.request_stop();
        self.thread.take().expect("runner thread exists").join()
    }
}

impl Drop for IntervalRunner {
    fn drop(&mut self) {
        self.request_stop();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI64, Ordering};
    use std::sync::mpsc;

    #[test]
    fn recurring_runner_wakes_and_stops() {
        let clock = Arc::new(AtomicI64::new(10));
        let (events, observed) = mpsc::channel();
        let now = Arc::clone(&clock);
        let runner = IntervalRunner::spawn(Duration::from_secs(3600), move || {
            events.send(now.load(Ordering::SeqCst)).unwrap();
            true
        });
        assert_eq!(observed.recv().unwrap(), 10);
        clock.store(25, Ordering::SeqCst);
        assert!(runner.wake());
        assert_eq!(observed.recv().unwrap(), 25);
        runner.stop().unwrap();
        assert!(observed.recv().is_err());
    }

    #[test]
    fn wake_during_inactive_tick_prevents_retirement() {
        let (ticks, observed) = mpsc::channel();
        let (release, finish_tick) = mpsc::channel();
        let mut first = true;
        let runner = IntervalRunner::spawn(Duration::from_secs(3600), move || {
            ticks.send(()).unwrap();
            if std::mem::take(&mut first) {
                finish_tick.recv_timeout(Duration::from_secs(2)).unwrap();
                return false;
            }
            true
        });
        observed.recv_timeout(Duration::from_secs(2)).unwrap();
        let accepted = runner.wake();
        release.send(()).unwrap();
        assert!(accepted);
        observed
            .recv_timeout(Duration::from_secs(2))
            .expect("an accepted wake must force a new tick before retirement");
        runner.stop().unwrap();
    }

    #[test]
    #[allow(clippy::too_many_lines)] // one schedule's whole life
    fn runner_dispatches_authorized_schedule() {
        use crate::tests::{Script, private_config};
        use crate::{Manager, Settings, lock, new_id};
        let root = std::env::temp_dir().join(format!("ev-runner-test-{}", new_id()));
        std::fs::create_dir(&root).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let script = Script::default();
        script.release.store(false, Ordering::Release);
        let mut config = private_config(root.join("sessions"));
        config.runtime = Some(Arc::new(script.clone()));
        let manager = Manager::open(config.clone()).unwrap();
        let session = manager
            .create(
                &new_id(),
                root.to_str().unwrap(),
                vec!["PATH=/usr/bin:/bin".into()],
                Settings {
                    provider: "test".into(),
                    model: "test-model".into(),
                    permissions: "full-access".into(),
                    ..Settings::default()
                },
                None,
            )
            .unwrap();
        let incarnation = lock(&session.inner)
            .state
            .view
            .session
            .incarnation
            .clone()
            .unwrap();
        let store = ev_store::interval::Store::open(root.join("schedule.json"));
        store.create(0, 60, 1).unwrap();
        store
            .grant(
                &store.read().unwrap().unwrap(),
                "scheduled".into(),
                session.id(),
                incarnation.clone(),
                120,
                0,
            )
            .unwrap();
        let clock = Arc::new(AtomicI64::new(0));
        let now = Arc::clone(&clock);
        let (events, observed) = mpsc::channel();
        let runner = IntervalRunner::start(
            session.clone(),
            store.clone(),
            "client".into(),
            incarnation.clone(),
            1,
            Duration::from_secs(3600),
            move || now.load(Ordering::SeqCst),
            move |result| events.send(result.is_ok()).unwrap(),
        );
        assert!(observed.recv().unwrap());
        clock.store(60, Ordering::SeqCst);
        assert!(runner.wake());
        assert!(!observed.recv().unwrap());
        runner.stop().unwrap();
        // a busy session binds nothing; leave one as a crash after binding does.
        let granted = store.read().unwrap().unwrap();
        assert!(granted.bound.is_none());
        let (bound, _) = store
            .bind_granted(&granted, 60, new_id(), session.id(), incarnation.clone())
            .unwrap();
        script.release.store(true, Ordering::Release);
        crate::tests::wait(|| lock(&session.inner).state.turn.is_none());
        let (events, observed) = mpsc::channel();
        let now = Arc::clone(&clock);
        let restarted = IntervalRunner::start(
            session.clone(),
            ev_store::interval::Store::open(root.join("schedule.json")),
            "client".into(),
            incarnation.clone(),
            1,
            Duration::from_secs(3600),
            move || now.load(Ordering::SeqCst),
            move |result| events.send(result.is_ok()).unwrap(),
        );
        assert!(observed.recv_timeout(Duration::from_secs(10)).unwrap());
        assert!(store.read().unwrap().unwrap().bound.is_none());
        assert!(session.input_status(&bound.input_id).is_ok());
        clock.store(120, Ordering::SeqCst);
        assert!(restarted.wake());
        assert!(matches!(
            observed.recv_timeout(Duration::from_secs(10)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
        restarted.stop().unwrap();

        let (events, observed) = mpsc::channel();
        let revoked = IntervalRunner::start(
            session.clone(),
            store.clone(),
            "client".into(),
            incarnation,
            1,
            Duration::from_secs(3600),
            || 60,
            move |result| events.send(result.is_ok()).unwrap(),
        );
        observed.recv_timeout(Duration::from_secs(10)).unwrap();
        store.revoke(&store.read().unwrap().unwrap()).unwrap();
        assert!(revoked.wake());
        assert!(matches!(
            observed.recv_timeout(Duration::from_secs(10)),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ));
        revoked.stop().unwrap();
        crate::tests::wait(|| lock(&session.inner).state.turn.is_none());
        assert_eq!(session.info()["controller"], "");
        let runs = store.read().unwrap().unwrap().history;
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[1].input_id, bound.input_id);
        let observations = manager.interval_history(&runs);
        assert!(
            observations.iter().all(|row| {
                row["delivery"] == "delivered" && row["outcome"]["status"].is_string()
            }),
            "{observations:?}"
        );
        manager.shutdown().unwrap();
        let reopened = Manager::open(config).unwrap();
        assert_eq!(reopened.loaded_infos().len(), 0);
        assert_eq!(reopened.interval_history(&runs), observations);
        assert_eq!(reopened.loaded_infos().len(), 0);
        reopened.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_run_that_is_put_off_keeps_its_reason_until_one_runs() {
        use crate::tests::private_config;
        let root = std::env::temp_dir().join(format!("ev-runner-test-{}", crate::new_id()));
        std::fs::create_dir(&root).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let manager = Manager::open(private_config(root.join("sessions"))).unwrap();
        let store = ev_store::interval::Store::open(root.join("schedule.json"));
        store.create(10, 60, 1).unwrap();
        store
            .grant(
                &store.read().unwrap().unwrap(),
                "scheduled".into(),
                "a".repeat(32),
                "b".repeat(32),
                100,
                0,
            )
            .unwrap();
        let slot = Slot::default();
        assert_eq!(attempt(&manager, &store, 10, &slot), Next::Again);
        let put_off = crate::lock(&slot).clone().unwrap();
        assert_eq!(put_off.at, 10);
        assert!(put_off.reason.contains("assistant"), "{}", put_off.reason);
        manager.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_clock_that_runs_ahead_and_back_does_not_retire_the_worker() {
        use crate::tests::private_config;
        let root = std::env::temp_dir().join(format!("ev-runner-test-{}", crate::new_id()));
        std::fs::create_dir(&root).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let manager = Manager::open(private_config(root.join("sessions"))).unwrap();
        let store = ev_store::interval::Store::open(root.join("schedule.json"));
        store.create(10, 60, 1).unwrap();
        store
            .grant(
                &store.read().unwrap().unwrap(),
                "scheduled".into(),
                "a".repeat(32),
                "b".repeat(32),
                100,
                0,
            )
            .unwrap();
        let slot = Slot::default();
        assert_ne!(attempt(&manager, &store, 10_000, &slot), Next::Retire);
        assert!(crate::lock(&slot).is_none());
        // the clock is set right again, and the run is due.
        assert_eq!(attempt(&manager, &store, 10, &slot), Next::Again);
        assert!(crate::lock(&slot).is_some(), "the run was not attempted");
        store.revoke(&store.read().unwrap().unwrap()).unwrap();
        assert_eq!(attempt(&manager, &store, 10_000, &slot), Next::Retire);
        manager.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn repeated_failures_back_off_up_to_a_bound() {
        let poll = Duration::from_secs(1);
        let waits: Vec<_> = (0..8).map(|n| delay(poll, n).as_secs()).collect();
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60, 60]);
        assert_eq!(delay(poll, u32::MAX), MAX_BACKOFF);
        let slow = Duration::from_secs(3600);
        assert_eq!(delay(slow, 3), slow);
    }

    #[test]
    fn drop_stops_the_worker() {
        let (events, observed) = mpsc::channel();
        let runner = IntervalRunner::spawn(Duration::from_secs(3600), move || {
            events.send(()).unwrap();
            true
        });
        observed.recv().unwrap();
        drop(runner);
        assert!(observed.recv().is_err());
    }
}
