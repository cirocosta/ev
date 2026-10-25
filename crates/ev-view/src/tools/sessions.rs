//! Bounded, display-only session tool results. Original output remains untouched.
use ev_protocol::{ToolCall, ToolResult};
use serde_json::Value;

#[derive(Debug)]
pub struct SessionResult {
    pub heading: String,
    pub rows: Vec<SessionRow>,
    pub listing: bool,
    pub notices: Vec<String>,
    pub preview_rows: usize,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SessionRow {
    pub label: String,
    pub value: String,
}
fn fact(label: &str, value: impl Into<String>) -> SessionRow {
    SessionRow {
        label: label.into(),
        value: value.into(),
    }
}

pub fn session_result(call: &ToolCall, result: Option<&ToolResult>) -> Option<SessionResult> {
    let result = super::succeeded(result)?;
    if !matches!(call.name.as_str(), "session_self" | "session_list")
        || result.text.len() > 64 * 1024
    {
        return None;
    }
    let value: Value = serde_json::from_str(&result.text).ok()?;
    if call.name == "session_self" {
        identity(&value)
    } else {
        listing(&value)
    }
}

fn identity(value: &Value) -> Option<SessionResult> {
    let string = |v: &Value| v.as_str().map(|s| field(s, 160));
    let identity = &value["session"];
    let session = string(&identity["session"])?;
    let machine = string(&identity["machine"])?;
    let cwd = string(&value["cwd"])?;
    let mut rows = vec![
        fact("Session", field(&session, 12)),
        fact("Machine", machine),
        fact("Directory", cwd),
    ];
    for (key, label) in [
        ("provider", "Provider"),
        ("model", "Model"),
        ("permissions", "Permissions"),
    ] {
        if let Some(text) = value[key].as_str() {
            rows.push(fact(label, field(text, 120)));
        }
    }
    if let (Some(active), Some(max)) = (
        value["active_children"].as_u64(),
        value["max_active_children"].as_u64(),
    ) {
        rows.push(fact("Active children", format!("{active} / {max}")));
    }
    if let Some(path) = value["workspace"]["path"].as_str() {
        rows.push(fact("Workspace", field(path, 160)));
    }
    if let Some(parent) = value["parent"]["session"].as_str() {
        rows.push(fact("Parent", field(parent, 12)));
    }
    Some(SessionResult {
        heading: "Session identity".into(),
        listing: false,
        preview_rows: rows.len(),
        rows,
        notices: Vec::new(),
    })
}

fn listing(value: &Value) -> Option<SessionResult> {
    let scope = value["scope"].as_str()?;
    if !matches!(scope, "tree" | "machine") {
        return None;
    }
    let sessions = value["sessions"].as_array()?;
    if sessions.len() > 20 {
        return None;
    }
    let has_more = value["has_more"].as_bool()?;
    let next = value["next_after"].as_u64()?;
    let mut notices = Vec::new();
    if scope == "tree" && !value["verified"].as_bool()? {
        notices.push("Task tree is unverified".into());
    }
    if let Some(note) = value["note"].as_str().filter(|s| !s.is_empty()) {
        notices.push(field(note, 180));
    }
    if has_more {
        notices.push(format!("More sessions available · next offset {next}"));
    }
    let errors = sessions
        .iter()
        .filter(|row| row["error"].is_string())
        .count();
    if errors > 0 {
        notices.push(format!(
            "{errors} member errors · inspect rows or Raw output"
        ));
    }
    let rows = sessions
        .iter()
        .map(|row| {
            let id = row["session"].as_str()?;
            let machine = row["machine"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or("local");
            if let Some(error) = row["error"].as_str() {
                return Some(fact(
                    &format!("Session {}", field(id, 12)),
                    format!("{} · Error: {}", field(machine, 40), field(error, 140)),
                ));
            }
            let title = row["title"].as_str()?;
            let status = row["status"].as_str()?;
            let cwd = row["cwd"].as_str()?;
            let short = cwd
                .rsplit('/')
                .filter(|s| !s.is_empty())
                .take(2)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("/");
            Some(fact(
                &field(
                    if title.is_empty() {
                        "Untitled session"
                    } else {
                        title
                    },
                    100,
                ),
                format!(
                    "{} · {} · {} · {}",
                    field(status, 24),
                    field(machine, 40),
                    field(&short, 80),
                    field(id, 12)
                ),
            ))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(SessionResult {
        heading: format!("{} sessions returned · {scope}", rows.len()),
        listing: true,
        rows,
        notices,
        preview_rows: 5,
    })
}

fn field(text: &str, max: usize) -> String {
    let mut chars = text.chars();
    let mut out: String = chars
        .by_ref()
        .take(max)
        .map(|c| {
            if c.is_control() || super::invisible(c) {
                ' '
            } else {
                c
            }
        })
        .collect();
    if chars.next().is_some() {
        out.push_str("...");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn parse(name: &str, value: &Value) -> Option<SessionResult> {
        let call = ToolCall {
            id: "test".into(),
            name: name.into(),
            arguments: serde_json::json!({}),
        };
        let result = ToolResult {
            seq: 0,
            time: "2026-10-20T12:00:00Z".parse().unwrap(),
            text: value.to_string(),
            failed: false,
            interrupted: false,
            skipped: false,
            facts: None,
            run: None,
            attachments: None,
        };
        session_result(&call, Some(&result))
    }
    #[test]
    fn session_pages_show_returned_counts_verification_pagination_and_errors() {
        let value = serde_json::json!({"scope":"tree", "verified":false, "note":"parent unavailable", "sessions":[
            {"session":"one", "machine":"remote", "title":"Build", "status":"active", "cwd":"/work/repo/src"},
            {"session":"two", "error":"offline"}
        ], "has_more":true, "next_after":12, "future":{}});
        let shown = parse("session_list", &value).unwrap();
        assert_eq!(shown.heading, "2 sessions returned · tree");
        assert_eq!(shown.rows[0].label, "Build");
        assert!(shown.rows[0].value.contains("active · remote · repo/src"));
        assert!(shown.notices.iter().any(|s| s.contains("unverified")));
        assert!(shown.notices.iter().any(|s| s.contains("next offset 12")));
        assert!(shown.notices.iter().any(|s| s.contains("1 member errors")));
        let empty = parse(
            "session_list",
            &serde_json::json!({"scope":"machine", "sessions":[], "has_more":false, "next_after":0}),
        )
        .unwrap();
        assert_eq!(empty.heading, "0 sessions returned · machine");
        assert_eq!(empty.rows.len(), 0);
        for value in [
            serde_json::json!(null),
            serde_json::json!({"sessions":[]}),
            serde_json::json!({"scope":"machine", "sessions":[{}], "has_more":false,"next_after":0}),
        ] {
            assert!(parse("session_list", &value).is_none());
        }
    }
    #[test]
    fn session_identity_uses_real_schema_and_ignores_unknown_fields() {
        let shown = parse("session_self", &serde_json::json!({"session":{"machine":"mac", "session":"abc"}, "cwd":"/work", "provider":"codex", "model":"model", "permissions":"full-access", "active_children":2, "max_active_children":8, "future":true})).unwrap();
        assert!(shown.rows.contains(&fact("Provider", "codex")));
        assert!(shown.rows.contains(&fact("Active children", "2 / 8")));
        assert!(parse("session_self", &serde_json::json!({"session":"abc"})).is_none());
    }
    #[test]
    fn failed_and_oversized_results_fall_back_without_touching_raw() {
        let call = ToolCall {
            id: "test".into(),
            name: "session_self".into(),
            arguments: serde_json::json!({}),
        };
        let mut result = ToolResult {
            seq: 0,
            time: "2026-10-20T12:00:00Z".parse().unwrap(),
            text: "x".repeat(65537),
            failed: false,
            interrupted: false,
            skipped: false,
            facts: None,
            run: None,
            attachments: None,
        };
        assert!(session_result(&call, Some(&result)).is_none());
        assert_eq!(result.text.len(), 65537);
        result.text = "not json".into();
        assert!(session_result(&call, Some(&result)).is_none());
        result.failed = true;
        assert!(session_result(&call, Some(&result)).is_none());
        assert_eq!(result.text, "not json");
    }
    #[test]
    fn structured_fields_are_bounded_and_self_permissions_remain_visible() {
        let text = "large\n".repeat(1000);
        let shown = parse("session_list", &serde_json::json!({"scope":"machine", "sessions":[{"session":"a".repeat(32), "title":text, "status":"active", "cwd":text, "machine":text}], "has_more":false,"next_after":1})).unwrap();
        assert!((shown.rows[0].label.chars().count() + shown.rows[0].value.chars().count()) < 300);
        assert!(!shown.rows[0].label.contains('\n') && !shown.rows[0].value.contains('\n'));
        let shown = parse("session_self", &serde_json::json!({"session":{"session":"s","machine":"m"},"cwd":"c","provider":"p","model":"m","permissions":"full-access","active_children":2,"max_active_children":8})).unwrap();
        assert_eq!(shown.preview_rows, shown.rows.len());
        assert!(shown.rows.contains(&fact("Permissions", "full-access")));
        assert!(shown.rows.contains(&fact("Active children", "2 / 8")));
    }
    #[test]
    fn session_headers_are_readable() {
        let call = ToolCall {
            id: "test".into(),
            name: "session_self".into(),
            arguments: serde_json::json!({}),
        };
        assert_eq!(super::super::verb(&call.name), "Read session identity");
        assert_eq!(super::super::hint(&call), "");
    }
}
