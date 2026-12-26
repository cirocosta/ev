//! Admit and publish durable session writes, including grouped writes.

use crate::{
    AppendClass, Arc, Inner, Ordering, Result, Session, SessionError, Value, check_loaded,
    durable_state, journal, json, lock, now, refuse_disabled_reclaim, text,
};

#[derive(Clone, Copy)]
enum GroupRefusal {
    KeepAdmittedPrefix,
    RejectGroup,
}

impl Session {
    /// Refuse a write to a broken or unloaded session, and mark it active.
    pub(super) fn admit_append(&self, owner: &mut Inner) -> Result<()> {
        refuse_disabled_reclaim(&owner.state)?;
        check_loaded(owner)?;
        lock(&self.subscribers).active = std::time::Instant::now();
        Ok(())
    }
    /// The record after the state's last: a `kind` event carrying `value`
    /// under `payload`, unless `payload` is empty.
    pub(super) fn next_event(owner: &Inner, kind: &str, payload: &str, value: Value) -> Arc<Value> {
        let mut event = json!({"seq":owner.state.last_seq+1,"time":now(),"type":kind});
        if !payload.is_empty() {
            event[payload] = value;
        }
        Arc::new(event)
    }
    pub(super) fn append(
        &self,
        owner: &mut Inner,
        kind: &str,
        payload: &str,
        value: Value,
        class: AppendClass,
    ) -> Result<()> {
        self.admit_append(owner)?;
        self.keep_summary(owner);
        // the journal, the retained messages, and subscribers share one value.
        let event = Self::next_event(owner, kind, payload, value);
        let encoded = owner.journal.encode_checked(&event, class)?;
        let line = encoded.line().clone();
        let prepared = owner.state.prepare_text(&event, &line)?;
        let line = match owner.journal.append_encoded(encoded) {
            Ok(line) => line,
            Err(error) => {
                self.write_failed(owner, &error);
                return Err(error);
            }
        };
        owner.state.apply_prepared(prepared)?;
        self.summary_changed();
        self.publish(owner, event, line);
        self.keep_summary(owner);
        self.changed.notify_all();
        self.touch_follower();
        self.notify_changed(owner, kind);
        Ok(())
    }
    /// Append the records one step admits back to back, with one write and
    /// one sync, as `append` would one by one: each is admitted against the
    /// state the ones before it leave, and nothing is published or acted
    /// on before the whole group is durable. A record that is refused ends
    /// the group: the ones before it are still written, and its error is
    /// returned. If the write is uncertain, the session holds the admitted
    /// records for repair and restores state to the durable records.
    pub(crate) fn append_group(
        &self,
        owner: &mut Inner,
        records: Vec<(&str, &str, Value)>,
        class: AppendClass,
    ) -> Result<()> {
        self.append_group_with_policy(owner, records, class, GroupRefusal::KeepAdmittedPrefix)
    }

    /// Require admission of the whole group before starting its write.
    /// An admission refusal retains none of the group. An uncertain write
    /// still requires journal repair; this is not a crash-atomic transaction.
    pub(super) fn append_group_all(
        &self,
        owner: &mut Inner,
        records: Vec<(&str, &str, Value)>,
        class: AppendClass,
    ) -> Result<()> {
        self.append_group_with_policy(owner, records, class, GroupRefusal::RejectGroup)
    }

    fn append_group_with_policy(
        &self,
        owner: &mut Inner,
        records: Vec<(&str, &str, Value)>,
        class: AppendClass,
        on_refusal: GroupRefusal,
    ) -> Result<()> {
        if records.len() < 2 {
            for (kind, payload, value) in records {
                self.append(owner, kind, payload, value, class)?;
            }
            return Ok(());
        }
        self.admit_append(owner)?;
        // before the group applies: the state stays hidden until it is
        // durable.
        self.keep_summary(owner);
        let mut admitted = Vec::with_capacity(records.len());
        let mut encoded = Vec::with_capacity(records.len());
        let mut before = 0;
        let mut refused = None;
        // a transition that failed after admission may have changed state.
        let mut damaged = false;
        for (kind, payload, value) in records {
            let event = Self::next_event(owner, kind, payload, value);
            // the group's own bytes count against the size limit.
            let line = match journal::encode(&event) {
                Ok(line) => line,
                Err(error) => {
                    refused = Some(error);
                    break;
                }
            };
            if let Err(error) = owner
                .journal
                .check_capacity_after(before, line.len(), class)
            {
                refused = Some(error);
                break;
            }
            let prepared = match owner.state.prepare_text(&event, &line) {
                Ok(prepared) => prepared,
                Err(error) => {
                    refused = Some(error.into());
                    break;
                }
            };
            // later records are admitted against this one's transition, which
            // the owner's mutex hides until the group is durable.
            if let Err(error) = owner.state.apply_prepared(prepared) {
                refused = Some(error.into());
                damaged = true;
                break;
            }
            before += line.len() as u64;
            encoded.push(line);
            admitted.push((kind, event));
        }
        if matches!(on_refusal, GroupRefusal::RejectGroup)
            && let Some(error) = refused.take()
        {
            if damaged || !admitted.is_empty() {
                Self::restore_durable(owner, &error);
            }
            return Err(error);
        }
        if admitted.is_empty() {
            let refused = refused.expect("a refused record");
            if damaged {
                Self::restore_durable(owner, &refused);
            }
            return Err(refused);
        }
        let lines = match owner.journal.append_lines(encoded, class) {
            Ok(lines) => lines,
            Err(error) => {
                self.write_failed(owner, &error);
                if owner.journal.pending()
                    && admitted
                        .first()
                        .is_some_and(|(kind, _)| *kind == "turn.start")
                    && refused.is_some()
                {
                    owner.opening_refusal = refused;
                }
                // the state again holds only durable records; repair applies
                // the group once it is.
                Self::restore_durable(owner, &error);
                return Err(error);
            }
        };
        self.summary_changed();
        for ((_, event), line) in admitted.iter().zip(lines) {
            self.publish(owner, Arc::clone(event), line);
        }
        self.changed.notify_all();
        self.touch_follower();
        for (kind, _) in &admitted {
            self.notify_changed(owner, kind);
        }
        let refused = refused.map_or(Ok(()), Err);
        if damaged && let Err(error) = &refused {
            Self::restore_durable(owner, error);
        }
        // after any restore: the summary kept is of the state that stands.
        self.keep_summary(owner);
        refused
    }
    /// Return the state to the journal's durable records. If they do not
    /// fold, the state stays ahead of them, so the session stays fenced
    /// with `cause`.
    pub(super) fn restore_durable(owner: &mut Inner, cause: &SessionError) {
        match durable_state(&owner.journal) {
            Ok(state) => {
                owner.state = state;
                owner.refold_failed = false;
            }
            Err(error) => {
                eprintln!("ev: rebuilding a session's state after a failed write: {error}");
                owner.refold_failed = true;
                owner.broken.get_or_insert_with(|| cause.clone());
            }
        }
    }
    /// Fence the session after a write that may have reached the file.
    fn write_failed(&self, owner: &mut Inner, error: &SessionError) {
        if owner.journal.pending() {
            owner.broken = Some(error.clone());
            if let Some(cancel) = &owner.cancel {
                cancel.store(true, Ordering::Release);
            }
            // waits for a decision or an answer end on a break.
            self.changed.notify_all();
            self.wake_tools();
        }
    }
    pub(super) fn notify_changed(&self, owner: &Inner, kind: &str) {
        if let Some(callback) = &self.config.changed {
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                callback(text(&owner.state.session, "id"), kind);
            }));
        }
    }
}
