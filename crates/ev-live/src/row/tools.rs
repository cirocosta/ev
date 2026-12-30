//! What a tool line says: the verb that follows the call's outcome, its
//! state, the reason it failed, and its counts. The wording is the
//! product's: a verb names what happened, never more than the evidence
//! shows (a shell call with no exit code is `Requested command`, not
//! `Ran`).

use std::borrow::Cow;

use ev_protocol::{Facts, Time, ToolCall, ToolCallItem, ToolResult};

use super::hints::atom;
use super::model::ToolState;

pub const SKIPPED_REASON: &str = "skipped for new input";

pub fn argument<'a>(call: &'a ToolCall, key: &str) -> &'a str {
    call.arguments
        .get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
}

pub fn facts(result: &ToolResult) -> Option<&Facts> {
    result.facts.as_deref()
}

/// The result of a call that finished and took effect.
pub fn succeeded(result: Option<&ToolResult>) -> Option<&ToolResult> {
    result.filter(|r| !r.failed && !r.interrupted && !r.skipped)
}

// infinitive, active, and completed wording.
type Words = (&'static str, &'static str, &'static str);

pub(super) fn phrase(
    result: Option<&ToolResult>,
    (attempt, active, done): Words,
) -> Cow<'static, str> {
    match result {
        None => Cow::Borrowed(active),
        Some(result) if result.skipped => Cow::Owned(format!("Skipped {}", active.to_lowercase())),
        Some(result) if result.failed || result.interrupted => {
            Cow::Owned(format!("Attempted to {attempt}"))
        }
        Some(_) => Cow::Borrowed(done),
    }
}

/// What the shell tool returns as JSON in its result text, from servers
/// that give no facts.
struct Observation {
    running: bool,
    exit_code: Option<i64>,
    output: String,
}

fn observation(text: &str) -> Option<Observation> {
    if !text.starts_with('{') {
        return None;
    }
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    let id = value.get("id")?.as_str()?;
    (!id.is_empty()).then(|| Observation {
        running: value
            .get("running")
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false),
        exit_code: value.get("exit_code").and_then(serde_json::Value::as_i64),
        output: value
            .get("output")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_owned(),
    })
}

/// The text a shell result shows: its `output` when the result is an
/// observation, else the text.
pub fn shell_output(result: &ToolResult) -> Option<String> {
    observation(&result.text).map(|o| o.output)
}

fn created_file(result: Option<&ToolResult>) -> bool {
    succeeded(result)
        .and_then(facts)
        .and_then(|f| f.edit.as_ref())
        .is_some_and(|e| e.created)
}

pub fn verb(call: &ToolCall, result: Option<&ToolResult>) -> Cow<'static, str> {
    if matches!(call.name.as_str(), "shell" | "experiment") {
        return shell_verb(call, result);
    }
    if call.name == "write_file" && created_file(result) {
        return Cow::Borrowed("Created");
    }
    if let Some(action) = super::github_tool(&call.name) {
        return action.verb(call, result);
    }
    let words = match call.name.as_str() {
        "read_file" | "mcp__atlassian__getJiraIssue" => ("read", "Reading", "Read"),
        "write_file" => ("write", "Writing", "Wrote"),
        "edit_file" => ("edit", "Editing", "Edited"),
        "glob_files" => (
            "list files matching",
            "Listing files matching",
            "Listed files matching",
        ),
        "grep_files" => ("search", "Searching", "Searched"),
        "codemode" => ("run program", "Running program", "Ran program"),
        "skill" if !argument(call, "resource").is_empty() => (
            "read skill resource",
            "Reading skill resource",
            "Read skill resource",
        ),
        "skill" => ("load skill", "Loading skill", "Loaded skill"),
        "session_send" => ("send a note to", "Sending a note to", "Sent a note to"),
        "session_self" => (
            "read session identity",
            "Reading session identity",
            "Read session identity",
        ),
        "session_list" => ("list sessions", "Listing sessions", "Listed sessions"),
        "session_inspect" => ("inspect", "Inspecting", "Inspected"),
        "session_read" => (
            "read session records",
            "Reading session records",
            "Read session records",
        ),
        "session_attention" => (
            "check session attention",
            "Checking session attention",
            "Checked session attention",
        ),
        "session_context" => (
            "read session context",
            "Reading session context",
            "Read session context",
        ),
        "session_schedule" => schedule_words(argument(call, "action")),
        "machines" => ("list machines", "Listing machines", "Listed machines"),
        "report_bug" if argument(call, "action") == "status" => (
            "check bug report",
            "Checking bug report",
            "Checked bug report",
        ),
        "report_bug" => ("report bug", "Reporting bug", "Reported bug"),
        "plan" => ("update plan", "Updating plan", "Updated plan"),
        // the goal and plan tools in the iOS app's words, not their names
        "get_goal" => ("check the goal", "Checking the goal", "Checked the goal"),
        "update_goal" => match argument(call, "status") {
            "complete" => (
                "finish the goal",
                "Finishing the goal",
                "Marked the goal done",
            ),
            "blocked" => (
                "stop the goal",
                "Stopping the goal",
                "Marked the goal blocked",
            ),
            _ => ("update the goal", "Updating the goal", "Updated the goal"),
        },
        "present_plan" => (
            "present the plan",
            "Presenting the plan",
            "Presented the plan",
        ),
        "ask" => ("ask", "Asking", "Asked"),
        "mcp_search" => ("search tools", "Searching tools", "Searched tools"),
        "mcp_select_tool" => ("select", "Selecting", "Selected"),
        "mcp__atlassian__editJiraIssue" => ("update", "Updating", "Updated"),
        "subagent" => subagent(call),
        "browser" => browser(
            argument(call, "action"),
            !argument(call, "selector").is_empty(),
        ),
        "computer" => computer(argument(call, "action")),
        name if name.starts_with("mcp__") => ("call", "Calling", "Called"),
        _ => {
            return Cow::Owned(format!(
                "{} {}",
                phrase(result, ("call", "Calling", "Called")),
                atom(&super::hints::tool_label(&call.name))
            ));
        }
    };
    phrase(result, words)
}

fn schedule_words(action: &str) -> (&'static str, &'static str, &'static str) {
    match action {
        "create" => ("schedule", "Scheduling", "Scheduled"),
        "list" => ("list schedules", "Listing schedules", "Listed schedules"),
        "cancel" => (
            "cancel schedule",
            "Cancelling schedule",
            "Cancelled schedule",
        ),
        "pause" => ("pause schedule", "Pausing schedule", "Paused schedule"),
        _ => ("resume schedule", "Resuming schedule", "Resumed schedule"),
    }
}

fn shell_verb(call: &ToolCall, result: Option<&ToolResult>) -> Cow<'static, str> {
    let words = match argument(call, "action") {
        "poll" => ("check command", "Checking command", "Checked command"),
        "wait" => (
            "wait for commands",
            "Waiting for commands",
            "Waited for commands",
        ),
        "stop" => (
            "request stop for command",
            "Requesting stop for command",
            "Requested stop for command",
        ),
        "list" => ("list commands", "Listing commands", "Listed commands"),
        _ if call.name == "experiment" => {
            ("run experiment:", "Running experiment:", "Ran experiment:")
        }
        _ => ("start", "Starting", "Ran"),
    };
    if matches!(argument(call, "action"), "" | "run") {
        if result.is_some_and(|r| r.skipped || r.interrupted) {
            return phrase(result, words);
        }
        let shell = result.and_then(facts).and_then(|f| f.shell.as_ref());
        let observed = shell
            .is_none()
            .then(|| result.and_then(|r| observation(&r.text)))
            .flatten();
        if shell.is_some_and(|s| s.background) || observed.as_ref().is_some_and(|s| s.running) {
            return Cow::Borrowed(if call.name == "experiment" {
                "Started experiment:"
            } else {
                "Started"
            });
        }
        // an exit code proves execution even when it was nonzero.
        if shell.is_some_and(|s| s.exit_code.is_some())
            || observed.as_ref().is_some_and(|s| s.exit_code.is_some())
        {
            return Cow::Borrowed(words.2);
        }
        if succeeded(result).is_some() {
            return Cow::Borrowed(if call.name == "experiment" {
                "Requested experiment:"
            } else {
                "Requested command"
            });
        }
    }
    phrase(result, words)
}

fn subagent(call: &ToolCall) -> Words {
    match (argument(call, "action"), argument(call, "task").is_empty()) {
        ("models", _) => (
            "list agent models",
            "Listing agent models",
            "Listed agent models",
        ),
        ("stop", _) => (
            "request stop for agent",
            "Requesting stop for agent",
            "Requested stop for agent",
        ),
        (_, true) => ("wait for", "Waiting for", "Waited for"),
        _ => ("schedule agent", "Scheduling agent", "Scheduled agent"),
    }
}

fn browser(action: &str, element: bool) -> Words {
    match action {
        "open" => ("open", "Opening", "Opened"),
        "snapshot" if element => ("inspect", "Inspecting", "Inspected"),
        "read" if element => ("read", "Reading", "Read"),
        "snapshot" => ("inspect page", "Inspecting page", "Inspected page"),
        "click" => ("click", "Clicking", "Clicked"),
        "fill" => ("fill", "Filling", "Filled"),
        "select" => ("select in", "Selecting in", "Selected in"),
        "press" => ("press", "Pressing", "Pressed"),
        "scroll" => ("request scroll", "Requesting scroll", "Requested scroll"),
        "wait" => ("wait for", "Waiting for", "Waited for"),
        "read" => ("read page", "Reading page", "Read page"),
        "screenshot" => ("take screenshot", "Taking screenshot", "Took screenshot"),
        "tabs" => ("list tabs", "Listing tabs", "Listed tabs"),
        "tab_new" => ("open tab", "Opening tab", "Opened tab"),
        "tab_switch" => ("switch to", "Switching to", "Switched to"),
        "tab_close" => ("close tab", "Closing tab", "Closed tab"),
        "viewport" => ("resize viewport", "Resizing viewport", "Resized viewport"),
        "back" => ("go back", "Going back", "Went back"),
        "forward" => ("go forward", "Going forward", "Went forward"),
        "reload" => ("reload", "Reloading", "Reloaded"),
        "console" => ("read console", "Reading console", "Read console"),
        "errors" => (
            "read page errors",
            "Reading page errors",
            "Read page errors",
        ),
        "close" => ("close browser", "Closing browser", "Closed browser"),
        _ => ("use browser", "Using browser", "Used browser"),
    }
}

fn computer(action: &str) -> Words {
    match action {
        "diagnostics" => (
            "check desktop permissions",
            "Checking desktop permissions",
            "Checked desktop permissions",
        ),
        "windows" => ("list windows", "Listing windows", "Listed windows"),
        "wait_window" => ("wait for window", "Waiting for window", "Waited for window"),
        "snapshot" => ("inspect window", "Inspecting window", "Inspected window"),
        "find" => ("search controls", "Searching controls", "Searched controls"),
        "wait" => (
            "wait for control",
            "Waiting for control",
            "Waited for control",
        ),
        "get" => ("inspect control", "Inspecting control", "Inspected control"),
        "screenshot" => ("take screenshot", "Taking screenshot", "Took screenshot"),
        "focus" | "focus_window" => (
            "request window focus",
            "Requesting window focus",
            "Requested window focus",
        ),
        "focus_element" => (
            "request control focus",
            "Requesting control focus",
            "Requested control focus",
        ),
        "click" | "physical_click" => ("request click", "Requesting click", "Requested click"),
        "context_menu" => (
            "request context menu",
            "Requesting context menu",
            "Requested context menu",
        ),
        "type" | "physical_type" | "set_value" => (
            "request text entry",
            "Requesting text entry",
            "Requested text entry",
        ),
        "press" => ("request keys", "Requesting keys", "Requested keys"),
        "scroll" | "physical_scroll" | "scroll_into_view" => {
            ("request scroll", "Requesting scroll", "Requested scroll")
        }
        "toggle" | "check" | "uncheck" | "select" | "expand" | "collapse" => (
            "request control change",
            "Requesting control change",
            "Requested control change",
        ),
        "launch" => (
            "request app launch",
            "Requesting app launch",
            "Requested app launch",
        ),
        "close_app" => (
            "request app close",
            "Requesting app close",
            "Requested app close",
        ),
        "move" => (
            "request pointer move",
            "Requesting pointer move",
            "Requested pointer move",
        ),
        "drag" | "physical_drag" => ("request drag", "Requesting drag", "Requested drag"),
        "release_input" => (
            "release held input",
            "Releasing held input",
            "Released held input",
        ),
        "bounds" => (
            "request window resize",
            "Requesting window resize",
            "Requested window resize",
        ),
        _ => ("use computer", "Using computer", "Used computer"),
    }
}

/// How a call stands and why, when it failed.
pub fn state(call: &ToolCall, result: Option<&ToolResult>) -> (ToolState, Option<String>) {
    let Some(result) = result else {
        return (ToolState::Running, None);
    };
    if result.interrupted {
        return (
            ToolState::Interrupted,
            Some(first_line(&result.text, "interrupted")),
        );
    }
    if result.skipped {
        return (ToolState::Skipped, Some(SKIPPED_REASON.into()));
    }
    if result.failed {
        return (ToolState::Failed, Some(first_line(&result.text, "failed")));
    }
    if super::github_tool::watch_interrupted(call, Some(result)) {
        return (ToolState::Interrupted, None);
    }
    if let Some(reason) = super::github_tool(&call.name).and_then(|tool| tool.rejection(result)) {
        return (
            ToolState::Failed,
            Some(first_line(&reason, "GitHub rejected the write")),
        );
    }
    if call.name == ev_protocol::SUBAGENT_TOOL && ev_protocol::delegation_pending(&result.text) {
        return (ToolState::Background, None);
    }
    if call.name != "shell" {
        return (ToolState::Done, None);
    }
    if let Some(shell) = facts(result).and_then(|f| f.shell.as_ref()) {
        return match shell.exit_code {
            _ if shell.background => (ToolState::Background, None),
            Some(code) if code != 0 => (ToolState::Failed, Some(format!("exit {code}"))),
            _ => (ToolState::Done, None),
        };
    }
    match observation(&result.text) {
        Some(o) if o.running => (ToolState::Background, None),
        Some(Observation {
            exit_code: Some(code),
            ..
        }) if code != 0 => (ToolState::Failed, Some(format!("exit {code}"))),
        _ => (ToolState::Done, None),
    }
}

fn first_line(text: &str, fallback: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or(fallback);
    line.chars().take(200).collect()
}

/// When a call ran, as the server measured it: the result's own run, not
/// a skipped call's, never a negative one. Nothing else counts: the time
/// between a call and its result includes approval and queueing, which the
/// old viewer does not show as the call's duration either.
pub fn run_span(result: &ToolResult) -> Option<(Time, Time)> {
    if result.skipped {
        return None;
    }
    let run = result.run?;
    if run.duration_ms < 0 {
        return None;
    }
    let delta = chrono::Duration::try_milliseconds(run.duration_ms)?;
    Some((run.start, run.start.checked_add_signed(delta)?))
}

/// How long a finished call ran, when the server measured it.
pub fn duration_ms(tool: &ToolCallItem) -> Option<u64> {
    let (start, end) = run_span(tool.result.as_ref()?)?;
    Some((end - start).num_milliseconds().cast_unsigned())
}

/// Whether a call failed, for a group's count: a nonzero exit counts.
pub fn failed(state: ToolState) -> bool {
    matches!(state, ToolState::Failed | ToolState::Interrupted)
}

/// What an edit call replaces and with what; an `edits` list joins its
/// pairs in order.
fn replacement(call: &ToolCall) -> (Cow<'_, str>, Cow<'_, str>) {
    match call
        .arguments
        .get("edits")
        .and_then(serde_json::Value::as_array)
    {
        Some(edits) if !edits.is_empty() => {
            let join = |key: &str| {
                edits
                    .iter()
                    .map(|edit| edit[key].as_str().unwrap_or_default())
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            (join("old_string").into(), join("new_string").into())
        }
        _ => (
            argument(call, "old_string").into(),
            argument(call, "new_string").into(),
        ),
    }
}

/// The lines a file call added and removed: the server's count, else one
/// from the call's arguments that skips common head and tail lines.
pub fn changes(call: &ToolCall, result: Option<&ToolResult>) -> (u64, u64) {
    let Some(result) = succeeded(result) else {
        return (0, 0);
    };
    if let Some(edit) = facts(result).and_then(|f| f.edit.as_ref()) {
        return (edit.added, edit.removed);
    }
    match call.name.as_str() {
        "edit_file" => {
            let (old, new) = replacement(call);
            line_changes(&old, &new)
        }
        "write_file" => (argument(call, "content").lines().count() as u64, 0),
        _ => (0, 0),
    }
}

fn line_changes(old: &str, new: &str) -> (u64, u64) {
    let old: Vec<&str> = old.lines().collect();
    let new: Vec<&str> = new.lines().collect();
    let head = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (
        (new.len() - head - tail) as u64,
        (old.len() - head - tail) as u64,
    )
}

/// `n` and its noun, singular for one: `1 file`, `3 files`.
pub fn plural<N: Copy + std::fmt::Display + PartialEq + From<u8>>(
    n: N,
    one: &str,
    many: &str,
) -> String {
    let noun = if n == N::from(1) { one } else { many };
    format!("{n} {noun}")
}

/// A count of tests, such as `5 tests` or `5 tests, 1 failed`.
pub fn count_tests(tests: u64, failed: u64) -> String {
    let count = plural(tests, "test", "tests");
    if failed == 0 {
        count
    } else {
        format!("{count}, {failed} failed")
    }
}

/// A duration in the fewest characters: `0.4s`, `12s`, `8m 48s`.
pub fn duration(ms: i64) -> String {
    let mut out = String::new();
    let _ = write_duration(&mut out, ms);
    out
}

/// [`duration`], written to `out`.
pub fn write_duration(out: &mut impl std::fmt::Write, ms: i64) -> std::fmt::Result {
    let ms = ms.max(0);
    match ms {
        ..10_000 => write!(out, "{}.{}s", ms / 1000, ms % 1000 / 100),
        10_000..60_000 => write!(out, "{}s", ms / 1000),
        _ => write!(out, "{}m {}s", ms / 60_000, ms % 60_000 / 1000),
    }
}

/// A short text on the stack: the label of a row is built here and copied
/// once into its `Arc<str>`, not made as a `String` first.
pub struct Label {
    bytes: [u8; 48],
    len: usize,
}

impl Label {
    pub fn new() -> Self {
        Self {
            bytes: [0; 48],
            len: 0,
        }
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.bytes[..self.len]).unwrap_or_default()
    }
}

impl std::fmt::Write for Label {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        let end = self.len + text.len();
        let room = self.bytes.get_mut(self.len..end).ok_or(std::fmt::Error)?;
        room.copy_from_slice(text.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// A token count in the fewest characters: `840`, `12.5k`, `2.0M`.
#[allow(clippy::cast_precision_loss)] // counts are shown with one decimal
pub fn tokens(count: i64) -> String {
    match count {
        ..1000 => count.to_string(),
        1000..1_000_000 => format!("{:.1}k", count as f64 / 1e3),
        _ => format!("{:.1}M", count as f64 / 1e6),
    }
}

/// A provider-reported cost: `$0.0042`, `$1.27`; none when unreported.
pub fn cost(usd: f64) -> Option<String> {
    match usd {
        x if x.is_nan() || x <= 0. => None,
        x if x < 0.0001 => Some("<$0.0001".into()),
        x if x < 1. => Some(format!("${x:.4}")),
        x => Some(format!("${x:.2}")),
    }
}
