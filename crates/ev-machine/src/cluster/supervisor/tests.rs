use super::*;
use crate::cluster::launch::tests::Fixture;
use crate::testutil as t;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

#[derive(Default)]
struct Gate {
    entered: AtomicBool,
    release: Mutex<bool>,
    cv: Condvar,
}
impl Gate {
    fn block(&self) {
        self.entered.store(true, Ordering::SeqCst);
        let mut released = self.release.lock().unwrap();
        while !*released {
            released = self.cv.wait(released).unwrap();
        }
    }
    fn release(&self) {
        *self.release.lock().unwrap() = true;
        self.cv.notify_all();
    }
    async fn entered(&self) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !self.entered.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .unwrap();
    }
}
struct FaultLog {
    journal: Journal,
    acknowledged: State,
    gate: Option<(u8, Arc<Gate>)>,
    fail: Option<u8>,
    poisoned: bool,
}
fn transition_kind(t: &Transition) -> u8 {
    match t {
        Transition::Start(_) => 1,
        Transition::Started(_) => 2,
        Transition::Stop(_) => 3,
        Transition::Failure(_) => 4,
        _ => 0,
    }
}
impl Log for FaultLog {
    fn state(&self) -> State {
        self.acknowledged.clone()
    }
    fn poisoned(&self) -> bool {
        self.poisoned
    }
    fn append(&mut self, transition: Transition) -> std::result::Result<(), Error> {
        let kind = transition_kind(&transition);
        if let Some((target, gate)) = &self.gate
            && *target == kind
        {
            gate.block();
        }
        if kind == 4 && self.fail == Some(9) {
            return Err(Error::Full);
        }
        self.journal.append(transition)?;
        if self.fail == Some(kind) {
            self.poisoned = true;
            return Err(t::io_error("injected sync uncertainty"));
        }
        self.acknowledged = self.journal.state().clone();
        Ok(())
    }
    fn close(self: Box<Self>) -> std::result::Result<(), Error> {
        if self.poisoned {
            Err(Error::Poisoned)
        } else {
            self.journal.close()
        }
    }
}
#[derive(Default)]
struct AsyncGate {
    entered: AtomicBool,
    release: tokio::sync::Notify,
}
impl AsyncGate {
    async fn block(&self) {
        self.entered.store(true, Ordering::SeqCst);
        self.release.notified().await;
    }
    async fn entered(&self) {
        tokio::time::timeout(Duration::from_secs(5), async {
            while !self.entered.load(Ordering::SeqCst) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await
        .unwrap();
    }
    fn release(&self) {
        self.release.notify_one();
    }
}
struct TestEffects {
    launch: Arc<Launch>,
    prepare_gate: Option<Arc<AsyncGate>>,
    launch_gate: Option<Arc<AsyncGate>>,
    launches: AtomicUsize,
    pid: AtomicU32,
    wrong_operation: bool,
    verify_fail: bool,
}
impl TestEffects {
    fn new(f: &Fixture) -> Self {
        Self {
            launch: f.launch.clone(),
            prepare_gate: None,
            launch_gate: None,
            launches: AtomicUsize::new(0),
            pid: AtomicU32::new(0),
            wrong_operation: false,
            verify_fail: false,
        }
    }
}
impl Effects for TestEffects {
    fn prepare(
        self: Arc<Self>,
        state: State,
        operation: String,
        cancel: CancellationToken,
    ) -> Work<Start> {
        Box::pin(async move {
            if let Some(gate) = &self.prepare_gate {
                gate.block().await;
            }
            Launch::prepare(
                &self.launch,
                state,
                if self.wrong_operation {
                    "9".repeat(32)
                } else {
                    operation
                },
                cancel,
            )
            .await
        })
    }
    fn start(self: Arc<Self>, state: State, cancel: CancellationToken) -> Work<runtime::Runtime> {
        Box::pin(async move {
            self.launches.fetch_add(1, Ordering::SeqCst);
            let runtime = Launch::start(
                &self.launch,
                state,
                if self.launch_gate.is_some() {
                    CancellationToken::new()
                } else {
                    cancel
                },
            )
            .await?;
            self.pid.store(runtime.pid(), Ordering::SeqCst);
            if let Some(gate) = &self.launch_gate {
                gate.block().await;
            }
            Ok(runtime)
        })
    }
    fn verify(self: Arc<Self>, state: State) -> Work<()> {
        Box::pin(async move {
            if self.verify_fail {
                Err(Error::Owner(
                    "injected retained storage verification failure",
                ))
            } else {
                self.launch
                    .verify_stopped(&state, &CancellationToken::new())
            }
        })
    }
}
fn journal(f: &Fixture) -> Journal {
    let mut journal = Journal::create(
        &f.root.path().join("machine.jsonl"),
        f.state.creation().unwrap().clone(),
    )
    .unwrap();
    journal
        .append(Transition::Storage(f.state.storage().unwrap().clone()))
        .unwrap();
    journal
}
fn supervise(
    f: &Fixture,
    effects: Arc<TestEffects>,
    gate: Option<(u8, Arc<Gate>)>,
    fail: Option<u8>,
) -> Supervisor {
    let journal = journal(f);
    let acknowledged = journal.state().clone();
    Supervisor::with_effects(
        Box::new(FaultLog {
            journal,
            acknowledged,
            gate,
            fail,
            poisoned: false,
        }),
        effects,
    )
    .unwrap()
}
async fn until(s: &Supervisor, predicate: impl Fn(&Status) -> bool) -> Status {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let status = s.status().await.unwrap();
            if predicate(&status) {
                return status;
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    })
    .await
    .expect("owner did not reach expected state")
}
async fn close(s: &Supervisor) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(5), s.close())
        .await
        .expect("owner close hung")
}
fn stop(status: &Status) -> Stop {
    Stop {
        run: status.recorded.start().unwrap().run.clone(),
        operation: uuid::Uuid::new_v4().simple().to_string(),
    }
}

#[tokio::test]
async fn retained_runtime_later_generations_and_no_ready() {
    let f = Fixture::new();
    let effects = Arc::new(TestEffects::new(&f));
    let s = supervise(&f, effects.clone(), None, None);
    for previous in 0..2 {
        let operation = uuid::Uuid::new_v4().simple().to_string();
        let accepted = s.start(operation.clone(), previous).await.unwrap();
        assert_eq!(accepted.recorded.phase(), Some(Phase::Starting));
        let running = until(&s, |s| s.recorded.phase() == Some(Phase::Running)).await;
        assert!(running.fenced);
        assert!(running.recorded.ready().is_none());
        assert!(s.start(operation, previous).await.is_ok());
        assert!(s.start("8".repeat(32), previous).await.is_err());
        let stop = stop(&running);
        s.stop(stop.clone()).await.unwrap();
        let stopped = until(&s, |s| s.recorded.phase() == Some(Phase::Stopped)).await;
        assert!(!stopped.recorded.stopped().unwrap().clean);
        assert_eq!(
            stopped.recorded.start().unwrap().run.generation,
            previous + 1
        );
        assert!(s.stop(stop).await.is_ok());
    }
    assert_eq!(effects.launches.load(Ordering::SeqCst), 2);
    close(&s).await.unwrap();
    let replay = super::super::journal::read_state(&f.root.path().join("machine.jsonl")).unwrap();
    assert_eq!(replay.phase(), Some(Phase::Stopped));
    assert!(replay.ready().is_none());
}
#[tokio::test]
async fn blocked_start_sync_responsive_status_stop_prevents_launch() {
    let f = Fixture::new();
    let effects = Arc::new(TestEffects::new(&f));
    let gate = Arc::new(Gate::default());
    let s = supervise(&f, effects.clone(), Some((1, gate.clone())), None);
    let caller = s.clone();
    let start = tokio::spawn(async move { caller.start("4".repeat(32), 0).await });
    gate.entered().await;
    let status = tokio::time::timeout(Duration::from_millis(200), s.status())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(status.recorded.phase(), Some(Phase::Prepared));
    assert!(status.pending);
    assert!(!start.is_finished());
    assert_eq!(effects.launches.load(Ordering::SeqCst), 0);
    let run = Run {
        generation: 1,
        id: runtime_id(&f.state.creation().unwrap().id, 1),
    };
    let caller = s.clone();
    let stop = tokio::spawn(async move {
        caller
            .stop(Stop {
                run,
                operation: "5".repeat(32),
            })
            .await
    });
    until(&s, |s| s.stop_pending).await;
    gate.release();
    start.await.unwrap().unwrap();
    stop.await.unwrap().unwrap();
    until(&s, |s| s.recorded.phase() == Some(Phase::Stopped)).await;
    assert_eq!(effects.launches.load(Ordering::SeqCst), 0);
    close(&s).await.unwrap();
}
#[tokio::test]
async fn disconnected_start_retains_accepted_operation() {
    let f = Fixture::new();
    let gate = Arc::new(AsyncGate::default());
    let mut effects = TestEffects::new(&f);
    effects.prepare_gate = Some(gate.clone());
    let effects = Arc::new(effects);
    let s = supervise(&f, effects.clone(), None, None);
    let caller = s.clone();
    let task = tokio::spawn(async move { caller.start("4".repeat(32), 0).await });
    gate.entered().await;
    task.abort();
    let _ = task.await;
    gate.release();
    let status = until(&s, |s| s.recorded.phase() == Some(Phase::Running)).await;
    assert_eq!(status.recorded.start().unwrap().operation, "4".repeat(32));
    assert_eq!(effects.launches.load(Ordering::SeqCst), 1);
    close(&s).await.unwrap();
}
#[tokio::test]
async fn stop_sync_precedes_kill() {
    let f = Fixture::new();
    let effects = Arc::new(TestEffects::new(&f));
    let gate = Arc::new(Gate::default());
    let s = supervise(&f, effects.clone(), Some((3, gate.clone())), None);
    s.start("4".repeat(32), 0).await.unwrap();
    let running = until(&s, |s| s.recorded.phase() == Some(Phase::Running)).await;
    let pid = effects.pid.load(Ordering::SeqCst);
    let stop = stop(&running);
    let caller = s.clone();
    let task = tokio::spawn(async move { caller.stop(stop).await });
    gate.entered().await;
    assert!(runtime::observe_process(pid).is_ok());
    let status = s.status().await.unwrap();
    assert_eq!(status.recorded.phase(), Some(Phase::Running));
    assert!(status.stop_pending);
    assert!(!task.is_finished());
    gate.release();
    task.await.unwrap().unwrap();
    until(&s, |s| s.recorded.phase() == Some(Phase::Stopped)).await;
    assert!(runtime::observe_process(pid).is_err());
    close(&s).await.unwrap();
}
#[tokio::test]
async fn late_runtime_after_stop_is_retained_then_reaped() {
    let f = Fixture::new();
    let gate = Arc::new(AsyncGate::default());
    let mut effects = TestEffects::new(&f);
    effects.launch_gate = Some(gate.clone());
    let effects = Arc::new(effects);
    let s = supervise(&f, effects.clone(), None, None);
    s.start("4".repeat(32), 0).await.unwrap();
    gate.entered().await;
    let status = s.status().await.unwrap();
    s.stop(stop(&status)).await.unwrap();
    gate.release();
    let stopped = until(&s, |s| s.recorded.phase() == Some(Phase::Stopped)).await;
    assert!(stopped.recorded.started().is_some());
    assert!(runtime::observe_process(effects.pid.load(Ordering::SeqCst)).is_err());
    close(&s).await.unwrap();
}
#[tokio::test]
async fn failed_started_sync_retains_runtime_until_emergency_close() {
    let f = Fixture::new();
    let effects = Arc::new(TestEffects::new(&f));
    let s = supervise(&f, effects.clone(), None, Some(2));
    s.start("4".repeat(32), 0).await.unwrap();
    let broken = until(&s, |s| s.error.is_some()).await;
    assert_eq!(broken.recorded.phase(), Some(Phase::Starting));
    let pid = effects.pid.load(Ordering::SeqCst);
    assert!(runtime::observe_process(pid).is_ok());
    assert!(s.stop(stop(&broken)).await.is_err());
    assert!(s.start("6".repeat(32), 1).await.is_err());
    assert!(
        close(&s)
            .await
            .unwrap_err()
            .to_string()
            .contains("injected sync")
    );
    assert!(runtime::observe_process(pid).is_err());
    let replay = super::super::journal::read_state(&f.root.path().join("machine.jsonl")).unwrap();
    assert_ne!(replay.phase(), Some(Phase::Stopped));
}
#[tokio::test]
async fn failed_start_sync_never_launches_and_malformed_retries_fail() {
    let f = Fixture::new();
    let effects = Arc::new(TestEffects::new(&f));
    let s = supervise(&f, effects.clone(), None, Some(1));
    assert!(s.start(String::new(), u64::MAX).await.is_err());
    assert!(s.start("4".repeat(32), 0).await.is_err());
    assert_eq!(effects.launches.load(Ordering::SeqCst), 0);
    assert_eq!(
        s.status().await.unwrap().recorded.phase(),
        Some(Phase::Prepared)
    );
    assert!(close(&s).await.is_err());
}
#[tokio::test]
async fn wrong_prepared_operation_fences_without_hanging() {
    let f = Fixture::new();
    let mut effects = TestEffects::new(&f);
    effects.wrong_operation = true;
    let effects = Arc::new(effects);
    let s = supervise(&f, effects.clone(), None, None);
    assert!(s.start("4".repeat(32), 0).await.is_err());
    assert_eq!(effects.launches.load(Ordering::SeqCst), 0);
    assert!(close(&s).await.is_err());
}
#[tokio::test]
async fn failed_retained_storage_verification_never_claims_stopped() {
    let f = Fixture::new();
    let mut effects = TestEffects::new(&f);
    effects.verify_fail = true;
    let effects = Arc::new(effects);
    let s = supervise(&f, effects.clone(), None, None);
    s.start("4".repeat(32), 0).await.unwrap();
    let running = until(&s, |s| s.recorded.phase() == Some(Phase::Running)).await;
    s.stop(stop(&running)).await.unwrap();
    let status = until(&s, |s| s.error.is_some()).await;
    assert_eq!(status.recorded.phase(), Some(Phase::Stopping));
    assert!(runtime::observe_process(effects.pid.load(Ordering::SeqCst)).is_err());
    assert!(close(&s).await.is_err());
}
#[tokio::test]
async fn last_handle_drop_requests_stop_and_retains_cleanup_owner() {
    let f = Fixture::new();
    let effects = Arc::new(TestEffects::new(&f));
    let s = supervise(&f, effects.clone(), None, None);
    s.start("4".repeat(32), 0).await.unwrap();
    until(&s, |s| s.recorded.phase() == Some(Phase::Running)).await;
    let mut done = s.done.clone();
    drop(s);
    tokio::time::timeout(Duration::from_secs(5), async {
        while done.borrow().is_none() {
            done.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    assert!(done.borrow().as_ref().unwrap().is_ok());
    assert!(runtime::observe_process(effects.pid.load(Ordering::SeqCst)).is_err());
}
#[test]
fn constructor_refuses_unresolved_replay() {
    let f = Fixture::new();
    let mut j = journal(&f);
    let run = Run {
        generation: 1,
        id: runtime_id(&f.state.creation().unwrap().id, 1),
    };
    j.append(Transition::Start(Start {
        operation: "4".repeat(32),
        directory: format!("/tmp/{}", run.id),
        run,
        config: "e".repeat(64),
    }))
    .unwrap();
    assert!(Supervisor::with_effects(Box::new(j), Arc::new(TestEffects::new(&f))).is_err());
}

#[tokio::test]
async fn stale_returned_runtime_fences_and_reaps_without_publishing() {
    let old = Fixture::new();
    let old_state = old.starting().await;
    let runtime = Arc::new(
        Launch::start(&old.launch, old_state.clone(), CancellationToken::new())
            .await
            .unwrap(),
    );
    let pid = runtime.pid();
    let f = Fixture::new();
    let gate = Arc::new(AsyncGate::default());
    let mut effects = TestEffects::new(&f);
    effects.prepare_gate = Some(gate.clone());
    let s = supervise(&f, Arc::new(effects), None, None);
    let caller = s.clone();
    let start = tokio::spawn(async move { caller.start("4".repeat(32), 0).await });
    gate.entered().await;
    s.inject
        .send(EffectResult {
            kind: Kind::Launch,
            token: 0,
            run: Some(old_state.start().unwrap().run.clone()),
            output: Output::Launch {
                runtime: Some(runtime.clone()),
                started: Err(Error::Owner("stale fixture")),
            },
        })
        .await
        .unwrap();
    assert!(start.await.unwrap().is_err());
    gate.release();
    let status = until(&s, |status| status.error.is_some() && !status.pending).await;
    assert_eq!(status.recorded.phase(), Some(Phase::Prepared));
    assert!(runtime.has_exited());
    assert!(runtime::observe_process(pid).is_err());
    assert!(close(&s).await.is_err());
}

#[tokio::test]
async fn canceled_close_waiter_does_not_abandon_ordered_stop() {
    let f = Fixture::new();
    let effects = Arc::new(TestEffects::new(&f));
    let gate = Arc::new(Gate::default());
    let s = supervise(&f, effects.clone(), Some((3, gate.clone())), None);
    s.start("4".repeat(32), 0).await.unwrap();
    until(&s, |status| status.recorded.phase() == Some(Phase::Running)).await;
    let caller = s.clone();
    let closing = tokio::spawn(async move { caller.close().await });
    gate.entered().await;
    assert!(runtime::observe_process(effects.pid.load(Ordering::SeqCst)).is_ok());
    closing.abort();
    let _ = closing.await;
    gate.release();
    close(&s).await.unwrap();
    assert!(runtime::observe_process(effects.pid.load(Ordering::SeqCst)).is_err());
    assert_eq!(
        super::super::journal::read_state(&f.root.path().join("machine.jsonl"))
            .unwrap()
            .phase(),
        Some(Phase::Stopped)
    );
}

#[tokio::test]
async fn optional_failure_capacity_preserves_stopped_reserve_but_sync_uncertainty_fences() {
    for failure in [9, 4] {
        let f = Fixture::new();
        let effects = Arc::new(TestEffects::new(&f));
        let s = supervise(&f, effects.clone(), None, Some(failure));
        s.start("4".repeat(32), 0).await.unwrap();
        let running = until(&s, |status| status.recorded.phase() == Some(Phase::Running)).await;
        let expected = running.recorded.started().unwrap().vmm.clone();
        let start = running.recorded.start().unwrap();
        let storage = running.recorded.storage().unwrap();
        let evidence = runtime::RuntimeEvidence {
            id: start.run.id.clone(),
            directory: start.directory.clone().into(),
            root: storage.root.clone(),
            data: storage.data.clone(),
        };
        runtime::terminate_orphan(&expected, &evidence, &CancellationToken::new())
            .await
            .unwrap();
        if failure == 9 {
            let status = until(&s, |status| status.recorded.phase() == Some(Phase::Stopped)).await;
            assert!(matches!(status.error.as_deref(), Some(Error::Full)));
            assert!(!status.recorded.stopped().unwrap().clean);
            close(&s).await.unwrap();
        } else {
            let status = until(&s, |status| status.error.is_some()).await;
            assert_ne!(status.recorded.phase(), Some(Phase::Stopped));
            assert!(close(&s).await.is_err());
        }
    }
}

#[test]
fn constructor_without_executor_returns_error_before_starting_workers() {
    let f = Fixture::new();
    let j = journal(&f);
    assert!(Supervisor::with_effects(Box::new(j), Arc::new(TestEffects::new(&f))).is_err());
}
