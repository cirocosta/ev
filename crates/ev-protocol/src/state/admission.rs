//! Read-only transition checks shared by viewer folding and durable admission.
use super::{
    Event, FoldError, Input, QUEUE, STEER, State, TYPE_ANSWER, TYPE_APPROVAL, TYPE_COMPACT,
    TYPE_DECISION, TYPE_DISCARD, TYPE_INPUT, TYPE_MESSAGE, TYPE_META, TYPE_QUESTION, TYPE_SESSION,
    TYPE_SETTINGS, TYPE_TURN_END, TYPE_TURN_START, check_file_edit, valid_id,
};

impl State {
    /// Check the next transition without copying historical indexes or changing
    /// state. The session owner serializes admission, durable write and apply.
    pub fn validate_event(&self, e: &Event) -> Result<(), FoldError> {
        self.check_envelope(e)?;
        self.check_payload(e).map_err(|message| FoldError {
            seq: e.seq,
            message,
        })
    }
    pub(super) fn check_envelope(&self, e: &Event) -> Result<(), FoldError> {
        let fail = |message: String| FoldError {
            seq: e.seq,
            message,
        };
        if e.seq != self.last_seq + 1 {
            return Err(fail(format!("event {} after {}", e.seq, self.last_seq)));
        }
        if (e.kind == TYPE_SESSION) != (self.last_seq == 0) {
            return Err(fail(format!(
                "a log starts with exactly one session event, got {}",
                e.kind
            )));
        }
        Ok(())
    }
    fn check_payload(&self, e: &Event) -> Result<(), String> {
        match e.kind.as_str() {
            "delegation.budget" => self.check_subagent_budget(e),
            crate::TYPE_DELEGATION => self.check_delegation_event(e),
            TYPE_SESSION => Self::check_session_event(e),
            "project.association" => self.check_project_association(e),
            crate::TYPE_FILE_EDIT => self.check_file_edit_event(e),
            crate::TYPE_SHELL_LIFECYCLE => self.check_shell_lifecycle(e),
            TYPE_INPUT => self.check_input_event(e.input.as_deref()),
            TYPE_DISCARD => self.check_discard_event(e),
            crate::async_question::EVENT => self.check_async_record(
                e.async_question
                    .as_deref()
                    .ok_or("missing async question record")?,
            ),
            TYPE_TURN_START => self.check_turn_start_event(e),
            TYPE_MESSAGE => self.check_message_event(e),
            crate::TYPE_THINKING => self.check_thinking(e),
            crate::TYPE_PROMPT => self.check_prompt_event(e),
            TYPE_APPROVAL => self.check_approval_event(e),
            TYPE_DECISION => self.check_decision_event(e),
            TYPE_QUESTION => self.check_question_event(e),
            TYPE_ANSWER => self.check_answer_event(e),
            TYPE_TURN_END => self.check_turn_end_event(e),
            TYPE_COMPACT => self.check_compact_event(e),
            TYPE_SETTINGS => check_settings_event(e),
            crate::TYPE_PLANNING => e
                .planning
                .as_ref()
                .map(|_| ())
                .ok_or_else(|| "missing planning".into()),
            crate::TYPE_GOAL => self.check_goal_event(e),
            crate::TYPE_OBSERVATION => self.check_observation_event(e),
            TYPE_META => self.check_meta_event(e),
            crate::TYPE_FORK_CREATED => self.check_fork_created(e),
            crate::TYPE_FORK_ORIGIN => self.check_fork_origin(e),
            _ => Ok(()),
        }
    }
    pub(super) fn check_meta_event(&self, e: &Event) -> Result<(), String> {
        let change = e
            .meta
            .as_deref()
            .filter(|change| change.title.is_some() || change.description.is_some())
            .ok_or("missing meta")?;
        if change.request.is_empty() {
            return Ok(());
        }
        if !valid_id(&change.request) {
            return Err("meta request needs a lowercase 32-hex id".into());
        }
        if self.meta_requests.contains_key(&change.request) {
            return Err("meta request identity already used".into());
        }
        Ok(())
    }
    pub(super) fn check_fork_created(&self, e: &Event) -> Result<(), String> {
        let fork = e.fork_created.as_deref().ok_or("missing fork receipt")?;
        if !valid_id(&fork.session)
            || fork.session == self.session.id
            || self.message_seqs.binary_search(&fork.seq).is_err()
            || fork.seq >= e.seq
            || fork.title.trim().is_empty()
            || fork.title.chars().count() > 200
            || self.fork_created.contains_key(&fork.session)
        {
            return Err("fork receipt needs a new target, an earlier message, and a title".into());
        }
        Ok(())
    }

    pub(super) fn check_fork_origin(&self, e: &Event) -> Result<(), String> {
        let origin = e.fork_origin.as_deref().ok_or("missing fork origin")?;
        let matches = self
            .session
            .fork
            .as_ref()
            .is_some_and(|fork| fork.session == origin.session && fork.seq == origin.seq);
        if !matches
            || !valid_id(&origin.session)
            || origin.session == self.session.id
            || origin.seq == 0
            || self.fork_origin.is_some()
            || self.turn.is_some()
            || !self.queue().is_empty()
            || self.closed
            || [origin.title.as_str(), origin.fork_title.as_str()]
                .iter()
                .any(|title| title.trim().is_empty() || title.chars().count() > 200)
        {
            return Err("fork origin must match its header at an idle boundary".into());
        }
        Ok(())
    }

    pub(super) fn check_session_event(e: &Event) -> Result<(), String> {
        let session = e.session.as_ref().filter(|s| !s.id.is_empty());
        let session = session.ok_or("missing session")?;
        if let Some(parent) = &session.parent
            && (!valid_id(&parent.session) || parent.call.is_empty())
        {
            return Err(
                "a parent needs a session id of 32 lowercase hex characters and a call id".into(),
            );
        }
        Ok(())
    }
    pub(super) fn check_file_edit_event(&self, e: &Event) -> Result<(), String> {
        let f = e.file_edit.as_ref().ok_or("missing file edit")?;
        if self.closed || f.client.is_empty() || f.edit.path.is_empty() {
            return Err("file edit needs a client and an open session".into());
        }
        check_file_edit(&f.edit)?;
        Ok(())
    }
    pub(super) fn check_prompt_event(&self, e: &Event) -> Result<(), String> {
        self.check_prompt(e.prompt.as_ref().ok_or("missing prompt")?)
    }
    pub(super) fn check_prompt(&self, prompt: &crate::Prompt) -> Result<(), String> {
        if self.turn.as_deref() != Some(prompt.turn.as_str()) || prompt.turn.is_empty() {
            return Err("prompt outside its active turn".into());
        }
        if !matches!(
            prompt.scope.as_str(),
            "system" | "append" | "diagram" | "claude-system"
        ) {
            return Err("invalid prompt scope".into());
        }
        Ok(())
    }

    pub(super) fn check_input_event(&self, input: Option<&Input>) -> Result<(), String> {
        let input = input
            .filter(|input| !input.id.is_empty())
            .ok_or("missing input")?;
        input.check_implementation()?;
        input.check_plan_revision()?;
        input.check_compact()?;
        input.check_turn()?;
        if let Some(extension) = &input.goal_extension {
            let goal = self.goal.as_ref().ok_or("no goal to extend")?;
            if input.from != crate::INPUT_FROM_GOAL
                || !valid_id(&input.id)
                || input.mode != QUEUE
                || input.text.is_empty()
                || input.implementation.is_some()
                || input.plan_revision.is_some()
                || input.compact
                || input.resume.is_some()
                || input.review.is_some()
                || input.voice.is_some()
                || !input.attachments.is_empty()
                || self.closed
                || self.turn.is_some()
                || !self.queue.is_empty()
                || self.planning.as_ref().is_some_and(|p| p.enabled)
                || self
                    .delegations()
                    .iter()
                    .any(|d| !d.paused && (!d.terminal() || !d.delivered))
                || extension.goal_id != goal.id
                || extension.revision != self.goal_revision()
                || goal.status != crate::GOAL_BUDGET_LIMITED
                || goal.tokens_exhausted()
                || goal.limit == Some(crate::GoalLimit::Tokens)
                || goal.used < goal.budget
                || extension.additional_turns == 0
                || goal.budget.checked_add(extension.additional_turns) != Some(extension.turn_limit)
                || extension.turn_limit > crate::MAX_GOAL_BUDGET
                || extension.turn_limit <= goal.used
            {
                return Err("invalid goal extension input".into());
            }
        }
        if self.seen.contains_key(&input.id) {
            return Err(format!("duplicate input {}", input.id));
        }
        if input.mode != STEER && input.mode != QUEUE {
            return Err(format!("unknown input mode {:?}", input.mode));
        }
        Ok(())
    }
    pub(super) fn check_discard_event(&self, e: &Event) -> Result<(), String> {
        if e.discard
            .as_ref()
            .is_some_and(|discard| self.queue.iter().any(|input| input.id == discard.input))
        {
            Ok(())
        } else {
            Err("discard of an input that is not queued".into())
        }
    }
    pub(super) fn check_turn_start_event(&self, e: &Event) -> Result<(), String> {
        if e.turn_start.is_some() && self.turn.is_none() {
            Ok(())
        } else {
            Err("turn start while a turn is open".into())
        }
    }
    pub(super) fn check_message_event(&self, e: &Event) -> Result<(), String> {
        if self.thinking.is_some() {
            return Err("thinking segment must end before an ordinary message".into());
        }
        let message = e.message.as_ref().ok_or("missing message")?;
        if self.turn.is_none() {
            return Err("message outside a turn".into());
        }
        if !message.delegation.is_empty() {
            let child = self.delegation(&message.delegation);
            let copied = child.is_none() && self.session.fork.is_some();
            if message.role != crate::ROLE_USER
                || !message.input.is_empty()
                || (!copied
                    && child.is_none_or(|child| {
                        !child.terminal() || child.delivered || !child.is_result_text(&message.text)
                    }))
            {
                return Err("message must deliver a pending terminal delegation result".into());
            }
        }
        if self.async_attempt(&message.input) != message.async_answer.as_deref()
            || (message.async_answer.is_some() && message.role != crate::ROLE_USER)
        {
            return Err("message must correlate its async answer with the queued input".into());
        }
        if !message.input.is_empty() && !self.queue.iter().any(|input| input.id == message.input) {
            return Err(format!(
                "message delivers input {} that is not queued",
                message.input
            ));
        }
        Ok(())
    }
    pub(super) fn check_approval_event(&self, e: &Event) -> Result<(), String> {
        if e.approval.as_ref().is_some_and(|approval| {
            self.approval.is_none() && (self.turn.is_some() || !approval.delegation.is_empty())
        }) {
            Ok(())
        } else {
            Err("approval outside a turn or while another waits".into())
        }
    }
    pub(super) fn check_decision_event(&self, e: &Event) -> Result<(), String> {
        if e.decision.as_ref().is_some_and(|decision| {
            self.approval
                .as_ref()
                .is_some_and(|approval| approval.id == decision.approval)
        }) {
            Ok(())
        } else {
            Err("decision for an approval that does not wait".into())
        }
    }
    pub(super) fn check_question_event(&self, e: &Event) -> Result<(), String> {
        if e.question.is_some() && self.turn.is_some() && self.question.is_none() {
            Ok(())
        } else {
            Err("question outside a turn or while another waits".into())
        }
    }
    pub(super) fn check_answer_event(&self, e: &Event) -> Result<(), String> {
        let waiting = self.question.as_ref();
        let answer = e
            .answer
            .as_ref()
            .filter(|answer| waiting.is_some_and(|question| question.id == answer.question))
            .ok_or("answer for a question that does not wait")?;
        let asked = waiting.map_or(0, |question| question.questions.len());
        if !answer.answers.is_empty() && answer.answers.len() != asked {
            return Err(format!(
                "{} replies for {asked} questions",
                answer.answers.len()
            ));
        }
        Ok(())
    }
    pub(super) fn check_turn_end_event(&self, e: &Event) -> Result<(), String> {
        if e.turn_end
            .as_ref()
            .is_some_and(|end| self.turn.as_deref() == Some(end.id.as_str()))
        {
            Ok(())
        } else {
            Err("end of a turn that is not open".into())
        }
    }
    pub(super) fn check_compact_event(&self, e: &Event) -> Result<(), String> {
        if e.compact
            .as_ref()
            .is_some_and(|compact| compact.start <= self.messages)
        {
            Ok(())
        } else {
            Err("compaction outside the conversation".into())
        }
    }
    pub(super) fn check_observation_event(&self, e: &Event) -> Result<(), String> {
        let observation = e.observation.as_deref().ok_or("missing observation")?;
        if observation.companion != crate::companion_id(&self.session.id)
            || self.session.companion.is_some()
            || self.session.parent.is_some()
        {
            return Err("invalid observation owner".into());
        }
        if let Some(old) = self.observation_seen.get(&observation.exchange) {
            return if old == observation {
                Ok(())
            } else {
                Err("exchange identity reused".into())
            };
        }
        self.check_observation(observation)
    }
    fn check_goal_event(&self, e: &Event) -> Result<(), String> {
        let change = e.goal.as_ref().ok_or("missing goal")?;
        if change.action == crate::GOAL_SET {
            return Ok(());
        }
        self.goal
            .as_ref()
            .filter(|goal| goal.id == change.id)
            .ok_or_else(|| format!("no goal {}", change.id))?
            .clone()
            .apply(change)
    }
    pub(super) fn check_delegation_event(&self, e: &Event) -> Result<(), String> {
        let change = e.delegation.as_ref().ok_or("missing delegation")?;
        match change.action.as_str() {
            "pause" => Ok(()),
            "start" => {
                if change.child != crate::child_id(&self.session.id, &change.call)
                    || !crate::valid_permissions(&change.permissions)
                    || change.call.is_empty()
                    || change.task.is_empty()
                    || change.status != crate::DELEGATION_STARTING
                    || change.remote_reservation_ready
                    || change.remote_launch.is_some_and(|phase| {
                        !change.tree_budget
                            || change.machine.is_empty()
                            || phase != crate::RemoteLaunch::Pending
                    })
                    || self.delegation_children.contains_key(&change.child)
                    || self.delegation_calls.contains(&change.call)
                {
                    Err("invalid delegation start".into())
                } else {
                    Ok(())
                }
            }
            "update" => {
                if !matches!(
                    change.status.as_str(),
                    crate::DELEGATION_STARTING
                        | crate::DELEGATION_RUNNING
                        | crate::DELEGATION_UNREACHABLE
                        | crate::TURN_DONE
                        | crate::TURN_FAILED
                        | crate::TURN_INTERRUPTED
                ) {
                    return Err("invalid delegation status".into());
                }
                let old = self.delegation(&change.child).ok_or("unknown delegation")?;
                if old.terminal() {
                    Err("delegation already terminal".into())
                } else if (change.remote_reservation_ready || change.remote_launch.is_some())
                    && (old.remote_launch != Some(crate::RemoteLaunch::Pending)
                        || (change.remote_reservation_ready
                            && (old.remote_reservation_ready
                                || change.remote_launch.is_some()
                                || self.session.parent.is_some()))
                        || change.remote_launch == Some(crate::RemoteLaunch::Pending)
                        || change.status != old.status
                        || change.text != old.text
                        || !change.machine.is_empty())
                {
                    Err("invalid remote admission transition".into())
                } else {
                    Ok(())
                }
            }
            _ => Err("unknown delegation action".into()),
        }
    }
}
pub(super) fn check_settings_event(e: &Event) -> Result<(), String> {
    e.settings
        .as_deref()
        .filter(|change| **change != crate::Change::default())
        .map(|_| ())
        .ok_or_else(|| "missing settings".into())
}
