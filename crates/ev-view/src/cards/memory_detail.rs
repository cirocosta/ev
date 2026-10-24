//! memory is prose, not terminal output; the original remains a disclosure.

use ev_protocol::ToolCallItem;
use gpui::{Div, Entity, ParentElement, Styled, div, prelude::*, px, relative};

use super::{
    DISCLOSURE_WIDTH, MARK_WIDTH, cap, chevron, hashed, link_button, output, output_footer,
};
use crate::{
    session::{Key, SessionView},
    theme,
};

pub(super) fn forgotten_text(tool: &ToolCallItem) -> Option<&str> {
    if tool.call.name != "memory" || tool.call.arguments.get("action")?.as_str()? != "forget" {
        return None;
    }
    let result = tool
        .result
        .as_ref()
        .filter(|r| !r.failed && !r.interrupted && !r.skipped)?;
    let facts = &result.facts.as_ref()?.memory.as_ref()?.facts;
    (facts.len() == 1)
        .then(|| facts[0].text.as_str())
        .filter(|text| !text.is_empty())
}

/// structured text wins; older journals keep their full result as readable prose.
fn text(tool: &ToolCallItem) -> String {
    let Some(result) = &tool.result else {
        return String::new();
    };
    if let Some(memory) = result
        .facts
        .as_ref()
        .and_then(|f| f.memory.as_ref())
        .filter(|m| !m.facts.is_empty())
    {
        return memory
            .facts
            .iter()
            .map(|f| f.text.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
    }
    let id = tool
        .call
        .arguments
        .get("id")
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let prefix = format!("Forgot {id}: ");
    result
        .text
        .strip_prefix(&prefix)
        .unwrap_or(&result.text)
        .to_string()
}

pub(super) fn body(
    tool: &ToolCallItem,
    key: Key,
    row: usize,
    full: bool,
    raw: bool,
    view: &Entity<SessionView>,
) -> Div {
    let more = view.clone();
    let preview = output::preview(
        vec![output::Section {
            id: "memory-prose",
            text: cap(&text(tool)).into(),
            color: theme::muted(),
        }],
        output_footer(row, full, move |_, cx| {
            more.update(cx, |v, cx| v.toggle_full(key, cx));
        }),
        full,
    )
    .quiet();
    let click = view.clone();
    let id = tool
        .call
        .arguments
        .get("id")
        .and_then(serde_json::Value::as_str)
        .or_else(|| {
            tool.result
                .as_ref()?
                .facts
                .as_ref()?
                .memory
                .as_ref()?
                .facts
                .first()
                .map(|f| f.id.as_str())
        })
        .unwrap_or_default()
        .to_string();
    div()
        .ml(px(DISCLOSURE_WIDTH + MARK_WIDTH))
        .py_1()
        .text_size(px(theme::SMALL))
        .font_family(theme::SANS)
        .line_height(relative(1.6))
        .child(preview)
        .child(
            div()
                .mt_1()
                .flex()
                .items_center()
                .gap_3()
                .when(!id.is_empty(), |d| {
                    d.child(div().text_xs().text_color(theme::faint()).child(id))
                })
                .child(
                    link_button(hashed("memory-raw", key))
                        .debug_selector(|| "memory-raw".into())
                        .flex()
                        .items_center()
                        .text_xs()
                        .text_color(theme::faint())
                        .focusable()
                        .tab_index(0)
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            click.update(cx, |v, cx| v.toggle_raw(key, cx));
                        })
                        .child(chevron(raw))
                        .child("Original output"),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tool(result: &serde_json::Value) -> ToolCallItem {
        let time = chrono::DateTime::parse_from_rfc3339("2026-10-18T10:00:00Z").unwrap();
        ToolCallItem {
            parent: None,
            time,
            call: ev_protocol::ToolCall {
                id: "c".into(),
                name: "memory".into(),
                arguments: json!({"action":"forget","id":"m123"}),
            },
            child: None,
            mcp: None,
            result: Some(ev_protocol::ToolResult {
                time,
                text: result["text"].as_str().unwrap().into(),
                failed: false,
                interrupted: false,
                skipped: false,
                facts: result
                    .get("facts")
                    .map(|f| serde_json::from_value(f.clone()).unwrap()),
                run: None,
                attachments: None,
            }),
        }
    }

    #[test]
    fn structured_memories_read_as_prose_without_action_echoes() {
        let t = tool(
            &json!({"text":"Forgot m123: old raw text", "facts":{"memory":{
                "action":"forget","facts":[{"id":"m123","text":"Use the subprocess harness.","forgotten":true}]
            }}}),
        );
        assert_eq!(text(&t), "Use the subprocess harness.");
        assert_eq!(t.result.unwrap().text, "Forgot m123: old raw text");
    }

    #[test]
    fn legacy_forget_prefix_is_removed_only_for_the_exact_id() {
        assert_eq!(
            text(&tool(&json!({"text":"Forgot m123: Keep this text."}))),
            "Keep this text."
        );
        assert_eq!(
            text(&tool(&json!({"text":"Forgot m456: Keep this text."}))),
            "Forgot m456: Keep this text."
        );
    }
}
