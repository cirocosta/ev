//! Admit, publish, and repair durable session writes.

use crate::{
    AppendClass, Arc, Inner, Manager, Ordering, Result, Session, SessionError, Value,
    async_questions, check_loaded, durable_state, journal, json, lock, now,
    refuse_disabled_reclaim, text,
};

/// Why input queued behind a turn that a failed write stopped never runs.
const STORAGE_STOPPED: &str = "the session stopped after a storage failure";

#[derive(Clone, Copy, PartialEq, Eq)]
enum ReplayMode {
    JournalOnly,
    SettleWork,
    Background,
}

struct ReplayedRecords {
    opens_turn: bool,
    has_delegation: bool,
    unstarted_child: Option<String>,
    queued_input: Option<String>,
}

fn check_storage_replay(owner: &Inner) -> Result<()> {
    if owner.unloaded {
        return Err(SessionError::closed());
    }
    if owner.cancel.is_some() || owner.saving {
        return Err(SessionError::conflict(
            "the session is stopping after a storage failure; retry once it settles",
        ));
    }
    // retry can settle uncertain bytes, but cannot replace an untrusted fold.
    if owner.refold_failed {
        return check_loaded(owner);
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum GroupRefusal {
    KeepAdmittedPrefix,
    RejectGroup,
}

/// The records of a group that the state has applied and the journal not yet
/// written.
struct AdmittedGroup<'a> {
    /// Each record's type and the record.
    records: Vec<(&'a str, Arc<Value>)>,
    lines: Vec<bytes::Bytes>,
    /// Why the group ends before its last record, if it does.
    refused: Option<Unadmitted>,
}

/// Why a record did not join its group.
enum Unadmitted {
    /// It was refused before it changed the state.
    Refused(SessionError),
    /// Its transition failed, and may have changed the state.
    HalfApplied(SessionError),
}

impl Unadmitted {
    fn into_error(self) -> SessionError {
        match self {
            Self::Refused(error) | Self::HalfApplied(error) => error,
        }
    }
}

/// Apply a record that follows `before` bytes of its group, which count
/// against the size limit, and return its line.
fn admit(
    owner: &mut Inner,
    event: &Value,
    before: u64,
    class: AppendClass,
) -> std::result::Result<bytes::Bytes, Unadmitted> {
    let line = journal::encode(event).map_err(Unadmitted::Refused)?;
    owner
        .journal
        .check_capacity_after(before, line.len(), class)
        .map_err(Unadmitted::Refused)?;
    let prepared = owner
        .state
        .prepare_text(event, &line)
        .map_err(|error| Unadmitted::Refused(error.into()))?;
    owner
        .state
        .apply_prepared(prepared)
        .map_err(|error| Unadmitted::HalfApplied(error.into()))?;
    Ok(line)
}

impl Manager {
    /// End the work that failed writes stopped, in every loaded session.
    pub(crate) fn settle_stopped_work(&self) {
        let loaded: Vec<_> = lock(&self.sessions).values().cloned().collect();
        for session in loaded {
            session.settle_stopped_work();
        }
    }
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
        self.notify_published(owner, [kind]);
        Ok(())
    }
    /// Append the records one step admits back to back, with one write and
    /// one sync, as `append` would one by one: each is admitted against the
    /// state the ones before it leave, and nothing is published or acted
    /// on before the whole group is durable. A record that is refused ends
    /// the group: the ones before it are still written, and its error is
    /// returned. If the write is uncertain, the session holds the admitted
    /// records for repair and restores state to the durable records.
    pub(crate) fn append_group<'a>(
        &self,
        owner: &mut Inner,
        records: impl IntoIterator<Item = (&'a str, &'a str, Value), IntoIter: ExactSizeIterator>,
        class: AppendClass,
    ) -> Result<()> {
        self.append_group_with_policy(owner, records, class, GroupRefusal::KeepAdmittedPrefix)
    }

    /// Require admission of the whole group before starting its write.
    /// An admission refusal retains none of the group. An uncertain write
    /// still requires journal repair; this is not a crash-atomic transaction.
    pub(super) fn append_group_all<'a>(
        &self,
        owner: &mut Inner,
        records: impl IntoIterator<Item = (&'a str, &'a str, Value), IntoIter: ExactSizeIterator>,
        class: AppendClass,
    ) -> Result<()> {
        self.append_group_with_policy(owner, records, class, GroupRefusal::RejectGroup)
    }

    fn append_group_with_policy<'a>(
        &self,
        owner: &mut Inner,
        records: impl IntoIterator<Item = (&'a str, &'a str, Value), IntoIter: ExactSizeIterator>,
        class: AppendClass,
        on_refusal: GroupRefusal,
    ) -> Result<()> {
        let records = records.into_iter();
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
        let AdmittedGroup {
            records: admitted,
            lines,
            refused,
        } = Self::admit_group(owner, records, class);
        if admitted.is_empty()
            || (matches!(on_refusal, GroupRefusal::RejectGroup) && refused.is_some())
        {
            let refused = refused.expect("a refused record");
            let applied = !admitted.is_empty() || matches!(refused, Unadmitted::HalfApplied(_));
            let error = refused.into_error();
            if applied {
                Self::restore_durable(owner, &error);
            }
            return Err(error);
        }
        let lines = match owner.journal.append_lines(lines, class) {
            Ok(lines) => lines,
            Err(error) => {
                self.write_failed(owner, &error);
                if owner.journal.pending()
                    && admitted
                        .first()
                        .is_some_and(|(kind, _)| *kind == "turn.start")
                    && refused.is_some()
                {
                    owner.opening_refusal = refused.map(Unadmitted::into_error);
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
        self.notify_published(owner, admitted.iter().map(|(kind, _)| *kind));
        if let Some(Unadmitted::HalfApplied(error)) = &refused {
            Self::restore_durable(owner, error);
        }
        // after any restore: the summary kept is of the state that stands.
        self.keep_summary(owner);
        refused.map_or(Ok(()), |refused| Err(refused.into_error()))
    }
    /// Apply the records to the state in order, up to the first that it or
    /// the journal refuses.
    fn admit_group<'a>(
        owner: &mut Inner,
        records: impl ExactSizeIterator<Item = (&'a str, &'a str, Value)>,
        class: AppendClass,
    ) -> AdmittedGroup<'a> {
        let mut group = AdmittedGroup {
            records: Vec::with_capacity(records.len()),
            lines: Vec::with_capacity(records.len()),
            refused: None,
        };
        let mut bytes = 0;
        for (kind, payload, value) in records {
            let event = Self::next_event(owner, kind, payload, value);
            // later records are admitted against this one's transition, which
            // the owner's mutex hides until the group is durable.
            match admit(owner, &event, bytes, class) {
                Ok(line) => {
                    bytes += line.len() as u64;
                    group.lines.push(line);
                }
                Err(error) => {
                    group.refused = Some(error);
                    break;
                }
            }
            group.records.push((kind, event));
        }
        group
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
    /// Settle an uncertain blocking reply during a takeover request, without
    /// transferring control. Recovery can end the turn, so require an exact
    /// match for the first uncertain record.
    pub(super) fn repair_blocking_reply(
        &self,
        owner: &mut Inner,
        matches: impl FnOnce(&Value) -> bool,
    ) -> Result<()> {
        if owner.journal.pending_first().as_ref().is_some_and(matches) {
            return self.repair_storage(owner);
        }
        check_loaded(owner)
    }

    pub(crate) fn repair_storage(&self, owner: &mut Inner) -> Result<()> {
        self.repair_storage_in(owner, ReplayMode::SettleWork)
    }

    fn repair_storage_in(&self, owner: &mut Inner, mode: ReplayMode) -> Result<()> {
        // only an exact async question retry may settle its uncertain receipt.
        if owner
            .journal
            .pending_first()
            .is_some_and(|event| async_questions::as_operation(&event).is_some())
        {
            return check_loaded(owner);
        }
        self.repair_storage_pending(owner, mode)
    }

    /// End what a failed write stopped, once writes succeed again. Only a
    /// person's next message would otherwise, and a subagent gets none: its
    /// parent would wait for good. Only a recovered child report may wake
    /// an idle parent. A refused client request waits for its sender.
    fn settle_stopped_work(&self) {
        // a busy session is not one of these.
        let Ok(mut owner) = self.inner.try_lock() else {
            return;
        };
        if !owner.needs_storage_repair()
            || owner.cancel.is_some()
            || owner.ending()
            || owner.cascading
        {
            return;
        }
        if owner.state.turn.is_none()
            && owner.storage_stop.is_none()
            && !owner
                .journal
                .pending_first()
                .is_some_and(|event| matches!(text(&event, "type"), "turn.start" | "delegation"))
        {
            return;
        }
        // A second failure leaves the remaining work for the next pass.
        let _ = self.repair_storage_in(&mut owner, ReplayMode::Background);
    }

    /// Repair a broken journal only for a matching async operation retry.
    pub(super) fn repair_async_operation(
        &self,
        owner: &mut Inner,
        matches: impl FnOnce(&ev_protocol::async_question::Operation) -> bool,
    ) -> Result<()> {
        if !owner
            .journal
            .pending_first()
            .as_ref()
            .and_then(async_questions::as_operation)
            .is_some_and(|op| matches(&op))
        {
            return Err(check_loaded(owner).expect_err("broken session"));
        }
        self.repair_storage_pending(owner, ReplayMode::SettleWork)
    }

    fn repair_storage_pending(&self, owner: &mut Inner, mode: ReplayMode) -> Result<()> {
        self.replay_and_settle(owner, mode)?;
        // last: a write that fails here must not keep a queued input waiting.
        self.record_shell_ends(owner)
    }

    fn replay_and_settle(&self, owner: &mut Inner, mode: ReplayMode) -> Result<()> {
        check_storage_replay(owner)?;
        let broken = owner.broken.is_some();
        let ReplayedRecords {
            opens_turn,
            has_delegation,
            unstarted_child,
            queued_input,
        } = self.replay_records(owner, mode)?;
        if let Some(child) = &unstarted_child {
            // A failed start never reached the launcher. Do not leave a
            // phantom child or dispatch new work from the background pass.
            self.append(
                owner,
                "delegation",
                "delegation",
                json!({"action":"update","child":child,"status":"error","text":"storage failed before the subagent could start"}),
                AppendClass::Finalization,
            )?;
        }
        if broken || has_delegation {
            self.enable_remote_refill();
        }
        // Only a foreground retry may run a fully admitted opening.
        if opens_turn
            && owner.storage_stop.is_none()
            && owner.opening_refusal.is_none()
            && let Some(id) = owner.state.turn.clone()
            && !owner.ending()
            && !owner.cascading
            && !owner.saving
            && let Some(session) = self.me.upgrade()
        {
            session.run_turn(owner, id);
            return Ok(());
        }
        if owner.state.turn.is_some() {
            let cause = owner
                .opening_refusal
                .as_ref()
                .map(|error| &error.message)
                .or(owner.storage_stop.as_ref())
                .cloned();
            self.end_turn(
                owner,
                owner.recovery_usage,
                Some(cause.as_deref().unwrap_or("session storage failed")),
                owner.interrupted,
            )?;
        }
        // An earlier write in end_turn can fail again before usage is durable.
        owner.recovery_usage = ev_protocol::model::Usage::default();
        owner.opening_refusal = None;
        if owner.storage_stop.is_some() {
            self.discard_interrupted(owner, STORAGE_STOPPED)?;
            owner.storage_stop = None;
            return Ok(());
        }
        let queue = owner.state.queue();
        let admitted =
            queued_input.is_some_and(|input| queue.iter().any(|queued| queued.id == input));
        // A remote observer exits when it sees the replayed report. Wake
        // the idle parent here without also admitting unrelated input.
        let reported = has_delegation
            && unstarted_child.is_none()
            && queue.is_empty()
            && Self::has_delegation_result(owner);
        if (admitted || reported)
            && let Some(session) = self.me.upgrade()
        {
            session.start_turn_locked(owner);
        }
        Ok(())
    }

    /// Publish the repaired journal without settling turns, inputs, or launches.
    /// Callers must check whether the pending records belong to their operation.
    pub(super) fn replay_journal_only(&self, owner: &mut Inner) -> Result<()> {
        check_storage_replay(owner)?;
        self.replay_records(owner, ReplayMode::JournalOnly)?;
        if owner.state.turn.is_none() {
            owner.recovery_usage = ev_protocol::model::Usage::default();
        }
        self.record_shell_ends(owner)
    }

    fn replay_records(&self, owner: &mut Inner, mode: ReplayMode) -> Result<ReplayedRecords> {
        let interrupted_turn = owner.state.turn.is_some() && owner.opening_refusal.is_none();
        // a group repairs as a unit: all of its records, then each applied
        // and published in order.
        if owner.journal.pending() {
            // HTTP followers must reconnect before receiving the repaired suffix.
            lock(&self.subscribers)
                .senders
                .retain(|_, subscriber| !subscriber.lag.passive);
            self.listing_changed();
        }
        let mut retried = owner.journal.retry()?.peekable();
        // a shell receipt is not model work, even when it is the only
        // admitted record of a refused opening.
        let queued_input = match (mode, retried.len()) {
            (ReplayMode::SettleWork, 1) => retried.peek().and_then(|(event, _)| {
                if text(event, "type") == "input"
                    && text(&event["input"], "from") != ev_protocol::INPUT_FROM_HUMAN_SHELL
                {
                    Some(text(&event["input"], "id").to_owned())
                } else {
                    async_questions::as_operation(event).and_then(|op| op.input)
                }
            }),
            _ => None,
        };
        let changed = retried.len() != 0;
        let mut callbacks = self
            .config
            .changed
            .as_ref()
            .map(|_| Vec::with_capacity(retried.len()));
        let mut opens_turn = false;
        let mut has_delegation = false;
        let mut unstarted_child = None;
        for (index, (event, line)) in retried.enumerate() {
            owner.state.apply_line(&event, &line)?;
            let kind = text(&event, "type");
            if kind == "message" && text(&event["message"], "role") == "assistant" {
                owner.partial.clear();
            }
            opens_turn |= index == 0 && kind == "turn.start";
            if kind == "delegation" {
                has_delegation = true;
                let intent = &event["delegation"];
                if text(intent, "action") == "start"
                    && (interrupted_turn
                        || mode == ReplayMode::Background
                        || text(intent, "machine").is_empty())
                {
                    unstarted_child = Some(text(intent, "child").to_owned());
                }
            }
            if let Some(callbacks) = &mut callbacks {
                callbacks.push(Arc::clone(&event));
            }
            self.publish(owner, event, line);
        }
        if changed {
            self.summary_changed();
            self.notify_published(
                owner,
                callbacks.iter().flatten().map(|event| text(event, "type")),
            );
        }
        if opens_turn {
            owner.interrupted = false;
        }
        // Until the opening is durable a foreground retry can still run it.
        // A journal-only retry must remember the worker it could not finish.
        if let Some(error) = owner.broken.take()
            && (interrupted_turn || (opens_turn && mode == ReplayMode::Background))
        {
            owner.storage_stop.get_or_insert(error.message);
        }
        Ok(ReplayedRecords {
            opens_turn,
            has_delegation,
            unstarted_child,
            queued_input,
        })
    }

    /// Record the ends of shells that the failed journal did not take, so
    /// that none shows as running for good. One that is refused is kept.
    fn record_shell_ends(&self, owner: &mut Inner) -> Result<()> {
        let mut ends = std::mem::take(&mut owner.shell_ends).into_iter();
        while let Some(end) = ends.next() {
            let running = owner
                .state
                .view
                .shell_processes
                .get(&end.id)
                .is_some_and(|shell| shell.end.is_none());
            if !running {
                continue;
            }
            if let Err(error) = self.append(
                owner,
                ev_protocol::TYPE_SHELL_LIFECYCLE,
                "shell_lifecycle",
                json!(end),
                AppendClass::ArchiveReplayableFinalization,
            ) {
                if !owner.journal.pending() {
                    // A refusal before the write leaves no pending record
                    // to fence the session. Keep that evidence and the fence.
                    owner.shell_ends.push(end);
                    owner.broken.get_or_insert_with(|| error.clone());
                    self.cancel_work(owner);
                }
                owner.shell_ends.extend(ends);
                return Err(error);
            }
        }
        Ok(())
    }

    /// Notify only after the entire durable batch has been published.
    fn notify_published<'a>(&self, owner: &Inner, kinds: impl IntoIterator<Item = &'a str>) {
        self.changed.notify_all();
        self.touch_follower();
        if let Some(callback) = &self.config.changed {
            for kind in kinds {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    callback(text(&owner.state.session, "id"), kind);
                }));
            }
        }
    }
}
