//! compact MCP facts with separately opened source sections.
use super::{DISCLOSURE_WIDTH, MARK_WIDTH, chevron, hashed, link_button};
use crate::{
    session::{Key, SessionView},
    theme,
    tools::{self, Body},
};
use gpui::{Div, Entity, ParentElement, Styled, div, prelude::*, px};

pub(super) fn body(
    key: Key,
    _tool: &ev_protocol::ToolCallItem,
    preview: Option<&tools::mcp::Preview>,
    sections: [bool; 3],
    view: &Entity<SessionView>,
    body: &Body,
) -> Div {
    let mut panel = div()
        .ml(px(DISCLOSURE_WIDTH + MARK_WIDTH))
        .pl_3()
        .border_l_1()
        .border_color(theme::border())
        .text_size(px(theme::ACTIVITY_TEXT))
        .text_color(theme::muted())
        .min_w_0();
    let mut description = None;
    match preview {
        Some(tools::mcp::Preview::Selection(text)) => {
            panel = panel.child(
                div()
                    .id("mcp-selection-facts")
                    .child(crate::selection::plain(text.clone())),
            )
        }
        Some(tools::mcp::Preview::Issue {
            title,
            metadata,
            description: actual,
            ..
        }) => {
            panel = panel.child(
                div()
                    .id("mcp-issue-title")
                    .child(crate::selection::plain(title.clone())),
            );
            if !metadata.is_empty() {
                panel = panel.child(
                    div()
                        .id("mcp-issue-metadata")
                        .child(crate::selection::plain(metadata.join(" · "))),
                );
            }
            description = actual.as_deref();
        }
        None => {
            if let Body::Mcp { callable, .. } = body {
                panel = panel.child(
                    div()
                        .id("mcp-generic-callable")
                        .child(crate::selection::plain(callable.clone())),
                );
            }
        }
    }
    let (arguments, result) = match body {
        Body::Mcp {
            arguments, output, ..
        } => (arguments.as_str(), output.as_str()),
        _ => ("", ""),
    };
    for (section, label, text) in [
        (0, "Description", description),
        (1, "Original arguments", Some(arguments)),
        (2, "Original result", (!result.is_empty()).then_some(result)),
    ] {
        let Some(text) = text else { continue };
        let click = view.clone();
        let keyboard = view.clone();
        panel = panel.child(
            link_button(hashed("mcp-section", (key, section)))
                .debug_selector(move || format!("mcp-section-{section}"))
                .flex()
                .items_center()
                .text_xs()
                .focusable()
                .tab_index(0)
                .on_key_down(move |event, _, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                        cx.stop_propagation();
                        keyboard.update(cx, |v, cx| v.toggle_mcp_section(key, section, cx));
                    }
                })
                .on_click(move |_, _, cx| {
                    cx.stop_propagation();
                    click.update(cx, |v, cx| v.toggle_mcp_section(key, section, cx));
                })
                .child(chevron(sections[section as usize]))
                .child(label),
        );
        if sections[section as usize] {
            panel = panel.child(
                div()
                    .id(hashed("mcp-section-text", (key, section)))
                    .min_w_0()
                    .text_xs()
                    .child(crate::selection::plain(text.to_owned())),
            );
        }
    }
    panel
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Render, TestAppContext, Window};

    struct SyntheticIssue {
        session: Entity<SessionView>,
    }
    impl Render for SyntheticIssue {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let time = chrono::Utc::now().fixed_offset();
            let tool = ev_protocol::ToolCallItem { time, child: None, call: ev_protocol::ToolCall { id: "synthetic".into(), name: "mcp__atlassian__getJiraIssue".into(), arguments: serde_json::json!({"issueIdOrKey":"MPE-1583"}) }, result: Some(ev_protocol::ToolResult {seq:0,time,text: serde_json::json!({"key":"MPE-1583","fields":{"summary":"Synthetic issue title at narrow width","status":{"name":"Open"},"description":"Actual synthetic description"}}).to_string(),failed:false,interrupted:false,skipped:false,facts:None,run:None,attachments:None}) };
            let preview = tools::mcp::preview(&tool.call, tool.result.as_ref());
            div()
                .w(px(180.))
                .debug_selector(|| "compact-mcp-synthetic".into())
                .child(body(
                    Key {
                        call: None,
                        entry: 0,
                        item: 0,
                    },
                    &tool,
                    preview.as_ref(),
                    [true, false, false],
                    &self.session,
                    &tools::body(&tool.call, tool.result.as_ref()),
                ))
        }
    }
    #[gpui::test]
    fn mcp_compact_synthetic_issue_renders_narrow(cx: &mut TestAppContext) {
        let session = cx.new(|cx| {
            let (_tx, rx) = async_channel::unbounded();
            SessionView::with_feed(
                "test".into(),
                "test".into(),
                ev_client::Client::new(
                    ev_client::Endpoint::Socket("/nonexistent/mcp-ui-test.sock".into()),
                    "test",
                ),
                crate::subagent::Clients::default(),
                rx,
                cx,
            )
        });
        let (_, cx) = cx.add_window_view(|_, _| SyntheticIssue { session });
        cx.update(|window, cx| window.draw(cx).clear());
        let bounds = cx.debug_bounds("compact-mcp-synthetic").unwrap();
        assert_eq!(bounds.size.width, px(180.));
        assert!(bounds.size.height > px(48.));
        assert!(cx.debug_bounds("mcp-section-0").is_some());
        assert!(cx.debug_bounds("mcp-section-1").is_some());
        assert!(cx.debug_bounds("mcp-section-2").is_some());
    }
}
