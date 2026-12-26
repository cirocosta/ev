//! Archive request checks, approved review records, and pending-write replay.
//!
//! Lifecycle owns the close fence and workspace cleanup.

use ev_protocol::ArchiveRequest;

use crate::journal::AppendClass;
use crate::{
    AuthoritativeState, ErrorCode, Inner, Result, Session, SessionError, Value, check_controller,
    json, now, text,
};

impl Session {
    pub(super) fn check_archive_incarnation(owner: &Inner, expected: &str) -> Result<()> {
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
            let Some(first) = records.next() else {
                return crate::check_loaded(owner);
            };
            match text(&first, "type") {
                "close" if owner.closing && !owner.state.closed && records.next().is_none() => {
                    Some(first["close"]["archive"].clone())
                }
                "archive" if owner.state.closed && records.next().is_none() => {
                    if first["archive"]["keep_workspace"].as_bool() != Some(archive.keep_workspace)
                    {
                        return Err(SessionError::invalid(
                            "pending archive has a different workspace choice",
                        ));
                    }
                    None
                }
                "archive.review" if records.next().is_none() => {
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
        self.replay_storage(owner, true)?;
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
pub(super) fn check_workspace_choice(state: &AuthoritativeState, keep: bool) -> Result<()> {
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
