//! Workspace-preserving archive for idle, childless directory sessions only.
use super::{
    AppendClass, Arc, AtomicBool, ErrorCode, Inner, Manager, Ordering, Recorded, Result, Session,
    SessionError, Source, TargetGuard, ToolCall, Value, check_loaded, json, lock, records, review,
};
use ev_tools::sessions::{ArchiveApply, ArchiveFence};

impl Session {
    pub(crate) fn delegated_archive_preview_row(&self, id: &str) -> Result<Value> {
        let manager = self.manager()?;
        let target = loaded(&manager, id)?;
        let owner = target
            .inner
            .try_lock()
            .map_err(|_| SessionError::conflict("target owner is busy"))?;
        let delegations = owner.state.view.delegations();
        let children: Vec<_> = delegations
            .iter()
            .take(8)
            .map(|child| json!({"session":child.child,"machine":child.machine,"verified":false}))
            .collect();
        let result = match Self::eligible_for_delegated_archive(&target, &owner) {
            Ok(()) => {
                let fence =
                    ArchiveFence {
                        session: id.into(),
                        incarnation: owner.state.view.session.incarnation.clone().ok_or_else(
                            || SessionError::conflict("target incarnation unavailable"),
                        )?,
                        last_seq: owner.state.last_seq,
                        controller_revision: owner.controller_revision,
                    };
                json!({"session":id,"status":"eligible","preview":fence,"workspace":"keep","descendants":[]})
            }
            Err(error) => json!({"session":id,"status":"refused","message":error.message,
                "recorded_descendants":children,"descendants_truncated":delegations.len()>8}),
        };
        Ok(result)
    }

    pub(crate) fn delegated_archive_apply(
        &self,
        call: &ToolCall,
        request: &ArchiveApply,
        cancel: &AtomicBool,
    ) -> Result<Value> {
        let policy = crate::peers::allow_delegated_archive;
        let shown: Vec<_> = request
            .previews
            .iter()
            .map(|fence| self.review(&fence.session, |title, _| archive_row(fence, title)))
            .collect();
        let effect = format!(
            "Close only these exact idle directory sessions; keep their workspaces. Stale or ineligible sessions will be skipped. Review the entire batch before approving:\n{}",
            shown.join("\n"),
        );
        let source = self.approve_delegated(call, &effect, cancel, policy)?;
        let results: Vec<_> = request
            .previews
            .iter()
            .zip(&shown)
            .map(|(fence, shown)| {
                self.apply_archive_row(&source, cancel, (fence, shown)).unwrap_or_else(|error| {
                json!({"session":fence.session,"status":"refused","message":error.message})
            })
            })
            .collect();
        Ok(json!({"results":results}))
    }

    fn apply_archive_row(
        &self,
        source: &Source,
        cancel: &AtomicBool,
        (fence, shown): (&ArchiveFence, &str),
    ) -> Result<Value> {
        let applied = self.with_delegated_owner(
            source,
            cancel,
            (&fence.session, TargetGuard::Incarnation(&fence.incarnation)),
            crate::peers::allow_delegated_archive,
            |found| Ok(recorded_archive(source, fence, found).map(Applied::Done)),
            |target, owner| {
                // Archive and delete take lifecycle before inner. Never wait here.
                let _lifecycle = target
                    .lifecycle
                    .try_lock()
                    .map_err(|_| SessionError::conflict("target lifecycle is busy"))?;
                if owner.state.last_seq != fence.last_seq
                    || owner.controller_revision != fence.controller_revision
                {
                    return Err(SessionError::conflict("archive preview is stale"));
                }
                Self::unchanged(&owner, shown, |title, _| archive_row(fence, title))?;
                Self::eligible_for_delegated_archive(target, &owner)?;
                // Both owners stay locked from revalidation into the normal close
                // fence. Eligibility ensures settle_close will not wait for work
                // or discard any input. Release resources after dropping both locks.
                let archive = ev_protocol::ArchiveRequest {
                    keep_workspace: true,
                    expected_turn: Some(String::new()),
                    expected_incarnation: Some(fence.incarnation.clone()),
                    ..Default::default()
                };
                let result = target
                    .settle_close(owner, &source.session, Some(archive))
                    .and_then(|mut owner| {
                        target.append(&mut owner, "archive", "archive", json!({
                            "keep_workspace":true, "complete":true,
                            "delegated":{"session":source.session,"incarnation":source.incarnation,
                                "turn":source.turn,"preview_seq":fence.last_seq}
                        }), AppendClass::Finalization)?;
                        Ok(owner.state.last_seq)
                    });
                Ok(Applied::Closed(target.clone(), result))
            },
        )?;
        let (target, result) = match applied {
            Applied::Done(row) => return Ok(row),
            Applied::Closed(target, result) => (target, result),
        };
        let owner = lock(&target.inner);
        match result {
            Ok(seq) => {
                let cleanup = target
                    .release_closed(owner)
                    .err()
                    .map(|error| error.message);
                Ok(
                    json!({"session":fence.session,"status":"closed","seq":seq,"workspace":"kept","cleanup_error":cleanup}),
                )
            }
            Err(error) => {
                // Durability may have failed at either close or archive. Don't
                // repair automatically or tell the caller it was refused.
                let closed = owner.state.closed;
                if closed {
                    let _ = target.release_closed(owner);
                }
                Ok(
                    json!({"session":fence.session,"status":"uncertain","closed_observed":closed,"message":error.message}),
                )
            }
        }
    }

    fn eligible_for_delegated_archive(target: &Arc<Self>, owner: &Inner) -> Result<()> {
        check_loaded(owner)?;
        let state = &owner.state;
        if owner.ending() || owner.cascading || state.archive.is_some() || state.delete.is_some() {
            return Err(SessionError::closed());
        }
        crate::refuse_disabled_reclaim(state)?;
        if !owner.controller.is_empty() {
            return Err(SessionError::new(
                ErrorCode::NotController,
                "target has a controller",
            ));
        }
        if state.view.session.assistant.is_some() || state.view.session.parent.is_some() {
            return Err(SessionError::conflict(
                "archive supports only standalone non-assistant sessions",
            ));
        }
        if !state.view.delegations().is_empty()
            || !state.view.subagent_budget.reservations.is_empty()
        {
            return Err(SessionError::conflict(
                "descendants or reservations cannot be verified for delegated archive",
            ));
        }
        if state.has_pod()
            || state.session["workspace"].is_object()
            || state.session["volume"].is_object()
            || state.workspace_pending()
            || state.review.is_some()
        {
            return Err(SessionError::conflict(
                "workspace preservation is supported only for plain directories",
            ));
        }
        let terminal_idle = target
            .config
            .archive_terminal_idle
            .as_ref()
            .ok_or_else(|| SessionError::unavailable("terminal ownership cannot be verified"))?;
        if owner.cancel.is_some()
            || owner.saving
            || owner.forwarding
            || owner.preparing.is_some()
            || state.turn.is_some()
            || state.approval.is_some()
            || state.question.is_some()
            || !state.queue().is_empty()
            // between two turns of a goal nothing runs and nothing waits,
            // but unload and chapter rollover still call it unfinished.
            || state.view.goal.as_ref().is_some_and(|goal| goal.status == "working")
            || state.view.outstanding_questions().next().is_some()
            || owner.journal.pending()
            || target.running_shells() != 0
            || !terminal_idle(target)
        {
            return Err(SessionError::conflict(
                "target has unfinished work, waiting input, or active resources",
            ));
        }
        Ok(())
    }
}

fn loaded(manager: &Manager, id: &str) -> Result<Arc<Session>> {
    if manager.stopped.load(Ordering::Acquire) {
        return Err(SessionError::closed());
    }
    manager.loaded(id).ok_or_else(|| {
        SessionError::unavailable("target owner is not loaded; no recovery was attempted")
    })
}

fn archive_row(fence: &ArchiveFence, title: &str) -> String {
    format!(
        "{}, as of record {}",
        review::session(&fence.session, title),
        fence.last_seq
    )
}

enum Applied {
    /// Answered without writing: an earlier success, or nothing readable.
    Done(Value),
    Closed(Arc<Session>, Result<u64>),
}

fn recorded_archive(source: &Source, fence: &ArchiveFence, found: Recorded<'_>) -> Option<Value> {
    let journal = match found {
        Recorded::Unreadable(why) => {
            return Some(
                json!({"session":fence.session,"status":"uncertain","message":super::unreadable(&why)}),
            );
        }
        Recorded::Journal(journal) if journal.is(&fence.incarnation) => journal,
        Recorded::Journal(_) => return None,
    };
    records(journal.lines, &source.session)
        .find(|record| {
            let by = &record["archive"]["delegated"];
            record["type"] == "archive"
                && by["session"].as_str() == Some(&source.session)
                && by["incarnation"].as_str() == Some(&source.incarnation)
                && by["preview_seq"].as_u64() == Some(fence.last_seq)
        })
        .map(|record| {
            json!({"session":fence.session,"status":"closed","seq":record["seq"],"workspace":"kept","duplicate":true})
        })
}
