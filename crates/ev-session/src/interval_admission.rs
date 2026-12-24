//! Admit the runs of interval schedules into the session they target.
//!
//! The schedule binds an occurrence to an input ID before the session sees
//! it, and the journal says whether that input was admitted. A binding is
//! given up only when the journal proves it was not.
use crate::input::{Admission, recorded};
use crate::{Arc, Input, Result, Session, SessionError, check_loaded, lock};
use ev_store::interval::{AdmissionReceipt, Binding, Record, Store};

/// Failure at either durable schedule storage or session admission.
#[derive(Debug)]
pub(crate) enum IntervalDispatchError {
    Store(ev_store::Error),
    Admission(SessionError),
    /// The session has a turn or queued input, so nothing was bound.
    Busy,
    EmptyAdmission,
}

impl From<ev_store::Error> for IntervalDispatchError {
    fn from(error: ev_store::Error) -> Self {
        Self::Store(error)
    }
}

impl From<SessionError> for IntervalDispatchError {
    fn from(error: SessionError) -> Self {
        Self::Admission(error)
    }
}

impl IntervalDispatchError {
    /// What a person is told about why a run was put off.
    pub(crate) fn reason(&self) -> String {
        match self {
            Self::Store(error) => error.to_string(),
            Self::Admission(error) => error.message.clone(),
            Self::Busy => "the session is not idle".into(),
            Self::EmptyAdmission => "the session admitted nothing".into(),
        }
    }
}

impl Session {
    /// Create a schedule this session's runs are granted to. The caller has
    /// authorized it. The session cannot close until it is stored.
    #[allow(clippy::too_many_arguments)]
    pub fn create_granted_interval(
        &self,
        store: &Store,
        incarnation: &str,
        first_due: i64,
        interval: i64,
        revision: u64,
        instruction: String,
        expires: i64,
        now: i64,
    ) -> ev_store::Result<()> {
        crate::schedules::check_manual_only(&lock(&self.inner).state.session)
            .map_err(|error| ev_store::Error::Conflict(error.message))?;
        store.create_granted(
            first_due,
            interval,
            revision,
            instruction,
            self.id(),
            incarnation.to_owned(),
            expires,
            now,
            || {
                let owner = lock(&self.inner);
                let refuse = |why: &str| Err(ev_store::Error::Conflict(why.into()));
                if check_loaded(&owner).is_err() || owner.ending() || owner.state.closed {
                    return refuse("the session is closed or closing");
                }
                if owner.state.view.session.incarnation.as_deref() != Some(incarnation) {
                    return refuse("the session changed; read its incarnation again");
                }
                Ok(owner)
            },
        )
    }

    /// Attempt one occurrence for an explicitly authorized target. Failures leave
    /// an existing binding intact so a later tick can reconcile it.
    pub(crate) fn tick_interval(
        self: &Arc<Self>,
        store: &Store,
        incarnation: &str,
        revision: u64,
        now: i64,
    ) -> std::result::Result<Admission, IntervalDispatchError> {
        crate::schedules::check_manual_only(&lock(&self.inner).state.session)
            .map_err(IntervalDispatchError::Admission)?;
        let mut record = read_schedule(store)?;
        if let Some(binding) = &record.bound
            && binding
                .occurrence
                .expires
                .is_some_and(|expiry| now >= expiry)
        {
            let guard = store.expired_binding_guard(binding, now)?;
            let input = self.interval_binding_input(binding)?;
            if binding.incarnation != incarnation {
                return Err(IntervalDispatchError::Admission(SessionError::conflict(
                    "the schedule targets another session",
                )));
            }
            let owner = lock(&self.inner);
            check_loaded(&owner)?;
            let receipt = recorded(&owner, &input, Some(&binding.incarnation), None)?;
            if receipt.is_none() && owner.journal.pending() {
                return Err(IntervalDispatchError::Admission(SessionError::unavailable(
                    "cannot reconcile expired binding with pending storage",
                )));
            }
            guard.complete(binding, receipt.as_ref().map(Admission::schedule_receipt))?;
            drop(owner);
            if let Some(receipt) = receipt {
                return Ok(receipt);
            }
            record = read_schedule(store)?;
        }
        let binding = if let Some(binding) = &record.bound {
            if binding.session != self.id() || binding.incarnation != incarnation {
                return Err(IntervalDispatchError::Admission(SessionError::conflict(
                    "the schedule targets another session",
                )));
            }
            if let Some(receipt) = self.recover_interval_binding(store, &record, binding)? {
                return Ok(receipt);
            }
            if self.busy() {
                self.release_unadmitted(store, binding, now)?;
                return Err(IntervalDispatchError::Busy);
            }
            binding.clone()
        } else {
            if record.interval.revision() != revision {
                return Err(ev_store::Error::Conflict("schedule revision changed".into()).into());
            }
            // before binding: a bound occurrence refuses every edit.
            if self.busy() {
                return Err(IntervalDispatchError::Busy);
            }
            // refused if the record changed since it was read.
            let (binding, _) = store.bind_granted(
                &record,
                now,
                crate::new_id(),
                self.id(),
                incarnation.to_owned(),
            )?;
            binding
        };
        self.dispatch_interval_binding(store, &binding, revision, now)
    }

    fn busy(&self) -> bool {
        let owner = lock(&self.inner);
        // an unwritten record may be this very input; submitting repairs it.
        !owner.journal.pending() && (owner.state.turn.is_some() || !owner.state.queue().is_empty())
    }

    /// Release a binding if this loaded owner proves it was not admitted.
    /// Answers false, keeping it, when that cannot be proved.
    pub(crate) fn release_unadmitted(
        &self,
        store: &Store,
        binding: &Binding,
        now: i64,
    ) -> std::result::Result<bool, IntervalDispatchError> {
        // the schedule lock first, as dispatch takes them.
        let guard = store.binding_guard(binding)?;
        let input = self.interval_binding_input(binding)?;
        let owner = lock(&self.inner);
        check_loaded(&owner)?;
        if owner.journal.pending()
            || recorded(&owner, &input, Some(&binding.incarnation), None)?.is_some()
        {
            return Ok(false);
        }
        guard.release(binding, now)?;
        Ok(true)
    }

    /// Dispatch one already-bound occurrence without rebinding it on failure.
    fn dispatch_interval_binding(
        self: &Arc<Self>,
        store: &Store,
        binding: &Binding,
        revision: u64,
        now: i64,
    ) -> std::result::Result<Admission, IntervalDispatchError> {
        let guard = store.dispatch_guard(binding, revision, now)?;
        let admission = self
            .submit_interval_binding(binding)?
            .ok_or(IntervalDispatchError::EmptyAdmission)?;
        guard.complete(binding, Some(admission.schedule_receipt()))?;
        Ok(admission)
    }

    /// Complete a binding only when its exact input is already recorded.
    fn recover_interval_binding(
        &self,
        store: &Store,
        record: &Record,
        binding: &Binding,
    ) -> std::result::Result<Option<Admission>, IntervalDispatchError> {
        let input = self.interval_binding_input(binding)?;
        let receipt = {
            let owner = lock(&self.inner);
            recorded(&owner, &input, Some(&binding.incarnation), None)?
        };
        if let Some(admission) = &receipt {
            store.complete(record, binding, admission.schedule_receipt())?;
        }
        Ok(receipt)
    }

    /// Submit the immutable payload of a durable interval binding, only to an
    /// idle session.
    fn submit_interval_binding(self: &Arc<Self>, binding: &Binding) -> Result<Option<Admission>> {
        self.submit_receipt_inner(
            "interval",
            self.interval_binding_input(binding)?,
            Some(binding.incarnation.as_str()).into(),
            true,
        )
    }

    fn interval_binding_input(&self, binding: &Binding) -> Result<Input> {
        if self.id() != binding.session {
            return Err(SessionError::conflict(
                "the schedule targets another session",
            ));
        }
        Ok(bound_input(binding))
    }
}

impl Admission {
    pub(crate) fn schedule_receipt(&self) -> AdmissionReceipt {
        AdmissionReceipt {
            seq: self.seq,
            lineage: Some(self.lineage.clone()),
        }
    }
}

fn read_schedule(store: &Store) -> std::result::Result<Record, IntervalDispatchError> {
    let missing = || ev_store::Error::Conflict("missing schedule".into());
    Ok(store.read()?.ok_or_else(missing)?)
}

pub(crate) fn bound_input(binding: &Binding) -> Input {
    Input {
        id: binding.input_id.clone(),
        text: binding.instruction.clone(),
        mode: "queue".into(),
        from: ev_protocol::INPUT_FROM_SCHEDULE.into(),
        schedule: binding.schedule.clone(),
        ..Input::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::schedules::Scheduled;
    use crate::tests::{input, wait};
    use crate::{ErrorCode, new_id};
    use ev_store::interval::Revision;

    fn bound(store: &Store) -> Option<Binding> {
        store.read().unwrap().unwrap().bound
    }

    #[test]
    fn stale_tick_does_not_bind_and_current_tick_succeeds() {
        let on = Scheduled::held();
        let store = on.schedule("schedule.json", 0, 60);
        let granted = store.read().unwrap();
        on.session
            .tick_interval(&store, &on.incarnation, 2, 0)
            .unwrap_err();
        assert_eq!(store.read().unwrap(), granted);
        on.session
            .tick_interval(&store, &on.incarnation, 1, 0)
            .unwrap();
        assert_eq!(bound(&store), None);
    }

    #[test]
    fn a_held_session_does_not_hold_back_a_scheduled_run() {
        let on = Scheduled::new();
        let store = on.schedule("schedule.json", 0, 120);
        // a viewer took control and went away without releasing it.
        on.session.claim("desk").unwrap();
        on.session
            .tick_interval(&store, &on.incarnation, 1, 0)
            .unwrap();
        assert_eq!(on.session.info()["controller"], "desk");
        assert_eq!(bound(&store), None);
        // the exemption is the server's scheduled input, not the name it uses.
        let mut other = input("other");
        other.mode = "queue".into();
        let refused = on.session.submit_receipt("interval", other, None);
        assert_eq!(refused.unwrap_err().code, ErrorCode::NotController);
    }

    #[test]
    fn a_busy_session_leaves_the_schedule_free_to_revise() {
        let on = Scheduled::held();
        let store = on.schedule("schedule.json", 0, 600);
        on.session
            .submit("desk", input("the person's own"))
            .unwrap();
        on.session
            .tick_interval(&store, &on.incarnation, 1, 0)
            .unwrap_err();
        assert_eq!(bound(&store), None);
        // a binding left by a crash is given back too, with its occurrence.
        on.bind(&store, 0);
        on.session
            .tick_interval(&store, &on.incarnation, 1, 0)
            .unwrap_err();
        let record = store.read().unwrap().unwrap();
        assert_eq!(record.bound, None);
        assert_eq!(record.interval.pending().unwrap().due, 0);
        let edit = Revision {
            revision: 1,
            first_due: 60,
            interval: 60,
            expires: 600,
            instruction: "new".into(),
        };
        store.revise(edit, 0).unwrap();
    }

    #[test]
    fn a_binding_is_admitted_once_and_only_as_it_was_bound() {
        let on = Scheduled::held();
        let session = &on.session;
        let store = on.schedule("schedule.json", 0, 60);
        let binding = on.bind(&store, 0);
        let conflicts = |change: &dyn Fn(&mut Binding)| {
            let mut other = binding.clone();
            change(&mut other);
            let refused = session.submit_interval_binding(&other);
            assert_eq!(refused.unwrap_err().code, ErrorCode::Conflict);
        };
        conflicts(&|other| other.session = new_id());
        conflicts(&|other| other.incarnation = new_id());

        // neither a stale revision nor a missing receipt gives the binding up.
        let record = store.read().unwrap().unwrap();
        session
            .dispatch_interval_binding(&store, &binding, 2, 0)
            .unwrap_err();
        let recover = || {
            let record = store.read().unwrap().unwrap();
            session.recover_interval_binding(&store, &record, &binding)
        };
        assert_eq!(recover().unwrap(), None);
        assert_eq!(bound(&store), Some(binding.clone()));

        // admitted, but not recorded with the schedule: a crash in between.
        let receipt = session.submit_interval_binding(&binding).unwrap();
        assert!(store.dispatch_guard(&binding, 1, 60).is_err());
        store.revoke(&record).unwrap();
        assert_eq!(recover().unwrap(), receipt);
        assert!(recover().is_err());
        assert_eq!(bound(&store), None);

        // while its turn runs, the same payload is a retry and no other is.
        wait(|| lock(&session.inner).state.turn.is_some());
        let retry = session.submit_interval_binding(&binding);
        assert_eq!(retry.unwrap(), receipt);
        conflicts(&|other| other.instruction = "different".into());
        conflicts(&|other| other.input_id = new_id());
    }

    #[test]
    fn a_binding_waits_out_a_target_that_cannot_answer_for_it() {
        let on = Scheduled::held();
        let session = &on.session;
        session.submit("desk", input("the person's own")).unwrap();
        let store = on.schedule("schedule.json", 0, 180);
        let tick = |incarnation: &str| session.tick_interval(&store, incarnation, 1, 60);
        assert!(matches!(
            tick(&on.incarnation),
            Err(IntervalDispatchError::Busy)
        ));
        let binding = on.bind(&store, 0);
        tick(&new_id()).unwrap_err();
        assert_eq!(bound(&store), Some(binding.clone()));
        lock(&session.inner).unloaded = true;
        tick(&on.incarnation).unwrap_err();
        {
            let mut owner = lock(&session.inner);
            owner.unloaded = false;
            assert!(!owner.journal.pending());
            owner.broken = Some(SessionError::unavailable("broken test storage"));
        }
        let error = tick(&on.incarnation).unwrap_err();
        assert_eq!(error.reason(), "broken test storage");
        lock(&session.inner).broken = None;
        assert_eq!(bound(&store), Some(binding));
        on.release();
        wait(|| lock(&session.inner).state.turn.is_none());
        tick(&on.incarnation).unwrap();
        assert_eq!(bound(&store), None);
    }
}
