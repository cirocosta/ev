use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use crate::event::{
    Approval, Compact, Event, Input, Plan, QUEUE, Question, ROLE_TOOL, STEER, Session, TYPE_ANSWER,
    TYPE_APPROVAL, TYPE_CLOSE, TYPE_COMPACT, TYPE_DECISION, TYPE_DISCARD, TYPE_INPUT, TYPE_MESSAGE,
    TYPE_META, TYPE_QUESTION, TYPE_SESSION, TYPE_SETTINGS, TYPE_TURN_END, TYPE_TURN_START, Usage,
};

const TITLE_CHARS: usize = 80;

fn call_id_key(id: &str) -> Option<[u8; 32]> {
    // nested IDs come from the server's NewID, never from provider-generated names.
    if !valid_id(id) {
        return None;
    }
    Some(id.as_bytes().try_into().expect("validated call ID length"))
}

/// The fold of a session log. It applies the same rules as
/// `event.State.Apply` in Go, so an event the server would refuse is
/// refused here too; only a type it does not know is stepped over, since
/// it comes from a newer server. Diagram repair evidence is lenient: Go
/// validates content hashes; this fold checks transitions and recent references
/// without retaining or hashing assistant text.
#[derive(Debug, Clone, Default)]
pub struct State {
    pub aside_closing: bool,
    pub session: Session,
    pub delegations: Vec<crate::DelegationState>,
    /// The start of the first input; `meta.title`, when set, wins.
    pub title: String,
    /// The title and description people set.
    pub meta: crate::event::Meta,
    /// How many messages the log holds; the transcript keeps the
    /// messages themselves.
    pub messages: usize,
    pub compact: Compact,
    /// The open turn, `None` while the session is idle.
    pub turn: Option<String>,
    /// The failed compaction turn, until a human input is accepted.
    pub compaction_paused: Option<String>,
    /// The approval that waits for a decision.
    pub approval: Option<Approval>,
    /// The question that waits for an answer.
    pub question: Option<Question>,
    pub closed: bool,
    pub usage: Usage,
    /// What the last successful `plan` call wrote.
    pub plan: Option<Plan>,
    /// Accepted companion publications own generated sidebar state.
    pub label: Option<crate::Label>,
    pub observation: Option<crate::Observation>,
    /// The session's goal, `None` before one is set.
    pub goal: Option<crate::Goal>,
    pub planning: Option<crate::PlanningState>,
    /// Changed only by `apply` and `skip`.
    pub last_seq: u64,

    audit_calls: HashMap<String, (String, bool, bool)>,
    // only canonical IDs can collide with nested calls; other IDs need no index.
    seen_call_ids: Option<Arc<HashSet<[u8; 32]>>>,
    diagram_latest: u64,
    diagram_assistants: Vec<u64>,
    diagram_request_seq: u64,
    diagram_target: Option<Box<crate::DiagramRepair>>,
    diagram_attempts: u64,
    diagram_pending: Option<Box<crate::DiagramRepair>>,
    queue: Vec<Input>,
    seen: HashMap<String, u64>,
    observation_sources: Vec<(u64, crate::Time)>,
    observation_latest: u64,
    observation_seen: HashMap<String, crate::Observation>,
}

/// An event that does not fit the log so far.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoldError {
    pub seq: u64,
    pub message: String,
}

impl fmt::Display for FoldError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "event {}: {}", self.seq, self.message)
    }
}

impl std::error::Error for FoldError {}

impl State {
    /// Folds the next persisted event into the state. An inconsistent
    /// event leaves the state unchanged.
    pub fn apply(&mut self, e: &Event) -> Result<(), FoldError> {
        self.apply_with(e, None)
    }

    /// Folds the next event as [`State::apply`] does, given the input
    /// taken out of an input event (`e.input` is then `None`), so the
    /// queue keeps it without a copy.
    pub fn apply_with(&mut self, e: &Event, input: Option<Input>) -> Result<(), FoldError> {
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
        if self.aside_closing
            && matches!(
                e.kind.as_str(),
                TYPE_INPUT | TYPE_SETTINGS | TYPE_TURN_START | crate::TYPE_GOAL
            )
        {
            return Err(fail("aside is closing".into()));
        }
        if self.session.aside.is_some()
            && matches!(
                e.kind.as_str(),
                crate::TYPE_GOAL
                    | crate::TYPE_DELEGATION
                    | crate::TYPE_VOICE
                    | crate::TYPE_PLANNING
            )
        {
            return Err(fail("asides cannot run automation or tools".into()));
        }
        let result = match e.kind.as_str() {
            crate::TYPE_ASIDE_CLOSE => {
                if self.session.aside.is_none() || self.closed {
                    Err("close intent requires an open aside".into())
                } else {
                    self.aside_closing = true;
                    Ok(())
                }
            }
            crate::TYPE_DELEGATION => self.apply_delegation(e),
            TYPE_SESSION => self.apply_session(e),
            crate::TYPE_FILE_EDIT => self.apply_file_edit(e),
            TYPE_INPUT => self.apply_input(
                e.seq,
                match input {
                    Some(input) => Some(Cow::Owned(input)),
                    None => e.input.as_ref().map(Cow::Borrowed),
                },
            ),
            TYPE_DISCARD => self.apply_discard(e),
            TYPE_TURN_START => self.apply_turn_start(e),
            TYPE_MESSAGE => self.apply_message(e),
            crate::TYPE_DIAGRAM_REPAIR => {
                self.apply_diagram_repair(e);
                Ok(())
            }
            TYPE_APPROVAL => self.apply_approval(e),
            TYPE_DECISION => self.apply_decision(e),
            TYPE_QUESTION => self.apply_question(e),
            TYPE_ANSWER => self.apply_answer(e),
            TYPE_TURN_END => self.apply_turn_end(e),
            TYPE_COMPACT => self.apply_compact(e),
            TYPE_CLOSE => {
                self.closed = true;
                Ok(())
            }
            TYPE_SETTINGS => self.apply_settings(e),
            crate::TYPE_PLANNING => self.apply_planning(e),
            crate::TYPE_GOAL => self.apply_goal(e),
            crate::TYPE_OBSERVATION => self.apply_observation(e),
            TYPE_META => match &e.meta {
                Some(c) if c.title.is_some() || c.description.is_some() => {
                    self.meta.edit(c, e.time);
                    Ok(())
                }
                _ => Err("missing meta".into()),
            },
            // memory, which the transcript indexes itself, and types
            // from a newer server carry nothing this fold needs.
            _ => Ok(()),
        };
        result.map_err(fail)?;
        self.last_seq = e.seq;
        self.remember_observation_source(e);
        Ok(())
    }

    fn remember_observation_source(&mut self, e: &Event) {
        if matches!(
            e.kind.as_str(),
            TYPE_INPUT
                | TYPE_MESSAGE
                | TYPE_TURN_START
                | TYPE_TURN_END
                | TYPE_QUESTION
                | TYPE_ANSWER
                | TYPE_APPROVAL
                | TYPE_DECISION
                | TYPE_DISCARD
        ) {
            self.observation_sources.push((e.seq, e.time));
            // audit receipts remain valid for replay, but do not make summaries stale.
            if e.kind != TYPE_MESSAGE || e.message.as_ref().is_none_or(|m| m.parent_call.is_empty())
            {
                self.observation_latest = e.seq;
            }
        }
    }

    /// Steps over the next event without folding it, for a viewer that
    /// keeps showing a log after an event it cannot read. It reports
    /// whether `seq` was the next sequence number.
    pub fn skip(&mut self, seq: u64) -> bool {
        if seq != self.last_seq + 1 {
            return false;
        }
        self.last_seq = seq;
        true
    }

    /// The input that is accepted but not yet delivered.
    pub fn queue(&self) -> &[Input] {
        &self.queue
    }

    /// Whether the server recorded an input with this id.
    pub fn seen(&self, id: &str) -> bool {
        self.seen.contains_key(id)
    }

    /// The persisted event that first accepted this input id.
    pub fn input_source(&self, id: &str) -> Option<u64> {
        self.seen.get(id).copied()
    }

    /// The newest recorded source event, excluding generated updates and metadata.
    pub fn source_seq(&self) -> u64 {
        self.observation_latest
    }

    fn observation_time(&self, seq: u64) -> Option<&crate::Time> {
        // accepted source sequences increase even when recovery skips an event.
        self.observation_sources
            .binary_search_by_key(&seq, |(seq, _)| *seq)
            .ok()
            .map(|index| &self.observation_sources[index].1)
    }

    pub fn can_stop(&self) -> bool {
        self.turn.is_some()
            || self
                .delegations
                .iter()
                .any(|d| !d.paused && (!d.terminal() || !d.delivered))
    }

    fn apply_observation(&mut self, e: &Event) -> Result<(), String> {
        let observation = e.observation.as_deref().ok_or("missing observation")?;
        if observation.companion != crate::companion_id(&self.session.id)
            || self.session.companion.is_some()
            || self.session.aside.is_some()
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
        self.check_observation(observation)?;
        let mut label = observation.label.clone();
        label.timeline = self
            .label
            .as_mut()
            .map(|l| std::mem::take(&mut l.timeline))
            .unwrap_or_default();
        for milestone in &observation.milestones {
            if let Some(old) = label.timeline.iter_mut().find(|old| old.id == milestone.id) {
                *old = milestone.clone();
            } else {
                label.timeline.push(milestone.clone());
            }
        }
        label.through = observation.through;
        self.label = Some(label);
        self.observation = Some(observation.clone());
        self.observation_seen
            .insert(observation.exchange.clone(), observation.clone());
        Ok(())
    }

    fn check_observation(&self, observation: &crate::Observation) -> Result<(), String> {
        if self.session.general || self.closed {
            return Err("invalid observation owner".into());
        }
        let base = self.label.as_ref().map_or(0, |label| label.through);
        if observation.exchange.is_empty()
            || observation.base != base
            || observation.through <= base
            || observation.through > self.last_seq
            || self.observation_time(observation.through).is_none()
        {
            return Err("observation coverage does not extend accepted cursor".into());
        }
        check_observation_label(&observation.label)?;
        if observation.milestones.len() > 8 {
            return Err("too many milestone operations".into());
        }
        for (index, milestone) in observation.milestones.iter().enumerate() {
            self.check_milestone(observation, milestone)?;
            if observation.milestones[..index]
                .iter()
                .any(|seen| seen.id == milestone.id)
            {
                return Err("duplicate milestone identity".into());
            }
        }
        Ok(())
    }

    fn check_milestone(
        &self,
        observation: &crate::Observation,
        milestone: &crate::Milestone,
    ) -> Result<(), String> {
        if self.observation_time(milestone.seq) != Some(&milestone.time)
            || milestone.seq <= observation.base
            || milestone.seq > observation.through
        {
            return Err("milestone needs source evidence in covered batch".into());
        }
        if milestone.id.is_empty()
            || milestone.title.trim().is_empty()
            || milestone.title.len() > 160
            || milestone.detail.len() > 1024
        {
            return Err("invalid milestone fields".into());
        }
        let existing = self
            .label
            .as_ref()
            .is_some_and(|label| label.timeline.iter().any(|old| old.id == milestone.id));
        // publications hold at most eight operations, so assigned indices are one digit.
        let assigned = milestone
            .id
            .strip_prefix(observation.exchange.as_str())
            .and_then(|suffix| suffix.strip_prefix(':'))
            .is_some_and(|suffix| {
                let [digit] = suffix.as_bytes() else {
                    return false;
                };
                digit.is_ascii_digit() && usize::from(*digit - b'0') < observation.milestones.len()
            });
        if !existing && !assigned {
            return Err("new milestone identity must be host assigned".into());
        }
        Ok(())
    }

    fn apply_delegation(&mut self, e: &Event) -> Result<(), String> {
        let c = e.delegation.as_ref().ok_or("missing delegation")?;
        match c.action.as_str() {
            "pause" => {
                for d in &mut self.delegations {
                    d.paused = true;
                }
            }
            "start" => {
                if c.child != crate::child_id(&self.session.id, &c.call)
                    || !matches!(c.permissions.as_str(), "ask" | "full-access")
                    || c.call.is_empty()
                    || c.task.is_empty()
                    || c.status != crate::DELEGATION_STARTING
                    || self
                        .delegations
                        .iter()
                        .any(|d| d.child == c.child || d.call == c.call)
                {
                    return Err("invalid delegation start".into());
                }
                self.delegations.push(crate::DelegationState {
                    child: c.child.clone(),
                    call: c.call.clone(),
                    machine: c.machine.clone(),
                    task: c.task.clone(),
                    cwd: c.cwd.clone(),
                    permissions: c.permissions.clone(),
                    status: c.status.clone(),
                    ..Default::default()
                });
            }
            "update" => {
                if !matches!(
                    c.status.as_str(),
                    crate::DELEGATION_STARTING
                        | crate::DELEGATION_RUNNING
                        | crate::DELEGATION_UNREACHABLE
                        | crate::TURN_DONE
                        | crate::TURN_FAILED
                        | crate::TURN_INTERRUPTED
                ) {
                    return Err("invalid delegation status".into());
                }
                let d = self
                    .delegations
                    .iter_mut()
                    .find(|d| d.child == c.child)
                    .ok_or("unknown delegation")?;
                if d.terminal() {
                    return Err("delegation already terminal".into());
                }
                d.status.clone_from(&c.status);
                d.text.clone_from(&c.text);
                if !c.machine.is_empty() {
                    d.machine.clone_from(&c.machine);
                }
            }
            _ => return Err("unknown delegation action".into()),
        }
        Ok(())
    }

    fn apply_file_edit(&mut self, e: &Event) -> Result<(), String> {
        let f = e.file_edit.as_ref().ok_or("missing file edit")?;
        if self.closed || self.turn.is_some() || f.client.is_empty() || f.edit.path.is_empty() {
            return Err("file edit needs a client and an idle open session".into());
        }
        check_file_edit(&f.edit)?;
        // the server adds a context message for the model.
        self.messages += 1;
        Ok(())
    }

    fn apply_planning(&mut self, e: &Event) -> Result<(), String> {
        let change = e.planning.as_ref().ok_or("missing planning")?;
        self.planning = Some(crate::PlanningState {
            enabled: change.enabled,
            path: format!(".ev.local/plans/{}.md", self.session.id),
        });
        Ok(())
    }

    /// A mode switch cannot race work that will start another turn.
    pub fn planning_switch_ready(&self) -> Result<(), String> {
        if self.closed
            || self.turn.is_some()
            || !self.queue.is_empty()
            || self
                .delegations
                .iter()
                .any(|d| !d.terminal() || !d.delivered)
        {
            return Err(
                "Plan mode requires an idle, open session; stop or finish pending work first"
                    .into(),
            );
        }
        if self.goal.as_ref().is_some_and(|g| {
            matches!(
                g.status.as_str(),
                crate::GOAL_WORKING | crate::GOAL_AUDITING
            )
        }) {
            return Err("Pause or clear the goal before changing Plan mode".into());
        }
        Ok(())
    }

    fn apply_goal(&mut self, e: &Event) -> Result<(), String> {
        let change = e.goal.as_ref().ok_or("missing goal")?;
        if change.action == crate::GOAL_SET {
            self.goal = Some(crate::Goal::set(change, e.seq));
            return Ok(());
        }
        match self.goal.as_mut().filter(|g| g.id == change.id) {
            Some(goal) => goal.apply(change),
            None => Err(format!("no goal {}", change.id)),
        }
    }

    fn apply_settings(&mut self, e: &Event) -> Result<(), String> {
        let change = e
            .settings
            .as_ref()
            .filter(|c| **c != crate::Change::default())
            .ok_or("missing settings")?;
        if !change.provider.is_empty() {
            self.session.settings.provider.clone_from(&change.provider);
        }
        if !change.model.is_empty() {
            self.session.settings.model.clone_from(&change.model);
        }
        if !change.effort.is_empty() {
            self.session.settings.effort.clone_from(&change.effort);
        }
        Ok(())
    }

    fn apply_session(&mut self, e: &Event) -> Result<(), String> {
        let session = e.session.as_ref().filter(|s| !s.id.is_empty());
        let session = session.ok_or("missing session")?;
        if let Some(aside) = &session.aside
            && (!session.cwd.is_empty()
                || session.companion.is_some()
                || session.parent.is_some()
                || session.workspace.is_some()
                || session.discovery.is_some()
                || session.general
                || !session.skills.is_empty()
                || aside.policy.is_empty()
                || aside.request_hash.is_empty()
                || session.fork.is_none())
        {
            return Err("aside requires fixed policy and provenance without executable workspace or automation".into());
        }
        if let Some(parent) = &session.parent
            && (!valid_id(&parent.session) || parent.call.is_empty())
        {
            return Err(
                "a parent needs a session id of 32 lowercase hex characters and a call id".into(),
            );
        }
        self.session = (**session).clone();
        self.session.created.get_or_insert(e.time);
        Ok(())
    }

    fn apply_input(&mut self, seq: u64, input: Option<Cow<'_, Input>>) -> Result<(), String> {
        let input = input.filter(|i| !i.id.is_empty());
        let input = input.ok_or("missing input")?;
        if self.seen.contains_key(&input.id) {
            return Err(format!("duplicate input {}", input.id));
        }
        if input.mode != STEER && input.mode != QUEUE {
            return Err(format!("unknown input mode {:?}", input.mode));
        }
        for d in &mut self.delegations {
            d.paused = false;
        }
        if self.title.is_empty()
            && let Some(voice) = &input.voice
        {
            self.title = title(&voice.human);
        }
        if self.title.is_empty() {
            self.title = title(&input.text);
        }
        self.seen.insert(input.id.clone(), seq);
        self.compaction_paused = None;
        self.queue.push(input.into_owned());
        Ok(())
    }

    fn apply_discard(&mut self, e: &Event) -> Result<(), String> {
        match &e.discard {
            Some(d) if self.dequeue(&d.input) => Ok(()),
            _ => Err("discard of an input that is not queued".into()),
        }
    }

    fn apply_turn_start(&mut self, e: &Event) -> Result<(), String> {
        match &e.turn_start {
            Some(start) if self.turn.is_none() => {
                self.audit_calls.clear();
                if let Some(ids) = &mut self.seen_call_ids {
                    Arc::make_mut(ids).clear();
                }
                self.diagram_latest = 0;
                self.diagram_assistants.clear();
                self.diagram_target = None;
                self.diagram_attempts = 0;
                self.diagram_pending = None;
                // an empty id leaves the session idle, as in go.
                self.turn = (!start.id.is_empty()).then(|| start.id.clone());
                Ok(())
            }
            _ => Err("turn start while a turn is open".into()),
        }
    }

    fn apply_message(&mut self, e: &Event) -> Result<(), String> {
        let message = e.message.as_ref().ok_or("missing message")?;
        if self.turn.is_none() {
            return Err("message outside a turn".into());
        }
        self.check_nested_message(message)?;
        if !message.delegation.is_empty() {
            let child = self
                .delegations
                .iter()
                .find(|d| d.child == message.delegation);
            // a fork keeps results its source delivered, not the children.
            let copied = child.is_none() && self.session.fork.is_some();
            if message.role != crate::ROLE_USER
                || !message.input.is_empty()
                || !copied
                    && child.is_none_or(|d| {
                        !d.terminal() || d.delivered || !d.is_result_text(&message.text)
                    })
            {
                return Err("message must deliver a pending terminal delegation result".into());
            }
        }
        if !message.input.is_empty() && !self.dequeue(&message.input) {
            return Err(format!(
                "message delivers input {} that is not queued",
                message.input
            ));
        }
        if message.role == ROLE_TOOL
            && !message.failed
            && let Some(plan) = message.facts.as_ref().and_then(|f| f.plan.as_ref())
        {
            self.plan = Some(plan.clone());
        }
        if let Some(child) = self
            .delegations
            .iter_mut()
            .find(|d| d.child == message.delegation)
        {
            child.delivered = true;
        }
        self.remember_audit_calls(message);
        if !message.parent_call.is_empty() {
            return Ok(());
        }
        if message.role == crate::ROLE_ASSISTANT {
            // Go validates content hashes; the viewer retains only event references.
            self.diagram_latest = e.seq;
            self.diagram_assistants.push(e.seq);
        }
        self.messages += 1;
        Ok(())
    }

    fn check_nested_message(&self, m: &crate::Message) -> Result<(), String> {
        // ordinary turns need neither provenance lookups nor call-ID hashing.
        if m.parent_call.is_empty() && self.audit_calls.is_empty() {
            return Ok(());
        }
        self.check_audit_message(m)
    }

    fn check_audit_message(&self, m: &crate::Message) -> Result<(), String> {
        if m.parent_call.is_empty() {
            if m.role != ROLE_TOOL {
                return Ok(());
            }
            let Some((parent, _, codemode)) = self.audit_calls.get(&m.tool_call_id) else {
                return Ok(());
            };
            if !parent.is_empty() {
                return Err("nested result requires parent_call".into());
            }
            if *codemode
                && self
                    .audit_calls
                    .values()
                    .any(|(parent, open, _)| parent == &m.tool_call_id && *open)
            {
                return Err("parent result requires all nested calls to be resolved".into());
            }
            return Ok(());
        }
        if !m.input.is_empty()
            || !m.delegation.is_empty()
            || !self
                .audit_calls
                .get(&m.parent_call)
                .is_some_and(|(p, open, codemode)| p.is_empty() && *open && *codemode)
        {
            return Err("parent_call requires an unresolved codemode call".into());
        }
        if m.role == crate::ROLE_ASSISTANT && !m.tool_calls.is_empty() && m.tool_call_id.is_empty()
        {
            let mut seen = std::collections::HashSet::new();
            for c in &m.tool_calls {
                let Some(key) = call_id_key(&c.id) else {
                    return Err("nested calls require canonical server IDs".into());
                };
                if c.name == "codemode"
                    || self
                        .seen_call_ids
                        .as_ref()
                        .is_some_and(|ids| ids.contains(&key))
                    || !seen.insert(&c.id)
                {
                    return Err("invalid nested tool call".into());
                }
            }
            return Ok(());
        }
        if m.role == ROLE_TOOL
            && m.tool_calls.is_empty()
            && self
                .audit_calls
                .get(&m.tool_call_id)
                .is_some_and(|(p, open, _)| p == &m.parent_call && *open)
        {
            return Ok(());
        }
        Err("invalid nested message".into())
    }

    fn remember_audit_calls(&mut self, m: &crate::Message) {
        for c in &m.tool_calls {
            if let Some(key) = call_id_key(&c.id) {
                let ids = self
                    .seen_call_ids
                    .get_or_insert_with(|| Arc::new(HashSet::new()));
                Arc::make_mut(ids).insert(key);
            }
            // retain full identities only for parents and nested provenance.
            if c.name == "codemode" || !m.parent_call.is_empty() {
                self.audit_calls.insert(
                    c.id.clone(),
                    (m.parent_call.clone(), true, c.name == "codemode"),
                );
            }
        }
        if !self.audit_calls.is_empty()
            && m.role == ROLE_TOOL
            && let Some((_, open, _)) = self.audit_calls.get_mut(&m.tool_call_id)
        {
            *open = false;
        }
    }

    fn apply_diagram_repair(&mut self, e: &Event) {
        let Some(r) = &e.diagram_repair else { return };
        // optional evidence from older or newer servers must remain readable.
        if self.turn.as_deref() != Some(r.turn.as_str())
            || !(1..=2).contains(&r.attempt)
            || r.block == 0
            || r.target.len() != 64
            || r.diagnostic.len() > 4096
            || r.source.len() > 2 << 20
            || !matches!(r.language.as_str(), "svg" | "mermaid")
        {
            return;
        }
        if r.status == "requested" {
            if self.valid_diagram_request(r) {
                self.diagram_request_seq = e.seq;
                self.diagram_target = Some(r.clone());
                self.diagram_attempts = r.attempt;
                self.diagram_pending = Some(r.clone());
                // go derives one synthetic user message, not a transcript row.
                self.messages += 1;
            }
        } else if matches!(r.status.as_str(), "corrected" | "stopped" | "unavailable")
            && self.diagram_pending.as_ref().is_some_and(|p| {
                p.attempt == r.attempt
                    && same_diagram_target(p, r)
                    && self.valid_diagram_replacement(r)
            })
        {
            self.diagram_pending = None;
            if r.status == "corrected" {
                self.diagram_target = None;
            }
        }
    }

    fn valid_diagram_request(&self, r: &crate::DiagramRepair) -> bool {
        self.diagram_pending.is_none()
            && r.attempt == self.diagram_attempts + 1
            && r.replacement_seq == 0
            && self.diagram_latest != 0
            && (r.message_seq == 0
                || self
                    .diagram_assistants
                    .binary_search(&r.message_seq)
                    .is_ok())
            && self
                .diagram_target
                .as_ref()
                .is_none_or(|p| same_diagram_target(p, r))
    }

    fn valid_diagram_replacement(&self, r: &crate::DiagramRepair) -> bool {
        if r.status != "corrected" {
            return r.replacement_seq == 0;
        }
        self.diagram_latest > self.diagram_request_seq
            && self.diagram_latest != r.message_seq
            && (r.replacement_seq == 0 || r.replacement_seq == self.diagram_latest)
    }

    fn apply_approval(&mut self, e: &Event) -> Result<(), String> {
        match &e.approval {
            Some(a)
                if self.approval.is_none() && (self.turn.is_some() || !a.delegation.is_empty()) =>
            {
                self.approval = Some((**a).clone());
                Ok(())
            }
            _ => Err("approval outside a turn or while another waits".into()),
        }
    }

    fn apply_decision(&mut self, e: &Event) -> Result<(), String> {
        let waiting = self.approval.as_ref().map(|a| a.id.as_str());
        match &e.decision {
            Some(d) if waiting == Some(d.approval.as_str()) => {
                self.approval = None;
                Ok(())
            }
            _ => Err("decision for an approval that does not wait".into()),
        }
    }

    fn apply_question(&mut self, e: &Event) -> Result<(), String> {
        match &e.question {
            Some(q) if self.turn.is_some() && self.question.is_none() => {
                self.question = Some((**q).clone());
                Ok(())
            }
            _ => Err("question outside a turn or while another waits".into()),
        }
    }

    fn apply_answer(&mut self, e: &Event) -> Result<(), String> {
        let waiting = self.question.as_ref();
        let answer = e
            .answer
            .as_ref()
            .filter(|a| waiting.is_some_and(|q| q.id == a.question))
            .ok_or("answer for a question that does not wait")?;
        let asked = waiting.map_or(0, |q| q.questions.len());
        if !answer.answers.is_empty() && answer.answers.len() != asked {
            return Err(format!(
                "{} replies for {asked} questions",
                answer.answers.len()
            ));
        }
        self.question = None;
        Ok(())
    }

    fn apply_turn_end(&mut self, e: &Event) -> Result<(), String> {
        match &e.turn_end {
            Some(end) if self.turn.as_deref() == Some(end.id.as_str()) => {
                if end.reason == crate::EndReason::Compaction {
                    self.compaction_paused = Some(end.id.clone());
                }
                self.turn = None;
                if self
                    .approval
                    .as_ref()
                    .is_some_and(|a| a.delegation.is_empty())
                {
                    self.approval = None;
                }
                self.question = None;
                self.usage.add(end.usage);
                Ok(())
            }
            _ => Err("end of a turn that is not open".into()),
        }
    }

    fn apply_compact(&mut self, e: &Event) -> Result<(), String> {
        match &e.compact {
            // a native checkpoint only its provider and model can read
            // gives way to the whole log after a switch, so the next
            // compaction may start before the previous one.
            Some(c) if c.start <= self.messages => {
                self.compact = (**c).clone();
                Ok(())
            }
            _ => Err("compaction outside the conversation".into()),
        }
    }

    fn dequeue(&mut self, id: &str) -> bool {
        let Some(index) = self.queue.iter().position(|i| i.id == id) else {
            return false;
        };
        self.queue.remove(index);
        true
    }
}

/// A one-line title of at most 80 characters for `text`, as `event.Title`
/// makes it.
pub fn title(text: &str) -> String {
    text.split_whitespace()
        .enumerate()
        .flat_map(|(i, word)| (i != 0).then_some(' ').into_iter().chain(word.chars()))
        .take(TITLE_CHARS)
        .collect()
}

fn check_file_edit(edit: &crate::EditFacts) -> Result<(), String> {
    let clean_path = edit.path == "/"
        || (edit.path.starts_with('/')
            && edit.path[1..]
                .split('/')
                .all(|part| !part.is_empty() && part != "." && part != ".."));
    if !clean_path || edit.created {
        return Err("invalid file edit facts".into());
    }
    if !valid_content_hash(&edit.before_hash) || !valid_content_hash(&edit.after_hash) {
        return Err("file edit needs content hashes".into());
    }
    if edit.before.len() > 256 << 10 {
        return Err("invalid file edit baseline".into());
    }
    if !edit.before.is_empty() {
        use sha2::{Digest as _, Sha256};
        let hash = format!("{:x}", Sha256::digest(edit.before.as_bytes()));
        if hash[..16] != edit.before_hash {
            return Err("file edit baseline hash mismatch".into());
        }
    }
    Ok(())
}

fn valid_content_hash(hash: &str) -> bool {
    hash.len() == 16
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn valid_id(id: &str) -> bool {
    id.len() == 32
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn check_observation_label(label: &crate::Label) -> Result<(), String> {
    if label.title.trim().is_empty()
        || label.title.len() > 160
        || label.description.len() > 1024
        || label.summary.len() > 4096
        || label.briefing.len() > 1024
        || label.next.len() > 1024
        || label.through != 0
        || !label.timeline.is_empty()
    {
        return Err("invalid observation label fields".into());
    }
    if !matches!(
        label.state.as_str(),
        "working" | "waiting" | "done" | "blocked"
    ) {
        return Err("invalid observation label state".into());
    }
    Ok(())
}

fn same_diagram_target(a: &crate::DiagramRepair, b: &crate::DiagramRepair) -> bool {
    a.target == b.target
        && a.block == b.block
        && a.language == b.language
        && a.message_seq == b.message_seq
}

#[cfg(test)]
mod diagram_tests {
    use super::*;

    fn event(seq: u64, kind: &str, payload: serde_json::Value) -> Event {
        let mut wire = serde_json::json!({
            "seq": seq, "time": "2026-01-01T00:00:00Z", "type": kind,
        });
        wire[kind.replace('.', "_")] = payload;
        serde_json::from_value(wire).unwrap()
    }

    fn state() -> State {
        let mut s = State::default();
        s.apply(&event(
            1,
            "session",
            serde_json::json!({"id":"s", "cwd":"/"}),
        ))
        .unwrap();
        s.apply(&event(2, "turn.start", serde_json::json!({"id":"t"})))
            .unwrap();
        assistant(&mut s);
        s
    }

    fn assistant(s: &mut State) {
        s.apply(&event(
            s.last_seq + 1,
            "message",
            serde_json::json!({
                "role":"assistant", "text":"ordinary text is not hashed"
            }),
        ))
        .unwrap();
    }

    fn repair() -> crate::DiagramRepair {
        crate::DiagramRepair {
            turn: "t".into(),
            target: "a".repeat(64),
            message_seq: 3,
            block: 1,
            language: "svg".into(),
            attempt: 1,
            status: "requested".into(),
            ..Default::default()
        }
    }

    fn apply(s: &mut State, r: &crate::DiagramRepair) {
        let mut e = event(s.last_seq + 1, "diagram.repair", serde_json::Value::Null);
        e.diagram_repair = Some(Box::new(r.clone()));
        s.apply(&e).unwrap();
    }

    #[test]
    fn nested_call_ids_require_canonical_server_identity() {
        let id = "0123456789abcdef0123456789abcdef";
        assert_eq!(call_id_key(id), Some(*b"0123456789abcdef0123456789abcdef"));
        for invalid in [
            "call_provider",
            "inner",
            "",
            "0123456789ABCDEF0123456789ABCDEF",
        ] {
            assert!(call_id_key(invalid).is_none());
        }
        let mut s = state();
        s.apply(&event(s.last_seq + 1, "message", serde_json::json!({
            "role":"assistant", "tool_calls":[{"id":"call_provider", "name":"read_file", "arguments":{}}]
        }))).unwrap();
        assert!(s.seen_call_ids.is_none());
        assert!(s.audit_calls.is_empty());
    }

    #[test]
    fn nested_audit_rejects_reused_ordinary_call_without_retaining_its_string() {
        use serde_json::json;
        let mut s = state();
        for m in [
            json!({"role":"assistant", "tool_calls":[{"id":"22222222222222222222222222222222", "name":"read_file", "arguments":{}}]}),
            json!({"role":"tool", "tool_call_id":"22222222222222222222222222222222", "text":"ok"}),
            json!({"role":"assistant", "tool_calls":[{"id":"outer", "name":"codemode", "arguments":{}}]}),
        ] {
            s.apply(&event(s.last_seq + 1, "message", m)).unwrap();
        }
        assert_eq!(s.audit_calls.len(), 1);
        assert!(
            !s.audit_calls
                .contains_key("22222222222222222222222222222222")
        );
        let nested = json!({"role":"assistant", "parent_call":"outer", "tool_calls":[{"id":"22222222222222222222222222222222", "name":"shell", "arguments":{}}]});
        assert!(s.apply(&event(s.last_seq + 1, "message", nested)).is_err());
        let source = s.source_seq();
        let copy = s.clone();
        assert!(Arc::ptr_eq(
            s.seen_call_ids.as_ref().unwrap(),
            copy.seen_call_ids.as_ref().unwrap()
        ));
        let valid = json!({"role":"assistant", "parent_call":"outer", "tool_calls":[{"id":"11111111111111111111111111111111", "name":"shell", "arguments":{}}]});
        s.apply(&event(s.last_seq + 1, "message", valid)).unwrap();
        assert_eq!(s.source_seq(), source);
        assert!(s.observation_time(s.last_seq).is_some());
        assert!(
            !copy
                .seen_call_ids
                .as_ref()
                .unwrap()
                .contains(&call_id_key("11111111111111111111111111111111").unwrap())
        );
        assert!(
            s.seen_call_ids
                .as_ref()
                .unwrap()
                .contains(&call_id_key("11111111111111111111111111111111").unwrap())
        );
    }

    #[test]
    fn nested_audit_rejects_early_parent_result() {
        use serde_json::json;
        let mut s = state();
        for m in [
            json!({"role":"assistant", "tool_calls":[{"id":"outer", "name":"codemode", "arguments":{}}]}),
            json!({"role":"assistant", "parent_call":"outer", "tool_calls":[{"id":"11111111111111111111111111111111", "name":"shell", "arguments":{}}]}),
        ] {
            s.apply(&event(s.last_seq + 1, "message", m)).unwrap();
        }
        let seq = s.last_seq;
        let messages = s.messages;
        let outer = json!({"role":"tool", "tool_call_id":"outer", "text":"answer"});
        assert!(s.apply(&event(seq + 1, "message", outer.clone())).is_err());
        assert_eq!(s.last_seq, seq);
        assert_eq!(s.messages, messages);
        assert!(s.audit_calls.get("outer").unwrap().1);
        assert!(
            s.audit_calls
                .get("11111111111111111111111111111111")
                .unwrap()
                .1
        );
        s.apply(&event(
            seq + 1,
            "message",
            json!({"role":"tool", "parent_call":"outer", "tool_call_id":"11111111111111111111111111111111"}),
        ))
        .unwrap();
        s.apply(&event(seq + 2, "message", outer)).unwrap();
        assert!(!s.audit_calls.get("outer").unwrap().1);
        assert!(
            !s.audit_calls
                .get("11111111111111111111111111111111")
                .unwrap()
                .1
        );
    }

    #[test]
    fn nested_audit_keeps_transcript_tools_but_not_compaction_indices() {
        use serde_json::json;
        let mut s = state();
        let messages = [
            json!({"role":"assistant", "tool_calls":[{"id":"outer", "name":"codemode", "arguments":{}}]}),
            json!({"role":"assistant", "parent_call":"outer", "tool_calls":[{"id":"11111111111111111111111111111111", "name":"shell", "arguments":{}}]}),
            json!({"role":"tool", "parent_call":"outer", "tool_call_id":"11111111111111111111111111111111", "text":"audit", "facts":{"plan":{"title":"nested", "steps":[]}}}),
            json!({"role":"tool", "tool_call_id":"outer", "text":"answer"}),
        ];
        for m in messages {
            s.apply(&event(s.last_seq + 1, "message", m)).unwrap();
        }
        assert_eq!(s.messages, 3); // includes state()'s ordinary assistant.
        assert!(s.plan.is_some());
        s.apply(&event(
            s.last_seq + 1,
            "compact",
            json!({"start":3, "summary":""}),
        ))
        .unwrap();
        assert!(
            s.apply(&event(
                s.last_seq + 1,
                "compact",
                json!({"start":4, "summary":""})
            ))
            .is_err()
        );
        let invalid = json!({"role":"assistant", "parent_call":"outer", "tool_calls":[{"id":"33333333333333333333333333333333", "name":"shell", "arguments":{}}]});
        assert!(s.apply(&event(s.last_seq + 1, "message", invalid)).is_err());
    }

    #[test]
    fn repair_can_reference_an_earlier_assistant_in_the_active_turn() {
        let mut s = state();
        assistant(&mut s);
        apply(&mut s, &repair());
        assert_eq!(s.messages, 3);
        assert!(s.diagram_pending.is_some());
        s.apply(&event(
            s.last_seq + 1,
            "compact",
            serde_json::json!({"start":3, "summary":"Earlier conversation"}),
        ))
        .unwrap();
    }

    #[test]
    fn ordinary_messages_retain_only_primitive_references() {
        let mut s = state();
        for _ in 0..100 {
            assistant(&mut s);
        }
        assert_eq!(s.diagram_latest, s.last_seq);
        assert!(s.diagram_target.is_none());
        assert!(s.diagram_pending.is_none());
        assert_eq!(s.diagram_assistants.len(), 101);
    }

    #[test]
    fn repair_state_resets_at_next_turn() {
        let mut s = state();
        apply(&mut s, &repair());
        s.apply(&event(
            s.last_seq + 1,
            "turn.end",
            serde_json::json!({
                "id":"t", "status":"done"
            }),
        ))
        .unwrap();
        s.apply(&event(
            s.last_seq + 1,
            "turn.start",
            serde_json::json!({
                "id":"t"
            }),
        ))
        .unwrap();
        apply(&mut s, &repair());
        assert_eq!(s.messages, 2);
        assert_eq!(s.diagram_latest, 0);
        assert_eq!(s.diagram_assistants, [] as [u64; 0]);
        assert_eq!(s.diagram_attempts, 0);
        assert!(s.diagram_pending.is_none());
        assistant(&mut s);
        let mut r = repair();
        r.message_seq = s.last_seq;
        apply(&mut s, &r);
        assert_eq!(s.messages, 4);
    }

    #[test]
    fn invalid_requests_do_not_count() {
        for change in 0..8 {
            let mut s = state();
            let mut r = repair();
            match change {
                0 => r.message_seq = 2,
                1 => r.replacement_seq = 3,
                2 => r.attempt = 2,
                3 => r.block = 0,
                4 => r.language = "html".into(),
                5 => r.diagnostic = "x".repeat(4097),
                6 => r.turn = "other".into(),
                _ => r.source = "x".repeat((2 << 20) + 1),
            }
            apply(&mut s, &r);
            assert_eq!(s.messages, 1, "case {change}");
            assert!(s.diagram_pending.is_none());
        }
    }

    #[test]
    fn outcomes_validate_references_and_success_allows_next_block() {
        let mut s = state();
        let mut r = repair();
        apply(&mut s, &r);
        apply(&mut s, &r); // duplicate requests do not count.
        assert_eq!(s.messages, 2);
        r.status = "corrected".into();
        apply(&mut s, &r); // no replacement yet.
        assert!(s.diagram_pending.is_some());
        assistant(&mut s);
        let replacement = s.last_seq;
        r.replacement_seq = 3;
        apply(&mut s, &r);
        assert!(s.diagram_pending.is_some());
        r.replacement_seq = replacement;
        r.message_seq = replacement;
        apply(&mut s, &r);
        assert!(s.diagram_pending.is_some());
        r.message_seq = 3;
        apply(&mut s, &r);
        assert!(s.diagram_pending.is_none());
        r.status = "requested".into();
        r.attempt = 2;
        r.block = 2;
        r.replacement_seq = 0;
        apply(&mut s, &r);
        assert_eq!(s.messages, 4);
        assistant(&mut s);
        r.status = "corrected".into();
        r.replacement_seq = s.last_seq;
        apply(&mut s, &r);
        assert!(s.diagram_pending.is_none());
    }

    #[test]
    fn unsuccessful_retry_keeps_original_target_and_legacy_refs_work() {
        for legacy in [false, true] {
            let mut s = state();
            let mut r = repair();
            if legacy {
                r.message_seq = 0;
            }
            apply(&mut s, &r);
            r.status = "stopped".into();
            r.replacement_seq = 3;
            apply(&mut s, &r);
            assert!(s.diagram_pending.is_some());
            r.replacement_seq = 0;
            apply(&mut s, &r);
            r.status = "requested".into();
            r.attempt = 2;
            r.block = 2;
            apply(&mut s, &r);
            assert_eq!(s.messages, 2);
            r.block = 1;
            apply(&mut s, &r);
            assert_eq!(s.messages, 3);
        }
    }
}
