//! The state of a subagent in its parent's log, and the text of its result.
use super::{TURN_DONE, TURN_FAILED, TURN_INTERRUPTED};
use serde::{Deserialize, Serialize};
use std::fmt::Write as _;

/// A durable change to a child task.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DelegationChange {
    pub action: String,
    pub tree_budget: bool,
    pub max_active_subagents: Option<u32>,
    pub child: String,
    pub call: String,
    pub machine: String,
    pub task: String,
    pub cwd: String,
    pub status: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<DelegationReason>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub stop: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_launch: Option<RemoteLaunch>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub remote_reservation_ready: bool,
    /// The items the child must answer, which its delivery checks the
    /// report for; absent from a start that names none.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub owns: Vec<String>,
}

/// The durable launch boundary for a remote delegation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteLaunch {
    Pending,
    /// A child request may have been sent.
    Admitting,
}

/// A machine-readable reason for a known terminal delegation failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DelegationReason {
    /// Scoped target discovery was saturated before child admission.
    DiscoveryBusy,
}

impl DelegationReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DiscoveryBusy => "discovery_busy",
        }
    }
}

/// The ordered fold of one child launch and its result.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[expect(
    clippy::struct_excessive_bools,
    reason = "budget, pause, delivery, and stop are independent journal facts"
)]
pub struct DelegationState {
    pub tree_budget: bool,
    pub max_active_subagents: Option<u32>,
    pub child: String,
    pub call: String,
    pub machine: String,
    pub task: String,
    pub cwd: String,
    pub status: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<DelegationReason>,
    pub paused: bool,
    pub delivered: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stop_requested: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_launch: Option<RemoteLaunch>,
    /// The root may reserve a slot while the launch is still `Pending`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub remote_reservation_ready: bool,
    /// The items the child must answer; see [`DelegationChange::owns`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub owns: Vec<String>,
}

// the statuses of a delegation before its child ends, which then takes
// the status of a turn: TURN_DONE, TURN_FAILED, or TURN_INTERRUPTED.
pub const DELEGATION_STARTING: &str = "starting";

pub const DELEGATION_RUNNING: &str = "running";

pub const DELEGATION_UNREACHABLE: &str = "unreachable";

/// Who runs a child that names no machine, in the result the model reads.
const DELEGATION_HERE: &str = "this machine";

/// The most of a child's report that the parent's model reads in its
/// delivery: 8 KiB, the room a peer message gets. It holds a report that
/// leads with its outcome, and bounds ten results at 80 KiB of the
/// parent's context where the stored cap of 64 KiB each allows 640 KiB.
pub const DELEGATION_REPORT_BOUND: usize = 8 << 10;

/// How much of that bound holds the end of a report whose child did not
/// end `done`: the error that ended its turn is the last thing in it.
const DELEGATION_REPORT_TAIL: usize = 1 << 10;

/// What follows the status of a paused delegation in its call's result.
const DELEGATION_PAUSED: &str = " (paused)";

/// What starts the line that ends the model's copy of a report that does
/// not mention every item its child owns.
const DELEGATION_UNMENTIONED: &str = "\n\n[owned items the report does not mention: ";

impl DelegationState {
    pub fn terminal(&self) -> bool {
        matches!(
            self.status.as_str(),
            TURN_DONE | TURN_FAILED | TURN_INTERRUPTED
        )
    }

    fn machine_name(&self) -> &str {
        if self.machine.is_empty() {
            DELEGATION_HERE
        } else {
            &self.machine
        }
    }

    /// The message that delivers the result: who ran the child and how it
    /// ended, then its whole report. The journal holds this text, which
    /// the fold checks byte for byte, so a client built before the model's
    /// copy was clipped still folds it.
    pub fn result_text(&self) -> String {
        format!(
            "Subagent {} on {} ({}):\n{}",
            self.child,
            self.machine_name(),
            self.status,
            self.text
        )
    }

    /// What the model reads in place of [`DelegationState::result_text`]
    /// when the report is over [`DELEGATION_REPORT_BOUND`]: the start of
    /// the report, the end too of a child that did not end `done`, and a
    /// line that says what was left out. `None` for a report it reads
    /// whole.
    pub fn clipped_result_text(&self) -> Option<String> {
        let report = self.text.as_str();
        if report.len() <= DELEGATION_REPORT_BOUND {
            return None;
        }
        let tail = if self.status == TURN_DONE {
            report.len()
        } else {
            report.ceil_char_boundary(report.len() - DELEGATION_REPORT_TAIL)
        };
        let kept = DELEGATION_REPORT_BOUND - (report.len() - tail);
        let head = &report[..report.floor_char_boundary(kept)];
        let mut text = format!(
            "Subagent {} on {} ({}):\n{head}",
            self.child,
            self.machine_name(),
            self.status
        );
        if tail < report.len() {
            let _ = write!(
                text,
                "\n[{} bytes omitted]\n{}",
                tail - head.len(),
                &report[tail..]
            );
        }
        // the parent stored the report, so the child's id is the handle
        // and the offset is where this copy stops.
        let _ = write!(
            text,
            "\n\n[report clipped: {} of {} bytes delivered; the full report is the final answer of session {}: read the rest with session_read, report true, after {}]",
            head.len() + report.len() - tail,
            report.len(),
            self.child,
            head.len()
        );
        Some(text)
    }

    /// What the model reads in place of [`DelegationState::result_text`]:
    /// the report (clipped if long), the known failure reason, and any
    /// owned items the report does not mention. `None` when the model
    /// reads the delivery as the journal holds it.
    ///
    /// The check is no parse: an item counts as mentioned when its exact
    /// text occurs anywhere in the report. The child is told to begin
    /// with a line per item that repeats it, so a missing item is one the
    /// child did not acknowledge; a mention proves no answer.
    pub fn model_result_text(&self) -> Option<String> {
        let mut unmentioned = self
            .owns
            .iter()
            .filter(|item| !self.text.contains(item.as_str()));
        let first = unmentioned.next();
        if first.is_none() && self.reason.is_none() {
            return self.clipped_result_text();
        }
        let mut text = self
            .clipped_result_text()
            .unwrap_or_else(|| self.result_text());
        if let Some(reason) = self.reason {
            let _ = write!(text, "\n\n[reason: {}]", reason.as_str());
        }
        if let Some(first) = first {
            let _ = write!(text, "{DELEGATION_UNMENTIONED}\"{first}\"");
            for item in unmentioned {
                let _ = write!(text, ", \"{item}\"");
            }
            text.push(']');
        }
        Some(text)
    }

    /// Whether `text` is what [`DelegationState::result_text`] writes,
    /// compared without building it.
    pub fn is_result_text(&self, text: &str) -> bool {
        let rest = text
            .strip_prefix("Subagent ")
            .and_then(|t| t.strip_prefix(self.child.as_str()))
            .and_then(|t| t.strip_prefix(" on "))
            .and_then(|t| t.strip_prefix(self.machine_name()))
            .and_then(|t| t.strip_prefix(" ("))
            .and_then(|t| t.strip_prefix(self.status.as_str()))
            .and_then(|t| t.strip_prefix("):\n"));
        rest == Some(self.text.as_str())
    }

    /// The result its spawning call shows: the status, marked when the
    /// delegation is paused, then what the child last reported.
    pub fn call_text(&self) -> String {
        let paused = if self.paused && !self.delivered {
            DELEGATION_PAUSED
        } else {
            ""
        };
        format!("{}{paused}\n\n{}", self.status, self.text)
    }

    /// Whether `text` is what [`DelegationState::call_text`] writes.
    pub fn is_call_text(&self, text: &str) -> bool {
        let paused = if self.paused && !self.delivered {
            DELEGATION_PAUSED
        } else {
            ""
        };
        text.strip_prefix(self.status.as_str())
            .and_then(|t| t.strip_prefix(paused))
            .and_then(|t| t.strip_prefix("\n\n"))
            == Some(self.text.as_str())
    }
}

/// Whether the result of a `subagent` call, as
/// [`DelegationState::call_text`] writes it, says the child still works.
pub fn delegation_pending(text: &str) -> bool {
    let status = text.lines().next().unwrap_or_default();
    matches!(
        status.strip_suffix(DELEGATION_PAUSED).unwrap_or(status),
        DELEGATION_STARTING | DELEGATION_RUNNING | DELEGATION_UNREACHABLE
    )
}
