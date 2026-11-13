//! Completed file changes: a compact header with a clickable file location.

use std::rc::Rc;

use ev_gui::{AnyElement, Div, Entity, IntoElement, ParentElement, Stateful, div, prelude::*};

use super::{
    Shown, Tip, call_line, chevron, clickable, details, file_path, hashed, mark, tool_icon, verb,
    verb_cell,
};
use crate::{
    diff::{self, Diff},
    session::{Key, SessionView},
    theme, tools,
};

pub(super) fn card(
    row: usize,
    key: Key,
    tool: &ev_protocol::ToolCallItem,
    diff: &Rc<Diff>,
    (status, shown): (&tools::Status, &Shown),
    cwd: &str,
    view: &Entity<SessionView>,
) -> AnyElement {
    let expanded = shown.expanded && !diff.lines.is_empty();
    let header = header(key, tool, status, expanded, cwd, view);
    let mut card = div().id(hashed("selection-item", key)).child(header);
    if expanded && !shown.inline {
        let view = view.clone();
        card = card.child(diff::block(
            diff,
            &format!("diff-{row}"),
            shown.full,
            move |_, cx| {
                view.update(cx, |view, cx| view.toggle_full(key, cx));
            },
        ));
    }
    card.into_any_element()
}

fn header(
    key: Key,
    tool: &ev_protocol::ToolCallItem,
    status: &tools::Status,
    expanded: bool,
    cwd: &str,
    view: &Entity<SessionView>,
) -> Stateful<Div> {
    let toggle = view.clone();
    let color = if matches!(status, tools::Status::Failed(_)) {
        theme::danger()
    } else {
        theme::muted()
    };
    call_line(hashed("change", key))
        .debug_selector(move || format!("activity-tool-{}-{}", key.entry, key.item))
        .focusable()
        .tab_index(0)
        .focus(|header| header.bg(theme::hover()))
        .on_click(move |_, _, cx| toggle.update(cx, |view, cx| view.toggle(key, cx)))
        .child(chevron(expanded))
        .child(mark(status, tool_icon(&tool.call.name)))
        .child(
            div()
                .flex()
                .items_center()
                .flex_1()
                .min_w_0()
                .debug_selector(|| "activity-title".into())
                .child(
                    verb_cell(verb(tool), color, "activity-action")
                        .mr_1()
                        .text_xs(),
                )
                .children(tools::changed_file(tool).map(|(path, line)| {
                    open_button(key, path, line, view)
                        .flex_1()
                        .min_w_0()
                        .child(file_path(format!(
                            "{}:{line}",
                            tools::hint_in(&tool.call, cwd)
                        )))
                })),
        )
        .children(details(tools::details(&tool.call, tool.result.as_ref())))
        .children(super::timing(tools::timing::completed(
            tool.result.as_ref(),
        )))
}

fn open_button(key: Key, path: &str, line: usize, view: &Entity<SessionView>) -> Stateful<Div> {
    let path = path.to_owned();
    let click = view.clone();
    clickable(hashed("change-open", key))
        .debug_selector(|| "diff-open-editor".into())
        .min_w_0()
        .flex()
        .items_center()
        .rounded_sm()
        .hover(|button| button.bg(theme::hover()))
        .focusable()
        .tab_index(0)
        .focus(|button| button.bg(theme::hover()))
        .tooltip(|_, cx| cx.new(|_| Tip("Open in editor")).into())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            click.update(cx, |view, cx| view.open_card_file(key, &path, line, cx));
        })
}
