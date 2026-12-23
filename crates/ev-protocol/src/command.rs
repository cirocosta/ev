//! The commands a client sends to a session: `POST
//! /v1/sessions/{id}/commands`. The server and its clients share these
//! request types, so the wire shape has one definition.
//!
//! Requests decode strictly: an unknown field is refused, unlike the
//! persisted records some of these become, which decode leniently.
//!
//! The commands share three rules. One that creates something carries the
//! `id` the client chose for it, which makes a repeat safe. One that must
//! not overwrite a newer change carries `expect`, what the client last saw.
//! Commands check session control except `control.claim`, `control.release`, `voice.record`,
//! and guarded inputs, interrupts or decisions that opt in to taking
//! control on acceptance.
use serde::{Deserialize, Serialize};

use crate::{
    Attachment, Edited, PlanImplementation, ProjectAssociationAck, Reply, Review, VoiceInput,
};

/// One command, tagged by `type`: what it changes, then how.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Command {
    /// Takes control of the session from whoever holds it.
    #[serde(rename = "control.claim")]
    Claim(Claim),
    /// Gives control back, if the client holds it.
    #[serde(rename = "control.release")]
    Release(Claim),
    #[serde(rename = "input.submit")]
    Input(InputCommand),
    #[serde(rename = "input.submit_plan")]
    PlanInput(PlanInputCommand),
    /// Runs one command explicitly submitted by the session controller.
    #[serde(rename = "shell.run")]
    Shell(ShellCommand),
    /// Withdraws a queued input.
    #[serde(rename = "input.discard")]
    Discard(Discard),
    /// Requests cancellation of the running turn.
    #[serde(rename = "turn.interrupt")]
    Interrupt(Interrupt),
    #[serde(rename = "approval.decide")]
    Decide(Decide),
    #[serde(rename = "question.answer")]
    Answer(AnswerCommand),
    /// Switches provider, model or effort for later turns.
    #[serde(rename = "settings.change")]
    Configure(Configure),
    #[serde(rename = "meta.change")]
    Meta(Meta),
    #[serde(rename = "planning.set")]
    Planning(Planning),
    #[serde(rename = "goal.set")]
    GoalSet(GoalSet),
    #[serde(rename = "goal.edit")]
    GoalEdit(GoalEdit),
    #[serde(rename = "goal.pause")]
    GoalPause(GoalGuard),
    #[serde(rename = "goal.resume")]
    GoalResume(GoalGuard),
    #[serde(rename = "goal.clear")]
    GoalClear(GoalGuard),
    /// Moves the session to another work project.
    #[serde(rename = "project.move")]
    Project(Project),
    /// Records what a voice conversation did.
    #[serde(rename = "voice.record")]
    Voice(VoiceEvent),
}

/// UTF-8 byte ceiling for one literal shell command.
pub const MAX_SHELL_COMMAND_BYTES: usize = 64 << 10;

/// The literal command to run in this session; `id` makes acceptance repeat-safe.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ShellCommand {
    pub id: String,
    pub command: String,
    /// The session incarnation the client observed.
    #[serde(
        default,
        deserialize_with = "crate::present_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_incarnation: Option<String>,
}

/// A command with no fields.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Empty {}

/// Optionally fences a command to the session incarnation the client saw.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SessionGuard {
    #[serde(
        default,
        deserialize_with = "crate::present_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_incarnation: Option<String>,
}

/// Takes control, optionally fencing the session incarnation.
pub type Claim = SessionGuard;

/// Optionally fences a goal action to the session and goal the client saw.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GoalGuard {
    #[serde(
        default,
        deserialize_with = "crate::present_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_incarnation: Option<String>,
    #[serde(
        default,
        deserialize_with = "present_goal",
        skip_serializing_if = "Option::is_none"
    )]
    pub expect: Option<ExpectGoal>,
    /// Take control only when a fresh guarded action is admitted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub take_control: bool,
}

fn present_goal<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<ExpectGoal>, D::Error> {
    ExpectGoal::deserialize(deserializer).map(Some)
}

/// Conditions on one submission. These are never part of a journaled input.
#[derive(Clone, Copy, Debug, Default)]
pub struct SubmitOptions<'a> {
    /// The session selected by the user on a server with guarded input.
    pub expected_incarnation: Option<&'a str>,
    /// Require the journal that acknowledged the Plan selection.
    pub plan_lineage: Option<&'a str>,
    /// Require the selected mode, including a pending selection, for a queue.
    pub expected_planning: Option<bool>,
    /// Transfer control only if a fresh, guarded input is admitted.
    pub take_control: bool,
}

impl<'a> From<Option<&'a str>> for SubmitOptions<'a> {
    fn from(expected_incarnation: Option<&'a str>) -> Self {
        Self {
            expected_incarnation,
            ..Self::default()
        }
    }
}

impl SubmitOptions<'_> {
    /// A replacement journal must reject this submission.
    pub fn is_guarded(self) -> bool {
        self.expected_incarnation.is_some() || self.plan_lineage.is_some()
    }

    /// Check the combination before the client sends or the owner dispatches
    /// a special request such as compaction or Plan implementation.
    pub fn check(self, input: &crate::Input) -> Result<(), String> {
        if self
            .expected_incarnation
            .is_some_and(|s| s.trim().is_empty())
        {
            return Err("empty expected incarnation".into());
        }
        if self.plan_lineage.is_some_and(|s| s.trim().is_empty()) {
            return Err("empty plan lineage".into());
        }
        if self.expected_planning.is_some() {
            if self.plan_lineage.is_none() {
                return Err("expected planning needs a plan lineage".into());
            }
            if input.mode != crate::QUEUE {
                return Err("a staged Plan draft must be queued".into());
            }
        }
        if self.plan_lineage.is_none() && !self.take_control {
            return Ok(());
        }
        if input.implementation.is_some()
            || input.plan_revision.is_some()
            || input.review.is_some()
            || input.resume.is_some()
            || input.voice.is_some()
            || input.compact
            || (input.text.trim().is_empty() && input.attachments.is_empty())
        {
            return Err(if self.plan_lineage.is_some() {
                "Plan input requires ordinary nonempty input"
            } else {
                "taking control requires ordinary nonempty input"
            }
            .into());
        }
        if self.take_control {
            let targeted = match input.mode.as_str() {
                crate::QUEUE => input.turn.is_none(),
                crate::STEER => input
                    .turn
                    .as_deref()
                    .is_some_and(|turn| !turn.trim().is_empty()),
                _ => false,
            };
            if self.expected_incarnation.is_none() || !targeted {
                return Err(
                    "taking control requires an incarnation and a queue or targeted steer".into(),
                );
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InputCommand {
    pub id: String,
    /// The session incarnation the client observed.
    #[serde(
        default,
        deserialize_with = "crate::present_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_incarnation: Option<String>,
    /// Transfer control only with a new accepted input. Replays keep the
    /// current controller even if the original command requested a transfer.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub take_control: bool,
    pub text: String,
    /// `steer` or `queue`.
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume: Option<Box<str>>,
    /// The running turn this steering input is for; see
    /// [`crate::Input::turn`]. A server older than the field refuses it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub turn: Option<Box<str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub implementation: Option<PlanImplementation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan_revision: Option<Box<str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<Review>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice: Option<VoiceInput>,
    /// Compact the conversation instead of sending text; see
    /// [`crate::Input::compact`].
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub compact: bool,
}
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlanInputCommand {
    pub lineage: String,
    /// A staged queue must still see this selected mode (including a pending selection).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_planning: Option<bool>,
    pub input: InputCommand,
}

impl From<InputCommand> for crate::Input {
    fn from(value: InputCommand) -> Self {
        Self {
            id: value.id,
            text: value.text,
            mode: value.mode,
            resume: value.resume,
            turn: value.turn,
            implementation: value.implementation,
            plan_revision: value.plan_revision,
            review: value.review,
            attachments: value.attachments,
            voice: value.voice,
            compact: value.compact,
            from: String::new(),
            schedule: String::new(),
        }
    }
}
/// Leaves out `from`: the server that receives the command records it.
impl From<&crate::Input> for InputCommand {
    fn from(value: &crate::Input) -> Self {
        Self {
            id: value.id.clone(),
            expected_incarnation: None,
            take_control: false,
            text: value.text.clone(),
            mode: value.mode.clone(),
            resume: value.resume.clone(),
            turn: value.turn.clone(),
            implementation: value.implementation.clone(),
            plan_revision: value.plan_revision.clone(),
            review: value.review.clone(),
            attachments: value.attachments.clone(),
            voice: value.voice.clone(),
            compact: value.compact,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Discard {
    pub input: String,
}

/// Without `expect`, whichever turn runs is cancelled.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interrupt {
    /// The session incarnation the client observed.
    #[serde(
        default,
        deserialize_with = "crate::present_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_incarnation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<ExpectTurn>,
    /// Take control only when interrupting the named turn, without `stop_children`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub take_control: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_children: Option<crate::StopChildren>,
}
/// The turn the client saw running, so that a late interrupt cannot
/// cancel a newer one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectTurn {
    pub turn: String,
    /// The most recently delivered input the client owns.
    #[serde(
        default,
        deserialize_with = "crate::present_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub last_input: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decide {
    pub approval: String,
    pub approved: bool,
    /// Take control only when recording a fresh local decision.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub take_control: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}
impl From<Decide> for crate::Decision {
    fn from(value: Decide) -> Self {
        Self {
            approval: value.approval,
            approved: value.approved,
            reason: value.reason,
        }
    }
}

/// No answers withdraws the question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnswerCommand {
    pub question: String,
    /// Take control only when recording a fresh answer or withdrawal.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub take_control: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub answers: Vec<Reply>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
}
impl From<AnswerCommand> for crate::Answer {
    fn from(value: AnswerCommand) -> Self {
        Self {
            question: value.question,
            answers: value.answers,
            reason: value.reason,
            delegated: None,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Configure {
    #[serde(
        default,
        deserialize_with = "crate::present_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_incarnation: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub provider: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub effort: String,
}

/// `None` keeps a field and an empty one clears it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Meta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expect: Option<MetaExpect>,
    /// Makes a repeat answer the recorded change, as an input's `id` does.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub request_id: String,
}
/// What the client saw of the session's metadata; a newer edit fails the
/// command. A revision is `meta.title_revision` or
/// `meta.description_revision`, and it guards only a field the change sets.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MetaExpect {
    /// The custom title, `Some(None)` when it was automatic. Older
    /// clients send it; it guards the command whatever the change sets.
    #[allow(clippy::option_option)] // absent and null differ on the wire.
    #[serde(deserialize_with = "present", skip_serializing_if = "Option::is_none")]
    pub title: Option<Option<Edited>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_revision: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description_revision: Option<u64>,
}
impl From<ExpectTitle> for MetaExpect {
    fn from(value: ExpectTitle) -> Self {
        Self {
            title: Some(value.title),
            ..Self::default()
        }
    }
}
/// A member that is present, even as null.
#[allow(clippy::option_option)] // an absent title and a null one differ on the wire.
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<Edited>>, D::Error> {
    Option::deserialize(d).map(Some)
}
/// The custom title the client saw; a newer edit fails the command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectTitle {
    /// Explicit null means there was no custom title. The member is required.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub title: Option<Edited>,
}

/// A guarded title change as recorded in the journal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TitleEdit {
    pub seq: u64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub title: Option<Edited>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Planning {
    #[serde(
        default,
        deserialize_with = "crate::present_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_incarnation: Option<String>,
    pub enabled: bool,
}

/// Sets the goal. The client's `id` makes a repeat start no second goal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoalSet {
    pub id: String,
    pub objective: String,
    #[serde(
        default,
        deserialize_with = "crate::present_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_incarnation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<u64>,
    #[serde(
        default,
        deserialize_with = "present_goal",
        skip_serializing_if = "Option::is_none"
    )]
    pub expect: Option<ExpectGoal>,
    /// Take control only when a fresh guarded action is admitted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub take_control: bool,
}
/// Changes the objective, the budget, or both.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GoalEdit {
    #[serde(
        default,
        deserialize_with = "crate::present_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_incarnation: Option<String>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub objective: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<u64>,
    #[serde(
        default,
        deserialize_with = "present_goal",
        skip_serializing_if = "Option::is_none"
    )]
    pub expect: Option<ExpectGoal>,
    /// Take control only when a fresh guarded action is admitted.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub take_control: bool,
}

/// The goal a client saw. A budget change leaves this expectation valid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum ExpectGoal {
    Absent {},
    Matching {
        id: String,
        objective: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        finished: bool,
    },
}

impl ExpectGoal {
    pub fn matches(&self, goal: Option<&crate::Goal>) -> bool {
        let goal = goal.filter(|goal| goal.status != crate::GOAL_CLEARED);
        match (self, goal) {
            (Self::Absent {}, None) => true,
            (
                Self::Matching {
                    id,
                    objective,
                    finished,
                },
                Some(goal),
            ) => {
                goal.id == *id
                    && goal.objective == *objective
                    && (!finished
                        || matches!(
                            goal.status.as_str(),
                            crate::GOAL_COMPLETED | crate::GOAL_VERIFIED
                        ))
            }
            _ => false,
        }
    }
}

impl From<&crate::Goal> for ExpectGoal {
    fn from(goal: &crate::Goal) -> Self {
        Self::Matching {
            id: goal.id.clone(),
            objective: goal.objective.clone(),
            finished: matches!(
                goal.status.as_str(),
                crate::GOAL_COMPLETED | crate::GOAL_VERIFIED
            ),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    /// Makes a repeat return the recorded result.
    pub request_id: String,
    pub project_id: String,
    pub expect: ExpectRevision,
}
/// The project revision the client saw.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectRevision {
    pub revision: u64,
}
impl From<Project> for crate::ProjectAssociation {
    fn from(value: Project) -> Self {
        Self {
            request_id: value.request_id,
            expected_revision: value.expect.revision,
            project_id: value.project_id,
        }
    }
}
impl From<&crate::ProjectAssociation> for Project {
    fn from(value: &crate::ProjectAssociation) -> Self {
        Self {
            request_id: value.request_id.clone(),
            project_id: value.project_id.clone(),
            expect: ExpectRevision {
                revision: value.expected_revision,
            },
        }
    }
}

/// `start`, `end`, or an `utterance` of `role` `user` or `assistant`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct VoiceEvent {
    pub action: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub role: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
}

/// The journal record that accepted an input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputReceipt {
    pub id: String,
    pub seq: u64,
}

/// The journal-derived status of an accepted input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputStatus {
    pub id: String,
    pub seq: u64,
    /// Identity of the journal that accepted the input.
    pub lineage: String,
    /// Durable session incarnation, absent in legacy sessions.
    pub incarnation: Option<String>,
    #[serde(flatten)]
    pub state: InputState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum InputState {
    Queued,
    Delivered {
        resolved_seq: u64,
        turn: Option<String>,
    },
    Discarded {
        resolved_seq: u64,
    },
    Consumed {
        resolved_seq: u64,
    },
}

/// The answer to an accepted command.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Accepted {
    /// For ordinary commands, the journal high-water mark sampled after
    /// handling, not a command-specific record ID, proof of a write, or
    /// turn outcome. `input` identifies the input record when provided.
    /// `meta.change` returns its metadata record's sequence even on replay.
    /// `project.move` samples the mark under the manager's session lock;
    /// on replay it need not equal the original association sequence.
    pub seq: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input: Option<InputReceipt>,
    /// Journal that accepted the input or planning change. For inputs, the
    /// owner samples it with `input.seq`, independently of the high-water mark.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lineage: Option<String>,
    /// The recorded result of a `project.move` command; its `request` is
    /// the association as the log records it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectAssociationAck>,
    /// The exact custom-title version written by a guarded title save.
    /// Clearing the title records an explicit null inside the receipt.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title_edit: Option<TitleEdit>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn goal_expectations_are_explicit_and_reject_unknown_fields() {
        let absent: ExpectGoal = serde_json::from_str(r#"{"kind":"absent"}"#).unwrap();
        assert!(absent.matches(None));
        assert!(serde_json::from_str::<ExpectGoal>(r#"{"kind":"absent","id":"x"}"#).is_err());
        assert!(serde_json::from_str::<ExpectGoal>(r#"{"id":"x","objective":"y"}"#).is_err());
        assert!(
            serde_json::from_str::<ExpectGoal>(
                r#"{"kind":"matching","id":"x","objective":"y","extra":true}"#
            )
            .is_err()
        );
    }

    fn decode(text: &str) -> Result<Command, serde_json::Error> {
        serde_json::from_str(text)
    }

    #[test]
    fn goal_action_guards_round_trip_and_reject_null_or_unknown_fields() {
        for action in ["goal.pause", "goal.resume", "goal.clear"] {
            let mut wire = serde_json::json!({"type": action});
            let command: Command = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(command).unwrap(), wire);
            wire["expected_incarnation"] = "inc".into();
            wire["expect"] = serde_json::json!({"kind":"matching", "id":"g", "objective":"work"});
            let command: Command = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(command).unwrap(), wire);
            for field in ["expected_incarnation", "expect"] {
                let mut null = wire.clone();
                null[field] = serde_json::Value::Null;
                assert!(serde_json::from_value::<Command>(null).is_err());
            }
            wire["take_control"] = true.into();
            let command: Command = serde_json::from_value(wire.clone()).unwrap();
            assert_eq!(serde_json::to_value(command).unwrap(), wire);
            let mut null = wire.clone();
            null["take_control"] = serde_json::Value::Null;
            assert!(serde_json::from_value::<Command>(null).is_err());
            wire["unknown"] = true.into();
            assert!(serde_json::from_value::<Command>(wire).is_err());
        }
    }

    #[test]
    fn incarnation_guard_is_request_only_and_refuses_null() {
        let Command::Input(command) =
            decode(r#"{"type":"input.submit","id":"i","expected_incarnation":"inc"}"#).unwrap()
        else {
            panic!("input")
        };
        assert_eq!(command.expected_incarnation.as_deref(), Some("inc"));
        let persisted = serde_json::to_value(crate::Input::from(command)).unwrap();
        assert!(persisted.get("expected_incarnation").is_none());
        assert!(decode(r#"{"type":"input.submit","expected_incarnation":null}"#).is_err());
        assert!(
            serde_json::to_value(InputCommand::default())
                .unwrap()
                .get("expected_incarnation")
                .is_none()
        );
    }

    #[test]
    fn shell_and_interrupt_guards_round_trip_and_reject_null() {
        for mut wire in [
            serde_json::json!({"type":"shell.run","id":"i","command":"true"}),
            serde_json::json!({"type":"turn.interrupt","expect":{"turn":"t"}}),
        ] {
            for guarded in [false, true] {
                if guarded {
                    wire["expected_incarnation"] = "inc".into();
                }
                let command: Command = serde_json::from_value(wire.clone()).unwrap();
                assert_eq!(serde_json::to_value(command).unwrap(), wire);
            }
            wire["expected_incarnation"] = serde_json::Value::Null;
            assert!(serde_json::from_value::<Command>(wire).is_err());
        }
    }

    #[test]
    fn variants_refuse_unknown_fields_but_not_their_tag() {
        assert!(matches!(
            decode(r#"{"type":"control.claim"}"#).unwrap(),
            Command::Claim(_)
        ));
        assert!(matches!(
            decode(r#"{"type":"control.release"}"#).unwrap(),
            Command::Release(_)
        ));
        assert!(decode(r#"{"type":"control.claim","x":1}"#).is_err());
        assert!(decode(r#"{"type":"settings.change","permissions":"ask"}"#).is_err());
        assert!(decode(r#"{"type":"goal.pause","objective":"o"}"#).is_err());
        assert!(decode(r#"{"type":"nothing"}"#).is_err());
    }

    #[test]
    fn a_compaction_request_reaches_the_session_input() {
        let Command::Input(command) =
            decode(r#"{"type":"input.submit","id":"i","mode":"queue","compact":true}"#).unwrap()
        else {
            panic!("expected input.submit");
        };
        let input = crate::Input::from(command.clone());
        assert!(input.compact);
        assert_eq!(InputCommand::from(&input), command);
        // an ordinary input does not spell the flag on the wire.
        let plain = serde_json::to_value(InputCommand::default()).unwrap();
        assert!(plain.get("compact").is_none());
    }

    #[test]
    fn a_client_cannot_say_who_wrote_its_input() {
        assert!(
            decode(r#"{"type":"input.submit","id":"i","mode":"queue","text":"t","from":"parent"}"#)
                .is_err()
        );
        assert!(
            decode(
                r#"{"type":"input.submit","id":"i","mode":"queue","text":"t","from":"schedule"}"#
            )
            .is_err()
        );
        let input = crate::Input {
            from: crate::INPUT_FROM_SCHEDULE.into(),
            ..crate::Input::default()
        };
        let command = serde_json::to_value(InputCommand::from(&input)).unwrap();
        assert!(command.get("from").is_none());
    }
}
