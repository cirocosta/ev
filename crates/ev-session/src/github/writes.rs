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
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{ops::ControlFlow, path::PathBuf};

mod labels;
pub(super) mod merge;
mod ready;
mod request;
mod review;

#[cfg(test)]
pub(super) use request::Expect;
pub use request::OperationRequest;
pub(super) use request::{valid_path, validate, write_fields};
pub(super) use review::more_reviews;

use labels::{LabelPhase, LabelStep};
use ready::{ready_receipt, ready_state};
use request::{fingerprint, upstream, validate_id};
use review::{review_matches, review_receipt, thread_receipt};

/// Well above the largest request a client or a tool call can send, so every
/// record that was written can be read back.
const MAX_RECORD: u64 = 25 << 20;
/// Pages read when looking for an operation's marker.
const RECONCILE_PAGES: u32 = 10;
/// A queued write older than this at startup is rejected, not sent.
const STALE_QUEUE: chrono::TimeDelta = chrono::TimeDelta::hours(1);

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

#[cfg(test)]
mod tests {
    use super::{labels::LabelAction, *};
    use crate::github::mcp::GithubMcp;
    use crate::github::tests::{Fixture, Reply, github, home, run, service};
    use ev_mcp::Builtin;
    use reqwest::Method;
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
