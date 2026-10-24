//! Presenters: how a few well-known MCP tools read better than others.
//!
//! Every MCP call reads generically: `Called TOOL on SERVER`, its
//! arguments and result only in the expanded card. A presenter augments
//! the calls of one remote tool it knows, and never replaces that line:
//! it may add a short hint from the arguments, an icon, and, from the
//! result, a title, quiet facts and a link. A call matches by the remote
//! tool's name, as the server recorded it before the call ran, else from
//! the callable `mcp__SERVER__TOOL` of older logs; server names are the
//! user's own, so presenters do not match them.
//!
//! To add a presenter, write its functions and add a row to
//! [`PRESENTERS`]. They must be pure and tolerant: read only the call's
//! arguments and result text (no network, no settings), and return `None`
//! for any shape they do not know, so the call reads generically. `hint`
//! runs on every frame that draws the call, so it only reads an argument;
//! `outcome` parses the result once per call, cached with its card.

use serde::Deserialize;
use serde_json::Value;

use super::{ToolCallItem, display_atom, identity};
use crate::icons::Icon;

/// What a presenter adds to one remote tool's calls.
struct Presenter {
    /// The remote tool names it presents.
    tools: &'static [&'static str],
    icon: Option<Icon>,
    /// A few words from the arguments after `TOOL on SERVER`. Arguments
    /// can be private, so it shows only what is safe to show, such as
    /// an issue key, never free text.
    hint: fn(&Value) -> Option<&str>,
    /// What the call's result says, from its text.
    outcome: Option<fn(&str) -> Option<Outcome>>,
}

/// What a presenter read from a call's result.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Outcome {
    /// Words after the hint, such as an issue's summary.
    pub title: String,
    /// Quiet facts after the line, such as an issue's status.
    pub facts: Vec<String>,
    /// A web page about the call's subject: its label and https URL.
    pub link: Option<(String, String)>,
}

const PRESENTERS: &[Presenter] = &[
    Presenter {
        tools: &["getJiraIssue"],
        icon: Some(Icon::Ticket),
        hint: jira::key_hint,
        outcome: Some(jira::issue),
    },
    Presenter {
        tools: &["editJiraIssue", "addCommentToJiraIssue"],
        icon: Some(Icon::Ticket),
        hint: jira::key_hint,
        outcome: None,
    },
];

/// The presenter of a call, when one knows its tool.
fn find(item: &ToolCallItem) -> Option<&'static Presenter> {
    let (_, tool) = identity(item)?;
    PRESENTERS.iter().find(|p| p.tools.contains(&tool))
}

/// The icon a presenter gives a call.
pub fn icon(item: &ToolCallItem) -> Option<Icon> {
    find(item)?.icon
}

/// The words a presenter adds to a call's hint.
pub fn hint(item: &ToolCallItem) -> Option<&str> {
    (find(item)?.hint)(&item.call.arguments)
}

/// What a presenter reads from a call's result; a failed call, or one
/// still running, has none.
pub fn outcome(item: &ToolCallItem) -> Option<Outcome> {
    let read = find(item)?.outcome?;
    let result = item
        .result
        .as_ref()
        .filter(|r| !r.failed && !r.interrupted && r.text.len() <= super::PARSE_BYTES)?;
    read(&result.text).filter(|o| *o != Outcome::default())
}

/// The first JSON value of a result's text: an MCP result is its text
/// parts, then its structured content, one after the other.
fn first<'a, T: Deserialize<'a>>(text: &'a str) -> Option<T> {
    serde_json::Deserializer::from_str(text)
        .into_iter::<T>()
        .next()?
        .ok()
}

/// Jira, through Atlassian's MCP server: issues by key, read as Jira's
/// REST API returns them.
mod jira {
    use super::{Deserialize, Outcome, Value, display_atom, first};
    use std::borrow::Cow;

    pub fn key_hint(arguments: &Value) -> Option<&str> {
        let key = arguments.get("issueIdOrKey")?.as_str()?;
        issue_key(key).then_some(key)
    }

    /// An issue key, such as `PROJ-123`: a project key, a dash, a number.
    pub fn issue_key(key: &str) -> bool {
        if key.len() > 64 {
            return false;
        }
        let Some((project, number)) = key.split_once('-') else {
            return false;
        };
        !project.is_empty()
            && project.as_bytes()[0].is_ascii_uppercase()
            && project
                .bytes()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
            && !number.is_empty()
            && number.bytes().all(|c| c.is_ascii_digit())
    }

    // strings borrow from the result text where they can: an issue
    // without the fields shown allocates nothing.
    #[derive(Deserialize)]
    struct Issue<'a> {
        #[serde(default, borrow)]
        key: Cow<'a, str>,
        /// The issue's REST URL, whose site serves its page.
        #[serde(default, borrow, rename = "self")]
        api: Cow<'a, str>,
        #[serde(default, borrow)]
        fields: Fields<'a>,
    }

    #[derive(Default, Deserialize)]
    struct Fields<'a> {
        #[serde(default, borrow)]
        summary: Option<Cow<'a, str>>,
        #[serde(default, borrow)]
        status: Option<Named<'a>>,
        #[serde(default, borrow)]
        assignee: Option<Person<'a>>,
    }

    #[derive(Deserialize)]
    struct Named<'a> {
        #[serde(default, borrow)]
        name: Cow<'a, str>,
    }

    #[derive(Deserialize)]
    struct Person<'a> {
        #[serde(default, borrow, rename = "displayName")]
        display_name: Cow<'a, str>,
    }

    /// An issue's summary, status and assignee, and its page.
    pub fn issue(text: &str) -> Option<Outcome> {
        let issue: Issue<'_> = first(text)?;
        let fields = issue.fields;
        let facts = [
            fields.status.map(|s| s.name),
            fields.assignee.map(|a| a.display_name),
        ]
        .into_iter()
        .flatten()
        .map(|text| display_atom(&text))
        .filter(|text| !text.is_empty())
        .collect();
        let link = issue_key(&issue.key)
            .then(|| site(&issue.api))
            .flatten()
            .map(|site| {
                (
                    format!("Open {}", issue.key),
                    format!("{site}/browse/{}", issue.key),
                )
            });
        Some(Outcome {
            title: fields
                .summary
                .as_deref()
                .map(display_atom)
                .unwrap_or_default(),
            facts,
            link,
        })
    }

    /// The `https://host` of a REST URL, when its host is a plain name.
    fn site(api: &str) -> Option<&str> {
        let rest = api.strip_prefix("https://")?;
        let host = &rest[..rest.find('/').unwrap_or(rest.len())];
        let plain = !host.is_empty()
            && host
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b':'));
        plain.then(|| &api[..8 + host.len()])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::{MCPCall, ToolCall, ToolResult};
    use serde_json::json;

    fn item(name: &str, mcp: Option<(&str, &str)>, arguments: Value) -> ToolCallItem {
        ToolCallItem {
            parent: None,
            time: chrono::DateTime::parse_from_rfc3339("2026-10-18T10:00:00Z").unwrap(),
            call: ToolCall {
                id: "c".into(),
                name: name.into(),
                arguments,
            },
            result: None,
            child: None,
            mcp: mcp.map(|(server, tool)| {
                Box::new(MCPCall {
                    server: server.into(),
                    tool: tool.into(),
                })
            }),
        }
    }

    fn with_result(mut item: ToolCallItem, text: &str, failed: bool) -> ToolCallItem {
        item.result = Some(ToolResult {
            time: item.time,
            text: text.into(),
            failed,
            interrupted: false,
            skipped: false,
            facts: None,
            run: None,
            attachments: None,
        });
        item
    }

    fn issue() -> Value {
        json!({
            "id": "10001",
            "key": "PROJ-123",
            "self": "https://example.atlassian.net/rest/api/3/issue/10001",
            "fields": {
                "summary": "Fix login\u{202e}",
                "status": {"name": "In Progress", "id": "3"},
                "assignee": {"displayName": "Ana Silva", "accountId": "x"},
                "description": {"type": "doc", "content": []}
            }
        })
    }

    #[test]
    fn presenters_match_by_recorded_tool_else_callable() {
        let args = json!({"issueIdOrKey": "PROJ-123"});
        let recorded = item(
            "mcp__work__opaque",
            Some(("work", "getJiraIssue")),
            args.clone(),
        );
        assert!(find(&recorded).is_some());
        assert_eq!(icon(&recorded), Some(Icon::Ticket));
        assert_eq!(hint(&recorded), Some("PROJ-123"));
        // an older log names the tool only in its callable.
        let old = item("mcp__atlassian__getJiraIssue", None, args.clone());
        assert_eq!(hint(&old), Some("PROJ-123"));
        // a blank recorded identity falls back to the callable too.
        let blank = item(
            "mcp__atlassian__editJiraIssue",
            Some((" ", "")),
            args.clone(),
        );
        assert_eq!(hint(&blank), Some("PROJ-123"));
        // the recorded tool wins over the callable.
        let other = item(
            "mcp__work__getJiraIssue",
            Some(("work", "search")),
            args.clone(),
        );
        assert!(find(&other).is_none());
        for name in ["mcp__work__unknown", "getJiraIssue", "mcp_search", "shell"] {
            assert!(find(&item(name, None, args.clone())).is_none(), "{name}");
        }
    }

    #[test]
    fn jira_issue_reads_summary_status_assignee_and_page() {
        let done = with_result(
            item("mcp__a__getJiraIssue", None, json!({})),
            &issue().to_string(),
            false,
        );
        let outcome = outcome(&done).unwrap();
        assert_eq!(outcome.title, "Fix login");
        assert_eq!(outcome.facts, ["In Progress", "Ana Silva"]);
        assert_eq!(
            outcome.link,
            Some((
                "Open PROJ-123".into(),
                "https://example.atlassian.net/browse/PROJ-123".into()
            ))
        );
        // text parts come before structured content.
        let both = format!("{}\n{}", issue(), json!({"other": true}));
        let done = with_result(item("mcp__a__getJiraIssue", None, json!({})), &both, false);
        assert_eq!(super::outcome(&done).unwrap().title, "Fix login");
    }

    #[test]
    fn missing_fields_fall_back_to_the_generic_card() {
        let call = || item("mcp__a__getJiraIssue", None, json!({}));
        for text in [
            "",
            "not json",
            "[1, 2]",
            r#"{"key": "DEMO-42", "description": "synthetic"}"#,
            r#"{"fields": null}"#,
            r#"{"fields": {"status": null, "assignee": null}}"#,
        ] {
            assert_eq!(outcome(&with_result(call(), text, false)), None, "{text}");
        }
        let partial =
            r#"{"key":"A-1","fields":{"assignee":{"accountId":"x"},"status":{"name":"Done"}}}"#;
        let outcome = super::outcome(&with_result(call(), partial, false)).unwrap();
        assert_eq!(
            (outcome.title.as_str(), outcome.facts),
            ("", vec!["Done".into()])
        );
        assert_eq!(outcome.link, None);
        // a failed call, or one that still runs, reads generically.
        assert_eq!(
            super::outcome(&with_result(call(), &issue().to_string(), true)),
            None
        );
        assert_eq!(super::outcome(&call()), None);
        // so do tools whose results no presenter reads.
        let edit = with_result(
            item("mcp__a__editJiraIssue", None, json!({})),
            &issue().to_string(),
            false,
        );
        assert_eq!(super::outcome(&edit), None);
    }

    #[test]
    fn jira_links_open_only_plain_https_sites() {
        for (api, page) in [
            (
                "https://x.atlassian.net/rest/api/3/issue/1",
                Some("https://x.atlassian.net/browse/A-1"),
            ),
            (
                "https://jira.example.com:8443/rest/api/2/issue/1",
                Some("https://jira.example.com:8443/browse/A-1"),
            ),
            ("http://x.atlassian.net/rest/api/3/issue/1", None),
            ("javascript:alert(1)", None),
            ("https://", None),
            ("https://user@evil/rest", None),
            ("https://x y/rest", None),
        ] {
            let text = json!({"key": "A-1", "self": api, "fields": {"summary": "s"}}).to_string();
            let done = with_result(item("mcp__a__getJiraIssue", None, json!({})), &text, false);
            let link = outcome(&done).unwrap().link.map(|(_, url)| url);
            assert_eq!(link.as_deref(), page, "{api}");
        }
        let text = json!({"key": "a-1", "self": "https://x.atlassian.net/rest"}).to_string();
        let done = with_result(item("mcp__a__getJiraIssue", None, json!({})), &text, false);
        assert_eq!(outcome(&done), None);
    }
}
