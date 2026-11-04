//! compact MCP facts with separately opened source sections.
use super::{DISCLOSURE_WIDTH, MARK_WIDTH, chevron, hashed, link_button};
use crate::{
    session::{Key, SessionView},
    theme,
    tools::{self, Body},
};
use ev_gui::{Div, Entity, ParentElement, Styled, div, prelude::*, px};

pub(super) fn body(
    key: Key,
    preview: &tools::mcp::Preview,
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
        tools::mcp::Preview::Selection(text) => {
            panel = panel.child(
                div()
                    .id("mcp-selection-facts")
                    .child(crate::selection::plain(text.clone())),
            );
        }
        tools::mcp::Preview::Issue {
            title,
            metadata,
            description: actual,
            ..
        } => {
            panel = panel.child(
                div()
                    .id("mcp-issue-title")
                    .debug_selector(|| "mcp-issue-title".into())
                    .child(crate::selection::plain(title.clone())),
            );
            if !metadata.is_empty() {
                panel = panel.child(
                    div()
                        .id("mcp-issue-metadata")
                        .debug_selector(|| "mcp-issue-metadata".into())
                        .child(crate::selection::plain(metadata.join(" · "))),
                );
            }
            description = actual.as_deref();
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
                    .debug_selector(move || format!("mcp-section-text-{section}"))
                    .min_w_0()
                    .text_xs()
                    .child(crate::selection::plain(text.to_owned())),
            );
        }
    }
    panel
}
