//! Resolve a schedule's standing assistant without creating or repairing chapters.
use crate::input::{bound_input, check_resubmitted_input, recorded};
use crate::interval_runner::Tick;
use crate::{
    IntervalDispatchError as DispatchError, Manager, Result, Session, SessionError, check_loaded,
    journal::Journal, lock,
};
use ev_protocol::{Assistant, AuthoritativeState};
use ev_store::interval::{AdmissionReceipt, Binding, Record, Store};
use std::sync::Arc;

/// Upper bound on verified history a worker will traverse in one attempt.
const MAX_EDGES: usize = 64;

struct ClosedChapter {
    assistant: Assistant,
    incarnation: String,
    receipt: Option<AdmissionReceipt>,
}

impl Manager {
    /// Resolver and journal errors defer without allocating a new input ID.
    pub(crate) fn tick_assistant_interval(
        &self,
        store: &Store,
        now: i64,
    ) -> std::result::Result<Tick, DispatchError> {
        let Some(record) = store.read().map_err(DispatchError::Store)? else {
            return Ok(Tick::Retire);
        };
        let Some((old, old_incarnation, revision)) = record.active_target(now) else {
            let tick = self.reconcile_inactive(store, &record, now)?;
            return Ok(if tick == Tick::Retire && record.state(now) == "expired" {
                Tick::Expired
            } else {
                tick
            });
        };
        if record.interval.is_paused() {
            self.reconcile_inactive(store, &record, now)?;
            return Ok(Tick::Waiting);
        }
        // Avoid listing chapters on every poll of a schedule not yet due.
        if record.bound.is_none()
            && record.interval.pending().is_none()
            && record.interval.next_due().is_none_or(|due| now < due)
        {
            return Ok(Tick::Waiting);
        }
        let Some(current) = self
            .current_assistant_chapter()
            .map_err(DispatchError::Admission)?
        else {
            return Ok(Tick::PutOff("no open assistant chapter".into()));
        };
        let (id, incarnation, assistant) =
            observe_chapter(&current).map_err(DispatchError::Admission)?;
        if old != id {
            store
                .roll_target(
                    &record,
                    (&id, &incarnation),
                    now,
                    |old, old_incarnation, binding| {
                        self.verify_successor(assistant, old, old_incarnation, binding)
                            .map_err(|error| ev_store::Error::Conflict(error.message))
                    },
                )
                .map_err(DispatchError::Store)?;
            // Reload next tick, including the budget after receipt reconciliation.
            return Ok(Tick::Waiting);
        }
        if old_incarnation != incarnation {
            return Err(DispatchError::Admission(SessionError::conflict(
                "assistant incarnation changed",
            )));
        }
        current.tick_interval("interval", store, &incarnation, revision, now)?;
        Ok(Tick::Ran)
    }

    fn verify_successor(
        &self,
        mut next: Assistant,
        old: &str,
        incarnation: &str,
        binding: Option<&Binding>,
    ) -> Result<Option<AdmissionReceipt>> {
        for _ in 0..MAX_EDGES {
            let previous = next.previous.as_deref().ok_or_else(|| {
                SessionError::conflict("assistant chain does not reach schedule target")
            })?;
            let chapter = self.closed_chapter(previous, binding.filter(|_| previous == old))?;
            if chapter.assistant.chapter.checked_add(1) != Some(next.chapter) {
                return Err(SessionError::conflict(
                    "assistant chapter chain is discontinuous",
                ));
            }
            if previous == old {
                if chapter.incarnation != incarnation {
                    return Err(SessionError::conflict(
                        "historical assistant incarnation changed",
                    ));
                }
                return Ok(chapter.receipt);
            }
            next = chapter.assistant;
        }
        Err(SessionError::conflict(
            "assistant chapter chain exceeds the verification bound",
        ))
    }

    fn closed_chapter(&self, id: &str, binding: Option<&Binding>) -> Result<ClosedChapter> {
        crate::validate_id(id)?;
        if let Some(session) = self.loaded(id) {
            let owner = lock(&session.inner);
            check_loaded(&owner)?;
            let mut chapter = closed_identity(&owner.state, id)?;
            if owner.journal.pending() {
                return Err(SessionError::unavailable(
                    "historical assistant has pending storage",
                ));
            }
            if let Some(binding) = binding {
                chapter.receipt = recorded(
                    &owner,
                    &bound_input(binding),
                    Some(&binding.incarnation),
                    None,
                )?
                .map(|receipt| AdmissionReceipt {
                    seq: receipt.seq,
                    lineage: Some(receipt.lineage),
                });
            }
            return Ok(chapter);
        }
        let mut state = AuthoritativeState::default();
        let mut input = None;
        let expected = binding.map(bound_input);
        let needle =
            binding.map(|binding| memchr::memmem::Finder::new(binding.input_id.as_bytes()));
        // Do not recover, truncate, or trust a fold that omitted a torn tail.
        Journal::fold_complete(&self.path(id), |raw, line| {
            state.apply_text(raw, &line)?;
            if needle
                .as_ref()
                .is_some_and(|needle| needle.find(&line).is_some())
            {
                let event = crate::journal::decode(&line);
                if event["type"] == "input"
                    && event["input"]["id"].as_str()
                        == binding.map(|binding| binding.input_id.as_str())
                {
                    input = Some(event);
                }
            }
            Ok(())
        })?;
        let mut chapter = closed_identity(&state, id)?;
        if let Some(expected) = expected
            && let Some(seq) = state.view.input_source(&expected.id)
        {
            let event = input
                .filter(|event| event["seq"].as_u64() == Some(seq))
                .ok_or_else(|| {
                    SessionError::conflict("historical receipt does not match input source")
                })?;
            check_resubmitted_input(&event["input"], &expected, false)?;
            chapter.receipt = Some(AdmissionReceipt { seq, lineage: None });
        }
        Ok(chapter)
    }

    /// Settle a binding nothing will dispatch: record the admission the
    /// journal shows, or release one it proves never happened.
    fn reconcile_inactive(
        &self,
        store: &Store,
        record: &Record,
        now: i64,
    ) -> std::result::Result<Tick, DispatchError> {
        let Some(binding) = &record.bound else {
            return Ok(Tick::Retire);
        };
        let settled = if record.interval.is_paused() {
            Tick::Waiting
        } else {
            Tick::Retire
        };
        let session = match self.loaded(&binding.session) {
            Some(session) => Some(session),
            // an open chapter is not proof of anything until it is loaded,
            // as after a restart; a closed one is read from disk below.
            None => self
                .current_assistant_chapter()
                .map_err(DispatchError::Admission)?
                .filter(|chapter| chapter.id() == binding.session),
        };
        let receipt = if let Some(session) = &session {
            let owner = lock(&session.inner);
            check_loaded(&owner).map_err(DispatchError::Admission)?;
            recorded(
                &owner,
                &bound_input(binding),
                Some(&binding.incarnation),
                None,
            )
            .map_err(DispatchError::Admission)?
            .map(|receipt| AdmissionReceipt {
                seq: receipt.seq,
                lineage: Some(receipt.lineage),
            })
        } else {
            let chapter = self
                .closed_chapter(&binding.session, Some(binding))
                .map_err(DispatchError::Admission)?;
            if chapter.incarnation != binding.incarnation {
                return Err(DispatchError::Admission(SessionError::conflict(
                    "historical assistant incarnation changed",
                )));
            }
            chapter.receipt
        };
        if let Some(receipt) = receipt {
            store
                .complete(record, binding, receipt)
                .map_err(DispatchError::Store)?;
        } else if let Some(session) = &session {
            // an unresolved write keeps the binding for a later attempt.
            if !session.release_unadmitted(store, binding, now)? {
                return Ok(Tick::Waiting);
            }
        } else {
            // the closed journal is complete and can take no more input.
            store
                .binding_guard(binding)
                .and_then(|guard| guard.release(binding, now))
                .map_err(DispatchError::Store)?;
        }
        Ok(settled)
    }
}

fn observe_chapter(session: &Arc<Session>) -> Result<(String, String, Assistant)> {
    let owner = lock(&session.inner);
    check_loaded(&owner)?;
    if owner.ending() {
        return Err(SessionError::closed());
    }
    let view = &owner.state.view.session;
    let assistant = view
        .assistant
        .clone()
        .ok_or_else(|| SessionError::conflict("target is not the standing assistant"))?;
    let incarnation = view
        .incarnation
        .clone()
        .ok_or_else(|| SessionError::conflict("assistant incarnation is unavailable"))?;
    Ok((view.id.clone(), incarnation, assistant))
}

fn closed_identity(state: &AuthoritativeState, id: &str) -> Result<ClosedChapter> {
    let session = &state.view.session;
    if !state.closed || state.delete.is_some() || session.id != id {
        return Err(SessionError::conflict(
            "historical assistant is not durably closed",
        ));
    }
    let assistant = session
        .assistant
        .clone()
        .ok_or_else(|| SessionError::conflict("historical target is not an assistant chapter"))?;
    let incarnation = session
        .incarnation
        .clone()
        .ok_or_else(|| SessionError::conflict("historical assistant incarnation is unavailable"))?;
    Ok(ClosedChapter {
        assistant,
        incarnation,
        receipt: None,
    })
}
