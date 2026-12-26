//! A bounded sample of already-loaded local child workers, not a liveness
//! guarantee or an admission fence. Never load or read a journal here.
use crate::{Inner, Manager, Result, Session, SessionError, valid_id};
use std::sync::{Arc, atomic::Ordering};

pub const MAX_LINKED_OBSERVATIONS: usize = 20;
// Like peer inspection, an unexpectedly long identity is not usable.
const MAX_CALL_BYTES: usize = 255;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkedStatus {
    Unknown,
    ObservedRunning,
    WaitingApproval,
    WaitingQuestion,
}

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub struct LinkedObservation<'a> {
    pub session: &'a str,
    pub status: LinkedStatus,
}

impl Manager {
    /// Sample only requested, current local nonterminal delegations. Each
    /// owner is inspected independently; no two mutexes are held together.
    pub fn observe_linked<'a>(
        &self,
        parent: &str,
        incarnation: &str,
        lineage: &str,
        children: &[&'a str],
    ) -> Result<Vec<LinkedObservation<'a>>> {
        self.observe_linked_after(parent, incarnation, lineage, children, || {})
    }

    pub(crate) fn observe_linked_after<'a>(
        &self,
        parent: &str,
        incarnation: &str,
        lineage: &str,
        children: &[&'a str],
        after_samples: impl FnOnce(),
    ) -> Result<Vec<LinkedObservation<'a>>> {
        if !valid_id(parent) || !valid_id(incarnation) || !valid_id(lineage) {
            return Err(SessionError::invalid(
                "invalid parent, incarnation or lineage",
            ));
        }
        if children.is_empty()
            || children.len() > MAX_LINKED_OBSERVATIONS
            || children
                .iter()
                .enumerate()
                .any(|(i, id)| !valid_id(id) || children[..i].contains(id))
        {
            return Err(SessionError::invalid(
                "expected 1–20 distinct child session ids",
            ));
        }
        let mut rows = children
            .iter()
            .map(|session| LinkedObservation {
                session,
                status: LinkedStatus::Unknown,
            })
            .collect::<Vec<_>>();
        let Some(owner) = self.try_loaded_for_observation(parent) else {
            return Ok(rows);
        };
        let calls = {
            let Ok(inner) = owner.inner.try_lock() else {
                return Ok(rows);
            };
            if !current_parent(&inner, parent, incarnation, lineage) {
                return Ok(rows);
            }
            children
                .iter()
                .map(|id| local_call(&inner, id).map(str::to_owned))
                .collect::<Vec<_>>()
        };
        for (row, call) in rows.iter_mut().zip(&calls) {
            let Some(call) = call else { continue };
            let Some(child) = self.try_loaded_for_observation(row.session) else {
                continue;
            };
            let Ok(inner) = child.inner.try_lock() else {
                continue;
            };
            row.status = child_status(&inner, parent, row.session, call);
        }
        after_samples();
        // A parent may have changed while its children were sampled. Check
        // the same owner and binding again; no stale parent gets a receipt.
        let current = self
            .try_loaded_for_observation(parent)
            .is_some_and(|current| Arc::ptr_eq(&owner, &current));
        if current
            && let Ok(inner) = owner.inner.try_lock()
            && current_parent(&inner, parent, incarnation, lineage)
        {
            for (row, call) in rows.iter_mut().zip(&calls) {
                if local_call(&inner, row.session) != call.as_deref() {
                    row.status = LinkedStatus::Unknown;
                }
            }
        } else {
            unknown(&mut rows);
        }
        // Verify registry identity after the final owner check as well.
        if !self
            .try_loaded_for_observation(parent)
            .is_some_and(|current| Arc::ptr_eq(&owner, &current))
        {
            unknown(&mut rows);
        }
        Ok(rows)
    }

    fn try_loaded_for_observation(&self, id: &str) -> Option<Arc<Session>> {
        if self.stopped.load(Ordering::Acquire) {
            return None;
        }
        self.sessions.try_lock().ok()?.get(id).cloned()
    }
}

fn unknown(rows: &mut [LinkedObservation<'_>]) {
    for row in rows {
        row.status = LinkedStatus::Unknown;
    }
}

fn healthy(owner: &Inner) -> bool {
    !owner.unloaded
        && !owner.ending()
        && owner.broken.is_none()
        && owner.opening_refusal.is_none()
        && owner.state.delete.is_none()
        && !owner.journal.pending()
}

fn current_parent(owner: &Inner, parent: &str, incarnation: &str, lineage: &str) -> bool {
    healthy(owner)
        && owner.state.view.session.id == parent
        && owner.state.view.session.incarnation.as_deref() == Some(incarnation)
        && owner.journal.lineage == lineage
}

fn local_call<'a>(owner: &'a Inner, child: &str) -> Option<&'a str> {
    let delegation = owner.state.view.delegation(child)?;
    (!delegation.terminal()
        && !delegation.stop_requested
        && delegation.machine.is_empty()
        && !delegation.call.is_empty()
        && delegation.call.len() <= MAX_CALL_BYTES)
        .then_some(delegation.call.as_str())
}

fn child_status(owner: &Inner, parent: &str, child: &str, call: &str) -> LinkedStatus {
    if !healthy(owner)
        || owner.state.view.session.id != child
        || owner
            .state
            .view
            .session
            .parent
            .as_ref()
            .is_none_or(|binding| {
                binding.session != parent || binding.call != call || !binding.machine.is_empty()
            })
        || owner.state.turn.is_none()
        || owner
            .cancel
            .as_ref()
            .is_none_or(|cancel| cancel.load(Ordering::Acquire))
    {
        return LinkedStatus::Unknown;
    }
    if owner.state.approval.is_some() {
        LinkedStatus::WaitingApproval
    } else if owner.state.question.is_some() {
        LinkedStatus::WaitingQuestion
    } else {
        LinkedStatus::ObservedRunning
    }
}
