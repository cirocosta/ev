//! Explicitly started background observation.
use crate::error::store_unavailable;
use crate::journal::AppendClass;
mod audits;
mod consolidate;
#[cfg(test)]
mod goal_supervisor;
mod memory_sync;
use crate::{
    Arc, AtomicBool, AuthoritativeState, Condvar, Duration, HashMap, Inner, Journal, Manager,
    Mutex, MutexGuard, Ordering, Result, Session, SessionError, Settings, Value, clip, fs, journal,
    json, lock, new_id, text, validate_id,
};
use chrono::{Duration as ChronoDuration, Utc};
use ev_protocol::{Jitter, Label, Time, model};
use ev_provider::{Provider, Request, Response};
use ev_store::routine::{RunResult, Store};
pub use memory_sync::{MemoryPeer, MemoryPeers};
use serde::{Deserialize, Serialize};
use std::{
    sync::{TryLockError, atomic::AtomicU64},
    thread::{self, JoinHandle},
    time::Instant,
};

const BATCH_BYTES: usize = 24_000;
const CONTEXT_BYTES: usize = 64_000;
const RESERVE_BYTES: u64 = 640 << 10;
/// The passes one trigger may run for a session whose label is behind a
/// finished turn's answer; see `observe_caught_up`.
const CATCH_UP_PASSES: usize = 4;
const COMPANION_INSTRUCTIONS: &str = include_str!("background/companion.txt");
/// The briefing of a label whose batch ends before a finished turn's
/// answer: the two facts the host holds, in place of the model's reading.
const CATCHING_UP: &str =
    "A turn finished after the activity summarized here. The summary is catching up.";

type Policy = Arc<dyn Fn(&str) -> Result<(bool, usize)> + Send + Sync>;
type Clock = Arc<dyn Fn() -> Time + Send + Sync>;

#[derive(Clone)]
pub struct BackgroundConfig {
    /// The longest the worker waits between passes; it draws each wait
    /// from the second half of this.
    pub every: Duration,
    pub wait: Duration,
    pub retry: Duration,
    pub companion_timeout: Duration,
    pub policy: Option<Policy>,
    pub clock: Option<Clock>,
    pub memory_peers: Option<Arc<dyn MemoryPeers>>,
    pub memory_sync_start: Duration,
    pub memory_sync_every: Duration,
    pub memory_sync_timeout: Duration,
}
impl Default for BackgroundConfig {
    fn default() -> Self {
        Self {
            every: Duration::from_secs(30),
            wait: Duration::from_secs(60),
            retry: Duration::from_secs(300),
            companion_timeout: Duration::from_secs(45),
            policy: None,
            clock: None,
            memory_peers: None,
            memory_sync_start: Duration::from_secs(10),
            memory_sync_every: Duration::from_secs(60),
            memory_sync_timeout: Duration::from_secs(10),
        }
    }
}
struct Companion {
    journal: Journal,
    state: AuthoritativeState,
    broken: bool,
}
pub struct Background {
    manager: Arc<Manager>,
    pub results: Arc<Store>,
    config: BackgroundConfig,
    /// When background runs started, for the hourly budget.
    runs: Mutex<Vec<Time>>,
    companions: Mutex<HashMap<String, Arc<Mutex<Companion>>>>,
    /// Deleted sessions whose companions the next pass removes.
    removals: Mutex<Vec<String>>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    reclaim_after: Mutex<String>,
    slot: Mutex<()>,
    stopped: AtomicBool,
    wake_version: AtomicU64,
    wake_lock: Mutex<()>,
    wake_changed: Condvar,
    worker: Mutex<Option<JoinHandle<()>>>,
    memory_worker: Mutex<Option<JoinHandle<()>>>,
    memory_sync: Mutex<memory_sync::State>,
    memory_sync_slot: Mutex<()>,
}
#[cfg(any(target_os = "linux", target_os = "macos"))]
fn retry_retired_batch(
    sessions: &[Arc<Value>],
    after: &mut String,
    mut attempt: impl FnMut(&Value) -> Result<()>,
) -> Result<()> {
    let mut candidates: Vec<_> = sessions
        .iter()
        .filter(|info| info["archive"]["reclaim_phase"] == "retired")
        .collect();
    candidates.sort_unstable_by_key(|info| text(info, "id"));
    let start = candidates.partition_point(|info| text(info, "id") <= after.as_str());
    for info in candidates[start..]
        .iter()
        .chain(&candidates[..start])
        .take(4)
    {
        attempt(info)?;
        // advance even when a recovery attempt leaves its receipt unchanged.
        text(info, "id").clone_into(after);
    }
    Ok(())
}

impl Background {
    pub fn new(manager: Arc<Manager>, results: Arc<Store>) -> Arc<Self> {
        Self::with_config(manager, results, BackgroundConfig::default())
    }
    pub fn with_config(
        manager: Arc<Manager>,
        results: Arc<Store>,
        config: BackgroundConfig,
    ) -> Arc<Self> {
        let now = config
            .clock
            .as_ref()
            .map_or_else(|| Utc::now().fixed_offset(), |clock| clock());
        let sync_due =
            now + ChronoDuration::from_std(config.memory_sync_start).unwrap_or(ChronoDuration::MAX);
        Arc::new(Self {
            manager,
            results,
            config,
            runs: Mutex::default(),
            companions: Mutex::default(),
            removals: Mutex::default(),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            reclaim_after: Mutex::default(),
            slot: Mutex::new(()),
            stopped: AtomicBool::new(false),
            wake_version: AtomicU64::new(0),
            wake_lock: Mutex::new(()),
            wake_changed: Condvar::new(),
            worker: Mutex::new(None),
            memory_worker: Mutex::new(None),
            memory_sync: Mutex::new(memory_sync::State::new(sync_due)),
            memory_sync_slot: Mutex::new(()),
        })
    }
    /// Starts one scheduler worker. Constructing a manager or this object starts
    /// no periodic activity or optional integration.
    pub fn start(self: &Arc<Self>) -> Result<()> {
        let mut worker = lock(&self.worker);
        if worker.is_some() {
            return Ok(());
        }
        if self.stopped.load(Ordering::Acquire) {
            return Err(SessionError::closed());
        }
        let background = self.clone();
        *worker = Some(
            thread::Builder::new()
                .name("ev-background".into())
                .spawn(move || {
                    let mut jitter = Jitter::new();
                    while !background.stopped.load(Ordering::Acquire) {
                        let version = background.wake_version.load(Ordering::Acquire);
                        if let Err(error) = background.tick_scheduled(&background.stopped) {
                            eprintln!("ev background: {error}");
                        }
                        let guard = lock(&background.wake_lock);
                        if !background.stopped.load(Ordering::Acquire)
                            && background.wake_version.load(Ordering::Acquire) == version
                        {
                            // from half of `every` up to it: servers that
                            // start together, as several on one machine
                            // do, do not pass together from then on, and
                            // no pass comes later than `every` after the
                            // last.
                            let _ = background
                                .wake_changed
                                .wait_timeout(guard, jitter.at_most(background.config.every))
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                        }
                    }
                })?,
        );
        if self.config.memory_peers.is_some() && self.manager.config.memory.is_some() {
            let background = self.clone();
            let spawned = thread::Builder::new()
                .name("ev-memory-sync".into())
                .spawn(move || {
                    while !background.stopped.load(Ordering::Acquire) {
                        if let Err(error) = background.tick_memory_sync(&background.stopped)
                            && !background.stopped.load(Ordering::Acquire)
                        {
                            eprintln!("ev memory sync: {error}");
                        }
                        let due = lock(&background.memory_sync).due;
                        let wait = due
                            .signed_duration_since(background.now())
                            .to_std()
                            .unwrap_or_default()
                            .max(Duration::from_millis(10));
                        let guard = lock(&background.wake_lock);
                        if !background.stopped.load(Ordering::Acquire) {
                            let _ = background
                                .wake_changed
                                .wait_timeout(guard, wait)
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                        }
                    }
                });
            match spawned {
                Ok(handle) => *lock(&self.memory_worker) = Some(handle),
                Err(error) => {
                    self.stopped.store(true, Ordering::Release);
                    self.wake();
                    if let Some(handle) = worker.take() {
                        let _ = handle.join();
                    }
                    return Err(error.into());
                }
            }
        }
        Ok(())
    }
    pub fn wake(&self) {
        let _guard = lock(&self.wake_lock);
        self.wake_version.fetch_add(1, Ordering::Release);
        self.wake_changed.notify_all();
    }
    pub fn shutdown(&self) -> Result<()> {
        self.stopped.store(true, Ordering::Release);
        self.wake();
        let mut failure = None;
        let workers = [
            (lock(&self.worker).take(), "background worker failed"),
            (
                lock(&self.memory_worker).take(),
                "memory sync worker failed",
            ),
        ];
        for (worker, message) in workers {
            if worker.is_some_and(|worker| worker.join().is_err()) {
                failure.get_or_insert_with(|| SessionError::unavailable(message));
            }
        }
        let companions = std::mem::take(&mut *lock(&self.companions));
        for companion in companions.into_values() {
            if let Err(error) = lock(&companion).journal.close() {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }
    /// Removes the private observer journal after its root is deleted. The
    /// scheduler slot excludes an in-flight observer while resources close.
    /// Removes a deleted session's companion on the worker's next pass,
    /// which it wakes for. The caller does not wait for the slot, which a
    /// pass can hold through model calls.
    pub fn remove_companion(&self, id: &str) -> Result<()> {
        validate_id(id)?;
        lock(&self.removals).push(id.to_owned());
        self.wake();
        Ok(())
    }
    /// Closes and deletes the companion of `id`; the caller holds the slot.
    fn discard_companion(&self, id: &str) -> Result<()> {
        let companion = lock(&self.companions).remove(id);
        if let Some(companion) = companion {
            lock(&companion).journal.close()?;
        }
        let directory = self.manager.config.directory.join("companions");
        let path = directory.join(format!("{}.jsonl", ev_protocol::companion_id(id)));
        match fs::remove_file(path) {
            Ok(()) => ev_store::fs::sync(&directory).map_err(store_unavailable),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(error.into()),
        }
    }
    fn now(&self) -> Time {
        self.config
            .clock
            .as_ref()
            .map_or_else(|| Utc::now().fixed_offset(), |clock| clock())
    }
    fn cancelled(&self, cancel: &AtomicBool) -> bool {
        cancel.load(Ordering::Acquire) || self.stopped.load(Ordering::Acquire)
    }
    fn check_cancel(&self, cancel: &AtomicBool) -> Result<()> {
        if self.cancelled(cancel) {
            Err(SessionError::unavailable("background operation cancelled"))
        } else {
            Ok(())
        }
    }
    fn policy(&self, role: &str) -> Result<(bool, usize)> {
        if let Some(policy) = &self.config.policy {
            return policy(role);
        }
        let config = self
            .manager
            .config
            .provider
            .store()
            .effective()
            .map_err(provider_error)?;
        let assignment = config
            .defaults
            .role(role)
            .ok_or_else(|| SessionError::invalid("unknown background provider role"))?;
        Ok((
            assignment.enabled,
            usize::try_from(assignment.budget).unwrap_or_default(),
        ))
    }
    fn spend(&self) -> Result<()> {
        let (enabled, budget) = self.policy("background")?;
        if !enabled {
            return Err(SessionError::unavailable(
                "background is disabled; enable it in Settings > Defaults",
            ));
        }
        let now = self.now();
        let mut runs = lock(&self.runs);
        runs.retain(|at| now.signed_duration_since(*at) < ChronoDuration::hours(1));
        if runs.len() >= budget {
            return Err(SessionError::unavailable(
                "background hourly budget is exhausted; try again later or raise its budget",
            ));
        }
        runs.push(now);
        Ok(())
    }
    fn acquire<'a, T>(
        &self,
        mutex: &'a Mutex<T>,
        cancel: &AtomicBool,
    ) -> Result<MutexGuard<'a, T>> {
        loop {
            self.check_cancel(cancel)?;
            match mutex.try_lock() {
                Ok(guard) => return Ok(guard),
                Err(TryLockError::Poisoned(error)) => return Ok(error.into_inner()),
                Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(10)),
            }
        }
    }
    fn due(&self, marker: &str, previous: Option<&RunResult>) -> bool {
        previous.is_none_or(|previous| {
            let since = self.now().signed_duration_since(previous.time);
            let wait = if previous.marker == marker {
                if previous.error.is_empty() {
                    return false;
                }
                self.config.retry
            } else {
                self.config.wait
            };
            since.to_std().is_ok_and(|since| since >= wait)
        })
    }
    /// One bounded pass, with policy checked before each target. Failures are
    /// retained per target so unrelated sessions continue.
    pub fn tick(&self, cancel: &AtomicBool) -> Result<()> {
        self.tick_scheduled(cancel)?;
        self.tick_memory_sync(cancel)
    }
    fn tick_scheduled(&self, cancel: &AtomicBool) -> Result<()> {
        self.check_cancel(cancel)?;
        let unloaded = self.manager.unload_idle(self.manager.config.unload_after);
        let resumed = self.manager.resume_bug_reports();
        let _slot = self.acquire(&self.slot, cancel)?;
        // before a failure above ends the pass: removals must not pile up.
        for id in std::mem::take(&mut *lock(&self.removals)) {
            if let Err(error) = self.discard_companion(&id) {
                eprintln!("ev: companion cleanup for session {id}: {error}");
            }
        }
        resumed?;
        // the slot keeps observers out while unloaded sessions' companion
        // journals close; the next observation opens them again.
        {
            let mut companions = lock(&self.companions);
            for id in &unloaded {
                companions.remove(id);
            }
        }
        let sessions = self.manager.list_shared()?;
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if self.manager.supports_volume_reclaim() {
            retry_retired_batch(&sessions, &mut lock(&self.reclaim_after), |info| {
                self.check_cancel(cancel)?;
                // A busy journal, full queue, or failed cleanup stays pending.
                let _ = self
                    .manager
                    .queue_retired_reclaim(text(info, "id"), text(info, "incarnation"));
                Ok(())
            })?;
        }
        if self.policy("background")?.0 {
            for info in &sessions {
                self.check_cancel(cancel)?;
                if !self.policy("background")?.0 {
                    break;
                }
                // only roots own observation companions.
                if info["parent"].is_object()
                    || info["archive"].is_object()
                    || text(info, "status") == "closed"
                {
                    continue;
                }
                if let Some(source) = info["source_seq"].as_u64()
                    && source <= info["label"]["through"].as_u64().unwrap_or_default()
                {
                    continue;
                }
                let id = text(info, "id");
                let previous = self.results.get("label", id).map_err(store_unavailable)?;
                // a session not yet due stays as it is: loading it only to
                // skip it would reload an unloaded one on every tick.
                let listed = format!(
                    "{}:{}",
                    info["label"]["through"].as_u64().unwrap_or_default(),
                    info["source_seq"].as_u64().unwrap_or_default()
                );
                if !self.due(&listed, previous.as_ref()) {
                    continue;
                }
                let session = self.manager.get(id)?;
                let mut marker = {
                    let owner = lock(&session.inner);
                    if observation_eligible(&owner).is_err() {
                        continue;
                    }
                    let base = owner.state.view.label.as_ref().map_or(0, |l| l.through);
                    let source = owner.state.view.source_seq();
                    if source <= base {
                        continue;
                    }
                    format!("{base}:{source}")
                };
                if marker != listed && !self.due(&marker, previous.as_ref()) {
                    continue;
                }
                let result = self.observe_caught_up(&session, id, &mut marker, cancel);
                if self.cancelled(cancel) {
                    return self.check_cancel(cancel);
                }
                // disabled policies do not stamp an error and impose a retry delay
                // when enabled again. A durable reply remains publishable later.
                if !self.policy("background")?.0 {
                    break;
                }
                self.save_result("label", id, &marker, previous.as_ref(), result)?;
            }
        }
        self.tick_consolidation(cancel)?;
        self.tick_audits(&sessions, cancel)?;
        Ok(())
    }
    fn save_result(
        &self,
        routine: &str,
        id: &str,
        marker: &str,
        previous: Option<&RunResult>,
        result: Result<Value>,
    ) -> Result<()> {
        let (data, error) = match result {
            Ok(data) => (data, String::new()),
            Err(error) => (
                previous.map_or(Value::Null, |p| p.data.clone()),
                error.to_string(),
            ),
        };
        self.results
            .put(RunResult {
                routine: routine.into(),
                target: id.into(),
                marker: marker.into(),
                time: self.now(),
                data,
                error,
            })
            .map_err(store_unavailable)?;
        if routine == "jev"
            && let Some(changed) = &self.manager.config.changed
        {
            changed(id, "audit");
        }
        Ok(())
    }
    pub fn refresh_label(&self, id: &str, cancel: &AtomicBool) -> Result<Value> {
        let _slot = self.acquire(&self.slot, cancel)?;
        if !self.policy("background")?.0 {
            return Err(SessionError::unavailable(
                "background is disabled; enable Background in Settings > Defaults",
            ));
        }
        let result = self.observe_locked(id, cancel)?;
        if result.is_null() {
            return Err(SessionError::conflict(
                "nothing to summarize yet; send a message in the session first",
            ));
        }
        let session = self.manager.get(id)?;
        let marker = lock(&session.inner).state.view.source_seq().to_string();
        self.results
            .put(RunResult {
                routine: "label".into(),
                target: id.into(),
                marker,
                time: self.now(),
                data: result.clone(),
                error: String::new(),
            })
            .map_err(store_unavailable)?;
        Ok(result)
    }
    /// Continues a root's separate tool-free journal. A recorded reply awaiting
    /// publication is recovered before resolving a provider or charging budget.
    pub fn observe(&self, id: &str, cancel: &AtomicBool) -> Result<Value> {
        let _slot = self.acquire(&self.slot, cancel)?;
        self.observe_locked(id, cancel)
    }
    /// One pass, then the next at once while the label is behind a finished
    /// turn's answer, where it says only that it is catching up. Without
    /// this a backlog of n batches hides that answer for n triggers.
    ///
    /// The worst case is `CATCH_UP_PASSES` model calls for one trigger of
    /// one session, where there was one. Each reads a batch no other pass
    /// reads, every one but the last a full batch, and each is charged to
    /// the hourly budget. A label that is not behind a finished turn's
    /// answer gets one pass for a trigger, as before.
    fn observe_caught_up(
        &self,
        session: &Session,
        id: &str,
        marker: &mut String,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        let mut label = self.observe_locked(id, cancel)?;
        for _ in 1..CATCH_UP_PASSES {
            {
                let owner = lock(&session.inner);
                let state = &owner.state;
                let base = state.view.label.as_ref().map_or(0, |l| l.through);
                if base >= state.final_answer {
                    break;
                }
                // a pass that fails is retried from the cursor it began at.
                *marker = format!("{base}:{}", state.view.source_seq());
            }
            label = self.observe_locked(id, cancel)?;
        }
        Ok(label)
    }
    fn observe_locked(&self, id: &str, cancel: &AtomicBool) -> Result<Value> {
        self.check_cancel(cancel)?;
        let root = self.manager.get(id)?;
        let (label, lines, live) = {
            let owner = lock(&root.inner);
            observation_eligible(&owner)?;
            let label = owner.state.view.label.clone();
            // a record's sequence number is its index plus one.
            let base =
                usize::try_from(label.as_ref().map_or(0, |l| l.through)).unwrap_or(usize::MAX);
            let lines = owner.journal.lines();
            (
                label,
                lines[base.min(lines.len())..].to_vec(),
                lifecycle(&owner),
            )
        };
        let batch = companion_batch_from_records(
            label.as_ref(),
            live,
            lines.iter().map(|line| journal::decode(line)),
        )?;
        if batch.sources.is_empty() {
            return Ok(lock(&root.inner)
                .state
                .view
                .label
                .as_ref()
                .map_or(Value::Null, |label| json!(label)));
        }
        let companion = self.companion(id)?;
        let mut companion = self.acquire(&companion, cancel)?;
        if companion.broken {
            let recovered = companion.journal.retry()?;
            if recovered.is_empty() {
                return Err(SessionError::unavailable(
                    "companion storage failed; restart before retrying",
                ));
            }
            for (event, line) in recovered {
                companion.state.apply_line(&event, &line)?;
            }
            companion.broken = false;
        }
        if let Some(exchange) = companion
            .state
            .companion_exchanges
            .last()
            .filter(|x| x["observation"]["base"].as_u64() == Some(batch.base))
            .cloned()
        {
            return publish_observation(&root, publication(&exchange));
        }
        if companion.journal.size + RESERVE_BYTES > journal::MAX_LOG_BYTES {
            return Err(SessionError::conflict(
                "the companion log reached its limit; archive this conversation",
            ));
        }
        if !self.policy("background")?.0 {
            return Err(SessionError::unavailable("background is disabled"));
        }
        let provider = self.background_provider(cancel)?;
        self.spend()?;
        let input = serde_json::to_string(&batch)?;
        let label = { lock(&root.inner).state.view.label.clone() };
        let request = companion_request(&companion.state, "");
        let size = request.instructions.len()
            + request.messages.iter().map(|m| m.text.len()).sum::<usize>();
        if size > CONTEXT_BYTES
            || companion.state.companion_exchanges.is_empty()
                && label.is_some()
                && companion.state.companion_grounding.is_empty()
        {
            let grounding = grounding(label.as_ref());
            companion.append(
                "companion.boundary",
                "companion_boundary",
                json!({"grounding":grounding}),
            )?;
        }
        let request = companion_request(&companion.state, &input);
        let mut response = self.complete_bounded(provider.as_ref(), &request, cancel)?;
        if response.message.role != "assistant"
            || !response.message.tool_calls.is_empty()
            || !response.message.tool_call_id.is_empty()
            || !response.message.attachments.is_empty()
            || response.message.text.len() > 16384
        {
            return Err(SessionError::invalid(
                "companion must return bounded tool-free text",
            ));
        }
        response.message.replay = None;
        let observation = proposal(&root, &batch, &response.message.text)?;
        let exchange = json!({"model":provider.model(),"input":input,"reply":response.message,"usage":response.usage,"observation":observation});
        let observation = publication(&exchange);
        companion.append("companion.exchange", "companion_exchange", exchange)?;
        publish_observation(&root, observation)
    }
    fn background_provider(&self, cancel: &AtomicBool) -> Result<Box<dyn Provider>> {
        self.call_bounded(cancel, |local| {
            if let Some(runtime) = &self.manager.config.runtime {
                return runtime
                    .provider(&Settings::default())
                    .map_err(provider_error);
            }
            let (connection, assignment) = self
                .manager
                .config
                .provider
                .store()
                .resolve("background")
                .map_err(provider_error)?;
            self.manager
                .config
                .provider
                .provider_with_cancel(&connection.id, &assignment.model, &assignment.effort, local)
                .map_err(provider_error)
        })
    }
    fn complete_bounded(
        &self,
        provider: &dyn Provider,
        request: &Request,
        cancel: &AtomicBool,
    ) -> Result<Response> {
        self.call_bounded(cancel, |local| {
            provider
                .complete(request, local, &mut |_| {})
                .map_err(provider_error)
        })
    }
    fn call_bounded<T>(
        &self,
        cancel: &AtomicBool,
        operation: impl FnOnce(&AtomicBool) -> Result<T>,
    ) -> Result<T> {
        struct Completion<'a>(&'a AtomicBool);
        impl Drop for Completion<'_> {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }
        self.check_cancel(cancel)?;
        let local = AtomicBool::new(false);
        let done = AtomicBool::new(false);
        let result = thread::scope(|scope| {
            scope.spawn(|| {
                let until = Instant::now() + self.config.companion_timeout;
                while !done.load(Ordering::Acquire) {
                    if self.cancelled(cancel) || Instant::now() >= until {
                        local.store(true, Ordering::Release);
                        ev_provider::wake_cancelled();
                        break;
                    }
                    thread::sleep(Duration::from_millis(10));
                }
            });
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let _completion = Completion(&done);
                operation(&local)
            }))
        })
        .map_err(|_| SessionError::unavailable("background provider panicked"))??;
        if local.load(Ordering::Acquire) {
            return Err(SessionError::unavailable(
                "background model call was cancelled or timed out",
            ));
        }
        Ok(result)
    }
    fn companion(&self, root: &str) -> Result<Arc<Mutex<Companion>>> {
        let mut companions = lock(&self.companions);
        if let Some(companion) = companions.get(root) {
            return Ok(companion.clone());
        }
        let directory = self.manager.config.directory.join("companions");
        ev_store::fs::private_dir(&directory).map_err(store_unavailable)?;
        let id = ev_protocol::companion_id(root);
        let path = directory.join(format!("{id}.jsonl"));
        let (journal, state) = if path.exists() {
            crate::open_journal(&path, || {})?
        } else {
            (Journal::create(&path)?, AuthoritativeState::default())
        };
        let mut companion = Companion {
            journal,
            state,
            broken: false,
        };
        if companion.state.last_seq == 0 {
            companion.append(
                "session",
                "session",
                json!({"id":id,"cwd":"","companion":{"root":root}}),
            )?;
        }
        if text(&companion.state.session["companion"], "root") != root {
            return Err(SessionError::invalid(
                "companion journal has a different owner",
            ));
        }
        let companion = Arc::new(Mutex::new(companion));
        companions.insert(root.into(), companion.clone());
        Ok(companion)
    }
}
impl Companion {
    fn append(&mut self, kind: &str, key: &str, value: Value) -> Result<()> {
        if self.broken {
            return Err(SessionError::unavailable(
                "companion storage failed; restart the server before retrying",
            ));
        }
        let mut event =
            json!({"seq":self.state.last_seq+1,"time":Utc::now().fixed_offset(),"type":kind});
        event[key] = value;
        self.state.validate_event(&event)?;
        if let Err(error) = self.journal.append(&event, AppendClass::Normal) {
            self.broken = true;
            return Err(error);
        }
        self.state.apply(&event).map_err(SessionError::from)
    }
}
#[derive(Clone, Serialize)]
struct Source {
    seq: u64,
    time: Time,
    #[serde(rename = "type")]
    kind: String,
    content: String,
    /// The event's size when `content` shows only its start: the recorded
    /// event is complete, and only this view of it is shortened.
    #[serde(skip_serializing_if = "Option::is_none")]
    excerpt_of_bytes: Option<usize>,
    #[serde(skip_serializing_if = "String::is_empty")]
    outcome: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    exit_code: Option<i64>,
    running: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    calls: String,
}
/// What the session's fold held when the batch was read, which can be
/// later than the batch's last source: the companion reads the oldest
/// unseen events. These steer the model; `publish_observation` is the guard.
#[derive(Clone, Serialize)]
struct Lifecycle {
    /// `open`, `ended`, or `none` before the first turn.
    turn: &'static str,
    /// The seq of the last final answer of an ended turn; zero before one.
    final_answer_seq: u64,
    /// The id of the question that waits for the person.
    #[serde(skip_serializing_if = "String::is_empty")]
    open_question: String,
    /// How far the batch's `through` is behind the newest source event.
    behind: u64,
}
#[derive(Clone, Serialize)]
struct Batch {
    base: u64,
    through: u64,
    live: Lifecycle,
    sources: Vec<Source>,
    milestones: Vec<Value>,
}
/// The lifecycle facts of `owner`, with `behind` counted from the label's
/// cursor: where a batch starts.
fn lifecycle(owner: &Inner) -> Lifecycle {
    let state = &owner.state;
    let base = state.view.label.as_ref().map_or(0, |l| l.through);
    Lifecycle {
        turn: if state.turn.is_some() {
            "open"
        } else if state.ended.is_some() {
            "ended"
        } else {
            "none"
        },
        final_answer_seq: state.final_answer,
        open_question: state
            .view
            .question
            .as_ref()
            .map_or_else(String::new, |q| q.id.clone()),
        behind: state.view.source_seq().saturating_sub(base),
    }
}
fn observation_eligible(owner: &Inner) -> Result<()> {
    let s = &owner.state;
    if owner.stopping || s.closed {
        return Err(SessionError::closed());
    }
    if let Some(error) = &owner.broken {
        return Err(error.clone());
    }
    // only roots own observation companions.
    let header = &s.view.session;
    if header.companion.is_some() || header.parent.is_some() {
        return Err(SessionError::conflict(
            "AI title and summary refresh is supported only for root sessions",
        ));
    }
    Ok(())
}
#[cfg(test)]
fn companion_batch(owner: &Inner) -> Result<Batch> {
    let label = owner.state.view.label.as_ref();
    let base = usize::try_from(label.map_or(0, |l| l.through)).unwrap_or(usize::MAX);
    companion_batch_from_records(label, lifecycle(owner), owner.journal.records(base))
}
fn companion_batch_from_records(
    label: Option<&Label>,
    live: Lifecycle,
    records: impl Iterator<Item = Value>,
) -> Result<Batch> {
    let mut batch = Batch {
        base: label.map_or(0, |l| l.through),
        through: 0,
        // `behind` is at its widest while the sources are packed, so the
        // final value cannot push the batch over its size.
        live,
        sources: Vec::new(),
        milestones: acknowledgements(label),
    };
    for event in records {
        let event = &event;
        if event["seq"].as_u64().unwrap_or(0) <= batch.base
            || !source_kind(text(event, "type"))
            || human_shell_event(event)
        {
            continue;
        }
        let bytes = companion_source_text(event)?;
        let message = &event["message"];
        let calls = if message.is_object() {
            serde_json::to_string(&message["tool_calls"])?
        } else {
            String::new()
        };
        let source = Source {
            seq: event["seq"].as_u64().unwrap_or(0),
            time: serde_json::from_value(event["time"].clone())?,
            kind: text(event, "type").into(),
            content: if bytes.len() > 4096 {
                format!(
                    "{}\n[excerpt for the companion; the recorded event is complete]",
                    clip(&bytes, 4096)
                )
            } else {
                bytes.clone()
            },
            excerpt_of_bytes: (bytes.len() > 4096).then_some(bytes.len()),
            outcome: if text(message, "role") == "tool" {
                format!(
                    "recorded tool {}",
                    if message["skipped"].as_bool() == Some(true) {
                        "skipped"
                    } else if message["interrupted"].as_bool() == Some(true) {
                        "interrupted"
                    } else if message["failed"].as_bool() == Some(true) {
                        "failure"
                    } else {
                        "success"
                    }
                )
            } else {
                String::new()
            },
            exit_code: message["facts"]["shell"]["exit_code"].as_i64(),
            running: message["facts"]["shell"]["background"]
                .as_bool()
                .unwrap_or(false),
            calls: if calls.len() > 1024 {
                format!(
                    "{} [excerpt of the recorded tool calls]",
                    clip(&calls, 1024)
                )
            } else {
                calls
            },
        };
        batch.sources.push(source);
        let size = serde_json::to_vec(&batch)?.len();
        if size > BATCH_BYTES || batch.sources.len() > 32 {
            batch.sources.pop();
            break;
        }
        batch.through = event["seq"].as_u64().unwrap_or(0);
    }
    // the cursor moved from `base` to `through`; an empty batch left it.
    let read = batch.through.saturating_sub(batch.base);
    batch.live.behind = batch.live.behind.saturating_sub(read);
    Ok(batch)
}
fn companion_source_text(event: &Value) -> Result<String> {
    let message = &event["message"];
    let replay = &message["replay"];
    let Some(items) = replay["items"].as_array().filter(|_| {
        text(event, "type") == "message"
            && text(message, "role") == "assistant"
            && matches!(
                replay["provider"].as_str(),
                Some("" | "codex" | "codex-output")
            )
    }) else {
        return Ok(serde_json::to_string(event)?);
    };
    let mut projected = Value::Array(
        items
            .iter()
            .map(|item| {
                if matches!(
                    text(item, "type"),
                    "reasoning" | "compaction" | "compaction_summary"
                ) && item["encrypted_content"].is_string()
                {
                    Value::Object(
                        item.as_object()
                            .expect("native replay item")
                            .iter()
                            .filter(|(key, _)| key.as_str() != "encrypted_content")
                            .map(|(key, value)| (key.clone(), value.clone()))
                            .collect(),
                    )
                } else {
                    item.clone()
                }
            })
            .collect(),
    );
    // rebuild only the source projection, without copying opaque native fields
    for (parent, field) in [(replay, "items"), (message, "replay"), (event, "message")] {
        let mut object: serde_json::Map<String, Value> = parent
            .as_object()
            .expect("native replay source")
            .iter()
            .filter(|(key, _)| key.as_str() != field)
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        object.insert(field.into(), projected);
        projected = Value::Object(object);
    }
    Ok(serde_json::to_string(&projected)?)
}
pub(crate) fn human_shell_event(event: &Value) -> bool {
    match text(event, "type") {
        "input" => text(&event["input"], "from") == ev_protocol::INPUT_FROM_HUMAN_SHELL,
        "message" => event["message"]["human_shell"] == true,
        "turn.start" => event["turn_start"]["human_shell"] == true,
        "turn.end" => event["turn_end"]["human_shell"] == true,
        "discard" => matches!(
            text(&event["discard"], "reason"),
            ev_protocol::HUMAN_SHELL_CONSUMED | ev_protocol::HUMAN_SHELL_UNSTARTED
        ),
        "shell.lifecycle" => text(&event["shell_lifecycle"], "call_id").starts_with("human-shell-"),
        _ => false,
    }
}

fn source_kind(kind: &str) -> bool {
    matches!(
        kind,
        "input"
            | "message"
            | "turn.start"
            | "turn.end"
            | "approval"
            | "question"
            | "answer"
            | "decision"
            | "discard"
    )
}
fn acknowledgements(label: Option<&Label>) -> Vec<Value> {
    label.map_or_else(Vec::new, |l| {
        l.timeline
            .iter()
            .rev()
            .take(8)
            .rev()
            .map(|m| {
                let mut m = json!(m);
                m["title"] = json!(clip(text(&m, "title"), 80));
                m["detail"] = json!(clip(text(&m, "detail"), 80));
                m
            })
            .collect()
    })
}
fn grounding(label: Option<&Label>) -> String {
    let Some(label) = label else {
        return "No accepted observation yet.".into();
    };
    let mut value = json!(label);
    for (field, limit) in [
        ("summary", 1024),
        ("briefing", 512),
        ("description", 256),
        ("next", 256),
    ] {
        value[field] = json!(clip(text(&value, field), limit));
    }
    let milestones = acknowledgements(Some(label));
    value["timeline"] = json!(&milestones[milestones.len().saturating_sub(4)..]);
    format!("Accepted sidebar state at durable context boundary:\n{value}")
}
fn companion_request(state: &AuthoritativeState, input: &str) -> Request {
    let id = text(&state.session, "id").to_owned();
    let mut request = Request {
        session: id.clone(),
        cache_key: id,
        instructions: COMPANION_INSTRUCTIONS.into(),
        single_attempt: true,
        ..Request::default()
    };
    if !state.companion_grounding.is_empty() {
        request.messages.push(Arc::new(model::Message {
            role: "user".into(),
            text: state.companion_grounding.clone(),
            ..Default::default()
        }));
    }
    for x in &state.companion_exchanges[state.companion_context..] {
        request.messages.push(Arc::new(model::Message {
            role: "user".into(),
            text: text(x, "input").into(),
            ..Default::default()
        }));
        request.messages.push(Arc::new(
            serde_json::from_value(x["reply"].clone()).expect("validated companion reply"),
        ));
    }
    if !input.is_empty() {
        request.messages.push(Arc::new(model::Message {
            role: "user".into(),
            text: input.into(),
            ..Default::default()
        }));
    }
    request
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Proposal {
    label: Label,
    #[serde(default)]
    milestones: Vec<ProposedMilestone>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProposedMilestone {
    #[serde(default)]
    id: String,
    seq: u64,
    title: String,
    detail: String,
}
fn proposal(root: &Session, batch: &Batch, text_value: &str) -> Result<Value> {
    let proposal: Proposal = serde_json::from_str(text_value)
        .map_err(|e| SessionError::invalid(format!("invalid companion JSON: {e}")))?;
    let exchange = new_id();
    let mut milestones = Vec::new();
    for (index, m) in proposal.milestones.into_iter().enumerate() {
        let source = batch
            .sources
            .iter()
            .find(|source| source.seq == m.seq)
            .ok_or_else(|| SessionError::invalid("milestone must cite a source in this batch"))?;
        milestones.push(json!({"id":if m.id.is_empty(){format!("{exchange}:{index}")}else{m.id},"seq":m.seq,"time":source.time,"title":m.title,"detail":m.detail}));
    }
    let owner = lock(&root.inner);
    let id = text(&owner.state.session, "id");
    let observation = json!({"companion":ev_protocol::companion_id(id),"exchange":exchange,"base":batch.base,"through":batch.through,"label":proposal.label,"milestones":milestones});
    let event = json!({"seq":owner.state.last_seq+1,"time":Utc::now().fixed_offset(),"type":"observation","observation":observation});
    owner.state.validate_event(&event)?;
    Ok(observation)
}
/// The observation of `exchange` as the root's journal records it: with the
/// call that produced it. The root keeps what its companion used there,
/// since the companion's journal, the call's other record, can be removed.
fn publication(exchange: &Value) -> Value {
    let mut observation = exchange["observation"].clone();
    // an exchange written without a usage says nothing of its call.
    if exchange["usage"].is_object() {
        observation["call"] = json!({"model":text(exchange, "model"),"usage":exchange["usage"]});
    }
    observation
}
/// The label's state, with `waiting` decided by the session rather than by
/// the companion's reading of a batch that may lag it: a session waits only
/// on an open question or approval. A question asked in prose alone does
/// not count; the ask tool records the ones that do. A batch `behind` a
/// finished turn's answer read that turn as running, so the session
/// decides its whole state.
fn grounded_state(proposed: String, pending: bool, turn: bool, behind: bool) -> String {
    if pending {
        "waiting".into()
    } else if behind || proposed == "waiting" {
        if turn { "working" } else { "done" }.into()
    } else {
        proposed
    }
}
/// Publishes a proposed or saved observation; its state is grounded here,
/// under the lock the append takes, so a retry cannot replay a stale one.
/// A narrative written from a batch that ends before a finished turn's
/// answer calls finished work pending, and is not published: the label
/// says that it is catching up instead. The cursor still advances, so no
/// batch is read twice.
fn publish_observation(root: &Session, mut observation: Value) -> Result<Value> {
    let mut owner = lock(&root.inner);
    observation_eligible(&owner)?;
    let behind = observation["through"].as_u64().unwrap_or_default() < owner.state.final_answer;
    let proposed = text(&observation["label"], "state").to_owned();
    observation["label"]["state"] = json!(grounded_state(
        proposed,
        owner.state.question.is_some() || owner.state.approval.is_some(),
        owner.state.turn.is_some(),
        behind,
    ));
    if behind {
        observation["label"]["briefing"] = json!(CATCHING_UP);
        observation["label"]["next"] = json!("");
    }
    if owner
        .state
        .view
        .observation
        .as_ref()
        .is_some_and(|o| o.exchange == text(&observation, "exchange"))
    {
        return Ok(owner
            .state
            .view
            .label
            .as_ref()
            .map_or(Value::Null, |label| json!(label)));
    }
    root.append(
        &mut owner,
        "observation",
        "observation",
        observation,
        AppendClass::Normal,
    )?;
    Ok(owner
        .state
        .view
        .label
        .as_ref()
        .map_or(Value::Null, |label| json!(label)))
}
#[allow(
    clippy::needless_pass_by_value,
    reason = "adapts owned errors for Result::map_err"
)]
fn provider_error(error: ev_provider::Error) -> SessionError {
    SessionError::unavailable(error.to_string())
}
/// Shared Decisions quota for goal checks and scheduled completion audits.
#[derive(Default)]
pub struct AuditBudget {
    runs: Mutex<Vec<Time>>,
    slot: Mutex<()>,
}
impl AuditBudget {
    pub fn acquire(&self, cancel: &AtomicBool) -> Result<MutexGuard<'_, ()>> {
        self.acquire_when(|| cancel.load(Ordering::Acquire))
    }
    fn acquire_with_stop(
        &self,
        cancel: &AtomicBool,
        stopped: &AtomicBool,
    ) -> Result<MutexGuard<'_, ()>> {
        self.acquire_when(|| cancel.load(Ordering::Acquire) || stopped.load(Ordering::Acquire))
    }
    fn acquire_when(&self, cancelled: impl Fn() -> bool) -> Result<MutexGuard<'_, ()>> {
        loop {
            if cancelled() {
                return Err(SessionError::unavailable("completion audit cancelled"));
            }
            match self.slot.try_lock() {
                Ok(permit) => return Ok(permit),
                Err(TryLockError::Poisoned(error)) => return Ok(error.into_inner()),
                Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(10)),
            }
        }
    }
    pub fn claim(&self, limit: i64) -> bool {
        self.claim_at(limit, Utc::now().fixed_offset())
    }
    pub fn claim_at(&self, limit: i64, now: Time) -> bool {
        let Ok(limit) = usize::try_from(limit) else {
            return false;
        };
        let mut runs = lock(&self.runs);
        runs.retain(|at| now.signed_duration_since(*at) < ChronoDuration::hours(1));
        if runs.len() >= limit {
            return false;
        }
        runs.push(now);
        true
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) type TestAuditor =
    dyn Fn(&[Value], &ev_protocol::Goal, &AtomicBool) -> Result<ev_protocol::Verdict> + Send + Sync;
