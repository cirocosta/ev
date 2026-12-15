//! Session input admission and durable retry identity.
use crate::journal::AppendClass;
use crate::{
    Arc, ErrorCode, Inner, Input, Result, Session, SessionError, Value, check_loaded, json, lock,
    remote_children, text, validate_id, voice,
};
use ev_protocol::command::InputStatus;

#[derive(Clone, Copy)]
struct PlanFence<'a> {
    lineage: &'a str,
    expected_planning: Option<bool>,
}

impl Session {
    /// Admit input once. A blank no-op has no journal receipt.
    pub fn submit_receipt(
        self: &Arc<Self>,
        client: &str,
        input: Input,
        expected_incarnation: Option<&str>,
    ) -> Result<Option<Admission>> {
        self.submit_input(client, input, None, expected_incarnation)
    }

    /// Admit ordinary input only in the Plan mode journal the caller observed.
    pub fn submit_plan_receipt(
        self: &Arc<Self>,
        client: &str,
        input: Input,
        lineage: &str,
        expected_incarnation: Option<&str>,
        expected_planning: Option<bool>,
    ) -> Result<Option<Admission>> {
        if expected_planning.is_some() && input.mode != ev_protocol::QUEUE {
            return Err(SessionError::invalid("a staged Plan draft must be queued"));
        }
        if input.implementation.is_some()
            || input.plan_revision.is_some()
            || input.review.is_some()
            || input.resume.is_some()
            || input.voice.is_some()
            || input.compact
            || (input.text.trim().is_empty() && input.attachments.is_empty())
        {
            return Err(SessionError::invalid(
                "Plan input requires ordinary nonempty input",
            ));
        }
        self.submit_input(
            client,
            input,
            Some(PlanFence {
                lineage,
                expected_planning,
            }),
            expected_incarnation,
        )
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

    fn submit_input(
        self: &Arc<Self>,
        client: &str,
        mut input: Input,
        plan: Option<PlanFence<'_>>,
        expected_incarnation: Option<&str>,
    ) -> Result<Option<Admission>> {
        let lineage = plan.map(|fence| fence.lineage);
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
            input.from = ev_protocol::INPUT_FROM_PARENT.into();
        }
        if input.implementation.is_some() {
            return self
                .implement_plan(client, &input, expected_incarnation)
                .map(Some);
        }
        Self::prepare_input(&mut input)?;
        if let Some(revision) = input.plan_revision.as_deref() {
            return self
                .submit_plan_feedback(client, &input, revision, expected_incarnation)
                .map(Some);
        }
        let mut owner = lock(&self.inner);
        if let Some(receipt) =
            self.retry_input(&mut owner, client, &input, expected_incarnation, lineage)?
        {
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
            if let Some(receipt) =
                self.retry_input(&mut owner, client, &input, expected_incarnation, lineage)?
            {
                return Ok(Some(receipt));
            }
            resolved?;
        }
        if input.compact {
            check_compact_request(&owner)?;
        }
        self.action(&owner, client)?;
        if owner.broken.is_some() {
            self.repair_storage(&mut owner)?;
            if let Some(receipt) = recorded(&owner, &input, expected_incarnation, lineage)? {
                return Ok(Some(receipt));
            }
        }
        // recover a recorded input above before checking the current selection.
        if let Some(plan) = plan {
            if let Some(expected) = plan.expected_planning {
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
        if input.mode == "steer" && owner.state.turn.is_some() && owner.state.human_shell_turn {
            return Err(SessionError::conflict(
                "a shell command cannot be steered; stop it or queue your message",
            ));
        }
        // checked under the lock that ends a turn, so input bound to a turn
        // is either queued before it ends, and withdrawn by its end, or
        // refused here: it never waits to start a turn of its own.
        if input.turn.is_some() && input.turn.as_deref() != owner.state.turn.as_deref() {
            return Err(SessionError::steer_turn_mismatch());
        }
        let mut record = json!(input);
        if lineage.is_some() {
            record["plan_only"] = json!(true);
        }
        self.append(&mut owner, "input", "input", record, AppendClass::Normal)?;
        let admission = Admission::latest(&owner);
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
        expected_incarnation: Option<&str>,
        lineage: Option<&str>,
    ) -> Result<Option<Admission>> {
        let receipt = recorded(owner, input, expected_incarnation, lineage)?;
        if receipt.is_none()
            && let Some(pending) = owner.journal.pending_first()
            && text(&pending, "type") == "input"
            && text(&pending["input"], "id") == input.id
        {
            check_resubmitted_input(&pending["input"], input, lineage.is_some())?;
            self.action(owner, client)?;
            self.repair_storage(owner)?;
            return recorded(owner, input, expected_incarnation, lineage);
        }
        Ok(receipt)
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

fn check_resubmitted_input(recorded: &Value, input: &Input, plan_only: bool) -> Result<()> {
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
        return Err(input_id_conflict(
            "this input id was already submitted with other content; use a new id",
        ));
    }
    Ok(())
}

fn input_id_conflict(message: &str) -> SessionError {
    SessionError {
        reason: Some("input_id_conflict"),
        ..SessionError::conflict(message)
    }
}
