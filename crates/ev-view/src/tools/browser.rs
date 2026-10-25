//! Display-only interpretation of the browser's flat accessibility observation.
use super::{argument, invisible, succeeded};
use ev_protocol::{ToolCall, ToolResult};

const MAX_BYTES: usize = 64 * 1024;
const MAX_NODES: usize = 40;
const MARKER: &str = "[observation truncated; scope the next snapshot/read with selector]";

#[derive(Debug, Clone, PartialEq)]
pub struct BrowserSnapshot {
    pub url: String,
    pub title: String,
    pub nodes: Vec<BrowserNode>,
    pub notice: Option<String>,
    pub hidden: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct BrowserNode {
    pub role: String,
    pub name: Option<String>,
    pub value: Option<String>,
    pub reference: Option<String>,
}

/// Parse only complete, successful built-in browser observations; raw text stays intact.
pub fn browser_snapshot(call: &ToolCall, result: Option<&ToolResult>) -> Option<BrowserSnapshot> {
    let result = succeeded(result)?;
    if call.name != "browser"
        || result.text.len() > MAX_BYTES
        || !observes(argument(call, "action"))
    {
        return None;
    }
    let mut lines = result.text.lines();
    let url = page_url(call, &mut lines)?;
    let mut snapshot = BrowserSnapshot {
        url: field(url),
        title: "Browser snapshot".into(),
        nodes: Vec::new(),
        notice: None,
        hidden: 0,
    };
    accumulate_nodes(&mut snapshot, lines)?;
    Some(snapshot)
}

fn page_url<'a>(call: &ToolCall, lines: &mut std::str::Lines<'a>) -> Option<&'a str> {
    let first = lines.next()?;
    let page = if first.starts_with("Page: ") {
        first
    } else if preamble(call, first) {
        lines.next()?
    } else {
        return None;
    };
    page.strip_prefix("Page: ").filter(|url| !url.is_empty())
}

fn accumulate_nodes(snapshot: &mut BrowserSnapshot, lines: std::str::Lines<'_>) -> Option<()> {
    let mut titled = false;
    for line in lines {
        if snapshot.notice.is_some() {
            return None;
        }
        if line == MARKER {
            snapshot.notice = Some(MARKER.into());
            continue;
        }
        let node = node(line)?;
        if !titled && let Some(name) = page_title(&node) {
            snapshot.title.clone_from(name);
            titled = true;
        }
        retain_node(snapshot, node);
    }
    Some(())
}

fn retain_node(snapshot: &mut BrowserSnapshot, node: BrowserNode) {
    if snapshot.nodes.len() < MAX_NODES {
        snapshot.nodes.push(node);
    } else {
        snapshot.hidden += 1;
    }
}

fn page_title(node: &BrowserNode) -> Option<&String> {
    if node.role == "RootWebArea" {
        node.name.as_ref()
    } else {
        None
    }
}

fn observes(action: &str) -> bool {
    matches!(
        action,
        "open"
            | "snapshot"
            | "click"
            | "fill"
            | "select"
            | "press"
            | "scroll"
            | "wait"
            | "tab_new"
            | "tab_switch"
            | "viewport"
            | "back"
            | "forward"
            | "reload"
    )
}

fn preamble(call: &ToolCall, line: &str) -> bool {
    let arg = |key| argument(call, key);
    let expected = match arg("action") {
        "open" => format!("Opened {}", arg("url")),
        "click" => format!("Clicked {}", arg("selector")),
        "fill" => format!("Filled {}", arg("selector")),
        "select" => format!("Selected option in {}", arg("selector")),
        "press" => format!("Pressed {}", arg("text")),
        "scroll" => format!("Scrolled {}", arg("direction")),
        "wait" => "Wait condition matched".into(),
        "viewport" => format!(
            "Viewport set to {}x{}",
            call.arguments
                .get("width")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(1280),
            call.arguments
                .get("height")
                .and_then(serde_json::Value::as_u64)
                .unwrap_or(720)
        ),
        "back" | "forward" | "reload" => {
            return line
                .strip_prefix("Navigated to ")
                .is_some_and(|s| !s.is_empty());
        }
        "tab_new" => return tab_preamble(line, "Opened "),
        "tab_switch" => return tab_preamble(line, "Switched to "),
        _ => return false,
    };
    line == expected
}

fn tab_preamble(line: &str, prefix: &str) -> bool {
    let Some((id, url)) = line.strip_prefix(prefix).and_then(|s| s.split_once(" at ")) else {
        return false;
    };
    !url.is_empty() && id.strip_prefix("tab").is_some_and(digits)
}

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|c| c.is_ascii_digit())
}

fn node(line: &str) -> Option<BrowserNode> {
    let text = line.strip_prefix("- ")?;
    let end = text.find(' ').unwrap_or(text.len());
    let role = &text[..end];
    if role.is_empty() || !role.bytes().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let mut rest = &text[end..];
    let name = optional_quote(&mut rest, " ").ok()?;
    let value = optional_quote(&mut rest, " value=").ok()?;
    let reference = if rest.is_empty() {
        None
    } else {
        let reference = rest.strip_prefix(" [ref=")?.strip_suffix(']')?;
        if !reference.strip_prefix('e').is_some_and(digits) {
            return None;
        }
        Some(field(reference))
    };
    Some(BrowserNode {
        role: field(role),
        name,
        value,
        reference,
    })
}

fn optional_quote(rest: &mut &str, prefix: &str) -> Result<Option<String>, ()> {
    let Some(quoted) = rest.strip_prefix(prefix).filter(|s| s.starts_with('"')) else {
        return Ok(None);
    };
    let mut escaped = false;
    for (index, ch) in quoted.char_indices().skip(1) {
        if ch == '"' && !escaped {
            let decoded: String = serde_json::from_str(&quoted[..=index]).map_err(|_| ())?;
            *rest = &quoted[index + 1..];
            return Ok(Some(field(&decoded)));
        }
        escaped = ch == '\\' && !escaped;
    }
    Err(())
}

fn field(text: &str) -> String {
    let mut chars = text.chars();
    let mut shown: String = chars
        .by_ref()
        .take(511)
        .map(|c| if invisible(c) { ' ' } else { c })
        .collect();
    if let Some(last) = chars.next() {
        shown.push(if chars.next().is_some() {
            '…'
        } else if invisible(last) {
            ' '
        } else {
            last
        });
    }
    shown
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

    fn parse(text: &str) -> Option<BrowserSnapshot> {
        browser_snapshot(
            &call("browser", json!({"action":"snapshot"})),
            Some(&result(text, false)),
        )
    }

    #[test]
    fn actual_flat_format_and_quoted_fields() {
        let snapshot = parse("Page: https://example.test/\n- RootWebArea \"Title\" [ref=e1]\n- textbox \"name [ref=e99] \\\"quoted\\\"\" value=\"\\u6771\\u4eac\\n\\u202e\" [ref=e2]\n- image\n").unwrap();
        assert_eq!(snapshot.title, "Title");
        assert_eq!(
            snapshot.nodes[1].name.as_deref(),
            Some("name [ref=e99] \"quoted\"")
        );
        assert_eq!(snapshot.nodes[1].value.as_deref(), Some("東京  "));
        assert_eq!(snapshot.nodes[1].reference.as_deref(), Some("e2"));
        assert_eq!(snapshot.nodes[2].name, None);
    }

    #[test]
    fn requires_complete_envelope() {
        for text in [
            "",
            "Page: ",
            "warning\nPage: x\n",
            "Page: x\nwarning",
            "Page: x\n\n",
            "Page: x\n- button \"unfinished",
            "Page: x\n- button \"ok\" extra",
            "Page: x\n- button [ref=e1] garbage",
            "Page: x\n- button \"\\x1b\"",
            "Page: x\n- button \"\\a\"",
            "Page: x\n  - button",
            "Page: x\n- button value=\"broken",
            "Page: x\n- button [ref=wrong]",
        ] {
            assert!(parse(text).is_none(), "{text:?}");
        }
        let empty = parse("Page: about:blank\n").unwrap();
        assert_eq!(empty.title, "Browser snapshot");
        assert_eq!(empty.nodes, []);
    }

    #[test]
    fn scopes_success_and_actions() {
        let text = "Page: x\n- button\n";
        for action in [
            "read",
            "console",
            "errors",
            "tabs",
            "screenshot",
            "close",
            "tab_close",
        ] {
            assert!(
                browser_snapshot(
                    &call("browser", json!({"action":action})),
                    Some(&result(text, false))
                )
                .is_none()
            );
        }
        let c = call("browser", json!({"action":"snapshot"}));
        assert!(browser_snapshot(&c, None).is_none());
        for outcome in 0..3 {
            let mut r = result(text, outcome == 0);
            r.interrupted = outcome == 1;
            r.skipped = outcome == 2;
            assert!(browser_snapshot(&c, Some(&r)).is_none());
        }
        assert!(
            browser_snapshot(
                &call("mcp__browser", json!({"action":"snapshot"})),
                Some(&result(text, false))
            )
            .is_none()
        );
    }

    #[test]
    fn generated_preambles_only() {
        for (args, prefix) in [
            (json!({"action":"open","url":"x"}), "Opened x"),
            (json!({"action":"click","selector":"@e1"}), "Clicked @e1"),
            (json!({"action":"fill","selector":"#a"}), "Filled #a"),
            (
                json!({"action":"select","selector":"#a"}),
                "Selected option in #a",
            ),
            (json!({"action":"press","text":"Enter"}), "Pressed Enter"),
            (
                json!({"action":"scroll","direction":"down"}),
                "Scrolled down",
            ),
            (json!({"action":"wait"}), "Wait condition matched"),
            (
                json!({"action":"viewport","width":390,"height":844}),
                "Viewport set to 390x844",
            ),
            (json!({"action":"back"}), "Navigated to x"),
            (json!({"action":"forward"}), "Navigated to x"),
            (json!({"action":"reload"}), "Navigated to x"),
            (json!({"action":"tab_new"}), "Opened tab2 at x"),
            (json!({"action":"tab_switch"}), "Switched to tab2 at x"),
        ] {
            let c = call("browser", args);
            assert!(
                browser_snapshot(&c, Some(&result(&format!("{prefix}\nPage: x\n"), false)))
                    .is_some(),
                "{prefix}"
            );
            assert!(
                browser_snapshot(
                    &c,
                    Some(&result(&format!("Warning: {prefix}\nPage: x\n"), false))
                )
                .is_none()
            );
        }
    }

    #[test]
    fn bounds_unicode_fields_nodes_and_raw_input() {
        let long = "東京".repeat(400);
        let text = format!(
            "Page: {long}\n- RootWebArea \"{long}\"\n{}",
            "- button\n".repeat(44)
        );
        let snapshot = parse(&text).unwrap();
        assert_eq!(snapshot.nodes.len(), 40);
        assert_eq!(snapshot.hidden, 5);
        assert_eq!(snapshot.title.chars().count(), 512);
        assert!(snapshot.title.ends_with('…'));
        assert!(snapshot.url.ends_with('…'));
        assert!(parse(&format!("Page: {}", "東".repeat(MAX_BYTES))).is_none());
        assert_eq!(field(&"x".repeat(512)).chars().count(), 512);
        assert!(!field(&"x".repeat(512)).ends_with('…'));
    }

    #[test]
    fn truncation_notice_must_be_terminal_and_complete() {
        let text = format!("Page: x\n- button\n{MARKER}\n");
        assert_eq!(parse(&text).unwrap().notice.as_deref(), Some(MARKER));
        assert!(parse(&format!("{text}- button\n")).is_none());
        assert!(parse("Page: x\n[observation truncated").is_none());
        assert!(parse(&format!("Page: x\n- button \"partial\n{MARKER}")).is_none());
    }
}
