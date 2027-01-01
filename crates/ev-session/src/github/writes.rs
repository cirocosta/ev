//! Writes to GitHub that survive lost replies and restarts without being
//! sent twice.
//!
//! A client chooses the operation id and keeps it with its draft. The
//! server records the operation, its payload's fingerprint and the
//! credential that submitted it before anything is sent:
//!
//! ```text
//! queued --claim--> claimed --GitHub answers--> applied | rejected
//!                      |--reply lost, or crash--> unknown --marker found--> applied
//! ```
//!
//! The claim is recorded before the one request to GitHub, and only the
//! holder of the operation's lock moves it on. A `claimed` record found by
//! the next holder means its dispatcher died, so the outcome is unknown.
//! Nothing leaves `unknown` except positive evidence: the marker that every
//! created comment, issue or pull request carries, by the same account.
//! An absent marker proves nothing (GitHub's lists lag), so an unknown
//! write is never sent again; the person decides, with a new operation.
use super::{Access, Answer, Service, Transport, marker, refusal, text};
use crate::{ErrorCode, Result, SessionError, now, valid_id};
use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{ops::ControlFlow, path::PathBuf};

pub(super) mod merge;

/// The longest title and body the server sends.
const MAX_TITLE: usize = 256;
const MAX_BODY: usize = 60_000;
/// Well above the largest request a client or a tool call can send, so every
/// record that was written can be read back.
const MAX_RECORD: u64 = 25 << 20;
/// Pages read when looking for an operation's marker.
const RECONCILE_PAGES: u32 = 10;
/// A queued write older than this at startup is rejected, not sent.
const STALE_QUEUE: chrono::TimeDelta = chrono::TimeDelta::hours(1);

/// A write a client asks for. Fields not used by its kind must be absent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OperationRequest {
    pub id: String,
    /// Operation name, for example `comment.create`. See `write_fields`
    /// for the accepted names and the fields each operation requires.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_login: Option<String>,
    /// The viewer an interactive client based its write on.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_login: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment_id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub viewer_node_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    /// `open` or `closed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<bool>,
    /// For an edit, the values it was made from. A remote value that
    /// differs is a conflict. GitHub has no compare-and-swap for these
    /// edits: the check runs just before the request, not with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<Expect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// `LEFT` or `RIGHT` in the diff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub side: Option<String>,
    /// A source line on that side, not a diff position.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_id: Option<String>,
    /// The base an inline review's diff was read against. A moved or changed
    /// base can put other text at the same lines.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub add: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remove: Option<Vec<String>>,
    /// `squash`, `merge` or `rebase`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<String>,
    /// A review's inline comments, posted with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comments: Option<Vec<super::ReviewComment>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    /// Recorded, not sent.
    Queued,
    /// About to be sent, or being sent, by the lock's holder.
    Claimed,
    /// GitHub confirmed it, or its marker was found.
    Applied,
    /// GitHub refused it, or the server did not send it.
    Rejected,
    /// It may have been applied; not sent again.
    Unknown,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Record {
    repository: String,
    request: OperationRequest,
    fingerprint: String,
    /// The account that submitted it, and the digest of the API address
    /// and token it was submitted under: the write is sent, and looked
    /// for, only under the same.
    login: String,
    #[serde(default)]
    review_user_id: u64,
    credential: String,
    client: String,
    /// A model write that must not start without its turn.
    #[serde(default)]
    turn_bound: bool,
    phase: Phase,
    created: String,
    #[serde(default)]
    claimed: String,
    #[serde(default)]
    finished: String,
    #[serde(default)]
    receipt: Value,
    #[serde(default)]
    error: Value,
    /// The remote values that conflicted with an edit's expectation.
    #[serde(default)]
    current: Value,
    /// Applied by finding its marker after the reply was lost.
    #[serde(default)]
    reconciled: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    label_steps: Vec<LabelStep>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum LabelAction {
    Add,
    Remove,
}

#[derive(Clone, Copy, Debug, PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum LabelPhase {
    Queued,
    Claimed,
    Applied,
    Rejected,
    Unknown,
    Skipped,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct LabelStep {
    action: LabelAction,
    names: Vec<String>,
    phase: LabelPhase,
    error: Value,
}

impl OperationRequest {
    fn uses_startup_admission(&self) -> bool {
        self.explicit_labels()
            || self.labeled_create()
            || matches!(
                self.kind.as_str(),
                "review_thread.set_resolution" | "review.create" | "pull.merge"
            )
    }

    fn explicit_labels(&self) -> bool {
        matches!(
            self.kind.as_str(),
            "issue.labels.update" | "pull.labels.add"
        )
    }

    fn labeled_create(&self) -> bool {
        self.labels.as_ref().is_some_and(|names| !names.is_empty())
    }

    fn label_steps(&self) -> Vec<LabelStep> {
        let step = |action, names| LabelStep {
            action,
            names,
            phase: LabelPhase::Queued,
            error: Value::Null,
        };
        self.labels
            .as_ref()
            .or(self.add.as_ref())
            .filter(|names| !names.is_empty())
            .map(|names| step(LabelAction::Add, names.clone()))
            .into_iter()
            .chain(
                self.remove
                    .iter()
                    .flatten()
                    .map(|name| step(LabelAction::Remove, vec![name.clone()])),
            )
            .collect()
    }
}

impl Record {
    fn pending_label_step(&self) -> Option<usize> {
        self.label_steps
            .iter()
            .position(|step| matches!(step.phase, LabelPhase::Queued | LabelPhase::Claimed))
    }

    /// Record how a label step ended. A step that did not apply ends the
    /// ones after it, and the last one ends the write.
    fn finish_label_step(&mut self, index: usize, phase: LabelPhase, error: Value) {
        self.label_steps[index].phase = phase;
        self.label_steps[index].error = error.clone();
        if phase != LabelPhase::Applied {
            for step in &mut self.label_steps[index + 1..] {
                step.phase = LabelPhase::Skipped;
            }
        }
        if self.pending_label_step().is_none() {
            self.finished = now();
            if self.request.explicit_labels() {
                self.phase = match phase {
                    LabelPhase::Applied => Phase::Applied,
                    LabelPhase::Rejected => Phase::Rejected,
                    _ => Phase::Unknown,
                };
                self.error = error;
            }
        } else if self.request.explicit_labels() {
            self.phase = Phase::Queued;
        }
    }
}

enum Outcome {
    Applied(Value),
    Rejected(SessionError),
    Unknown(String),
}

impl Outcome {
    fn not_sent() -> Self {
        let mut error = SessionError::unavailable("GitHub was not reachable; nothing was sent");
        error.reason = Some(super::write_reason::NOT_SENT);
        Self::Rejected(error)
    }
}

impl Service {
    /// Submit a write, or observe one submitted before under the same id.
    /// The answer is the operation's status; an id reused for another
    /// write is a conflict.
    pub async fn submit(
        &self,
        owner: &str,
        name: &str,
        client: &str,
        request: OperationRequest,
    ) -> Result<Value> {
        self.submit_cancellable(owner, name, client, request, None)
            .await
    }

    pub(super) async fn submit_cancellable(
        &self,
        owner: &str,
        name: &str,
        client: &str,
        request: OperationRequest,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<Value> {
        validate_id(&request.id)?;
        let id = request.id.clone();
        let claim = self.claim(&id);
        let _held = claim.lock().await;
        let loaded = self.load(&request.id).await?;
        // Use the record as loaded, not a claim this call may publish later.
        let earlier_phase = loaded.as_ref().map(|record| record.phase);
        let earlier = loaded.as_ref().and_then(|record| match record.phase {
            Phase::Queued if record.claimed.is_empty() => None,
            Phase::Applied if record.request.labeled_create() => Some(format!(
                "The earlier pull request creation applied. Check its label steps with get_operation using the original repository and operation_id={:?}; do not resend the creation.",
                request.id
            )),
            Phase::Applied => Some("The earlier write was applied; do not resend it. Read the original target to verify the change.".into()),
            Phase::Rejected if record.label_steps.iter().any(|step| step.phase == LabelPhase::Applied) => Some(format!(
                "The earlier write was partially applied before rejection. Check its label steps with get_operation using the original repository and operation_id={:?} before submitting a new operation.",
                request.id
            )),
            Phase::Rejected => Some("The earlier write was not applied. Resolve the rejection before submitting a new operation.".into()),
            Phase::Queued | Phase::Claimed | Phase::Unknown => Some(format!(
                "The earlier write's delivery is uncertain. Call get_operation with the original repository and operation_id={:?}; do not resend this write.",
                request.id
            )),
        });
        Box::pin(self.submit_record((owner, name), client, request, cancel, loaded))
            .await
            .map_err(|mut error| {
                // A later label step can be uncertain without undoing a known earlier outcome.
                if (error.reason.is_none()
                    || (error.reason == Some(super::write_reason::DELIVERY_UNCERTAIN)
                        && matches!(earlier_phase, Some(Phase::Applied | Phase::Rejected))))
                    && let Some(earlier) = earlier
                {
                    error.message = format!("{}\n{earlier}", error.message);
                    error.reason.get_or_insert(super::write_reason::REPLAY);
                }
                error
            })
    }

    async fn submit_record(
        &self,
        (owner, name): (&str, &str),
        client: &str,
        request: OperationRequest,
        cancel: Option<&std::sync::atomic::AtomicBool>,
        loaded: Option<Record>,
    ) -> Result<Value> {
        validate(&request)?;
        let repository = format!("{owner}/{name}");
        let fingerprint = fingerprint(&repository, &request)?;
        let record = if let Some(record) = loaded {
            if write_cancelled(cancel)
                && record.fingerprint == fingerprint
                && record.phase == Phase::Queued
                && record.claimed.is_empty()
            {
                return Ok(status(&self.reject_cancelled(record).await?));
            }
            let record = self.retained(record).await?;
            if record.fingerprint != fingerprint {
                return Err(SessionError::conflict(
                    "operation id belongs to a different write",
                ));
            }
            if record.request.kind == "pull.mark_ready" && record.phase != Phase::Queued {
                return self.inspect_ready(record, false).await;
            }
            record
        } else {
            let access = self.access(owner, name).await?;
            if let Some(expected) = &request.expected_login
                && !expected.eq_ignore_ascii_case(&access.login)
            {
                return Err(SessionError::conflict(format!(
                    "expected_login={expected:?} does not match the active GitHub account {:?}. No write was sent",
                    access.login
                )));
            }
            let record = Record {
                repository: access.repository(),
                request,
                fingerprint,
                login: access.login.clone(),
                review_user_id: 0,
                credential: access.credential.clone(),
                client: client.into(),
                turn_bound: cancel.is_some(),
                phase: Phase::Queued,
                created: now(),
                claimed: String::new(),
                finished: String::new(),
                receipt: Value::Null,
                error: Value::Null,
                current: Value::Null,
                reconciled: false,
                label_steps: Vec::new(),
            };
            if write_cancelled(cancel) {
                return Ok(status(&self.reject_cancelled(record).await?));
            }
            self.save(&record).await?;
            record
        };
        let id = record.request.id.clone();
        let record = match self.drive(record, cancel).await {
            // A failed preparation read can leave the operation queued.
            Err(ref error)
                if error.reason.is_none()
                    && write_cancelled(cancel)
                    && let Some(record) = self.load(&id).await?
                    && record.phase == Phase::Queued
                    && record.claimed.is_empty() =>
            {
                self.reject_cancelled(record).await?
            }
            Err(error) => return Err(error),
            Ok(record) => record,
        };
        Ok(status(&record))
    }

    /// Observe a write without dispatching queued work or follow-up label steps.
    pub async fn observe_operation(&self, owner: &str, name: &str, id: &str) -> Result<Value> {
        if !valid_id(id) {
            return Err(SessionError::invalid(
                "operation ids are 32 lowercase hex characters",
            ));
        }
        let access = self.access(owner, name).await?;
        let record = self
            .load(id)
            .await?
            .filter(|record| record.repository.eq_ignore_ascii_case(&access.repository()))
            .ok_or_else(|| {
                SessionError::new(ErrorCode::NotFound, "no such operation in this repository")
            })?;
        self.authorized(&record).await?;
        let mut result = status(&record);
        // Look for positive evidence only; never drive a write from a read.
        if record.request.kind == "pull.mark_ready" {
            if matches!(record.phase, Phase::Claimed | Phase::Unknown) {
                match self.ready_record_target(&record).await {
                    Ok(target) => {
                        result["ready_observation"] = json!(ready_state(&target));
                        if target["state"] == "OPEN" && target["isDraft"] == false {
                            result["observed_receipt"] =
                                ready_receipt(&record.request, "ready_on_github");
                        }
                    }
                    Err(error) => result["ready_observation_error"] = json!(error.message),
                }
            }
        } else if matches!(record.phase, Phase::Claimed | Phase::Unknown)
            && let Some(receipt) = self.reconcile(&record).await
        {
            result["observed_receipt"] = receipt;
        }
        Ok(result)
    }

    /// The status of an operation. An unknown outcome is looked for again.
    pub async fn ready_status(&self, id: &str) -> Result<Value> {
        self.read_operation(id, true).await
    }

    pub async fn operation(&self, id: &str) -> Result<Value> {
        self.read_operation(id, false).await
    }

    async fn read_operation(&self, id: &str, ready_only: bool) -> Result<Value> {
        if !valid_id(id) {
            return Err(SessionError::invalid(
                "operation ids are 32 lowercase hex characters",
            ));
        }
        let claim = self.claim(id);
        let _held = claim.lock().await;
        let record = self
            .load(id)
            .await?
            .ok_or_else(|| SessionError::new(ErrorCode::NotFound, "no such operation"))?;
        if record.request.kind == "pull.mark_ready" {
            self.authorized(&record).await.map_err(retryable)?;
            return self.inspect_ready(record, true).await;
        }
        if ready_only {
            return Err(SessionError::new(
                ErrorCode::NotFound,
                "no such ready operation",
            ));
        }
        let record = self.retained(record).await?;
        let record = self.drive(record, None).await?;
        Ok(status(&record))
    }

    /// A record a client asks about, if the configuration still lets it
    /// see the record: its repository listed, under the credential that
    /// submitted it. A receipt or a conflict's `current` holds the
    /// repository's text, and a removed repository is denied at once.
    async fn retained(&self, record: Record) -> Result<Record> {
        let error = match self.authorized(&record).await {
            Ok(()) => return Ok(record),
            Err(error) if error.code == ErrorCode::Forbidden => error,
            Err(error) => return Err(retryable(error)),
        };
        if !record.label_steps.is_empty() {
            return Err(SessionError::unavailable(format!(
                "{}; the operation's status is withheld and it may have applied changes",
                error.message
            )));
        }
        match record.phase {
            // nothing was sent: the refusal is true and stays so.
            Phase::Queued => {
                let error =
                    SessionError::new(error.code, format!("{}; nothing was sent", error.message));
                self.reject(record, &error).await?;
                Err(error)
            }
            Phase::Rejected => Err(error),
            // it may have been applied, so the denial must not read as a
            // refusal, which a client takes for "nothing was sent".
            Phase::Claimed | Phase::Unknown | Phase::Applied => {
                if record.phase == Phase::Claimed {
                    self.interrupted(record).await?;
                }
                Err(SessionError::unavailable(format!(
                    "{}; the write may have been applied, and its status is withheld",
                    error.message
                )))
            }
        }
    }

    /// A claim found by the lock's holder: its dispatcher is gone, and the
    /// write may have been sent.
    async fn interrupted(&self, mut record: Record) -> Result<Record> {
        record.phase = Phase::Unknown;
        record.error =
            json!({"code": "unknown", "message": "the server stopped while sending this write"});
        self.save(&record).await?;
        Ok(record)
    }

    async fn authorized(&self, record: &Record) -> Result<()> {
        let settings = self.settings()?;
        settings.check_allowed(&record.repository)?;
        let settings = self.credentialed(settings).await?;
        if super::credential(&settings) != record.credential {
            return Err(SessionError::new(
                ErrorCode::Forbidden,
                "the server's GitHub credential or API address changed after this write was submitted",
            ));
        }
        Ok(())
    }

    /// Moves every unfinished operation on once after a restart. Queued
    /// writes without a turn requirement can start; interrupted ones are
    /// looked for. Returns how many were unfinished.
    pub async fn recover(&self) -> usize {
        let Ok(entries) = std::fs::read_dir(self.operations()) else {
            return 0;
        };
        let ids: Vec<String> = entries
            .filter_map(|entry| {
                let name = entry.ok()?.file_name();
                name.to_str()?.strip_suffix(".json").map(str::to_owned)
            })
            .filter(|id| valid_id(id))
            .collect();
        let mut unfinished = 0;
        for id in ids {
            let claim = self.claim(&id);
            let _held = claim.lock().await;
            let Ok(Some(record)) = self.load(&id).await else {
                continue;
            };
            if matches!(record.phase, Phase::Applied | Phase::Rejected)
                && record.pending_label_step().is_none()
            {
                continue;
            }
            unfinished += 1;
            // a write queued long before this start is not sent on recovery.
            let stale = chrono::DateTime::parse_from_rfc3339(&record.created)
                .is_ok_and(|created| chrono::Utc::now() - created.to_utc() > STALE_QUEUE);
            if !record.request.uses_startup_admission() && record.phase == Phase::Queued && stale {
                let error = SessionError::unavailable(
                    "the server restarted long after this write was submitted; nothing was sent",
                );
                let _ = self.reject(record, &error).await;
                continue;
            }
            let _ = self.drive(record, None).await;
        }
        unfinished
    }

    fn claim<'a>(&'a self, id: &'a str) -> Claim<'a> {
        let mut claims = crate::lock(&self.claims);
        let lock = if let Some(lock) = claims.get(id) {
            lock.clone()
        } else {
            let lock = std::sync::Arc::new(tokio::sync::Mutex::new(()));
            claims.insert(id.into(), lock.clone());
            lock
        };
        Claim {
            service: self,
            id,
            lock: Some(lock),
        }
    }

    /// Moves a record as far as it can go now. The caller holds its lock.
    async fn drive(
        &self,
        record: Record,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<Record> {
        // A claim loaded from an earlier drive may already have been sent.
        // For this drive, cross that boundary only when dispatch starts.
        let mut possibly_sent = !record.claimed.is_empty() || record.phase != Phase::Queued;
        Box::pin(self.drive_record(record, cancel, &mut possibly_sent))
            .await
            .map_err(|mut error| {
                if possibly_sent && error.reason.is_none() {
                    error.reason = Some(super::write_reason::DELIVERY_UNCERTAIN);
                }
                error
            })
    }

    async fn drive_record(
        &self,
        mut record: Record,
        cancel: Option<&std::sync::atomic::AtomicBool>,
        possibly_sent: &mut bool,
    ) -> Result<Record> {
        // Freeze admission age at service startup, independent of which caller
        // gets the lock first or when a create's marker becomes visible.
        let stale = chrono::DateTime::parse_from_rfc3339(&record.created).is_ok_and(|created| {
            let created = created.to_utc();
            self.started - created > STALE_QUEUE
                || (record.request.kind == "pull.merge" && merge::late(created, self.started))
        });
        // only the turn that asked passes a cancel: a restart or a status
        // lookup must not start its write for it, prepared labels included.
        if record.turn_bound
            && cancel.is_none()
            && record.phase == Phase::Queued
            && record.claimed.is_empty()
        {
            return self.reject_turn_gone(record).await;
        }
        loop {
            if record.pending_label_step().is_some() {
                return self
                    .drive_labels(record, stale, cancel, possibly_sent)
                    .await;
            }
            match record.phase {
                Phase::Applied | Phase::Rejected => return Ok(record),
                Phase::Claimed => record = self.interrupted(record).await?,
                Phase::Unknown => {
                    if record.request.kind == "pull.mark_ready" {
                        return Ok(record);
                    }
                    if let Some(receipt) = self.reconcile(&record).await {
                        record.phase = Phase::Applied;
                        record.receipt = receipt;
                        record.reconciled = true;
                        record.error = Value::Null;
                        Self::prepare_created_labels(&mut record);
                        self.save(&record).await?;
                        self.invalidate_after_write(&record);
                        if record.pending_label_step().is_some() {
                            continue;
                        }
                    }
                    return Ok(record);
                }
                Phase::Queued => match self
                    .drive_queued(record, stale, cancel, possibly_sent)
                    .await?
                {
                    ControlFlow::Break(done) => return Ok(done),
                    ControlFlow::Continue(next) => record = next,
                },
            }
        }
    }

    async fn drive_queued(
        &self,
        mut record: Record,
        stale: bool,
        cancel: Option<&std::sync::atomic::AtomicBool>,
        possibly_sent: &mut bool,
    ) -> Result<ControlFlow<Record, Record>> {
        if write_cancelled(cancel) {
            return self.reject_cancelled(record).await.map(ControlFlow::Break);
        }
        let access = match self.admit_queued(&record, stale).await {
            Ok(access) => access,
            Err(Refusal::Final(error)) => {
                return self.reject(record, &error).await.map(ControlFlow::Break);
            }
            Err(Refusal::Retry(error)) => return Err(retryable(error)),
        };
        if record.request.explicit_labels() {
            record.receipt = json!({"number": record.request.number});
            record.label_steps = record.request.label_steps();
            self.save(&record).await?;
            return Ok(ControlFlow::Continue(record));
        }
        // Check runs can take several requests. Recheck the named merge
        // target after those reads so a retarget during them is not missed.
        if record.request.kind == "pull.merge"
            && let Err(error) = self.check_merge_checks(&access, &record).await
        {
            return self.reject(record, &error).await.map(ControlFlow::Break);
        }
        record = match self.check_queued_target(&access, record).await? {
            ControlFlow::Break(done) => return Ok(ControlFlow::Break(done)),
            ControlFlow::Continue(next) => next,
        };
        if write_cancelled(cancel) {
            return self.reject_cancelled(record).await.map(ControlFlow::Break);
        }
        record.phase = Phase::Claimed;
        record.claimed = now();
        // the durable claim is not the dispatch boundary: saving can take time.
        self.save(&record).await?;
        if write_cancelled(cancel) {
            return self.reject_cancelled(record).await.map(ControlFlow::Break);
        }
        *possibly_sent = true;
        self.send_claimed(&access, record, cancel).await
    }

    /// The account that may send a queued write, checked against the one
    /// that it was submitted with.
    async fn admit_queued(
        &self,
        record: &Record,
        stale: bool,
    ) -> std::result::Result<Access, Refusal> {
        let request = &record.request;
        if stale && request.uses_startup_admission() {
            let why = if request.kind == "pull.merge" {
                "the merge could not be sent when it was asked for; nothing was sent"
            } else {
                "the server restarted long after this write was submitted; nothing was sent"
            };
            return Err(Refusal::Final(SessionError::unavailable(why)));
        }
        let (owner, name) = record.repository.split_once('/').unwrap_or_default();
        let access = self.access(owner, name).await.map_err(Refusal::of)?;
        if access.credential != record.credential {
            return Err(Refusal::Final(SessionError::new(
                ErrorCode::Forbidden,
                "the server's GitHub credential or API address changed after this write was submitted; nothing was sent",
            )));
        }
        if !access.login.eq_ignore_ascii_case(&record.login) {
            return Err(Refusal::Final(SessionError::conflict(
                "the GitHub account changed; nothing was sent",
            )));
        }
        if request.explicit_labels() {
            self.label_target(&access, record, request.number.unwrap_or_default())
                .await
                .map_err(Refusal::of)?;
        } else if request.labeled_create() {
            self.label_permission(&access).await.map_err(Refusal::of)?;
        }
        Ok(access)
    }

    /// Sends a write whose claim is saved, and records what GitHub answered.
    async fn send_claimed(
        &self,
        access: &Access,
        mut record: Record,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> Result<ControlFlow<Record, Record>> {
        let mut not_sent = false;
        match self.dispatch(access, &record).await {
            Outcome::Applied(receipt) => {
                record.phase = Phase::Applied;
                record.receipt = receipt;
                Self::prepare_created_labels(&mut record);
            }
            Outcome::Rejected(error) => {
                not_sent = error.reason == Some(super::write_reason::NOT_SENT);
                record.phase = Phase::Rejected;
                record.error = failure(&error);
                record.finished = now();
            }
            Outcome::Unknown(message) => {
                record.phase = Phase::Unknown;
                record.error = json!({"code": "unknown", "message": message});
            }
        }
        self.save(&record)
            .await
            .map_err(|error| unsaved_outcome(&record, not_sent, error))?;
        if record.phase != Phase::Unknown {
            if record.phase == Phase::Applied {
                self.invalidate_after_write(&record);
                if record.request.kind == "pull.merge" {
                    if let Some(cancel) = cancel {
                        tokio::select! {
                            biased;
                            () = ev_provider::cancelled(cancel) => (),
                            () = self.verify_merged_base(access, &mut record) => (),
                        }
                    } else {
                        self.verify_merged_base(access, &mut record).await;
                    }
                }
                if record.pending_label_step().is_some() {
                    return Ok(ControlFlow::Continue(record));
                }
            }
            return Ok(ControlFlow::Break(record));
        }
        if record.request.kind == "pull.mark_ready" {
            return Ok(ControlFlow::Break(record));
        }
        // a lost reply is looked for once at once; GitHub may
        // not list it yet, and a later read looks again.
        Ok(ControlFlow::Continue(record))
    }

    async fn check_queued_target(
        &self,
        access: &Access,
        mut record: Record,
    ) -> Result<ControlFlow<Record, Record>> {
        if record.request.kind == "pull.mark_ready" {
            let target = match self.ready_target(access, &mut record.request).await {
                Ok(target) => target,
                Err(error) => return self.reject(record, &error).await.map(ControlFlow::Break),
            };
            if target["state"] != "OPEN" || target["viewerCanUpdate"] != true {
                let error = SessionError::new(
                    ErrorCode::Forbidden,
                    format!(
                        "Cannot mark this pull request ready (GitHub state: {})",
                        target["state"]
                    ),
                );
                return self.reject(record, &error).await.map(ControlFlow::Break);
            }
            if target["isDraft"] == false {
                record.receipt = ready_receipt(&record.request, "already_ready");
                record.phase = Phase::Applied;
                record.finished = now();
                self.save(&record).await?;
                self.fence_ready_pull_list(&record.repository);
                return Ok(ControlFlow::Break(record));
            }
        }
        if record.request.kind == "review_thread.set_resolution" {
            let request = &mut record.request;
            let target = match self.review_thread_target(access, request).await {
                Ok(target) => target,
                Err(error) => return self.reject(record, &error).await.map(ControlFlow::Break),
            };
            let desired = request.resolved.unwrap();
            if target["isResolved"] == desired {
                record.receipt = thread_receipt(request, desired);
                record.phase = Phase::Applied;
                record.finished = now();
                self.save(&record).await?;
                return Ok(ControlFlow::Break(record));
            }
            let permission = if desired {
                "viewerCanResolve"
            } else {
                "viewerCanUnresolve"
            };
            if target[permission] != true {
                return self
                    .reject(
                        record,
                        &SessionError::new(
                            ErrorCode::Forbidden,
                            "the GitHub viewer cannot change this thread's resolution",
                        ),
                    )
                    .await
                    .map(ControlFlow::Break);
            }
        }
        let checked = match self.conflict(access, &record.request).await {
            Ok(checked) => checked,
            // GitHub refused the read: nothing was sent, and the
            // client hears a refusal, so the record says so too.
            Err(error) if definitive_error(&error) => {
                return self.reject(record, &error).await.map(ControlFlow::Break);
            }
            // still queued: the answer must not read as a refusal.
            Err(error) => return Err(retryable(error)),
        };
        if let Some(current) = checked {
            record.current = current;
            let error = SessionError::conflict(
                "GitHub's copy changed since this edit began; nothing was sent",
            );
            return self.reject(record, &error).await.map(ControlFlow::Break);
        }
        if record.request.kind == "review.create"
            && let Err(error) = self.prepare_review(access, &mut record).await
        {
            return self.reject(record, &error).await.map(ControlFlow::Break);
        }
        if record.request.kind == "pull.merge"
            && let Err(error) = self.prepare_merge(access, &mut record).await
        {
            return self.reject(record, &error).await.map(ControlFlow::Break);
        }
        Ok(ControlFlow::Continue(record))
    }

    fn prepare_created_labels(record: &mut Record) {
        if record.request.labeled_create() {
            record.label_steps = record.request.label_steps();
        } else {
            record.finished = now();
        }
    }

    async fn label_permission(&self, access: &Access) -> Result<()> {
        let viewer = self.viewer(access).await?;
        if matches!(
            text(&viewer, "permission"),
            "triage" | "write" | "maintain" | "admin"
        ) {
            Ok(())
        } else {
            Err(SessionError::new(
                ErrorCode::Forbidden,
                "repository permission does not allow editing labels",
            ))
        }
    }

    async fn label_target(&self, access: &Access, record: &Record, number: u64) -> Result<()> {
        self.label_permission(access).await?;
        let issue = record.request.kind.starts_with("issue.");
        let path = if issue { "issues" } else { "pulls" };
        let answer = self
            .get(
                access,
                &format!("/{path}/{number}"),
                &[],
                "the label target",
            )
            .await?;
        if issue && !record.turn_bound && answer.body.get("pull_request").is_some() {
            return Err(SessionError::new(
                ErrorCode::NotFound,
                format!("#{number} is a pull request"),
            ));
        }
        if positive_number(&answer.body) != Some(number) {
            return Err(SessionError::unavailable(
                "GitHub returned an unreadable label target",
            ));
        }
        Ok(())
    }

    async fn drive_labels(
        &self,
        mut record: Record,
        stale: bool,
        cancel: Option<&std::sync::atomic::AtomicBool>,
        possibly_sent: &mut bool,
    ) -> Result<Record> {
        let number = positive_number(&record.receipt)
            .ok_or_else(|| SessionError::unavailable("the saved label target is unreadable"))?;
        while let Some(index) = record.pending_label_step() {
            let (phase, error) = if record.label_steps[index].phase == LabelPhase::Claimed {
                (
                    LabelPhase::Unknown,
                    json!({"code":"unknown","message":"the server stopped while sending this label change"}),
                )
            } else if stale {
                (
                    LabelPhase::Rejected,
                    failure(&SessionError::unavailable(
                        "the server restarted long after this label change was submitted; this step was not sent",
                    )),
                )
            } else {
                match self.label_access(&record, number).await {
                    Err(error) if definitive_error(&error) => {
                        (LabelPhase::Rejected, failure(&error))
                    }
                    Err(_) if record.request.labeled_create() => return Ok(record),
                    Err(error) => return Err(retryable(error)),
                    Ok(access) => {
                        let first = record.request.explicit_labels() && record.claimed.is_empty();
                        if first && write_cancelled(cancel) {
                            return self.reject_cancelled(record).await;
                        }
                        record.label_steps[index].phase = LabelPhase::Claimed;
                        if record.request.explicit_labels() {
                            record.phase = Phase::Claimed;
                            if first {
                                record.claimed = now();
                            }
                        }
                        self.save(&record).await?;
                        if first && write_cancelled(cancel) {
                            return self.reject_cancelled(record).await;
                        }
                        *possibly_sent = true;
                        self.dispatch_label(&access, number, &record.label_steps[index])
                            .await
                    }
                }
            };
            record.finish_label_step(index, phase, error);
            self.save(&record).await?;
            if record.turn_bound || record.request.kind != "issue.labels.update" {
                self.invalidate_pull_list(&record.repository);
            }
        }
        Ok(record)
    }

    async fn label_access(&self, record: &Record, number: u64) -> Result<Access> {
        let (owner, name) = record.repository.split_once('/').unwrap_or_default();
        let access = self.access(owner, name).await?;
        if access.credential != record.credential {
            return Err(SessionError::new(
                ErrorCode::Forbidden,
                "the server's GitHub credential or API address changed; this label step was not sent",
            ));
        }
        self.label_target(&access, record, number).await?;
        Ok(access)
    }

    async fn dispatch_label(
        &self,
        access: &Access,
        number: u64,
        step: &LabelStep,
    ) -> (LabelPhase, Value) {
        use std::fmt::Write as _;
        let mut path = format!("/issues/{number}/labels");
        let (method, body) = match step.action {
            LabelAction::Add => (Method::POST, Some(json!({"labels":step.names}))),
            LabelAction::Remove => {
                let name = &step.names[0];
                // The URL parser normalizes dot segments even when percent-encoded.
                if matches!(name.as_str(), "." | "..") {
                    return (
                        LabelPhase::Rejected,
                        failure(&SessionError::invalid(
                            "cannot safely address a dot-segment label for removal",
                        )),
                    );
                }
                path.push('/');
                for b in name.bytes() {
                    if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                        path.push(char::from(b));
                    } else {
                        let _ = write!(path, "%{b:02X}");
                    }
                }
                (Method::DELETE, None)
            }
        };
        match self
            .request(
                &access.settings,
                method.clone(),
                &access.repo_path(&path),
                &[],
                body.as_ref(),
            )
            .await
        {
            Ok(answer)
                if (method == Method::DELETE && answer.status.as_u16() == 204)
                    || (answer.status.as_u16() == 200
                        && label_membership_confirmed(step, &answer.body)) =>
            {
                (LabelPhase::Applied, Value::Null)
            }
            Ok(answer) if definitive(&answer, access, &path) => (
                LabelPhase::Rejected,
                failure(&refusal(&answer, "the label change")),
            ),
            Err(Transport::NotSent) => (
                LabelPhase::Rejected,
                failure(&SessionError::unavailable(
                    "GitHub was not reachable; this label step was not sent",
                )),
            ),
            _ => (
                LabelPhase::Unknown,
                json!({"code":"unknown","message":"GitHub did not confirm the label change"}),
            ),
        }
    }

    fn invalidate_after_write(&self, record: &Record) {
        if matches!(
            record.request.kind.as_str(),
            "pull.mark_ready" | "pull.merge"
        ) {
            self.fence_ready_pull_list(&record.repository);
        } else if matches!(
            record.request.kind.as_str(),
            "pull.create" | "pull.update" | "comment.create"
        ) {
            self.invalidate_pull_list(&record.repository);
        }
    }

    async fn reject_cancelled(&self, record: Record) -> Result<Record> {
        self.reject_unsent(
            record,
            &SessionError::conflict(
                "GitHub write cancelled before sending; nothing was sent. If the user still wants the write, submit it with a new operation_id",
            ),
        )
        .await
    }

    async fn reject_turn_gone(&self, record: Record) -> Result<Record> {
        self.reject_unsent(
            record,
            &SessionError::unavailable(
                "the server stopped before sending this GitHub write; nothing was sent. If the user still wants the write, submit it with a new operation_id",
            ),
        )
        .await
    }

    async fn reject_unsent(&self, mut record: Record, error: &SessionError) -> Result<Record> {
        // retire this ID, including any label steps prepared before dispatch.
        record.label_steps.clear();
        record.receipt = Value::Null;
        self.reject(record, error).await
    }

    async fn reject(&self, mut record: Record, error: &SessionError) -> Result<Record> {
        record.phase = Phase::Rejected;
        record.error = failure(error);
        record.finished = now();
        self.save(&record).await?;
        Ok(record)
    }

    /// The remote values that contradict an edit's expectation, if any.
    async fn conflict(&self, access: &Access, request: &OperationRequest) -> Result<Option<Value>> {
        let expect = request.expect.as_ref();
        if expect.is_none() && request.kind != "issue.update" {
            return Ok(None);
        }
        let path = match (request.kind.as_str(), request.number, request.comment_id) {
            ("issue.update", Some(number), _) => format!("/issues/{number}"),
            ("pull.update", Some(number), _) => format!("/pulls/{number}"),
            ("comment.update", _, Some(id)) => format!("/issues/comments/{id}"),
            _ => return Ok(None),
        };
        let answer = self.get(access, &path, &[], "the item").await?;
        if request.kind == "issue.update" && answer.body.get("pull_request").is_some() {
            return Err(SessionError::new(
                ErrorCode::NotFound,
                "the issue number belongs to a pull request",
            ));
        }
        let Some(expect) = expect else {
            return Ok(None);
        };
        let title = text(&answer.body, "title");
        let body = super::strip_marker(text(&answer.body, "body"));
        let differs = expect.title.as_deref().is_some_and(|t| t != title)
            || expect
                .body
                .as_deref()
                .is_some_and(|b| b.trim_end() != body.trim_end());
        Ok(differs.then(|| json!({"title": title, "body": body})))
    }

    async fn review_thread_target(
        &self,
        access: &Access,
        request: &mut OperationRequest,
    ) -> Result<Value> {
        if request.thread_id.is_none() {
            let comment = request.comment_id.unwrap_or_default();
            let row = self
                .get(
                    access,
                    &format!("/pulls/comments/{comment}"),
                    &[],
                    "the review comment",
                )
                .await?
                .body;
            let number = text(&row, "pull_request_url")
                .rsplit_once("/pulls/")
                .and_then(|(_, number)| number.parse::<u64>().ok())
                .filter(|&number| number > 0)
                .ok_or_else(|| {
                    SessionError::invalid("GitHub did not identify the comment's pull request")
                })?;
            request.thread_id = self.thread_id(access, number, comment).await;
            if request.thread_id.is_none() {
                return Err(SessionError::invalid(
                    "no resolvable review thread with that root comment",
                ));
            }
            request.number = Some(number);
        }
        self.review_thread(access, request).await
    }

    async fn review_thread(&self, access: &Access, request: &OperationRequest) -> Result<Value> {
        let query = "query($id:ID!){node(id:$id){__typename ... on PullRequestReviewThread{id pullRequest{number} repository{nameWithOwner} comments(first:1){nodes{fullDatabaseId}} isResolved viewerCanResolve viewerCanUnresolve}}}";
        let body = json!({"query":query,"variables":{"id":request.thread_id}});
        let answer = self
            .graphql_read(&access.settings, &body)
            .await
            .map_err(|_| {
                SessionError::unavailable(
                    "could not verify the GitHub review thread; nothing was sent",
                )
            })?;
        if !answer.status.is_success() || answer.body.get("errors").is_some() {
            return Err(SessionError::unavailable(
                "GitHub did not provide a verifiable review thread",
            ));
        }
        let node = &answer.body["data"]["node"];
        if node["__typename"] != "PullRequestReviewThread"
            || node["id"].as_str() != request.thread_id.as_deref()
            || node["pullRequest"]["number"].as_u64() != request.number
            || !node["repository"]["nameWithOwner"]
                .as_str()
                .is_some_and(|repo| repo.eq_ignore_ascii_case(&access.repository()))
            || super::capture::full_database_id(&node["comments"]["nodes"][0]["fullDatabaseId"])
                != request.comment_id
            || node["isResolved"].as_bool().is_none()
        {
            return Err(SessionError::invalid(
                "the GitHub review thread does not match the repository, pull request and root comment",
            ));
        }
        Ok(node.clone())
    }

    async fn ready_record_target(&self, record: &Record) -> Result<Value> {
        let (owner, name) = record.repository.split_once('/').unwrap_or_default();
        let access = self.access(owner, name).await.map_err(retryable)?;
        if access.credential != record.credential {
            return Err(SessionError::unavailable(
                "GitHub account changed; status withheld",
            ));
        }
        let observation = self
            .ready_observation(&access, record.request.number.unwrap_or_default())
            .await
            .map_err(|_| {
                SessionError::unavailable("Could not verify GitHub viewer; status withheld")
            })?;
        if observation["viewer"]["id"].as_str() != record.request.viewer_node_id.as_deref() {
            return Err(SessionError::unavailable(
                "GitHub account changed; status withheld",
            ));
        }
        let target = &observation["repository"]["pullRequest"];
        if target["id"].as_str() != record.request.pull_node_id.as_deref() {
            return Err(SessionError::unavailable(
                "GitHub pull request changed; status withheld",
            ));
        }
        Ok(target.clone())
    }

    async fn inspect_ready(&self, mut record: Record, reconcile: bool) -> Result<Value> {
        if record.phase == Phase::Claimed {
            record = self.interrupted(record).await?;
        }
        if record.request.pull_node_id.is_none() {
            return Ok(status(&record));
        }
        let target = self.ready_record_target(&record).await?;
        if record.phase == Phase::Queued || (!reconcile && record.phase == Phase::Unknown) {
            return Ok(status(&record));
        }
        if record.phase != Phase::Unknown {
            let mut result = status(&record);
            result["historical"] = json!(true);
            return Ok(result);
        }
        if target["state"] == "OPEN" && target["isDraft"] == false {
            record.phase = Phase::Applied;
            record.receipt = ready_receipt(&record.request, "ready_on_github");
            record.reconciled = true;
            record.finished = now();
            record.error = Value::Null;
            self.save(&record).await?;
            self.fence_ready_pull_list(&record.repository);
        }
        let mut result = status(&record);
        result["ready_observation"] = json!(ready_state(&target));
        Ok(result)
    }

    async fn ready_target(&self, access: &Access, request: &mut OperationRequest) -> Result<Value> {
        let data = self
            .ready_observation(access, request.number.unwrap_or_default())
            .await?;
        let pull = &data["repository"]["pullRequest"];
        if request.pull_node_id.is_none() {
            request.pull_node_id = pull["id"].as_str().map(str::to_owned);
            request.viewer_node_id = data["viewer"]["id"].as_str().map(str::to_owned);
        }
        if data["viewer"]["id"].as_str() != request.viewer_node_id.as_deref()
            || pull["id"].as_str() != request.pull_node_id.as_deref()
        {
            return Err(SessionError::unavailable(
                "GitHub viewer or pull request changed",
            ));
        }
        Ok(pull.clone())
    }

    /// Whether the server's account may mark a pull request ready, and the
    /// viewer and pull request a mark-ready write must pin. Kept apart from
    /// the detail so reading a draft never waits on this GraphQL read; the
    /// write checks both again before it dispatches.
    pub async fn pull_ready(&self, owner: &str, name: &str, number: u64) -> Result<Value> {
        let access = self.access(owner, name).await?;
        let observation = self.ready_observation(&access, number).await?;
        let pull = &observation["repository"]["pullRequest"];
        let eligible =
            pull["state"] == "OPEN" && pull["isDraft"] == true && pull["viewerCanUpdate"] == true;
        let ready = eligible.then(
            || json!({"pull_node_id": pull["id"], "viewer_node_id": observation["viewer"]["id"]}),
        );
        Ok(json!({"number": number, "ready": ready}))
    }

    pub(super) async fn ready_observation(&self, access: &Access, number: u64) -> Result<Value> {
        let (owner, name) = (&access.owner, &access.name);
        let body = json!({"query":"query($owner:String!,$name:String!,$number:Int!){viewer{id} repository(owner:$owner,name:$name){pullRequest(number:$number){id state isDraft viewerCanUpdate}}}","variables":{"owner":owner,"name":name,"number":number}});
        let answer = self
            .graphql_read(&access.settings, &body)
            .await
            .map_err(|_| SessionError::unavailable("GitHub readiness check failed"))?;
        let data = &answer.body["data"];
        let pull = &data["repository"]["pullRequest"];
        if !answer.status.is_success()
            || answer.body.get("errors").is_some()
            || !data["viewer"]["id"]
                .as_str()
                .is_some_and(super::capture::valid_thread_id)
            || !pull["id"]
                .as_str()
                .is_some_and(super::capture::valid_thread_id)
            || pull["isDraft"].as_bool().is_none()
            || !matches!(pull["state"].as_str(), Some("OPEN" | "CLOSED" | "MERGED"))
        {
            return Err(SessionError::unavailable(
                "Could not verify GitHub viewer and pull request",
            ));
        }
        Ok(data.clone())
    }

    async fn dispatch_thread(&self, access: &Access, request: &OperationRequest) -> Outcome {
        let desired = request.resolved.unwrap();
        let (field, input) = if desired {
            ("resolveReviewThread", "ResolveReviewThreadInput")
        } else {
            ("unresolveReviewThread", "UnresolveReviewThreadInput")
        };
        let query = format!(
            "mutation($input:{input}!){{{field}(input:$input){{thread{{id isResolved}}}}}}"
        );
        let body = json!({"query":query,"variables":{"input":{"threadId":request.thread_id}}});
        match self.graphql_mutation(&access.settings, &body).await {
            Err(Transport::NotSent) => Outcome::not_sent(),
            Ok(answer) if super::capture::undefined_field(&answer.body, "Mutation", field) => {
                Outcome::Rejected(SessionError::unavailable(
                    "GitHub does not support this review-thread mutation",
                ))
            }
            Ok(answer) if answer.status.is_success() && answer.body.get("errors").is_none() => {
                let thread = &answer.body["data"][field]["thread"];
                if thread["id"].as_str() == request.thread_id.as_deref()
                    && thread["isResolved"] == desired
                {
                    return Outcome::Applied(thread_receipt(request, desired));
                }
                Outcome::Unknown("GitHub returned an unusable review-thread mutation result".into())
            }
            _ => Outcome::Unknown("GitHub did not confirm the review-thread mutation".into()),
        }
    }

    async fn prepare_review(&self, access: &Access, record: &mut Record) -> Result<()> {
        if let Some(login) = &record.request.review_login
            && !login.eq_ignore_ascii_case(&access.login)
        {
            return Err(SessionError::invalid(format!(
                "review_login is {login}, but this server's GitHub account is {}; nothing was sent",
                access.login
            )));
        }
        record.review_user_id = self
            .request(&access.settings, Method::GET, "/user", &[], None)
            .await
            .ok()
            .filter(|answer| answer.status.is_success())
            .filter(|answer| text(&answer.body, "login").eq_ignore_ascii_case(&access.login))
            .and_then(|answer| answer.body["id"].as_u64())
            .filter(|id| *id > 0)
            .ok_or_else(|| {
                SessionError::unavailable("could not verify the GitHub account; nothing was sent")
            })?;
        self.check_review(access, &record.request, &mut record.current)
            .await
    }

    async fn dispatch_ready(&self, access: &Access, request: &OperationRequest) -> Outcome {
        let body = json!({"query":"mutation($input:MarkPullRequestReadyForReviewInput!){markPullRequestReadyForReview(input:$input){pullRequest{id isDraft state}}}","variables":{"input":{"pullRequestId":request.pull_node_id,"clientMutationId":request.id}}});
        match self.graphql_mutation(&access.settings, &body).await {
            Ok(answer) if answer.status.is_success() && answer.body.get("errors").is_none() => {
                let pull = &answer.body["data"]["markPullRequestReadyForReview"]["pullRequest"];
                if pull["id"].as_str() == request.pull_node_id.as_deref()
                    && pull["isDraft"] == false
                    && pull["state"] == "OPEN"
                {
                    Outcome::Applied(ready_receipt(request, "marked_ready"))
                } else {
                    Outcome::Unknown("GitHub returned an unusable ready receipt".into())
                }
            }
            Err(Transport::NotSent) => Outcome::not_sent(),
            _ => Outcome::Unknown("GitHub did not confirm the ready mutation".into()),
        }
    }

    // Once claimed, an operation never resends an uncertain mutation.
    async fn dispatch(&self, access: &Access, record: &Record) -> Outcome {
        let request = &record.request;
        if request.kind == "pull.mark_ready" {
            return self.dispatch_ready(access, request).await;
        }
        if request.kind == "review_thread.set_resolution" {
            return self.dispatch_thread(access, request).await;
        }
        if request.kind == "pull.merge" {
            return self.dispatch_merge(access, record).await;
        }
        let (method, path, body) = upstream(request);
        let answer = self
            .request(
                &access.settings,
                method,
                &access.repo_path(&path),
                &[],
                Some(&body),
            )
            .await;
        match answer {
            Err(Transport::NotSent) => Outcome::not_sent(),
            Err(Transport::Lost(message)) => Outcome::Unknown(format!(
                "the reply from GitHub was lost ({message}); the write may have been applied"
            )),
            Ok(answer) if request.kind == "review.create" => match answer.status.as_u16() {
                200 if review_matches(access, record, &answer.body).is_some() => {
                    Outcome::Applied(review_receipt(record, &answer.body))
                }
                403 | 422 if answer.body["message"].is_string() => {
                    Outcome::Rejected(refusal(&answer, "the review"))
                }
                _ => Outcome::Unknown("GitHub did not return a verified review receipt".into()),
            },
            Ok(answer) if answer.status.is_success() => {
                if request.labeled_create() && positive_number(&answer.body).is_none() {
                    Outcome::Unknown("GitHub did not return a usable number".into())
                } else {
                    let mut result = receipt(&answer.body);
                    if record.turn_bound && request.kind.starts_with("pull.") {
                        result["head"] = answer.body["head"]["ref"].clone();
                        result["head_sha"] = answer.body["head"]["sha"].clone();
                        result["base"] = answer.body["base"]["ref"].clone();
                        result["base_sha"] = answer.body["base"]["sha"].clone();
                        result["draft"] = answer.body["draft"].clone();
                    }
                    Outcome::Applied(result)
                }
            }
            Ok(answer) if definitive(&answer, access, &path) => {
                let mut error = refusal(&answer, "the write");
                if request.kind == "pull.create"
                    && error.message.contains("A pull request already exists")
                {
                    self.name_duplicate_pull(access, request, &mut error).await;
                }
                Outcome::Rejected(error)
            }
            Ok(answer) => Outcome::Unknown(format!(
                "GitHub answered {}; the write may have been applied",
                answer.status.as_u16()
            )),
        }
    }

    async fn name_duplicate_pull(
        &self,
        access: &Access,
        request: &OperationRequest,
        error: &mut SessionError,
    ) {
        let head = request.head.as_deref().unwrap_or_default();
        let head = if head.contains(':') {
            head.to_owned()
        } else {
            format!("{}:{head}", access.owner)
        };
        let query = [
            ("head", head),
            ("base", request.base.clone().unwrap_or_default()),
            ("state", "open".into()),
        ];
        if let Ok(answer) = self
            .get(access, "/pulls", &query, "the existing pull request")
            .await
            && let Some(rows) = answer.body.as_array()
            && let [pull] = rows.as_slice()
            && let Some(number) = positive_number(pull)
        {
            use std::fmt::Write as _;
            let _ = write!(
                error.message,
                "; existing PR #{number} {}",
                text(pull, "html_url")
            );
        }
    }

    /// The object an unknown write created, found by its marker and author.
    async fn reconcile(&self, record: &Record) -> Option<Value> {
        let request = &record.request;
        let (owner, name) = record.repository.split_once('/')?;
        let access = self.access(owner, name).await.ok()?;
        // another address may hold another copy, with its own markers.
        if access.credential != record.credential {
            return None;
        }
        if request.kind == "review_thread.set_resolution" {
            let desired = request.resolved?;
            let target = self.review_thread(&access, request).await.ok()?;
            return (target["isResolved"] == desired).then(|| thread_receipt(request, desired));
        }
        if request.kind == "pull.merge" {
            return self.find_merge(&access, record).await;
        }
        if request.kind == "review.create" {
            let path = format!("/pulls/{}/reviews", request.number?);
            let mut found = None;
            let mut last = None;
            for page in 1..=RECONCILE_PAGES {
                let query = [("per_page", "100".into()), ("page", page.to_string())];
                let answer = self.get(&access, &path, &query, "reviews").await.ok()?;
                for row in answer.body.as_array()? {
                    if let Some(id) = review_matches(&access, record, row) {
                        match found {
                            Some((prior, _)) if prior != id => return None,
                            Some(_) => (),
                            None => found = Some((id, row.clone())),
                        }
                    }
                }
                if !more_reviews(&answer.headers, page, &mut last).ok()? {
                    return found.map(|(_, row)| review_receipt(record, &row));
                }
            }
            return None;
        }
        let since = chrono::DateTime::parse_from_rfc3339(&record.claimed)
            .ok()
            .map(|at| (at - chrono::Duration::minutes(5)).to_rfc3339())
            .unwrap_or_default();
        let mut query = vec![("since", since)];
        let path = match request.kind.as_str() {
            "comment.create" => format!("/issues/{}/comments", request.number?),
            "review_comment.create" | "review_comment.reply" => {
                format!("/pulls/{}/comments", request.number?)
            }
            "issue.create" => {
                query.extend([("state", "all".into()), ("creator", record.login.clone())]);
                "/issues".into()
            }
            "pull.create" => {
                let head = request.head.as_deref()?;
                let head = if head.contains(':') {
                    head.to_owned()
                } else {
                    format!("{owner}:{head}")
                };
                query = vec![("state", "all".into()), ("head", head)];
                "/pulls".into()
            }
            // an edit leaves no evidence of its own: the same values could
            // have come from anyone.
            _ => return None,
        };
        let wanted = marker(&request.id);
        let (rows, _) = self
            .all_pages(
                &access,
                &path,
                &query,
                "the write's evidence",
                RECONCILE_PAGES,
            )
            .await
            .ok()?;
        rows.iter()
            .find(|row| {
                (!request.labeled_create() || positive_number(row).is_some())
                    && text(row, "body").contains(&wanted)
                    && text(&row["user"], "login").eq_ignore_ascii_case(&record.login)
            })
            .map(receipt)
    }

    fn operations(&self) -> PathBuf {
        self.state.join("operations")
    }

    async fn load(&self, id: &str) -> Result<Option<Record>> {
        let path = self.operations().join(format!("{id}.json"));
        tokio::task::spawn_blocking(move || match ev_store::fs::read(&path, MAX_RECORD) {
            Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
            Err(ev_store::Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
                Ok(None)
            }
            Err(error) => Err(SessionError::unavailable(format!(
                "the GitHub operation record is unreadable: {error}"
            ))),
        })
        .await
        .map_err(|_| SessionError::unavailable("the GitHub operation record could not be read"))?
    }

    async fn save(&self, record: &Record) -> Result<()> {
        #[cfg(test)]
        tests::before_save(record.phase)?;
        let directory = self.operations();
        let path = directory.join(format!("{}.json", record.request.id));
        let bytes = serde_json::to_vec(record)?;
        if bytes.len() as u64 > MAX_RECORD {
            return Err(SessionError::unavailable(
                "the GitHub operation record exceeds its readable size",
            ));
        }
        tokio::task::spawn_blocking(move || {
            ev_store::fs::private_dir(&directory)?;
            ev_store::fs::replace(&path, &bytes)
        })
        .await
        .map_err(|_| SessionError::unavailable("the GitHub operation record was not saved"))?
        .map_err(|error| {
            SessionError::unavailable(format!(
                "the GitHub operation record was not saved: {error}"
            ))
        })
    }
}

struct Claim<'a> {
    service: &'a Service,
    id: &'a str,
    lock: Option<std::sync::Arc<tokio::sync::Mutex<()>>>,
}

impl Claim<'_> {
    async fn lock(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.lock.as_ref().expect("live claim").lock().await
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        // Drop our reference under the same lock used to admit new holders.
        // A waiter owns a reference too, even if it has not acquired the mutex.
        let mut claims = crate::lock(&self.service.claims);
        drop(self.lock.take());
        if std::sync::Arc::strong_count(&claims[self.id]) == 1 {
            claims.remove(self.id);
        }
    }
}

fn write_cancelled(cancel: Option<&std::sync::atomic::AtomicBool>) -> bool {
    cancel.is_some_and(|flag| flag.load(std::sync::atomic::Ordering::Acquire))
}

/// A refusal that will not change on a retry: the write is rejected.
pub(super) fn definitive_error(error: &SessionError) -> bool {
    matches!(
        error.code,
        ErrorCode::Forbidden | ErrorCode::NotFound | ErrorCode::Invalid
    )
}

/// The error for an outcome that could not be saved, which says what GitHub
/// did with the write.
fn unsaved_outcome(record: &Record, not_sent: bool, mut error: SessionError) -> SessionError {
    if record.phase == Phase::Applied {
        error.reason = Some(super::write_reason::APPLIED);
        if record.pending_label_step().is_some() {
            let target = positive_number(&record.receipt)
                .map_or_else(String::new, |number| format!(" #{number}"));
            error.message = format!(
                "{}. GitHub created the pull request{target}; the label steps were not sent.",
                error.message
            );
            error.reason = Some(super::write_reason::CREATE_APPLIED_LABELS_UNSENT);
        }
    } else if record.phase == Phase::Rejected {
        let message = super::text(&record.error, "message");
        if not_sent {
            error.message = format!("{}. {message}", error.message);
            error.reason = Some(super::write_reason::NOT_SENT);
        } else {
            error.message = format!("{}. GitHub refused the write: {message}", error.message);
            error.reason = Some(super::write_reason::REFUSED);
        }
    }
    error
}

/// Why a queued write cannot be sent now.
enum Refusal {
    /// The write is rejected.
    Final(SessionError),
    /// The write stays queued for a later attempt.
    Retry(SessionError),
}
impl Refusal {
    fn of(error: SessionError) -> Self {
        if definitive_error(&error) {
            Self::Final(error)
        } else {
            Self::Retry(error)
        }
    }
}

/// An error for a write that stays queued: never a refusal, which a client
/// would take for "nothing was recorded".
fn retryable(error: SessionError) -> SessionError {
    if error.code == ErrorCode::Unavailable {
        error
    } else {
        SessionError::unavailable(error.message)
    }
}

/// What a client sees of an operation.
fn label_membership_confirmed(step: &LabelStep, body: &Value) -> bool {
    let Some(rows) = body.as_array() else {
        return false;
    };
    let names: Option<std::collections::HashSet<_>> = rows
        .iter()
        .map(|row| row["name"].as_str().map(str::to_lowercase))
        .collect();
    names.is_some_and(|names| {
        step.names.iter().all(|name| {
            let present = names.contains(&name.to_lowercase());
            match step.action {
                LabelAction::Add => present,
                LabelAction::Remove => !present,
            }
        })
    })
}

pub(super) fn positive_number(body: &Value) -> Option<u64> {
    body["number"].as_u64().filter(|number| *number > 0)
}

fn status(record: &Record) -> Value {
    let mut receipt = record.receipt.clone();
    if !record.label_steps.is_empty() {
        receipt["label_steps"] = json!(record.label_steps);
    }
    json!({
        "id": record.request.id,
        "kind": record.request.kind,
        "repository": record.repository,
        "phase": record.phase,
        "submitted_by": record.login,
        "created": record.created,
        "claimed": record.claimed,
        "finished": record.finished,
        "receipt": receipt,
        "error": record.error,
        "current": record.current,
        "reconciled": record.reconciled,
    })
}

fn failure(error: &SessionError) -> Value {
    json!({"code": error.code.as_str(), "message": error.message})
}

/// Only recognize a repository move when GitHub names the same operation
/// under a numeric repository ID. Other redirects can follow a successful write.
fn definitive(answer: &Answer, access: &Access, path: &str) -> bool {
    if answer.status.is_client_error() {
        return true;
    }
    if !matches!(answer.status.as_u16(), 301 | 307 | 308)
        || text(&answer.body, "message") != "Moved Permanently"
    {
        return false;
    }
    let target = text(&answer.body, "url");
    let mut locations = answer.headers.get_all("location").iter();
    if locations.next().and_then(|value| value.to_str().ok()) != Some(target)
        || locations.next().is_some()
    {
        return false;
    }
    target
        .strip_prefix(access.settings.api_url.trim_end_matches('/'))
        .and_then(|rest| rest.strip_prefix("/repositories/"))
        .and_then(|rest| rest.strip_suffix(path))
        .is_some_and(|id| !id.starts_with(['0', '+']) && id.parse::<u64>().is_ok())
}

/// What GitHub accepted, kept even if the item is edited again later.
fn review_state(event: Option<&str>) -> Option<&'static str> {
    match event? {
        "COMMENT" => Some("COMMENTED"),
        "APPROVE" => Some("APPROVED"),
        "REQUEST_CHANGES" => Some("CHANGES_REQUESTED"),
        _ => None,
    }
}

/// A partial list cannot establish either a write receipt or a watch baseline.
pub(super) fn more_reviews(
    headers: &reqwest::header::HeaderMap,
    page: u32,
    last: &mut Option<u32>,
) -> std::result::Result<bool, ()> {
    let (next, reported) = review_pages(headers)?;
    if let (Some(prior), Some(end)) = (*last, reported)
        && prior != end
    {
        return Err(());
    }
    *last = reported.or(*last);
    if last.is_some_and(|end| end < page || (end > page) != next.is_some())
        || next.is_some_and(|n| n != page + 1)
    {
        return Err(());
    }
    Ok(next.is_some())
}

fn review_pages(
    headers: &reqwest::header::HeaderMap,
) -> std::result::Result<(Option<u32>, Option<u32>), ()> {
    let mut next = None;
    let mut last = None;
    for header in headers.get_all("link") {
        for part in header.to_str().map_err(|_| ())?.split(',') {
            let (target, relation) = part
                .trim()
                .strip_prefix('<')
                .ok_or(())?
                .split_once('>')
                .ok_or(())?;
            let url = reqwest::Url::parse(target).map_err(|_| ())?;
            let destination = match relation.trim() {
                "; rel=\"next\"" => &mut next,
                "; rel=\"last\"" => &mut last,
                "; rel=\"prev\"" | "; rel=\"first\"" => continue,
                _ => return Err(()),
            };
            let mut pages = url.query_pairs().filter(|(key, _)| key == "page");
            let page = pages.next().ok_or(())?.1.parse::<u32>().map_err(|_| ())?;
            if page == 0 || pages.next().is_some() || destination.replace(page).is_some() {
                return Err(());
            }
        }
    }
    Ok((next, last))
}

fn review_receipt(record: &Record, row: &Value) -> Value {
    let mut receipt = super::review(row);
    receipt["number"] = json!(record.request.number);
    receipt["repository"] = json!(record.repository);
    receipt["user_id"] = row["user"]["id"].clone();
    receipt
}

fn review_matches(access: &Access, record: &Record, row: &Value) -> Option<u64> {
    let id = row["id"].as_u64().filter(|id| *id > 0)?;
    let target = reqwest::Url::parse(text(row, "pull_request_url")).ok()?;
    let expected = reqwest::Url::parse(&format!(
        "{}{}",
        access.settings.api_url.trim_end_matches('/'),
        access.repo_path(&format!("/pulls/{}", record.request.number?))
    ))
    .ok()?;
    (target.origin() == expected.origin()
        && target.path().eq_ignore_ascii_case(expected.path())
        && target.query().is_none()
        && target.fragment().is_none()
        && record.review_user_id > 0
        && row["user"]["id"].as_u64() == Some(record.review_user_id)
        && row["commit_id"].as_str() == record.request.commit_id.as_deref()
        && row["state"].as_str() == review_state(record.request.event.as_deref())
        && super::review_wrapper(text(row, "body")).is_some_and(|(id, _)| id == record.request.id))
    .then_some(id)
}

fn receipt(body: &Value) -> Value {
    json!({
        "id": body["id"],
        "number": body["number"],
        "html_url": body["html_url"],
        "title": body["title"],
        "body": super::strip_marker(text(body, "body")),
        "state": body["state"],
        "updated_at": body["updated_at"],
    })
}

fn upstream(request: &OperationRequest) -> (Method, String, Value) {
    let marked = |body: &Option<String>| {
        let body = body.as_deref().unwrap_or_default().trim_end();
        let separator = if body.is_empty() { "" } else { "\n\n" };
        format!("{body}{separator}{}", marker(&request.id))
    };
    let mut fields = serde_json::Map::new();
    let mut put = |key: &str, value: Option<Value>| {
        if let Some(value) = value {
            fields.insert(key.into(), value);
        }
    };
    let number = request.number.unwrap_or_default();
    let comment = request.comment_id.unwrap_or_default();
    let (method, path) = match request.kind.as_str() {
        "review.create" => {
            put(
                "body",
                Some(json!(format!(
                    "{}\n\n{}",
                    marker(&request.id),
                    request.body.as_deref().unwrap_or_default()
                ))),
            );
            put("commit_id", request.commit_id.clone().map(Value::from));
            put("event", request.event.clone().map(Value::from));
            put(
                "comments",
                request.comments.as_ref().map(|comments| {
                    comments
                        .iter()
                        .map(super::ReviewComment::upstream)
                        .collect()
                }),
            );
            (Method::POST, format!("/pulls/{number}/reviews"))
        }
        "comment.create" => {
            put("body", Some(json!(marked(&request.body))));
            (Method::POST, format!("/issues/{number}/comments"))
        }
        "comment.update" => {
            put("body", request.body.clone().map(Value::from));
            (Method::PATCH, format!("/issues/comments/{comment}"))
        }
        "review_comment.create" => {
            put("body", Some(json!(marked(&request.body))));
            put("path", request.path.as_deref().map(Value::from));
            put("side", request.side.as_deref().map(Value::from));
            put("line", request.line.map(Value::from));
            put("commit_id", request.commit_id.as_deref().map(Value::from));
            (Method::POST, format!("/pulls/{number}/comments"))
        }
        "review_comment.reply" => {
            put("body", Some(json!(marked(&request.body))));
            (
                Method::POST,
                format!("/pulls/{number}/comments/{comment}/replies"),
            )
        }
        "issue.create" | "pull.create" => {
            put("title", request.title.clone().map(Value::from));
            put("body", Some(json!(marked(&request.body))));
            put("head", request.head.clone().map(Value::from));
            put("base", request.base.clone().map(Value::from));
            put("draft", request.draft.map(Value::from));
            let path = if request.kind == "issue.create" {
                "/issues"
            } else {
                "/pulls"
            };
            (Method::POST, path.into())
        }
        _ => {
            put("title", request.title.clone().map(Value::from));
            put("body", request.body.clone().map(Value::from));
            put("state", request.state.clone().map(Value::from));
            let path = if request.kind == "issue.update" {
                "issues"
            } else {
                "pulls"
            };
            (Method::PATCH, format!("/{path}/{number}"))
        }
    };
    (method, path, Value::Object(fields))
}

fn validate_id(id: &str) -> Result<()> {
    if !valid_id(id) {
        return Err(SessionError::invalid(
            "operation ids are 32 lowercase hex characters",
        ));
    }
    Ok(())
}

pub(super) fn validate(request: &OperationRequest) -> Result<()> {
    validate_id(&request.id)?;
    validate_fields(request)?;
    let r = request;
    let mut names = std::collections::HashSet::new();
    for name in r.labels.iter().chain(&r.add).chain(&r.remove).flatten() {
        if name.trim().is_empty()
            || name.len() > 256
            || name.chars().any(char::is_control)
            || !names.insert(name.to_lowercase())
            || names.len() > 20
        {
            return Err(SessionError::invalid(
                "use at most 20 distinct nonblank label names (up to 256 bytes each, no control characters)",
            ));
        }
    }
    if r.explicit_labels() && names.is_empty() {
        return Err(SessionError::invalid(
            "a label operation needs at least one name",
        ));
    }
    let updates = r.kind == "issue.update" || r.kind == "pull.update";
    if updates && r.title.is_none() && r.body.is_none() && r.state.is_none() {
        return Err(SessionError::invalid(
            "an update changes the title, body or state",
        ));
    }
    if r.state
        .as_deref()
        .is_some_and(|s| s != "open" && s != "closed")
    {
        return Err(SessionError::invalid("state is open or closed"));
    }
    if r.title
        .as_deref()
        .is_some_and(|t| t.trim().is_empty() || t.chars().count() > MAX_TITLE)
    {
        return Err(SessionError::invalid(format!(
            "a title has 1 to {MAX_TITLE} characters"
        )));
    }
    if r.body
        .as_deref()
        .is_some_and(|b| b.chars().count() > MAX_BODY)
    {
        return Err(SessionError::invalid(format!(
            "a body has at most {MAX_BODY} characters"
        )));
    }
    let branch_ok = |branch: &Option<String>| {
        branch.as_deref().is_none_or(|b| {
            b.len() <= 255 && !b.chars().any(|c| c.is_control() || c.is_whitespace())
        })
    };
    if !branch_ok(&r.head) || !branch_ok(&r.base) {
        return Err(SessionError::invalid("head and base are branch names"));
    }
    Ok(())
}

fn ready_state(target: &Value) -> &'static str {
    match target["state"].as_str() {
        Some("CLOSED") => "closed",
        Some("MERGED") => "merged",
        _ if target["isDraft"] == true => "still_draft",
        _ => "ready",
    }
}

fn ready_receipt(request: &OperationRequest, outcome: &str) -> Value {
    json!({"number":request.number,"pull_node_id":request.pull_node_id,"viewer_node_id":request.viewer_node_id,"ready_outcome":outcome})
}

fn thread_receipt(request: &OperationRequest, resolved: bool) -> Value {
    json!({"number": request.number, "comment_id": request.comment_id, "thread_id": request.thread_id, "resolved": resolved})
}

type FieldNames = &'static [&'static str];

pub(super) fn write_fields(kind: &str) -> Result<(FieldNames, FieldNames)> {
    // the fields each kind takes, and those it needs.
    let fields: (FieldNames, FieldNames) = match kind {
        "issue.create" => (&["title", "body", "labels"], &["title"]),
        "pull.create" => (
            &["title", "body", "head", "base", "draft", "labels"],
            &["title", "head", "base"],
        ),
        "issue.labels.update" => (&["number", "add", "remove"], &["number"]),
        "pull.labels.add" => (&["number", "add"], &["number", "add"]),
        "issue.update" | "pull.update" => {
            (&["number", "title", "body", "state", "expect"], &["number"])
        }
        "comment.create" => (&["number", "body", "expected_login"], &["number", "body"]),
        "comment.update" => (&["comment_id", "body", "expect"], &["comment_id", "body"]),
        "review.create" => (
            &[
                "number",
                "commit_id",
                "base_sha",
                "event",
                "body",
                "review_login",
                "expected_login",
                "comments",
            ],
            &["number", "commit_id", "event"],
        ),
        "review_comment.create" => {
            let anchor = &["number", "body", "path", "side", "line", "commit_id"];
            (anchor, anchor)
        }
        "review_comment.reply" => (
            &["number", "comment_id", "body"],
            &["number", "comment_id", "body"],
        ),
        "pull.merge" => (
            &[
                "number",
                "commit_id",
                "base",
                "merge_method",
                "checks",
                "expected_login",
            ],
            &["number", "commit_id", "base", "merge_method"],
        ),
        "pull.mark_ready" => {
            let fields = &["number", "pull_node_id", "viewer_node_id"];
            (fields, &["number"])
        }
        "review_thread.set_resolution" => (
            &["number", "comment_id", "thread_id", "resolved"],
            &["comment_id", "resolved"],
        ),
        _ => return Err(SessionError::invalid("unknown write kind")),
    };
    Ok(fields)
}

fn check_review_summary(r: &OperationRequest) -> Result<()> {
    if r.kind == "review.create"
        && r.event.as_deref() != Some("APPROVE")
        && r.body.as_deref().is_none_or(|body| body.trim().is_empty())
    {
        return Err(SessionError::invalid("a review summary is required"));
    }
    Ok(())
}

#[allow(clippy::too_many_lines)] // one line per field, in one table
fn validate_fields(r: &OperationRequest) -> Result<()> {
    let (takes, needs) = write_fields(&r.kind)?;
    if r.expected_login
        .as_ref()
        .is_some_and(|login| login.trim().is_empty())
    {
        return Err(SessionError::invalid("expected_login must be nonempty"));
    }
    if r.checks
        .as_deref()
        .is_some_and(|mode| !matches!(mode, "passed" | "any"))
    {
        return Err(SessionError::invalid("checks must be passed or any"));
    }
    check_review_summary(r)?;
    let full_sha = |sha: &Option<String>| {
        sha.as_deref()
            .is_some_and(|sha| sha.len() == 40 && sha.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    if (r.comments.is_some() || r.base_sha.is_some()) && !full_sha(&r.base_sha) {
        return Err(SessionError::invalid(
            "inline comments need base_sha, the full base SHA list_pull_files gave with the diff",
        ));
    }
    let filled = |text: &Option<String>| text.as_deref().is_some_and(|t| !t.trim().is_empty());
    let fields = [
        (
            "number",
            r.number.is_some(),
            r.number.is_some_and(|n| n > 0),
        ),
        (
            "comment_id",
            r.comment_id.is_some(),
            r.comment_id.is_some_and(|n| {
                n > 0 && (r.kind != "review_thread.set_resolution" || i64::try_from(n).is_ok())
            }),
        ),
        (
            "thread_id",
            r.thread_id.is_some(),
            r.thread_id
                .as_deref()
                .is_some_and(super::capture::valid_thread_id),
        ),
        ("resolved", r.resolved.is_some(), r.resolved.is_some()),
        (
            "pull_node_id",
            r.pull_node_id.is_some(),
            r.pull_node_id
                .as_deref()
                .is_some_and(super::capture::valid_thread_id),
        ),
        (
            "viewer_node_id",
            r.viewer_node_id.is_some(),
            r.viewer_node_id
                .as_deref()
                .is_some_and(super::capture::valid_thread_id),
        ),
        ("title", r.title.is_some(), filled(&r.title)),
        (
            "body",
            r.body.is_some(),
            filled(&r.body) || r.event.as_deref() == Some("APPROVE"),
        ),
        (
            "event",
            r.event.is_some(),
            review_state(r.event.as_deref()).is_some(),
        ),
        (
            "review_login",
            r.review_login.is_some(),
            filled(&r.review_login),
        ),
        (
            "expected_login",
            r.expected_login.is_some(),
            filled(&r.expected_login),
        ),
        ("state", r.state.is_some(), r.state.is_some()),
        ("head", r.head.is_some(), filled(&r.head)),
        ("base", r.base.is_some(), filled(&r.base)),
        ("draft", r.draft.is_some(), r.draft.is_some()),
        ("labels", r.labels.is_some(), r.labels.is_some()),
        ("add", r.add.is_some(), r.add.is_some()),
        ("remove", r.remove.is_some(), r.remove.is_some()),
        (
            "merge_method",
            r.merge_method.is_some(),
            r.merge_method
                .as_deref()
                .is_some_and(|method| merge::METHODS.contains(&method)),
        ),
        (
            "checks",
            r.checks.is_some(),
            matches!(r.checks.as_deref(), Some("passed" | "any")),
        ),
        ("expect", r.expect.is_some(), r.expect.is_some()),
        ("comments", r.comments.is_some(), r.comments.is_some()),
        (
            "path",
            r.path.is_some(),
            r.path.as_deref().is_some_and(valid_path),
        ),
        (
            "side",
            r.side.is_some(),
            matches!(r.side.as_deref(), Some("LEFT" | "RIGHT")),
        ),
        ("line", r.line.is_some(), r.line.is_some_and(|n| n > 0)),
        ("commit_id", r.commit_id.is_some(), full_sha(&r.commit_id)),
        ("base_sha", r.base_sha.is_some(), full_sha(&r.base_sha)),
    ];
    if let Some((field, ..)) = fields
        .iter()
        .find(|(field, present, _)| *present && !takes.contains(field))
    {
        return Err(SessionError::invalid(format!(
            "{} does not take {field}",
            r.kind
        )));
    }
    if let Some((field, ..)) = fields
        .iter()
        .find(|(field, _, valid)| needs.contains(field) && !*valid)
    {
        return Err(SessionError::invalid(format!("{} needs {field}", r.kind)));
    }
    r.comments.as_deref().map_or(Ok(()), |comments| {
        super::review::validate_comments(comments, MAX_BODY)
    })
}

pub(super) fn valid_path(path: &str) -> bool {
    !path.is_empty() && path.len() <= 4096 && !path.contains('\0')
}

/// The digest of what a write asks for, to tell a retry from a reuse.
fn fingerprint(repository: &str, request: &OperationRequest) -> Result<String> {
    let bytes = serde_json::to_vec(&(repository.to_ascii_lowercase(), request))?;
    Ok(crate::hex(&Sha256::digest(&bytes)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::github::mcp::GithubMcp;
    use crate::github::tests::{Fixture, Reply, github, home, run, service};
    use ev_mcp::Builtin;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };

    type SaveHook = Box<dyn Fn(Phase) -> Result<()>>;
    thread_local! {
        static SAVE_HOOK: std::cell::RefCell<Option<SaveHook>> = const { std::cell::RefCell::new(None) };
    }

    pub(super) fn before_save(phase: Phase) -> Result<()> {
        SAVE_HOOK.with_borrow(|hook| hook.as_ref().map_or(Ok(()), |hook| hook(phase)))
    }

    #[test]
    fn claims_keep_one_lock_until_the_last_waiter_leaves() {
        let home = home();
        let service = Service::new(home.path().join("github.json"), home.path().join("state"));
        run(async {
            let owner = service.claim("operation");
            let held = owner.lock().await;
            let waiter = service.claim("operation");
            assert!(waiter.lock.as_ref().unwrap().try_lock().is_err());
            drop(held);
            drop(owner);
            let held = waiter.lock().await;
            let next = service.claim("operation");
            assert!(next.lock.as_ref().unwrap().try_lock().is_err());
            drop(next);
            drop(held);
            drop(waiter);
            assert!(crate::lock(&service.claims).is_empty());
        });
    }

    const COMMENT: &str = "/repos/o/r/issues/7/comments";
    const LABELS: &str = "/repos/o/r/issues/7/labels";

    fn mcp_write(
        service: Service,
        tool: &str,
        args: &Value,
        cancel: &AtomicBool,
    ) -> ev_mcp::Result<ev_mcp::ToolResult> {
        let mcp = GithubMcp::new(Arc::new(service), "session".into());
        mcp.call(tool, args, cancel)
    }

    #[test]
    fn submit_errors_distinguish_account_refusal_from_an_unconfirmed_write() {
        let fixture = Fixture::start(github);
        let home = home();
        let id = "af".repeat(16);
        let args = json!({"repository":"o/r", "operation_id":id, "number":7, "body":"hello"});
        let cancel = AtomicBool::new(false);
        let mut wrong_account = args.clone();
        wrong_account["expected_login"] = json!("someone-else");
        let error = mcp_write(
            service(&fixture, home.path(), "t1"),
            "post_comment",
            &wrong_account,
            &cancel,
        )
        .unwrap_err()
        .to_string();
        for phrase in [
            "expected_login=\"someone-else\"",
            "active GitHub account \"owner\"",
            "No write was sent",
            "post_comment",
        ] {
            assert!(error.contains(phrase), "missing {phrase}: {error}");
        }
        assert!(!error.contains("get_operation"), "{error}");
        assert_eq!(fixture.count("POST", COMMENT), 0);

        SAVE_HOOK.set(Some(Box::new(|phase| {
            if phase == Phase::Applied {
                return Err(SessionError::unavailable("simulated receipt save failure"));
            }
            Ok(())
        })));
        let result = mcp_write(
            service(&fixture, home.path(), "t1"),
            "post_comment",
            &args,
            &cancel,
        );
        SAVE_HOOK.set(None);
        let error = result.unwrap_err().to_string();
        assert!(
            error.contains("simulated receipt save failure")
                && error.contains("GitHub applied the write")
                && error.contains("do not resend"),
            "{error}"
        );
        assert!(!error.contains("get_operation"), "{error}");
        assert_eq!(fixture.count("POST", COMMENT), 1);

        // After restart only the claim is durable. An error while recovering
        // it must not imply that the original dispatch never happened.
        SAVE_HOOK.set(Some(Box::new(|phase| {
            if phase == Phase::Unknown {
                return Err(SessionError::unavailable("simulated recovery save failure"));
            }
            Ok(())
        })));
        let restarted = mcp_write(
            service(&fixture, home.path(), "t1"),
            "post_comment",
            &args,
            &cancel,
        );
        SAVE_HOOK.set(None);
        let error = restarted.unwrap_err().to_string();
        assert!(error.contains("Write delivery is uncertain"), "{error}");
        assert!(error.contains(&id), "{error}");
        assert_eq!(fixture.count("POST", COMMENT), 1);

        let id = "bf".repeat(16);
        let mut args = args;
        args["operation_id"] = json!(id);
        {
            let mut world = fixture.world.lock().unwrap();
            world.after_apply = Some("drop");
            world.listed = Some(0);
        }
        let result = mcp_write(
            service(&fixture, home.path(), "t1"),
            "post_comment",
            &args,
            &cancel,
        )
        .unwrap()
        .data
        .unwrap();
        assert_eq!(result["phase"], "unknown", "{result}");
        let error = result["next_step"].as_str().unwrap();
        for phrase in [
            "delivery is uncertain",
            "get_operation",
            "repository=\"o/r\"",
            &format!("operation_id={id:?}"),
            "do not resend",
        ] {
            assert!(error.contains(phrase), "missing {phrase}: {error}");
        }
        assert_eq!(fixture.count("POST", COMMENT), 2);
    }

    #[test]
    fn replay_errors_report_the_earlier_write() {
        let fixture = Fixture::start(github);
        let home = home();
        let id = "ae".repeat(16);
        let args = json!({"repository":"o/r", "operation_id":id, "number":7, "body":"hello"});
        let cancel = AtomicBool::new(false);
        mcp_write(
            service(&fixture, home.path(), "t1"),
            "post_comment",
            &args,
            &cancel,
        )
        .unwrap();
        let original = service(&fixture, home.path(), "t1");
        let mut record = run(original.load(&id)).unwrap().unwrap();
        let path = original.operations().join(format!("{id}.json"));
        let mut changed = args.clone();
        changed["body"] = json!("different");
        for (phase, token, args, problem, outcome, next) in [
            (
                Phase::Applied,
                "t1",
                &changed,
                "different write",
                "earlier write was applied",
                "do not resend",
            ),
            (
                Phase::Rejected,
                "t1",
                &changed,
                "different write",
                "earlier write was not applied",
                "Resolve",
            ),
            (
                Phase::Claimed,
                "t2",
                &args,
                "credential or API address changed",
                "delivery is uncertain",
                "get_operation",
            ),
            (
                Phase::Unknown,
                "t1",
                &changed,
                "different write",
                "delivery is uncertain",
                "get_operation",
            ),
        ] {
            record.phase = phase;
            std::fs::write(&path, serde_json::to_vec(&record).unwrap()).unwrap();
            let error = mcp_write(
                service(&fixture, home.path(), token),
                "post_comment",
                args,
                &cancel,
            )
            .unwrap_err()
            .to_string();
            for phrase in [problem, outcome, next] {
                assert!(error.contains(phrase), "missing {phrase}: {error}");
            }
            assert!(!error.contains("No write was sent by this call"), "{error}");
        }
        assert_eq!(fixture.count("POST", COMMENT), 1);
    }

    #[test]
    fn unsent_write_is_not_reported_as_refused_when_save_fails() {
        let fixture = Fixture::start(github);
        let home = home();
        let service = service(&fixture, home.path(), "t1");
        let world = fixture.world.clone();
        let fixture = std::cell::RefCell::new(Some(fixture));
        SAVE_HOOK.set(Some(Box::new(move |phase| {
            if phase == Phase::Claimed {
                // Stop accepting connections after preparation but before dispatch.
                drop(fixture.borrow_mut().take());
            }
            if phase == Phase::Rejected {
                return Err(SessionError::unavailable("simulated outcome save failure"));
            }
            Ok(())
        })));
        let args =
            json!({"repository":"o/r", "operation_id":"ad".repeat(16), "number":7, "body":"hello"});
        let result = mcp_write(service, "post_comment", &args, &AtomicBool::new(false));
        SAVE_HOOK.set(None);
        let error = result.unwrap_err().to_string();
        assert!(error.contains("simulated outcome save failure"), "{error}");
        assert!(error.contains("No write was sent by this call"), "{error}");
        assert!(!error.contains("refused"), "{error}");
        assert!(
            !world
                .lock()
                .unwrap()
                .seen
                .iter()
                .any(|(method, _, _)| method == "POST")
        );
    }

    #[test]
    fn regression_labeled_create_reports_partial_application() {
        let endpoint = "/repos/o/r/pulls";
        let fixture = Fixture::start(|world, request, url| {
            if request.method == "POST" && request.path == "/repos/o/r/pulls" {
                return Reply::Json(201, json!({"number":9}));
            }
            github(world, request, url)
        });
        let home = home();
        let id = "ce".repeat(16);
        let args = json!({"repository":"o/r", "operation_id":id, "title":"change", "labels":["new"], "head":"feature", "base":"main"});
        SAVE_HOOK.set(Some(Box::new(|phase| {
            if phase == Phase::Applied {
                return Err(SessionError::unavailable("simulated receipt save failure"));
            }
            Ok(())
        })));
        let result = mcp_write(
            service(&fixture, home.path(), "t1"),
            "create_pull_request",
            &args,
            &AtomicBool::new(false),
        );
        SAVE_HOOK.set(None);
        let error = result.unwrap_err().to_string();
        assert_eq!(fixture.count("POST", endpoint), 1, "{error}");
        assert_eq!(fixture.count("POST", "/repos/o/r/issues/9/labels"), 0);
        for phrase in [
            "pull request #9",
            "label steps were not sent",
            "get_operation",
            &id,
            "do not resend",
        ] {
            assert!(error.contains(phrase), "missing {phrase}: {error}");
        }
    }

    #[test]
    fn regression_claim_save_failure_is_unsent_even_if_claim_is_visible() {
        let fixture = Fixture::start(github);
        let home = home();
        let id = "ca".repeat(16);
        let service = service(&fixture, home.path(), "t1");
        let path = service.operations().join(format!("{id}.json"));
        SAVE_HOOK.set(Some(Box::new(move |phase| {
            if phase == Phase::Claimed {
                // A directory sync can fail after the rename published the claim.
                let mut saved: Record =
                    serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                saved.phase = Phase::Claimed;
                saved.claimed = now();
                std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
                return Err(SessionError::unavailable("simulated claim save failure"));
            }
            Ok(())
        })));
        let args = json!({"repository":"o/r", "operation_id":id, "number":7, "body":"hello"});
        let result = mcp_write(service, "post_comment", &args, &AtomicBool::new(false));
        SAVE_HOOK.set(None);
        let error = result.unwrap_err().to_string();
        assert_eq!(fixture.count("POST", COMMENT), 0);
        assert!(error.contains("No write was sent"), "{error}");
    }

    #[test]
    fn interrupt_during_claim_save_stops_dispatch() {
        for (tool, path) in [("post_comment", COMMENT), ("update_issue_labels", LABELS)] {
            let fixture = Fixture::start(|world, request, url| {
                if request.method == "POST" && request.path == LABELS {
                    return Reply::Json(200, json!([{"name":"new"}]));
                }
                github(world, request, url)
            });
            let home = home();
            let cancel = Arc::new(AtomicBool::new(false));
            SAVE_HOOK.set(Some(Box::new({
                let cancel = cancel.clone();
                move |phase| {
                    if phase == Phase::Claimed {
                        cancel.store(true, Ordering::Release);
                    }
                    Ok(())
                }
            })));
            let mut args = json!({"repository":"o/r", "operation_id":"ab".repeat(16), "number":7});
            if tool == "post_comment" {
                args["body"] = json!("hello");
            } else {
                args["add"] = json!(["new"]);
                args["remove"] = json!(["old"]);
            }
            let result = mcp_write(service(&fixture, home.path(), "t1"), tool, &args, &cancel);
            SAVE_HOOK.set(None);
            let status = result.unwrap().data.unwrap();
            assert!(
                cancel.load(Ordering::Acquire),
                "claim not reached: {status}"
            );
            assert_eq!(
                fixture.count("POST", path),
                0,
                "sent after interrupt: {tool}"
            );
            assert_eq!(status["phase"], "rejected", "{status}");
            assert!(text(&status["error"], "message").contains("nothing was sent"));
        }
    }

    fn restart_never_claimed_comment(model: bool, lookup: bool) -> Value {
        let fixture = Fixture::start(github);
        let home = home();
        let id = "ab".repeat(16);
        let cancel = Arc::new(AtomicBool::new(false));
        SAVE_HOOK.set(Some(Box::new({
            let cancel = cancel.clone();
            move |phase| {
                if model && phase == Phase::Queued {
                    cancel.store(true, Ordering::Release);
                }
                if phase
                    == if model {
                        Phase::Rejected
                    } else {
                        Phase::Claimed
                    }
                {
                    return Err(SessionError::unavailable("simulated stop before save"));
                }
                Ok(())
            }
        })));
        let first = service(&fixture, home.path(), "t1");
        if model {
            let args = json!({"repository":"o/r", "operation_id":id, "number":7, "body":"hello"});
            let error = mcp_write(first, "post_comment", &args, &cancel).unwrap_err();
            assert!(error.to_string().contains("simulated stop before save"));
        } else {
            let error = run(first.submit("o", "r", "http", comment(&id))).unwrap_err();
            assert_eq!(error.message, "simulated stop before save");
        }
        SAVE_HOOK.set(None);
        let restarted = service(&fixture, home.path(), "t1");
        let queued = run(restarted.load(&id)).unwrap().unwrap();
        assert_eq!(queued.phase, Phase::Queued);
        assert_eq!(queued.claimed, "");
        assert_eq!(fixture.count("POST", COMMENT), 0);
        if !lookup {
            assert_eq!(run(restarted.recover()), 1);
        }
        let status = run(restarted.operation(&id)).unwrap();
        assert_eq!(fixture.count("POST", COMMENT), usize::from(!model));
        status
    }

    #[test]
    fn restart_rejects_an_interrupted_never_claimed_model_comment() {
        for lookup in [false, true] {
            let status = restart_never_claimed_comment(true, lookup);
            assert_eq!(status["phase"], "rejected", "{status}");
            let message = text(&status["error"], "message");
            for words in [
                "server stopped before sending",
                "nothing was sent",
                "new operation_id",
            ] {
                assert!(message.contains(words), "{message}");
            }
        }
    }

    #[test]
    fn restart_rejects_prepared_model_labels_that_were_never_claimed() {
        for lookup in [false, true] {
            let fixture = Fixture::start(|world, request, url| {
                if request.method == "POST" && request.path == LABELS {
                    return Reply::Json(200, json!([{"name":"new"}]));
                }
                github(world, request, url)
            });
            let home = home();
            let id = "ab".repeat(16);
            let args = json!({"repository":"o/r", "operation_id":id, "number":7,
                "add":["new"], "remove":[]});
            SAVE_HOOK.set(Some(Box::new(|phase| {
                if phase == Phase::Claimed {
                    return Err(SessionError::unavailable("simulated stop before save"));
                }
                Ok(())
            })));
            let first = service(&fixture, home.path(), "t1");
            mcp_write(first, "update_issue_labels", &args, &AtomicBool::new(false)).unwrap_err();
            SAVE_HOOK.set(None);
            let restarted = service(&fixture, home.path(), "t1");
            let queued = run(restarted.load(&id)).unwrap().unwrap();
            assert!(
                queued.pending_label_step().is_some(),
                "the steps were prepared"
            );
            assert_eq!((queued.phase, queued.claimed.as_str()), (Phase::Queued, ""));
            if !lookup {
                assert_eq!(run(restarted.recover()), 1);
            }
            let status = run(restarted.operation(&id)).unwrap();
            assert_eq!(fixture.count("POST", LABELS), 0);
            assert_eq!(status["phase"], "rejected", "{status}");
            assert!(text(&status["error"], "message").contains("nothing was sent"));
        }
    }

    #[test]
    fn a_write_to_a_moved_repository_is_refused_not_uncertain() {
        let fixture = Fixture::start(|world, request, url| {
            if request.path.starts_with("/repos/o/r/") {
                // GitHub's answer for a renamed or transferred repository.
                let status = if request.method == "GET" { 301 } else { 307 };
                let target = format!("{url}/repositories/1/issues/7/comments");
                return Reply::Headers(
                    status,
                    format!("Location: {target}\r\n"),
                    json!({"message":"Moved Permanently","url":target}),
                );
            }
            github(world, request, url)
        });
        let home = home();
        let service = service(&fixture, home.path(), "t1");
        let status = run(service.submit("o", "r", "client", comment(&"ee".repeat(16)))).unwrap();
        assert_eq!(fixture.count("POST", COMMENT), 1);
        assert_eq!(status["phase"], "rejected", "{status}");
        let error = text(&status["error"], "message");
        assert!(error.contains("renamed or moved"), "{error}");
    }

    #[test]
    fn a_move_must_identify_the_same_operation_on_the_configured_api() {
        let fixture = Fixture::start(github);
        let home = home();
        let service = service(&fixture, home.path(), "t1");
        let access = run(service.access("o", "r")).unwrap();
        let api = access.settings.api_url.trim_end_matches('/');
        let path = "/pulls/7/merge";
        let url = format!("{api}/repositories/42{path}");
        let mut answer = Answer {
            status: reqwest::StatusCode::TEMPORARY_REDIRECT,
            headers: reqwest::header::HeaderMap::new(),
            body: json!({"message":"Moved Permanently","url":url}),
        };
        assert!(!definitive(&answer, &access, path));
        answer.headers.insert("location", url.parse().unwrap());
        assert!(definitive(&answer, &access, path));
        assert!(!definitive(&answer, &access, "/pulls/8/merge"));
        for other in [
            format!("https://example.org/repositories/42{path}"),
            format!("{api}/repositories/42/other{path}"),
            format!("{url}?next=1"),
        ] {
            answer.body["url"] = json!(other);
            assert!(!definitive(&answer, &access, path));
            answer.headers.insert("location", other.parse().unwrap());
            assert!(!definitive(&answer, &access, path));
        }
    }

    #[test]
    fn unexplained_redirects_keep_writes_and_label_steps_uncertain() {
        let fixture = Fixture::start(|world, request, url| {
            if request.method == "POST" && matches!(request.path.as_str(), COMMENT | LABELS) {
                return Reply::Redirect(format!("{url}/elsewhere"));
            }
            github(world, request, url)
        });
        let home = home();
        let service = service(&fixture, home.path(), "t1");
        for _ in 0..2 {
            let status =
                run(service.submit("o", "r", "client", comment(&"ee".repeat(16)))).unwrap();
            assert_eq!(status["phase"], "unknown", "{status}");
        }
        let access = run(service.access("o", "r")).unwrap();
        let step = LabelStep {
            action: LabelAction::Add,
            names: vec!["a".into()],
            phase: LabelPhase::Queued,
            error: Value::Null,
        };
        assert_eq!(
            run(service.dispatch_label(&access, 7, &step)).0,
            LabelPhase::Unknown
        );
        assert_eq!(fixture.count("POST", COMMENT), 1);
        assert_eq!(fixture.count("POST", LABELS), 1);
        assert_eq!(fixture.count("GET", "/elsewhere"), 0);
    }

    #[test]
    fn restart_sends_a_never_claimed_http_comment() {
        let status = restart_never_claimed_comment(false, false);
        assert_eq!(status["phase"], "applied", "{status}");
    }

    fn comment(id: &str) -> OperationRequest {
        OperationRequest {
            id: id.into(),
            kind: "comment.create".into(),
            number: Some(7),
            body: Some("hello".into()),
            ..OperationRequest::default()
        }
    }

    #[test]
    fn kinds_take_only_their_fields() {
        let id = "a".repeat(32);
        assert!(validate(&comment(&id)).is_ok());
        let mut extra = comment(&id);
        extra.head = Some("main".into());
        assert!(validate(&extra).is_err());
        let mut empty = comment(&id);
        empty.body = Some("  ".into());
        assert!(validate(&empty).is_err());
        let update = OperationRequest {
            id: id.clone(),
            kind: "issue.update".into(),
            number: Some(3),
            ..OperationRequest::default()
        };
        assert!(validate(&update).is_err(), "an update changes something");
        let close = OperationRequest {
            state: Some("closed".into()),
            ..update
        };
        assert!(validate(&close).is_ok());
        assert!(validate(&comment("short")).is_err());
    }

    #[test]
    fn a_created_body_carries_its_marker() {
        let id = "b".repeat(32);
        let (method, path, body) = upstream(&comment(&id));
        assert_eq!(
            (method, path.as_str()),
            (Method::POST, "/issues/7/comments")
        );
        let sent = body["body"].as_str().unwrap();
        assert!(sent.starts_with("hello\n\n"));
        assert!(sent.ends_with(&marker(&id)));
        assert_eq!(super::super::strip_marker(sent), "hello");
    }

    #[test]
    fn formal_review_wrapper_preserves_blank_and_open_fences() {
        let sha = "a".repeat(40);
        for summary in [
            "",
            "```rust\nfn unfinished() {",
            "summary\n\n<!-- ev-operation:keep -->",
        ] {
            let request = OperationRequest {
                id: "b".repeat(32),
                kind: "review.create".into(),
                number: Some(7),
                commit_id: Some(sha.clone()),
                event: Some("APPROVE".into()),
                review_login: Some("reviewer".into()),
                body: Some(summary.into()),
                ..OperationRequest::default()
            };
            assert!(validate(&request).is_ok());
            let (method, path, payload) = upstream(&request);
            assert_eq!((method, path.as_str()), (Method::POST, "/pulls/7/reviews"));
            assert_eq!(payload["commit_id"], sha);
            assert_eq!(payload["event"], "APPROVE");
            assert_eq!(
                payload["body"],
                format!("{}\n\n{summary}", marker(&request.id))
            );
            assert_eq!(super::super::review(&payload)["body"], summary);
            assert!(payload.get("comments").is_none());
        }
    }

    #[test]
    fn the_fingerprint_tells_a_retry_from_a_reuse() {
        let id = "c".repeat(32);
        let first = fingerprint("o/r", &comment(&id)).unwrap();
        // new optional fields must not change fingerprints already on disk.
        assert_eq!(
            first,
            "07a8bb702265d5907b73261e82c5f85342b5e449516533adaf4688a3afefb8bc"
        );
        assert_eq!(first, fingerprint("O/R", &comment(&id)).unwrap());
        let mut other = comment(&id);
        other.body = Some("bye".into());
        assert_ne!(first, fingerprint("o/r", &other).unwrap());
    }
}
