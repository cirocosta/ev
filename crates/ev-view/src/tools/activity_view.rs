//! Display-only summaries. Original commands and results remain the quote source.

use super::{argument, display_atom, hint, invisible, plural, succeeded};
use ev_gui::SharedString;
use ev_protocol::{ToolCall, ToolCallItem, ToolResult};

/// The host of a recognized ssh command. Ambiguous shell syntax never names one.
pub fn shell_host(call: &ToolCall) -> Option<&str> {
    remote(call).map(|(host, _)| host)
}

/// A short command preview, without recognized SSH transport arguments.
/// This must not be used for quotes; use the command body for the full command.
pub fn shell_hint(call: &ToolCall) -> String {
    if let Some((_, command)) = remote(call) {
        // the payload runs on the remote host: this row never parses it.
        return text_preview(command, false);
    }
    if matches!(call.name.as_str(), "shell" | "experiment")
        && matches!(argument(call, "action"), "" | "run")
    {
        return shell_preview(argument(call, "command"), true);
    }
    display_atom(&hint(call))
}

// summarize parsed local scripts; use a text preview when analysis is unavailable.
fn shell_preview(text: &str, one_line: bool) -> String {
    if let Some(preview) = crate::shell::preview(text) {
        return preview.to_string();
    }
    text_preview(text, one_line)
}

fn text_preview(text: &str, one_line: bool) -> String {
    let (text, suffix) = if one_line {
        match text.trim().split_once('\n') {
            Some((first, _)) => (first.trim_end(), " ..."),
            None => (text.trim(), ""),
        }
    } else {
        (text, "")
    };
    let mut shown = String::with_capacity(text.len().saturating_add(suffix.len()).min(96 * 4));
    shown.extend(
        text.chars()
            .chain(suffix.chars())
            .take(96)
            .map(|c| if invisible(c) { ' ' } else { c }),
    );
    let end = shown.trim_end().len();
    shown.truncate(end);
    let start = shown.len() - shown.trim_start().len();
    shown.drain(..start);
    shown
}

fn remote(call: &ToolCall) -> Option<(&str, &str)> {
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
    if !atom(host) || host.starts_with('-') {
        return None;
    }
    let command = remote_command(rest.trim())?;
    Some((host, command))
}

fn word<'a>(rest: &mut &'a str) -> Option<&'a str> {
    *rest = rest.trim_start_matches([' ', '\t']);
    let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
    let token = &rest[..end];
    *rest = &rest[end..];
    (!token.is_empty()).then_some(token)
}

fn atom(text: &str) -> bool {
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
                if !atom(word(rest)?) {
                    return None;
                }
            }
            "--" => return word(rest).filter(|host| atom(host)),
            host if atom(host) && !host.starts_with('-') => return Some(host),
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
        if !text.split(' ').all(atom) {
            return None;
        }
        text
    };
    (!command.is_empty() && !command.chars().any(invisible)).then_some(command)
}

/// Compact machine facts; the original result remains available in the body.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Machine {
    pub name: SharedString,
    pub summary: SharedString,
    pub platform: SharedString,
}

/// Known successful `machines` output, or `None` to keep the raw result visible.
/// One malformed block rejects the entire output rather than hiding any text.
pub fn machines(call: &ToolCall, result: Option<&ToolResult>) -> Option<Vec<Machine>> {
    if call.name != "machines" {
        return None;
    }
    let text = &succeeded(result)?.text;
    if text.is_empty() || text.len() > 20_000 {
        return None;
    }
    let mut lines = text.split_inclusive('\n');
    let mut rows = Vec::new();
    while let Some(name_line) = lines.next() {
        if rows.len() == 16 {
            return None;
        }
        let facts_line = lines.next()?;
        let name = name_line.strip_suffix('\n').unwrap_or(name_line);
        let facts = facts_line
            .strip_suffix('\n')
            .unwrap_or(facts_line)
            .strip_prefix("  ")?;
        if !machine_name(name) || facts.chars().any(invisible) {
            return None;
        }
        let (platform, summary) = machine_summary(facts)?;
        rows.push(Machine {
            name: name.to_string().into(),
            summary: summary.into(),
            platform: platform.into(),
        });
    }
    (!rows.is_empty()).then_some(rows)
}

fn machine_name(name: &str) -> bool {
    let name = name.strip_suffix(" (this machine)").unwrap_or(name);
    name == "this machine" || (name.len() <= 253 && atom(name))
}

fn machine_summary(facts: &str) -> Option<(String, String)> {
    if matches!(
        facts,
        "offline" | "no host facts" | "no ev server of this version"
    ) {
        return Some((String::new(), facts.into()));
    }
    if let Some(os) = facts.strip_suffix(", no ev server of this version") {
        return atom(os).then(|| (String::new(), facts.into()));
    }
    let (facts, dir) = facts.split_once(", dir ")?;
    if dir.is_empty() {
        return None;
    }
    let fields: Vec<_> = facts.split(", ").collect();
    let [platform, cpus, load, memory, sessions] = fields.as_slice() else {
        return None;
    };
    let (os, arch) = platform.split_once('/')?;
    if !atom(os)
        || !atom(arch)
        || !count(cpus, "CPU", "CPUs")
        || !decimal(load.strip_prefix("load ")?)
        || !memory_fact(memory)
        || !count(sessions, "running session", "running sessions")
    {
        return None;
    }
    let os = match os {
        "darwin" => "macOS",
        "linux" => "Linux",
        "windows" => "Windows",
        other => other,
    };
    Some((
        format!("{os}/{arch}"),
        format!("{cpus} · {memory} · {sessions}"),
    ))
}

fn count(text: &str, one: &str, many: &str) -> bool {
    let Some((n, noun)) = text.split_once(' ') else {
        return false;
    };
    let Ok(n) = n.parse::<u64>() else {
        return false;
    };
    noun == if n == 1 { one } else { many }
}

fn decimal(text: &str) -> bool {
    let Some((whole, fraction)) = text.split_once('.') else {
        return false;
    };
    !whole.is_empty()
        && whole.bytes().all(|b| b.is_ascii_digit())
        && fraction.len() == 1
        && fraction.bytes().all(|b| b.is_ascii_digit())
}

fn memory_fact(text: &str) -> bool {
    text.strip_suffix(" GiB free")
        .or_else(|| text.strip_suffix(" GiB memory"))
        .is_some_and(decimal)
}

/// Activity counts exclude calls closed before execution and name them separately.
pub fn group_tally(calls: &[&ToolCallItem]) -> String {
    let tally = activity_tally(
        calls
            .iter()
            .filter(|call| !call.result.as_ref().is_some_and(|result| result.skipped))
            .map(|call| call.call.name.as_str()),
    );
    let skipped_calls = calls
        .iter()
        .filter(|call| call.result.as_ref().is_some_and(|result| result.skipped))
        .count();
    match (tally.is_empty(), skipped_calls) {
        (_, 0) => tally,
        (true, n) => format!("{} skipped", plural(n, "call", "calls")),
        (false, n) => format!("{tally} · {} skipped", plural(n, "call", "calls")),
    }
}

/// The noun an activity count gives a tool's calls, singular and plural.
pub fn activity_noun(name: &str) -> (&'static str, &'static str) {
    match name {
        "shell" => ("command", "commands"),
        "read_file" => ("file read", "files read"),
        "write_file" | "edit_file" => ("edit", "edits"),
        "machines" => ("machine lookup", "machine lookups"),
        "glob_files" | "grep_files" => ("search", "searches"),
        "subagent" => ("subagent", "subagents"),
        "codemode" => ("program", "programs"),
        "skill" => ("skill", "skills"),
        "memory" => ("memory action", "memory actions"),
        "browser" => ("browser action", "browser actions"),
        "mcp_search" => ("tool search", "tool searches"),
        "mcp_select_tool" => ("tool selection", "tool selections"),
        name if name.starts_with("mcp__") => ("MCP call", "MCP calls"),
        _ => ("tool call", "tool calls"),
    }
}

/// Noun-based activity counts, ordered by first appearance.
pub fn activity_tally<'a>(names: impl IntoIterator<Item = &'a str>) -> String {
    let mut groups: Vec<((&str, &str), usize)> = Vec::new();
    for name in names {
        let nouns = activity_noun(name);
        if let Some((_, n)) = groups.iter_mut().find(|(key, _)| *key == nouns) {
            *n += 1;
        } else {
            groups.push((nouns, 1));
        }
    }
    groups
        .into_iter()
        .map(|((one, many), n)| plural(n, one, many))
        .collect::<Vec<_>>()
        .join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tools::{Body, body, exact_hint};
    use serde_json::json;

    fn shell(command: &str) -> ToolCall {
        ToolCall {
            id: "c".into(),
            name: "shell".into(),
            arguments: json!({"command": command}),
        }
    }

    #[test]
    fn shell_summaries_keep_exact_commands() {
        for command in [
            "ssh xps 'uname -a'",
            "ssh -o BatchMode=yes -p 22 user@xps \"uname -a\"",
            "ssh -- xps uname -a",
        ] {
            let call = shell(command);
            assert_eq!(shell_host(&call), Some("xps"));
            assert_eq!(shell_hint(&call), "uname -a");
            assert_eq!(exact_hint(&call), command);
            assert!(
                matches!(body(&call, None), Body::Command { command: original, .. } if original == command)
            );
        }
        // an experiment's row shows its command, not the hypothesis `hint` returns.
        let experiment = ToolCall {
            name: "experiment".into(),
            arguments: json!({"command": "printf exact", "hypothesis": "all bytes remain"}),
            ..shell("")
        };
        assert_eq!(shell_hint(&experiment), "printf exact");
    }

    #[test]
    fn ambiguous_ssh_never_claims_a_host_or_hides_transport() {
        for command in [
            "ssh xps 'pwd'; echo local",
            "ssh xps \"$(hostname)\"",
            "ssh xps \"$HOME\"",
            "ssh xps 'broken",
            "ssh xps pwd | cat",
            "ssh -W target xps",
            "ssh 'xps' pwd",
            "ssh xps\necho local",
            "env ssh xps pwd",
            "ssh -o 'ProxyCommand=echo hi' xps pwd",
            "ssh xps 'a' 'b'",
            "ssh xps `pwd`",
            "ssh xps",
            "ssh -o xps",
        ] {
            let call = shell(command);
            assert_eq!(shell_host(&call), None, "{command}");
            // the local script may still summarize structurally, but never as a host.
            let expected = match command {
                "ssh xps\necho local" => "ssh xps; echo local".to_string(),
                _ => display_atom(&hint(&call)),
            };
            assert_eq!(shell_hint(&call), expected, "{command}");
            assert!(
                matches!(body(&call, None), Body::Command { command: original, .. } if original == command)
            );
        }
        let call = shell(&format!("echo \u{202e}\u{001b}{}", "x".repeat(1000)));
        assert!(shell_hint(&call).chars().count() <= 96);
        assert!(!shell_hint(&call).chars().any(invisible));
    }

    #[test]
    fn recognized_ssh_payloads_keep_their_text_preview() {
        // the payload runs on the remote host: this row never parses it.
        for (command, payload) in [
            ("ssh xps 'set -e; cargo test'", "set -e; cargo test"),
            (
                "ssh xps 'if true; then echo yes; fi'",
                "if true; then echo yes; fi",
            ),
            (
                "ssh -o BatchMode=yes xps 'for f in a b; do echo $f; done'",
                "for f in a b; do echo $f; done",
            ),
        ] {
            let call = shell(command);
            assert_eq!(shell_host(&call), Some("xps"), "{command}");
            assert_eq!(shell_hint(&call), payload, "{command}");
        }
    }

    #[test]
    fn shell_previews_summarize_operations_not_setup_lines() {
        assert_eq!(
            shell_hint(&shell(
                "set -e\ncargo fmt --check\ncargo test -p ev-session"
            )),
            "cargo fmt --check; cargo test -p ev-session"
        );
        assert_eq!(shell_hint(&shell("set -euo pipefail")), "set -euo pipefail");
        let command = "python3 - <<'PY'\nprint('synthetic heredoc')\nPY";
        let call = shell(command);
        assert_eq!(shell_hint(&call), "python3 · embedded script");
        assert_eq!(argument(&call, "command"), command);
        let command = "LONG_ENVIRONMENT=literal cargo test --all";
        let call = shell(command);
        assert_eq!(shell_hint(&call), "env(1) · cargo test --all");
        assert_eq!(argument(&call, "command"), command);
        assert!(
            matches!(body(&call, None), Body::Command { command: original, .. } if original == command)
        );
        let command = "LONG_ENVIRONMENT=literal OTHER=value\ncargo test";
        assert_eq!(
            shell_hint(&shell(command)),
            "LONG_ENVIRONMENT=literal OTHER=value ..."
        );
        let remote = shell("ssh xps 'LONG_ENVIRONMENT=literal cargo test'");
        assert_eq!(shell_host(&remote), Some("xps"));
        assert_eq!(shell_hint(&remote), "LONG_ENVIRONMENT=literal cargo test");
        let remote = shell("ssh xps \"python3 - <<'PY'\"");
        assert_eq!(shell_host(&remote), Some("xps"));
        assert_eq!(shell_hint(&remote), "python3 - <<'PY'");
    }

    #[test]
    fn shell_previews_preserve_first_line_suffix_and_sanitization() {
        // inputs that cannot be summarized faithfully keep the legacy first-line
        // preview and its truncation marker.
        for command in ["", "   ", "  pwd  ", "echo \u{202e}value\u{001b}"] {
            let call = shell(command);
            assert_eq!(shell_hint(&call), display_atom(&hint(&call)), "{command:?}");
        }
        // a faithful but long script summarizes and marks where it is cut.
        let long = "é".repeat(120);
        let cut = format!("{} …", "é".repeat(94));
        assert_eq!(shell_hint(&shell(&long)), cut);
        assert_eq!(shell_preview(&long, false), cut);
        // parsed scripts separate their statements instead of marking a line cut.
        assert_eq!(shell_hint(&shell("  pwd  \nnext")), "pwd; next");
        assert_eq!(shell_hint(&shell("\n pwd \n")), "pwd");
        assert_eq!(shell_hint(&shell("echo\tvalue\nnext")), "echo value; next");
        // a multiline script that cannot be summarized still marks its cut.
        assert_eq!(
            shell_hint(&shell("echo \"unterminated\nnext")),
            "echo \"unterminated ..."
        );
        for command in [" pwd ", "echo\tvalue"] {
            assert_eq!(shell_preview(command, false), display_atom(command));
        }
    }

    #[test]
    fn machine_blocks_separate_platform_from_compact_summary() {
        for (text, platform, summary) in [
            (
                "linux/amd64, 16 CPUs, load 2.1, 12.3 GiB free, 2 running sessions, dir /work/a, b",
                "Linux/amd64",
                "16 CPUs · 12.3 GiB free · 2 running sessions",
            ),
            (
                "darwin/arm64, 1 CPU, load 0.0, 8.0 GiB memory, 1 running session, dir /tmp",
                "macOS/arm64",
                "1 CPU · 8.0 GiB memory · 1 running session",
            ),
            (
                "windows/amd64, 1 CPU, load 0.0, 1.0 GiB free, 0 running sessions, dir /tmp",
                "Windows/amd64",
                "1 CPU · 1.0 GiB free · 0 running sessions",
            ),
            (
                "Plan9/arm64, 1 CPU, load 0.0, 1.0 GiB free, 0 running sessions, dir /tmp",
                "Plan9/arm64",
                "1 CPU · 1.0 GiB free · 0 running sessions",
            ),
            ("offline", "", "offline"),
            ("no host facts", "", "no host facts"),
            (
                "no ev server of this version",
                "",
                "no ev server of this version",
            ),
            (
                "linux, no ev server of this version",
                "",
                "linux, no ev server of this version",
            ),
        ] {
            assert_eq!(
                machine_summary(text),
                Some((platform.to_string(), summary.to_string()))
            );
        }
    }

    #[test]
    fn machine_rows_read_the_whole_output_or_fall_back() {
        let call = ToolCall {
            name: "machines".into(),
            ..shell("")
        };
        let mut result = ToolResult {
            seq: 0,
            time: chrono::DateTime::parse_from_rfc3339("2026-10-18T10:00:00Z").unwrap(),
            text: "xps (this machine)\n  linux/amd64, 16 CPUs, load 0.0, 3.0 GiB free, 0 running sessions, dir /work\ntokyo\n  offline\n".into(),
            failed: false, interrupted: false, skipped: false, facts: None, run: None, attachments: None,
        };
        let rows = machines(&call, Some(&result)).unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].name, "xps (this machine)");
        assert_eq!(rows[0].platform, "Linux/amd64");
        assert_eq!(rows[1].platform, "");
        assert_eq!(rows[1].summary, "offline");
        assert_eq!(body(&call, Some(&result)), Body::Text(result.text.clone()));
        assert!(!rows[0].summary.contains("load"));
        assert!(!rows[0].summary.contains("/work"));
        for text in [
            "",
            "xps\n",
            "xps\n  unknown\n",
            "xps\n  offline\ntrailing",
            "xps\n  offline\n\n",
            "xps\u{202e}\n  offline\n",
            "xps\n  offline\u{001b}\n",
            "xps\n  linux/amd64, 2 CPUs, load NaN, 3.0 GiB free, 0 running sessions, dir /tmp\n",
            "xps\n  linux/amd64, 2 CPU, load 0.0, 3.0 GiB free, 0 running sessions, dir /tmp\n",
        ] {
            result.text = text.into();
            assert!(machines(&call, Some(&result)).is_none(), "{text:?}");
        }
        result.text = "xps\n  offline\n".into();
        result.failed = true;
        assert!(machines(&call, Some(&result)).is_none());
        result.failed = false;
        assert!(machines(&shell(""), Some(&result)).is_none());
    }

    #[test]
    fn only_a_run_names_its_host() {
        for (action, host) in [
            ("poll", None),
            ("stop", None),
            ("list", None),
            ("future", None),
            ("run", Some("xps")),
            ("", Some("xps")),
        ] {
            let mut call = shell("ssh xps pwd");
            call.arguments["action"] = json!(action);
            assert_eq!(shell_host(&call), host);
        }
    }

    #[test]
    fn compact_machine_output_is_bounded() {
        let call = ToolCall {
            name: "machines".into(),
            ..shell("")
        };
        let mut result = ToolResult {
            seq: 0,
            time: chrono::DateTime::parse_from_rfc3339("2026-10-18T10:00:00Z").unwrap(),
            text: "xps\n  offline\n".repeat(16),
            failed: false,
            interrupted: false,
            skipped: false,
            facts: None,
            run: None,
            attachments: None,
        };
        assert_eq!(machines(&call, Some(&result)).unwrap().len(), 16);
        result.text.push_str("xps\n  offline\n");
        assert!(machines(&call, Some(&result)).is_none());
        let prefix = "xps\n  linux/amd64, 1 CPU, load 0.0, 1.0 GiB free, 0 running sessions, dir ";
        result.text = format!("{prefix}{}", "x".repeat(20_000 - prefix.len()));
        assert!(machines(&call, Some(&result)).is_some());
        result.text.push('x');
        assert!(machines(&call, Some(&result)).is_none());
    }

    #[test]
    fn activity_run_counts_skipped_calls_separately() {
        let mut call = ToolCallItem {
            time: chrono::DateTime::parse_from_rfc3339("2026-10-18T10:00:00Z").unwrap(),
            call: shell("pwd"),
            result: None,
            child: None,
        };
        let running = call.clone();
        call.result = Some(ToolResult {
            seq: 0,
            time: call.time,
            text: String::new(),
            failed: false,
            interrupted: false,
            skipped: true,
            facts: None,
            run: None,
            attachments: None,
        });
        assert_eq!(group_tally(&[]), "");
        assert_eq!(group_tally(&[&running]), "1 command");
        assert_eq!(
            group_tally(&[&running, &call]),
            "1 command · 1 call skipped"
        );
        assert_eq!(group_tally(&[&call, &call]), "2 calls skipped");
    }

    #[test]
    fn activity_counts_use_nouns_in_first_appearance_order() {
        let cases: [(&[&str], &str); 8] = [
            (&[], ""),
            (&["edit_file"], "1 edit"),
            (
                &["shell", "edit_file", "read_file", "edit_file", "write_file"],
                "1 command · 3 edits · 1 file read",
            ),
            (
                &["shell", "read_file", "read_file", "machines"],
                "1 command · 2 files read · 1 machine lookup",
            ),
            (
                &[
                    "write_file",
                    "edit_file",
                    "machines",
                    "machines",
                    "custom\u{202e}",
                ],
                "2 edits · 2 machine lookups · 1 tool call",
            ),
            (&["skill", "read_file", "skill"], "2 skills · 1 file read"),
            (
                &["codemode", "codemode", "browser"],
                "2 programs · 1 browser action",
            ),
            (
                &[
                    "mcp_search",
                    "mcp_select_tool",
                    "mcp__work__run",
                    "read_file",
                    "mcp__chat__search",
                ],
                "1 tool search · 1 tool selection · 2 MCP calls · 1 file read",
            ),
        ];
        for (names, expected) in cases {
            assert_eq!(activity_tally(names.iter().copied()), expected);
        }
    }
}
