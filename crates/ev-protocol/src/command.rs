//! The commands a client sends to a session: `POST
//! /v1/sessions/{id}/commands`. The server and its clients share these
//! request types, so the wire shape has one definition.
//!
//! Requests decode strictly: an unknown field is refused, unlike the
//! persisted records some of these become, which decode leniently.
use serde::{Deserialize, Serialize};

use crate::{
    Attachment, Edited, PlanImplementation, ProjectAssociationAck, Reply, Review, VoiceInput,
};

/// One command, tagged by `type`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type")]
pub enum Command {
    /// Takes control of the session from whoever holds it.
    #[serde(rename = "claim")]
    Claim(Claim),
    #[serde(rename = "input")]
    Input(InputCommand),
    /// Withdraws a queued input.
    #[serde(rename = "discard")]
    Discard(Discard),
    /// Requests cancellation of the running turn.
    #[serde(rename = "interrupt")]
    Interrupt(Interrupt),
    #[serde(rename = "decide")]
    Decide(Decide),
    #[serde(rename = "answer")]
    Answer(AnswerCommand),
    /// Switches provider, model or effort for later turns.
    #[serde(rename = "configure")]
    Configure(Configure),
    #[serde(rename = "meta")]
    Meta(Meta),
    #[serde(rename = "planning")]
    Planning(Planning),
    #[serde(rename = "goal.set")]
    GoalSet(GoalSet),
    #[serde(rename = "goal.edit")]
    GoalEdit(GoalEdit),
    #[serde(rename = "goal.pause")]
    GoalPause(Empty),
    #[serde(rename = "goal.resume")]
    GoalResume(Empty),
    #[serde(rename = "goal.clear")]
    GoalClear(Empty),
    /// Moves the session to another work project.
    #[serde(rename = "project")]
    Project(Project),
    /// Records what a voice conversation did.
    #[serde(rename = "voice")]
    Voice(VoiceEvent),
}

/// A command with no fields.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Empty {}
pub type Claim = Empty;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct InputCommand {
    pub id: String,
    pub text: String,
    /// `steer` or `queue`.
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resume: Option<Box<str>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub implementation: Option<PlanImplementation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub review: Option<Review>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<Attachment>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub voice: Option<VoiceInput>,
}
impl From<InputCommand> for crate::Input {
    fn from(value: InputCommand) -> Self {
        Self {
            id: value.id,
            text: value.text,
            mode: value.mode,
            resume: value.resume,
            implementation: value.implementation,
            review: value.review,
            attachments: value.attachments,
            voice: value.voice,
        }
    }
}
impl From<&crate::Input> for InputCommand {
    fn from(value: &crate::Input) -> Self {
        Self {
            id: value.id.clone(),
            text: value.text.clone(),
            mode: value.mode.clone(),
            resume: value.resume.clone(),
            implementation: value.implementation.clone(),
            review: value.review.clone(),
            attachments: value.attachments.clone(),
            voice: value.voice.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Discard {
    pub input: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Interrupt {
    pub expect: ExpectTurn,
}
/// The turn the client saw running; empty accepts whichever runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectTurn {
    pub turn: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decide {
    pub approval: String,
    pub approved: bool,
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
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Configure {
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
    pub expect: Option<ExpectTitle>,
}
/// The custom title the client saw; a newer edit fails the command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExpectTitle {
    pub title: Edited,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Planning {
    pub enabled: bool,
}

/// Sets the goal. The client's `id` makes a repeat start no second goal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GoalSet {
    pub id: String,
    pub objective: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub budget: u32,
}
/// Changes the objective, the budget, or both.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct GoalEdit {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub objective: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub budget: u32,
}
#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference
fn is_zero(value: &u32) -> bool {
    *value == 0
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

/// The answer to an accepted command.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accepted {
    /// The session log's length when the command was accepted. Every
    /// record the command appended is at or before it, so a follower whose
    /// cursor reaches it has seen them. Commands that append nothing, such
    /// as `claim` and `interrupt`, prove nothing more by it: an
    /// interrupted turn's end is recorded later.
    pub seq: u64,
    /// The recorded result of a `project` command.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<ProjectAssociationAck>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(text: &str) -> Result<Command, serde_json::Error> {
        serde_json::from_str(text)
    }

    #[test]
    fn variants_refuse_unknown_fields_but_not_their_tag() {
        assert!(matches!(
            decode(r#"{"type":"claim"}"#).unwrap(),
            Command::Claim(_)
        ));
        assert!(decode(r#"{"type":"claim","x":1}"#).is_err());
        assert!(decode(r#"{"type":"configure","permissions":"ask"}"#).is_err());
        assert!(decode(r#"{"type":"goal.pause","objective":"o"}"#).is_err());
        assert!(decode(r#"{"type":"interrupt","expect":{"turn":"t","x":1}}"#).is_err());
        assert!(decode(r#"{"type":"nothing"}"#).is_err());
        assert!(decode(r#"{"type":"voice","action":"start","by":"me"}"#).is_err());
    }

    #[test]
    fn input_attachments_decode_strictly() {
        // a persisted input drops a malformed attachment; a request is refused.
        assert!(
            decode(
                r#"{"type":"input","id":"a","text":"","mode":"queue","attachments":["broken"]}"#
            )
            .is_err()
        );
        let Command::Input(input) =
            decode(r#"{"type":"input","id":"a","text":"hi","mode":"queue"}"#).unwrap()
        else {
            panic!("not an input");
        };
        assert_eq!(input.text, "hi");
    }

    #[test]
    fn commands_round_trip() {
        let commands = [
            Command::Interrupt(Interrupt {
                expect: ExpectTurn { turn: "t".into() },
            }),
            Command::GoalSet(GoalSet {
                id: "g".into(),
                objective: "o".into(),
                budget: 3,
            }),
            Command::Meta(Meta {
                title: Some(String::new()),
                ..Meta::default()
            }),
        ];
        for command in commands {
            let text = serde_json::to_string(&command).unwrap();
            assert_eq!(decode(&text).unwrap(), command, "{text}");
        }
    }
}
