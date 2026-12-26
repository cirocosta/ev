//! Archive admission, pending-write replay, and workspace cleanup.
//!
//! Use the shared lifecycle close fence before completing an archive.

use ev_protocol::ArchiveRequest;
use ev_store::project::{RemovalPolicy, WorkspaceIntent};
use tokio_util::sync::CancellationToken;

use crate::control::check_controller;
use crate::journal::AppendClass;
use crate::{
    Arc, AuthoritativeState, ErrorCode, Inner, Manager, MutexGuard, Result, Session, SessionError,
    Value, json, lock, now, text,
};

use super::run_project;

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
        let owner = lock(&session.inner);
        crate::refuse_disabled_reclaim(&owner.state)?;
        if owner.unloaded || !owner.state.closed || !owner.state.archive_complete() {
            return Err(SessionError::conflict(
                "resource cleanup confirmation requires a completed archive",
            ));
        }
        // teardown can need manager activity; only the per-session lifecycle
        // guard stays held, so deletion cannot retire this object mid-cleanup.
        drop(operation);
        session.close_resources(owner)
    }

    pub fn archive(&self, id: &str, client: &str, keep: bool, force: bool) -> Result<()> {
        self.archive_with(
            id,
            client,
            ArchiveRequest {
                keep_workspace: keep,
                force,
                ..ArchiveRequest::default()
            },
        )
    }

    pub fn archive_reviewed(
        &self,
        id: &str,
        client: &str,
        review: Value,
        force: bool,
    ) -> Result<()> {
        self.archive_with(
            id,
            client,
            ArchiveRequest {
                review: Some(review),
                force,
                ..ArchiveRequest::default()
            },
        )
    }

    pub fn archive_with(&self, id: &str, client: &str, archive: ArchiveRequest) -> Result<()> {
        self.archive_loaded(&self.get(id)?, client, archive, |_| {})
    }

    /// Archive exactly the loaded session, even if its ID is reused.
    pub fn archive_loaded(
        &self,
        session: &Arc<Session>,
        client: &str,
        mut archive: ArchiveRequest,
        drain: impl FnOnce(&Arc<Session>),
    ) -> Result<()> {
        let drain = || drain(session);
        // cleanup can return the same status and code as an admission refusal.
        let after_close = |error: SessionError| SessionError {
            reason: Some("archive_closed"),
            ..error
        };
        if let Some(review) = archive.review.take() {
            // a reviewed archive always removes the owned workspace.
            archive.keep_workspace = false;
            archive.review = Some(normalize_review(review)?);
        }
        let id = session.id();
        let _lifecycle = lock(&session.lifecycle);
        {
            let owner = lock(&session.inner);
            crate::refuse_disabled_reclaim(&owner.state)?;
            // a chapter already closed can still be archived, then deleted.
            if !owner.state.closed {
                crate::assistant::refuse_close(&owner.state.session)?;
            }
        }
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
                if archive.keep_workspace
                    && lock(&session.inner).state.session["workspace"].is_object()
                {
                    self.check_keep_workspace(session)?;
                }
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
        let (has_pod, owns_workspace) = {
            let owner = lock(&session.inner);
            (
                owner.state.has_pod(),
                owner.state.session["workspace"].is_object(),
            )
        };
        if has_pod {
            drop(operation);
            if archive.keep_workspace {
                return Err(SessionError::invalid(
                    "a pod session always keeps its volume; use --discard-workspace to skip copying the pod's files back",
                ));
            }
            let force = archive.force;
            let owner = session.settle_close(lock(&session.inner), client, Some(archive))?;
            let released = session.release_closed(owner);
            drain();
            released?;
            self.finish_pod(session, force).map_err(after_close)?;
            // cleanup completes an already committed close; do not recheck the turn.
            return session
                .close_archived(client, None, || {})
                .map_err(after_close);
        }
        if !owns_workspace || archive.keep_workspace {
            if owns_workspace {
                self.check_keep_workspace(session)?;
            }
            drop(operation);
            return session.close_archived(client, Some(archive), drain);
        }
        let force = archive.force;
        let owner = session.settle_close(lock(&session.inner), client, Some(archive))?;
        let released = session.release_closed(owner);
        drop(operation);
        // the lifecycle guard binds this workspace while its owners drain.
        drain();
        released?;
        // only workspace removal checks dependents; preload outside the shared fence.
        self.catalog.load_cache();
        let _operation = self.operation();
        self.archive_removing(session, &id, force)
            .map_err(after_close)
    }

    fn check_keep_workspace(&self, session: &Session) -> Result<()> {
        let (intent, recipe) = {
            let owner = lock(&session.inner);
            (
                serde_json::from_value::<WorkspaceIntent>(
                    owner.state.session["workspace"].clone(),
                )?,
                owner.state.recipe_key().to_owned(),
            )
        };
        if run_project(self.provisioner()?.removal_started(
            &intent,
            &recipe,
            &CancellationToken::new(),
        ))? {
            return Err(SessionError::invalid(
                "workspace removal already started; retry archive without keep workspace to finish cleanup",
            ));
        }
        Ok(())
    }

    /// Remove the workspace of a closed session under the operation fence.
    fn archive_removing(&self, session: &Arc<Session>, id: &str, force: bool) -> Result<()> {
        let (description, recipe, complete) = {
            let owner = lock(&session.inner);
            (
                owner.state.session.clone(),
                owner.state.recipe_key().to_owned(),
                owner.state.archive_complete(),
            )
        };
        if complete {
            return Ok(());
        }
        let provisioner = self.provisioner()?;
        let intent: WorkspaceIntent = serde_json::from_value(description["workspace"].clone())?;
        self.check_dependents(id, &description, true)?;
        {
            let mut owner = lock(&session.inner);
            if owner.state.archive.is_none() {
                session.append(
                    &mut owner,
                    "archive",
                    "archive",
                    json!({"keep_workspace":false,"complete":false}),
                    AppendClass::Finalization,
                )?;
            }
        }
        let policy = if force {
            RemovalPolicy::DiscardLocalWork
        } else {
            RemovalPolicy::RequireClean
        };
        run_project(provisioner.remove(&intent, &recipe, policy, &CancellationToken::new()))?;
        let mut owner = lock(&session.inner);
        session.append(
            &mut owner,
            "archive",
            "archive",
            json!({"keep_workspace":false,"complete":true}),
            AppendClass::Finalization,
        )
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
        if archive.keep_workspace && owner.state.has_pod() {
            return Err(SessionError::invalid(
                "a pod session always keeps its volume; use --discard-workspace to skip copying the pod's files back",
            ));
        }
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
        if archive.keep_workspace && owner.state.review.is_some() {
            return Err(SessionError::invalid(
                "reviewed archives cannot keep the workspace",
            ));
        }
        if let Some(close) = pending_close.filter(|close| !close.is_null())
            && close["keep_workspace"].as_bool() != Some(archive.keep_workspace)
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
