//! Explicitly started background observation.
use crate::error::store_unavailable;
use crate::journal::AppendClass;
mod audits;
#[cfg(test)]
mod goal_supervisor;
mod observation;
use crate::{
    Arc, AtomicBool, AuthoritativeState, Condvar, Duration, ErrorCode, HashMap, Journal, Manager,
    Mutex, MutexGuard, Ordering, Result, Session, SessionError, Settings, Value, fs, journal, json,
    lock, text, validate_id,
};
use chrono::{Duration as ChronoDuration, Utc};
use ev_protocol::{Jitter, Time};
use ev_provider::{Provider, Request, Response};
use ev_store::routine::{RunResult, Store};
pub(crate) use observation::human_shell_event;
use observation::{
    CONTEXT_BYTES, companion_batch_from_records, companion_request, grounding, label_eligible,
    lifecycle, proposal, publication, publish_observation, wants_label,
};
use std::{
    sync::{TryLockError, atomic::AtomicU64},
    thread::{self, JoinHandle},
    time::Instant,
};

const RESERVE_BYTES: u64 = 640 << 10;
/// The passes one trigger may run for a session whose label is behind a
/// finished turn's answer; see `observe_caught_up`.
const CATCH_UP_PASSES: usize = 4;

/// What the owner's settings allow one background provider role.
#[derive(Clone, Copy)]
pub(crate) struct RolePolicy {
    pub enabled: bool,
    /// The most runs in an hour.
    pub budget: usize,
}
type Policy = Arc<dyn Fn(&str) -> Result<RolePolicy> + Send + Sync>;
type Clock = Arc<dyn Fn() -> Time + Send + Sync>;

#[derive(Clone)]
pub(crate) struct BackgroundConfig {
    /// The longest the worker waits between passes; it draws each wait
    /// from the second half of this.
    pub every: Duration,
    pub wait: Duration,
    pub retry: Duration,
    pub companion_timeout: Duration,
    pub policy: Option<Policy>,
    pub clock: Option<Clock>,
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
    slot: Mutex<()>,
    /// The first pass recovered the sessions a stop left unfinished.
    recovered: AtomicBool,
    stopped: AtomicBool,
    wake_version: AtomicU64,
    wake_lock: Mutex<()>,
    wake_changed: Condvar,
    worker: Mutex<Option<JoinHandle<()>>>,
}
impl Background {
    pub fn new(manager: Arc<Manager>, results: Arc<Store>) -> Arc<Self> {
        Self::with_config(manager, results, BackgroundConfig::default())
    }
    pub(crate) fn with_config(
        manager: Arc<Manager>,
        results: Arc<Store>,
        config: BackgroundConfig,
    ) -> Arc<Self> {
        Arc::new(Self {
            manager,
            results,
            config,
            runs: Mutex::default(),
            companions: Mutex::default(),
            removals: Mutex::default(),
            slot: Mutex::new(()),
            recovered: AtomicBool::new(false),
            stopped: AtomicBool::new(false),
            wake_version: AtomicU64::new(0),
            wake_lock: Mutex::new(()),
            wake_changed: Condvar::new(),
            worker: Mutex::new(None),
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
                        if let Err(error) = background.tick(&background.stopped) {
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
        let worker = lock(&self.worker).take();
        if worker.is_some_and(|worker| worker.join().is_err()) {
            failure = Some(SessionError::unavailable("background worker failed"));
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
    fn policy(&self, role: &str) -> Result<RolePolicy> {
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
        Ok(RolePolicy {
            enabled: assignment.enabled,
            budget: usize::try_from(assignment.budget).unwrap_or_default(),
        })
    }
    fn enabled(&self, role: &str) -> Result<bool> {
        self.policy(role).map(|policy| policy.enabled)
    }
    fn spend(&self) -> Result<()> {
        let RolePolicy { enabled, budget } = self.policy("background")?;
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
        self.check_cancel(cancel)?;
        self.manager.settle_stopped_work();
        let unloaded = self.manager.unload_idle(self.manager.config.unload_after);
        let resumed = self.manager.resume_bug_reports();
        if !self.recovered.load(Ordering::Acquire) {
            match self.manager.recover_unfinished() {
                Ok(()) => self.recovered.store(true, Ordering::Release),
                Err(error) => eprintln!("ev: unfinished sessions: {error}"),
            }
        }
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
        self.manager.flush_catalog();
        if self.enabled("background")? {
            for info in &sessions {
                self.check_cancel(cancel)?;
                if !self.enabled("background")? {
                    break;
                }
                self.label(info, cancel)?;
            }
        }
        self.tick_audits(&sessions, cancel)
    }
    /// Bring the label of a listed session up to date, if it is due.
    fn label(&self, info: &Value, cancel: &AtomicBool) -> Result<()> {
        if !wants_label(info) {
            return Ok(());
        }
        let id = text(info, "id");
        // Recovery can make a label stale by appending turn.end.
        // Loading an interrupted parent just to refresh that label
        // could also launch its still-pending children.
        if info["settled"] == false
            && text(&info["ended"], "status") == "interrupted"
            && self.manager.loaded(id).is_none()
        {
            return Ok(());
        }
        let previous = self.results.get("label", id).map_err(store_unavailable)?;
        // a session not yet due stays as it is: loading it only to
        // skip it would reload an unloaded one on every tick.
        let listed = format!(
            "{}:{}",
            info["label"]["through"].as_u64().unwrap_or_default(),
            info["source_seq"].as_u64().unwrap_or_default()
        );
        if !self.due(&listed, previous.as_ref()) {
            return Ok(());
        }
        let Some(session) = self.open_target("label", id, &listed, previous.as_ref(), cancel)?
        else {
            return Ok(());
        };
        let mut marker = {
            let owner = lock(&session.inner);
            if label_eligible(&owner).is_err() {
                return Ok(());
            }
            let base = owner.state.view.label.as_ref().map_or(0, |l| l.through);
            let source = owner.state.view.source_seq();
            if source <= base {
                return Ok(());
            }
            format!("{base}:{source}")
        };
        if marker != listed && !self.due(&marker, previous.as_ref()) {
            return Ok(());
        }
        let result = self.observe_caught_up(&session, id, &mut marker, cancel);
        if self.cancelled(cancel) {
            return self.check_cancel(cancel);
        }
        // disabled policies do not stamp an error and impose a retry delay
        // when enabled again. A durable reply remains publishable later.
        if !self.enabled("background")? {
            return Ok(());
        }
        self.save_result("label", id, &marker, previous.as_ref(), result)
    }
    /// Open one target of a pass. Answers none when it went away since it was
    /// listed. A failure is kept with the target, which waits as after any
    /// other, and does not end the pass for the sessions after it.
    fn open_target(
        &self,
        routine: &str,
        id: &str,
        marker: &str,
        previous: Option<&RunResult>,
        cancel: &AtomicBool,
    ) -> Result<Option<Arc<Session>>> {
        match self.manager.get(id) {
            Ok(session) => Ok(Some(session)),
            Err(error) => {
                self.check_cancel(cancel)?;
                // like a provider failure, an open failure must not delay
                // a routine that was disabled while the journal opened.
                let role = if routine == "label" {
                    "background"
                } else {
                    "decisions"
                };
                if !matches!(error.code, ErrorCode::NotFound | ErrorCode::Closed)
                    && self.enabled(role)?
                {
                    self.save_result(routine, id, marker, previous, Err(error))?;
                }
                Ok(None)
            }
        }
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
        if !self.enabled("background")? {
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
            label_eligible(&owner)?;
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
        companion.repair()?;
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
        if !self.enabled("background")? {
            return Err(SessionError::unavailable("background is disabled"));
        }
        let provider = self.background_provider(cancel)?;
        self.spend()?;
        let input = serde_json::to_string(&batch)?;
        let label = { lock(&root.inner).state.view.label.clone() };
        companion.ground(label.as_ref())?;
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
    /// Write again what a failed append left, and take it into the state.
    fn repair(&mut self) -> Result<()> {
        if !self.broken {
            return Ok(());
        }
        let recovered = self.journal.retry()?;
        if recovered.len() == 0 {
            return Err(SessionError::unavailable(
                "companion storage failed; restart before retrying",
            ));
        }
        for (event, line) in recovered {
            self.state.apply_line(&event, &line)?;
        }
        self.broken = false;
        Ok(())
    }
    /// Start the conversation again from `label` once it outgrew its
    /// context, or when it has neither an exchange nor the label's history.
    fn ground(&mut self, label: Option<&ev_protocol::Label>) -> Result<()> {
        let request = companion_request(&self.state, "");
        let size = request.instructions.len()
            + request.messages.iter().map(|m| m.text.len()).sum::<usize>();
        let unaware = self.state.companion_exchanges.is_empty()
            && label.is_some()
            && self.state.companion_grounding.is_empty();
        if size <= CONTEXT_BYTES && !unaware {
            return Ok(());
        }
        self.append(
            "companion.boundary",
            "companion_boundary",
            json!({"grounding":grounding(label)}),
        )
    }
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
