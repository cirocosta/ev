//! How each ev tool call reads in the transcript: a one-line hint of its
//! arguments, a status, and the body shown when the card is expanded.

use ev_protocol::{ToolCall, ToolResult};
use serde::Deserialize;

/// How a call ended, from the result and, for shell, its exit code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    Running,
    Done,
    /// A shell that the model left running in the background, by its id.
    Background(String),
    Failed(String),
}

impl Status {
    pub fn label(&self) -> String {
        match self {
            Status::Running => "running".into(),
            Status::Done => "done".into(),
            Status::Background(id) => format!("in background as {id}"),
            Status::Failed(why) => why.clone(),
        }
    }
}

/// What an expanded card shows.
#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    /// Plain output, such as a file's lines or a search result.
    Text(String),
    /// A shell command and what it printed.
    Command { command: String, output: String },
    /// An edit: the replaced text, then its replacement.
    Diff {
        old: String,
        new: String,
        result: String,
    },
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

/// The arguments of a call in one line: a command of many lines shows
/// its first.
pub fn hint(call: &ToolCall) -> String {
    let hint = full_hint(call);
    match hint.trim().split_once('\n') {
        Some((first, _)) => format!("{} ...", first.trim_end()),
        None => hint.trim().to_string(),
    }
}

fn full_hint(call: &ToolCall) -> String {
    let path = argument(call, "path");
    match call.name.as_str() {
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
            Some(line) => format!("{path}:{line}"),
            None => path.to_string(),
        },
        "write_file" | "edit_file" => path.to_string(),
        "glob_files" => in_path(argument(call, "pattern"), path),
        "grep_files" => in_path(argument(call, "query"), path),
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

fn in_path(what: &str, path: &str) -> String {
    if path.is_empty() {
        what.to_string()
    } else {
        format!("{what} in {path}")
    }
}

pub fn status(call: &ToolCall, result: Option<&ToolResult>) -> Status {
    let Some(result) = result else {
        return Status::Running;
    };
    if result.interrupted {
        return Status::Failed("interrupted".into());
    }
    if result.failed {
        return Status::Failed("failed".into());
    }
    if call.name != "shell" {
        return Status::Done;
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
    let text = result.map(|r| r.text.clone()).unwrap_or_default();
    match call.name.as_str() {
        "shell" => {
            let output = result.and_then(observation).map_or(text, |o| o.output);
            Body::Command {
                command: full_hint(call),
                output,
            }
        }
        "edit_file" => Body::Diff {
            old: argument(call, "old_string").to_string(),
            new: argument(call, "new_string").to_string(),
            result: text,
        },
        "write_file" => Body::Text(format!("{}\n\n{text}", argument(call, "content"))),
        _ => Body::Text(text),
    }
}

/// What a call did, as a past-tense verb.
pub fn verb(name: &str) -> &str {
    match name {
        "shell" => "Ran",
        "read_file" => "Read",
        "write_file" => "Wrote",
        "edit_file" => "Edited",
        "glob_files" => "Listed",
        "grep_files" => "Searched",
        "subagent" => "Delegated",
        "machines" => "Listed machines",
        other => other,
    }
}

/// A run of calls in a few words, such as `ran 3 commands, read 2
/// files`, in the order each kind first ran.
pub fn tally<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for name in names {
        let kind = match name {
            "write_file" => "edit_file",
            "glob_files" => "grep_files",
            other => other,
        };
        match counts.iter_mut().find(|(k, _)| *k == kind) {
            Some((_, n)) => *n += 1,
            None => counts.push((kind, 1)),
        }
    }
    let parts: Vec<String> = counts
        .into_iter()
        .map(|(kind, n)| {
            let (verb, one, many) = match kind {
                "shell" => ("ran", "command", "commands"),
                "read_file" => ("read", "file", "files"),
                "edit_file" => ("changed", "file", "files"),
                "grep_files" => ("searched", "time", "times"),
                "subagent" => ("started", "subagent", "subagents"),
                other => return format!("{other} {n}x"),
            };
            format!("{verb} {n} {}", if n == 1 { one } else { many })
        })
        .collect();
    parts.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(name: &str, arguments: serde_json::Value) -> ToolCall {
        ToolCall {
            id: "c".into(),
            name: name.into(),
            arguments,
        }
    }

    fn result(text: &str, failed: bool) -> ToolResult {
        ToolResult {
            time: chrono::DateTime::parse_from_rfc3339("2026-10-18T10:00:00Z").unwrap(),
            text: text.into(),
            failed,
            interrupted: false,
            facts: None,
        }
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
            "continue 5d78c948"
        );
        assert_eq!(hint(&call("machines", json!({}))), "");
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
        assert!(
            matches!(body(&edit, Some(&result("edited a", false))), Body::Diff { old, new, .. } if old == "x" && new == "y")
        );
    }

    #[test]
    fn hints_keep_one_line_and_runs_read_as_words() {
        let script = call("shell", json!({"command":"python3 - <<'PY'\nprint(1)\nPY"}));
        assert_eq!(hint(&script), "python3 - <<'PY' ...");
        assert!(
            matches!(body(&script, None), Body::Command { command, .. } if command.ends_with("PY"))
        );
        assert_eq!(
            tally(["shell", "read_file", "shell", "write_file", "edit_file"]),
            "ran 2 commands, read 1 file, changed 2 files"
        );
    }
}
