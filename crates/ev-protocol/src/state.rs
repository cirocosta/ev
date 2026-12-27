mod admission;
mod async_questions;
use admission::check_settings_event;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;

use crate::command::InputState;
use crate::event::{
    Approval, Compact, Event, Input, Plan, QUEUE, Question, ROLE_TOOL, STEER, Session, TYPE_ANSWER,
    TYPE_APPROVAL, TYPE_CLOSE, TYPE_COMPACT, TYPE_DECISION, TYPE_DISCARD, TYPE_INPUT, TYPE_MESSAGE,
    TYPE_META, TYPE_QUESTION, TYPE_SESSION, TYPE_SETTINGS, TYPE_TURN_END, TYPE_TURN_START, Usage,
};

const TITLE_CHARS: usize = 80;

/// The fold of a session log. It applies the same rules as
/// [`crate::AuthoritativeState`], so an event the server would refuse is
/// refused here too; only a type it does not know is stepped over, since
/// it comes from a newer server. Diagram repair evidence is lenient: the
/// authority validates content hashes; this fold checks transitions and
/// recent references without retaining or hashing assistant text.
///
/// Delegations can only be changed by applying events.
/// ```compile_fail
/// let mut state = ev_protocol::State::default();
/// state.delegations.clear();
/// ```
#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    pub shell_processes: HashMap<String, crate::ShellLifetime>,
    pub session: Session,
    /// Effective grouping; the creation description is immutable.
    pub project_association: Option<crate::ProjectAssociation>,
    pub project_revision: u64,
    pub project_requests: HashMap<String, crate::ProjectAssociation>,
    label_requests: HashMap<String, Arc<crate::session_labels::SetLabels>>,
    label_edit: Option<Arc<crate::session_labels::SetLabels>>,
    pub subagent_budget: crate::SubagentBudget,
    /// The start of the first input; `meta.title`, when set, wins.
    pub title: String,
    /// The title and description people set.
    pub meta: crate::event::Meta,
    /// The `meta` records made under a request id, by that id.
    pub meta_requests: HashMap<String, MetaRequest>,
    pub fork_created: HashMap<String, crate::ForkCreated>,
    pub fork_origin: Option<crate::ForkOrigin>,
    /// How many messages the log holds, including explicit turn notices.
    /// The transcript keeps the visible messages themselves.
    pub messages: usize,
    pub compact: Compact,
    /// The open turn, `None` while the session is idle.
    pub turn: Option<String>,
    pub thinking: Option<crate::ThinkingState>,
    pub(crate) thinking_closed: Vec<String>,
    pub thinking_budget: crate::ThinkingBudget,
    /// The latest recorded prompt; absent in older sessions. A transcript
    /// shares it with its prompt history.
    pub prompt: Option<Arc<crate::Prompt>>,
    /// The failed compaction turn, until a human input is accepted.
    pub compaction_paused: Option<String>,
    /// The approval that waits for a decision.
    pub approval: Option<Approval>,
    /// The question that waits for an answer.
    pub question: Option<Question>,
    async_questions: async_questions::Questions,
    pub closed: bool,
    /// The sum of the turns that ended.
    pub usage: Usage,
    /// What the companion's calls used, which `usage` leaves out.
    pub companion_usage: crate::CompanionUsage,
    /// What the last successful `plan` call wrote.
    pub plan: Option<Plan>,
    /// Accepted companion publications own generated sidebar state.
    pub label: Option<crate::Label>,
    pub observation: Option<crate::Observation>,
    /// The session's goal, `None` before one is set.
    pub goal: Option<crate::Goal>,
    last_goal_change: u64,
    pub planning: Option<crate::PlanningState>,
    /// Selected mode to apply when the open turn ends.
    pub planning_pending: Option<bool>,
    /// Changed only by `apply` and `skip`.
    pub last_seq: u64,

    // only start appends; child and call identities never change.
    delegations: Vec<crate::DelegationState>,
    delegation_children: HashMap<String, usize>,
    delegation_calls: HashSet<String>,
    // pause marks the existing prefix; later starts append unpaused.
    paused_delegations: usize,
    message_seqs: Vec<u64>,
    diagram_latest: u64,
    diagram_assistants: Vec<u64>,
    diagram_request_seq: u64,
    diagram_target: Option<Arc<crate::DiagramRepair>>,
    diagram_attempts: u64,
    diagram_pending: Option<Arc<crate::DiagramRepair>>,
    planning_calls: Vec<String>,
    queue: Vec<Input>,
    seen: HashMap<String, (u64, InputState)>,
    last_delivered_seq: Option<u64>,
    observation_sources: Vec<(u64, crate::Time)>,
    observation_seen: HashMap<String, crate::Observation>,
}

/// A `meta` record made under a request id, which a repeat answers. It
/// keeps a digest of the text rather than the text.
#[derive(Debug, Clone, PartialEq)]
pub struct MetaRequest {
    pub seq: u64,
    /// The receipt of the title the record wrote, if it wrote one.
    pub title_edit: Option<crate::command::TitleEdit>,
    content: [u8; 32],
}

impl MetaRequest {
    /// Whether `change` sets what the record set.
    pub fn same_content(&self, change: &crate::MetaChange) -> bool {
        self.content == meta_content(change)
    }
}

fn meta_content(change: &crate::MetaChange) -> [u8; 32] {
    use sha2::{Digest as _, Sha256};
    let fields = if change.session_authored {
        serde_json::to_vec(&(true, &change.proposal))
    } else {
        serde_json::to_vec(&(&change.title, &change.description))
    }
    .expect("metadata is serializable");
    Sha256::digest(fields).into()
}

/// Payloads an owner took out of an event, so the fold keeps them without a
/// copy: the input of an input event, or the prompt of a prompt event.
#[derive(Debug, Default)]
pub struct Moved {
    pub input: Option<Box<Input>>,
    pub prompt: Option<Box<crate::Prompt>>,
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
    /// The recorded delegations in start order.
    pub fn delegations(&self) -> &[crate::DelegationState] {
        &self.delegations
    }

    /// Look up a recorded delegation by its child session ID.
    pub fn delegation(&self, child: &str) -> Option<&crate::DelegationState> {
        self.delegation_children
            .get(child)
            .map(|&i| &self.delegations[i])
    }

    pub fn effective_project_id(&self) -> Option<&str> {
        self.project_association
            .as_ref()
            .map(|a| a.project_id.as_str())
            .or(self.session.project_id.as_deref())
    }

    /// An explicit empty set also supersedes the legacy project.
    pub fn explicit_labels(&self) -> Option<&[crate::session_labels::Label]> {
        self.label_edit
            .as_ref()
            .map(|edit| edit.labels.as_slice())
            .or(self.session.labels.as_deref())
    }

    pub fn effective_labels(&self) -> Cow<'_, [crate::session_labels::Label]> {
        if let Some(labels) = self.explicit_labels() {
            return Cow::Borrowed(labels);
        }
        if let Some(project) = self.effective_project_id() {
            return Cow::Owned(vec![crate::session_labels::Label {
                id: format!("project:{project}"),
                name: project.to_owned(),
            }]);
        }
        Cow::Borrowed(&[])
    }

    pub fn label_revision(&self) -> u64 {
        self.label_edit.as_ref().map_or_else(
            || {
                if self.session.labels.is_some() {
                    0
                } else {
                    self.project_revision
                }
            },
            |edit| edit.expected_revision + 1,
        )
    }

    pub fn label_request(&self, id: &str) -> Option<&crate::session_labels::SetLabels> {
        self.label_requests.get(id).map(AsRef::as_ref)
    }

    pub(super) fn check_labels_event(&self, e: &Event) -> Result<(), String> {
        let edit = e.labels_set.as_deref().ok_or("missing label set")?;
        if self.session.companion.is_some()
            || !valid_id(&edit.request_id)
            || self.session.incarnation.as_deref().unwrap_or_default() != edit.expected_incarnation
        {
            return Err("label edit requires a request id and the recorded incarnation".into());
        }
        if edit.expected_revision != self.label_revision() || edit.expected_revision == u64::MAX {
            return Err("label revision changed".into());
        }
        if self.label_requests.contains_key(&edit.request_id) {
            return Err("label request identity already used".into());
        }
        crate::session_labels::check_set(&edit.labels).map_err(str::to_owned)
    }

    pub(super) fn check_subagent_budget(&self, event: &Event) -> Result<(), String> {
        let change = event
            .delegation_budget
            .as_deref()
            .ok_or("missing delegation budget")?;
        if !valid_id(&self.session.id)
            || self.session.parent.is_some()
            || self.session.companion.is_some()
            || (self.closed && !(change.is_released() || change.is_imported()))
        {
            return Err("only an open root can admit subagents".into());
        }
        if change.is_imported() {
            let binding = self
                .delegation(&change.child.session)
                .ok_or("historical import needs a complete direct binding")?;
            if change.parent.session != self.session.id
                || !change.parent.machine.is_empty()
                || change.call != binding.call
                || change.child.machine != binding.machine
                || change.max_active_subagents.is_some()
                || binding.tree_budget
            {
                return Err("invalid historical direct child import".into());
            }
        }
        self.subagent_budget.check(change)
    }

    pub(super) fn check_project_association(&self, e: &Event) -> Result<(), String> {
        let change = e
            .project_association
            .as_deref()
            .ok_or("missing project association")?;
        if self.closed || self.session.parent.is_some() || self.session.companion.is_some() {
            return Err("only open root normal sessions can move projects".into());
        }
        if !valid_id(&change.request_id) || !valid_id(&change.project_id) {
            return Err("association requires lowercase 32-hex request and project ids".into());
        }
        if change.expected_revision != self.project_revision || self.project_revision == u64::MAX {
            return Err("project association revision changed".into());
        }
        if self.project_requests.contains_key(&change.request_id) {
            return Err("project association request identity already used".into());
        }
        Ok(())
    }

    fn apply_meta(&mut self, e: &Event) -> Result<(), String> {
        self.check_meta_event(e)?;
        let change = e.meta.as_deref().expect("validated metadata");
        self.meta.edit(change, e.seq, e.time);
        // an assistant whose name is removed has none of a chapter before
        if self.session.assistant.is_some()
            && self.meta.title.is_none()
            && self.meta.title_revision > 0
        {
            crate::ASSISTANT_TITLE.clone_into(&mut self.title);
        }
        if !change.request.is_empty() {
            let title_edit = change.title.as_ref().map(|_| crate::command::TitleEdit {
                seq: e.seq,
                title: self.meta.title.clone(),
            });
            let request = MetaRequest {
                seq: e.seq,
                title_edit,
                content: meta_content(change),
            };
            self.meta_requests.insert(change.request.clone(), request);
        }
        Ok(())
    }

    /// Folds the next persisted event into the state. An inconsistent
    /// event leaves the state unchanged.
    pub fn apply(&mut self, e: &Event) -> Result<(), FoldError> {
        self.apply_with(e, Moved::default())
    }

    /// Folds the next event as [`State::apply`] does, given payloads taken
    /// out of it (`e.input` or `e.prompt` is then `None`), so the state
    /// keeps them without a copy.
    pub fn apply_with(&mut self, e: &Event, moved: Moved) -> Result<(), FoldError> {
        self.check_envelope(e)?;
        let fail = |message| FoldError {
            seq: e.seq,
            message,
        };
        let result = match e.kind.as_str() {
            "delegation.budget" => self.check_subagent_budget(e).and_then(|()| {
                self.subagent_budget
                    .apply(e.delegation_budget.as_deref().expect("validated budget"))
            }),
            crate::TYPE_DELEGATION => self.apply_delegation(e),
            TYPE_SESSION => self.apply_session(e),
            crate::TYPE_WORKSPACE_SOURCES => {
                if let (Some(volume), Some(sources)) =
                    (&mut self.session.volume, &e.workspace_sources)
                {
                    volume.inputs.clone_from(&sources.inputs);
                }
                Ok(())
            }
            "project.association" => self.check_project_association(e).map(|()| {
                let change = e
                    .project_association
                    .as_deref()
                    .expect("validated association");
                self.project_requests
                    .insert(change.request_id.clone(), change.clone());
                self.project_association = Some(change.clone());
                self.project_revision += 1;
            }),
            crate::session_labels::EVENT => self.apply_labels(e),
            crate::TYPE_FILE_EDIT => self.apply_file_edit(e),
            crate::TYPE_SHELL_LIFECYCLE => self.apply_shell_lifecycle(e),
            TYPE_INPUT => self.apply_input(
                e.seq,
                match moved.input {
                    Some(input) => Some(Cow::Owned(*input)),
                    None => e.input.as_deref().map(Cow::Borrowed),
                },
            ),
            TYPE_DISCARD => self.apply_discard(e),
            crate::async_question::EVENT => self.apply_async_record(e),
            TYPE_TURN_START => self.apply_turn_start(e),
            TYPE_MESSAGE => self.apply_message(e),
            crate::TYPE_THINKING => self.apply_thinking(e),
            crate::TYPE_PROMPT => self.apply_prompt(match moved.prompt {
                Some(prompt) => Some(Cow::Owned(*prompt)),
                None => e.prompt.as_deref().map(Cow::Borrowed),
            }),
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
                self.close_async_questions();
                self.closed = true;
                Ok(())
            }
            TYPE_SETTINGS => self.apply_settings(e),
            crate::TYPE_PLANNING => self.apply_planning(e),
            crate::TYPE_GOAL => self.apply_goal(e),
            crate::TYPE_OBSERVATION => self.apply_observation(e),
            crate::TYPE_FORK_CREATED => self.check_fork_created(e).map(|()| {
                let fork = e.fork_created.as_deref().expect("validated fork receipt");
                self.fork_created.insert(fork.session.clone(), fork.clone());
            }),
            crate::TYPE_FORK_ORIGIN => self.check_fork_origin(e).map(|()| {
                self.fork_origin = e.fork_origin.as_deref().cloned();
            }),
            TYPE_META => self.apply_meta(e),
            // types this build does not know carry nothing this fold needs.
            _ => Ok(()),
        };
        result.map_err(fail)?;
        self.last_seq = e.seq;
        if !human_shell(e)
            && matches!(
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
            )
        {
            self.observation_sources.push((e.seq, e.time));
        }
        Ok(())
    }

    fn apply_labels(&mut self, e: &Event) -> Result<(), String> {
        self.check_labels_event(e)?;
        let edit = Arc::new(e.labels_set.as_deref().expect("validated labels").clone());
        self.label_requests
            .insert(edit.request_id.clone(), edit.clone());
        self.label_edit = Some(edit);
        Ok(())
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
        self.seen.get(id).map(|(seq, _)| *seq)
    }

    /// The accepting sequence and current resolution of a recorded input.
    pub fn input_status(&self, id: &str) -> Option<(u64, InputState)> {
        self.seen.get(id).cloned()
    }

    /// Whether this input is the latest delivery, without reading its text.
    pub fn is_last_delivered_input(&self, id: &str) -> bool {
        matches!(
            self.seen.get(id),
            Some((_, InputState::Delivered { resolved_seq, .. }))
                if Some(*resolved_seq) == self.last_delivered_seq
        )
    }

    /// The newest recorded source event, excluding generated updates and metadata.
    pub fn source_seq(&self) -> u64 {
        self.observation_sources.last().map_or(0, |(seq, _)| *seq)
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
        self.check_observation_event(e)?;
        let observation = e.observation.as_deref().expect("validated observation");
        if self.observation_seen.contains_key(&observation.exchange) {
            return Ok(());
        }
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
        if let Some(call) = &observation.call {
            self.companion_usage.add(call);
        }
        self.observation = Some(observation.clone());
        self.observation_seen
            .insert(observation.exchange.clone(), observation.clone());
        Ok(())
    }

    fn check_observation(&self, observation: &crate::Observation) -> Result<(), String> {
        if self.closed {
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
        self.check_delegation_event(e)?;
        let change = e.delegation.as_ref().expect("validated delegation");
        match change.action.as_str() {
            "pause" => {
                for delegation in &mut self.delegations[self.paused_delegations..] {
                    delegation.paused = true;
                }
                self.paused_delegations = self.delegations.len();
            }
            "start" => {
                self.delegation_children
                    .insert(change.child.clone(), self.delegations.len());
                self.delegation_calls.insert(change.call.clone());
                self.delegations.push(crate::DelegationState {
                    tree_budget: change.tree_budget,
                    max_active_subagents: change.max_active_subagents,
                    child: change.child.clone(),
                    call: change.call.clone(),
                    machine: change.machine.clone(),
                    task: change.task.clone(),
                    cwd: change.cwd.clone(),
                    permissions: "full-access".into(),
                    status: change.status.clone(),
                    remote_launch: change.remote_launch,
                    owns: change.owns.clone(),
                    ..Default::default()
                });
            }
            "update" => {
                let delegation = &mut self.delegations[self.delegation_children[&change.child]];
                delegation.status.clone_from(&change.status);
                delegation.text.clone_from(&change.text);
                delegation.reason = change.reason;
                delegation.stop_requested |= change.stop;
                if change.remote_launch.is_some() {
                    delegation.remote_launch = change.remote_launch;
                    delegation.remote_reservation_ready = false;
                }
                delegation.remote_reservation_ready |= change.remote_reservation_ready;
                if !change.machine.is_empty() {
                    delegation.machine.clone_from(&change.machine);
                }
            }
            _ => unreachable!("validated delegation action"),
        }
        Ok(())
    }

    fn apply_file_edit(&mut self, e: &Event) -> Result<(), String> {
        self.check_file_edit_event(e)?;
        if let (Some(planning), Some(edit)) = (&self.planning, &e.file_edit) {
            let absolute = format!(
                "{}/{}",
                self.session.cwd.trim_end_matches('/'),
                planning.path
            );
            if edit.edit.path == planning.path || edit.edit.path == absolute {
                self.clear_proposal();
            }
        }
        self.messages += 1;
        Ok(())
    }

    fn clear_proposal(&mut self) {
        if let Some(planning) = &mut self.planning {
            planning.proposal = None;
        }
        self.planning_calls.clear();
    }

    fn apply_planning(&mut self, e: &Event) -> Result<(), String> {
        let change = e.planning.as_ref().ok_or("missing planning")?;
        if self.turn.is_some() {
            self.planning_pending =
                (change.enabled != self.planning_enabled()).then_some(change.enabled);
        } else if change.enabled != self.planning_enabled() {
            self.set_planning(change.enabled);
        }
        Ok(())
    }

    fn set_planning(&mut self, enabled: bool) {
        self.clear_proposal();
        self.planning = Some(crate::PlanningState {
            enabled,
            proposal: None,
            path: format!(".ev.local/plans/{}.md", self.session.id),
        });
    }

    pub fn planning_enabled(&self) -> bool {
        self.planning.as_ref().is_some_and(|plan| plan.enabled)
    }

    pub fn planning_selected(&self) -> bool {
        self.planning_pending
            .unwrap_or_else(|| self.planning_enabled())
    }

    pub fn planning_selection_blocker(&self) -> Option<&'static str> {
        if self.closed {
            Some("Plan mode requires an open session")
        } else {
            self.planning_goal_blocker()
        }
    }

    /// Implementation cannot race work that will start another turn.
    pub fn planning_switch_ready(&self) -> Result<(), String> {
        self.planning_switch_blocker()
            .map_or(Ok(()), |why| Err(why.to_owned()))
    }

    /// Why a mode switch is refused now, in the server's words; `None`
    /// when it is not. The words are fixed, so a caller that asks on
    /// every rebuild of a snapshot allocates nothing.
    pub fn planning_switch_blocker(&self) -> Option<&'static str> {
        if self.closed
            || self.turn.is_some()
            || !self.queue.is_empty()
            || self
                .delegations
                .iter()
                .any(|d| !d.terminal() || !d.delivered)
        {
            return Some(
                "Plan mode requires an idle, open session; stop or finish pending work first",
            );
        }
        self.planning_goal_blocker()
    }

    fn planning_goal_blocker(&self) -> Option<&'static str> {
        if self
            .goal
            .as_ref()
            .is_some_and(|g| g.status == crate::GOAL_WORKING)
        {
            return Some("Pause or clear the goal before changing Plan mode");
        }
        None
    }

    /// The last change to the current goal, including a goal set by Plan input.
    pub fn goal_revision(&self) -> u64 {
        self.last_goal_change
            .max(self.goal.as_ref().map_or(0, |goal| goal.since))
    }

    fn apply_goal(&mut self, e: &Event) -> Result<(), String> {
        let change = e.goal.as_ref().ok_or("missing goal")?;
        if change.action == crate::GOAL_SET {
            self.goal = Some(crate::Goal::set(change, e.seq));
        } else {
            self.goal
                .as_mut()
                .filter(|g| g.id == change.id)
                .ok_or_else(|| format!("no goal {}", change.id))?
                .apply(change)?;
        }
        if change.action != crate::GOAL_AUDIT {
            self.last_goal_change = e.seq;
        }
        Ok(())
    }

    fn apply_settings(&mut self, e: &Event) -> Result<(), String> {
        check_settings_event(e)?;
        let change = e.settings.as_ref().expect("validated settings");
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
        Self::check_session_event(e)?;
        let session = e.session.as_ref().expect("validated session");
        self.session = (**session).clone();
        self.session.settings.permissions = "full-access".into();
        self.session.created = Some(e.time);
        // its first message is one of many, not what it is about.
        if let Some(assistant) = &self.session.assistant {
            let title = assistant.title.as_deref();
            title
                .unwrap_or(crate::ASSISTANT_TITLE)
                .clone_into(&mut self.title);
        }
        Ok(())
    }

    fn apply_input(&mut self, seq: u64, input: Option<Cow<'_, Input>>) -> Result<(), String> {
        self.check_input_event(input.as_deref())?;
        let input = input.expect("validated input");
        // a compaction request answers no plan and resumes no delegation:
        // its turn sends the model nothing.
        if !input.compact {
            self.clear_proposal();
            for d in &mut self.delegations[..std::mem::take(&mut self.paused_delegations)] {
                d.paused = false;
            }
        }
        if input.implementation.is_some()
            && let Some(planning) = &mut self.planning
        {
            if planning.enabled
                && let Some(plan) = input.implementation.as_ref().filter(|p| p.goal)
            {
                self.goal = Some(crate::Goal::set(
                    &crate::GoalChange {
                        id: input.id.clone(),
                        objective: plan.content.clone(),
                        ..Default::default()
                    },
                    seq,
                ));
            }
            planning.enabled = false;
        }
        if self.title.is_empty()
            && let Some(voice) = &input.voice
        {
            self.title = title(&voice.human);
        }
        if self.title.is_empty() && input.from != crate::INPUT_FROM_HUMAN_SHELL {
            self.title = title(&input.text);
        }
        self.seen
            .insert(input.id.clone(), (seq, InputState::Queued));
        self.compaction_paused = None;
        self.queue.push(input.into_owned());
        Ok(())
    }

    fn apply_discard(&mut self, e: &Event) -> Result<(), String> {
        self.check_discard_event(e)?;
        let discard = e.discard.as_ref().expect("validated discard");
        self.finish_async_attempt(&discard.input, crate::async_question::Status::Closed);
        self.dequeue(&discard.input, |input| {
            if discard.consumed(input) {
                InputState::Consumed {
                    resolved_seq: e.seq,
                }
            } else {
                InputState::Discarded {
                    resolved_seq: e.seq,
                }
            }
        });
        Ok(())
    }

    fn apply_turn_start(&mut self, e: &Event) -> Result<(), String> {
        self.check_turn_start_event(e)?;
        let start = e.turn_start.as_ref().expect("validated turn start");
        self.messages += usize::from(!start.notice.is_empty());
        self.planning_calls.clear();
        self.clear_async_calls();
        self.thinking = None;
        self.thinking_closed.clear();
        self.thinking_budget = crate::ThinkingBudget::default();
        self.diagram_latest = 0;
        self.diagram_assistants.clear();
        self.diagram_target = None;
        self.diagram_attempts = 0;
        self.diagram_pending = None;
        self.turn = (!start.id.is_empty()).then(|| start.id.clone());
        Ok(())
    }

    fn apply_prompt(&mut self, prompt: Option<Cow<'_, crate::Prompt>>) -> Result<(), String> {
        let prompt = prompt.ok_or("missing prompt")?;
        self.check_prompt(&prompt)?;
        self.prompt = Some(Arc::new(prompt.into_owned().shared()));
        Ok(())
    }

    // the authority folds a message from its line with only the fields
    // authority::message::view_message copies; reading another here, or
    // in check_message_event, needs it copied there too.
    fn apply_message(&mut self, e: &Event) -> Result<(), String> {
        self.check_message_event(e)?;
        let message = e.message.as_ref().expect("validated message");
        if message.human_shell {
            return Ok(());
        }
        if message.role == crate::ROLE_ASSISTANT
            && self.planning.as_ref().is_some_and(|p| p.enabled)
        {
            self.planning_calls.extend(
                message
                    .tool_calls
                    .iter()
                    .filter(|c| c.name == "present_plan")
                    .map(|c| c.id.clone()),
            );
        }
        if message.role == ROLE_TOOL {
            let mut pending = false;
            self.planning_calls.retain(|id| {
                let matches = id == &message.tool_call_id;
                pending |= matches;
                !matches
            });
            if pending
                && !message.failed
                && !message.skipped
                && !message.interrupted
                && self.queue.is_empty()
                && let Some(proposal) = message.facts.as_ref().and_then(|f| f.proposal.as_ref())
                && !proposal.version.is_empty()
                && let Some(planning) = self.planning.as_mut().filter(|p| p.enabled)
            {
                planning.proposal = Some(proposal.clone());
            }
        }
        self.track_async_calls(message);
        if !message.input.is_empty() {
            self.finish_async_attempt(&message.input, crate::async_question::Status::Journaled);
            let turn = self.turn.clone();
            self.dequeue(&message.input, |_| InputState::Delivered {
                resolved_seq: e.seq,
                turn,
            });
        }
        if message.role == ROLE_TOOL
            && !message.failed
            && let Some(plan) = message.facts.as_ref().and_then(|f| f.plan.as_ref())
        {
            self.plan = Some(plan.clone());
        }
        // a folded delegation always names its child, so most messages skip this.
        if !message.delegation.is_empty()
            && let Some(&i) = self.delegation_children.get(&message.delegation)
        {
            self.delegations[i].delivered = true;
        }
        if message.role == crate::ROLE_ASSISTANT {
            // the authority validates content hashes; the viewer retains only
            // event references.
            self.diagram_latest = e.seq;
            self.diagram_assistants.push(e.seq);
        }
        self.messages += 1;
        self.message_seqs.push(e.seq);
        Ok(())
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
                let repair = Arc::new((**r).clone());
                self.diagram_target = Some(Arc::clone(&repair));
                self.diagram_attempts = r.attempt;
                self.diagram_pending = Some(repair);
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
        self.check_approval_event(e)?;
        self.approval = Some((**e.approval.as_ref().expect("validated approval")).clone());
        Ok(())
    }

    fn apply_decision(&mut self, e: &Event) -> Result<(), String> {
        self.check_decision_event(e)?;
        self.approval = None;
        Ok(())
    }

    fn apply_question(&mut self, e: &Event) -> Result<(), String> {
        self.check_question_event(e)?;
        self.question = Some((**e.question.as_ref().expect("validated question")).clone());
        Ok(())
    }

    fn apply_answer(&mut self, e: &Event) -> Result<(), String> {
        self.check_answer_event(e)?;
        self.question = None;
        Ok(())
    }

    fn apply_turn_end(&mut self, e: &Event) -> Result<(), String> {
        self.check_turn_end_event(e)?;
        let end = e.turn_end.as_ref().expect("validated turn end");
        self.end_async_turn(end.status == "done");
        if end.status != "done" {
            self.clear_proposal();
        }
        self.planning_calls.clear();
        if end.reason == crate::EndReason::Compaction {
            self.compaction_paused = Some(end.id.clone());
        }
        self.thinking = None;
        self.turn = None;
        if let Some(enabled) = self.planning_pending.take() {
            self.set_planning(enabled);
        }
        if self
            .approval
            .as_ref()
            .is_some_and(|a| a.delegation.is_empty())
        {
            self.approval = None;
        }
        self.question = None;
        self.usage.add(end.usage);
        if let Some(goal) = self
            .goal
            .as_mut()
            .filter(|g| !end.goal.is_empty() && g.id == end.goal)
        {
            let tokens = u64::try_from(end.usage.input_tokens.max(0)).unwrap_or_default()
                + u64::try_from(end.usage.output_tokens.max(0)).unwrap_or_default();
            goal.tokens_used = goal.tokens_used.saturating_add(tokens);
        }
        Ok(())
    }

    fn apply_compact(&mut self, e: &Event) -> Result<(), String> {
        self.check_compact_event(e)?;
        self.compact = (**e.compact.as_ref().expect("validated compaction")).clone();
        Ok(())
    }

    fn dequeue(&mut self, id: &str, resolve: impl FnOnce(&Input) -> InputState) {
        let index = self
            .queue
            .iter()
            .position(|i| i.id == id)
            .expect("validated queued input");
        let input = self.queue.remove(index);
        let (_, state) = self.seen.get_mut(id).expect("queued input was recorded");
        *state = resolve(&input);
        // Shell runs and compaction consume the user's next request without
        // delivering a model message. A discarded draft does not supersede one.
        match state {
            InputState::Delivered { resolved_seq, .. } => {
                self.last_delivered_seq = Some(*resolved_seq);
            }
            InputState::Consumed { .. } => self.last_delivered_seq = None,
            InputState::Queued | InputState::Discarded { .. } => {}
        }
    }
}

/// A one-line title of at most 80 characters for `text`, as `event.Title`
/// makes it.
pub fn title(text: &str) -> String {
    let text = text.trim_start();
    let mut out = String::with_capacity(text.len().min(TITLE_CHARS));
    let mut left = TITLE_CHARS;
    let mut space = false;
    for ch in text.chars() {
        if ch.is_whitespace() {
            space = true;
            continue;
        }
        // Only another word makes the separator part of the title.
        // The separator itself can be the last character that fits.
        if space {
            out.push(' ');
            space = false;
            left -= 1;
            if left == 0 {
                break;
            }
        }
        out.push(ch);
        left -= 1;
        if left == 0 {
            break;
        }
    }
    out
}

/// Whether `e` belongs to a direct shell command rather than a conversation.
fn human_shell(e: &Event) -> bool {
    match e.kind.as_str() {
        TYPE_INPUT => e
            .input
            .as_ref()
            .is_some_and(|i| i.from == crate::INPUT_FROM_HUMAN_SHELL),
        TYPE_MESSAGE => e.message.as_ref().is_some_and(|m| m.human_shell),
        TYPE_TURN_START => e.turn_start.as_ref().is_some_and(|t| t.human_shell),
        TYPE_TURN_END => e.turn_end.as_ref().is_some_and(|t| t.human_shell),
        TYPE_DISCARD => e.discard.as_ref().is_some_and(|d| {
            matches!(
                d.reason.as_str(),
                crate::HUMAN_SHELL_CONSUMED | crate::HUMAN_SHELL_UNSTARTED
            )
        }),
        _ => false,
    }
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
    if !crate::is_lower_hex(&edit.before_hash, 16) || !crate::is_lower_hex(&edit.after_hash, 16) {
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

fn valid_id(id: &str) -> bool {
    crate::is_lower_hex(id, 32)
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
