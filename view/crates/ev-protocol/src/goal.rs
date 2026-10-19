//! Goals: an objective a session keeps working toward across turns
//! until Jev verifies it, and Jev's verdicts, which move it on in the
//! fold as they do on the server.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::Time;

pub const TYPE_GOAL: &str = "goal";

/// How many turns a goal takes when its setter names none.
pub const DEFAULT_GOAL_BUDGET: u32 = 8;
const GOAL_AUDITS: usize = 20;

/// What Jev decided about one finished turn.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Verdict {
    pub turn: String,
    pub ended: Option<Time>,
    /// `verified`, `not_done`, or `uncertain`; in a listing also
    /// `checking` or `unavailable`.
    pub verdict: String,
    pub reason: String,
    /// `finish`, `continue`, `awaiting-user`, or `blocked`.
    pub choice: String,
    pub confidence: f64,
    pub probabilities: BTreeMap<String, f64>,
    pub gap: String,
    pub gap_confidence: f64,
    pub evidence: Option<VerdictEvidence>,
    pub model: String,
    pub usage: Option<VerdictUsage>,
    pub time: Option<Time>,
}

/// What an audit read of the transcript.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VerdictEvidence {
    pub objective: String,
    pub updates: u32,
    pub messages: u32,
    pub tool_results: u32,
    pub truncated: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VerdictUsage {
    pub input_tokens: i64,
    pub output_tokens: i64,
}

/// The payload of a goal event; a client sends one to change the goal.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GoalChange {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// `set`, `edit`, `pause`, `resume`, `clear`, or `audit`.
    pub action: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub objective: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub budget: u32,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verdict: Option<Verdict>,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes a reference
fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// A session's goal, as the fold keeps it and listings show it.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Goal {
    pub id: String,
    pub objective: String,
    /// `working`, `verified`, `paused`, or `cleared`; in a listing also
    /// `auditing` while Jev judges the last turn.
    pub status: String,
    pub used: u32,
    pub budget: u32,
    pub reason: String,
    pub since: u64,
    pub audits: Vec<Verdict>,
}

impl Goal {
    /// The latest verdict, if any.
    pub fn last(&self) -> Option<&Verdict> {
        self.audits.last()
    }

    /// Whether the goal still works or waits for the reader.
    pub fn active(&self) -> bool {
        matches!(self.status.as_str(), "working" | "paused" | "auditing")
    }

    /// A goal set by `change` at `seq`.
    pub fn set(change: &GoalChange, seq: u64) -> Self {
        Self {
            id: change.id.clone(),
            objective: change.objective.clone(),
            status: "working".into(),
            budget: if change.budget == 0 {
                DEFAULT_GOAL_BUDGET
            } else {
                change.budget
            },
            since: seq,
            ..Self::default()
        }
    }

    /// Applies a change to this goal, as the server's fold does.
    pub fn apply(&mut self, change: &GoalChange) -> Result<(), String> {
        match change.action.as_str() {
            "edit" => {
                if !change.objective.is_empty() {
                    self.objective.clone_from(&change.objective);
                }
                if change.budget > 0 {
                    self.budget = change.budget;
                }
            }
            "pause" => self.move_to("paused", &change.reason),
            "resume" => self.move_to("working", ""),
            "clear" => self.move_to("cleared", ""),
            "audit" => {
                let v = change
                    .verdict
                    .clone()
                    .ok_or("a goal audit needs a verdict")?;
                self.audit(v);
            }
            other => return Err(format!("unknown goal action {other:?}")),
        }
        Ok(())
    }

    fn move_to(&mut self, status: &str, reason: &str) {
        self.status = status.into();
        self.reason = reason.into();
    }

    fn audit(&mut self, v: Verdict) {
        self.used += 1;
        let reason = v.reason.clone();
        match v.verdict.as_str() {
            "verified" => self.move_to("verified", &reason),
            "not_done" if self.used >= self.budget => {
                let reason = format!("Used its {} turns; Jev: {}", self.budget, lower(&reason));
                self.move_to("paused", &reason);
            }
            "not_done" => self.move_to("working", ""),
            _ => self.move_to("paused", &reason),
        }
        self.audits.push(v);
        if self.audits.len() > GOAL_AUDITS {
            self.audits.remove(0);
        }
    }
}

fn lower(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn audit(verdict: &str) -> GoalChange {
        GoalChange {
            id: "g".into(),
            action: "audit".into(),
            verdict: Some(Verdict {
                verdict: verdict.into(),
                reason: "Tests did not run".into(),
                ..Verdict::default()
            }),
            ..GoalChange::default()
        }
    }

    #[test]
    fn goals_move_on_as_the_server_moves_them() {
        let set = GoalChange {
            id: "g".into(),
            action: "set".into(),
            objective: "Ship".into(),
            budget: 2,
            ..GoalChange::default()
        };
        let mut g = Goal::set(&set, 3);
        g.apply(&audit("not_done")).unwrap();
        assert_eq!((g.status.as_str(), g.used), ("working", 1));
        g.apply(&audit("not_done")).unwrap();
        assert_eq!(g.status, "paused");
        assert_eq!(g.reason, "Used its 2 turns; Jev: tests did not run");
        g.apply(&GoalChange {
            action: "resume".into(),
            ..GoalChange::default()
        })
        .unwrap();
        g.apply(&audit("verified")).unwrap();
        assert_eq!(g.status, "verified");
        assert!(!g.active());
        assert_eq!(g.last().unwrap().verdict, "verified");
        assert!(g.apply(&GoalChange::default()).is_err());
    }
}
