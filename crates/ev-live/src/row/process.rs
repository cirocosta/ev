//! The merged surface of a shell process.
//!
//! A `shell` call can start a process that outlives it, and later calls
//! report on it. The transcript ties each report to the call that started
//! the process (`Transcript::shells`); the feed shows one surface for
//! the process, on that call: its status, the last 16 KiB of every
//! report's output joined, and a command line. A report keeps its own row
//! only when it failed, was interrupted or skipped, or carries test
//! results or attachments (see [`consumed`]).

use std::borrow::Cow;

use ev_protocol::{ShellObservation, ShellProcess, ToolCallItem, Transcript};

use super::model::{ProcessStatus, ToolState};

/// The output a surface keeps, from its end.
pub const TAIL_BYTES: usize = 16 * 1024;
/// A collapsed surface shows this many lines of the kept output, or
/// [`PREVIEW_BYTES`], whichever is less.
pub const PREVIEW_LINES: usize = 12;
pub const PREVIEW_BYTES: usize = 1600;

/// Stands in for the start of an output that the server cut.
const GAP: &str = "\n[Output gap: this observation was truncated]\n";
/// Stands in for an output the journal did not keep.
const UNAVAILABLE: &str = "\n[Output unavailable; inspect the original observation]\n";

/// What the reports of a process add up to.
pub struct Surface {
    pub status: ProcessStatus,
    observed: bool,
    running: Option<bool>,
    completed: bool,
    /// The last [`TAIL_BYTES`] of the joined outputs, on a character
    /// boundary.
    pub tail: String,
    /// Output came before `tail`.
    pub omitted: bool,
}

/// Whether the call at `at` of turn `entry` is a report that the surface
/// of the process it reports on shows, so that it has no row.
pub fn consumed(transcript: &Transcript, entry: usize, at: usize, tool: &ToolCallItem) -> bool {
    let Some(process) = transcript.shells.process((entry, at)) else {
        return false;
    };
    if process.origin == (entry, at) {
        return false;
    }
    // errors, structured tests, and attachments keep an ordinary row.
    let kept = tool.result.as_ref().is_some_and(|r| {
        r.failed
            || r.interrupted
            || r.skipped
            || r.attachments.as_deref().is_some_and(|a| !a.is_empty())
            || r.facts.as_ref().is_some_and(|f| f.tests.is_some())
    });
    !kept
}

/// The surface of `process`.
pub fn surface(process: &ShellProcess) -> Surface {
    let (mut observed, mut running, mut completed, mut exit) = (false, None, false, None);
    for observation in &process.observations {
        observed = true;
        if let Some(now) = observation.running {
            running = Some(now);
            completed |= !now;
        }
        if let Some(code) = observation.exit_code {
            exit = Some(code);
            completed = true;
        }
    }
    let status = if completed {
        match exit {
            Some(code) if code != 0 => ProcessStatus::Failed(code),
            _ => ProcessStatus::Completed,
        }
    } else if running == Some(true) {
        ProcessStatus::Running
    } else if observed {
        ProcessStatus::NotReported
    } else {
        ProcessStatus::Awaiting
    };
    let (tail, omitted) = tail(&process.observations);
    Surface {
        status,
        observed,
        running,
        completed,
        tail,
        omitted,
    }
}

impl Surface {
    /// The verb of the call's line: what the reports prove of the
    /// process, never more.
    pub fn verb(&self, experiment: bool) -> Cow<'static, str> {
        let action = if self.completed {
            "Ran"
        } else if self.running == Some(true) {
            "Started"
        } else if self.observed {
            "Observed"
        } else {
            "Requested"
        };
        match (experiment, action) {
            (false, "Observed") => "Observed command".into(),
            (false, "Requested") => "Requested command".into(),
            (false, other) => other.into(),
            (true, other) => format!("{other} experiment:").into(),
        }
    }

    /// How the call's line stands, and why it failed.
    pub fn state(&self) -> (ToolState, Option<String>) {
        match self.status {
            ProcessStatus::Completed | ProcessStatus::NotReported => (ToolState::Done, None),
            ProcessStatus::Failed(code) => (ToolState::Failed, Some(format!("exit {code}"))),
            ProcessStatus::Running => (ToolState::Background, None),
            ProcessStatus::Awaiting | ProcessStatus::AwaitingApproval => (ToolState::Running, None),
        }
    }
}

/// The last [`TAIL_BYTES`] of the outputs joined (with a marker where an
/// output was cut or is missing), and whether earlier output was left
/// out. It reads from the newest report back, so a long process costs
/// what its kept output costs.
fn tail(observations: &[ShellObservation]) -> (String, bool) {
    // newest first: each report's output, then its gap marker, which
    // comes before the output in the joined text.
    let mut parts: Vec<&str> = Vec::new();
    let mut size = 0usize;
    let mut omitted = false;
    for (at, observation) in observations.iter().enumerate().rev() {
        let output = observation
            .output
            .as_ref()
            .map_or(UNAVAILABLE, |output| output.text());
        parts.push(output);
        size += output.len();
        if observation.truncated {
            parts.push(GAP);
            size += GAP.len();
        }
        if size >= TAIL_BYTES {
            omitted = size > TAIL_BYTES
                || observations[..at].iter().any(|earlier| {
                    earlier.truncated
                        || earlier
                            .output
                            .as_ref()
                            .is_none_or(|output| !output.text().is_empty())
                });
            break;
        }
    }
    let mut text = String::with_capacity(size.min(TAIL_BYTES));
    let mut skip = size.saturating_sub(TAIL_BYTES);
    for part in parts.into_iter().rev() {
        if skip >= part.len() {
            skip -= part.len();
            continue;
        }
        // the cut falls inside the oldest part kept, on a boundary.
        let from = part.ceil_char_boundary(skip);
        skip = 0;
        text.push_str(&part[from..]);
    }
    (text, omitted)
}

/// Where the preview of `text` ends: after 12 lines or 1,600 bytes,
/// whichever comes first, on a character boundary.
pub fn preview_end(text: &str) -> usize {
    let lines = text
        .match_indices('\n')
        .nth(PREVIEW_LINES - 1)
        .map_or(text.len(), |(at, _)| {
            if at + 1 == text.len() { text.len() } else { at }
        });
    text.floor_char_boundary(lines.min(PREVIEW_BYTES))
}
