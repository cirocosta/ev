//! Session input admission, durable retry identity, and queue settlement.
use crate::journal::AppendClass;
use crate::{
    Arc, ErrorCode, Inner, Input, Manager, Result, Session, SessionError, Value, async_questions,
    check_loaded, json, lock, remote_children, text, validate_id, voice,
};
use ev_protocol::command::{InputStatus, SubmitOptions};

fn review_input(id: String, text: String) -> Input {
    Input {
        id,
        text,
        mode: "queue".into(),
        from: ev_protocol::INPUT_FROM_GITHUB_REVIEW.into(),
        ..Input::default()
    }
}

impl Manager {
    /// Settle only a matching uncertain append. Never admit a fresh input
    /// or wake a dormant session to recover an existing receipt.
    pub fn recover_review_notification(
        &self,
        target: &str,
        incarnation: &str,
        id: String,
        text: String,
    ) -> Result<bool> {
        let input = review_input(id, text);
        if let Some(session) = self.loaded(target) {
            let mut owner = lock(&session.inner);
            if !owner.unloaded {
                let receipt = session.retry_input(
                    &mut owner,
                    "review-watch",
                    &input,
                    Some(incarnation).into(),
                )?;
                return Ok(receipt.is_some());
            }
        }
        self.passive_journal(target, |actual, lines| {
            check_expected_incarnation(actual, Some(incarnation), "input_incarnation_mismatch")?;
            let finder = memchr::memmem::Finder::new(input.id.as_bytes());
            for line in lines
                .iter()
                .rev()
                .filter(|line| finder.find(line).is_some())
            {
                let event = crate::journal::decode(line);
                if event["type"] == "input" && event["input"]["id"] == input.id {
                    check_resubmitted_input(&event["input"], &input, false)?;
                    return Ok(true);
                }
            }
            Ok(false)
        })?
    }
}

impl Session {
    pub fn discard(&self, client: &str, input_id: &str) -> Result<()> {
        self.discard_for(client, input_id, "discarded by user")
    }
    pub(crate) fn discard_for(&self, client: &str, input_id: &str, reason: &str) -> Result<()> {
        let mut owner = lock(&self.inner);
        self.action(&owner, client)?;
        // delivered or already discarded input makes a retry succeed.
        if !owner.state.queue().iter().any(|input| input.id == input_id) {
            if owner.state.seen(input_id) {
                return Ok(());
            }
            // the recorded http contract's message.
            return Err(SessionError::invalid("no such input"));
        }
        self.append(
            &mut owner,
            "discard",
            "discard",
            json!({"input":input_id,"reason":reason}),
            AppendClass::Normal,
        )
    }

    pub(super) fn discard_pending(&self, owner: &mut Inner, reason: &str) -> Result<()> {
        self.discard_queue(owner, reason, false)
    }
    pub(super) fn discard_interrupted(&self, owner: &mut Inner, reason: &str) -> Result<()> {
        self.discard_queue(owner, reason, true)
    }
    fn discard_queue(&self, owner: &mut Inner, reason: &str, interrupted: bool) -> Result<()> {
        for input in owner.state.queue().to_vec() {
            if interrupted && owner.state.view.async_attempt(&input.id).is_some() {
                use ev_protocol::async_question::{EVENT, Record};
                self.append(
                    owner,
                    EVENT,
                    async_questions::KEY,
                    json!(Record::Interrupted {
                        input: input.id,
                        reason: reason.into(),
                    }),
                    AppendClass::Finalization,
                )?;
                continue;
            }
            let reason = if input.from == ev_protocol::INPUT_FROM_HUMAN_SHELL {
                ev_protocol::HUMAN_SHELL_UNSTARTED
            } else {
                reason
            };
            self.append(
                owner,
                "discard",
                "discard",
                json!({"input":input.id,"reason":reason}),
                AppendClass::ArchiveReplayableFinalization,
            )?;
        }
        Ok(())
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
        if input.from == ev_protocol::INPUT_FROM_GITHUB_REVIEW {
            return Err(SessionError::invalid("review updates require a watch"));
        }
        self.submit_receipt_inner(client, input, options.into(), false)
    }

    /// The caller holds a live watch grant through admission. A review joins
    /// the ordinary queue even when a client still controls the busy session.
    pub fn submit_review_notification(
        self: &Arc<Self>,
        incarnation: &str,
        id: String,
        text: String,
    ) -> Result<Admission> {
        let input = review_input(id, text);
        self.submit_receipt_inner("review-watch", input, Some(incarnation).into(), false)?
            .ok_or_else(|| SessionError::invalid("empty review update"))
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

    pub(crate) fn submit_receipt_inner(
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
        if input.from == ev_protocol::INPUT_FROM_GITHUB_REVIEW {
            crate::schedules::check_manual_only(&owner.state.session)?;
            if owner.state.closed {
                return Err(SessionError::closed());
            }
            if owner.ending() || owner.unloaded {
                return Err(SessionError::unavailable("session owner is changing"));
            }
        }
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
        let transfer = if granted(&input) {
            // a server grant can enqueue input without transferring control.
            Self::admit_action(&owner, client)?;
            false
        } else {
            self.admit_with_control(&owner, client, options.take_control)?
        };
        if owner.needs_storage_repair() {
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
            if owner.needs_storage_repair() || owner.journal.pending() {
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
            if granted(input) {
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
fn granted(input: &Input) -> bool {
    matches!(
        input.from.as_str(),
        ev_protocol::INPUT_FROM_SCHEDULE | ev_protocol::INPUT_FROM_GITHUB_REVIEW
    )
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
