//! The hint of a tool line: the command, path, query or task that follows
//! the verb. The wording follows the product's; a hint is one short line
//! and never holds a control or bidi character.

use std::borrow::Cow;

use ev_protocol::{DiffFacts, ToolCall, ToolCallItem};

use super::shell;
use super::tools::{argument, facts};

/// The width of a shell or remote preview.
const WIDTH: usize = 96;

/// Whether a character must not reach a one-line label.
pub fn invisible(c: char) -> bool {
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

/// A remote name in one short line.
pub fn atom(text: &str) -> String {
    let shown: String = text
        .chars()
        .take(WIDTH)
        .map(|c| if invisible(c) { ' ' } else { c })
        .collect();
    shown.trim().to_string()
}

fn on_server(tool: &str, server: &str) -> Option<String> {
    let (tool, server) = (atom(tool), atom(server));
    (!tool.is_empty() && !server.is_empty()).then(|| format!("{tool} on {server}"))
}

/// A tool's name as people read it: a remote MCP tool is `TOOL on SERVER`.
pub fn tool_label(name: &str) -> String {
    display_name(name).into_owned()
}

/// Most tools already carry their display name.
pub(crate) fn display_name(name: &str) -> Cow<'_, str> {
    match name {
        "mcp_search" => "MCP search".into(),
        "mcp_select_tool" => "MCP selection".into(),
        _ => name
            .strip_prefix("mcp__")
            .and_then(|rest| rest.split_once("__"))
            .and_then(|(server, tool)| on_server(tool, server))
            .map_or(Cow::Borrowed(name), Cow::Owned),
    }
}

/// The title of the surface of a process that `item` started: the
/// structural preview of its command, else its first line and how many
/// follow.
pub fn surface_title(item: &ToolCallItem) -> std::sync::Arc<str> {
    let command = argument(&item.call, "command");
    if let Some(text) = shell::single_command(command)
        && text.len() <= WIDTH
    {
        return text.into();
    }
    shell::title(command).into()
}

/// The hint of a call's line as a shared string.
pub fn shared_hint(item: &ToolCallItem, cwd: &str) -> std::sync::Arc<str> {
    let call = &item.call;
    // a short plain command is its own hint: one allocation, no parsing.
    if matches!(call.name.as_str(), "shell" | "experiment")
        && matches!(argument(call, "action"), "" | "run")
    {
        let command = argument(call, "command");
        if !command.starts_with("ssh")
            && let Some(text) = shell::single_command(command)
            && text.len() <= WIDTH
        {
            return text.into();
        }
    }
    hint(item, cwd).into()
}

/// The hint of a call's line, relative to the session's directory `cwd`.
pub fn hint(item: &ToolCallItem, cwd: &str) -> String {
    let call = &item.call;
    if let Some(action) = super::github_tool(&call.name) {
        return action.hint(call);
    }
    match call.name.as_str() {
        "mcp_search" => atom(argument(call, "query")),
        "mcp_select_tool" => on_server(argument(call, "tool"), argument(call, "server"))
            .unwrap_or_else(|| "a tool".into()),
        name if name.starts_with("mcp__") => tool_label(name),
        "session_read" | "session_inspect" => format!(
            "session {}",
            argument(call, "session")
                .chars()
                .take(12)
                .collect::<String>()
        ),
        "session_attention" => String::new(),
        "session_context" => atom(argument(call, "section")),
        "report_bug" => atom(argument(call, "summary")),
        "shell" | "experiment" => shell_hint(call),
        "edit_file" | "write_file" => {
            let label = call_hint(call, cwd);
            match path_hint_line(item) {
                Some(line) => format!("{label}:{line}"),
                None => label,
            }
        }
        _ => call_hint(call, cwd),
    }
}

/// The line included in a file hint, from the call or its diff. A
/// numeric suffix in the filename itself says nothing about the line.
pub(super) fn path_hint_line(item: &ToolCallItem) -> Option<u64> {
    match item.call.name.as_str() {
        "read_file" => read_start_line(&item.call),
        "edit_file" | "write_file" => item
            .result
            .as_ref()
            .filter(|r| !r.failed && !r.interrupted)
            .and_then(facts)
            .and_then(|f| f.diff.as_ref())
            .and_then(first_change),
        _ => None,
    }
}

fn read_start_line(call: &ToolCall) -> Option<u64> {
    // the workspace runs a quoted number too, and the journal keeps it.
    let line = call.arguments.get("start_line")?;
    line.as_u64().or_else(|| line.as_str()?.parse().ok())
}

/// The line of the first change of a diff, not the context before it.
fn first_change(diff: &DiffFacts) -> Option<u64> {
    diff.hunks.iter().find_map(|hunk| {
        let (mut old, mut new) = (hunk.old_start, hunk.new_start);
        for line in &hunk.lines {
            match line.as_bytes().first() {
                Some(b'-') => return (old > 0).then_some(old),
                Some(b'+') => return (new > 0).then_some(new),
                _ => {
                    old += 1;
                    new += 1;
                }
            }
        }
        None
    })
}

/// A shell call's hint: a remote command without its transport, a
/// structural preview of a local script, or the line of an action.
fn shell_hint(call: &ToolCall) -> String {
    if let Some(command) = remote(call) {
        return text_preview(command, false);
    }
    if matches!(argument(call, "action"), "" | "run") {
        let command = match argument(call, "command") {
            "" => argument(call, "hypothesis"),
            command => command,
        };
        return match shell::preview(command) {
            Some(preview) => text_preview(&preview, false),
            None => text_preview(command, true),
        };
    }
    atom(&call_hint(call, ""))
}

/// A hint on one line: the first line of many, then ` ...`.
fn text_preview(text: &str, one_line: bool) -> String {
    // short printable ASCII needs no per-character work.
    if text.len() <= WIDTH && text.bytes().all(|b| (0x20..0x7f).contains(&b)) {
        return text.trim().to_owned();
    }
    let (text, suffix) = if one_line {
        match text.trim().split_once('\n') {
            Some((first, _)) => (first.trim_end(), " ..."),
            None => (text.trim(), ""),
        }
    } else {
        (text, "")
    };
    let mut shown: String = text
        .chars()
        .chain(suffix.chars())
        .take(WIDTH)
        .map(|c| if invisible(c) { ' ' } else { c })
        .collect();
    shown.truncate(shown.trim_end().len());
    let start = shown.len() - shown.trim_start().len();
    shown.drain(..start);
    shown
}

/// The command an `ssh HOST 'COMMAND'` call runs there, when the call is
/// exactly that: ambiguous syntax never names a host.
fn remote(call: &ToolCall) -> Option<&str> {
    if call.name != "shell" || !matches!(argument(call, "action"), "" | "run") {
        return None;
    }
    let command = argument(call, "command");
    if command.chars().any(invisible) {
        return None;
    }
    let mut rest = command.trim();
    if word(&mut rest)? != "ssh" {
        return None;
    }
    let host = ssh_host(&mut rest)?;
    let host = host.rsplit_once('@').map_or(host, |(_, host)| host);
    if !is_atom(host) || host.starts_with('-') {
        return None;
    }
    remote_command(rest.trim())
}

fn word<'a>(rest: &mut &'a str) -> Option<&'a str> {
    *rest = rest.trim_start_matches([' ', '\t']);
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let token = &rest[..end];
    *rest = &rest[end..];
    (!token.is_empty()).then_some(token)
}

fn is_atom(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-@/:=,+".contains(&b))
}

fn ssh_host<'a>(rest: &mut &'a str) -> Option<&'a str> {
    loop {
        let token = word(rest)?;
        match token {
            "-4" | "-6" | "-T" | "-t" | "-q" | "-v" | "-vv" | "-vvv" => {}
            "-o" | "-p" | "-i" | "-l" | "-J" | "-F" => {
                if !is_atom(word(rest)?) {
                    return None;
                }
            }
            "--" => return word(rest).filter(|host| is_atom(host)),
            host if is_atom(host) && !host.starts_with('-') => return Some(host),
            _ => return None,
        }
    }
}

fn remote_command(text: &str) -> Option<&str> {
    let first = text.chars().next()?;
    let command = if matches!(first, '\'' | '"') {
        let inner = text.strip_prefix(first)?.strip_suffix(first)?;
        if inner.contains(first) || (first == '"' && inner.contains(['$', '`', '\\'])) {
            return None;
        }
        inner
    } else {
        if !text.split(' ').all(is_atom) {
            return None;
        }
        text
    };
    (!command.is_empty() && !command.chars().any(invisible)).then_some(command)
}

/// A path as the session sees it: under its directory it reads `./rel`.
pub fn workspace_path(path: &str, cwd: &str) -> String {
    if !cwd.starts_with('/') || path.is_empty() {
        return path.to_string();
    }
    if !path.starts_with('/') {
        let kept =
            matches!(path, "." | "..") || ["./", "../", "~/"].iter().any(|p| path.starts_with(p));
        return if kept {
            path.to_string()
        } else {
            format!("./{path}")
        };
    }
    match path.strip_prefix(cwd.trim_end_matches('/')) {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => match rest.trim_matches('/') {
            "" => ".".to_string(),
            rest => format!("./{rest}"),
        },
        _ => path.to_string(),
    }
}

/// The line the old details panel showed for a call of the tool `tool`
/// whose row's hint is `hint` (relative to the session's directory):
/// a path outside the session's directory is made relative to the first
/// of `own`, the directory the call named, and `scope`, the one a shell
/// call before it named, that holds it. Nothing else changes: the panel
/// is the row's line with one directory taken off the front of a path.
pub fn scoped_hint<'a>(
    tool: &str,
    hint: &'a str,
    own: Option<&str>,
    scope: Option<&str>,
) -> std::borrow::Cow<'a, str> {
    let (head, path) = match tool {
        "read_file" | "edit_file" | "write_file" => ("", hint),
        "grep_files" | "glob_files" => match hint.rfind(" in /") {
            Some(at) => hint.split_at(at + 4),
            None => return hint.into(),
        },
        _ => return hint.into(),
    };
    if !path.starts_with('/') {
        return hint.into();
    }
    [own, scope]
        .into_iter()
        .flatten()
        .find(|root| root.starts_with('/') && std::path::Path::new(path).starts_with(root))
        .map_or_else(
            || hint.into(),
            |root| format!("{head}{}", workspace_path(path, root)).into(),
        )
}

fn one_line(hint: &str) -> String {
    match hint.trim().split_once('\n') {
        Some((first, _)) => format!("{} ...", first.trim_end()),
        None => hint.trim().to_string(),
    }
}

/// The arguments of a call in one line.
fn call_hint(call: &ToolCall, cwd: &str) -> String {
    match call.name.as_str() {
        "session_send" => recipient_hint(call),
        "subagent" => agent_hint(call),
        _ => one_line(&full_hint(call, cwd)),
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
                |id| format!("session {}", super::entries::short(id)),
            ),
        Some(recipients) if !recipients.is_empty() => format!("{} sessions", recipients.len()),
        _ => "sessions".into(),
    }
}

fn agent_hint(call: &ToolCall) -> String {
    let detail = if argument(call, "action") == "models" {
        String::new()
    } else if !argument(call, "task").is_empty() && argument(call, "action") != "stop" {
        atom(&one_line(argument(call, "task")))
    } else {
        agent_targets(call)
    };
    let machine = atom(argument(call, "machine"));
    if machine.is_empty() {
        detail
    } else if detail.is_empty() {
        machine
    } else {
        format!("{machine} · {detail}")
    }
}

/// Keep the same first three requested labels and overflow count whether
/// or not Desk can offer actions for their exact routes.
pub(super) fn agent_preview(call: &ToolCall) -> (Vec<(&str, String)>, usize) {
    let many = call
        .arguments
        .get("sessions")
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(serde_json::Value::as_str);
    let mut ids = std::iter::once(argument(call, "session"))
        .chain(many)
        .filter_map(|id| {
            let label = atom(super::entries::short(id));
            (!label.is_empty()).then_some((id, label))
        });
    let shown = ids.by_ref().take(3).collect();
    (shown, ids.count())
}

fn agent_targets(call: &ToolCall) -> String {
    let (shown, more) = agent_preview(call);
    match shown.as_slice() {
        [] => "agent".into(),
        [(_, label)] => format!("agent {label}"),
        _ => {
            let shown = shown
                .iter()
                .map(|(_, label)| label.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            if more == 0 {
                format!("agents {shown}")
            } else {
                format!("agents {shown} +{more}")
            }
        }
    }
}

/// The whole of what a call does as its arguments give it: the full
/// command, the path, the query; no hint is cut.
pub fn full_hint(call: &ToolCall, cwd: &str) -> String {
    if super::github_tool(&call.name).is_some() {
        return call.name.clone();
    }
    let path = || workspace_path(argument(call, "path"), cwd);
    match call.name.as_str() {
        name if name.starts_with("mcp__") || matches!(name, "mcp_search" | "mcp_select_tool") => {
            "MCP call".into()
        }
        "ask" => ask_hint(call),
        "shell" => match argument(call, "action") {
            "run" | "" => argument(call, "command").to_string(),
            action => format!("{action} {}", argument(call, "id"))
                .trim()
                .to_string(),
        },
        "read_file" => match read_start_line(call) {
            Some(line) => format!("{}:{line}", path()),
            None => path(),
        },
        "write_file" | "edit_file" => path(),
        "codemode" => argument(call, "source").trim().to_string(),
        "skill" => skill_hint(call),
        "experiment" => argument(call, "hypothesis").to_string(),
        "session_self" | "get_goal" | "present_plan" => String::new(),
        // why the goal stands as it does, not the call's JSON
        "update_goal" => argument(call, "reason").to_string(),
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
        // an approval states the same instruction, so it is not said twice
        "session_schedule" => argument(call, "instruction").trim().to_string(),
        "browser" => browser_hint(call),
        "computer" => computer_hint(call),
        "glob_files" => in_path(argument(call, "pattern"), &path()),
        "grep_files" => in_path(argument(call, "query"), &path()),
        _ => match &call.arguments {
            serde_json::Value::Object(map) if map.is_empty() => String::new(),
            other => other.to_string(),
        },
    }
}

fn in_path(what: &str, path: &str) -> String {
    if path.is_empty() {
        what.to_string()
    } else {
        format!("{what} in {path}")
    }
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

/// Desktop hints name the gesture, never a window handle or typed text.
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
        "press" => atom(arg("key")),
        "scroll" => atom(arg("direction")),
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

fn skill_hint(call: &ToolCall) -> String {
    let location = argument(call, "location");
    let name = location
        .strip_suffix("/SKILL.md")
        .and_then(|dir| dir.rsplit('/').next())
        .filter(|name| !name.is_empty())
        .unwrap_or(location);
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
