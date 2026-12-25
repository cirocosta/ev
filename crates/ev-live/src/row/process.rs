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
use std::sync::Arc;

use ev_protocol::{ShellObservation, ShellOutput, ShellProcess, ToolCallItem, Transcript};
use rustc_hash::FxHashMap;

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
pub struct Surface<'a> {
    pub status: ProcessStatus,
    /// The last [`TAIL_BYTES`] of the joined outputs, on a character
    /// boundary.
    pub tail: Cow<'a, str>,
    /// Output came before `tail`.
    pub omitted: bool,
    pub originals: bool,
    /// Ordinal of one accepted observation with warning evidence.
    pub warning: Option<usize>,
    /// The line of the call that started the process, when `originals`
    /// shows it: each report builds the rows again, and the line can cost
    /// a parse.
    pub line: Option<Arc<str>>,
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

const RETAINED_PREVIEWS: usize = 64;

/// Preview state for the originating tools in one derived transcript.
#[derive(Default)]
pub(super) struct Previews {
    by_origin: FxHashMap<(usize, usize), Preview>,
    clock: u64,
}

impl Previews {
    /// `line` makes the line of the call that started `process`.
    pub(super) fn surface(
        &mut self,
        process: &ShellProcess,
        line: impl FnOnce() -> Arc<str>,
    ) -> Surface<'_> {
        if process.observations.len() < 2 {
            // one-shot commands need no retained preview.
            self.remove(process.origin);
            let mut preview = Preview::default();
            preview.update(process);
            return Surface {
                status: preview.status(),
                tail: Cow::Owned(preview.tail),
                omitted: preview.omitted,
                originals: preview.originals,
                warning: preview.warning,
                line: preview.originals.then(line),
            };
        }
        if self.by_origin.len() == RETAINED_PREVIEWS
            && !self.by_origin.contains_key(&process.origin)
            && let Some((&oldest, _)) = self.by_origin.iter().min_by_key(|(_, p)| p.last_access)
        {
            self.remove(oldest);
        }
        self.clock = self.clock.saturating_add(1);
        let preview = self.by_origin.entry(process.origin).or_default();
        preview.update(process);
        preview.last_access = self.clock;
        if preview.originals && preview.line.is_none() {
            preview.line = Some(line());
        }
        preview.surface()
    }

    pub(super) fn remove(&mut self, origin: (usize, usize)) {
        self.by_origin.remove(&origin);
    }
}

#[derive(Default)]
struct Preview {
    last_access: u64,
    used: usize,
    last_seq: u64,
    running: Option<bool>,
    exit: Option<i64>,
    completed: bool,
    originals: bool,
    warning: Option<usize>,
    line: Option<Arc<str>>,
    tail: String,
    omitted: bool,
}

impl Preview {
    fn update(&mut self, process: &ShellProcess) -> usize {
        let observations = &process.observations;
        if self.used > 0 && observations.get(self.used - 1).map(|o| o.seq) != Some(self.last_seq) {
            // an origin only reuses a preview of its accepted append-only prefix.
            *self = Self::default();
        }
        let added = &observations[self.used..];
        for (offset, observation) in added.iter().enumerate() {
            // a single report needs its text for the tail anyway.
            let text = (added.len() == 1).then(|| output(observation));
            if self.warning.is_none() && warns(observation, text.as_deref()) {
                self.warning = Some(self.used + offset);
            }
            if let Some(now) = observation.running {
                self.running = Some(now);
                self.completed |= !now;
            }
            if let Some(code) = observation.exit_code {
                self.exit = Some(code);
                self.completed = true;
            }
            self.originals |= observation.at != process.origin;
            if let Some(text) = text {
                if observation.truncated {
                    self.append(GAP);
                }
                self.append(&text);
            }
        }

        if added.len() > 1 {
            // only decode the suffix of a cold replay or an arriving batch.
            let (tail, omitted) = tail(added);
            if self.used == 0 || omitted {
                self.tail = tail;
                self.omitted = omitted;
            } else {
                self.append(&tail);
            }
        }
        self.used = observations.len();
        self.last_seq = observations.last().map_or(0, |o| o.seq);
        added.len()
    }

    fn append(&mut self, mut text: &str) {
        if text.is_empty() {
            return;
        }
        let cut = (self.tail.len() + text.len()).saturating_sub(TAIL_BYTES);
        if cut > 0 {
            self.omitted = true;
            if cut < self.tail.len() {
                self.tail.drain(..self.tail.ceil_char_boundary(cut));
            } else {
                text = &text[text.ceil_char_boundary(cut - self.tail.len())..];
                self.tail.clear();
            }
        }
        let needed = self.tail.len() + text.len();
        if needed > self.tail.capacity() {
            let capacity = (2 * self.tail.capacity()).max(needed).min(TAIL_BYTES);
            self.tail.reserve_exact(capacity - self.tail.len());
        }
        self.tail.push_str(text);
    }

    fn status(&self) -> ProcessStatus {
        if self.completed {
            match self.exit {
                Some(code) if code != 0 => ProcessStatus::Failed(code),
                _ => ProcessStatus::Completed,
            }
        } else if self.running == Some(true) {
            ProcessStatus::Running
        } else if self.used > 0 {
            ProcessStatus::NotReported
        } else {
            ProcessStatus::Awaiting
        }
    }

    fn surface(&self) -> Surface<'_> {
        Surface {
            status: self.status(),
            tail: Cow::Borrowed(&self.tail),
            omitted: self.omitted,
            originals: self.originals,
            warning: self.warning,
            line: self.line.clone(),
        }
    }
}

impl Surface<'_> {
    /// The verb of the call's line: what the reports prove of the
    /// process, never more.
    pub fn verb(&self, experiment: bool) -> Cow<'static, str> {
        let action = match self.status {
            ProcessStatus::Completed | ProcessStatus::Failed(_) => "Ran",
            ProcessStatus::Running => "Started",
            ProcessStatus::NotReported => "Observed",
            ProcessStatus::Awaiting | ProcessStatus::AwaitingApproval => "Requested",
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

fn warns(observation: &ShellObservation, decoded: Option<&str>) -> bool {
    observation.output_warning
        || match decoded {
            Some(text) => text.contains("warning") && diagnostic_line(text).is_some(),
            None => observation
                .output
                .as_ref()
                .and_then(|output| output.text_if_contains("warning"))
                .is_some_and(|text| diagnostic_line(&text).is_some()),
        }
}

pub(super) fn diagnostic_line(text: &str) -> Option<&str> {
    text.lines()
        .map(str::trim_start)
        .find(|line| diagnostic(line))
}

fn diagnostic(line: &str) -> bool {
    if line.starts_with("warning:") {
        return true;
    }
    if let Some((code, _)) = line
        .strip_prefix("warning[")
        .and_then(|s| s.split_once("]:"))
    {
        return !code.is_empty()
            && code
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'));
    }
    // compiler locations end in a line or column number; named drivers
    // and linkers can report warnings without a location.
    line.split_once(": warning:").is_some_and(|(prefix, _)| {
        matches!(prefix, "cc" | "gcc" | "clang" | "rustc" | "ld" | "ld.lld")
            || prefix.rsplit_once(':').is_some_and(|(path, number)| {
                !path.is_empty() && !number.is_empty() && number.bytes().all(|c| c.is_ascii_digit())
            })
    })
}

fn output(observation: &ShellObservation) -> Cow<'_, str> {
    observation
        .output
        .as_ref()
        .map_or(Cow::Borrowed(UNAVAILABLE), ShellOutput::uncached_text)
}

/// The last [`TAIL_BYTES`] of the outputs joined (with a marker where an
/// output was cut or is missing), and whether earlier output was left
/// out. It reads from the newest report back, so a long process costs
/// what its kept output costs.
fn tail(observations: &[ShellObservation]) -> (String, bool) {
    // newest first: each report's output, then its gap marker, which
    // comes before the output in the joined text.
    let mut parts = Vec::new();
    let mut size = 0usize;
    let mut omitted = false;
    for (at, observation) in observations.iter().enumerate().rev() {
        let output = output(observation);
        if !output.is_empty() {
            size += output.len();
            parts.push(output);
        }
        if observation.truncated {
            parts.push(Cow::Borrowed(GAP));
            size += GAP.len();
        }
        if size >= TAIL_BYTES {
            omitted = size > TAIL_BYTES
                || observations[..at].iter().any(|earlier| {
                    earlier.truncated
                        || earlier
                            .output
                            .as_ref()
                            .is_none_or(|output| !output.is_empty())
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

#[cfg(test)]
mod tests {
    use super::*;

    fn observation(
        seq: u64,
        text: Option<&str>,
        truncated: bool,
        running: Option<bool>,
        exit_code: Option<i64>,
    ) -> ShellObservation {
        ShellObservation {
            at: (usize::from(seq > 1), 0),
            seq,
            output: text.map(Into::into),
            output_warning: false,
            running,
            exit_code,
            truncated,
        }
    }

    #[test]
    fn only_explicit_recorded_warnings_count() {
        for text in [
            " warning: unused value",
            "warning[E001]: unused value",
            "src/lib.c:20:15: warning: unused value",
            "ld: warning: object format",
        ] {
            assert!(
                warns(&observation(1, Some(text), false, None, None), None),
                "{text}"
            );
        }
        for text in [
            "",
            "stderr: ordinary progress",
            "no warnings",
            "logger: warning: reported by the example",
            "warning[example prose]: not a diagnostic",
        ] {
            assert!(
                !warns(&observation(1, Some(text), false, None, None), None),
                "{text}"
            );
        }
        let mut partial = observation(1, None, true, None, None);
        assert!(!warns(&partial, None));
        partial.output_warning = true;
        assert!(warns(&partial, None));
    }

    // the full-history status and tail fold, independent of the cached cursor.
    fn reference(process: &ShellProcess) -> (ProcessStatus, String, bool, bool) {
        let observations = &process.observations;
        let (mut observed, mut running, mut completed, mut exit) = (false, None, false, None);
        for observation in observations {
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
        let (tail, omitted) = tail(observations);
        let originals = observations.iter().any(|o| o.at != process.origin);
        (status, tail, omitted, originals)
    }

    #[test]
    fn shell_preview_matches_the_full_fold_at_every_prefix() {
        let exact = format!("𝄞{}", "x".repeat(TAIL_BYTES - 4));
        let large = "λ".repeat(TAIL_BYTES);
        let observations = [
            observation(1, Some(""), false, None, None),
            observation(2, Some(&exact), false, Some(true), None),
            observation(3, Some(""), false, None, None),
            observation(4, Some("!"), false, None, None),
            observation(5, Some(""), true, None, None),
            observation(6, None, true, Some(false), Some(7)),
            observation(7, Some(""), false, Some(true), None),
            observation(8, Some(&large), true, None, None),
            observation(9, Some(""), false, None, Some(0)),
        ];
        for after in 0..=observations.len() {
            for before in [0, after.saturating_sub(1), after.saturating_sub(3)] {
                let mut process = ShellProcess {
                    origin: (0, 0),
                    id: "sh".into(),
                    observations: observations[..before].to_vec(),
                    revision: 0,
                };
                let mut preview = Preview::default();
                preview.update(&process);
                process
                    .observations
                    .extend_from_slice(&observations[before..after]);
                assert_eq!(preview.update(&process), after - before);
                let (status, tail, omitted, originals) = reference(&process);
                let surface = preview.surface();
                assert_eq!(
                    (
                        surface.status,
                        surface.tail.as_ref(),
                        surface.omitted,
                        surface.originals
                    ),
                    (status, tail.as_str(), omitted, originals),
                    "prefix {after}, previously projected {before}",
                );
                assert!(preview.tail.capacity() <= TAIL_BYTES);
            }
        }
    }

    #[test]
    fn one_quiet_poll_folds_one_observation_and_keeps_no_tail_allocation() {
        eprintln!(
            "cached shell preview metadata: {} bytes",
            std::mem::size_of::<Preview>()
        );
        for history in [64, 512, 4096] {
            let mut process = ShellProcess {
                origin: (0, 0),
                id: "sh".into(),
                observations: (1..=history)
                    .map(|seq| observation(seq, Some(""), false, Some(true), None))
                    .collect(),
                revision: 0,
            };
            let mut preview = Preview::default();
            preview.update(&process);
            process
                .observations
                .push(observation(history + 1, Some(""), false, Some(true), None));
            assert_eq!(preview.update(&process), 1);
            assert_eq!(preview.update(&process), 0);
            assert_eq!(preview.tail.capacity(), 0);
            assert!(preview.surface().tail.is_empty());
        }
    }

    #[test]
    fn completed_processes_share_a_bounded_preview_cache() {
        let output = "x".repeat(TAIL_BYTES);
        let mut process = ShellProcess {
            origin: (0, 0),
            id: "synthetic".into(),
            observations: vec![
                observation(1, Some(&output), false, Some(true), None),
                observation(2, Some("done"), false, Some(false), Some(0)),
            ],
            revision: 0,
        };
        let mut retained = Vec::new();
        for origins in [100, 1_000] {
            let mut previews = Previews::default();
            for origin in 0..origins {
                process.origin = (origin, 0);
                let surface = previews.surface(&process, Arc::default);
                assert_eq!(surface.status, ProcessStatus::Completed);
            }
            let bytes = previews
                .by_origin
                .values()
                .map(|p| p.tail.capacity())
                .sum::<usize>();
            retained.push((previews.by_origin.len(), bytes));
            eprintln!(
                "{origins} completed origins: {} cached previews, {bytes} tail bytes",
                previews.by_origin.len()
            );
            process.origin = (0, 0);
            let mut late = process.clone();
            late.observations
                .push(observation(3, Some(" late"), true, None, None));
            let (status, expected, omitted, originals) = reference(&late);
            let restored = previews.surface(&late, Arc::default);
            assert_eq!(
                (
                    restored.status,
                    restored.tail.as_ref(),
                    restored.omitted,
                    restored.originals
                ),
                (status, expected.as_str(), omitted, originals),
            );
            previews = Previews::default();
            assert_eq!(previews.by_origin.capacity(), 0);
        }
        assert_eq!(retained, [(64, 64 * TAIL_BYTES), (64, 64 * TAIL_BYTES)]);
    }

    #[test]
    fn a_one_shot_shell_command_has_no_retained_preview() {
        let process = ShellProcess {
            origin: (0, 0),
            id: "sh".into(),
            observations: vec![observation(
                1,
                Some("complete"),
                false,
                Some(false),
                Some(0),
            )],
            revision: 0,
        };
        let mut previews = Previews::default();
        let surface = previews.surface(&process, Arc::default);
        assert_eq!(surface.status, ProcessStatus::Completed);
        assert_eq!(surface.tail, "complete");
        assert!(previews.by_origin.is_empty());
    }
}
