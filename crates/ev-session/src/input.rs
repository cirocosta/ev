//! Session input admission and durable retry identity.
use crate::journal::AppendClass;
use crate::{
    Arc, ErrorCode, Inner, Input, Result, Session, SessionError, Value, check_loaded, json, lock,
    remote_children, text, validate_id, voice,
};
use ev_protocol::command::{InputStatus, SubmitOptions};

/// Failure at either durable schedule storage or session admission.
#[derive(Debug)]
pub enum IntervalDispatchError {
    Store(ev_store::Error),
    Admission(SessionError),
    /// The session has a turn or queued input, so nothing was bound.
    Busy,
    EmptyAdmission,
    /// The input was admitted, but clearing its durable binding failed.
    Cleanup {
        admission: Admission,
        error: ev_store::Error,
    },
}

impl IntervalDispatchError {
    /// What a person is told about why a run was put off.
    pub(crate) fn reason(&self) -> String {
        match self {
            Self::Store(error) | Self::Cleanup { error, .. } => error.to_string(),
            Self::Admission(error) => error.message.clone(),
            Self::Busy => "the session is not idle".into(),
            Self::EmptyAdmission => "the session admitted nothing".into(),
        }
    }
}

impl Session {
    /// Attempt one occurrence for an explicitly authorized target. Failures leave
    /// an existing binding intact so a later tick can reconcile it.
    pub fn tick_interval(
        self: &Arc<Self>,
        client: &str,
        store: &ev_store::interval::Store,
        incarnation: &str,
        revision: u64,
        now: i64,
    ) -> std::result::Result<Admission, IntervalDispatchError> {
        let mut record = store
            .read()
            .map_err(IntervalDispatchError::Store)?
            .ok_or_else(|| {
                IntervalDispatchError::Store(ev_store::Error::Conflict("missing schedule".into()))
            })?;
        if let Some(binding) = &record.bound
            && binding
                .occurrence
                .expires
                .is_some_and(|expiry| now >= expiry)
        {
            let guard = store
                .expired_binding_guard(binding, now)
                .map_err(IntervalDispatchError::Store)?;
            let input = self
                .interval_binding_input(binding)
                .map_err(IntervalDispatchError::Admission)?;
            if binding.incarnation != incarnation {
                return Err(IntervalDispatchError::Admission(SessionError::conflict(
                    "the schedule targets another session",
                )));
            }
            let owner = lock(&self.inner);
            check_loaded(&owner).map_err(IntervalDispatchError::Admission)?;
            let receipt = recorded(&owner, &input, Some(&binding.incarnation), None)
                .map_err(IntervalDispatchError::Admission)?;
            if receipt.is_none() && owner.journal.pending() {
                return Err(IntervalDispatchError::Admission(SessionError::unavailable(
                    "cannot reconcile expired binding with pending storage",
                )));
            }
            if let Err(error) =
                guard.complete(binding, receipt.as_ref().map(Admission::schedule_receipt))
            {
                return Err(match receipt {
                    Some(admission) => IntervalDispatchError::Cleanup { admission, error },
                    None => IntervalDispatchError::Store(error),
                });
            }
            drop(owner);
            if let Some(receipt) = receipt {
                return Ok(receipt);
            }
            record = store
                .read()
                .map_err(IntervalDispatchError::Store)?
                .ok_or_else(|| {
                    IntervalDispatchError::Store(ev_store::Error::Conflict(
                        "missing schedule".into(),
                    ))
                })?;
        }
        let (record, binding, revision) = if let Some(binding) = &record.bound {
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
            (record.clone(), binding.clone(), revision)
        } else {
            if record.interval.revision() != revision {
                return Err(IntervalDispatchError::Store(ev_store::Error::Conflict(
                    "schedule revision changed".into(),
                )));
            }
            // before binding: a bound occurrence refuses every edit.
            if self.busy() {
                return Err(IntervalDispatchError::Busy);
            }
            let (binding, bound_revision) = store
                .bind_granted(
                    &record,
                    now,
                    crate::new_id(),
                    self.id(),
                    incarnation.to_owned(),
                )
                .map_err(IntervalDispatchError::Store)?;
            let record = store
                .read()
                .map_err(IntervalDispatchError::Store)?
                .ok_or_else(|| {
                    IntervalDispatchError::Store(ev_store::Error::Conflict(
                        "missing schedule".into(),
                    ))
                })?;
            if bound_revision != revision {
                return Err(IntervalDispatchError::Store(ev_store::Error::Conflict(
                    "schedule revision changed".into(),
                )));
            }
            (record, binding, revision)
        };
        self.dispatch_interval_binding(client, store, &record, &binding, revision, now)
    }

    fn busy(&self) -> bool {
        let owner = lock(&self.inner);
        // an unwritten record may be this very input; submitting repairs it.
        !owner.journal.pending()
            && (owner.state.turn.is_some() || !owner.state.queue().is_empty())
    }

    /// Release a binding if this loaded owner proves it was not admitted.
    /// Answers false, keeping it, when that cannot be proved.
    pub(crate) fn release_unadmitted(
        &self,
        store: &ev_store::interval::Store,
        binding: &ev_store::interval::Binding,
        now: i64,
    ) -> std::result::Result<bool, IntervalDispatchError> {
        // the schedule lock first, as dispatch takes them.
        let guard = store
            .binding_guard(binding)
            .map_err(IntervalDispatchError::Store)?;
        let input = self
            .interval_binding_input(binding)
            .map_err(IntervalDispatchError::Admission)?;
        let owner = lock(&self.inner);
        check_loaded(&owner).map_err(IntervalDispatchError::Admission)?;
        if owner.journal.pending()
            || recorded(&owner, &input, Some(&binding.incarnation), None)
                .map_err(IntervalDispatchError::Admission)?
                .is_some()
        {
            return Ok(false);
        }
        guard
            .release(binding, now)
            .map_err(IntervalDispatchError::Store)?;
        Ok(true)
    }

    /// Dispatch one already-bound occurrence without rebinding it on failure.
    pub fn dispatch_interval_binding(
        self: &Arc<Self>,
        client: &str,
        store: &ev_store::interval::Store,
        _record: &ev_store::interval::Record,
        binding: &ev_store::interval::Binding,
        revision: u64,
        now: i64,
    ) -> std::result::Result<Admission, IntervalDispatchError> {
        let guard = store
            .dispatch_guard(binding, revision, now)
            .map_err(IntervalDispatchError::Store)?;
        let admission = self
            .submit_interval_binding(client, binding)
            .map_err(IntervalDispatchError::Admission)?
            .ok_or(IntervalDispatchError::EmptyAdmission)?;
        if let Err(error) = guard.complete(binding, Some(admission.schedule_receipt())) {
            return Err(IntervalDispatchError::Cleanup { admission, error });
        }
        Ok(admission)
    }

    /// Complete a binding only when its exact input is already recorded.
    pub fn recover_interval_binding(
        &self,
        store: &ev_store::interval::Store,
        record: &ev_store::interval::Record,
        binding: &ev_store::interval::Binding,
    ) -> std::result::Result<Option<Admission>, IntervalDispatchError> {
        let input = self
            .interval_binding_input(binding)
            .map_err(IntervalDispatchError::Admission)?;
        let receipt = {
            let owner = lock(&self.inner);
            recorded(&owner, &input, Some(&binding.incarnation), None)
                .map_err(IntervalDispatchError::Admission)?
        };
        if let Some(admission) = &receipt {
            store
                .complete(record, binding, admission.schedule_receipt())
                .map_err(|error| IntervalDispatchError::Cleanup {
                    admission: admission.clone(),
                    error,
                })?;
        }
        Ok(receipt)
    }

    pub fn submit(self: &Arc<Self>, client: &str, input: Input) -> Result<()> {
        self.submit_receipt(client, input, None).map(drop)
    }

    fn prepare_input(input: &mut Input) -> Result<()> {
        if input.mode != "steer" && input.mode != "queue" {
            return Err(SessionError::invalid("input mode must be steer or queue"));
        }
        if input.text.len() > ev_protocol::MAX_INPUT_TEXT {
            return Err(SessionError::invalid(
                "input must have nonempty text or an attachment and fit within 1 MB",
            ));
        }
        if let Some(review) = &input.review {
            review.check().map_err(SessionError::invalid)?;
            input.text = review.text();
        }
        for attachment in &mut input.attachments {
            attachment.name = attachment
                .name
                .chars()
                .filter(|c| !c.is_control())
                .take(100)
                .collect();
        }
        // a voice delegation needs its text; acknowledging an empty one would lose it.
        voice::prepare_voice_input(input)?;
        // structured input expands into model text, so bound the final payload too.
        if input.text.len() > ev_protocol::MAX_INPUT_TEXT {
            return Err(SessionError::invalid("rendered input must fit within 1 MB"));
        }
        Ok(())
    }

    /// Admit input once. A blank no-op has no journal receipt.
    pub fn submit_receipt<'a>(
        self: &Arc<Self>,
        client: &str,
        input: Input,
        options: impl Into<SubmitOptions<'a>>,
    ) -> Result<Option<Admission>> {
        if input
            .from
            .starts_with(ev_protocol::INPUT_FROM_DELEGATED_PREFIX)
        {
            return Err(SessionError::invalid(
                "delegated provenance requires native admission",
            ));
        }
        self.submit_receipt_inner(client, input, options.into(), false)
    }

    /// Submit the immutable payload of a durable interval binding.
    pub(crate) fn submit_interval_binding(
        self: &Arc<Self>,
        client: &str,
        binding: &ev_store::interval::Binding,
    ) -> Result<Option<Admission>> {
        self.submit_idle_receipt(
            client,
            self.interval_binding_input(binding)?,
            Some(binding.incarnation.as_str()),
        )
    }

    fn interval_binding_input(&self, binding: &ev_store::interval::Binding) -> Result<Input> {
        if self.id() != binding.session {
            return Err(SessionError::conflict(
                "the schedule targets another session",
            ));
        }
        Ok(bound_input(binding))
    }

    pub(crate) fn submit_idle_receipt<'a>(
        self: &Arc<Self>,
        client: &str,
        input: Input,
        options: impl Into<SubmitOptions<'a>>,
    ) -> Result<Option<Admission>> {
        self.submit_receipt_inner(client, input, options.into(), true)
    }

    fn check_admission_input(
        &self,
        client: &str,
        input: &mut Input,
        options: SubmitOptions<'_>,
        require_idle: bool,
    ) -> Result<()> {
        options.check(input).map_err(SessionError::invalid)?;
        validate_id(&input.id)?;
        input.check_plan_revision().map_err(SessionError::invalid)?;
        input
            .check_implementation()
            .map_err(SessionError::invalid)?;
        input.check_compact().map_err(SessionError::invalid)?;
        input.check_turn().map_err(SessionError::invalid)?;
        // a remote parent's task and stop request arrive over the wire,
        // which carries no `from`, as this client. any client may take
        // that name, so `parent` only ever lowers trust below a person's.
        if client == remote_children::parent_client(&self.id()) {
            if options.take_control {
                return Err(SessionError::invalid(
                    "a remote parent cannot take control with input",
                ));
            }
            input.from = ev_protocol::INPUT_FROM_PARENT.into();
        }
        if require_idle
            && (input.mode != "queue"
                || input.implementation.is_some()
                || input.plan_revision.is_some()
                || input.compact
                || input.review.is_some()
                || input.resume.is_some()
                || input.voice.is_some())
        {
            return Err(SessionError::invalid(
                "scheduled input must be ordinary input",
            ));
        }
        Ok(())
    }

    fn submit_receipt_inner(
        self: &Arc<Self>,
        client: &str,
        mut input: Input,
        options: SubmitOptions<'_>,
        require_idle: bool,
    ) -> Result<Option<Admission>> {
        self.check_admission_input(client, &mut input, options, require_idle)?;
        let lineage = options.plan_lineage;
        let incarnation = options.expected_incarnation;
        if input.implementation.is_some() {
            return self.implement_plan(client, &input, incarnation).map(Some);
        }
        Self::prepare_input(&mut input)?;
        if let Some(revision) = input.plan_revision.as_deref() {
            return self
                .submit_plan_feedback(client, &input, revision, incarnation)
                .map(Some);
        }
        let mut owner = lock(&self.inner);
        if let Some(receipt) = self.retry_input(&mut owner, client, &input, options)? {
            return Ok(Some(receipt));
        }
        if !input.compact && input.text.trim().is_empty() && input.attachments.is_empty() {
            return Ok(None);
        }
        if input.compact || !input.attachments.is_empty() {
            // an exact retry survives a removed blob or provider. another
            // submit can win while we do the file I/O, even if the read fails.
            let provider = input
                .compact
                .then(|| owner.state.view.session.settings.provider.clone());
            drop(owner);
            let resolved = match provider {
                Some(provider) => self.check_provider_compacts(&provider),
                None => self.resolve_attachments(&mut input),
            };
            owner = lock(&self.inner);
            if let Some(receipt) = self.retry_input(&mut owner, client, &input, options)? {
                return Ok(Some(receipt));
            }
            resolved?;
        }
        if input.compact {
            check_compact_request(&owner)?;
        }
        let transfer = if scheduled(&input) {
            // the person approved this run and it starts only when idle, so
            // whoever holds the controls, or left holding them, does not gate it.
            Self::admit_action(&owner, client)?;
            false
        } else {
            self.admit_with_control(&owner, client, options.take_control)?
        };
        if owner.broken.is_some() {
            self.repair_storage(&mut owner)?;
            if let Some(receipt) = recorded(&owner, &input, incarnation, lineage)? {
                return Ok(Some(receipt));
            }
        }
        // recover a recorded input above before checking the current selection.
        if lineage.is_some() {
            if let Some(expected) = options.expected_planning {
                if owner.state.view.planning_selected() != expected {
                    return Err(SessionError::conflict(
                        "Plan selection changed before the draft was queued",
                    ));
                }
            } else if !owner.state.view.planning_enabled() {
                return Err(SessionError::conflict("Plan mode is no longer on"));
            }
        }
        // any input clears a pause, so a resume may find its turn no longer
        // paused; a retry of the one that cleared it returned above.
        if input.resume.is_some()
            && input.resume.as_deref() != owner.state.view.compaction_paused.as_deref()
        {
            return Err(SessionError::conflict(
                "this input resumes a turn that is not the paused one",
            ));
        }
        check_input_turn(&owner, &input)?;
        if require_idle && (owner.state.turn.is_some() || !owner.state.queue().is_empty()) {
            return Err(SessionError::conflict("session is not idle"));
        }
        let mut record = json!(input);
        if lineage.is_some() {
            record["plan_only"] = json!(true);
        }
        self.append(&mut owner, "input", "input", record, AppendClass::Normal)?;
        let admission = Admission::latest(&owner);
        if transfer {
            self.claim_locked(&mut owner, client);
        }
        self.changed.notify_all();
        drop(owner);
        self.start_turn();
        Ok(Some(admission))
    }

    fn retry_input(
        &self,
        owner: &mut Inner,
        client: &str,
        input: &Input,
        options: SubmitOptions<'_>,
    ) -> Result<Option<Admission>> {
        let expected_incarnation = options.expected_incarnation;
        let lineage = options.plan_lineage;
        let receipt = recorded(owner, input, expected_incarnation, lineage)?;
        if receipt.is_some() {
            return Ok(receipt);
        }
        if options.take_control {
            // Never repair as part of takeover. After attachment I/O we
            // repeat this check under the same lock as the final append.
            if owner.broken.is_some() || owner.journal.pending() {
                return Err(SessionError::unavailable(
                    "input takeover cannot repair pending storage",
                ));
            }
            return Ok(None);
        }
        if let Some(pending) = owner.journal.pending_first()
            && text(&pending, "type") == "input"
            && text(&pending["input"], "id") == input.id
        {
            check_resubmitted_input(&pending["input"], input, lineage.is_some())?;
            if scheduled(input) {
                Self::admit_action(owner, client)?;
            } else {
                self.action(owner, client)?;
            }
            self.repair_storage(owner)?;
            return recorded(owner, input, expected_incarnation, lineage);
        }
        Ok(None)
    }

    /// The disposition of an input in this journal. Delivery alone does
    /// not establish the outcome of a turn.
    pub fn input_status(&self, id: &str) -> Result<InputStatus> {
        validate_id(id)?;
        let owner = lock(&self.inner);
        check_loaded(&owner)?;
        let view = &owner.state.view;
        let (seq, state) = view
            .input_status(id)
            .ok_or_else(|| SessionError::new(ErrorCode::NotFound, "no such input"))?;
        Ok(InputStatus {
            id: id.into(),
            seq,
            lineage: owner.journal.lineage.clone(),
            incarnation: view.session.incarnation.clone(),
            state,
        })
    }
}

/// Check under the lock that ends the turn. Bound steering cannot later
/// become the input of a different turn.
pub(crate) fn check_input_turn(owner: &Inner, input: &Input) -> Result<()> {
    if input.mode == "steer" && owner.state.turn.is_some() && owner.state.human_shell_turn {
        return Err(SessionError::conflict(
            "a shell command cannot be steered; stop it or queue your message",
        ));
    }
    if input.turn.is_some() && input.turn.as_deref() != owner.state.turn.as_deref() {
        return Err(SessionError::steer_turn_mismatch());
    }
    Ok(())
}

/// Refuse a compaction request that could only fail or repeat one. The
/// log's message count bounds what a compaction would see: it compacts
/// at least 4 messages.
fn check_compact_request(owner: &Inner) -> Result<()> {
    if owner.state.view.messages < 4 {
        return Err(SessionError::conflict(
            "the conversation is too short to compact yet",
        ));
    }
    if owner.state.queue().iter().any(|input| input.compact) {
        return Err(SessionError::conflict("a compaction is already queued"));
    }
    if owner.compact_turn {
        return Err(SessionError::conflict("a compaction is already running"));
    }
    Ok(())
}

/// Durable journal position of an accepted input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Admission {
    pub seq: u64,
    pub lineage: String,
}

impl Admission {
    fn schedule_receipt(&self) -> ev_store::interval::AdmissionReceipt {
        ev_store::interval::AdmissionReceipt {
            seq: self.seq,
            lineage: Some(self.lineage.clone()),
        }
    }

    pub(crate) fn latest(owner: &Inner) -> Self {
        Self {
            seq: owner.state.last_seq,
            lineage: owner.journal.lineage.clone(),
        }
    }
}

pub(crate) fn check_incarnation(
    owner: &Inner,
    expected: Option<&str>,
    reason: &'static str,
) -> Result<()> {
    check_expected_incarnation(
        owner.state.view.session.incarnation.as_deref(),
        expected,
        reason,
    )
}

pub(crate) fn check_expected_incarnation(
    actual: Option<&str>,
    expected: Option<&str>,
    reason: &'static str,
) -> Result<()> {
    if expected.is_some_and(|value| value.trim().is_empty()) {
        return Err(SessionError::invalid(
            "expected incarnation must be nonempty",
        ));
    }
    if expected.is_some() && actual != expected {
        return Err(SessionError {
            reason: Some(reason),
            ..SessionError::conflict("the command belongs to another session incarnation")
        });
    }
    Ok(())
}

/// Test the fences even on a retry. Repair may change journal lineage.
pub(crate) fn recorded(
    owner: &Inner,
    input: &Input,
    expected: Option<&str>,
    lineage: Option<&str>,
) -> Result<Option<Admission>> {
    check_incarnation(owner, expected, "input_incarnation_mismatch")?;
    if lineage.is_some_and(|expected| expected != owner.journal.lineage) {
        return Err(SessionError::conflict(
            "the Plan input belongs to another journal",
        ));
    }
    let Some(seq) = owner.state.view.input_source(&input.id) else {
        return Ok(None);
    };
    let recorded = usize::try_from(seq - 1)
        .ok()
        .and_then(|index| owner.journal.records(index).next())
        .unwrap_or_default();
    check_resubmitted_input(&recorded["input"], input, lineage.is_some())?;
    Ok(Some(Admission {
        seq,
        lineage: owner.journal.lineage.clone(),
    }))
}

/// Only the server writes this origin; the input command has no `from`.
fn scheduled(input: &Input) -> bool {
    input.from == ev_protocol::INPUT_FROM_SCHEDULE
}

pub(crate) fn bound_input(binding: &ev_store::interval::Binding) -> Input {
    Input {
        id: binding.input_id.clone(),
        text: binding.instruction.clone(),
        mode: "queue".into(),
        from: ev_protocol::INPUT_FROM_SCHEDULE.into(),
        schedule: binding.schedule.clone(),
        ..Input::default()
    }
}

pub(crate) fn check_resubmitted_input(
    recorded: &Value,
    input: &Input,
    plan_only: bool,
) -> Result<()> {
    if (recorded["plan_only"] == true) != plan_only {
        return Err(input_id_conflict(
            "this input id belongs to a different Plan input request",
        ));
    }
    if text(recorded, "id") != input.id {
        return Err(input_id_conflict(
            "this input id already names a different request",
        ));
    }
    let mut recorded: Input = serde_json::from_value(recorded.clone())?;
    if input.review.is_some() && recorded.review == input.review {
        // older servers recorded only the summary; review metadata is canonical.
        recorded.text.clone_from(&input.text);
    }
    if recorded.from == ev_protocol::INPUT_FROM_HUMAN_SHELL {
        return Err(input_id_conflict(
            "this input id already names a shell command",
        ));
    }
    // only the reference and name are supplied by the caller. the
    // remaining metadata is derived from the blob on first admission.
    for (saved, sent) in recorded.attachments.iter_mut().zip(&input.attachments) {
        saved.mime.clone_from(&sent.mime);
        saved.size = sent.size;
        saved.width = sent.width;
        saved.height = sent.height;
    }
    if recorded != *input {
        let message = if input
            .from
            .starts_with(ev_protocol::INPUT_FROM_DELEGATED_PREFIX)
        {
            "operation ID is bound to different input; do not use a new ID to retry it"
        } else {
            "this input id was already submitted with other content; use a new id"
        };
        return Err(input_id_conflict(message));
    }
    Ok(())
}

fn input_id_conflict(message: &str) -> SessionError {
    SessionError {
        reason: Some("input_id_conflict"),
        ..SessionError::conflict(message)
    }
}

#[cfg(test)]
mod idle_tests {
    use super::*;
    use crate::tests::{Script, input, private_config, wait};
    use crate::{Manager, Settings, new_id};
    use std::sync::atomic::Ordering;

    #[test]
    fn stale_tick_does_not_bind_and_current_tick_succeeds() {
        let root = std::env::temp_dir().join(format!("ev-session-test-{}", new_id()));
        std::fs::create_dir(&root).unwrap();
        let script = Script::default();
        script.release.store(false, Ordering::Release);
        let mut config = private_config(root.join("sessions"));
        config.runtime = Some(Arc::new(script.clone()));
        let manager = Manager::open(config).unwrap();
        let session = manager
            .create(
                &new_id(),
                root.to_str().unwrap(),
                vec!["PATH=/usr/bin:/bin".into()],
                Settings {
                    provider: "test".into(),
                    model: "test-model".into(),
                    permissions: "full-access".into(),
                    ..Settings::default()
                },
                None,
            )
            .unwrap();
        let binding = ev_store::interval::Binding {
            schedule: "schedule".into(),
            occurrence: ev_store::interval::Occurrence {
                due: 0,
                expires: None,
            },
            input_id: new_id(),
            session: session.id(),
            incarnation: lock(&session.inner)
                .state
                .view
                .session
                .incarnation
                .clone()
                .unwrap(),
            instruction: "scheduled".into(),
        };
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let regression = ev_store::interval::Store::open(root.join("regression.json"));
        regression.create(0, 60, 1).unwrap();
        let initial = regression.read().unwrap().unwrap();
        regression
            .grant(
                &initial,
                binding.instruction.clone(),
                binding.session.clone(),
                binding.incarnation.clone(),
                60,
                0,
            )
            .unwrap();
        let granted = regression.read().unwrap().unwrap();
        assert!(
            session
                .tick_interval("client", &regression, &binding.incarnation, 2, 0)
                .is_err()
        );
        assert_eq!(regression.read().unwrap().unwrap(), granted);
        assert!(
            session
                .tick_interval("client", &regression, &binding.incarnation, 1, 0)
                .is_ok()
        );
        assert!(regression.read().unwrap().unwrap().bound.is_none());
        script.release.store(true, Ordering::Release);
        manager.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_held_session_does_not_hold_back_a_scheduled_run() {
        let root = std::env::temp_dir().join(format!("ev-session-test-{}", new_id()));
        std::fs::create_dir(&root).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let mut config = private_config(root.join("sessions"));
        config.runtime = Some(Arc::new(Script::default()));
        let manager = Manager::open(config).unwrap();
        let session = manager
            .create(
                &new_id(),
                root.to_str().unwrap(),
                vec!["PATH=/usr/bin:/bin".into()],
                Settings {
                    provider: "test".into(),
                    model: "test-model".into(),
                    permissions: "full-access".into(),
                    ..Settings::default()
                },
                None,
            )
            .unwrap();
        let incarnation = lock(&session.inner)
            .state
            .view
            .session
            .incarnation
            .clone()
            .unwrap();
        let store = ev_store::interval::Store::open(root.join("schedule.json"));
        store.create(0, 60, 1).unwrap();
        store
            .grant(
                &store.read().unwrap().unwrap(),
                "scheduled".into(),
                session.id(),
                incarnation.clone(),
                120,
                0,
            )
            .unwrap();
        // a viewer took control and went away without releasing it.
        session.claim("desk").unwrap();
        session
            .tick_interval("interval", &store, &incarnation, 1, 0)
            .unwrap();
        assert_eq!(session.info()["controller"], "desk");
        assert!(store.read().unwrap().unwrap().bound.is_none());
        // the exemption is the server's scheduled input, not the name it uses.
        let mut other = input("other");
        other.mode = "queue".into();
        assert_eq!(
            session
                .submit_receipt("interval", other, None)
                .unwrap_err()
                .code,
            ErrorCode::NotController
        );
        manager.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_busy_session_leaves_the_schedule_free_to_revise() {
        let root = std::env::temp_dir().join(format!("ev-session-test-{}", new_id()));
        std::fs::create_dir(&root).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let script = Script::default();
        script.release.store(false, Ordering::Release);
        let mut config = private_config(root.join("sessions"));
        config.runtime = Some(Arc::new(script.clone()));
        let manager = Manager::open(config).unwrap();
        let session = manager
            .create(
                &new_id(),
                root.to_str().unwrap(),
                vec!["PATH=/usr/bin:/bin".into()],
                Settings {
                    provider: "test".into(),
                    model: "test-model".into(),
                    permissions: "full-access".into(),
                    ..Settings::default()
                },
                None,
            )
            .unwrap();
        let incarnation = lock(&session.inner)
            .state
            .view
            .session
            .incarnation
            .clone()
            .unwrap();
        let store = ev_store::interval::Store::open(root.join("schedule.json"));
        store.create(0, 60, 1).unwrap();
        store
            .grant(
                &store.read().unwrap().unwrap(),
                "scheduled".into(),
                session.id(),
                incarnation.clone(),
                600,
                0,
            )
            .unwrap();
        session.submit("desk", input("the person's own")).unwrap();
        assert!(
            session
                .tick_interval("interval", &store, &incarnation, 1, 0)
                .is_err()
        );
        assert!(store.read().unwrap().unwrap().bound.is_none());
        // a binding left by a crash is given back too, with its occurrence.
        let granted = store.read().unwrap().unwrap();
        store
            .bind_granted(&granted, 0, new_id(), session.id(), incarnation.clone())
            .unwrap();
        assert!(
            session
                .tick_interval("interval", &store, &incarnation, 1, 0)
                .is_err()
        );
        let record = store.read().unwrap().unwrap();
        assert!(record.bound.is_none());
        assert_eq!(record.interval.pending().unwrap().due, 0);
        store
            .revise(
                ev_store::interval::Revision {
                    revision: 1,
                    first_due: 60,
                    interval: 60,
                    expires: 600,
                    instruction: "new".into(),
                },
                0,
            )
            .unwrap();
        script.release.store(true, Ordering::Release);
        manager.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn idle_submission_replays_while_busy_and_rejects_new_input() {
        let root = std::env::temp_dir().join(format!("ev-session-test-{}", new_id()));
        std::fs::create_dir(&root).unwrap();
        let script = Script::default();
        script.release.store(false, Ordering::Release);
        let mut config = private_config(root.join("sessions"));
        config.runtime = Some(Arc::new(script.clone()));
        let manager = Manager::open(config).unwrap();
        let session = manager
            .create(
                &new_id(),
                root.to_str().unwrap(),
                vec!["PATH=/usr/bin:/bin".into()],
                Settings {
                    provider: "test".into(),
                    model: "test-model".into(),
                    permissions: "full-access".into(),
                    ..Settings::default()
                },
                None,
            )
            .unwrap();
        let binding = ev_store::interval::Binding {
            schedule: "schedule".into(),
            occurrence: ev_store::interval::Occurrence {
                due: 0,
                expires: None,
            },
            input_id: new_id(),
            session: session.id(),
            incarnation: lock(&session.inner)
                .state
                .view
                .session
                .incarnation
                .clone()
                .unwrap(),
            instruction: "scheduled".into(),
        };
        let mut mismatch = binding.clone();
        mismatch.session = new_id();
        assert_eq!(
            session
                .submit_interval_binding("client", &mismatch)
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        );
        mismatch = binding.clone();
        mismatch.incarnation = new_id();
        assert_eq!(
            session
                .submit_interval_binding("client", &mismatch)
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let store = ev_store::interval::Store::open(root.join("schedule.json"));
        store.create(0, 60, 1).unwrap();
        let initial = store.read().unwrap().unwrap();
        store
            .grant(
                &initial,
                binding.instruction.clone(),
                binding.session.clone(),
                binding.incarnation.clone(),
                60,
                0,
            )
            .unwrap();
        let initial = store.read().unwrap().unwrap();
        let (bound, _) = store
            .bind_granted(
                &initial,
                0,
                binding.input_id.clone(),
                binding.session.clone(),
                binding.incarnation.clone(),
            )
            .unwrap();
        let record = store.read().unwrap().unwrap();
        assert!(
            session
                .dispatch_interval_binding("client", &store, &record, &bound, 2, 0)
                .is_err()
        );
        assert_eq!(store.read().unwrap().unwrap().bound, Some(bound.clone()));
        assert_eq!(
            session
                .recover_interval_binding(&store, &record, &bound)
                .unwrap(),
            None
        );
        assert_eq!(store.read().unwrap().unwrap().bound, Some(bound.clone()));
        let receipt = session.submit_interval_binding("client", &bound).unwrap();
        assert!(store.dispatch_guard(&bound, 1, 60).is_err());
        store.revoke(&record).unwrap();
        let revoked = store.read().unwrap().unwrap();
        assert_eq!(
            session
                .recover_interval_binding(&store, &revoked, &bound)
                .unwrap(),
            receipt
        );
        assert!(
            session
                .recover_interval_binding(&store, &revoked, &bound)
                .is_err()
        );
        assert!(store.read().unwrap().unwrap().bound.is_none());
        wait(|| lock(&session.inner).state.turn.is_some());
        assert_eq!(
            session.submit_interval_binding("client", &binding).unwrap(),
            receipt
        );
        mismatch = binding.clone();
        mismatch.instruction = "different".into();
        assert_eq!(
            session
                .submit_interval_binding("client", &mismatch)
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        );
        let mut new_input = input("new");
        new_input.mode = "queue".into();
        assert_eq!(
            session
                .submit_idle_receipt("client", new_input, None)
                .unwrap_err()
                .code,
            ErrorCode::Conflict
        );
        // A busy target keeps the same durable identity across tick retries.
        let second = ev_store::interval::Store::open(root.join("second.json"));
        second.create(0, 60, 1).unwrap();
        let initial = second.read().unwrap().unwrap();
        second
            .grant(
                &initial,
                "next".into(),
                binding.session.clone(),
                binding.incarnation.clone(),
                180,
                0,
            )
            .unwrap();
        assert!(matches!(
            session.tick_interval("client", &second, &binding.incarnation, 1, 0),
            Err(IntervalDispatchError::Busy)
        ));
        let granted = second.read().unwrap().unwrap();
        assert!(granted.bound.is_none());
        // one bound before the session got busy, as a crash leaves it.
        let (retained, _) = second
            .bind_granted(
                &granted,
                0,
                new_id(),
                binding.session.clone(),
                binding.incarnation.clone(),
            )
            .unwrap();
        assert!(
            session
                .tick_interval("client", &second, &new_id(), 1, 60)
                .is_err()
        );
        assert_eq!(
            second.read().unwrap().unwrap().bound,
            Some(retained.clone())
        );
        lock(&session.inner).unloaded = true;
        assert!(
            session
                .tick_interval("client", &second, &binding.incarnation, 1, 60)
                .is_err()
        );
        {
            let mut owner = lock(&session.inner);
            owner.unloaded = false;
            assert!(!owner.journal.pending());
            owner.broken = Some(SessionError::unavailable("broken test storage"));
        }
        assert!(matches!(
            session.tick_interval("client", &second, &binding.incarnation, 1, 60),
            Err(IntervalDispatchError::Admission(error)) if error.to_string().contains("broken test storage")
        ));
        lock(&session.inner).broken = None;
        assert_eq!(second.read().unwrap().unwrap().bound, Some(retained));
        script.release.store(true, Ordering::Release);
        wait(|| lock(&session.inner).state.turn.is_none());
        assert!(
            session
                .tick_interval("client", &second, &binding.incarnation, 1, 60)
                .is_ok()
        );
        assert!(second.read().unwrap().unwrap().bound.is_none());
        manager.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}
