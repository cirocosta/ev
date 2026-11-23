//! Goals: an objective a session keeps working toward across turns
//! until the working model completes it or continuation stops.
//! Historical audit records still fold with their original semantics.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::Time;
use crate::event::is_zero;

pub const TYPE_GOAL: &str = "goal";

// goal actions.
pub const GOAL_SET: &str = "set";
pub const GOAL_EDIT: &str = "edit";
pub const GOAL_PAUSE: &str = "pause";
pub const GOAL_RESUME: &str = "resume";
pub const GOAL_CLEAR: &str = "clear";
pub const GOAL_AUDIT: &str = "audit";
pub const GOAL_COMPLETE: &str = "complete";
pub const GOAL_BLOCK: &str = "block";
pub const GOAL_LIMIT: &str = "limit";
/// A part of the objective is finished: the goal keeps working.
pub const GOAL_MILESTONE: &str = "milestone";

// `auditing` was a listing-only status on older servers.
pub const GOAL_WORKING: &str = "working";
pub const GOAL_VERIFIED: &str = "verified";
pub const GOAL_COMPLETED: &str = "complete";
pub const GOAL_BLOCKED: &str = "blocked";
pub const GOAL_BUDGET_LIMITED: &str = "budget_limited";
pub const GOAL_PAUSED: &str = "paused";
pub const GOAL_CLEARED: &str = "cleared";
pub const GOAL_AUDITING: &str = "auditing";

// verdicts; a listing also says checking while one is due, or
// unavailable when Jev could not audit the turn.
pub const VERDICT_VERIFIED: &str = "verified";
pub const VERDICT_NOT_DONE: &str = "not_done";
pub const VERDICT_UNCERTAIN: &str = "uncertain";
pub const VERDICT_CHECKING: &str = "checking";
pub const VERDICT_UNAVAILABLE: &str = "unavailable";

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

/// The payload of a goal event, as the log records it; clients change the
/// goal with `goal.*` commands.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GoalChange {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub id: String,
    /// `set`, `edit`, `pause`, `resume`, `clear`, `complete`, `block`,
    /// `limit`, `milestone`, or historical `audit`.
    pub action: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub objective: String,
    #[serde(skip_serializing_if = "is_zero")]
    pub budget: u32,
    /// Zero removes the token limit in an edit; absent leaves it unchanged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<u64>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub origin: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub verdict: Option<Verdict>,
}

/// A session's goal, as the fold keeps it and listings show it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize, Serialize)]
#[serde(default)]
pub struct Goal {
    pub id: String,
    pub objective: String,
    /// `working`, `complete`, `blocked`, `paused`, `budget_limited`, or
    /// `cleared`. Historical audit records can still produce `verified`.
    pub status: String,
    pub used: u32,
    pub budget: u32,
    pub reason: String,
    pub since: u64,
    pub audits: Vec<Verdict>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token_budget: Option<u64>,
    #[serde(skip_serializing_if = "is_zero_tokens")]
    pub tokens_used: u64,
    /// How many milestones the working model recorded.
    #[serde(skip_serializing_if = "is_zero")]
    pub milestones: u32,
    /// What the latest milestone achieved, in the model's words.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub milestone: String,
}

impl Goal {
    /// The latest verdict, if any.
    pub fn last(&self) -> Option<&Verdict> {
        self.audits.last()
    }

    /// A goal set by `change` at `seq`.
    pub fn set(change: &GoalChange, seq: u64) -> Self {
        Self {
            id: change.id.clone(),
            objective: change.objective.clone(),
            status: GOAL_WORKING.into(),
            budget: if change.budget == 0 {
                DEFAULT_GOAL_BUDGET
            } else {
                change.budget
            },
            since: seq,
            token_budget: change.token_budget.filter(|&n| n != 0),
            ..Self::default()
        }
    }

    /// Applies a change to this goal, as the server's fold does.
    pub fn apply(&mut self, change: &GoalChange) -> Result<(), String> {
        match change.action.as_str() {
            GOAL_EDIT => {
                if !change.objective.is_empty() {
                    self.objective.clone_from(&change.objective);
                }
                if change.budget > 0 {
                    self.budget = change.budget;
                }
                if let Some(tokens) = change.token_budget {
                    self.token_budget = Some(tokens).filter(|&n| n != 0);
                }
            }
            GOAL_PAUSE => self.move_to(GOAL_PAUSED, &change.reason),
            GOAL_RESUME => self.move_to(GOAL_WORKING, ""),
            GOAL_CLEAR => self.move_to(GOAL_CLEARED, ""),
            GOAL_COMPLETE => self.move_to(GOAL_COMPLETED, &change.reason),
            GOAL_BLOCK => self.move_to(GOAL_BLOCKED, &change.reason),
            GOAL_LIMIT => self.move_to(GOAL_BUDGET_LIMITED, &change.reason),
            // progress, not an end: the status stays. the turn budget
            // guards against work that gets nowhere, so a milestone
            // starts its count again; the token budget is not touched.
            GOAL_MILESTONE => {
                self.milestones = self.milestones.saturating_add(1);
                self.milestone.clone_from(&change.reason);
                self.used = 0;
            }
            GOAL_AUDIT => {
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
            VERDICT_VERIFIED => self.move_to(GOAL_VERIFIED, &reason),
            VERDICT_NOT_DONE if self.used >= self.budget => {
                let reason = format!("Used its {} turns; Jev: {}", self.budget, lower(&reason));
                self.move_to(GOAL_PAUSED, &reason);
            }
            VERDICT_NOT_DONE => self.move_to(GOAL_WORKING, ""),
            _ => self.move_to(GOAL_PAUSED, &reason),
        }
        self.audits.push(v);
        if self.audits.len() > GOAL_AUDITS {
            self.audits.remove(0);
        }
    }
}

#[allow(clippy::trivially_copy_pass_by_ref)] // serde passes the field by reference.
fn is_zero_tokens(n: &u64) -> bool {
    *n == 0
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
        assert_eq!(g.last().unwrap().verdict, "verified");
        assert!(g.apply(&GoalChange::default()).is_err());
    }

    #[test]
    fn a_milestone_keeps_the_goal_working_and_renews_its_turns() {
        let set = GoalChange {
            id: "g".into(),
            action: "set".into(),
            objective: "Triage until none is left".into(),
            budget: 2,
            ..GoalChange::default()
        };
        let mut g = Goal::set(&set, 3);
        g.used = 1;
        g.tokens_used = 500;
        let batch = |text: &str| GoalChange {
            id: "g".into(),
            action: "milestone".into(),
            origin: "model".into(),
            reason: text.into(),
            ..GoalChange::default()
        };
        g.apply(&batch("Triaged 12 issues")).unwrap();
        assert_eq!((g.status.as_str(), g.used, g.milestones), ("working", 0, 1));
        assert_eq!(
            (g.milestone.as_str(), g.tokens_used),
            ("Triaged 12 issues", 500)
        );
        g.apply(&batch("Triaged 9 more")).unwrap();
        assert_eq!((g.milestones, g.milestone.as_str()), (2, "Triaged 9 more"));
        // a goal without milestones serializes as it did before them.
        let plain = serde_json::to_value(Goal::set(&set, 3)).unwrap();
        assert!(plain.get("milestones").is_none() && plain.get("milestone").is_none());
    }
}
