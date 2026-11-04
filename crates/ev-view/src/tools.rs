//! How each ev tool call reads in the transcript: a one-line hint of its
//! arguments, a status, and the body shown when the card is expanded.

use ev_protocol::{Facts, TEST_FAIL, TEST_SKIP, TestFacts, ToolCall, ToolCallItem, ToolResult};
use serde::Deserialize;
use std::borrow::Cow;
use std::rc::Rc;

use crate::diff::{self, Diff};

mod activity_view;
mod browser;
pub(crate) mod mcp;
mod program;
mod sessions;
pub use browser::{BrowserNode, BrowserSnapshot, browser_snapshot};
pub use program::Program;
pub use sessions::{SessionResult, session_result};
pub(crate) mod timing;
pub use activity_view::{Machine, group_tally, machines, shell_action, shell_hint};

/// How a call ended, from the result and, for shell, its exit code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Running,
    Done,
    /// A shell that the model left running in the background, by its id.
    Background(String),
    /// Closed before it ran, because new input arrived.
    Skipped,
    Failed(String),
}

impl Status {
    pub fn label(&self) -> String {
        match self {
            Status::Running => "running".into(),
            Status::Done => "done".into(),
            Status::Background(id) if id.is_empty() => "still working".into(),
            Status::Background(id) => format!("in background as {id}"),
            Status::Skipped => "skipped for new input".into(),
            Status::Failed(why) => why.clone(),
        }
    }
}

/// What an expanded card shows.
#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    /// Plain output, such as a file's lines or a search result.
    Text(String),
    /// An ask that has not produced a question event yet.
    Question { text: String, output: String },
    Mcp {
        callable: String,
        arguments: String,
        output: String,
    },
    /// A shell command and what it printed.
    Command { command: String, output: String },
    /// A program's exact source and prepared returned-value presentation.
    Program(Rc<Program>),
    /// A file change, as hunks of lines.
    Diff(Rc<Diff>),
}

/// What the shell tool returns, as JSON in the result text.
#[derive(Debug, Default, Deserialize)]
struct Observation {
    #[serde(default)]
    id: String,
    #[serde(default)]
    running: bool,
    #[serde(default)]
    exit_code: Option<i64>,
    #[serde(default)]
    output: String,
}

fn argument<'a>(call: &'a ToolCall, key: &str) -> &'a str {
    call.arguments
        .get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
}

fn observation(result: &ToolResult) -> Option<Observation> {
    serde_json::from_str::<Observation>(&result.text)
        .ok()
        .filter(|o| !o.id.is_empty())
}

/// Whether a call is MCP's: catalog search, tool selection, or a remote
/// tool, which the model calls as `mcp__SERVER__TOOL`.
pub fn is_mcp(call: &ToolCall) -> bool {
    matches!(call.name.as_str(), "mcp_search" | "mcp_select_tool") || call.name.starts_with("mcp__")
}

const MCP_BYTES: usize = 32 * 1024;
const TRUNCATED: &str =
    "\n[preview truncated; inspect or copy the original call/result for full text]";

/// Remote names in one short line, without controls or bidi overrides.
fn display_atom(text: &str) -> String {
    let shown: String = text
        .chars()
        .take(96)
        .map(|c| if invisible(c) { ' ' } else { c })
        .collect();
    shown.trim().to_string()
}

fn invisible(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{061c}'
                | '\u{200e}'
                | '\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2066}'..='\u{2069}'
                | '\u{2028}'
                | '\u{2029}'
        )
}

fn on_server(tool: &str, server: &str) -> Option<String> {
    let (tool, server) = (display_atom(tool), display_atom(server));
    (!tool.is_empty() && !server.is_empty()).then(|| format!("{tool} on {server}"))
}

/// A tool's name as the viewer shows it: a remote MCP tool reads as
/// `TOOL on SERVER` (server names never hold `__`).
pub fn tool_label(name: &str) -> String {
    match name {
        "mcp_search" => "MCP search".into(),
        "mcp_select_tool" => "MCP selection".into(),
        _ => name
            .strip_prefix("mcp__")
            .and_then(|rest| rest.split_once("__"))
            .and_then(|(server, tool)| on_server(tool, server))
            .unwrap_or_else(|| name.to_string()),
    }
}

/// A call's tool for people, as [`tool_label`] names it.
pub fn display_name(item: &ToolCallItem) -> String {
    tool_label(&item.call.name)
}

/// The hint of a call's line. Remote calls show their tool, never their
/// arguments, which only the expanded card shows.
pub fn display_hint(item: &ToolCallItem) -> String {
    display_hint_in(item, "")
}

/// A call's visible hint, scoped to the session that owns it.
pub fn display_hint_in(item: &ToolCallItem, cwd: &str) -> String {
    match item.call.name.as_str() {
        "mcp_search" => display_atom(argument(&item.call, "query")),
        "mcp_select_tool" => {
            on_server(argument(&item.call, "tool"), argument(&item.call, "server"))
                .unwrap_or_else(|| "a tool".into())
        }
        name if name.starts_with("mcp__") => display_name(item),
        "edit_file" | "write_file" => {
            let label = hint_in(&item.call, cwd);
            if let Some(line) = item
                .result
                .as_ref()
                .filter(|result| !result.failed && !result.interrupted)
                .and_then(facts)
                .and_then(|facts| facts.diff.as_ref())
                .and_then(first_change)
            {
                return format!("{label}:{line}");
            }
            label
        }
        _ => hint_in(&item.call, cwd),
    }
}

// use the changed line, not the context at the start of a hunk.
fn first_change(diff: &ev_protocol::DiffFacts) -> Option<u64> {
    diff.hunks.iter().find_map(|hunk| {
        let (mut old, mut new) = (hunk.old_start, hunk.new_start);
        for line in &hunk.lines {
            match line.as_bytes().first() {
                Some(b'-') => return (old > 0).then_some(old),
                Some(b'+') => return (new > 0).then_some(new),
                Some(b' ') => {
                    old = old.saturating_add(1);
                    new = new.saturating_add(1);
                }
                _ => {}
            }
        }
        None
    })
}

/// A completed file change's exact path and destination in the current file.
/// Deleted lines point at the surviving line at the deletion, not old coordinates.
pub fn changed_file(item: &ToolCallItem) -> Option<(&str, usize)> {
    if !matches!(item.call.name.as_str(), "edit_file" | "write_file") {
        return None;
    }
    let result = succeeded(item.result.as_ref())?;
    let path = argument(&item.call, "path");
    if path.is_empty() {
        return None;
    }
    let line = facts(result)
        .and_then(|facts| facts.diff.as_ref())
        .and_then(|diff| diff.hunks.iter().find_map(changed_line))
        .unwrap_or(1);
    Some((path, usize::try_from(line).unwrap_or(usize::MAX)))
}

fn changed_line(hunk: &ev_protocol::Hunk) -> Option<u64> {
    let mut new = if hunk.new_lines == 0 {
        hunk.new_start.saturating_add(1)
    } else {
        hunk.new_start
    };
    for line in &hunk.lines {
        match line.as_bytes().first() {
            Some(b'+' | b'-') => return Some(new.max(1)),
            Some(b' ') => new = new.saturating_add(1),
            _ => {}
        }
    }
    None
}

/// What a session's activity says, with a remote tool named as its calls
/// read: `running mcp__S__T` reads `running T on S`.
pub fn activity(text: &str) -> Cow<'_, str> {
    match text
        .strip_prefix("running ")
        .filter(|n| n.starts_with("mcp_"))
    {
        Some(name) => Cow::Owned(format!("running {}", tool_label(name))),
        None => Cow::Borrowed(text),
    }
}

fn preview(text: &str) -> String {
    if text.len() <= MCP_BYTES {
        return text.into();
    }
    let mut end = MCP_BYTES - TRUNCATED.len();
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{TRUNCATED}", &text[..end])
}

// stop serialization at the byte budget rather than allocating an entire value.
struct LimitedJson(Vec<u8>);
impl std::io::Write for LimitedJson {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let remaining = MCP_BYTES.saturating_sub(self.0.len());
        self.0
            .extend_from_slice(&bytes[..bytes.len().min(remaining)]);
        if bytes.len() > remaining {
            return Err(std::io::ErrorKind::FileTooLarge.into());
        }
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn json_preview(value: &serde_json::Value) -> String {
    pretty(value).unwrap_or_else(|| {
        "[JSON preview omitted: nested too deep; inspect the original call]".into()
    })
}

/// Indented JSON within the preview budget; the writer stops at the
/// budget, and a depth check bounds the serializer's recursion.
fn pretty(value: &serde_json::Value) -> Option<String> {
    let mut stack = vec![(value, 0)];
    while let Some((value, depth)) = stack.pop() {
        if depth > 64 {
            return None;
        }
        match value {
            serde_json::Value::Array(a) => stack.extend(a.iter().map(|v| (v, depth + 1))),
            serde_json::Value::Object(o) => stack.extend(o.values().map(|v| (v, depth + 1))),
            _ => {}
        }
    }
    let mut writer = LimitedJson(Vec::new());
    let truncated = serde_json::to_writer_pretty(&mut writer, value).is_err();
    let text = String::from_utf8_lossy(&writer.0);
    Some(if truncated {
        preview(&format!("{text}{TRUNCATED}"))
    } else {
        preview(&text)
    })
}

/// Results up to this size are parsed to show JSON indented.
const PARSE_BYTES: usize = 1 << 20;

fn result_preview(text: &str) -> String {
    if text.len() > PARSE_BYTES {
        return preview(text);
    }
    serde_json::from_str::<serde_json::Value>(text)
        .ok()
        .and_then(|value| pretty(&value))
        .unwrap_or_else(|| preview(text))
}

/// The arguments of a call in one line: a command of many lines shows
/// its first, and paths under the viewer's home read as `~`.
pub fn hint(call: &ToolCall) -> String {
    hint_in(call, "")
}

/// A UI hint relative to the session that owns the call.
pub fn hint_in(call: &ToolCall, cwd: &str) -> String {
    match call.name.as_str() {
        "session_send" => recipient_hint(call),
        "subagent" => agent_hint(call),
        _ => one_line(&full_hint(call, true, cwd)),
    }
}

fn recipient_hint(call: &ToolCall) -> String {
    let recipients = call
        .arguments
        .get("recipients")
        .and_then(serde_json::Value::as_array);
    match recipients.map(Vec::as_slice) {
        Some([recipient]) => recipient
            .get("session")
            .and_then(serde_json::Value::as_str)
            .filter(|id| !id.is_empty())
            .map_or_else(
                || "a session".into(),
                |id| format!("session {}", crate::session::short(id)),
            ),
        Some(recipients) if !recipients.is_empty() => format!("{} sessions", recipients.len()),
        _ => "sessions".into(),
    }
}

/// Readable coordination evidence; exact arguments and receipts stay in the body.
pub(crate) fn coordination_summary(call: &ToolCall, result: Option<&ToolResult>) -> Option<String> {
    if call.name == "session_send" {
        let delivery = match result {
            None => "Delivery pending.".into(),
            Some(result) if result.skipped => "Not sent: call skipped.".into(),
            Some(result) if result.interrupted => "Delivery interrupted; outcome unknown. Inspect the original result before retrying.".into(),
            Some(result) => {
                let value = (result.text.len() <= PARSE_BYTES).then(|| serde_json::from_str::<serde_json::Value>(&result.text).ok()).flatten();
                match value.as_ref().and_then(|v| v.get("receipts")).and_then(serde_json::Value::as_array) {
                    Some(receipts) if !receipts.is_empty() => {
                        let accepted = receipts.iter().filter(|r| r.get("status").and_then(serde_json::Value::as_str) == Some("accepted")).count();
                        // without a recipients list, the receipts are what was addressed.
                        let expected = call.arguments.get("recipients").and_then(serde_json::Value::as_array).map_or(receipts.len(), Vec::len);
                        if !result.failed && accepted == expected && receipts.len() == expected {
                            "Accepted - not confirmed read or completed.".into()
                        } else {
                            format!("Accepted {accepted} of {expected}; other delivery outcomes are not confirmed. Inspect the original receipts before retrying. Acceptance does not confirm reading or completed work.")
                        }
                    }
                    _ => "Delivery outcome unknown. Inspect the original result before retrying.".into(),
                }
            }
        };
        return Some(format!(
            "To {}\n\n{}\n\n{delivery}",
            recipient_hint(call),
            preview(argument(call, "text"))
        ));
    }
    if call.name != "subagent" {
        return None;
    }
    let state = match result {
        None => "Request in progress.".into(),
        Some(result) if result.failed || result.interrupted || result.skipped => {
            "Request did not complete successfully. Inspect the original result for details.".into()
        }
        Some(_) if argument(call, "action") == "models" => {
            "Request returned. Inspect the original result for details.".into()
        }
        Some(_) if argument(call, "action") == "stop" => {
            "Stop requested; agent completion is not confirmed.".into()
        }
        Some(result) => {
            let state = match agent_status(result) {
                Some("starting" | "starting (paused)") => "Agent starting.",
                Some("running" | "running (paused)") => "Agent still running.",
                Some("unreachable" | "unreachable (paused)") => "Agent status unavailable.",
                Some("done") => "Agent finished.",
                Some("failed") => "Agent failed.",
                Some("interrupted") => "Agent interrupted.",
                _ => "Agent status unknown. Inspect the original result for details.",
            };
            // folded launch results retain the child's report, not just its status.
            match result.text.split_once("\n\n") {
                Some((status, report))
                    if Some(status) == agent_status(result) && !report.is_empty() =>
                {
                    format!("{state}\n\n{}", preview(report))
                }
                _ => state.into(),
            }
        }
    };
    let task = argument(call, "task");
    Some(if task.is_empty() {
        state
    } else {
        format!("{}\n\n{state}", preview(task))
    })
}

/// Structured status, or the exact header of a folded durable launch result.
fn agent_status(result: &ToolResult) -> Option<&str> {
    if let Some(agent) = facts(result).and_then(|f| f.subagent.as_ref()) {
        return Some(&agent.status);
    }
    let (status, _) = result.text.split_once("\n\n")?;
    matches!(
        status.strip_suffix(" (paused)").unwrap_or(status),
        "starting" | "running" | "unreachable" | "done" | "failed" | "interrupted"
    )
    .then_some(status)
}

/// The launch metadata for this call, within its owning transcript only.
pub(crate) fn agent_delegation<'a>(
    tool: &ToolCallItem,
    delegations: &'a [ev_protocol::DelegationState],
) -> Option<&'a ev_protocol::DelegationState> {
    if tool.call.name != "subagent" {
        return None;
    }
    let session = argument(&tool.call, "session");
    delegations
        .iter()
        .find(|d| d.call == tool.call.id || (!session.is_empty() && d.child == session))
}

fn agent_hint(call: &ToolCall) -> String {
    let detail = if argument(call, "action") == "models" {
        String::new()
    } else if !argument(call, "task").is_empty() && argument(call, "action") != "stop" {
        display_atom(&one_line(argument(call, "task")))
    } else {
        let id = argument(call, "session");
        if id.is_empty() {
            "agent".into()
        } else {
            format!("agent {}", crate::session::short(id))
        }
    };
    let machine = display_atom(argument(call, "machine"));
    if machine.is_empty() {
        detail
    } else if detail.is_empty() {
        machine
    } else {
        format!("{machine} · {detail}")
    }
}

/// The hint with paths as the call wrote them, for text the agent reads.
pub fn exact_hint(call: &ToolCall) -> String {
    one_line(&full_hint(call, false, ""))
}

fn one_line(hint: &str) -> String {
    match hint.trim().split_once('\n') {
        Some((first, _)) => format!("{} ...", first.trim_end()),
        None => hint.trim().to_string(),
    }
}

fn full_hint(call: &ToolCall, home: bool, cwd: &str) -> String {
    // only file calls pay for the path.
    let path = || {
        let raw = argument(call, "path");
        if home {
            crate::inspector::workspace_path(raw, cwd)
        } else {
            raw.to_string()
        }
    };
    match call.name.as_str() {
        _ if is_mcp(call) => "MCP call".into(),
        "ask" => ask_hint(call),
        "shell" => match argument(call, "action") {
            "run" | "" => argument(call, "command").to_string(),
            action => format!("{action} {}", argument(call, "id"))
                .trim()
                .to_string(),
        },
        "read_file" => match call
            .arguments
            .get("start_line")
            .and_then(serde_json::Value::as_u64)
        {
            Some(line) => format!("{}:{line}", path()),
            None => path(),
        },
        "write_file" | "edit_file" => path(),
        "codemode" => argument(call, "source").trim().to_string(),
        "skill" => skill_hint(call, home),
        "memory" => [
            argument(call, "text"),
            argument(call, "query"),
            argument(call, "id"),
        ]
        .into_iter()
        .find(|a| !a.is_empty())
        .unwrap_or_default()
        .to_string(),
        "experiment" => argument(call, "hypothesis").to_string(),
        "session_self" => String::new(),
        "session_list" => match argument(call, "scope") {
            "machine" => format!(
                "on {}",
                if argument(call, "machine").is_empty() {
                    "this machine"
                } else {
                    argument(call, "machine")
                }
            ),
            _ => "task tree".into(),
        },
        "browser" => browser_hint(call),
        "computer" => computer_hint(call),
        "glob_files" => in_path(argument(call, "pattern"), &path()),
        "grep_files" => in_path(argument(call, "query"), &path()),
        "subagent" => {
            let machine = argument(call, "machine");
            let task = argument(call, "task");
            let detail = if task.is_empty() {
                format!("continue {}", argument(call, "session"))
            } else {
                task.to_string()
            };
            if machine.is_empty() {
                detail
            } else {
                format!("{machine} · {detail}")
            }
        }
        _ => match &call.arguments {
            serde_json::Value::Object(map) if map.is_empty() => String::new(),
            other => other.to_string(),
        },
    }
}

// desktop hints name the gesture, never an opaque window handle or typed text.
fn computer_hint(call: &ToolCall) -> String {
    let arg = |key| argument(call, key);
    let pair = |x, y, separator| {
        let number = |key| call.arguments.get(key).filter(|value| value.is_number());
        match (number(x), number(y)) {
            (Some(x), Some(y)) => format!("{x}{separator}{y}"),
            _ => String::new(),
        }
    };
    let point = || pair("x", "y", ", ");
    match arg("action") {
        "press" => display_atom(arg("key")),
        "scroll" => display_atom(arg("direction")),
        "click" | "move" => {
            let point = point();
            if point.is_empty() {
                String::new()
            } else {
                format!("at {point}")
            }
        }
        "drag" => {
            let (from, to) = (point(), pair("to_x", "to_y", ", "));
            if from.is_empty() || to.is_empty() {
                String::new()
            } else {
                format!("from {from} to {to}")
            }
        }
        "bounds" => pair("width", "height", "×"),
        _ => String::new(),
    }
}

fn computer_verb(action: &str) -> &'static str {
    match action {
        "diagnostics" => "Checked desktop permissions",
        "windows" => "Listed windows",
        "screenshot" => "Took screenshot",
        "focus" => "Focused window",
        "move" => "Moved pointer",
        "click" => "Clicked",
        "drag" => "Dragged",
        "scroll" => "Scrolled",
        "press" => "Pressed keys",
        "type" => "Typed text",
        "bounds" => "Resized window",
        _ => "Used computer",
    }
}

/// Questions stay readable even when a skipped call never opens a form.
pub fn ask_count(call: &ToolCall) -> usize {
    call.arguments
        .get("questions")
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len)
}

fn ask_hint(call: &ToolCall) -> String {
    let question = call
        .arguments
        .get("questions")
        .and_then(serde_json::Value::as_array)
        .and_then(|qs| qs.first())
        .and_then(|q| q.get("question"))
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .unwrap_or("Question");
    question.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn ask_text(call: &ToolCall) -> String {
    let Some(questions) = call
        .arguments
        .get("questions")
        .and_then(serde_json::Value::as_array)
    else {
        return "Question".into();
    };
    if questions.is_empty() {
        return "Question".into();
    }
    questions
        .iter()
        .map(ask_query_text)
        .collect::<Vec<_>>()
        .join("\n\n")
}

fn question_field<'a>(value: &'a serde_json::Value, key: &str) -> &'a str {
    value
        .get(key)
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default()
        .trim()
}

fn ask_query_text(value: &serde_json::Value) -> String {
    let question = question_field(value, "question");
    let mut lines = vec![
        if question.is_empty() {
            "Question"
        } else {
            question
        }
        .to_string(),
    ];
    let hint = question_field(value, "hint");
    if !hint.is_empty() {
        lines.push(hint.to_string());
    }
    if value.get("multiple").and_then(serde_json::Value::as_bool) == Some(true) {
        lines.push("Choose one or more options".into());
    }
    if let Some(options) = value.get("options").and_then(serde_json::Value::as_array) {
        lines.extend(options.iter().filter_map(ask_option_text));
    }
    lines.join("\n")
}

fn ask_option_text(value: &serde_json::Value) -> Option<String> {
    let title = question_field(value, "title");
    if title.is_empty() {
        return None;
    }
    let recommended = if value
        .get("recommended")
        .and_then(serde_json::Value::as_bool)
        == Some(true)
    {
        " (recommended)"
    } else {
        ""
    };
    let description = question_field(value, "description");
    let suffix = if description.is_empty() {
        String::new()
    } else {
        format!(" — {description}")
    };
    Some(format!("• {title}{recommended}{suffix}"))
}

/// What a browser call acted on: its page, element, key or tab. Typed
/// text stays in the expanded card.
fn browser_hint(call: &ToolCall) -> String {
    let arg = |key| argument(call, key);
    let number = |key| call.arguments.get(key).and_then(serde_json::Value::as_u64);
    match arg("action") {
        "open" | "tab_new" => arg("url").to_string(),
        "press" => arg("text").to_string(),
        "tab_switch" | "tab_close" => arg("tab").to_string(),
        "scroll" => format!("{} {}", arg("direction"), arg("selector")),
        "wait" => [arg("selector"), arg("text"), arg("url")]
            .into_iter()
            .find(|a| !a.is_empty())
            .unwrap_or_default()
            .to_string(),
        "viewport" => match (number("width"), number("height")) {
            (Some(w), Some(h)) => format!("{w}x{h}"),
            _ => String::new(),
        },
        _ => arg("selector").to_string(),
    }
}

/// What a browser call did, by its action; reads of one element name it.
fn browser_verb(action: &str, element: bool) -> &'static str {
    match action {
        "open" => "Opened",
        "snapshot" if element => "Inspected",
        "read" if element => "Read",
        "snapshot" => "Inspected page",
        "click" => "Clicked",
        "fill" => "Filled",
        "select" => "Selected in",
        "press" => "Pressed",
        "scroll" => "Scrolled",
        "wait" => "Waited for",
        "read" => "Read page",
        "screenshot" => "Took screenshot",
        "tabs" => "Listed tabs",
        "tab_new" => "Opened tab",
        "tab_switch" => "Switched to",
        "tab_close" => "Closed tab",
        "viewport" => "Resized viewport",
        "back" => "Went back",
        "forward" => "Went forward",
        "reload" => "Reloaded",
        "console" => "Read console",
        "errors" => "Read page errors",
        "close" => "Closed browser",
        _ => "browser",
    }
}

/// A skill's compact name for the row, or its exact location for quotes.
fn skill_hint(call: &ToolCall, compact: bool) -> String {
    let location = argument(call, "location");
    let name = if compact {
        location
            .strip_suffix("/SKILL.md")
            .and_then(|dir| dir.rsplit('/').next())
            .filter(|name| !name.is_empty())
            .unwrap_or(location)
    } else {
        location
    };
    let name = if name.is_empty() {
        "unknown skill"
    } else {
        name
    };
    let resource = argument(call, "resource");
    if resource.is_empty() {
        name.to_string()
    } else {
        format!("{name} / {resource}")
    }
}

/// A skill source is scoped by its advertised location, not the session cwd.
pub fn skill_target(call: &ToolCall) -> Option<(&str, &str)> {
    let location = argument(call, "location");
    (!location.is_empty()).then(|| (location, argument(call, "resource")))
}

fn in_path(what: &str, path: &str) -> String {
    if path.is_empty() {
        what.to_string()
    } else {
        format!("{what} in {path}")
    }
}

#[derive(Deserialize)]
struct ShellOutcome<'a> {
    #[serde(default, borrow)]
    id: std::borrow::Cow<'a, str>,
    #[serde(default)]
    running: bool,
    exit_code: Option<i64>,
}

/// a section header needs only failure, without cloning output or status labels.
pub fn failed(call: &ToolCall, result: Option<&ToolResult>) -> bool {
    let Some(result) = result else { return false };
    if result.interrupted || result.failed && !result.skipped {
        return true;
    }
    if result.skipped || call.name != "shell" {
        return false;
    }
    if let Some(shell) = facts(result).and_then(|f| f.shell.as_ref()) {
        return !shell.background && shell.exit_code.is_some_and(|code| code != 0);
    }
    serde_json::from_str::<ShellOutcome<'_>>(&result.text).is_ok_and(|exit| {
        !exit.id.is_empty() && !exit.running && exit.exit_code.is_some_and(|code| code != 0)
    })
}

pub fn status(call: &ToolCall, result: Option<&ToolResult>) -> Status {
    let Some(result) = result else {
        return Status::Running;
    };
    if result.interrupted {
        return Status::Failed("interrupted".into());
    }
    if result.skipped {
        return Status::Skipped;
    }
    if result.failed {
        return Status::Failed("failed".into());
    }
    if call.name == "subagent" && ev_protocol::delegation_pending(&result.text) {
        return Status::Background(String::new());
    }
    if call.name != "shell" {
        return Status::Done;
    }
    if let Some(shell) = facts(result).and_then(|f| f.shell.as_ref()) {
        return match shell.exit_code {
            _ if shell.background => Status::Background(shell.id.clone()),
            Some(code) if code != 0 => Status::Failed(format!("exit {code}")),
            _ => Status::Done,
        };
    }
    match observation(result) {
        Some(o) if o.running => Status::Background(o.id),
        Some(Observation {
            exit_code: Some(code),
            ..
        }) if code != 0 => Status::Failed(format!("exit {code}")),
        _ => Status::Done,
    }
}

pub fn body(call: &ToolCall, result: Option<&ToolResult>) -> Body {
    if is_mcp(call) {
        return Body::Mcp {
            callable: preview(&call.name),
            arguments: json_preview(&call.arguments),
            output: result.map(|r| result_preview(&r.text)).unwrap_or_default(),
        };
    }
    let text = result.map(|r| r.text.clone()).unwrap_or_default();
    match call.name.as_str() {
        "ask" => Body::Question {
            text: ask_text(call),
            output: text,
        },
        "shell" => {
            let output = result.and_then(observation).map_or(text, |o| o.output);
            Body::Command {
                command: full_hint(call, false, ""),
                output,
            }
        }
        "experiment" => Body::Command {
            command: argument(call, "command").into(),
            output: result.and_then(observation).map_or(text, |o| o.output),
        },
        "codemode" => Body::Program(Rc::new(Program::new(argument(call, "source"), &text))),
        _ if has_diff(call, result) => match result.and_then(facts).and_then(|f| f.diff.as_ref()) {
            Some(facts) => Body::Diff(Rc::new(diff::from_facts(facts))),
            None => Body::Diff(Rc::new(diff::from_texts(
                argument(call, "old_string"),
                argument(call, "new_string"),
            ))),
        },
        "computer" | "session_send" | "subagent" => {
            Body::Text(format!("{}\n\n{text}", json_preview(&call.arguments)))
        }
        "write_file" => Body::Text(format!("{}\n\n{text}", argument(call, "content"))),
        _ => Body::Text(text),
    }
}

/// How many lines the diff `body` shows for a call with `has_diff`,
/// without building it.
pub fn diff_len(call: &ToolCall, result: Option<&ToolResult>) -> usize {
    match result.and_then(facts).and_then(|f| f.diff.as_ref()) {
        Some(facts) => diff::facts_len(facts),
        None => diff::texts_len(argument(call, "old_string"), argument(call, "new_string")),
    }
}

/// The result of a call that finished and took effect: neither failed
/// nor interrupted.
pub fn succeeded(result: Option<&ToolResult>) -> Option<&ToolResult> {
    result.filter(|r| !r.failed && !r.interrupted && !r.skipped)
}

/// Whether a call shows as a diff: a file change the server described,
/// or an edit of an older log, before it failed.
pub fn has_diff(call: &ToolCall, result: Option<&ToolResult>) -> bool {
    if result.is_some_and(|r| r.failed || r.interrupted || r.skipped) {
        return false;
    }
    match call.name.as_str() {
        "edit_file" => true,
        "write_file" => result.and_then(facts).is_some_and(|f| f.diff.is_some()),
        _ => false,
    }
}

fn facts(result: &ToolResult) -> Option<&Facts> {
    result.facts.as_deref()
}

/// The tests a shell run reported, as its rows show them; built once
/// per result.
#[derive(Debug, Clone, PartialEq)]
pub struct Tests {
    pub total: u64,
    pub failed: u64,
    pub files: Vec<TestFile>,
}

/// One file, package, or test binary of a run.
#[derive(Debug, Clone, PartialEq)]
pub struct TestFile {
    pub name: String,
    /// The runner names a file, not a package or test binary.
    pub is_path: bool,
    pub failed: bool,
    /// Its count, such as `2 tests, 1 failed`.
    pub summary: String,
    pub cases: Vec<TestCase>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaseStatus {
    Pass,
    Fail,
    Skip,
}

/// One test, with why it failed or was skipped when the runner said.
#[derive(Debug, Clone, PartialEq)]
pub struct TestCase {
    pub name: String,
    pub status: CaseStatus,
    /// How long it took, when that is worth saying.
    pub duration: Option<String>,
    pub message: String,
    pub location: String,
}

impl TestCase {
    /// Whether the case opens to a message or a location.
    pub fn opens(&self) -> bool {
        !self.message.is_empty() || !self.location.is_empty()
    }
}

/// A case that ran this long shows how long it took.
const SLOW_CASE_MS: i64 = 100;

/// The tests a finished shell run reported, from its facts.
pub fn tests(call: &ToolCall, result: Option<&ToolResult>) -> Option<Tests> {
    let result = succeeded(result)?;
    let facts = facts(result)?.tests.as_ref()?;
    (call.name == "shell" && facts.totals.tests > 0).then(|| test_view(facts))
}

fn test_view(facts: &TestFacts) -> Tests {
    let files = facts
        .files
        .iter()
        .map(|file| {
            let failed = file.failed() as u64;
            TestFile {
                name: file.file.clone(),
                is_path: file.file.starts_with('/')
                    || matches!(facts.runner.as_str(), "pytest" | "jest" | "vitest"),
                failed: failed > 0,
                summary: count_tests(file.tests.max(file.cases.len() as u64), failed),
                cases: file
                    .cases
                    .iter()
                    .map(|c| TestCase {
                        name: c.name.clone(),
                        status: match c.status.as_str() {
                            TEST_FAIL => CaseStatus::Fail,
                            TEST_SKIP => CaseStatus::Skip,
                            _ => CaseStatus::Pass,
                        },
                        duration: (c.duration_ms >= SLOW_CASE_MS)
                            .then(|| crate::theme::duration(c.duration_ms)),
                        message: message(c),
                        location: c.location.clone(),
                    })
                    .collect(),
            }
        })
        .collect();
    Tests {
        total: facts.totals.tests,
        failed: facts.totals.failed,
        files,
    }
}

/// Why a case failed, without the location it starts with when the
/// location shows on its own.
fn message(case: &ev_protocol::TestCase) -> String {
    let text = case.message.trim_end();
    let text = match text.strip_prefix(case.location.as_str()) {
        Some(rest) if !case.location.is_empty() => rest.strip_prefix(':').unwrap_or(rest),
        _ => text,
    };
    text.trim_start().to_string()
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

/// The tests a group of calls ran and how many failed, when it ran any.
pub fn group_tests(calls: &[&ToolCallItem]) -> Option<(u64, u64)> {
    let totals = calls
        .iter()
        .filter(|c| c.call.name == "shell")
        .filter_map(|c| c.result.as_ref().and_then(facts)?.tests.as_ref())
        .map(|t| (t.totals.tests, t.totals.failed));
    totals.reduce(|(t, f), (tests, failed)| (t + tests, f + failed))
}

/// How a quiet fact after a call reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Faint,
    Added,
    Removed,
}

/// A few words about what a call did, such as `+12 -3` or `80 lines`,
/// from the facts the server recorded, else from the call and its result
/// text. A call that failed or still runs has none.
pub fn details(call: &ToolCall, result: Option<&ToolResult>) -> Vec<(String, Tone)> {
    let Some(result) = succeeded(result) else {
        return Vec::new();
    };
    let facts = facts(result);
    match call.name.as_str() {
        "write_file" | "edit_file" => {
            let (added, removed) = changes(call, Some(result));
            let mut out = Vec::new();
            if added > 0 {
                out.push((format!("+{added}"), Tone::Added));
            }
            if removed > 0 {
                out.push((format!("-{removed}"), Tone::Removed));
            }
            out
        }
        "read_file" => facts
            .and_then(|f| f.read.as_ref())
            .map(|r| {
                let count = if r.start > 0 && r.end >= r.start {
                    r.end - r.start + 1
                } else {
                    0
                };
                lines(count)
            })
            .map(|text| vec![(text, Tone::Faint)])
            .unwrap_or_default(),
        "grep_files" | "glob_files" => vec![(search(call, result), Tone::Faint)],
        "memory" => facts
            .and_then(|f| f.memory.as_ref())
            .map(|m| match m.action.as_str() {
                "search" => vec![(plural(m.facts.len(), "fact", "facts"), Tone::Faint)],
                _ => m
                    .facts
                    .iter()
                    .map(|f| (f.level.clone(), Tone::Faint))
                    .collect(),
            })
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn lines(n: u64) -> String {
    plural(n, "line", "lines")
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

/// What a search found, such as `14 matches in 6 files`.
fn search(call: &ToolCall, result: &ToolResult) -> String {
    let (matches, files, limited) = match facts(result).and_then(|f| f.search.as_ref()) {
        Some(s) => (s.matches, s.files, s.limited),
        None => count_results(&result.text),
    };
    let more = if limited { "+" } else { "" };
    match (call.name.as_str(), matches) {
        (_, 0) => "no matches".into(),
        ("glob_files", n) => format!("{n}{more} {}", if n == 1 { "file" } else { "files" }),
        (_, n) => format!(
            "{n}{more} {} in {}",
            if n == 1 { "match" } else { "matches" },
            plural(files, "file", "files")
        ),
    }
}

/// Counts a search result of an older server: one result per line, a
/// file per distinct path before the first colon.
fn count_results(text: &str) -> (u64, u64, bool) {
    if text == "no matches" {
        return (0, 0, false);
    }
    let mut paths: Vec<&str> = Vec::new();
    let mut matches = 0;
    let mut limited = false;
    for line in text.lines() {
        if line.starts_with("[limit reached") {
            limited = true;
            continue;
        }
        matches += 1;
        let path = line.split_once(':').map_or(line, |(path, _)| path);
        if paths.last() != Some(&path) {
            paths.push(path);
        }
    }
    paths.sort_unstable();
    paths.dedup();
    (matches, paths.len() as u64, limited)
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
        "edit_file" => line_changes(argument(call, "old_string"), argument(call, "new_string")),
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

/// The lines a group of calls added and removed, summed.
pub fn group_changes(calls: &[&ToolCallItem]) -> (u64, u64) {
    calls.iter().fold((0, 0), |(added, removed), c| {
        let (a, r) = changes(&c.call, c.result.as_ref());
        (added + a, removed + r)
    })
}

/// What a call did, as a past-tense verb; a write that made a new file
/// created it.
pub fn call_verb<'a>(call: &'a ToolCall, result: Option<&ToolResult>) -> &'a str {
    let created = result
        .and_then(facts)
        .and_then(|f| f.edit.as_ref())
        .is_some_and(|e| e.created);
    if created {
        return "Created";
    }
    if call.name == "session_send" {
        return match result {
            None => "Sending a note to",
            Some(result) if result.failed || result.interrupted || result.skipped => {
                "Send a note to"
            }
            Some(_) => "Sent a note to",
        };
    }
    if call.name == "subagent" {
        if result.is_some_and(|r| r.failed || r.interrupted || r.skipped) {
            return match (argument(call, "action"), argument(call, "task").is_empty()) {
                ("models", _) => "List agent models",
                ("stop", _) => "Stop",
                (_, true) => "Wait for",
                _ => "Start agent",
            };
        }
        return match (
            argument(call, "action"),
            argument(call, "task").is_empty(),
            result.is_some(),
        ) {
            ("models", _, false) => "Listing agent models",
            ("models", _, true) => "Listed agent models",
            ("stop", _, false) => "Stopping",
            ("stop", _, true) => "Requested stop for",
            (_, true, false) => "Waiting for",
            (_, true, true) => "Waited for",
            (_, false, false) => "Starting agent",
            (_, false, true) => "Started agent",
        };
    }
    if call.name == "memory" {
        return memory_verb(argument(call, "action"), result);
    }
    if call.name == "skill" {
        return skill_verb(call, result);
    }
    if call.name == "browser" {
        return browser_verb(
            argument(call, "action"),
            !argument(call, "selector").is_empty(),
        );
    }
    if call.name == "computer" {
        return computer_verb(argument(call, "action"));
    }
    verb(&call.name)
}

fn skill_verb(call: &ToolCall, result: Option<&ToolResult>) -> &'static str {
    let resource = !argument(call, "resource").is_empty();
    match (resource, result) {
        (true, None) => "Reading skill resource",
        (true, Some(_)) => "Read skill resource",
        (false, None) => "Loading skill",
        (false, Some(r)) if r.failed || r.interrupted => "Load skill",
        (false, Some(_)) => "Loaded skill",
    }
}

/// Memory completion wording requires a successful result.
fn memory_verb(action: &str, result: Option<&ToolResult>) -> &'static str {
    let (pending, attempt, done) = match action {
        "add" => ("Remembering", "Remember", "Remembered"),
        "update" => ("Updating memory", "Update memory", "Updated memory"),
        "forget" => ("Forgetting memory", "Forget memory", "Forgot"),
        "search" => ("Searching memory", "Search memory", "Searched memory"),
        _ => return "Memory action",
    };
    match result {
        None => pending,
        Some(_) if succeeded(result).is_some() => done,
        Some(_) => attempt,
    }
}

/// What a call did, as a past-tense verb.
pub fn verb(name: &str) -> &str {
    match name {
        "shell" => "Ran",
        "experiment" => "Tested hypothesis",
        "read_file" => "Read",
        "skill" => "Loaded skill",
        "write_file" => "Wrote",
        "edit_file" => "Edited",
        "glob_files" => "Listed",
        "grep_files" => "Searched",
        "subagent" => "Delegated",
        "codemode" => "Ran program",
        "session_self" => "Read session identity",
        "session_list" => "Listed sessions",
        "machines" => "Listed machines",
        "mcp_search" => "Searched tools",
        "mcp_select_tool" => "Selected",
        other if other.starts_with("mcp__") => "Called",
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::activity_view::activity_tally;
    use super::*;
    use serde_json::json;

    #[test]
    fn session_notes_and_agent_waits_have_compact_action_labels() {
        let id = "a".repeat(32);
        let send = call(
            "session_send",
            json!({"key":"receipt-key","recipients":[{"session":id}],"text":"a long private payload"}),
        );
        assert_eq!(hint(&send), "session aaaaaaaaaaaa");
        assert_eq!(call_verb(&send, None), "Sending a note to");
        assert!(!hint(&send).contains("payload"));
        let Body::Text(body) = body(&send, None) else {
            panic!("expanded payload")
        };
        assert!(body.contains("a long private payload"));
        let many = call(
            "session_send",
            json!({"recipients":[{"session":id},{"session":"b".repeat(32)}]}),
        );
        assert_eq!(hint(&many), "2 sessions");
        let wait = call("subagent", json!({"session":id}));
        assert_eq!(hint(&wait), "agent aaaaaaaaaaaa");
        assert_eq!(call_verb(&wait, None), "Waiting for");
        assert_eq!(
            call_verb(
                &call("subagent", json!({"action":"stop","session":id})),
                None
            ),
            "Stopping"
        );
        let task = call(
            "subagent",
            json!({"task":"Review these changes. ".repeat(100)}),
        );
        assert_eq!(call_verb(&task, None), "Starting agent");
        assert!(hint(&task).chars().count() <= 96);
        assert!(exact_hint(&task).len() > hint(&task).len());
    }

    #[test]
    fn agent_outcomes_do_not_repeat_identity_or_claim_stop_completion() {
        let id = "a".repeat(32);
        let wait = call("subagent", json!({"session":id}));
        let mut running = result("still working", false);
        running.facts =
            serde_json::from_value(json!({"subagent":{"child":id,"status":"running"}})).ok();
        assert_eq!(
            coordination_summary(&wait, Some(&running)).unwrap(),
            "Agent still running."
        );
        let unknown = result("legacy result", false);
        let summary = coordination_summary(&wait, Some(&unknown)).unwrap();
        assert!(
            !summary.contains(&id[..12]),
            "the header already links the ID"
        );
        assert!(summary.contains("unknown"));
        let stop = call("subagent", json!({"action":"stop","session":id}));
        assert_eq!(call_verb(&stop, Some(&running)), "Requested stop for");
        let launch = call("subagent", json!({"task":"Review the labels"}));
        let overlay = result("running\n\nReview in progress.", false);
        let summary = coordination_summary(&launch, Some(&overlay)).unwrap();
        assert!(summary.contains("Agent still running."));
        assert!(summary.contains("Review in progress."));
        assert!(!summary.contains("Request returned"));
        assert_eq!(status(&wait, Some(&running)), Status::Done);
        for (child_status, expected) in [
            ("starting", "Agent starting."),
            ("done", "Agent finished."),
            ("failed", "Agent failed."),
            ("interrupted", "Agent interrupted."),
            ("unreachable", "Agent status unavailable."),
            ("future-status", "Agent status unknown."),
        ] {
            let mut observed = result("observed result", false);
            observed.facts =
                serde_json::from_value(json!({"subagent":{"child":id,"status":child_status}})).ok();
            assert!(
                coordination_summary(&wait, Some(&observed))
                    .unwrap()
                    .starts_with(expected)
            );
            assert_eq!(call_verb(&wait, Some(&observed)), "Waited for");
        }
        for flag in ["failed", "interrupted", "skipped"] {
            let mut attempted = result("request did not complete", false);
            match flag {
                "failed" => attempted.failed = true,
                "interrupted" => attempted.interrupted = true,
                _ => attempted.skipped = true,
            }
            assert_eq!(call_verb(&stop, Some(&attempted)), "Stop");
            assert_eq!(call_verb(&launch, Some(&attempted)), "Start agent");
            assert_eq!(call_verb(&wait, Some(&attempted)), "Wait for");
            assert!(
                coordination_summary(&wait, Some(&attempted))
                    .unwrap()
                    .contains("did not complete successfully")
            );
        }
        let Body::Text(raw) = body(&wait, Some(&running)) else {
            panic!("raw coordination body")
        };
        assert!(raw.contains(&id));
        assert!(raw.contains("still working"));
    }

    #[test]
    fn agent_metadata_matches_only_the_owning_launch_or_exact_child() {
        let time = chrono::Utc::now().fixed_offset();
        let mut tool = ToolCallItem {
            time,
            call: call("subagent", json!({"session":"child-id"})),
            result: None,
            child: None,
        };
        let metadata = vec![ev_protocol::DelegationState {
            call: "launch".into(),
            child: "child-id".into(),
            task: "Review labels".into(),
            ..Default::default()
        }];
        assert_eq!(
            agent_delegation(&tool, &metadata).unwrap().task,
            "Review labels"
        );
        tool.call.arguments = json!({"session":"child"});
        assert!(
            agent_delegation(&tool, &metadata).is_none(),
            "prefixes are ambiguous"
        );
        tool.call.id = "launch".into();
        tool.call.arguments = json!({"task":"Review labels"});
        assert_eq!(
            agent_delegation(&tool, &metadata).unwrap().child,
            "child-id"
        );
        assert!(
            agent_delegation(&tool, &[]).is_none(),
            "do not cross transcript scopes"
        );
        tool.call.name = "session_send".into();
        assert!(agent_delegation(&tool, &metadata).is_none());
    }

    #[test]
    fn note_delivery_distinguishes_receipts_from_reading_and_unknown_outcomes() {
        let send = call(
            "session_send",
            json!({"recipients":[{"session":"a".repeat(32)}],"text":"Review the changes"}),
        );
        let accepted = result(r#"{"receipts":[{"status":"accepted"}]}"#, false);
        let summary = coordination_summary(&send, Some(&accepted)).unwrap();
        assert!(summary.contains("Review the changes"));
        assert!(summary.contains("Accepted - not confirmed read or completed"));
        assert!(!summary.contains("{\""));
        let unknown = result("response lost", true);
        assert!(
            coordination_summary(&send, Some(&unknown))
                .unwrap()
                .contains("outcome unknown")
        );
        let rejected = result(r#"{"receipts":[{"status":"rejected"}]}"#, true);
        assert!(
            coordination_summary(&send, Some(&rejected))
                .unwrap()
                .contains("Accepted 0 of 1")
        );
        let unaddressed = call("session_send", json!({"text":"Review the changes"}));
        let partial = result(
            r#"{"receipts":[{"status":"accepted"},{"status":"rejected"}]}"#,
            true,
        );
        assert!(
            coordination_summary(&unaddressed, Some(&partial))
                .unwrap()
                .contains("Accepted 1 of 2")
        );
    }

    #[test]
    fn programs_show_their_source_and_returned_value() {
        let program = call(
            "codemode",
            json!({"source":"(let rows (json x)\n  (len rows))"}),
        );
        assert_eq!(verb("codemode"), "Ran program");
        assert_eq!(hint(&program), "(let rows (json x) ...");
        let result = ToolResult {
            seq: 0,
            time: chrono::Utc::now().fixed_offset(),
            text: "3".into(),
            failed: false,
            interrupted: false,
            skipped: false,
            facts: None,
            run: None,
            attachments: None,
        };
        let Body::Program(shown) = body(&program, Some(&result)) else {
            panic!("programs have their own presentation");
        };
        assert_eq!(shown.source, "(let rows (json x)\n  (len rows))");
        assert_eq!(shown.value, "3");
        assert_eq!(shown.inline, "3");
        assert_eq!(activity_tally(["codemode", "codemode"]), "2 programs");
    }

    #[test]
    fn ask_preview_uses_question_and_safe_fallback() {
        let ask = call(
            "ask",
            json!({"questions":[{"question":"  Which\nlayout? 日本語 "},{"question":"When?"},{"question":"Why?"}]}),
        );
        assert_eq!(hint(&ask), "Which layout? 日本語");
        assert_eq!(ask_count(&ask), 3);
        for args in [
            json!(null),
            json!({}),
            json!({"questions":[]}),
            json!({"questions":"broken"}),
            json!({"questions":[{"question":42}]}),
            json!({"questions":[{"question":" "}]}),
        ] {
            let ask = call("ask", args);
            assert_eq!(hint(&ask), "Question");
            assert!(matches!(body(&ask, None), Body::Question { .. }));
        }
    }

    #[test]
    fn ask_expanded_preserves_questions_options_and_result() {
        let ask = call(
            "ask",
            json!({"questions":[{"question":"Which layout?","hint":"Pick one","multiple":true,
            "options":[{"title":"Quiet","description":"Inline","recommended":true}]}, {"question":"When?"}]}),
        );
        assert_eq!(body(&ask, Some(&result("Selected Quiet", false))), Body::Question {
            text: "Which layout?\nPick one\nChoose one or more options\n• Quiet (recommended) — Inline\n\nWhen?".into(),
            output: "Selected Quiet".into(),
        });
        assert_eq!(ask.arguments["questions"][0]["question"], "Which layout?");
    }

    #[test]
    fn ask_expanded_keeps_readable_fields_in_malformed_questions() {
        for (args, expected) in [
            (
                json!({"questions":[{"question":"Which layout?","options":[{}]}]}),
                "Which layout?",
            ),
            (json!({"questions":[{"question":" "}]}), "Question"),
            (
                json!({"questions":[{"question":"First?","hint":42},{"question":false}]}),
                "First?\n\nQuestion",
            ),
        ] {
            assert_eq!(
                body(&call("ask", args), None),
                Body::Question {
                    text: expected.into(),
                    output: String::new()
                }
            );
        }
    }

    #[test]
    fn experiment_header_does_not_dump_its_json_arguments() {
        let c = call(
            "experiment",
            serde_json::json!({"command":"cargo test -p sample", "hypothesis":"Keyboard focus reaches the disclosure", "expected":"one passing test"}),
        );
        assert_eq!(
            display_hint(&ToolCallItem {
                call: c.clone(),
                result: None,
                child: None,
                time: "2026-10-25T12:00:00Z".parse().unwrap()
            }),
            "Keyboard focus reaches the disclosure"
        );
        assert!(
            matches!(body(&c, None), Body::Command { command, .. } if command == "cargo test -p sample")
        );
    }

    fn call(name: &str, arguments: serde_json::Value) -> ToolCall {
        ToolCall {
            id: "c".into(),
            name: name.into(),
            arguments,
        }
    }

    fn result(text: &str, failed: bool) -> ToolResult {
        ToolResult {
            seq: 0,
            time: chrono::DateTime::parse_from_rfc3339("2026-10-18T10:00:00Z").unwrap(),
            text: text.into(),
            failed,
            interrupted: false,
            skipped: false,
            facts: None,
            run: None,
            attachments: None,
        }
    }

    #[test]
    fn skipped_calls_are_counted_apart_and_read_as_skipped() {
        let ran = ToolCallItem {
            time: chrono::DateTime::parse_from_rfc3339("2026-10-18T10:00:00Z").unwrap(),
            call: call("shell", json!({"action":"run","command":"ls"})),
            result: Some(result("{}", false)),
            child: None,
        };
        let mut skipped = ran.clone();
        skipped.result.as_mut().unwrap().skipped = true;
        assert_eq!(group_tally(&[&ran, &skipped]), "1 command · 1 call skipped");
        assert_eq!(group_tally(&[&skipped]), "1 call skipped");
        assert_eq!(
            status(&skipped.call, skipped.result.as_ref()),
            Status::Skipped
        );
        assert!(succeeded(skipped.result.as_ref()).is_none());
    }

    #[test]
    fn skill_hints_show_names_and_resources_without_json() {
        let location = "/Users/demo/.ev/skills/agi-gh-submit-pr/SKILL.md";
        let skill = call("skill", json!({"location": location}));
        assert_eq!(hint(&skill), "agi-gh-submit-pr");
        assert_eq!(exact_hint(&skill), location);
        assert_eq!(skill_target(&skill), Some((location, "")));
        assert_eq!(
            body(&skill, Some(&result("# Instructions", false))),
            Body::Text("# Instructions".into())
        );
        let resource = call(
            "skill",
            json!({"location": location, "resource": "references/checklist.md"}),
        );
        assert_eq!(
            hint(&resource),
            "agi-gh-submit-pr / references/checklist.md"
        );
        assert_eq!(
            exact_hint(&resource),
            format!("{location} / references/checklist.md")
        );
        assert_eq!(
            skill_target(&resource),
            Some((location, "references/checklist.md"))
        );
        assert_eq!(
            hint(&call(
                "skill",
                json!({"location": ".ev/skills/review/SKILL.md"})
            )),
            "review"
        );
        assert_eq!(
            hint(&call("skill", json!({"location": "SKILL.md"}))),
            "SKILL.md"
        );
        assert_eq!(hint(&call("skill", json!({}))), "unknown skill");
        assert_eq!(
            hint(&call("skill", json!({"location": 42}))),
            "unknown skill"
        );
    }

    #[test]
    fn skill_labels_follow_status_and_group_with_other_calls() {
        let skill = call("skill", json!({"location": "/skills/review/SKILL.md"}));
        assert_eq!(call_verb(&skill, None), "Loading skill");
        assert_eq!(
            call_verb(&skill, Some(&result("loaded", false))),
            "Loaded skill"
        );
        assert_eq!(
            call_verb(&skill, Some(&result("not found", true))),
            "Load skill"
        );
        let mut interrupted = result("interrupted", false);
        interrupted.interrupted = true;
        assert_eq!(call_verb(&skill, Some(&interrupted)), "Load skill");
        let resource = call("skill", json!({"resource": "guide.md"}));
        assert_eq!(call_verb(&resource, None), "Reading skill resource");
        assert_eq!(
            call_verb(&resource, Some(&result("guide", false))),
            "Read skill resource"
        );
        assert_eq!(
            activity_tally(["skill", "read_file", "skill"]),
            "2 skills · 1 file read"
        );
        assert_eq!(
            activity_tally([
                skill.name.as_str(),
                resource.name.as_str(),
                resource.name.as_str()
            ]),
            "3 skills"
        );
    }

    fn mcp_item(operation: &str, arguments: serde_json::Value) -> ToolCallItem {
        ToolCallItem {
            time: result("", false).time,
            call: call(&format!("mcp__work__{operation}"), arguments),
            result: None,
            child: None,
        }
    }

    #[test]
    fn ordinary_display_preserves_call_helpers() {
        for name in [
            "shell",
            "read_file",
            "write_file",
            "edit_file",
            "glob_files",
            "grep_files",
            "subagent",
            "machines",
            "memory",
            "custom_tool",
        ] {
            for action in ["add", "update", "forget", "search"] {
                let mut item = mcp_item("unused", json!({"action": action, "path": "a/b"}));
                item.call.name = name.into();
                let original_hint = hint(&item.call);
                let original_exact = exact_hint(&item.call);
                for outcome in [None, Some(result("ok", false)), Some(result("no", true))] {
                    item.result = outcome;
                    assert_eq!(display_hint(&item), original_hint);
                    assert_eq!(hint(&item.call), original_hint);
                    assert_eq!(exact_hint(&item.call), original_exact);
                }
            }
        }
    }

    #[test]
    fn selection_names_its_target_and_search_its_words() {
        let mut item = mcp_item(
            "unused",
            json!({"tool": "run\n\u{202e}query", "server": "work\tserver"}),
        );
        item.call.name = "mcp_select_tool".into();
        assert_eq!(display_hint(&item), "run  query on work server");
        assert_eq!(verb(&item.call.name), "Selected");
        item.call.arguments = json!({"tool": "x".repeat(10000), "server": "y".repeat(10000)});
        assert_eq!(display_hint(&item).chars().count(), 196);
        item.call.arguments = json!({});
        assert_eq!(display_hint(&item), "a tool");
        item.call.name = "mcp_search".into();
        assert_eq!(verb(&item.call.name), "Searched tools");
        assert_eq!(display_hint(&item), "");
        item.call.arguments = json!({"query": "ticket\n\u{202e}issue"});
        assert_eq!(display_hint(&item), "ticket  issue");
        assert_eq!(hint(&item.call), "MCP call");
        assert_eq!(exact_hint(&item.call), "MCP call");
    }

    #[test]
    fn large_json_results_read_indented_and_cut() {
        let rows: Vec<_> = (0..3000)
            .map(|i| json!({"id": i, "tags": ["a", "b"]}))
            .collect();
        let text = json!({ "rows": rows }).to_string();
        assert!(text.len() > MCP_BYTES);
        let shown = result_preview(&text);
        assert!(shown.len() <= MCP_BYTES);
        assert!(shown.lines().count() > 100);
        assert!(shown.ends_with(TRUNCATED));
        let wide = json!([vec![0; MCP_BYTES], vec![0; MCP_BYTES]]);
        assert!(json_preview(&wide).len() <= MCP_BYTES);
    }

    #[test]
    fn remote_display_never_promotes_private_queries() {
        for operation in ["searchAll", "slackSearch", "runHoneycombQuery"] {
            let item = mcp_item(
                operation,
                json!({"query":"secret@example.test", "token":"private"}),
            );
            assert_eq!(display_hint(&item), format!("{operation} on work"));
            assert_eq!(display_name(&item), format!("{operation} on work"));
            assert_eq!(hint(&item.call), "MCP call");
            assert_eq!(exact_hint(&item.call), "MCP call");
        }
    }

    #[test]
    fn remote_identity_is_bounded_and_unparsed_names_read_as_called() {
        let mut item = mcp_item("run\n\u{202e}query", json!({"query":"hidden"}));
        item.call.name = format!("mcp__\u{001b}{}__run\n\u{202e}query", "x".repeat(10000));
        let label = display_hint(&item);
        assert!(label.len() < 800);
        assert!(!label.chars().any(|c| c.is_control() || c == '\u{202e}'));
        item.call.name = "mcp__opaque".into();
        assert_eq!(display_name(&item), "mcp__opaque");
        item.call.name = "mcp__tickets__getTicket".into();
        assert_eq!(display_name(&item), "getTicket on tickets");
        assert_eq!(tool_label("mcp__a__b__c"), "b__c on a");
        assert_eq!(tool_label("mcp_search"), "MCP search");
        item.call.name = "legacy_custom".into();
        assert_eq!(display_name(&item), "legacy_custom");
        assert_eq!(display_hint(&item), hint(&item.call));
        assert!(!is_mcp(&call("mcp_custom", json!({}))));
    }

    #[test]
    fn activity_names_remote_tools_as_their_calls_read() {
        assert_eq!(activity("running shell"), "running shell");
        assert_eq!(activity("responding"), "responding");
        assert_eq!(
            activity("running mcp__fake__sleep"),
            "running sleep on fake"
        );
        assert_eq!(activity("running mcp_search"), "running MCP search");
        assert_eq!(activity("running mcp__odd"), "running mcp__odd");
        assert_eq!(
            activity("running mcp__work__ticket_get_1a2b3c4d"),
            "running ticket_get_1a2b3c4d on work"
        );
    }

    #[test]
    fn mcp_calls_read_like_other_calls() {
        for (name, verb_text) in [
            ("mcp_search", "Searched tools"),
            ("mcp_select_tool", "Selected"),
            ("mcp__work__run", "Called"),
        ] {
            let mut item = mcp_item("run", json!({}));
            item.call.name = name.into();
            assert!(is_mcp(&item.call));
            assert_eq!(call_verb(&item.call, None), verb_text);
            assert_eq!(status(&item.call, None), Status::Running);
            item.result = Some(result("ok", false));
            assert_eq!(status(&item.call, item.result.as_ref()), Status::Done);
            item.result = Some(result("no", true));
            assert_eq!(
                status(&item.call, item.result.as_ref()),
                Status::Failed("failed".into())
            );
            item.result.as_mut().unwrap().interrupted = true;
            assert_eq!(
                status(&item.call, item.result.as_ref()),
                Status::Failed("interrupted".into())
            );
        }
        assert_eq!(
            activity_tally([
                "mcp_search",
                "mcp_select_tool",
                "mcp__work__run",
                "read_file",
                "mcp__chat__search",
            ]),
            "1 tool search · 1 tool selection · 2 MCP calls · 1 file read"
        );
    }

    #[test]
    fn mcp_inspection_bounds_each_section_without_mutating_originals() {
        let item = mcp_item("run", json!({"huge": "東京".repeat(MCP_BYTES)}));
        let raw = format!("{{broken{}", "東京".repeat(MCP_BYTES));
        let r = result(&raw, false);
        let Body::Mcp {
            callable,
            arguments,
            output,
        } = body(&item.call, Some(&r))
        else {
            panic!("MCP body");
        };
        assert_eq!(callable, "mcp__work__run");
        for text in [arguments, output] {
            assert!(text.len() <= MCP_BYTES);
            assert!(text.contains("preview truncated"));
        }
        assert_eq!(r.text, raw);
        assert_eq!(result_preview("not JSON"), "not JSON");
        assert!(result_preview(r#"{"ok":true}"#).contains('\n'));
        let deep = format!("{}0{}", "[".repeat(200), "]".repeat(200));
        assert_eq!(result_preview(&deep), deep);
        let mut value = json!(0);
        for _ in 0..100 {
            value = json!([value]);
        }
        assert!(json_preview(&value).contains("nested too deep"));
    }

    #[test]
    fn hints_name_what_a_call_touches() {
        assert_eq!(
            hint(&call("shell", json!({"action":"run","command":"ls -a"}))),
            "ls -a"
        );
        assert_eq!(
            hint(&call("shell", json!({"action":"read","id":"sh2"}))),
            "read sh2"
        );
        assert_eq!(
            hint(&call("read_file", json!({"path":"a.go","start_line":40}))),
            "a.go:40"
        );
        assert_eq!(
            hint(&call(
                "grep_files",
                json!({"query":"TODO","path":"internal"})
            )),
            "TODO in internal"
        );
        assert_eq!(
            hint(&call(
                "subagent",
                json!({"machine":"xps","task":"run nproc"})
            )),
            "xps · run nproc"
        );
        assert_eq!(
            hint(&call("subagent", json!({"session":"5d78c948"}))),
            "agent 5d78c948"
        );
        assert_eq!(hint(&call("machines", json!({}))), "");
    }

    #[test]
    fn file_hints_contract_home_without_changing_arguments_or_bodies() {
        let home = std::env::var("HOME").expect("test has a home directory");
        let path = format!("{home}/project with spaces/東京/file.rs");
        for name in ["read_file", "write_file", "edit_file"] {
            let call = call(name, json!({"path": path, "start_line": 12}));
            let expected = if name == "read_file" {
                "~/project with spaces/東京/file.rs:12"
            } else {
                "~/project with spaces/東京/file.rs"
            };
            assert_eq!(hint(&call), expected, "{name}");
            assert_eq!(exact_hint(&call), expected.replace('~', &home), "{name}");
            assert_eq!(argument(&call, "path"), path);
        }
        for name in ["glob_files", "grep_files"] {
            let call = call(
                name,
                json!({"path": path, "pattern": "*.rs", "query": "TODO"}),
            );
            let what = if name == "glob_files" { "*.rs" } else { "TODO" };
            assert_eq!(
                hint(&call),
                format!("{what} in ~/project with spaces/東京/file.rs")
            );
            assert_eq!(argument(&call, "path"), path);
        }
        let command = format!("cat '{path}'");
        let shell = call("shell", json!({"command": command}));
        assert_eq!(hint(&shell), command);
        assert_eq!(
            body(&shell, Some(&result(&path, false))),
            Body::Command {
                command,
                output: path.clone(),
            }
        );
        assert_eq!(hint(&call("memory", json!({"text": path}))), path);
    }

    #[test]
    fn edit_labels_distinguish_changes_to_the_same_file() {
        let path = "/work/project/view/highlighting_tests.rs";
        let mut item = mcp_item("", json!({"path": path}));
        for name in ["edit_file", "write_file"] {
            item.call.name = name.into();
            assert_eq!(display_hint(&item), path);
            for (start, marker, expected) in [(34, '-', 37), (54, '-', 57), (0, '+', 1)] {
                let lines = if start == 0 {
                    vec!["+new".to_string()]
                } else {
                    vec![
                        " context".into(),
                        " context".into(),
                        " context".into(),
                        format!("{marker}changed"),
                    ]
                };
                item.result = Some(with_facts(
                    "edited",
                    json!({"diff": {
                        "path": path,
                        "hunks": [{"old_start": start, "new_start": if start == 0 { 1 } else { start }, "lines": lines}]
                    }}),
                ));
                assert_eq!(display_hint(&item), format!("{path}:{expected}"));
                assert_eq!(
                    display_hint_in(&item, "/work/project"),
                    format!("./view/highlighting_tests.rs:{expected}")
                );
                assert_eq!(exact_hint(&item.call), path);
                item.result.as_mut().unwrap().failed = true;
                assert_eq!(display_hint(&item), path);
                item.result.as_mut().unwrap().failed = false;
                item.result.as_mut().unwrap().interrupted = true;
                assert_eq!(display_hint(&item), path);
            }
            item.result = Some(with_facts("edited", json!({"diff": {"hunks": []}})));
            assert_eq!(display_hint(&item), path);
            item.result = Some(result("legacy result without facts", false));
            assert_eq!(display_hint(&item), path);
            item.result = None;
        }
    }

    #[test]
    fn changed_files_use_current_coordinates_and_keep_exact_paths() {
        let path = "/work/a file:12.rs";
        for name in ["edit_file", "write_file"] {
            let mut item = mcp_item("", json!({"path": path}));
            item.call.name = name.into();
            assert_eq!(
                changed_file(&item),
                None,
                "running calls cannot open a change"
            );
            for (old, new, new_lines, lines, expected) in [
                (34, 54, 2, vec![" context", "-old", "+new"], 55),
                (0, 1, 1, vec!["+created"], 1),
                (1, 0, 0, vec!["-deleted"], 1),
                (8, 4, 0, vec!["-deleted"], 5),
                (8, 4, 1, vec![" context", "-deleted"], 5),
            ] {
                item.result = Some(with_facts(
                    "edited",
                    json!({"diff": {
                        "path": path,
                        "hunks": [{"old_start": old, "new_start": new, "new_lines": new_lines, "lines": lines}]
                    }}),
                ));
                assert_eq!(changed_file(&item), Some((path, expected)));
            }
            item.result = Some(result("legacy result", false));
            assert_eq!(changed_file(&item), Some((path, 1)));
            item.result.as_mut().unwrap().failed = true;
            assert_eq!(changed_file(&item), None);
            item.result.as_mut().unwrap().failed = false;
            item.result.as_mut().unwrap().interrupted = true;
            assert_eq!(changed_file(&item), None);
            item.result.as_mut().unwrap().interrupted = false;
            item.result.as_mut().unwrap().skipped = true;
            assert_eq!(changed_file(&item), None);
            item.result.as_mut().unwrap().skipped = false;
            item.call.arguments["path"] = "".into();
            assert_eq!(changed_file(&item), None);
            item.call.arguments["path"] = path.into();
            item.call.name = "read_file".into();
            assert_eq!(changed_file(&item), None);
        }
    }

    #[test]
    fn test_runner_identifies_file_headings_without_rewriting_names() {
        for (runner, name, is_path) in [
            ("pytest", "tests/test_main.py", true),
            ("jest", "tests/main.test.js", true),
            ("vitest", "tests/main.test.ts", true),
            ("go", "github.com/org/project/pkg", false),
            ("cargo", "test-binary", false),
            ("cargo", "/work/project/tests/main.rs", true),
        ] {
            let facts: TestFacts = serde_json::from_value(json!({
                "runner": runner,
                "files": [{"file": name, "tests": 1}],
                "totals": {"tests": 1, "passed": 1}
            }))
            .unwrap();
            let file = &test_view(&facts).files[0];
            assert_eq!(file.is_path, is_path, "{runner}: {name}");
            assert_eq!(file.name, name);
        }
    }

    #[test]
    fn workspace_file_hints_keep_original_arguments_and_content() {
        let cwd = "/work/managed/workspaces/session";
        let path = format!("{cwd}/internal/東京/file.rs");
        for (name, expected) in [
            ("read_file", "./internal/東京/file.rs:12"),
            ("write_file", "./internal/東京/file.rs"),
            ("edit_file", "./internal/東京/file.rs"),
            ("glob_files", "*.rs in ./internal/東京/file.rs"),
            ("grep_files", "TODO in ./internal/東京/file.rs"),
        ] {
            let call = call(
                name,
                json!({"path": path, "start_line": 12,
                "pattern": "*.rs", "query": "TODO"}),
            );
            assert_eq!(hint_in(&call, cwd), expected, "{name}");
            assert_eq!(argument(&call, "path"), path);
            assert!(exact_hint(&call).contains(&path));
        }
        let command = format!("cat '{path}'");
        let shell = call("shell", json!({"command": command}));
        assert_eq!(hint_in(&shell, cwd), command);
        assert_eq!(
            body(&shell, Some(&result(&path, false))),
            Body::Command {
                command,
                output: path.clone(),
            }
        );
        assert_eq!(hint_in(&call("memory", json!({"text": path})), cwd), path);
    }

    #[test]
    fn paused_subagent_remains_unfinished_and_visible() {
        let child = call("subagent", json!({}));
        let paused = status(
            &child,
            Some(&result("running (paused)\nchild output", false)),
        );
        assert_eq!(paused, Status::Background(String::new()));
        assert_eq!(paused.label(), "still working");
    }

    #[test]
    fn shell_status_comes_from_the_exit_code() {
        let shell = call("shell", json!({"command":"false"}));
        let exit = |code: i64| {
            result(
                &format!(r#"{{"id":"sh1","running":false,"exit_code":{code},"output":"x"}}"#),
                false,
            )
        };
        assert_eq!(status(&shell, Some(&exit(0))), Status::Done);
        assert_eq!(
            status(&shell, Some(&exit(2))),
            Status::Failed("exit 2".into())
        );
        let running = result(r#"{"id":"sh3","running":true,"output":""}"#, false);
        assert_eq!(
            status(&shell, Some(&running)),
            Status::Background("sh3".into())
        );
        assert_eq!(status(&shell, None), Status::Running);
        assert_eq!(
            status(
                &call("read_file", json!({})),
                Some(&result("no such file", true))
            ),
            Status::Failed("failed".into())
        );
    }

    #[test]
    fn bodies_unwrap_shell_output_and_edits() {
        let shell = call("shell", json!({"command":"hostname"}));
        let r = result(
            r#"{"id":"sh1","running":false,"exit_code":0,"output":"xps\n"}"#,
            false,
        );
        assert_eq!(
            body(&shell, Some(&r)),
            Body::Command {
                command: "hostname".into(),
                output: "xps\n".into()
            }
        );
        let edit = call(
            "edit_file",
            json!({"path":"a","old_string":"x","new_string":"y"}),
        );
        let Body::Diff(diff) = body(&edit, Some(&result("edited a", false))) else {
            panic!("an edit shows as a diff");
        };
        assert_eq!(diff.lines.len(), 2);
        assert!(matches!(
            body(&edit, Some(&result("no", true))),
            Body::Text(_)
        ));
    }

    #[test]
    fn browser_snapshots_have_a_sidecar_and_preserve_raw_body() {
        let browser = call(
            "browser",
            json!({"action": "open", "url": "http://localhost/"}),
        );
        let snapshot = result(
            "Opened http://localhost/\nPage: http://localhost/\n- RootWebArea \"Fixture\" [ref=e55]\n- image [ref=e56]\n",
            false,
        );
        assert!(browser_snapshot(&browser, Some(&snapshot)).is_some());
        assert_eq!(
            body(&browser, Some(&snapshot)),
            Body::Text(snapshot.text.clone())
        );
    }

    #[test]
    fn computer_calls_read_as_gestures_without_window_handles() {
        let cases = [
            (json!({"action":"screenshot"}), "Took screenshot"),
            (
                json!({"action":"click", "x":120, "y":80}),
                "Clicked at 120, 80",
            ),
            (
                json!({"action":"press", "key":"Cmd+Shift+p"}),
                "Pressed keys Cmd+Shift+p",
            ),
            (
                json!({"action":"scroll", "direction":"down", "amount":600}),
                "Scrolled down",
            ),
            (
                json!({"action":"drag", "x":1, "y":2, "to_x":3, "to_y":4}),
                "Dragged from 1, 2 to 3, 4",
            ),
            (
                json!({"action":"move", "x":1.5, "y":2}),
                "Moved pointer at 1.5, 2",
            ),
            (json!({"action":"focus"}), "Focused window"),
            (
                json!({"action":"bounds", "width":800, "height":600}),
                "Resized window 800×600",
            ),
            (json!({"action":"windows"}), "Listed windows"),
            (
                json!({"action":"diagnostics"}),
                "Checked desktop permissions",
            ),
            (
                json!({"action":"type", "text":"private typed text"}),
                "Typed text",
            ),
            (json!({"action":"unknown"}), "Used computer"),
            (json!({}), "Used computer"),
            (json!({"action":"click", "x":"bad", "y":80}), "Clicked"),
        ];
        for (mut args, expected) in cases {
            args["window"] = json!("opaque-window-handle");
            let c = call("computer", args.clone());
            let item = ToolCallItem {
                time: result("", false).time,
                call: c.clone(),
                result: None,
                child: None,
            };
            let line = format!("{} {}", call_verb(&c, None), display_hint(&item));
            assert_eq!(line.trim(), expected);
            assert_eq!(c.arguments, args);
            assert_eq!(
                body(&c, Some(&result("raw output", false))),
                Body::Text(format!(
                    "{}\n\nraw output",
                    serde_json::to_string_pretty(&args).unwrap()
                ))
            );
        }
    }

    #[test]
    fn browser_calls_read_as_verb_lines() {
        let line = |args: serde_json::Value| {
            let c = call("browser", args);
            format!("{} {}", call_verb(&c, None), hint(&c))
                .trim()
                .to_string()
        };
        assert_eq!(
            line(json!({"action": "open", "url": "http://localhost:3000/"})),
            "Opened http://localhost:3000/"
        );
        assert_eq!(line(json!({"action": "screenshot"})), "Took screenshot");
        assert_eq!(
            line(json!({"action": "click", "selector": "@e4"})),
            "Clicked @e4"
        );
        // typed text stays out of the line, as it does out of approvals.
        assert_eq!(
            line(json!({"action": "fill", "selector": "#password", "text": "hunter2"})),
            "Filled #password"
        );
        assert_eq!(
            line(json!({"action": "viewport", "width": 390, "height": 844})),
            "Resized viewport 390x844"
        );
        assert_eq!(
            line(json!({"action": "wait", "text": "Saved"})),
            "Waited for Saved"
        );
        assert_eq!(line(json!({"action": "read"})), "Read page");
        assert_eq!(
            line(json!({"action": "read", "selector": "#out"})),
            "Read #out"
        );
        assert_eq!(activity_tally(["browser", "browser"]), "2 browser actions");
    }

    #[test]
    fn hints_keep_one_line_and_runs_read_as_words() {
        let script = call("shell", json!({"command":"python3 - <<'PY'\nprint(1)\nPY"}));
        assert_eq!(hint(&script), "python3 - <<'PY' ...");
        assert!(
            matches!(body(&script, None), Body::Command { command, .. } if command.ends_with("PY"))
        );
        assert_eq!(
            activity_tally(["shell", "read_file", "shell", "write_file", "edit_file"]),
            "2 commands · 1 file read · 2 edits"
        );
    }

    fn with_facts(text: &str, facts: serde_json::Value) -> ToolResult {
        ToolResult {
            facts: Some(Box::new(serde_json::from_value(facts).unwrap())),
            ..result(text, false)
        }
    }

    fn faint(text: &str) -> Vec<(String, Tone)> {
        vec![(text.into(), Tone::Faint)]
    }

    #[test]
    fn details_prefer_facts() {
        let edit = call(
            "edit_file",
            json!({"path":"a","old_string":"x","new_string":"y"}),
        );
        let r = with_facts(
            "edited a",
            json!({"edit":{"path":"a","added":12,"removed":3}}),
        );
        assert_eq!(
            details(&edit, Some(&r)),
            vec![("+12".into(), Tone::Added), ("-3".into(), Tone::Removed)]
        );
        let write = call("write_file", json!({"path":"a","content":"1\n2\n"}));
        let created = with_facts(
            "wrote",
            json!({"edit":{"path":"a","added":2,"created":true}}),
        );
        assert_eq!(call_verb(&write, Some(&created)), "Created");
        assert_eq!(call_verb(&write, Some(&result("wrote", false))), "Wrote");

        let read = call("read_file", json!({"path":"a"}));
        let range = |start, end, total| {
            let facts = json!({"read":{"path":"a","start":start,"end":end,"total":total}});
            details(&read, Some(&with_facts("", facts)))
        };
        assert_eq!(range(1, 80, 420), faint("80 lines"));
        assert_eq!(range(1, 2, 2), faint("2 lines"));
        assert_eq!(range(9, 0, 2), faint("0 lines"));
        assert_eq!(details(&read, Some(&result("1: x", false))), vec![]);

        let grep = call("grep_files", json!({"query":"TODO"}));
        let found = with_facts("", json!({"search":{"matches":14,"files":6}}));
        assert_eq!(details(&grep, Some(&found)), faint("14 matches in 6 files"));
        let glob = call("glob_files", json!({"pattern":"*.go"}));
        let one = with_facts("", json!({"search":{"matches":1,"files":1}}));
        assert_eq!(details(&glob, Some(&one)), faint("1 file"));

        let shell = call("shell", json!({"command":"go test"}));
        let slow = with_facts(
            "",
            json!({"shell":{"id":"sh1","exit_code":1,"duration_ms":12400}}),
        );
        assert_eq!(details(&shell, Some(&slow)), vec![]);
        assert_eq!(status(&shell, Some(&slow)), Status::Failed("exit 1".into()));
        let quick = with_facts(
            "",
            json!({"shell":{"id":"sh2","exit_code":0,"duration_ms":40}}),
        );
        assert_eq!(details(&shell, Some(&quick)), vec![]);
        let away = with_facts("", json!({"shell":{"id":"sh3","background":true}}));
        assert_eq!(
            status(&shell, Some(&away)),
            Status::Background("sh3".into())
        );
    }

    #[test]
    fn feed_metadata_counts_returned_lines_not_requested_or_total() {
        let read = call(
            "read_file",
            json!({"path":"a", "start_line":1020, "line_count":200}),
        );
        for (start, end, total, expected) in [
            (1020, 1032, 4000, "13 lines"),
            (4000, 4000, 4000, "1 line"),
            (4001, 0, 4000, "0 lines"),
            (1, 0, 0, "0 lines"),
            (1, 4000, 4000, "4000 lines"),
        ] {
            let result = with_facts("", json!({"read":{"start":start,"end":end,"total":total}}));
            assert_eq!(details(&read, Some(&result)), faint(expected));
        }
        assert_eq!(details(&read, None), [] as [(String, Tone); 0]);
    }

    #[test]
    fn feed_metadata_memory_verbs_require_success() {
        for (action, pending, attempt, done) in [
            ("add", "Remembering", "Remember", "Remembered"),
            (
                "update",
                "Updating memory",
                "Update memory",
                "Updated memory",
            ),
            ("forget", "Forgetting memory", "Forget memory", "Forgot"),
            (
                "search",
                "Searching memory",
                "Search memory",
                "Searched memory",
            ),
        ] {
            let call = call("memory", json!({"action":action}));
            assert_eq!(call_verb(&call, None), pending);
            assert_eq!(call_verb(&call, Some(&result("done", false))), done);
            for outcome in ["failed", "interrupted", "skipped"] {
                let mut result = result("not completed", outcome == "failed");
                result.interrupted = outcome == "interrupted";
                result.skipped = outcome == "skipped";
                assert_eq!(
                    call_verb(&call, Some(&result)),
                    attempt,
                    "{action} {outcome}"
                );
            }
        }
    }

    #[test]
    fn tests_read_from_their_facts() {
        let shell = call("shell", json!({"command":"go test -v ./..."}));
        let ran = with_facts(
            "",
            json!({"shell":{"id":"sh1","exit_code":1},"tests":{"runner":"go","files":[
                {"file":"example.com/m","tests":3,"cases":[
                    {"name":"TestAdd","status":"pass","duration_ms":120},
                    {"name":"TestSub","status":"fail","message":"m_test.go:9: want 1\n","location":"m_test.go:9"},
                    {"name":"TestMul","status":"skip"}]}],
                "totals":{"tests":3,"passed":1,"failed":1,"skipped":1}}}),
        );
        let run = tests(&shell, Some(&ran)).unwrap();
        assert_eq!((run.total, run.failed), (3, 1));
        let file = &run.files[0];
        assert!(file.failed);
        assert_eq!(file.summary, "3 tests, 1 failed");
        let statuses: Vec<_> = file.cases.iter().map(|c| c.status).collect();
        assert_eq!(
            statuses,
            [CaseStatus::Pass, CaseStatus::Fail, CaseStatus::Skip]
        );
        assert_eq!(file.cases[0].duration.as_deref(), Some("0.1s"));
        assert_eq!(file.cases[1].message, "want 1");
        assert!(file.cases[1].opens() && !file.cases[2].opens());
        assert_eq!(count_tests(1, 0), "1 test");

        let time = ran.time;
        let item = |result| ToolCallItem {
            time,
            call: shell.clone(),
            result,
            child: None,
        };
        let (a, b, c) = (item(Some(ran.clone())), item(Some(ran)), item(None));
        assert_eq!(group_tests(&[&a, &b, &c]), Some((6, 2)));
        assert_eq!(group_tests(&[&c]), None);
        assert!(tests(&shell, Some(&result("ok", false))).is_none());
    }

    #[test]
    fn details_of_older_logs_come_from_the_call() {
        let edit = call(
            "edit_file",
            json!({"path":"a","old_string":"a\nb\nc","new_string":"a\nB\nB2\nc"}),
        );
        assert_eq!(changes(&edit, Some(&result("edited a", false))), (2, 1));
        assert_eq!(changes(&edit, Some(&result("not found", true))), (0, 0));
        let grep = call("grep_files", json!({"query":"x"}));
        let text = "a.go:1: x\na.go:4: x\nb/c.go:2: x\n[limit reached; narrow the search]";
        assert_eq!(
            details(&grep, Some(&result(text, false))),
            faint("3+ matches in 2 files")
        );
        assert_eq!(
            details(&grep, Some(&result("no matches", false))),
            faint("no matches")
        );
    }
}
