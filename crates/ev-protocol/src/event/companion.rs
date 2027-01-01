//! What the background model writes about a session: its label, milestones
//! and observations.
use super::{Time, derived_id};
use serde::{Deserialize, Serialize};

/// A session described in a few words by a routine that reads its log.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Label {
    #[serde(default)]
    pub title: String,
    /// What the session is for, in a sentence or two; empty from older
    /// servers.
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub briefing: String,
    /// One of `working`, `waiting`, `done`, `blocked`.
    #[serde(default)]
    pub state: String,
    /// What is left to do; empty when nothing is.
    #[serde(default)]
    pub next: String,
    #[serde(default)]
    pub timeline: Vec<Milestone>,
    /// The source prefix covered by accepted observations.
    #[serde(default)]
    pub through: u64,
}

/// A durable sidebar milestone linked to a recorded source event.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Milestone {
    pub id: String,
    pub seq: u64,
    pub time: Time,
    pub title: String,
    pub detail: String,
}

/// An immutable observer relationship, separate from task delegation.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Companion {
    pub root: String,
}

/// One atomic publication; milestone identities are upserted, not replaced.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
pub struct Observation {
    pub companion: String,
    pub exchange: String,
    pub base: u64,
    pub through: u64,
    pub label: Label,
    #[serde(default)]
    pub milestones: Vec<Milestone>,
    /// The companion's model call that produced it; older servers record
    /// none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call: Option<ObservationCall>,
}

/// The model call behind a publication. The session's log keeps it, since
/// the companion's own log, which holds the call, can be removed.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct ObservationCall {
    pub model: String,
    pub usage: crate::model::Usage,
}

/// What the model calls of a session's companion used. It stands apart
/// from the session's usage, which is the sum of its turns. The usage is
/// kept as recorded, so a cost that no call reported is left out, not 0.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct CompanionUsage {
    /// The publications that recorded their call.
    pub calls: u64,
    pub usage: crate::model::Usage,
    /// The same per model, in the order each was first used.
    pub models: Vec<CompanionModelUsage>,
}

/// The share of one model in a [`CompanionUsage`].
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct CompanionModelUsage {
    pub model: String,
    pub calls: u64,
    pub usage: crate::model::Usage,
}

impl CompanionUsage {
    pub fn is_empty(&self) -> bool {
        self.calls == 0
    }

    pub(crate) fn add(&mut self, call: &ObservationCall) {
        self.calls += 1;
        self.usage.add(call.usage);
        // a companion uses one model until its role is assigned another.
        if let Some(model) = self.models.iter_mut().find(|m| m.model == call.model) {
            model.calls += 1;
            model.usage.add(call.usage);
        } else {
            self.models.push(CompanionModelUsage {
                model: call.model.clone(),
                calls: 1,
                usage: call.usage,
            });
        }
    }
}

/// The host-derived observer identity of a companion for `root`.
pub fn companion_id(root: &str) -> String {
    derived_id(&[b"ev companion\0", root.as_bytes()])
}
