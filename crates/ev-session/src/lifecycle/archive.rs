//! Archive admission, pending-write replay, and close fencing.
//!
//! Use the shared lifecycle close fence before completing an archive.

use ev_protocol::ArchiveRequest;

use crate::control::check_controller;
use crate::journal::AppendClass;
use crate::{
    Arc, AuthoritativeState, ErrorCode, Inner, Manager, MutexGuard, Result, Session, SessionError,
    Value, json, lock, now, text,
};

impl Manager {
    pub fn confirm_archive_cleanup(&self, id: &str) -> Result<()> {
        self.confirm_archive_cleanup_loaded(&self.get(id)?)
    }

    /// Confirm cleanup for the same incarnation whose external owners drained.
    pub fn confirm_archive_cleanup_loaded(&self, session: &Arc<Session>) -> Result<()> {
        let id = session.id();
        let _lifecycle = lock(&session.lifecycle);
        let operation = self.operation();
        if !lock(&self.sessions)
            .get(&id)
            .is_some_and(|current| Arc::ptr_eq(current, session))
        {
            return Err(SessionError::not_found());
        }
        let mut owner = lock(&session.inner);
        crate::refuse_disabled_reclaim(&owner.state)?;
        // Only a pending receipt from a previously acknowledged archive is
        // eligible for a journal-only retry here. Never replay other work.
        if owner.broken.is_some()
            && owner.state.closed
            && matches!(
                owner.state.archive_volume_cleanup(),
                Some("pending" | "retired")
            )
        {
            let retry = {
                let mut records = owner.journal.pending_records();
                let one = records.next().is_some_and(|event| {
                    let phase = event["archive"]["volume_cleanup"].as_str();
                    text(&event, "type") == "archive"
                        && matches!(
                            (owner.state.archive_volume_cleanup(), phase),
                            (Some("pending"), Some("retired" | "absent"))
                                | (Some("retired"), Some("reclaimed"))
                        )
                });
                one && records.next().is_none()
            };
            if retry {
                session.replay_journal_only(&mut owner)?;
            }
        }
        let reclaim = matches!(
            owner.state.archive_volume_cleanup(),
            Some("pending" | "retired")
        );
        if owner.unloaded || !owner.state.closed || (!owner.state.archive_complete() && !reclaim) {
            return Err(SessionError::conflict(
                "resource cleanup confirmation requires an archived session",
            ));
        }
        // teardown can need manager activity; only the per-session lifecycle
        // guard stays held, so deletion cannot retire this object mid-cleanup.
        drop(operation);
        session.close_resources(owner)?;
        if reclaim {
            self.reclaim_archived_volume(session)?;
        }
        Ok(())
    }

    // explicit-choice entry points only build historical receipt fixtures;
    // production archives through `archive_session`, which inherits the
    // recorded choice.
    /// Archive with an explicit historical receipt choice.
    #[cfg(any(test, feature = "test-support"))]
    pub fn archive(&self, id: &str, client: &str, keep: bool) -> Result<()> {
        self.archive_with(
            id,
            client,
            ArchiveRequest {
                keep_workspace: keep,
                ..ArchiveRequest::default()
            },
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn archive_reviewed(&self, id: &str, client: &str, review: Value) -> Result<()> {
        self.archive_with(
            id,
            client,
            ArchiveRequest {
                review: Some(review),
                ..ArchiveRequest::default()
            },
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn archive_with(&self, id: &str, client: &str, archive: ArchiveRequest) -> Result<()> {
        self.archive_loaded(&self.get(id)?, client, archive, |_| {})
    }

    /// Archive exactly the loaded session, even if its ID is reused.
    #[cfg(any(test, feature = "test-support"))]
    pub fn archive_loaded(
        &self,
        session: &Arc<Session>,
        client: &str,
        archive: ArchiveRequest,
        drain: impl FnOnce(&Arc<Session>),
    ) -> Result<()> {
        self.archive_loaded_with_choice(session, client, archive, false, drain)
    }

    /// Public archive discards an explicitly acknowledged owned volume,
    /// never an in-place directory or an older completed archive.
    pub fn archive_session(
        &self,
        session: &Arc<Session>,
        client: &str,
        archive: ArchiveRequest,
        drain: impl FnOnce(&Arc<Session>),
    ) -> Result<()> {
        self.archive_loaded_with_choice(session, client, archive, true, drain)
    }

    fn archive_loaded_with_choice(
        &self,
        session: &Arc<Session>,
        client: &str,
        mut archive: ArchiveRequest,
        inherit_receipt: bool,
        drain: impl FnOnce(&Arc<Session>),
    ) -> Result<()> {
        let drain = || drain(session);
        if let Some(review) = archive.review.take() {
            archive.keep_workspace = false;
            archive.review = Some(normalize_review(review)?);
        }
        let id = session.id();
        let _lifecycle = lock(&session.lifecycle);
        let reclaim = {
            let owner = lock(&session.inner);
            crate::refuse_disabled_reclaim(&owner.state)?;
            if inherit_receipt {
                archive.keep_workspace = historical_choice(&owner);
            }
            // a chapter already closed can still be archived, then deleted.
            if !owner.state.closed {
                crate::assistant::refuse_close(&owner.state.session)?;
            }
            let reclaim = inherit_receipt
                && owner.state.session["volume"].is_object()
                && !owner.state.archive_complete()
                && !archive.keep_workspace
                && (!owner.state.closed || owner.state.archive_volume_cleanup().is_some());
            if reclaim
                && (!archive.discard_owned_volume
                    || archive
                        .expected_incarnation
                        .as_deref()
                        .is_none_or(str::is_empty))
            {
                return Err(SessionError::invalid(
                    "archiving an owned volume requires explicit workspace discard and the selected session incarnation",
                ));
            }
            reclaim
        };
        archive.discard_owned_volume = reclaim;
        if let Some(expected) = archive.expected_incarnation.as_deref() {
            Session::check_archive_incarnation(&lock(&session.inner), expected)?;
        }
        if !lock(&self.sessions)
            .get(&id)
            .is_some_and(|current| Arc::ptr_eq(current, session))
        {
            return Err(SessionError::not_found());
        }
        let _cascade = if let Some(confirmation) = archive.stop_children.take() {
            let fence = session.admit_cascade(client, None, &confirmation, Some(&mut archive))?;
            if let Some(fence) = &fence {
                fence.stop_children()?;
            }
            fence
        } else {
            let mut owner = lock(&session.inner);
            session.repair_archive(&mut owner, client, &mut archive)?;
            Session::admit_archive(&owner, client, &archive)?;
            None
        };
        session.preflight_subagent_close()?;
        let operation = self.operation();
        if !lock(&self.sessions)
            .get(&id)
            .is_some_and(|current| Arc::ptr_eq(current, session))
        {
            return Err(SessionError::not_found());
        }
        drop(operation);
        if !reclaim {
            return session.close_archived(client, Some(archive), drain);
        }
        let owner = session.settle_close(lock(&session.inner), client, Some(archive))?;
        let complete = owner.state.archive_complete();
        let released = session.release_closed(owner);
        drain();
        released.map_err(|error| archive_cleanup_incomplete(&error))?;
        if complete {
            return Ok(());
        }
        self.reclaim_archived_volume(session)
            .map_err(|error| archive_cleanup_incomplete(&error))
    }

    /// Caller holds the session lifecycle lock and has drained its resources.
    fn reclaim_archived_volume(&self, session: &Arc<Session>) -> Result<()> {
        let id = session.id();
        self.catalog.load_cache();
        let operation = self.operation();
        if !self
            .loaded(&id)
            .is_some_and(|current| Arc::ptr_eq(&current, session))
        {
            return Err(SessionError::not_found());
        }
        let (phase, handle, cwd, binding, ready) = {
            let owner = lock(&session.inner);
            crate::check_loaded(&owner)?;
            if !owner.state.closed || owner.state.archive_complete() {
                return Err(SessionError::conflict(
                    "session volume cleanup requires a pending closed archive",
                ));
            }
            let phase = owner
                .state
                .archive_volume_cleanup()
                .ok_or_else(|| SessionError::conflict("archive has no volume cleanup intent"))?
                .to_owned();
            let binding = owner
                .state
                .creation_ownership()
                .map(|_| Self::archive_creation_binding(&owner.state))
                .transpose()?;
            (
                phase,
                text(&owner.state.session["volume"], "handle").to_owned(),
                text(&owner.state.session, "cwd").to_owned(),
                binding,
                owner.state.workspace_ready(),
            )
        };
        let retired = if phase == "retired" {
            Some(
                self.volume_store()?
                    .resume_created_retirement(binding.as_ref().ok_or_else(|| {
                        SessionError::conflict("retired volume has no creation evidence")
                    })?)
                    .map_err(crate::error::dirty_as_conflict)?,
            )
        } else {
            self.check_reclaim_users(&id, std::path::Path::new(&cwd))?;
            if let Some(binding) = &binding {
                self.volume_store()?
                    .retire_created_now(binding)
                    .map_err(crate::error::dirty_as_conflict)?
            } else if self
                .session_volume_for_delete(&id, &handle, &cwd)?
                .is_some()
            {
                return Err(SessionError::conflict(
                    "ev could not verify workspace creation and kept the files. Delete the session to remove its files and history",
                ));
            } else if ready {
                return Err(SessionError::conflict("the session workspace is missing"));
            } else {
                None
            }
        };
        drop(operation);
        let phase = if let Some(retired) = retired {
            if phase != "retired" {
                session.append(
                    &mut lock(&session.inner),
                    "archive",
                    "archive",
                    json!({"keep_workspace":false,"complete":false,"volume_cleanup":"retired"}),
                    AppendClass::Finalization,
                )?;
            }
            #[cfg(test)]
            if let Some(hook) = crate::volumes::BEFORE_OWNED_REMOVAL.take() {
                hook();
            }
            retired.remove().map_err(crate::error::dirty_as_conflict)?;
            "reclaimed"
        } else {
            "absent"
        };
        session.append(
            &mut lock(&session.inner),
            "archive",
            "archive",
            json!({"keep_workspace":false,"complete":true,"volume_cleanup":phase}),
            AppendClass::Finalization,
        )
    }
}

fn archive_cleanup_incomplete(error: &SessionError) -> SessionError {
    SessionError {
        reason: Some("archive_closed"),
        ..SessionError::unavailable(format!(
            "Session closed; archive cleanup incomplete: {error}"
        ))
    }
}

impl Session {
    /// Close and record the archive complete, with `keep` as its workspace choice.
    pub(super) fn close_archived(
        &self,
        client: &str,
        archive: Option<ArchiveRequest>,
        drain: impl FnOnce(),
    ) -> Result<()> {
        let keep = archive
            .as_ref()
            .is_some_and(|request| request.keep_workspace);
        let owner = self.settle_close(lock(&self.inner), client, archive)?;
        let result = self.complete_archive(owner, keep);
        drain();
        result
    }

    fn complete_archive(&self, mut owner: MutexGuard<'_, Inner>, keep: bool) -> Result<()> {
        check_workspace_choice(&owner.state, keep)?;
        if !owner.state.archive_complete() {
            self.append(
                &mut owner,
                "archive",
                "archive",
                json!({"keep_workspace":keep,"complete":true}),
                AppendClass::Finalization,
            )?;
        }
        self.release_closed(owner)
    }

    fn check_archive_incarnation(owner: &Inner, expected: &str) -> Result<()> {
        if expected.is_empty() {
            return Err(SessionError::invalid(
                "expected_incarnation must be nonempty",
            ));
        }
        if expected != text(&owner.state.session, "incarnation") {
            return Err(SessionError::new(
                ErrorCode::ArchiveIncarnationMismatch,
                "the session incarnation does not match; refresh the session before retrying",
            ));
        }
        Ok(())
    }

    pub(super) fn repair_archive(
        &self,
        owner: &mut Inner,
        client: &str,
        archive: &mut ArchiveRequest,
    ) -> Result<()> {
        let refreshed = owner.state.turn.is_none()
            && archive.expected_turn.as_deref() == Some("")
            && archive.expected_incarnation.is_some();
        // Normalize before replay: replaying a pending completion can make the
        // archive complete before this same request reaches final admission.
        if refreshed
            && owner.state.closed
            && !owner.state.archive_complete()
            && owner.refreshed_archive_client.as_deref() == Some(client)
            && let Some(close) = &owner.state.archive_close
        {
            archive.expected_turn = Some(text(close, "expected_turn").to_owned());
        }
        if owner.broken.is_none() {
            return Ok(());
        }
        let close = {
            let mut records = owner.journal.pending_records();
            let singleton = records.len() == 1;
            let Some(first) = records.next() else {
                return crate::check_loaded(owner);
            };
            match text(&first, "type") {
                "close" if owner.closing && !owner.state.closed && singleton => {
                    Some(first["close"]["archive"].clone())
                }
                "archive" if owner.state.closed && singleton => {
                    if first["archive"]["keep_workspace"].as_bool() != Some(archive.keep_workspace)
                    {
                        return Err(SessionError::invalid(
                            "pending archive has a different workspace choice",
                        ));
                    }
                    None
                }
                "archive.review" if singleton => {
                    let pending = &first["review"];
                    if text(pending, "client") != client
                        || !archive
                            .review
                            .as_ref()
                            .is_some_and(|review| same_review_content(review, pending))
                    {
                        return Err(SessionError::invalid(
                            "pending archive review requires the original client and approved record",
                        ));
                    }
                    None
                }
                // neither an input/opening nor an operation-specific receipt
                // (such as an async question reply) is archive-repairable.
                _ if owner.journal.pending_class()
                    == Some(AppendClass::ArchiveReplayableFinalization)
                    || (passive_archive_record(&first)
                        && records.all(|event| passive_archive_record(&event))) =>
                {
                    None
                }
                _ => return crate::check_loaded(owner),
            }
        };
        // A refresh can see the durable turn end before the pending close.
        let refreshed_close = close
            .as_ref()
            .map(|close| text(close, "expected_turn"))
            .filter(|turn| refreshed && !turn.is_empty());
        if let Some(turn) = refreshed_close {
            archive.expected_turn = Some(turn.to_owned());
        }
        Self::check_archive_request(owner, client, archive, close.as_ref())?;
        // Recheck admission against the replayed state before settling work.
        self.replay_journal_only(owner)?;
        Self::admit_archive(owner, client, archive)?;
        if refreshed_close.is_some() {
            owner.refreshed_archive_client = Some(client.to_owned());
        }
        Ok(())
    }

    pub(super) fn admit_archive(
        owner: &Inner,
        client: &str,
        archive: &ArchiveRequest,
    ) -> Result<()> {
        crate::check_loaded(owner)?;
        Self::check_archive_request(owner, client, archive, None)
    }

    fn check_archive_request(
        owner: &Inner,
        client: &str,
        archive: &ArchiveRequest,
        pending_close: Option<&Value>,
    ) -> Result<()> {
        check_controller(owner, client)?;
        if client.is_empty() {
            return Err(SessionError::invalid("a client identity is required"));
        }
        if let Some(expected) = archive.expected_incarnation.as_deref() {
            Self::check_archive_incarnation(owner, expected)?;
        }
        // closing can end the live turn before writing close. Its receipt
        // carries the original turn fence, even while the write is pending.
        let close = pending_close.or(owner.state.archive_close.as_ref());
        let turn = if owner.state.closed || pending_close.is_some() {
            close.map_or("", |close| text(close, "expected_turn"))
        } else {
            owner.state.turn.as_deref().unwrap_or_default()
        };
        if !owner.cascading
            && let Some(expected) = archive.expected_turn.as_deref()
            && expected != turn
        {
            return Err(SessionError::new(
                ErrorCode::ArchiveTurnMismatch,
                "the active turn changed before archive; refresh the session before retrying",
            ));
        }
        if archive.keep_workspace && (archive.review.is_some() || owner.state.review.is_some()) {
            return Err(SessionError::invalid(
                "a retained historical archive receipt cannot include a review",
            ));
        }
        if let Some(close) = pending_close.filter(|close| !close.is_null())
            && (close["keep_workspace"].as_bool() != Some(archive.keep_workspace)
                || close["discard_owned_volume"].as_bool().unwrap_or(false)
                    != archive.discard_owned_volume)
        {
            return Err(SessionError::invalid(
                "pending close has a different workspace choice",
            ));
        }
        check_workspace_choice(&owner.state, archive.keep_workspace)?;
        if let (Some(review), Some(previous)) = (&archive.review, &owner.state.review)
            && !same_review_content(previous, review)
        {
            return Err(SessionError::invalid(
                "archive review is immutable; retry with the approved record",
            ));
        }
        Ok(())
    }

    pub(super) fn append_archive_review(
        &self,
        owner: &mut Inner,
        client: &str,
        review: Option<Value>,
    ) -> Result<()> {
        if let Some(mut review) = review
            && owner.state.review.is_none()
        {
            review["client"] = json!(client);
            review["time"] = json!(now());
            self.append(
                owner,
                "archive.review",
                "review",
                review,
                AppendClass::Finalization,
            )?;
        }
        Ok(())
    }
}

// Reuse a recorded bit, never a new workspace choice. The ordinary
// admission checks still verify the turn, incarnation, controller and review.
fn historical_choice(owner: &Inner) -> bool {
    let pending = owner.journal.pending_first();
    owner
        .state
        .archive_close
        .as_ref()
        .and_then(|close| close["keep_workspace"].as_bool())
        .or_else(|| {
            pending
                .as_ref()
                .and_then(|record| match text(record, "type") {
                    "close" => record["close"]["archive"]["keep_workspace"].as_bool(),
                    "archive" => record["archive"]["keep_workspace"].as_bool(),
                    _ => None,
                })
        })
        .or_else(|| {
            owner
                .state
                .archive
                .as_ref()
                .and_then(|archive| archive["keep_workspace"].as_bool())
        })
        .unwrap_or(false)
}

// these records report prior activity; they do not admit a new input or turn.
fn passive_archive_record(event: &Value) -> bool {
    match text(event, "type") {
        "meta" | "turn.end" | "thinking" | "codemode.result" => true,
        "message" => matches!(text(&event["message"], "role"), "assistant" | "tool"),
        _ => false,
    }
}

/// A completed archive already chose what happens to its workspace.
fn check_workspace_choice(state: &AuthoritativeState, keep: bool) -> Result<()> {
    if let Some(close) = &state.archive_close
        && close["keep_workspace"].as_bool() != Some(keep)
    {
        return Err(SessionError::invalid(
            "archive close already committed with a different workspace choice",
        ));
    }
    if let Some(archive) = &state.archive
        && state.archive_complete()
        && archive["keep_workspace"].as_bool().unwrap_or(false) != keep
    {
        return Err(SessionError::invalid(
            "archive cleanup already completed with a different workspace choice",
        ));
    }
    Ok(())
}

#[derive(serde::Deserialize)]
struct ArchiveContent {
    summary: String,
    #[serde(default)]
    draft: String,
    #[serde(default)]
    labels: Vec<String>,
}
pub(super) fn normalize_review(review: Value) -> Result<Value> {
    let review: ArchiveContent = serde_json::from_value(review)?;
    if review.summary.len() > 16 << 10 {
        return Err(SessionError::invalid(
            "archive summary must not exceed 16 KiB",
        ));
    }
    if review.draft.len() > 16 << 10 {
        return Err(SessionError::invalid(
            "archive draft must not exceed 16 KiB",
        ));
    }
    if review.labels.len() > 12 {
        return Err(SessionError::invalid("archive permits at most 12 labels"));
    }
    let mut labels = Vec::new();
    for label in review.labels {
        let label = label.trim().to_lowercase();
        if label.is_empty() || label.chars().count() > 40 {
            return Err(SessionError::invalid(
                "archive labels must contain 1 to 40 runes",
            ));
        }
        if !labels.contains(&label) {
            labels.push(label);
        }
    }
    Ok(json!({"summary":review.summary,"draft":review.draft,"labels":labels}))
}

// compare only the approved content, not journal metadata such as client and time.
fn same_review_content(left: &Value, right: &Value) -> bool {
    text(left, "summary") == text(right, "summary")
        && text(left, "draft") == text(right, "draft")
        && left["labels"] == right["labels"]
}
