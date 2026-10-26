//! conservative display-only interpretations of known MCP results.
use ev_protocol::{ToolCall, ToolResult};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Preview {
    Selection(String),
    Issue {
        key: String,
        title: String,
        metadata: Vec<String>,
        description: Option<String>,
    },
}

fn clipped(text: &str, limit: usize) -> String {
    let mut shown: String = text
        .chars()
        .take(limit)
        .map(|c| if super::invisible(c) { ' ' } else { c })
        .collect();
    if text.chars().count() > limit {
        shown.push_str("… [preview truncated]");
    }
    shown.trim().into()
}

fn field(value: &Value, limit: usize) -> Option<String> {
    value
        .as_str()
        .map(|s| clipped(s, limit))
        .filter(|s| !s.is_empty())
}

pub(crate) fn preview(call: &ToolCall, result: Option<&ToolResult>) -> Option<Preview> {
    let result = super::succeeded(result)?;
    if result.text.len() > 64 * 1024 {
        return None;
    }
    if call.name == "mcp_select_tool" {
        let value: Value = serde_json::from_str(&result.text).ok()?;
        let server = call.arguments.get("server")?.as_str()?;
        let tool = call.arguments.get("tool")?.as_str()?;
        if server.is_empty()
            || tool.is_empty()
            || value["name"].as_str()? != format!("mcp__{server}__{tool}")
            || !value["parameters"].is_object()
            || !value["description"].is_string()
        {
            return None;
        }
        return Some(Preview::Selection(format!(
            "Selected {}",
            super::on_server(tool, server)?
        )));
    }
    if call.name != "mcp__atlassian__getJiraIssue" {
        return None;
    }
    // native MCP flattens text plus structuredContent; only agreeing complete documents qualify.
    let mut documents = serde_json::Deserializer::from_str(&result.text).into_iter::<Value>();
    let first_value = documents.next()?.ok()?;
    let first = issue(call, &first_value)?;
    if let Some(second) = documents.next() {
        if second.ok()? != first_value {
            return None;
        }
    }
    if documents.next().is_some() {
        return None;
    }
    Some(first)
}

fn issue(call: &ToolCall, value: &Value) -> Option<Preview> {
    let key = value.get("key")?.as_str()?;
    let (project, number) = key.split_once('-')?;
    if key.len() > 96
        || project.is_empty()
        || number.is_empty()
        || !project
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
        || !number.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    for argument in ["issueIdOrKey", "key"] {
        if let Some(given) = call.arguments.get(argument) {
            let given = given.as_str()?;
            if given.contains('-') && given != key {
                return None;
            }
        }
    }
    let fields = value.get("fields")?.as_object()?;
    let title = field(fields.get("summary")?, 320)?;
    let mut metadata = Vec::new();
    for (name, nested) in [
        ("status", "name"),
        ("assignee", "displayName"),
        ("priority", "name"),
    ] {
        if let Some(value) = fields.get(name) {
            if name == "assignee" && value.is_null() {
                metadata.push("Unassigned".into());
            } else if let Some(text) = field(&value[nested], 120) {
                metadata.push(text);
            }
        }
    }
    let description = fields
        .get("description")
        .and_then(|v| v.as_str())
        .map(|text| {
            let mut end = text.len().min(8192);
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            let mut shown: String = text[..end]
                .chars()
                .map(|c| {
                    if super::invisible(c) && c != '\n' && c != '\t' {
                        ' '
                    } else {
                        c
                    }
                })
                .collect();
            if end < text.len() {
                shown.push_str("… [preview truncated]");
            }
            shown
        })
        .filter(|s| !s.is_empty());
    Some(Preview::Issue {
        key: key.into(),
        title,
        metadata,
        description,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn parse(text: &str) -> Option<Preview> {
        let call = ToolCall {
            id: "synthetic".into(),
            name: "mcp__atlassian__getJiraIssue".into(),
            arguments: json!({"issueIdOrKey":"MPE-1583"}),
        };
        let result = ToolResult {
            seq: 0,
            time: chrono::Utc::now().fixed_offset(),
            text: text.into(),
            failed: false,
            interrupted: false,
            skipped: false,
            facts: None,
            run: None,
            attachments: None,
        };
        preview(&call, Some(&result))
    }
    #[test]
    fn mcp_synthetic_issue_and_duplicate_documents() {
        let text = json!({"key":"MPE-1583","fields":{"summary":"Synthetic title","assignee":null,"description":"Actual synthetic description"}}).to_string();
        let parsed = parse(&text).unwrap();
        assert!(
            matches!(&parsed, Preview::Issue {metadata,description:Some(_),..} if metadata == &["Unassigned"])
        );
        assert_eq!(parse(&format!("{text}\n{text}")), Some(parsed));
        assert!(parse(&format!("prose {text}")).is_none());
        assert!(parse(&format!("{text}\n{{}}")).is_none());
        assert!(parse(&text.replace("MPE-1583", "MPE-2")).is_none());
        let long = json!({"key":"MPE-1583","fields":{"summary":"x".repeat(400)}}).to_string();
        let different = long.replace(&"x".repeat(400), &("x".repeat(399) + "y"));
        assert!(parse(&format!("{long}\n{different}")).is_none());
        let multiline = parse(r#"{"key":"MPE-1583","fields":{"summary":"synthetic","description":"first\n\nsecond\tline"}}"#).unwrap();
        assert!(
            matches!(multiline, Preview::Issue {description:Some(d),..} if d == "first\n\nsecond\tline")
        );
    }
    #[test]
    fn mcp_selection_and_success_gates() {
        let mut call = ToolCall {
            id: "synthetic".into(),
            name: "mcp_select_tool".into(),
            arguments: json!({"server":"atlassian","tool":"getJiraIssue"}),
        };
        let mut result = ToolResult { seq: 0, time: chrono::Utc::now().fixed_offset(), text: json!({"name":"mcp__atlassian__getJiraIssue","description":"synthetic","parameters":{"huge":"schema"}}).to_string(), failed: false, interrupted: false, skipped: false, facts: None, run: None, attachments: None };
        assert_eq!(
            preview(&call, Some(&result)),
            Some(Preview::Selection(
                "Selected getJiraIssue on atlassian".into()
            ))
        );
        assert_eq!(preview(&call, None), None);
        for flag in 0..3 {
            result.failed = flag == 0;
            result.interrupted = flag == 1;
            result.skipped = flag == 2;
            assert_eq!(preview(&call, Some(&result)), None);
        }
        result.skipped = false;
        call.name = "mcp__unknown__getJiraIssue".into();
        assert_eq!(preview(&call, Some(&result)), None);
    }
    #[test]
    fn mcp_optional_fields_are_not_invented() {
        let parsed = parse(r#"{"key":"MPE-1583","fields":{"summary":"synthetic","status":3,"assignee":{},"priority":null,"description":{"type":"doc"}}}"#).unwrap();
        assert!(
            matches!(parsed, Preview::Issue {metadata,description:None,..} if metadata.is_empty())
        );
        let text = json!({"key":"MPE-1583","fields":{"summary":"synthetic","status":{"name":"Open"},"assignee":{"displayName":"Test person"},"priority":{"name":"Normal"},"description":"東京".repeat(3000)}}).to_string();
        let parsed = parse(&text).unwrap();
        assert!(
            matches!(parsed, Preview::Issue {metadata,description:Some(d),..} if metadata == ["Open","Test person","Normal"] && d.len() < 8250 && d.ends_with("[preview truncated]"))
        );
    }
    #[test]
    fn mcp_unknown_malformed_and_bounded() {
        for text in [
            "null".into(),
            "{}".into(),
            "[".repeat(200),
            "x".repeat(65537),
        ] {
            assert!(parse(&text).is_none());
        }
        assert_eq!(
            clipped("東京\u{202e}\nabc", 4),
            "東京  … [preview truncated]"
        );
        assert!(parse(r#"{"key":"MPE-1583","fields":{"summary":null}}"#).is_none());
    }
}
