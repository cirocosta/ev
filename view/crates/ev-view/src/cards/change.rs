//! Completed file changes: one card, with a persistent editor action.

use std::rc::Rc;

use gpui::{
    AnyElement, Div, Entity, FontWeight, IntoElement, ParentElement, Stateful, div, prelude::*, px,
    relative,
};

use super::{Shown, Tip, chevron, clickable, details, hashed};
use crate::{
    diff::{self, Diff},
    icons::{self, Icon},
    session::{Key, SessionView},
    theme, tools,
};

pub(super) fn card(
    row: usize,
    key: Key,
    tool: &ev_protocol::ToolCallItem,
    diff: &Rc<Diff>,
    shown: &Shown,
    cwd: &str,
    view: &Entity<SessionView>,
) -> AnyElement {
    let expanded = shown.expanded && !diff.lines.is_empty();
    let header = header(key, tool, expanded, cwd, view);
    let mut card = div()
        .id(hashed("selection-item", key))
        .child(diff::header(header, expanded));
    if expanded && !shown.inline {
        let view = view.clone();
        card = card.child(diff::block(
            diff,
            &format!("diff-{row}"),
            shown.full,
            true,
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
    expanded: bool,
    cwd: &str,
    view: &Entity<SessionView>,
) -> Stateful<Div> {
    let hint = tools::hint_in(&tool.call, cwd);
    let (directory, name) = hint
        .rsplit_once('/')
        .map_or((String::new(), hint.as_str()), |(dir, file)| {
            (format!("{dir}/"), file)
        });
    let toggle = view.clone();
    let keyboard = view.clone();
    clickable(hashed("change", key))
        .debug_selector(move || format!("activity-tool-{}-{}", key.entry, key.item))
        .h(px(48.))
        .px_3()
        .flex()
        .items_center()
        .gap_2()
        .text_size(px(theme::SMALL))
        .hover(|header| header.bg(theme::fade(theme::hover(), 0.4)))
        .focusable()
        .tab_index(0)
        .focus(|header| header.bg(theme::hover()))
        .on_click(move |_, _, cx| toggle.update(cx, |view, cx| view.toggle(key, cx)))
        .on_key_down(move |event, _, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                keyboard.update(cx, |view, cx| view.toggle(key, cx));
            }
        })
        .child(chevron(expanded))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .gap_2()
                .debug_selector(|| "file-path".into())
                .child(
                    div()
                        .min_w_0()
                        .max_w(relative(0.7))
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(name.to_string()),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(theme::faint())
                        .child(directory),
                ),
        )
        .child(
            div()
                .flex_none()
                .text_xs()
                .text_color(theme::muted())
                .child(tools::call_verb(&tool.call, tool.result.as_ref()).to_string()),
        )
        .children(details(tools::details(&tool.call, tool.result.as_ref())))
        .children(tools::changed_file(tool).map(|(path, line)| open_button(key, path, line, view)))
}

fn open_button(key: Key, path: &str, line: usize, view: &Entity<SessionView>) -> Stateful<Div> {
    let path = path.to_owned();
    let keyboard_path = path.clone();
    let click = view.clone();
    let keyboard = view.clone();
    clickable(hashed("change-open", key))
        .debug_selector(|| "diff-open-editor".into())
        .size(px(32.))
        .flex_none()
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::fade(theme::hover(), 0.3))
        .hover(|button| button.bg(theme::hover()))
        .focusable()
        .tab_index(0)
        .focus(|button| button.border_color(theme::link()).bg(theme::hover()))
        .tooltip(|_, cx| cx.new(|_| Tip("Open in editor")).into())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            click.update(cx, |view, cx| view.open_changed_file(key, &path, line, cx));
        })
        .on_key_down(move |event, _, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                keyboard.update(cx, |view, cx| {
                    view.open_changed_file(key, &keyboard_path, line, cx);
                });
            }
        })
        .child(icons::icon(Icon::ExternalLink, 16., theme::muted()))
}
