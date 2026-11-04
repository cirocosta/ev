//! Action wording follows the call outcome, not just the tool name.

use std::borrow::Cow;

use ev_protocol::{ToolCall, ToolResult};

use super::{argument, facts, succeeded};

// infinitive, active, and completed wording.
type Words = (&'static str, &'static str, &'static str);

fn phrase(result: Option<&ToolResult>, (attempt, active, done): Words) -> Cow<'static, str> {
    match result {
        None => Cow::Borrowed(active),
        Some(result) if result.skipped => Cow::Owned(format!("Skipped {}", active.to_lowercase())),
        Some(result) if result.failed || result.interrupted => {
            Cow::Owned(format!("Attempted to {attempt}"))
        }
        Some(_) => Cow::Borrowed(done),
    }
}

pub fn call_verb(call: &ToolCall, result: Option<&ToolResult>) -> Cow<'static, str> {
    if matches!(call.name.as_str(), "shell" | "experiment") {
        return shell_verb(call, result);
    }
    if call.name == "write_file"
        && succeeded(result)
            .and_then(facts)
            .and_then(|f| f.edit.as_ref())
            .is_some_and(|e| e.created)
    {
        return Cow::Borrowed("Created");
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
        "machines" => ("list machines", "Listing machines", "Listed machines"),
        "report_bug" if argument(call, "action") == "status" => (
            "check bug report",
            "Checking bug report",
            "Checked bug report",
        ),
        "report_bug" => ("report bug", "Reporting bug", "Reported bug"),
        "plan" => ("update plan", "Updating plan", "Updated plan"),
        "ask" => ("ask", "Asking", "Asked"),
        "mcp_search" => ("search tools", "Searching tools", "Searched tools"),
        "mcp_select_tool" => ("select", "Selecting", "Selected"),
        "mcp__atlassian__editJiraIssue" => ("update", "Updating", "Updated"),
        "subagent" => match (argument(call, "action"), argument(call, "task").is_empty()) {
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
        },
        "memory" => match argument(call, "action") {
            "add" => ("remember", "Remembering", "Remembered"),
            "update" => ("update memory", "Updating memory", "Updated memory"),
            "forget" => ("remove memory", "Removing memory", "Removed memory"),
            "search" => ("search memory", "Searching memory", "Searched memory"),
            _ => ("use memory", "Using memory", "Used memory"),
        },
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
                super::display_atom(&super::tool_label(&call.name))
            ));
        }
    };
    phrase(result, words)
}

fn shell_verb(call: &ToolCall, result: Option<&ToolResult>) -> Cow<'static, str> {
    let words = match argument(call, "action") {
        "poll" => ("check command", "Checking command", "Checked command"),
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
            .then(|| {
                result
                    .and_then(|r| serde_json::from_str::<super::ShellOutcome<'_>>(&r.text).ok())
                    .filter(|s| !s.id.is_empty())
            })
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
        "scroll" => ("scroll", "Scrolling", "Scrolled"),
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
        "drag" => ("request drag", "Requesting drag", "Requested drag"),
        "bounds" => (
            "request window resize",
            "Requesting window resize",
            "Requested window resize",
        ),
        _ => ("use computer", "Using computer", "Used computer"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn call(name: &str, args: serde_json::Value) -> ToolCall {
        ToolCall {
            id: "label".into(),
            name: name.into(),
            arguments: args,
        }
    }

    fn result(text: &str) -> ToolResult {
        ToolResult {
            seq: 1,
            time: chrono::Utc::now().fixed_offset(),
            text: text.into(),
            failed: false,
            interrupted: false,
            skipped: false,
            facts: None,
            run: None,
            attachments: None,
        }
    }

    #[test]
    fn actions_distinguish_pending_success_failure_interruption_and_skipping() {
        for (name, args, active, done) in [
            ("read_file", json!({}), "Reading", "Read"),
            ("write_file", json!({}), "Writing", "Wrote"),
            ("edit_file", json!({}), "Editing", "Edited"),
            (
                "glob_files",
                json!({}),
                "Listing files matching",
                "Listed files matching",
            ),
            ("grep_files", json!({}), "Searching", "Searched"),
            ("codemode", json!({}), "Running program", "Ran program"),
            (
                "skill",
                json!({"resource":"guide.md"}),
                "Reading skill resource",
                "Read skill resource",
            ),
            (
                "session_read",
                json!({}),
                "Reading session records",
                "Read session records",
            ),
            (
                "subagent",
                json!({"task":"review"}),
                "Scheduling agent",
                "Scheduled agent",
            ),
            (
                "subagent",
                json!({"action":"stop"}),
                "Requesting stop for agent",
                "Requested stop for agent",
            ),
            ("browser", json!({"action":"open"}), "Opening", "Opened"),
            (
                "computer",
                json!({"action":"physical_click"}),
                "Requesting click",
                "Requested click",
            ),
        ] {
            let call = call(name, args);
            assert_eq!(call_verb(&call, None), active, "{name}");
            assert_eq!(call_verb(&call, Some(&result("ok"))), done, "{name}");
            for outcome in ["failed", "interrupted", "skipped"] {
                let mut result = result("not confirmed");
                result.failed = outcome == "failed";
                result.interrupted = outcome == "interrupted";
                result.skipped = outcome == "skipped";
                let shown = call_verb(&call, Some(&result));
                assert!(
                    shown.starts_with(if outcome == "skipped" {
                        "Skipped "
                    } else {
                        "Attempted to "
                    }),
                    "{name}: {shown}"
                );
            }
        }
    }

    #[test]
    fn shell_labels_require_execution_evidence_and_do_not_claim_background_completion() {
        let call = call("shell", json!({"command":"cargo test"}));
        assert_eq!(call_verb(&call, None), "Starting");
        let mut failed = result("launch failed");
        failed.failed = true;
        assert_eq!(call_verb(&call, Some(&failed)), "Attempted to start");
        for exit in [0, 1] {
            let observed =
                result(&json!({"id":"sh1", "running":false, "exit_code":exit}).to_string());
            assert_eq!(call_verb(&call, Some(&observed)), "Ran");
        }
        let mut background = result(&json!({"id":"sh1", "running":true}).to_string());
        assert_eq!(call_verb(&call, Some(&background)), "Started");
        background.skipped = true;
        assert_eq!(call_verb(&call, Some(&background)), "Skipped starting");
    }
    #[test]
    fn structured_shell_facts_and_non_success_take_precedence_over_text() {
        let call = call("shell", json!({"command":"cargo test"}));
        let mut observed = result("not JSON");
        observed.facts = Some(Box::new(
            serde_json::from_value(json!({"shell":{"id":"sh1", "exit_code":1}})).unwrap(),
        ));
        observed.failed = true;
        assert_eq!(call_verb(&call, Some(&observed)), "Ran");
        observed.interrupted = true;
        assert_eq!(call_verb(&call, Some(&observed)), "Attempted to start");
        observed.skipped = true;
        assert_eq!(call_verb(&call, Some(&observed)), "Skipped starting");
        assert_eq!(
            call_verb(&call, Some(&result("unknown legacy result"))),
            "Requested command"
        );
    }

    #[test]
    fn current_desktop_actions_name_requests_without_private_contents() {
        for (action, completed) in [
            ("set_value", "Requested text entry"),
            ("physical_type", "Requested text entry"),
            ("focus_element", "Requested control focus"),
            ("close_app", "Requested app close"),
            ("scroll_into_view", "Requested scroll"),
        ] {
            let call = call(
                "computer",
                json!({"action":action,"window":"opaque-window", "ref":"opaque-ref", "text":"private contents"}),
            );
            let result = result(r#"{"ok":true,"data":{"delivery":"delivered_unverified"}}"#);
            assert_eq!(call_verb(&call, Some(&result)), completed);
            let hint = super::super::hint(&call);
            assert!(!hint.contains("private") && !hint.contains("opaque"));
            assert!(call_verb(&call, None).starts_with("Requesting "));
            let mut failed = result.clone();
            failed.failed = true;
            assert!(call_verb(&call, Some(&failed)).starts_with("Attempted to request "));
            failed.skipped = true;
            assert!(call_verb(&call, Some(&failed)).starts_with("Skipped requesting "));
        }
    }
    #[test]
    fn desktop_find_does_not_claim_a_match_for_empty_or_incomplete_results() {
        let call = call(
            "computer",
            json!({"action":"find", "name":"Missing control"}),
        );
        for complete in [true, false] {
            let result = result(
                &json!({"action":"find", "data":{"complete":complete,"nodes":[]},"ok":true})
                    .to_string(),
            );
            assert_eq!(call_verb(&call, Some(&result)), "Searched controls");
        }
        assert_eq!(call_verb(&call, None), "Searching controls");
    }
}
