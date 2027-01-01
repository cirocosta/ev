//! Resolve the session a schedule's next run goes to, without creating or
//! repairing one. A schedule stays with its session. The assistant is the
//! exception, as its conversation goes on in the next chapter.
use crate::assistant::is_standing;
use crate::input::{check_resubmitted_input, recorded};
use crate::interval_admission::bound_input;
use crate::interval_runner::Tick;
use crate::{
    Admission, ErrorCode, IntervalDispatchError as DispatchError, Manager, Result, Session,
    SessionError, check_loaded, journal::Journal, lock, text,
};
use ev_protocol::{Assistant, AuthoritativeState};
use ev_store::interval::{AdmissionReceipt, Binding, Record, Store};
use std::sync::Arc;

/// Upper bound on verified history a worker will traverse in one attempt.
const MAX_EDGES: usize = 64;

struct ClosedTarget {
    /// The chapter it is, when it was the assistant.
    assistant: Option<Assistant>,
    incarnation: String,
    receipt: Option<AdmissionReceipt>,
}

impl Manager {
    /// Try the schedule at `now`. Resolver and journal errors defer without
    /// allocating a new input ID.
    pub(crate) fn tick_schedule(
        &self,
        store: &Store,
        now: i64,
    ) -> std::result::Result<Tick, DispatchError> {
        let Some(record) = store.read()? else {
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
        let paused = record.interval.is_paused();
        let nothing_due = record.interval.pending().is_none()
            && record.interval.next_due().is_none_or(|due| now < due);
        let idle = || {
            // a run bound before the pause may still have to be settled.
            self.reconcile_inactive(store, &record, now)?;
            Ok(Tick::Waiting)
        };
        let rests = paused || (record.bound.is_none() && nothing_due);
        // Most polls find nothing to do. An open session in memory needs no
        // look at its file, and another one a look at the file's metadata.
        if rests && self.loaded(old).is_some_and(|session| !session.is_closed()) {
            return idle();
        }
        let row = match self.listed(old) {
            Ok(row) => row,
            Err(error) if error.code == ErrorCode::NotFound => {
                store.end(&record, "its session was deleted")?;
                return Ok(Tick::Retire);
            }
            Err(error) => return Err(error.into()),
        };
        crate::schedules::check_manual_only(&row)?;
        let assistant = is_standing(&row);
        if !assistant && text(&row, "status") == "closed" {
            return self.end_schedule(store, &record, now);
        }
        if rests {
            return idle();
        }
        if !assistant {
            let session = self.get(old)?;
            if session.is_closed() {
                return self.end_schedule(store, &record, now);
            }
            session.tick_interval(store, old_incarnation, revision, now)?;
            return Ok(Tick::Ran);
        }
        let Some(current) = self.current_assistant_chapter()? else {
            return Ok(Tick::PutOff("no open assistant chapter".into()));
        };
        let (id, incarnation, assistant) = observe_chapter(&current)?;
        if old != id {
            store.roll_target(
                &record,
                (&id, &incarnation),
                now,
                |old, old_incarnation, binding| {
                    self.verify_successor(assistant, old, old_incarnation, binding)
                        .map_err(|error| ev_store::Error::Conflict(error.message))
                },
            )?;
            // Reload next tick, including the budget after receipt reconciliation.
            return Ok(Tick::Waiting);
        }
        if old_incarnation != incarnation {
            return Err(DispatchError::Admission(SessionError::conflict(
                "assistant incarnation changed",
            )));
        }
        current.tick_interval(store, &incarnation, revision, now)?;
        Ok(Tick::Ran)
    }

    /// End the schedule of an archived session, once a run its journal may
    /// already hold is settled.
    fn end_schedule(
        &self,
        store: &Store,
        record: &Record,
        now: i64,
    ) -> std::result::Result<Tick, DispatchError> {
        if record.bound.is_some() {
            self.reconcile_inactive(store, record, now)?;
            return Ok(Tick::Waiting);
        }
        store.end(record, "its session was archived")?;
        Ok(Tick::Retire)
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
            let chapter = self.closed_target(previous, binding.filter(|_| previous == old))?;
            let assistant = chapter.assistant.ok_or_else(|| {
                SessionError::conflict("historical target is not an assistant chapter")
            })?;
            if assistant.owner != next.owner
                || assistant.chapter.checked_add(1) != Some(next.chapter)
            {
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
            next = assistant;
        }
        Err(SessionError::conflict(
            "assistant chapter chain exceeds the verification bound",
        ))
    }

    fn closed_target(&self, id: &str, binding: Option<&Binding>) -> Result<ClosedTarget> {
        crate::validate_id(id)?;
        if let Some(session) = self.loaded(id) {
            let owner = lock(&session.inner);
            check_loaded(&owner)?;
            let mut chapter = closed_identity(&owner.state, id)?;
            if owner.journal.pending() {
                return Err(SessionError::unavailable(
                    "the closed session has pending storage",
                ));
            }
            if let Some(binding) = binding {
                chapter.receipt = recorded(
                    &owner,
                    &bound_input(binding),
                    Some(&binding.incarnation),
                    None,
                )?
                .as_ref()
                .map(Admission::schedule_receipt);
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
            // an open session is not proof of anything until it is loaded,
            // as after a restart; a closed one is read from disk below.
            None if text(&*self.listed(&binding.session)?, "status") != "closed" => {
                Some(self.get(&binding.session)?)
            }
            None => None,
        };
        let receipt = if let Some(session) = &session {
            let owner = lock(&session.inner);
            check_loaded(&owner)?;
            recorded(
                &owner,
                &bound_input(binding),
                Some(&binding.incarnation),
                None,
            )?
            .as_ref()
            .map(Admission::schedule_receipt)
        } else {
            let closed = self.closed_target(&binding.session, Some(binding))?;
            if closed.incarnation != binding.incarnation {
                return Err(DispatchError::Admission(SessionError::conflict(
                    "the closed session's incarnation changed",
                )));
            }
            closed.receipt
        };
        if let Some(receipt) = receipt {
            store.complete(record, binding, receipt)?;
        } else if let Some(session) = &session {
            // an unresolved write keeps the binding for a later attempt.
            if !session.release_unadmitted(store, binding, now)? {
                return Ok(Tick::Waiting);
            }
        } else {
            // the closed journal is complete and can take no more input.
            store
                .binding_guard(binding)
                .and_then(|guard| guard.release(binding, now))?;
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
        .filter(|chapter| chapter.owner.is_default())
        .ok_or_else(|| SessionError::conflict("target is not the standing assistant"))?;
    let incarnation = view
        .incarnation
        .clone()
        .ok_or_else(|| SessionError::conflict("assistant incarnation is unavailable"))?;
    Ok((view.id.clone(), incarnation, assistant))
}

fn closed_identity(state: &AuthoritativeState, id: &str) -> Result<ClosedTarget> {
    let session = &state.view.session;
    if !state.closed || state.delete.is_some() || session.id != id {
        return Err(SessionError::conflict("the session is not durably closed"));
    }
    let incarnation = session
        .incarnation
        .clone()
        .ok_or_else(|| SessionError::conflict("the session's incarnation is unavailable"))?;
    Ok(ClosedTarget {
        assistant: session.assistant.clone(),
        incarnation,
        receipt: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::schedules::{Scheduled, creation};
    use crate::tests::wait;

    /// A timer in an ordinary session, due at 10 and valid until 1000.
    fn timer(on: &Scheduled) -> Store {
        let store = Store::open(on.root.join("timer.json"));
        on.session
            .create_granted_interval(
                &store,
                creation(&on.session.id(), &on.incarnation, 10, 0, "check", 1000),
                0,
            )
            .unwrap();
        store
    }

    fn admitted(store: &Store) -> u32 {
        store.read().unwrap().unwrap().budget.admitted
    }

    #[test]
    fn a_timer_in_an_ordinary_session_waits_for_it_and_runs_there_once() {
        let on = Scheduled::held();
        let store = timer(&on);
        assert_eq!(on.manager.tick_schedule(&store, 9).unwrap(), Tick::Waiting);
        on.session
            .submit("desk", crate::tests::input("the person's own"))
            .unwrap();
        let busy = on.manager.tick_schedule(&store, 10);
        assert!(matches!(busy, Err(DispatchError::Busy)));
        on.release();
        wait(|| lock(&on.session.inner).state.turn.is_none());
        assert_eq!(on.manager.tick_schedule(&store, 500).unwrap(), Tick::Ran);
        let record = store.read().unwrap().unwrap();
        assert_eq!(record.history[0].session, on.session.id());
        assert_eq!(record.state(500), "done");
        assert_eq!(on.manager.tick_schedule(&store, 501).unwrap(), Tick::Retire);
        assert_eq!(admitted(&store), 1);
    }

    #[test]
    fn a_timer_due_while_the_server_was_down_runs_after_the_restart() {
        let on = Scheduled::new();
        let store = timer(&on);
        let id = on.session.id();
        let mut config = crate::Config::clone(&on.manager.config);
        // a new manager starts services of its own.
        config.bugs = None;
        on.manager.shutdown().unwrap();
        let reopened = Manager::open(config).unwrap();
        assert!(reopened.loaded(&id).is_none());
        assert_eq!(reopened.tick_schedule(&store, 700).unwrap(), Tick::Ran);
        assert_eq!(admitted(&store), 1);
        reopened.shutdown().unwrap();
    }

    #[test]
    fn an_archived_session_ends_its_schedule_before_it_is_due() {
        let on = Scheduled::new();
        let store = timer(&on);
        on.session.close("desk").unwrap();
        assert_eq!(on.manager.tick_schedule(&store, 1).unwrap(), Tick::Retire);
        let record = store.read().unwrap().unwrap();
        assert_eq!(record.ended(), Some("its session was archived"));
        assert_eq!(record.budget.admitted, 0);
        // a new one is refused with the reason.
        let other = Store::open(on.root.join("other.json"));
        let refused = on.session.create_granted_interval(
            &other,
            creation(&on.session.id(), &on.incarnation, 10, 0, "check", 1000),
            0,
        );
        assert!(refused.unwrap_err().to_string().contains("closed"));
    }

    #[test]
    fn an_archived_session_ends_its_paused_ticker() {
        let on = Scheduled::new();
        let store = Store::open(on.root.join("ticker.json"));
        on.session
            .create_granted_interval(
                &store,
                creation(&on.session.id(), &on.incarnation, 10, 60, "check", 1000),
                0,
            )
            .unwrap();
        let record = store.read().unwrap().unwrap();
        store.set_paused(&record, 1, true, 0).unwrap();
        on.session.close("desk").unwrap();
        assert_eq!(on.manager.tick_schedule(&store, 1).unwrap(), Tick::Retire);
        assert!(store.read().unwrap().unwrap().ended().is_some());
    }

    #[test]
    fn an_archive_after_binding_settles_the_run_before_it_ends_the_schedule() {
        let on = Scheduled::new();
        let store = timer(&on);
        on.bind(&store, 10);
        on.session.close("desk").unwrap();
        assert_eq!(on.manager.tick_schedule(&store, 10).unwrap(), Tick::Waiting);
        assert_eq!(store.read().unwrap().unwrap().bound, None);
        assert_eq!(on.manager.tick_schedule(&store, 11).unwrap(), Tick::Retire);
        assert!(store.read().unwrap().unwrap().ended().is_some());
    }

    #[test]
    fn a_deleted_session_ends_its_schedule() {
        let on = Scheduled::new();
        let store = timer(&on);
        on.session.close("desk").unwrap();
        on.manager.delete(&on.session.id()).unwrap();
        assert_eq!(on.manager.tick_schedule(&store, 1).unwrap(), Tick::Retire);
        assert_eq!(
            store.read().unwrap().unwrap().ended(),
            Some("its session was deleted")
        );
    }
}
