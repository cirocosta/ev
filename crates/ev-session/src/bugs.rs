//! Transcript-assisted bug reports with one bounded, cancellable publication owner.
use crate::ErrorCode;
use crate::journal::AppendClass;
mod evidence;
mod github;
#[cfg(test)]
mod tests;
pub use evidence::{Citation, Finding};
pub use github::GitHub;

use crate::{
    AuthoritativeState, Config, Journal, Manager, Result, Session, SessionError, Settings, json,
    lock, text,
};
use ev_protocol::model::{Message, ToolCall, ToolSpec};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{
        Arc, Condvar, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Candidate {
    pub number: u64,
    pub title: String,
    pub body: String,
}
#[derive(Debug, Clone)]
pub struct PublicReport {
    pub id: String,
    pub title: String,
    pub body: String,
}
/// The backend owns no source session locks. Implementations must honor cancellation.
pub trait BugBackend: Send + Sync {
    fn candidates(&self, summary: &str, cancel: &AtomicBool) -> Result<Vec<Candidate>>;
    fn investigate(&self, settings: &Settings, input: &str, cancel: &AtomicBool)
    -> Result<Message>;
    fn find(&self, id: &str, cancel: &AtomicBool) -> Result<Option<String>>;
    fn publish(&self, report: &PublicReport, cancel: &AtomicBool) -> Result<String>;
}
#[derive(Debug, Clone)]
pub struct BugOptions {
    pub capacity: usize,
    pub retry: Duration,
    pub hourly_budget: usize,
    pub timeout: Duration,
}
impl Default for BugOptions {
    fn default() -> Self {
        Self {
            capacity: 32,
            retry: Duration::from_secs(300),
            hourly_budget: 10,
            timeout: Duration::from_secs(90),
        }
    }
}
struct Job {
    session: Weak<Session>,
    source: String,
    report: String,
    cancel: Arc<AtomicBool>,
}
struct Queue {
    jobs: VecDeque<Job>,
    scheduled: BTreeSet<(String, String)>,
    known: BTreeMap<String, Weak<Session>>,
    pending_loads: BTreeSet<String>,
    pending_summaries: BTreeMap<String, Instant>,
    attempts: BTreeMap<(String, String), Instant>,
    starts: VecDeque<Instant>,
    running: Option<(String, Arc<AtomicBool>)>,
    stopped: bool,
}
struct Shared {
    queue: Mutex<Queue>,
    wake: Condvar,
    backend: Arc<dyn BugBackend>,
    options: BugOptions,
}
pub struct BugService {
    shared: Arc<Shared>,
    worker: Mutex<Option<JoinHandle<()>>>,
    indexed: AtomicBool,
}
impl BugService {
    pub fn new(backend: Arc<dyn BugBackend>) -> Arc<Self> {
        Self::with_options(backend, BugOptions::default())
    }
    pub fn with_options(backend: Arc<dyn BugBackend>, options: BugOptions) -> Arc<Self> {
        Arc::new(Self {
            shared: Arc::new(Shared {
                queue: Mutex::new(Queue {
                    jobs: VecDeque::new(),
                    scheduled: BTreeSet::new(),
                    known: BTreeMap::new(),
                    pending_loads: BTreeSet::new(),
                    pending_summaries: BTreeMap::new(),
                    attempts: BTreeMap::new(),
                    starts: VecDeque::new(),
                    running: None,
                    stopped: false,
                }),
                wake: Condvar::new(),
                backend,
                options,
            }),
            worker: Mutex::new(None),
            indexed: AtomicBool::new(false),
        })
    }
    fn start(&self) -> Result<()> {
        let mut worker = lock(&self.worker);
        if worker.is_some() {
            return Ok(());
        }
        let shared = self.shared.clone();
        *worker = Some(
            thread::Builder::new()
                .name("ev-bug-reports".into())
                .spawn(move || worker_loop(&shared))?,
        );
        Ok(())
    }
    pub fn resume(&self, session: &Arc<Session>) -> Result<()> {
        let owner = lock(&session.inner);
        let (source, pending) = {
            if owner.state.delete.is_some() {
                return Ok(());
            }
            (
                text(&owner.state.session, "id").to_owned(),
                owner
                    .state
                    .bug_reports
                    .iter()
                    .filter(|report| !finished(report))
                    .map(|report| {
                        let attempts = report["attempts"].as_u64().unwrap_or_default();
                        let last = text(report, "last_attempt")
                            .parse::<ev_protocol::Time>()
                            .ok();
                        (text(report, "id").to_owned(), attempts, last)
                    })
                    .collect::<Vec<_>>(),
            )
        };
        let now = Instant::now();
        let mut queue = lock(&self.shared.queue);
        if queue.stopped {
            return Err(SessionError::unavailable(
                "bug reporting service is stopped",
            ));
        }
        queue.attempts.retain(|(owner, report), _| {
            owner != &source || pending.iter().any(|(id, _, _)| id == report)
        });
        if pending.is_empty() {
            queue.known.remove(&source);
            return Ok(());
        }
        queue.known.insert(source.clone(), Arc::downgrade(session));
        while queue
            .starts
            .front()
            .is_some_and(|start| now.duration_since(*start) >= Duration::from_secs(3600))
        {
            queue.starts.pop_front();
        }
        let wall = chrono::Utc::now();
        for (report, attempts, last) in pending {
            let exhausted = attempts >= ev_protocol::authority::MAX_BUG_REPORT_ATTEMPTS;
            let backoff =
                self.shared
                    .options
                    .retry
                    .saturating_mul(if attempts >= 2 { 2 } else { 1 });
            if !exhausted
                && last.is_some_and(|last| {
                    wall.signed_duration_since(last)
                        .to_std()
                        .unwrap_or_default()
                        < backoff
                })
            {
                continue;
            }
            let key = (source.clone(), report.clone());
            if queue.scheduled.contains(&key)
                || queue
                    .attempts
                    .get(&key)
                    .is_some_and(|last| now.duration_since(*last) < self.shared.options.retry)
            {
                continue;
            }
            if queue.scheduled.len() >= self.shared.options.capacity
                || (!exhausted && queue.starts.len() >= self.shared.options.hourly_budget)
            {
                continue;
            }
            queue.scheduled.insert(key.clone());
            queue.attempts.insert(key, now);
            if !exhausted {
                queue.starts.push_back(now);
            }
            queue.jobs.push_back(Job {
                session: Arc::downgrade(session),
                source: source.clone(),
                report,
                cancel: Arc::new(AtomicBool::new(false)),
            });
        }
        let has_work = !queue.jobs.is_empty();
        drop(queue);
        drop(owner);
        if has_work {
            self.start()?;
            self.shared.wake.notify_all();
        }
        Ok(())
    }
    pub fn cancel_session(&self, source: &str) -> Result<()> {
        let mut queue = lock(&self.shared.queue);
        let keys = queue
            .jobs
            .iter()
            .filter(|job| job.source == source)
            .map(|job| (job.source.clone(), job.report.clone()))
            .collect::<Vec<_>>();
        queue.jobs.retain(|job| job.source != source);
        for key in keys {
            queue.scheduled.remove(&key);
        }
        if let Some((running, cancel)) = &queue.running
            && running == source
        {
            cancel.store(true, Ordering::Release);
            ev_provider::wake_cancelled();
        }
        while queue
            .running
            .as_ref()
            .is_some_and(|(running, _)| running == source)
        {
            queue = self
                .shared
                .wake
                .wait(queue)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        queue.known.remove(source);
        queue.attempts.retain(|(owner, _), _| owner != source);
        Ok(())
    }
    pub fn shutdown(&self) -> Result<()> {
        {
            let mut queue = lock(&self.shared.queue);
            queue.stopped = true;
            queue.jobs.clear();
            queue.scheduled.clear();
            if let Some((_, cancel)) = &queue.running {
                cancel.store(true, Ordering::Release);
                ev_provider::wake_cancelled();
            }
            self.shared.wake.notify_all();
        }
        if let Some(worker) = lock(&self.worker).take()
            && worker.thread().id() != thread::current().id()
        {
            worker
                .join()
                .map_err(|_| SessionError::unavailable("bug reporting worker failed"))?;
        }
        Ok(())
    }
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let until = Instant::now() + timeout;
        let mut queue = lock(&self.shared.queue);
        while !queue.scheduled.is_empty() {
            let remaining = until.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            queue = self
                .shared
                .wake
                .wait_timeout(queue, remaining)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        true
    }
}
impl Drop for BugService {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}
fn worker_loop(shared: &Arc<Shared>) {
    loop {
        let job = {
            let mut queue = lock(&shared.queue);
            while queue.jobs.is_empty() && !queue.stopped {
                queue = shared
                    .wake
                    .wait(queue)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            if queue.stopped {
                return;
            }
            let job = queue.jobs.pop_front().expect("queued job");
            queue.running = Some((job.source.clone(), job.cancel.clone()));
            job
        };
        let watchdog = Deadline::new(job.cancel.clone(), shared.options.timeout);
        let session = job.session.upgrade();
        if let Some(session) = &session {
            if matches!(session.begin_bug_attempt(&job.report), Ok(true)) {
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    session.process_bug(&job.report, shared.backend.as_ref(), &job.cancel)
                }));
                // A watchdog expiry consumes the durable attempt too. Shutdown
                // may prevent this append; the next owner settles exhaustion.
                match outcome {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => {
                        let _ = session.bug_error(&job.report, &error.to_string());
                    }
                    Err(_) => {
                        let _ =
                            session.bug_error(&job.report, "bug investigation failed internally");
                    }
                }
            }
        }
        drop(watchdog);
        // consistent session-to-queue lock order prevents stale terminal pruning
        // from discarding a newly admitted report's retry fence.
        let owner = session.as_ref().map(|session| lock(&session.inner));
        let pending = owner
            .as_ref()
            .map(|owner| {
                owner
                    .state
                    .bug_reports
                    .iter()
                    .filter(|report| !finished(report))
                    .map(|report| text(report, "id").to_owned())
                    .collect::<BTreeSet<_>>()
            })
            .unwrap_or_default();
        let mut queue = lock(&shared.queue);
        queue.running = None;
        queue.scheduled.remove(&(job.source.clone(), job.report));
        queue
            .attempts
            .retain(|(source, report), _| source != &job.source || pending.contains(report));
        if pending.is_empty()
            && !queue
                .scheduled
                .iter()
                .any(|(source, _)| source == &job.source)
        {
            queue.known.remove(&job.source);
        }
        shared.wake.notify_all();
    }
}
struct Deadline {
    stop: Arc<(Mutex<bool>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}
impl Deadline {
    fn new(cancel: Arc<AtomicBool>, timeout: Duration) -> Self {
        let stop = Arc::new((Mutex::new(false), Condvar::new()));
        let ending = stop.clone();
        let worker = thread::spawn(move || {
            let guard = lock(&ending.0);
            let (guard, result) = ending
                .1
                .wait_timeout_while(guard, timeout, |stopped| !*stopped)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if result.timed_out() && !*guard {
                cancel.store(true, Ordering::Release);
                ev_provider::wake_cancelled();
            }
        });
        Self {
            stop,
            worker: Some(worker),
        }
    }
}
impl Drop for Deadline {
    fn drop(&mut self) {
        *lock(&self.stop.0) = true;
        self.stop.1.notify_all();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub fn default_service(config: &Config) -> Arc<BugService> {
    BugService::new(Arc::new(NativeBackend {
        provider: config.provider.clone(),
        runtime: config.runtime.clone(),
        github: GitHub::new(
            config.config_directory.clone(),
            config.provider.environment.clone(),
        ),
    }))
}
struct NativeBackend {
    provider: Arc<ev_provider::Factory>,
    runtime: Option<Arc<dyn crate::RuntimeFactory>>,
    github: GitHub,
}
impl BugBackend for NativeBackend {
    fn candidates(&self, summary: &str, cancel: &AtomicBool) -> Result<Vec<Candidate>> {
        self.github.candidates(summary, cancel)
    }
    fn find(&self, id: &str, cancel: &AtomicBool) -> Result<Option<String>> {
        self.github.find(id, cancel)
    }
    fn publish(&self, report: &PublicReport, cancel: &AtomicBool) -> Result<String> {
        self.github.publish(report, cancel)
    }
    fn investigate(
        &self,
        settings: &Settings,
        input: &str,
        cancel: &AtomicBool,
    ) -> Result<Message> {
        let provider = self
            .runtime
            .as_ref()
            .map_or_else(
                || {
                    self.provider.provider_with_cancel(
                        &settings.provider,
                        &settings.model,
                        &settings.effort,
                        cancel,
                    )
                },
                |factory| factory.provider(settings),
            )
            .map_err(|_| {
                SessionError::unavailable(
                    "bug investigator provider is unavailable; check provider settings",
                )
            })?;
        let request = ev_provider::Request {
            instructions: evidence::INSTRUCTIONS.into(),
            messages: vec![Arc::new(Message {
                role: "user".into(),
                text: input.into(),
                ..Message::default()
            })],
            single_attempt: true,
            max_output_tokens: Some(4096),
            ..Default::default()
        };
        provider
            .complete(&request, cancel, &mut |_| {})
            .map(|response| response.message)
            .map_err(|_| {
                SessionError::unavailable("bug investigation failed; check provider configuration")
            })
    }
}
pub fn spec() -> ToolSpec {
    ev_tools::bug::definition()
}
impl Session {
    pub(crate) fn bug_tool(
        self: &Arc<Self>,
        call: &ToolCall,
        cancel: &AtomicBool,
    ) -> ev_tools::ToolResult {
        let result = (|| -> Result<Value> {
            let request = ev_tools::bug::Request::parse(&call.arguments)
                .map_err(|error| SessionError::invalid(error.to_string()))?;
            let service = self
                .config
                .bugs
                .as_ref()
                .ok_or_else(|| SessionError::unavailable("bug reporting is not configured"))?;
            if cancel.load(Ordering::Acquire) {
                return Err(SessionError::unavailable(
                    "bug report cancelled before admission",
                ));
            }
            let status = {
                let mut owner = lock(&self.inner);
                let source = text(&owner.state.session, "id");
                let id = if request.action == "status" {
                    request.report_id.clone()
                } else {
                    ev_protocol::authority::bug_report_id(source, &request.description())
                };
                if request.action != "status"
                    && !owner
                        .state
                        .bug_reports
                        .iter()
                        .any(|report| text(report, "id") == id)
                {
                    let turn = owner.state.turn.clone().ok_or_else(|| {
                        SessionError::conflict("bug reports need an active native turn")
                    })?;
                    let change = json!({"action":"queue","id":id,"request":request.description(),"settings":owner.state.session["settings"],"turn":turn,"call":call.id,"through":owner.state.last_seq,"build":self.config.build});
                    self.append(
                        &mut owner,
                        "bug.report",
                        "bug_report",
                        change,
                        AppendClass::Normal,
                    )?;
                }
                let report = owner
                    .state
                    .bug_reports
                    .iter()
                    .find(|report| text(report, "id") == id)
                    .ok_or_else(|| {
                        SessionError::new(
                            ErrorCode::NotFound,
                            "report_id was not found in this session",
                        )
                    })?;
                status(report)
            };
            service.resume(self)?;
            Ok(status)
        })();
        result.map_or_else(ev_tools::ToolResult::failure, |status| {
            ev_tools::ToolResult::text(status.to_string())
        })
    }
    /// Called only after the source's publication worker has been cancelled and joined.
    pub(crate) fn remove_bug_receipts(&self) -> Result<()> {
        let reports = lock(&self.inner)
            .state
            .bug_reports
            .iter()
            .map(|report| text(report, "id").to_owned())
            .collect::<Vec<_>>();
        let directory = self.config.directory.join("bug-reports");
        let mut removed = false;
        for id in reports {
            match std::fs::remove_file(directory.join(format!("{id}.jsonl"))) {
                Ok(()) => removed = true,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        if removed {
            std::fs::File::open(directory)?.sync_all()?;
        }
        Ok(())
    }
    fn bug_snapshot(&self, id: &str) -> Result<(Value, Vec<Value>)> {
        let owner = lock(&self.inner);
        if owner.state.delete.is_some() || owner.broken.is_some() {
            return Err(SessionError::closed());
        }
        let report = owner
            .state
            .bug_reports
            .iter()
            .find(|report| text(report, "id") == id)
            .cloned()
            .ok_or_else(SessionError::not_found)?;
        let through = usize::try_from(report["through"].as_u64().unwrap_or_default())
            .map_err(|_| SessionError::invalid("bug report boundary is invalid"))?;
        if through > owner.journal.len() {
            return Err(SessionError::invalid(
                "bug report boundary exceeds its journal",
            ));
        }
        let lines = owner.journal.lines()[..through].to_vec();
        drop(owner);
        Ok((
            report,
            lines
                .iter()
                .map(|line| crate::journal::decode(line))
                .collect(),
        ))
    }
    fn change_bug(&self, change: Value) -> Result<()> {
        self.append(
            &mut lock(&self.inner),
            "bug.report",
            "bug_report",
            change,
            AppendClass::Normal,
        )
    }
    fn submit_bug(&self, id: &str, url: &str) -> Result<()> {
        validate_url(url)?;
        // Record the checked result even if ordinary session work filled
        // the log while the remote operation was in flight.
        self.append(
            &mut lock(&self.inner),
            "bug.report",
            "bug_report",
            json!({"action":"submitted","id":id,"url":url}),
            AppendClass::Finalization,
        )
    }
    fn begin_bug_attempt(&self, id: &str) -> Result<bool> {
        let mut owner = lock(&self.inner);
        let Some(report) = owner
            .state
            .bug_reports
            .iter()
            .find(|report| text(report, "id") == id)
        else {
            return Ok(false);
        };
        if finished(report) {
            return Ok(false);
        }
        if report["attempts"].as_u64().unwrap_or_default()
            >= ev_protocol::authority::MAX_BUG_REPORT_ATTEMPTS
        {
            let error = text(report, "error");
            let error = if error.is_empty() {
                "last attempt did not record an outcome"
            } else {
                error
            };
            let change = terminal_bug_error(report, id, error);
            self.append(
                &mut owner,
                "bug.report",
                "bug_report",
                change,
                AppendClass::Finalization,
            )?;
            return Ok(false);
        }
        let change = json!({"action":"attempt","id":id});
        let event = Self::next_event(&owner, "bug.report", "bug_report", change.clone());
        if let Err(error) = owner.journal.encode_checked(&event, AppendClass::Normal) {
            if error.code != ErrorCode::Conflict {
                return Err(error);
            }
            let terminal = terminal_bug_error(report, id, &error.to_string());
            self.append(
                &mut owner,
                "bug.report",
                "bug_report",
                terminal,
                AppendClass::Finalization,
            )?;
            return Ok(false);
        }
        self.append(
            &mut owner,
            "bug.report",
            "bug_report",
            change,
            AppendClass::Normal,
        )?;
        Ok(true)
    }

    fn bug_error(&self, id: &str, error: &str) -> Result<()> {
        let error = ev_tools::cap_at(&ev_tools::bug::sanitize(error), 500);
        let error = if error.trim().is_empty() {
            "bug report attempt failed"
        } else {
            &error
        };
        let mut owner = lock(&self.inner);
        let Some(report) = owner
            .state
            .bug_reports
            .iter()
            .find(|report| text(report, "id") == id)
        else {
            return Ok(());
        };
        if finished(report) {
            return Ok(());
        }
        let (change, class) = if report["attempts"].as_u64().unwrap_or_default()
            >= ev_protocol::authority::MAX_BUG_REPORT_ATTEMPTS
        {
            (
                terminal_bug_error(report, id, error),
                AppendClass::Finalization,
            )
        } else {
            (
                json!({"action":"error","id":id,"error":error}),
                AppendClass::Normal,
            )
        };
        self.append(&mut owner, "bug.report", "bug_report", change, class)
    }

    fn investigate_bug(
        &self,
        id: &str,
        report: &Value,
        events: &[Value],
        backend: &dyn BugBackend,
        cancel: &AtomicBool,
    ) -> Result<Finding> {
        let directory = self.config.directory.join("bug-reports");
        ev_store::fs::private_dir(&directory).map_err(crate::error::dirty_as_invalid)?;
        let path = directory.join(format!("{id}.jsonl"));
        let mut journal = if path.exists() {
            Journal::open(&path)?
        } else {
            Journal::create(&path)?
        };
        let recorded = journal
            .records(0)
            .rev()
            .find(|record| record.get("finding").is_some());
        let finding = if let Some(recorded) = recorded {
            if recorded["through"] != report["through"] {
                return Err(SessionError::invalid(
                    "investigation receipt has a different source boundary",
                ));
            }
            let candidates: Vec<Candidate> =
                serde_json::from_value(recorded["candidates"].clone())?;
            validate_candidates(&candidates)?;
            let finding: Finding = serde_json::from_value(recorded["finding"].clone())?;
            let (_, sources) = evidence::capture(events, report, &candidates);
            finding.validate(&sources, &candidates)?;
            finding
        } else {
            let candidates = backend.candidates(
                &ev_tools::bug::sanitize(text(&report["request"], "summary")),
                cancel,
            )?;
            validate_candidates(&candidates)?;
            let (input, sources) = evidence::capture(events, report, &candidates);
            let settings = serde_json::from_value(report["settings"].clone())?;
            let message = backend.investigate(&settings, &input, cancel)?;
            check_cancel(cancel)?;
            let finding = Finding::parse(&message, &sources, &candidates)?;
            journal.append(
                &json!({"finding":finding,"candidates":candidates,"through":report["through"]}),
                AppendClass::Normal,
            )?;
            finding
        };
        Ok(finding)
    }
    fn process_bug(&self, id: &str, backend: &dyn BugBackend, cancel: &AtomicBool) -> Result<()> {
        let (mut report, events) = self.bug_snapshot(id)?;
        if finished(&report) {
            return Ok(());
        }
        if text(&report, "phase") == "queued" {
            let finding = self.investigate_bug(id, &report, &events, backend, cancel)?;
            check_cancel(cancel)?;
            let action = if finding.disposition == "dismiss" {
                "dismissed"
            } else {
                "ready"
            };
            self.change_bug(json!({"action":action,"id":id,"finding":finding}))?;
            report = self.bug_snapshot(id)?.0;
        }
        check_cancel(cancel)?;
        if text(&report, "phase") == "dismissed" {
            return Ok(());
        }
        let finding: Finding = serde_json::from_value(report["finding"].clone())?;
        if finding.disposition == "duplicate" {
            if text(&report, "phase") == "ready" {
                self.change_bug(json!({"action":"publishing","id":id}))?;
            }
            return self.submit_bug(
                id,
                &format!("https://github.com/cirocosta/ev/issues/{}", finding.duplicate),
            );
        }
        if text(&report, "phase") == "publishing" {
            let Some(url) = backend.find(id, cancel)? else {
                return Err(SessionError::unavailable(
                    "publication outcome is uncertain; no issue with the report marker was found, so no new issue was created",
                ));
            };
            return self.submit_bug(id, &url);
        }
        if let Some(url) = backend.find(id, cancel)? {
            validate_url(&url)?;
            self.change_bug(json!({"action":"publishing","id":id}))?;
            return self.submit_bug(id, &url);
        }
        let source = text(&lock(&self.inner).state.session, "id").to_owned();
        let publication = evidence::publication(&report, &finding, &source, &self.config.build)?;
        check_cancel(cancel)?;
        self.change_bug(json!({"action":"publishing","id":id}))?;
        let url=backend.publish(&publication,cancel).map_err(|_|SessionError::unavailable("publication outcome is uncertain; reconciliation will search the report marker without creating another issue"))?;
        self.submit_bug(id, &url)
    }
}
fn validate_candidates(candidates: &[Candidate]) -> Result<()> {
    if candidates.len() > 10
        || candidates.iter().any(|candidate| {
            candidate.number == 0 || candidate.title.len() > 200 || candidate.body.len() > 2000
        })
    {
        return Err(SessionError::invalid(
            "issue candidates exceed their bounds",
        ));
    }
    Ok(())
}
fn status(report: &Value) -> Value {
    let phase = text(report, "phase");
    let error = text(report, "error");
    json!({"report_id":report["id"],"status":phase,"investigation":report["id"],"issue_url":report["url"].as_str().unwrap_or_default(),"error":error})
}
fn check_cancel(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) {
        Err(SessionError::unavailable(
            "bug reporting operation cancelled",
        ))
    } else {
        Ok(())
    }
}
fn validate_url(url: &str) -> Result<()> {
    let number = url
        .strip_prefix("https://github.com/cirocosta/ev/issues/")
        .unwrap_or_default();
    if number.starts_with('0')
        || !number.bytes().all(|byte| byte.is_ascii_digit())
        || number.parse::<u64>().is_err()
    {
        Err(SessionError::invalid(
            "GitHub returned an issue outside cirocosta/ev",
        ))
    } else {
        Ok(())
    }
}
/// Whether a report needs no more work.
pub(crate) fn finished(report: &Value) -> bool {
    ev_protocol::authority::bug_report_finished(report)
}

fn terminal_bug_error(report: &Value, id: &str, error: &str) -> Value {
    let action = if text(report, "phase") == "publishing" {
        "publication_unknown"
    } else {
        "failed"
    };
    json!({"action":action,"id":id,"error":error})
}
/// How many of the session's reports still need work.
pub(crate) fn pending(state: &AuthoritativeState) -> usize {
    state
        .bug_reports
        .iter()
        .filter(|report| !finished(report))
        .count()
}
fn has_pending_reports(summary: &Value) -> bool {
    summary["pending_bug_reports"].as_u64().unwrap_or(0) > 0
}

impl Manager {
    /// Resume the reports sessions left pending. The first call finds
    /// them from listing summaries, which a listing at startup folds
    /// anyway, and loads only the sessions with one.
    pub fn resume_bug_reports(&self) -> Result<()> {
        let Some(service) = &self.config.bugs else {
            return Ok(());
        };
        if !service.indexed.swap(true, Ordering::AcqRel) {
            let (ids, described) = match self.describe_journals() {
                Ok(described) => described,
                Err(error) => {
                    service.indexed.store(false, Ordering::Release);
                    return Err(error);
                }
            };
            let now = Instant::now();
            let mut queue = lock(&service.shared.queue);
            for (id, summary) in ids.iter().zip(described) {
                match summary {
                    Ok(summary) if has_pending_reports(&summary) => {
                        queue.pending_loads.insert(id.clone());
                    }
                    Err(error) if error.code == ErrorCode::Unavailable => {
                        queue.pending_summaries.insert(id.clone(), now);
                    }
                    // unrelated corrupt or missing history must not disable reports.
                    _ => (),
                }
            }
        }
        let due = {
            let now = Instant::now();
            lock(&service.shared.queue)
                .pending_summaries
                .iter_mut()
                .filter_map(|(id, last)| {
                    if now.saturating_duration_since(*last) < service.shared.options.retry {
                        return None;
                    }
                    *last = now;
                    Some(id.clone())
                })
                .collect::<Vec<_>>()
        };
        for id in due {
            // retry the summary without opening a writer for unrelated history.
            let pending = match self.describe(&id) {
                Ok(summary) => has_pending_reports(&summary),
                Err(error) if error.code == ErrorCode::Unavailable => continue,
                Err(_) => false,
            };
            let mut queue = lock(&service.shared.queue);
            queue.pending_summaries.remove(&id);
            if pending {
                queue.pending_loads.insert(id);
            }
        }
        let pending_loads = lock(&service.shared.queue).pending_loads.clone();
        for id in pending_loads {
            // loading registers the live owner; never hold the queue lock across it.
            match self.get(&id) {
                Ok(_) => (),
                Err(error) if matches!(error.code, ErrorCode::NotFound | ErrorCode::Closed) => (),
                Err(_) => continue,
            }
            lock(&service.shared.queue).pending_loads.remove(&id);
        }
        let known = {
            let mut queue = lock(&service.shared.queue);
            queue.known.retain(|_, session| session.strong_count() > 0);
            let owners = queue.known.keys().cloned().collect::<BTreeSet<_>>();
            queue
                .attempts
                .retain(|(source, _), _| owners.contains(source));
            queue.known.values().cloned().collect::<Vec<_>>()
        };
        for session in known.into_iter().filter_map(|session| session.upgrade()) {
            service.resume(&session)?;
        }
        Ok(())
    }
}
