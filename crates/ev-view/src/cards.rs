//! The rows of a transcript: turn headers and footers, messages, tool
//! calls and runs of them, approvals, and notes.

use ev_protocol::{
    Approval, Decision, Note, Plan, STEP_DONE, STEP_IN_PROGRESS, Step, TURN_DONE, ToolCallItem,
    Turn,
};
use gpui::{
    AnyElement, App, ClipboardItem, Div, ElementId, Entity, FontWeight, IntoElement, MouseButton,
    ParentElement, SharedString, Stateful, Styled, Svg, div, prelude::*, px, relative,
};

use crate::border;

mod browser;
mod change;
pub(crate) mod disclosure;
#[cfg(test)]
mod feed_tests;
mod layer;
mod mcp;
mod memory_detail;
mod output;
mod path;
mod program;
#[cfg(test)]
mod program_tests;
mod run_summary;
mod sessions;
use crate::icons::{self, Icon};
use crate::session::{Key, SessionView};
use crate::theme;
use crate::tools::{self, Body, CaseStatus, Status, TestCase, TestFile, Tests, Tone};
pub use layer::layer;
pub use path::PathText;
#[cfg(test)]
pub(crate) use path::take_painted_styles;

/// The most text an expanded call lays out, so one huge result cannot
/// stall the window.
const EXPANDED_CHARS: usize = 20_000;
/// maximum visible wrapped output rows in a compact preview.
const EXPANDED_LINES: usize = 15;

/// The leading disclosure slot shared by activity rows and their content.
pub const DISCLOSURE_WIDTH: f32 = 14.;

/// A disclosure mark: open or closed.
pub fn chevron(open: bool) -> Svg {
    // a 14 px column: the icon and its margin, without a wrapper's node.
    icons::icon(Icon::chevron(open), 12., theme::faint())
        .mr(px(2.))
        .debug_selector(|| "activity-disclosure".into())
}

/// A small text button that copies `text`; it shows while the pointer is
/// over its message or over the button itself, which may sit outside the
/// message. Faded out rather than hidden: a hidden element takes no clicks.
fn copy_button(id: ElementId, text: &str) -> Stateful<Div> {
    let text = text.to_string();
    div()
        .id(id)
        .p_1()
        .rounded_md()
        .cursor_pointer()
        .opacity(0.)
        .group_hover("message", |b| b.opacity(1.))
        .hover(|b| b.opacity(1.).bg(theme::hover()))
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
        .child(icons::icon(Icon::Copy, 13., theme::faint()))
}

pub use ev_view_ui::controls::{
    Tip, button, clickable, drag_region, icon_button, link_button, panel_toggle, row_button,
};

/// A page's top bar, in the window's title bar row: it moves the window
/// when dragged and starts past the traffic lights and the sidebar
/// toggle while the sidebar is hidden.
pub fn window_bar(id: &'static str, cx: &App) -> Stateful<Div> {
    drag_region(id)
        .h(px(theme::BAR))
        .flex_none()
        .flex()
        .items_center()
        .px_6()
        .pl(px(24. + crate::layout::Panes::chrome_inset(cx)))
        .debug_selector(move || id.into())
}

/// The strip at `left` along a pane's edge that resizes it: a drag
/// carries `drag`, which the window reads as the pointer moves, and a
/// double click calls `reset` and saves the panes.
pub fn resize_edge<T: Render + Clone>(
    id: &'static str,
    left: f32,
    drag: T,
    reset: fn(&mut App),
) -> Stateful<Div> {
    div()
        .id(id)
        .absolute()
        .top_0()
        .bottom_0()
        .left(px(left))
        .w(px(6.))
        .flex()
        .justify_center()
        .cursor_col_resize()
        .group(id)
        .on_mouse_down(MouseButton::Left, move |e, _, cx| {
            cx.stop_propagation();
            if e.click_count == 2 {
                reset(cx);
                crate::layout::Panes::save(cx);
            }
        })
        .on_drag(drag, |d, _, _, cx| cx.new(|_| d.clone()))
        .child(
            div()
                .w(px(2.))
                .h_full()
                .group_hover(id, |b| b.bg(theme::border())),
        )
}

pub fn turn_header(
    turn: &Turn,
    number: usize,
    entry: usize,
    collapsed: Option<&str>,
    view: &Entity<SessionView>,
) -> AnyElement {
    let prompt_view = view.clone();
    let view = view.clone();
    let state = match &turn.end {
        None => Some(("running", theme::accent())),
        Some((_, end)) if end.status == TURN_DONE || end.status.is_empty() => None,
        Some((_, end)) if ev_protocol::turn_failed(&end.status) => {
            Some(("failed", theme::danger()))
        }
        Some(_) => Some(("interrupted", theme::muted())),
    };
    let mut row = clickable(ElementId::NamedInteger("turn".into(), entry as u64))
        .flex()
        .items_center()
        .h(px(24.))
        .text_xs()
        .on_click(move |_, _, cx| view.update(cx, |v, cx| v.toggle_turn(entry, cx)))
        .child(chevron(collapsed.is_none()))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::muted())
                .child(format!("Turn {number}")),
        )
        .child(
            div()
                .ml_2()
                .flex_none()
                .text_color(theme::faint())
                .child(theme::local(turn.start, "%H:%M")),
        );
    row = match collapsed {
        Some(prompt) => row.child(
            div()
                .ml_3()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(theme::SMALL))
                .text_color(theme::muted())
                .child(prompt.lines().next().unwrap_or_default().to_string()),
        ),
        None => row.child(div().mx_3().flex_1().h(px(1.)).bg(theme::border())),
    };
    if let Some((label, color)) = state {
        row = row.child(
            div()
                .ml_3()
                .flex_none()
                .flex()
                .items_center()
                .text_color(color)
                .child(div().size(px(6.)).rounded_full().bg(color))
                .child(div().ml_1p5().child(label)),
        );
    }
    row.child(
        clickable(ElementId::NamedInteger(
            "inspect-prompt".into(),
            entry as u64,
        ))
        .debug_selector(move || format!("inspect-prompt-{entry}"))
        .ml_3()
        .text_color(theme::faint())
        .hover(|s| s.text_color(theme::text()))
        .on_click(move |_, window, cx| {
            cx.stop_propagation();
            prompt_view.update(cx, |v, cx| {
                v.inspect_prompt(
                    Some(entry),
                    crate::session::prompts::Page::Instructions,
                    window,
                    cx,
                );
            });
        })
        .child("Prompt"),
    )
    .into_any_element()
}

/// The line under a finished turn: how long it took, what it cost, and
/// the error that ended it.
pub fn turn_end(turn: &Turn) -> AnyElement {
    let Some((time, end)) = &turn.end else {
        return div().into_any_element();
    };
    let ms = (*time - turn.start).num_milliseconds();
    let mut line = div()
        .flex()
        .text_xs()
        .text_color(theme::faint())
        .child(div().child(format!("Worked for {}", theme::duration(ms))))
        .child(div().ml_3().child(format!(
            "{} in · {} out{}",
            theme::tokens(end.usage.input_tokens),
            theme::tokens(end.usage.output_tokens),
            theme::cost(end.usage.cost_usd)
                .map(|cost| format!(" · {cost}"))
                .unwrap_or_default()
        )));
    if !end.error.is_empty() && end.reason != ev_protocol::EndReason::Compaction {
        line = line.child(
            div()
                .ml_3()
                .min_w_0()
                .truncate()
                .text_color(theme::danger())
                .child(end.error.clone()),
        );
    }
    line.into_any_element()
}

/// How many lines of a prompt show before "Show more".
const PROMPT_LINES: usize = 6;

/// An image of a user message, with its thumbnail once decoded.
pub type Shot<'a> = (
    &'a ev_protocol::Attachment,
    Option<std::sync::Arc<gpui::RenderImage>>,
);

pub fn user(
    (row, key): (usize, Key),
    text: &str,
    shots: &[Shot],
    fork: Option<AnyElement>,
    full: bool,
    view: &Entity<SessionView>,
    search: Option<crate::selection::Search>,
) -> AnyElement {
    let text = text.trim();
    if let Some(reason) = crate::jev::continuation(text) {
        return crate::jev::continued(reason);
    }
    if text.starts_with(crate::jev::RESUME) {
        return crate::jev::resumed();
    }
    let lines = text.lines().count();
    let long = lines > PROMPT_LINES + 3;
    let shown = if long && !full {
        text.lines()
            .take(PROMPT_LINES)
            .collect::<Vec<_>>()
            .join("\n")
    } else {
        text.to_string()
    };
    let mut bubble = div()
        .max_w(relative(0.9))
        .px_3p5()
        .py_2p5()
        .rounded(px(8.))
        .text_size(px(theme::SMALL))
        .bg(theme::bubble());
    if let Some(search) = search {
        let inline = crate::markdown::code_spans(&shown);
        bubble = bubble.child(crate::selection::scope_as_search(
            hashed("search-user", key),
            Some(search),
            |selection| crate::markdown::render_text_selected(&inline, selection),
        ));
    } else if shown.contains('`') {
        let inline = crate::markdown::code_spans(&shown);
        bubble = bubble.child(
            div()
                .debug_selector(|| "user-code".into())
                .child(crate::markdown::render_text(&inline)),
        );
    } else {
        bubble = bubble.child(shown);
    }
    if long {
        let view = view.clone();
        bubble = bubble.child(
            div().pt_1().flex().child(
                link_button(ElementId::NamedInteger("more".into(), row as u64))
                    .mx(px(-4.))
                    .text_xs()
                    .on_click(move |_, _, cx| view.update(cx, |v, cx| v.toggle_full(key, cx)))
                    .child(if full {
                        "Show less".to_string()
                    } else {
                        format!("Show more ({} lines)", lines - PROMPT_LINES)
                    }),
            ),
        );
    }
    // the reader's words sit on the left like the rest, set apart by a
    // light fill.
    // a flex box lays out dearer than a block: only a fork control needs one.
    let message = div()
        .flex()
        .items_start()
        .when(!text.is_empty(), |m| m.child(bubble))
        .when(!text.is_empty() || fork.is_some(), |m| {
            m.child(
                div()
                    .ml_1()
                    .mt_1()
                    .flex_none()
                    .when(fork.is_some(), gpui::Styled::flex)
                    .when(!text.is_empty(), |controls| {
                        controls.child(
                            copy_button(ElementId::NamedInteger("copy".into(), row as u64), text)
                                .debug_selector(|| "user-copy".into()),
                        )
                    })
                    .children(fork),
            )
        });
    if shots.is_empty() {
        return message.group("message").into_any_element();
    }
    div()
        .group("message")
        .flex()
        .flex_col()
        .child(message)
        .child(
            div()
                .when(!text.is_empty(), gpui::Styled::mt_1p5)
                .flex()
                .flex_wrap()
                .gap_1p5()
                .children(
                    shots
                        .iter()
                        .enumerate()
                        .map(|(ix, shot)| thumbnail(row, ix, key, shot, view)),
                ),
        )
        .into_any_element()
}

/// A rounded thumbnail of a sent image, as tall as the transcript keeps
/// them whether or not it is decoded yet, so the row never moves.
pub(super) fn thumbnail(
    row: usize,
    ix: usize,
    key: Key,
    (a, image): &Shot,
    view: &Entity<SessionView>,
) -> AnyElement {
    let (w, h) = crate::images::thumb_size(a.width, a.height);
    let attachment = (*a).clone();
    let view = view.clone();
    clickable(ElementId::NamedInteger(
        format!("shot-{ix}").into(),
        row as u64,
    ))
    .debug_selector(move || format!("shot-{row}-{ix}"))
    .w(px(w))
    .h(px(h))
    .flex_none()
    .rounded(px(8.))
    .overflow_hidden()
    .border_1()
    .border_color(theme::border())
    .bg(theme::hover())
    .hover(|b| b.opacity(0.9))
    .on_click(move |_, window, cx| {
        view.update(cx, |v, cx| {
            v.preview_transcript_attachment(&attachment, key, window, cx);
        });
    })
    .children(
        image
            .clone()
            .map(|image| gpui::img(image).w(px(w - 2.)).h(px(h - 2.)).rounded(px(7.))),
    )
    .into_any_element()
}

/// An assistant message: its Markdown, drawn by the caller, and copy and
/// fork controls above it.
pub fn assistant(
    row: usize,
    text: &str,
    markdown: AnyElement,
    interrupted: bool,
    fork: Option<AnyElement>,
) -> AnyElement {
    let mut message = div().group("message").relative().child(markdown);
    if interrupted {
        message = message.child(
            div()
                .mt_2()
                .text_xs()
                .text_color(theme::faint())
                .child("Interrupted"),
        );
    }
    message
        .child(
            div()
                .absolute()
                .top(px(-22.))
                .right_0()
                .when(fork.is_some(), gpui::Styled::flex)
                .children(fork)
                .child(copy_button(
                    ElementId::NamedInteger("copy".into(), row as u64),
                    text,
                )),
        )
        .into_any_element()
}

/// An id named `name` for `value`, hashed so that drawing a row
/// allocates no string.
pub fn hashed(name: &'static str, value: impl std::hash::Hash) -> ElementId {
    use std::hash::{DefaultHasher, Hasher};
    let mut hasher = DefaultHasher::new();
    value.hash(&mut hasher);
    ElementId::NamedInteger(name.into(), hasher.finish())
}

/// The width of the column that holds a call's mark, and where its rule
/// hangs from.
pub const MARK_WIDTH: f32 = 20.;
pub const MARK_CENTER: f32 = 6.;

/// The icon of a tool: a terminal for commands, a file for reads and
/// edits, and so on.
fn tool_icon(name: &str) -> Icon {
    match name {
        "shell" | "experiment" => Icon::Terminal,
        "read_file" => Icon::FileText,
        "write_file" | "edit_file" => Icon::FilePen,
        "glob_files" => Icon::Folder,
        "grep_files" | "mcp_search" => Icon::Search,
        "subagent" => Icon::Users,
        "machines" => Icon::Server,
        "memory" | "skill" => Icon::Bookmark,
        "browser" => Icon::Globe,
        other if other == "mcp_select_tool" || other.starts_with("mcp__") => Icon::Plug,
        _ => Icon::CircleCheck,
    }
}

#[cfg(test)]
thread_local! {
    static RENDERED_MARKS: std::cell::RefCell<Option<Vec<(Icon, Icon, gpui::Hsla)>>> = const { std::cell::RefCell::new(None) };
    static JIRA_LABEL_COLORS: std::cell::RefCell<Option<Vec<gpui::Hsla>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn capture_rendered_marks() {
    RENDERED_MARKS.with(|marks| *marks.borrow_mut() = Some(Vec::new()));
}

#[cfg(test)]
pub(crate) fn take_rendered_marks() -> Vec<(Icon, Icon, gpui::Hsla)> {
    RENDERED_MARKS.with(|marks| marks.borrow_mut().take().unwrap_or_default())
}

#[cfg(test)]
pub(crate) fn capture_jira_label_colors() {
    JIRA_LABEL_COLORS.with(|colors| *colors.borrow_mut() = Some(Vec::new()));
}

#[cfg(test)]
pub(crate) fn take_jira_label_colors() -> Vec<gpui::Hsla> {
    JIRA_LABEL_COLORS.with(|colors| colors.borrow_mut().take().unwrap_or_default())
}

#[cfg(test)]
fn record_jira_label_color(color: gpui::Rgba) {
    JIRA_LABEL_COLORS.with(|colors| {
        if let Some(colors) = colors.borrow_mut().as_mut() {
            colors.push(color.into());
        }
    });
}

/// A call's icon before its text: faint once it ran, a spinner while it
/// runs, red when it failed.
fn mark(status: &Status, icon: Icon) -> Svg {
    #[cfg(test)]
    let requested = icon;
    let (icon, color) = match status {
        Status::Done | Status::Background(_) | Status::Skipped => (icon, theme::faint()),
        Status::Running => (Icon::Loader, theme::accent()),
        Status::Failed(_) => (icon, theme::danger()),
    };
    #[cfg(test)]
    RENDERED_MARKS.with(|marks| {
        if let Some(marks) = marks.borrow_mut().as_mut() {
            marks.push((requested, icon, color.into()));
        }
    });
    // the icon fills the mark's column itself: a wrapper would cost a
    // layout node on every call line.
    icons::icon(icon, MARK_ICON, color).mr(px(MARK_WIDTH - MARK_ICON))
}

/// The size of a call's mark.
const MARK_ICON: f32 = 14.;

/// A disclosure mark after a line's text, as macOS lists show it.
pub fn disclosure(open: bool) -> Svg {
    icons::icon(Icon::chevron(open), 12., theme::faint()).ml_1p5()
}

/// The quiet file-location style shared by reads and completed changes.
fn file_path(hint: String, color: gpui::Rgba) -> Div {
    div()
        .flex()
        .min_w_0()
        .truncate()
        .font_family(theme::MONO)
        .font_weight(FontWeight::NORMAL)
        .text_xs()
        .text_color(color)
        .debug_selector(|| "file-path".into())
        .child(PathText::new(hint).directory_color(theme::faint()))
}

/// What a call did in words: the verb, then its argument, a command in
/// mono and other arguments in the text face.
fn call_text(name: &str, verb: &str, hint: String, color: gpui::Rgba) -> Div {
    let file_location = name == "read_file" && !hint.is_empty();
    let label = div()
        .flex()
        .items_center()
        .min_w_0()
        .text_color(color)
        .when(!file_location, |label| {
            label.child(div().flex_none().child(verb.to_string()))
        });
    if hint.is_empty() {
        return label;
    }
    let arg = div()
        .when(!file_location, gpui::Styled::ml_1)
        .min_w_0()
        .truncate();
    let arg = if matches!(name, "edit_file" | "write_file" | "read_file") {
        file_path(hint, color).when(!file_location, gpui::Styled::ml_1)
    } else if name == "memory" {
        // a fact reads as the model wrote it: its code in mono on a fill.
        arg.child(crate::markdown::render_text(&crate::markdown::inline(
            &hint,
        )))
    } else {
        arg.child(hint)
    };
    let arg = if name == "shell" {
        arg.font_family(theme::MONO).text_xs()
    } else {
        arg
    };
    label.child(arg)
}

/// Commands lead with their preview, not a generic action. The original stays in
/// the expanded body and remains the source for quoting.
fn activity_text(tool: &ToolCallItem, cwd: &str, color: gpui::Rgba) -> Div {
    if tool.call.name == "ask" {
        return div()
            .flex()
            .items_center()
            .min_w_0()
            .text_color(color)
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .child(tools::display_hint_in(tool, cwd)),
            )
            .when(tools::ask_count(&tool.call) > 1, |row| {
                row.child(
                    div()
                        .ml_2()
                        .flex_none()
                        .text_xs()
                        .text_color(theme::faint())
                        .child(format!("+{}", tools::ask_count(&tool.call) - 1)),
                )
            });
    }
    if matches!(tool.call.name.as_str(), "shell" | "experiment") {
        let (action, host) = tools::shell_action(&tool.call);
        let labeled = !action.is_empty() && host.is_none();
        return div()
            .flex()
            .items_center()
            .min_w_0()
            .text_color(color)
            .when(labeled, |row| row.child(shell_action(&tool.call)))
            .child(
                div()
                    .when(labeled, gpui::Styled::ml_2)
                    .min_w_0()
                    .truncate()
                    .font_family(theme::MONO)
                    .text_xs()
                    .text_color(theme::faint())
                    .debug_selector(|| "activity-command-preview".into())
                    .child(tools::shell_hint(&tool.call)),
            )
            .children(host.map(|host| {
                div()
                    .ml_2()
                    .flex_shrink_0()
                    .max_w(relative(0.65))
                    .min_w_0()
                    .truncate()
                    .debug_selector(|| "activity-shell-host".into())
                    .child(format!("on {host}"))
            }));
    }
    if let Some(text) = memory_detail::forgotten_text(tool) {
        return call_text("memory", "Removed memory", text.to_string(), color);
    }
    call_text(
        &tool.call.name,
        tools::call_verb(&tool.call, tool.result.as_ref()),
        tools::display_hint_in(tool, cwd),
        color,
    )
}

fn note_label(
    key: Key,
    tool: &ToolCallItem,
    color: gpui::Rgba,
    machine: &str,
    view: &Entity<SessionView>,
) -> Option<AnyElement> {
    if tool.call.name != "session_send" {
        return None;
    }
    let [recipient] = tool
        .call
        .arguments
        .get("recipients")?
        .as_array()?
        .as_slice()
    else {
        return None;
    };
    let session = recipient
        .get("session")?
        .as_str()
        .filter(|id| !id.is_empty())?;
    let machine = recipient
        .get("machine")
        .and_then(serde_json::Value::as_str)
        .filter(|machine| !machine.is_empty())
        .unwrap_or(machine);
    Some(
        div()
            .flex()
            .items_center()
            .flex_1()
            .min_w_0()
            .debug_selector(|| "activity-title".into())
            .child(div().flex_none().text_color(color).child(format!(
                "{} session",
                tools::call_verb(&tool.call, tool.result.as_ref())
            )))
            .child(session_link(
                key,
                view,
                machine.to_string(),
                session.to_string(),
                String::new(),
            ))
            .into_any_element(),
    )
}

fn activity_label(
    key: Key,
    tool: &ToolCallItem,
    cwd: &str,
    (color, expanded): (gpui::Rgba, bool),
    machine: &str,
    view: &Entity<SessionView>,
) -> AnyElement {
    if let Some(child) = &tool.child {
        let machine = if child.machine.is_empty() {
            machine.to_string()
        } else {
            child.machine.clone()
        };
        let task = tool
            .call
            .arguments
            .get("task")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default();
        return div()
            .flex()
            .items_center()
            .flex_1()
            .min_w_0()
            .debug_selector(|| "activity-title".into())
            .child(div().flex_none().text_color(color).child("Agent"))
            .child(session_link(
                key,
                view,
                machine,
                child.session.clone(),
                task.to_string(),
            ))
            .when(!task.trim().is_empty(), |label| {
                label.child(
                    div()
                        .ml_1()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .overflow_hidden()
                        .text_color(color)
                        .debug_selector(|| "activity-child-task".into())
                        .child(path::PathText::plain(format!(
                            "to {}",
                            task.split_whitespace().collect::<Vec<_>>().join(" ")
                        ))),
                )
            })
            .into_any_element();
    }
    if let Some(label) = note_label(key, tool, color, machine, view) {
        return label;
    }
    let text = if expanded && memory_detail::forgotten_text(tool).is_some() {
        call_text("memory", "Removed memory", String::new(), color)
    } else {
        activity_text(tool, cwd, color)
    };
    let label = text.flex_1().debug_selector(|| "activity-title".into());
    if tool.call.name != "read_file" {
        return label.into_any_element();
    }
    let Some(path) = tool
        .call
        .arguments
        .get("path")
        .and_then(|path| path.as_str())
    else {
        return label.into_any_element();
    };
    let path = path.to_owned();
    let keyboard_path = path.clone();
    let line = tool
        .call
        .arguments
        .get("start_line")
        .and_then(serde_json::Value::as_u64)
        .and_then(|line| usize::try_from(line).ok())
        .unwrap_or(1);
    let click = view.clone();
    let keyboard = view.clone();
    clickable(hashed("read-open", key))
        .debug_selector(|| "read-open-editor".into())
        .flex_1()
        .min_w_0()
        .focusable()
        .tab_index(0)
        .focus(|label| label.bg(theme::hover()))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            click.update(cx, |view, cx| view.open_read_file(key, &path, line, cx));
        })
        .on_key_down(move |event, _, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                keyboard.update(cx, |view, cx| {
                    view.open_read_file(key, &keyboard_path, line, cx);
                });
            }
        })
        .child(label)
        .into_any_element()
}

// the action stays visible while a remote host yields to the trailing status.
fn shell_action(call: &ev_protocol::ToolCall) -> AnyElement {
    let action = div()
        .flex_none()
        .debug_selector(|| "activity-shell-action".into());
    match tools::shell_action(call) {
        (verb, None) => action.child(verb).into_any_element(),
        (verb, Some(host)) => div()
            .flex()
            .flex_shrink_0()
            .max_w(relative(0.65))
            .min_w_0()
            .child(action.child(verb))
            .child(
                div()
                    .ml_1()
                    .min_w_0()
                    .truncate()
                    .debug_selector(|| "activity-shell-host".into())
                    .child(host.to_string()),
            )
            .into_any_element(),
    }
}

/// Quiet facts after a call's text, such as `+12 -3`: small, and in the
/// colors of a diff for changed lines.
fn details(details: Vec<(String, Tone)>) -> Option<Div> {
    if details.is_empty() {
        return None;
    }
    let mut row = div()
        .ml_2()
        .flex_none()
        .flex()
        .items_center()
        .gap_1()
        .text_xs();
    for (text, tone) in details {
        let color = match tone {
            Tone::Faint => theme::faint(),
            Tone::Added => theme::added(),
            Tone::Removed => theme::removed(),
        };
        row = row.child(div().text_color(color).child(text));
    }
    Some(row)
}

/// A call's line: its mark, what it did, and the disclosure, with how it
/// ended at the right when that is worth saying.
fn call_line(id: ElementId) -> Stateful<Div> {
    clickable(id)
        .flex()
        .items_center()
        .h(px(24.))
        .px_1()
        .mx(px(-4.))
        .rounded_md()
        .text_size(px(theme::ACTIVITY_TEXT))
        .hover(|line| line.bg(theme::hover()))
}

/// What a reader opened of a call: its output, and all of it.
#[derive(Debug, Clone)]
pub struct Shown {
    pub expanded: bool,
    pub full: bool,
    /// The call's child shows in place, in the rows under it, instead of
    /// its output.
    pub inline: bool,
    /// What the call's running child does now, as a verb and its
    /// argument, while the child is folded.
    pub live: Option<(String, String)>,
}

/// Display-only facts and their independent original-output disclosure.
pub enum Listing<'a> {
    Mcp {
        preview: &'a tools::mcp::Preview,
        sections: [bool; 3],
    },
    Program {
        source: bool,
    },
    /// A coordination call's readable summary; the full view is its output.
    Coordination {
        summary: &'a str,
    },
    Sessions {
        result: &'a tools::SessionResult,
        raw: bool,
    },
    Machines {
        rows: &'a [tools::Machine],
        raw: bool,
    },
    Browser {
        snapshot: &'a tools::BrowserSnapshot,
        raw: bool,
    },
    Memory {
        raw: bool,
    },
}

impl Listing<'_> {
    fn body(
        self,
        key: Key,
        tool: &ToolCallItem,
        row: usize,
        full: bool,
        view: &Entity<SessionView>,
        body: &Body,
    ) -> (Div, bool) {
        match self {
            Listing::Mcp { preview, sections } => {
                (mcp::body(key, preview, sections, view, body), false)
            }
            Listing::Program { .. } | Listing::Coordination { .. } => (div(), false),
            Listing::Machines { rows, raw } => (machine_body(key, rows, raw, view), raw),
            Listing::Browser { snapshot, raw } => (browser::body(key, snapshot, raw, view), raw),
            Listing::Sessions { result, raw } => {
                (sessions::body(key, result, full, raw, view), raw)
            }
            Listing::Memory { raw } => (memory_detail::body(tool, key, row, full, raw, view), raw),
        }
    }
}

/// A coordination call's summary, with the footer that shows its output.
fn coordination(
    summary: &str,
    row: usize,
    show_all: impl Fn(&mut gpui::Window, &mut gpui::App) + 'static,
) -> Div {
    div()
        .ml(px(DISCLOSURE_WIDTH + MARK_WIDTH))
        .my_1()
        .pl_3()
        .border_l_1()
        .border_color(theme::border())
        .text_size(px(theme::ACTIVITY_TEXT))
        .text_color(theme::muted())
        .child(crate::selection::plain(summary.to_owned()))
        .child(output_footer(row, false, show_all))
}

pub fn tool(
    row: usize,
    key: Key,
    tool: &ToolCallItem,
    (status, body, listing, shown): (&Status, &Body, Option<Listing<'_>>, Shown),
    (machine, cwd): (&str, &str),
    view: &Entity<SessionView>,
) -> AnyElement {
    if let Body::Program(program) = body {
        let source = matches!(listing, Some(Listing::Program { source: true }));
        return program::card(row, key, tool, program, (status, &shown, source), view);
    }
    if tool.call.name == "skill"
        && !matches!(status, Status::Failed(_))
        && let Some((location, resource)) = tools::skill_target(&tool.call)
    {
        return skill_tool(key, tool, status, location, resource, view);
    }
    if let Body::Diff(diff) = body
        && tools::changed_file(tool).is_some()
    {
        return change::card(row, key, tool, diff, (status, &shown), cwd, view);
    }
    let mcp_preview = match &listing {
        Some(Listing::Mcp { preview, .. }) => Some(*preview),
        _ => None,
    };
    let expanded = shown.expanded;
    let toggle = view.clone();
    let color = match status {
        Status::Failed(_) => theme::danger(),
        _ => theme::muted(),
    };
    let result = tool.result.as_ref();
    let mut line = call_line(ElementId::NamedInteger("tool".into(), row as u64))
        .debug_selector(move || format!("activity-tool-{}-{}", key.entry, key.item))
        .on_click(move |_, _, cx| toggle.update(cx, |v, cx| v.toggle(key, cx)))
        .child(chevron(expanded))
        .when(tool.call.name != "ask", |line| {
            line.child(mark(status, tool_icon(&tool.call.name)))
        })
        .when(tool.call.name == "ask", |line| {
            line.child(div().w(px(MARK_WIDTH)).flex_none())
        })
        .child(
            if let Some(label) = tools::mcp::issue_label(&tool.call, mcp_preview) {
                #[cfg(test)]
                record_jira_label_color(color);
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(color)
                    .debug_selector(|| "jira-activity-label".into())
                    .child(label)
                    .into_any_element()
            } else {
                activity_label(key, tool, cwd, (color, expanded), machine, view)
            },
        )
        .children(details(tools::details(&tool.call, result)));
    if tool.call.name == "skill" {
        let id = tool.call.id.clone();
        line = line.debug_selector(move || format!("skill-call-{id}"));
    }
    line = live_hint(line, &shown);
    line = line.children(timing(tools::timing::completed(result)));
    if tool.call.name == "ask" && *status == Status::Skipped {
        line = line.child(
            div()
                .ml_3()
                .flex_none()
                .text_xs()
                .text_color(theme::faint())
                .debug_selector(|| "activity-status".into())
                .child("Skipped · new message"),
        );
    } else {
        line = tool_status(line, status);
    }
    // the card's id keeps its output's selection to this call. a folded
    // card holds only its line: a block lays that out cheaper than a
    // flex column.
    let mut card = div().id(hashed("selection-item", key)).child(line);
    if expanded && !shown.inline {
        card = card.flex().flex_col().children(experiment_body(&tool.call));
        let more = view.clone();
        let show_all = move |_: &mut gpui::Window, cx: &mut gpui::App| {
            more.update(cx, |v, cx| v.toggle_full(key, cx));
        };
        card = if let Some(Listing::Coordination { summary }) = listing {
            if shown.full {
                card.child(expanded_body(body, row, true, show_all))
            } else {
                card.child(coordination(summary, row, show_all))
            }
        } else if let Some(listing) = listing {
            let (summary, raw) = listing.body(key, tool, row, shown.full, view, body);
            card.child(summary).when(raw, |card| {
                card.child(expanded_body(body, row, shown.full, show_all))
            })
        } else {
            card.child(expanded_body(body, row, shown.full, show_all))
        };
        if tools::is_mcp(&tool.call) {
            card = card.child(mcp_copy_controls(key, result.is_some(), view));
        }
    }
    card.into_any_element()
}

fn live_hint(mut line: gpui::Stateful<Div>, shown: &Shown) -> gpui::Stateful<Div> {
    if let Some((verb, hint)) = &shown.live {
        line = line.child(
            div()
                .ml_2()
                .flex_none()
                .max_w(px(260.))
                .truncate()
                .text_color(theme::faint())
                .child(format!("{verb} {hint}").trim_end().to_string()),
        );
    }
    line
}

fn experiment_body(call: &ev_protocol::ToolCall) -> Option<Div> {
    experiment_metadata(call).map(|text| {
        div()
            .ml(px(DISCLOSURE_WIDTH + MARK_WIDTH))
            .text_xs()
            .text_color(theme::muted())
            .child(crate::selection::plain(text))
    })
}

/// experiment evidence belongs with expanded output, not the command preview.
pub(crate) fn experiment_metadata(call: &ev_protocol::ToolCall) -> Option<String> {
    if call.name != "experiment" {
        return None;
    }
    let hypothesis = call
        .arguments
        .get("hypothesis")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let expected = call
        .arguments
        .get("expected")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    Some(format!("Hypothesis: {hypothesis}\nExpected: {expected}"))
}

fn tool_status(mut line: Stateful<Div>, status: &Status) -> Stateful<Div> {
    let detail = match status {
        Status::Failed(why) => Some(div().text_color(theme::danger()).child(why.clone())),
        Status::Background(_) | Status::Skipped => {
            Some(div().text_color(theme::faint()).child(status.label()))
        }
        Status::Running | Status::Done => None,
    };
    if let Some(detail) = detail {
        line = line.child(
            div()
                .ml_3()
                .flex_none()
                .text_xs()
                .debug_selector(|| "activity-status".into())
                .child(detail),
        );
    }
    line
}

/// Compact host facts stay in the transcript's type and palette; the original
/// listing is a separate disclosure, not an uncapped replacement for the facts.
fn machine_body(
    key: Key,
    machines: &[tools::Machine],
    raw: bool,
    view: &Entity<SessionView>,
) -> Div {
    let (toggle, keyboard) = (view.clone(), view.clone());
    div()
        .ml(px(DISCLOSURE_WIDTH + MARK_WIDTH))
        .py_1()
        .flex()
        .flex_col()
        .gap_1()
        .children(machines.iter().enumerate().map(|(index, machine)| {
            div()
                .id(ElementId::NamedInteger("machine".into(), index as u64))
                .py_1()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .id("name")
                                .debug_selector(move || format!("activity-machine-name-{index}"))
                                .min_w_0()
                                .truncate()
                                .text_size(px(theme::SMALL))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme::text())
                                .child(crate::selection::plain(machine.name.clone())),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(theme::muted())
                                .child(machine.platform.clone()),
                        ),
                )
                .child(
                    div()
                        .id("summary")
                        .debug_selector(move || format!("activity-machine-summary-{index}"))
                        .text_xs()
                        .text_color(theme::muted())
                        .child(crate::selection::plain(machine.summary.clone())),
                )
        }))
        .child(
            div().flex().child(
                link_button(hashed("machine-raw", key))
                    .debug_selector(move || format!("activity-raw-{}-{}", key.entry, key.item))
                    .ml(px(-4.))
                    .flex()
                    .items_center()
                    .text_xs()
                    .text_color(theme::faint())
                    .focusable()
                    .tab_index(0)
                    .on_key_down(move |event, _, cx| {
                        if setup_toggle_key(&event.keystroke.key) {
                            cx.stop_propagation();
                            keyboard.update(cx, |v, cx| v.toggle_raw(key, cx));
                        }
                    })
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        toggle.update(cx, |v, cx| v.toggle_raw(key, cx));
                    })
                    .child(chevron(raw))
                    .child("Raw output"),
            ),
        )
}

// successful skill calls navigate to the source rather than expanding a copy.
fn skill_tool(
    key: Key,
    tool: &ToolCallItem,
    status: &Status,
    location: &str,
    resource: &str,
    view: &Entity<SessionView>,
) -> AnyElement {
    let (location, resource) = (location.to_string(), resource.to_string());
    let keyboard = (location.clone(), resource.clone());
    let (click, focus) = (view.clone(), view.clone());
    let id = tool.call.id.clone();
    let name = link_button(hashed("skill-file", key))
        .min_w_0()
        .truncate()
        .focusable()
        .tab_index(0)
        .debug_selector(move || format!("skill-call-{id}"))
        .on_click(move |_, _, cx| {
            click.update(cx, |v, cx| v.open_skill_file(key, &location, &resource, cx));
        })
        .on_key_down(move |event, _, cx| {
            if setup_toggle_key(&event.keystroke.key) {
                cx.stop_propagation();
                focus.update(cx, |v, cx| {
                    v.open_skill_file(key, &keyboard.0, &keyboard.1, cx);
                });
            }
        })
        .child(tools::display_hint(tool));
    div()
        .flex()
        .items_center()
        .h(px(24.))
        .text_size(px(theme::ACTIVITY_TEXT))
        .text_color(theme::muted())
        .pl(px(DISCLOSURE_WIDTH))
        .child(mark(status, Icon::Bookmark))
        .child(
            div()
                .flex_none()
                .child(tools::call_verb(&tool.call, tool.result.as_ref()).to_string()),
        )
        .child(name)
        .children(timing(tools::timing::completed(tool.result.as_ref())))
        .into_any_element()
}

// resolve originals only on demand; previews must not retain full payload copies.
fn mcp_copy_controls(key: Key, has_result: bool, view: &Entity<SessionView>) -> Div {
    div()
        .ml(px(MARK_WIDTH))
        .flex()
        .flex_col()
        .items_start()
        .children(
            [
                (true, "Copy original arguments"),
                (false, "Copy original result"),
            ]
            .into_iter()
            .filter(|(arguments, _)| *arguments || has_result)
            .map(|(arguments, label)| {
                let view = view.clone();
                link_button(hashed("mcp-copy-original", (key, arguments)))
                    .text_xs()
                    .focusable()
                    .tab_index(0)
                    .on_key_down({
                        let view = view.clone();
                        move |event, _, cx| {
                            if setup_toggle_key(&event.keystroke.key) {
                                cx.stop_propagation();
                                view.update(cx, |v, cx| v.copy_mcp_original(key, arguments, cx));
                            }
                        }
                    })
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        view.update(cx, |v, cx| v.copy_mcp_original(key, arguments, cx));
                    })
                    .child(label)
            }),
        )
}

/// A shell call that ran tests: a flask, red when any failed, and how
/// many ran; its files show in the rows under it while `open`.
pub fn tests(
    row: usize,
    key: Key,
    tool: &ToolCallItem,
    tests: &Tests,
    open: bool,
    view: &Entity<SessionView>,
) -> AnyElement {
    let toggle = view.clone();
    let failed = tests.failed > 0;
    let color = if failed {
        theme::danger()
    } else {
        theme::faint()
    };
    let ran = format!("Ran {}", tools::count_tests(tests.total, 0));
    call_line(ElementId::NamedInteger("tool".into(), row as u64))
        .on_click(move |_, _, cx| toggle.update(cx, |v, cx| v.toggle(key, cx)))
        .child(chevron(open))
        .child(
            div()
                .w(px(MARK_WIDTH))
                .flex_none()
                .flex()
                .items_center()
                .child(icons::icon(Icon::FlaskConical, 14., color)),
        )
        .child(
            div()
                .flex_none()
                .text_color(theme::muted())
                .debug_selector(|| "activity-title".into())
                .child(ran),
        )
        .when(failed, |line| {
            line.child(
                div()
                    .flex_none()
                    .text_color(theme::danger())
                    .child(format!(", {} failed", tests.failed)),
            )
        })
        .child(
            div()
                .ml_2()
                .min_w_0()
                .truncate()
                .font_family(theme::MONO)
                .text_xs()
                .text_color(theme::faint())
                .child(tools::hint(&tool.call)),
        )
        .children(details(tools::details(&tool.call, tool.result.as_ref())))
        .into_any_element()
}

/// A row under a call, hung from a thin rule under its mark.
pub fn hang(body: impl IntoElement) -> AnyElement {
    border::single(
        div()
            .debug_selector(|| "test-content".into())
            .ml(px(DISCLOSURE_WIDTH + MARK_CENTER))
            .pl(px(MARK_WIDTH - MARK_CENTER - 1.))
            .border_l_1()
            .border_color(theme::border())
            .child(body),
    )
    .into_any_element()
}

/// The width of the column that holds a test row's icon.
const TEST_MARK: f32 = 18.;

type Toggle = Box<dyn Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static>;

/// A line of a test run that opens and folds.
fn test_line(id: ElementId, toggle: Option<Toggle>) -> Stateful<Div> {
    let line = div()
        .id(id)
        .flex()
        .items_center()
        .h(px(22.))
        .px_1()
        .mx(px(-4.))
        .rounded_md()
        .text_size(px(theme::SMALL));
    match toggle {
        Some(toggle) => line
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .hover(|line| line.bg(theme::hover()))
            .on_click(toggle),
        None => line,
    }
}

// rows that do not open keep the slot as padding, not a spacer node.
fn disclosure_slot(line: Stateful<Div>, opens: bool, open: bool) -> Stateful<Div> {
    if opens {
        line.child(chevron(open))
    } else {
        line.pl(px(4. + DISCLOSURE_WIDTH))
    }
}

fn test_mark(icon: Icon, color: gpui::Rgba) -> Div {
    div()
        .w(px(TEST_MARK))
        .flex_none()
        .flex()
        .items_center()
        .child(icons::icon(icon, 13., color))
}

/// A file of a test run and how many of its tests ran and failed: faint
/// when all passed, red when any failed.
pub fn test_file(
    row: usize,
    file: &TestFile,
    cwd: &str,
    open: bool,
    toggle: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let color = if file.failed {
        theme::danger()
    } else {
        theme::faint()
    };
    let opens = !file.cases.is_empty();
    let line = disclosure_slot(
        test_line(
            ElementId::NamedInteger("test".into(), row as u64),
            opens.then(|| Box::new(toggle) as Toggle),
        ),
        opens,
        open,
    )
    .text_color(color)
    .child(test_mark(Icon::FileCode, color))
    .child(
        div()
            .min_w_0()
            .truncate()
            .child(test_file_label(&file.name, file.is_path, cwd)),
    )
    .child(div().flex_none().child(format!(", {}", file.summary)));
    line.into_any_element()
}

// test headings can also be Go import paths or test binary names.
fn test_file_label(name: &str, is_path: bool, cwd: &str) -> String {
    if is_path {
        crate::inspector::workspace_path(name, cwd)
    } else {
        name.to_string()
    }
}

/// A case of a test run: a faint check when it passed, a red cross when
/// it failed; open, it shows why.
pub fn test_case(
    row: usize,
    case: &TestCase,
    open: bool,
    toggle: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let (icon, icon_color, color) = match case.status {
        CaseStatus::Pass => (Icon::Check, theme::faint(), theme::muted()),
        CaseStatus::Fail => (Icon::X, theme::danger(), theme::danger()),
        CaseStatus::Skip => (Icon::Circle, theme::faint(), theme::faint()),
    };
    let mut line = disclosure_slot(
        test_line(
            ElementId::NamedInteger("test".into(), row as u64),
            case.opens().then(|| Box::new(toggle) as Toggle),
        ),
        case.opens(),
        open,
    )
    .child(test_mark(icon, icon_color))
    .child(
        div()
            .min_w_0()
            .truncate()
            .text_color(color)
            .child(case.name.clone()),
    );
    if case.status == CaseStatus::Skip {
        line = line.child(
            div()
                .ml_2()
                .flex_none()
                .text_xs()
                .text_color(theme::faint())
                .child("skipped"),
        );
    }
    if let Some(duration) = &case.duration {
        line = line.child(
            div()
                .ml_2()
                .flex_none()
                .text_xs()
                .text_color(theme::faint())
                .child(duration.clone()),
        );
    }
    let card = div().pl(px(TEST_MARK)).flex().flex_col().child(line);
    if !open {
        return card.into_any_element();
    }
    let mut block = div()
        .max_w_full()
        .flex()
        .flex_col()
        .rounded(px(8.))
        .overflow_hidden()
        .bg(theme::code_bg());
    if !case.message.is_empty() {
        block = block.child(output_block(
            "case-message",
            cap(&case.message),
            theme::code(),
        ));
    }
    if !case.location.is_empty() {
        let location = output_block("case-location", case.location.clone(), theme::faint())
            .when(!case.message.is_empty(), |b| {
                b.border_t_1().border_color(theme::border())
            });
        block = block.child(location);
    }
    card.child(div().pl(px(TEST_MARK)).pt_0p5().pb_1().flex().child(block))
        .into_any_element()
}

/// the goal shares the title edge; steps use one level of nested indentation.
pub fn plan(
    row: usize,
    key: Key,
    plan: &Plan,
    open: bool,
    steps: &dyn Fn(usize, Div) -> AnyElement,
    view: &Entity<SessionView>,
) -> AnyElement {
    let view = view.clone();
    let line = call_line(ElementId::NamedInteger("plan".into(), row as u64))
        .on_click(move |_, _, cx| view.update(cx, |v, cx| v.toggle_plan(key, cx)))
        .child(chevron(open))
        .child(mark(&Status::Done, Icon::ListChecks))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(theme::text())
                .debug_selector(|| "activity-title".into())
                .child(plan.title.clone()),
        )
        .child(
            div()
                .ml_2()
                .flex_none()
                .text_xs()
                .text_color(theme::faint())
                .child(format!("{} of {} done", plan.done(), plan.steps.len())),
        );
    let card = div().flex().flex_col().child(line);
    if !open {
        return card.into_any_element();
    }
    let goal = (!plan.goal.is_empty()).then(|| {
        div()
            .pl(px(DISCLOSURE_WIDTH + MARK_WIDTH))
            .pb_1()
            .text_xs()
            .text_color(theme::faint())
            .child(plan.goal.clone())
    });
    card.children(goal)
        .child(
            div()
                .pl(px(DISCLOSURE_WIDTH + MARK_WIDTH))
                .flex()
                .flex_col()
                .children(
                    plan.steps
                        .iter()
                        .enumerate()
                        .map(|(i, step)| steps(i, plan_step(step))),
                ),
        )
        .into_any_element()
}

/// One step of a plan: a check when done, faint; a spinner in the accent
/// while in progress; an empty circle while pending.
pub fn plan_step(step: &Step) -> Div {
    let (icon, icon_color, text_color) = match step.status.as_str() {
        STEP_DONE => (Icon::CircleCheck, theme::faint(), theme::faint()),
        STEP_IN_PROGRESS => (Icon::Loader, theme::accent(), theme::text()),
        _ => (Icon::Circle, theme::faint(), theme::muted()),
    };
    div()
        .flex()
        .items_start()
        .py(px(3.))
        .text_size(px(theme::SMALL))
        .child(
            div()
                .w(px(MARK_WIDTH))
                .h(px(20.))
                .flex_none()
                .flex()
                .items_center()
                .child(icons::icon(icon, 13., icon_color)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .debug_selector(|| "plan-step-text".into())
                .text_color(text_color)
                .child(step.text.clone()),
        )
}

/// A run of calls between two messages, shown as one line until opened.
pub fn run(
    row: usize,
    key: Key,
    calls: &[&ToolCallItem],
    cwd: &str,
    open: bool,
    (running, failed): (bool, usize),
    view: &Entity<SessionView>,
) -> AnyElement {
    run_group(row, key, calls, cwd, open, (running, failed), None, view)
}

/// activity and legacy run consumers share the same summary presentation.
#[allow(clippy::too_many_arguments)]
pub fn activity(
    row: usize,
    key: Key,
    calls: &[&ToolCallItem],
    cwd: &str,
    open: bool,
    status: (bool, usize),
    thinking: usize,
    view: &Entity<SessionView>,
) -> AnyElement {
    run_group(row, key, calls, cwd, open, status, Some(thinking), view)
}

#[allow(clippy::too_many_arguments)]
fn run_group(
    row: usize,
    key: Key,
    calls: &[&ToolCallItem],
    cwd: &str,
    open: bool,
    (running, failed): (bool, usize),
    thinking: Option<usize>,
    view: &Entity<SessionView>,
) -> AnyElement {
    let view = view.clone();
    let status = if running {
        Status::Running
    } else if thinking.is_some() && failed > 0 {
        Status::Failed(String::new())
    } else {
        run_status(calls, false)
    };
    // aggregate activity can stay live for thinking or an earlier process.
    let last = calls
        .last()
        .filter(|call| running && (thinking.is_none() || call.result.is_none()));
    let line = call_line(ElementId::NamedInteger(
        if thinking.is_some() {
            "activity"
        } else {
            "run"
        }
        .into(),
        row as u64,
    ))
    .when(thinking.is_some(), |line| {
        line.debug_selector(|| "activity-group-toggle".into())
    })
    .when(thinking.is_none(), |line| {
        line.debug_selector(|| "run-group-toggle".into())
    })
    .on_click(move |_, _, cx| {
        view.update(cx, |v, cx| {
            if thinking.is_some() {
                v.toggle_activity(key, cx);
            } else {
                v.toggle_run(key, cx);
            }
        });
    })
    .child(chevron(open))
    .child(mark(&status, Icon::ChartGantt))
    .child(
        div()
            .flex_none()
            .text_color(theme::muted())
            .debug_selector(|| "activity-title".into())
            .child(run_summary::group_label(calls, thinking)),
    );
    let line = line.when(
        !calls.is_empty() && thinking.is_some_and(|n| n > 0),
        |line| {
            line.child(
                div()
                    .ml_2()
                    .text_color(theme::faint())
                    .text_xs()
                    .debug_selector(|| "activity-thinking-count".into())
                    .child(tools::plural(thinking.unwrap(), "thought", "thoughts")),
            )
        },
    );
    let line = if let Some(call) = last {
        line.child(
            div()
                .ml_2()
                .min_w_0()
                .debug_selector(|| "activity-command-preview".into())
                .child(activity_text(call, cwd, theme::faint())),
        )
    } else {
        line.child(
            div()
                .ml_2()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(theme::faint())
                .text_xs()
                .child(if calls.is_empty() {
                    String::new()
                } else {
                    run_summary::tally(calls)
                }),
        )
        .children(tests_tally(calls))
    };
    line.when(failed > 0, |line| {
        line.child(
            div()
                .ml_2()
                .flex_none()
                .text_xs()
                .text_color(theme::danger())
                .child(format!("{} failed", tools::plural(failed, "call", "calls"))),
        )
    })
    .children(details(sums(calls)))
    .children(timing(tools::timing::group(calls)))
    .into_any_element()
}

/// layout follows all metadata displayed by the shared group header.
pub(crate) fn run_summary_shape(calls: &[&ToolCallItem]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hash = std::hash::DefaultHasher::new();
    run_summary::label(calls).hash(&mut hash);
    run_summary::tally(calls).hash(&mut hash);
    tools::run_changes(calls).hash(&mut hash);
    tools::run_tests(calls).hash(&mut hash);
    tools::timing::group(calls).hash(&mut hash);
    hash.finish()
}

fn timing(text: Option<String>) -> Option<Div> {
    text.map(|text| {
        div()
            .debug_selector(|| "activity-timing".into())
            .flex_none()
            .ml_2()
            .text_xs()
            .text_color(theme::faint())
            .child(text)
    })
}

/// A self-contained test tally, with test failures distinct from failed calls.
fn tests_tally(calls: &[&ToolCallItem]) -> Option<Div> {
    let (tests, failed) = tools::run_tests(calls)?;
    let ran = format!("Ran {}", tools::count_tests(tests, 0));
    Some(
        div()
            .ml_2()
            .flex_none()
            .flex()
            .text_size(px(theme::ACTIVITY_TEXT))
            .text_color(theme::muted())
            .child(ran)
            .when(failed > 0, |d| {
                d.child(
                    div()
                        .text_color(theme::danger())
                        .child(format!(", {failed} failed")),
                )
            }),
    )
}

/// Fails a run when a call errs or stops, or when its last shell call
/// exits non-zero: earlier exits, such as tests run before a fix, are
/// part of the work.
fn run_status(calls: &[&ToolCallItem], running: bool) -> Status {
    let erred = calls
        .iter()
        .any(|c| c.result.as_ref().is_some_and(|r| r.failed || r.interrupted));
    let ended_failing = calls
        .iter()
        .rev()
        .find(|c| c.call.name == "shell")
        .is_some_and(|c| matches!(tools::status(&c.call, c.result.as_ref()), Status::Failed(_)));
    let last = calls.last().filter(|_| running);
    match (last, erred || ended_failing) {
        (Some(_), _) => Status::Running,
        (None, true) => Status::Failed(String::new()),
        (None, false) => Status::Done,
    }
}

/// The lines a run added and removed, as diff colors show them.
fn sums(calls: &[&ToolCallItem]) -> Vec<(String, Tone)> {
    let (added, removed) = tools::run_changes(calls);
    [(added, "+", Tone::Added), (removed, "-", Tone::Removed)]
        .into_iter()
        .filter(|(n, ..)| *n > 0)
        .map(|(n, sign, tone)| (format!("{sign}{n}"), tone))
        .collect()
}

fn session_link(
    key: Key,
    view: &Entity<SessionView>,
    machine: String,
    session: String,
    task: String,
) -> impl IntoElement {
    let name = crate::session::short(&session).to_string();
    let identity = format!("{machine} · {session}");
    let keyboard = view.clone();
    let keyboard_machine = machine.clone();
    let keyboard_session = session.clone();
    let mouse = view.clone();
    clickable(hashed("child-name", key))
        .debug_selector(|| "activity-child-name".into())
        .ml_1()
        .flex_none()
        .tooltip(move |_, cx| {
            cx.new(|_| ChildTip {
                identity: identity.clone(),
                task: task.clone(),
            })
            .into()
        })
        .rounded_md()
        .text_color(theme::link())
        .hover(|link| link.bg(theme::selected()))
        .focusable()
        .tab_index(0)
        .focus(|link| link.bg(theme::selected()))
        .on_key_down(move |event, _, cx| {
            if setup_toggle_key(&event.keystroke.key) {
                cx.stop_propagation();
                keyboard.update(cx, |_, cx| {
                    cx.emit(crate::session::OpenSession {
                        machine: keyboard_machine.clone(),
                        session: keyboard_session.clone(),
                    });
                });
            }
        })
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            mouse.update(cx, |_, cx| {
                cx.emit(crate::session::OpenSession {
                    machine: machine.clone(),
                    session: session.clone(),
                });
            });
        })
        .child(name)
}

struct ChildTip {
    identity: String,
    task: String,
}

impl gpui::Render for ChildTip {
    fn render(&mut self, _: &mut gpui::Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
            .id("activity-child-tooltip")
            .debug_selector(|| "activity-child-tooltip".into())
            .max_w(px(480.))
            .max_h(px(320.))
            .overflow_y_scroll()
            .p_2()
            .rounded_sm()
            .bg(theme::raised())
            .text_xs()
            .text_color(theme::text())
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .debug_selector(|| "activity-child-session-id".into())
                    .font_family(theme::MONO)
                    .child(self.identity.clone()),
            )
            .child(self.task.clone())
    }
}

/// The line under a subagent call while its child has no steps to show.
pub fn child_status(text: String) -> AnyElement {
    div()
        .h(px(24.))
        .flex()
        .items_center()
        .text_size(px(theme::SMALL))
        .text_color(theme::faint())
        .child(text)
        .into_any_element()
}

fn output_block(id: &'static str, text: String, color: gpui::Rgba) -> Stateful<Div> {
    div()
        .id(id)
        .px_3()
        .py_2()
        .font_family(theme::MONO)
        .text_xs()
        .line_height(relative(1.5))
        .text_color(color)
        .child(crate::selection::plain(text))
}

fn expanded_body(
    body: &Body,
    row: usize,
    full: bool,
    show_all: impl Fn(&mut gpui::Window, &mut gpui::App) + 'static,
) -> Div {
    if let Body::Diff(diff) = body {
        return div().child(crate::diff::block(
            diff,
            &format!("diff-{row}"),
            full,
            show_all,
        ));
    }
    let prose = matches!(body, Body::Question { .. });
    let sections = expanded_output(body);
    let footer = output_footer(row, full, show_all);
    div()
        .ml(px(DISCLOSURE_WIDTH + MARK_WIDTH))
        .my_1()
        .child(border::single(
            div()
                .w_full()
                .min_w_0()
                .pl_3()
                .py_1()
                .border_l_1()
                .border_color(theme::border())
                .font_family(if prose { theme::SANS } else { theme::MONO })
                .text_xs()
                .when(prose, |panel| panel.text_size(px(theme::ACTIVITY_TEXT)))
                .line_height(relative(1.5))
                .child(output::preview(sections, footer, full).prose(prose)),
        ))
}

fn output_footer(
    row: usize,
    full: bool,
    toggle: impl Fn(&mut gpui::Window, &mut gpui::App) + 'static,
) -> Stateful<Div> {
    let keyboard = std::rc::Rc::new(toggle);
    let click = keyboard.clone();
    clickable(hashed("all-output", row))
        .debug_selector(move || {
            if full {
                "output-show-less".into()
            } else {
                "output-show-full".into()
            }
        })
        .h(px(24.))
        .flex()
        .items_center()
        .text_xs()
        .font_family(theme::SANS)
        .text_color(theme::muted())
        .hover(|button| button.text_color(theme::text()))
        .focusable()
        .tab_index(0)
        .focus(|button| button.bg(theme::selected()))
        .on_key_down(move |event, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space") {
                cx.stop_propagation();
                keyboard(window, cx);
            }
        })
        .on_click(move |_, window, cx| click(window, cx))
        .child(icons::icon(Icon::ChevronDown, 12., theme::muted()).mr_1())
        .child(if full {
            "Show less"
        } else {
            "Show full output"
        })
}

fn expanded_output(body: &Body) -> Vec<output::Section> {
    let output = |value: &str| {
        let text = cap(value.trim_end());
        if text.is_empty() {
            "no output".into()
        } else {
            text
        }
    };
    let blocks = match body {
        Body::Text(value) => vec![("output", output(value), theme::code())],
        Body::Question {
            text,
            output: result,
        } => {
            let mut blocks = vec![("question", cap(text), theme::muted())];
            if !result.trim().is_empty() {
                blocks.push(("question-result-label", "Result".into(), theme::faint()));
                blocks.push(("question-result", cap(result), theme::muted()));
            }
            blocks
        }
        Body::Command {
            command,
            output: value,
        } => vec![
            ("command", command_text(command), theme::text()),
            ("output", output(value), theme::muted()),
        ],
        Body::Mcp {
            callable,
            arguments,
            output,
        } => {
            let mut blocks = vec![
                ("mcp-callable", callable.clone(), theme::muted()),
                ("mcp-arguments-label", "Arguments".into(), theme::faint()),
                ("mcp-arguments", arguments.clone(), theme::code()),
            ];
            if !output.trim().is_empty() {
                blocks.push(("mcp-result-label", "Result".into(), theme::faint()));
                blocks.push(("mcp-result", output.clone(), theme::code()));
            }
            blocks
        }
        Body::Program(program) => vec![("program-value", output(&program.value), theme::code())],
        Body::Diff(_) => vec![],
    };
    blocks
        .into_iter()
        .map(|(id, text, color)| output::Section {
            id,
            text: text.into(),
            color,
        })
        .collect()
}

fn command_text(command: &str) -> String {
    format!("$ {}", cap(command.trim()))
}

fn cap(text: &str) -> String {
    if text.len() <= EXPANDED_CHARS {
        return text.to_string();
    }
    let mut end = EXPANDED_CHARS;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    let rest = text[end..].chars().count();
    format!("{}\n... {rest} more characters", &text[..end])
}

/// Whether the reader can answer an approval from its row.
#[derive(Debug, Clone, Copy)]
pub struct Answer {
    /// The approval still waits, in a session that is open.
    pub open: bool,
    /// An answer is on its way.
    pub busy: bool,
    /// Who has control, when answering takes it from another client.
    pub takes: Option<&'static str>,
}

/// The lines of an approval's effect that show while it waits; a longer
/// effect folds to them, with a link that shows the rest.
const EFFECT_LINES: usize = 4;

/// What an approval's effect shows: its first lines unless `full`, and
/// how many lines it leaves out. A line that runs on wraps.
fn effect_shown(effect: &str, full: bool) -> (String, usize) {
    let effect = effect.trim();
    let lines = effect.lines().count();
    if full || lines <= EFFECT_LINES + 1 {
        return (effect.to_string(), 0);
    }
    let shown = effect.lines().take(EFFECT_LINES).collect::<Vec<_>>();
    (shown.join("\n"), lines - EFFECT_LINES)
}

/// The approval bar retains ordinary tool hints as well as MCP identity.
pub fn approval_hint(turn: &Turn, approval: &Approval, cwd: &str) -> Option<String> {
    turn.items.iter().find_map(|item| match item {
        ev_protocol::Item::Tool(tool)
            if tool.call.id == approval.call_id && tool.call.name == approval.tool =>
        {
            Some(tools::display_hint_in(tool, cwd))
        }
        _ => None,
    })
}

/// Resolve display identity only in the approval's originating turn.
pub fn approval_label(turn: &Turn, approval: &Approval) -> Option<String> {
    turn.items.iter().find_map(|item| match item {
        ev_protocol::Item::Tool(tool)
            if tool.call.id == approval.call_id && tool.call.name == approval.tool =>
        {
            tools::is_mcp(&tool.call).then(|| tools::display_hint(tool))
        }
        _ => None,
    })
}

/// An approval: its state and tool on one line; while it waits, what it
/// would do, wrapped and folded to a few lines, and the buttons. A decided
/// approval keeps one line, with the first line of its effect.
pub fn approval(
    (row, key, full): (usize, Key, bool),
    approval: &Approval,
    display_label: Option<&str>,
    decision: Option<&Decision>,
    answer: Answer,
    view: &Entity<SessionView>,
) -> AnyElement {
    let (state, color) = match decision {
        Some(d) if d.approved => ("Approved".to_string(), theme::added()),
        Some(d) if !d.reason.is_empty() => (capitalize(&d.reason), theme::faint()),
        Some(_) => ("Denied".to_string(), theme::danger()),
        None => ("Waiting for approval".to_string(), theme::accent()),
    };
    let waiting = decision.is_none() && answer.open;
    let label = display_label.unwrap_or(&approval.tool);
    let summary = if waiting {
        label.to_string()
    } else {
        let effect = approval.effect.trim();
        let first = effect.lines().next().unwrap_or_default();
        let more = if effect.lines().nth(1).is_some() {
            " ..."
        } else {
            ""
        };
        format!("{label} \u{b7} {first}{more}")
    };
    let line = div()
        .flex()
        .items_center()
        .h(px(24.))
        .px_2()
        .text_size(px(decision.map_or(theme::SMALL, |_| theme::ACTIVITY_TEXT)))
        .child(div().w(px(DISCLOSURE_WIDTH)).flex_none())
        .child(div().flex_none().text_color(color).child(state))
        .child(
            div()
                .ml_1p5()
                .min_w_0()
                .truncate()
                .text_color(theme::muted())
                .child(SharedString::from(summary)),
        );
    if decision.is_some() || !answer.open {
        return line.into_any_element();
    }
    let button = |label: &'static str, approved: bool, primary: bool| {
        let view = view.clone();
        let id = approval.id.clone();
        clickable(ElementId::Name(format!("{label}-{}", approval.id).into()))
            .px_3()
            .py_1()
            .rounded_md()
            .text_xs()
            .font_weight(FontWeight::MEDIUM)
            .when(primary, |b| {
                b.bg(theme::accent()).text_color(theme::raised())
            })
            .when(!primary, |b| {
                b.bg(theme::hover())
                    .text_color(theme::text())
                    .hover(|b| b.bg(theme::selected()))
            })
            .when(!answer.busy, |b| {
                b.on_click(move |_, _, cx| {
                    let id = id.clone();
                    view.update(cx, |v, cx| v.decide(id, approved, cx));
                })
            })
            .child(label)
    };
    let effect = effect_block((row, key, full), &approval.effect, view);
    let mut actions = div()
        .ml(px(22.))
        .mt_1()
        .flex()
        .items_center()
        .child(button("Approve", true, true))
        .child(div().ml_2().child(button("Deny", false, false)));
    if let Some(who) = answer.takes {
        actions = actions.child(
            div()
                .ml_3()
                .text_xs()
                .text_color(theme::faint())
                .child(format!("Answering takes control from {who}")),
        );
    }
    if answer.busy {
        actions = actions.child(
            div()
                .ml_3()
                .text_xs()
                .text_color(theme::faint())
                .child("Sending"),
        );
    }
    div()
        .flex()
        .flex_col()
        .child(line)
        .child(effect)
        .child(actions)
        .into_any_element()
}

/// What a waiting approval would do, in its own words, folded to a few
/// lines with a link that shows the rest.
fn effect_block(
    (row, key, full): (usize, Key, bool),
    effect: &str,
    view: &Entity<SessionView>,
) -> Div {
    let (shown, hidden) = effect_shown(effect, full);
    let long = hidden > 0 || (full && effect.trim().lines().count() > EFFECT_LINES + 1);
    div()
        .ml(px(22.))
        .mr_2()
        .text_size(px(theme::SMALL))
        .text_color(theme::muted())
        .font_family(theme::MONO)
        .child(SharedString::from(shown))
        .children(long.then(|| {
            let view = view.clone();
            div().pt_0p5().flex().child(
                link_button(ElementId::NamedInteger("effect".into(), row as u64))
                    .mx(px(-4.))
                    .font_family(theme::SANS)
                    .text_xs()
                    .on_click(move |_, _, cx| view.update(cx, |v, cx| v.toggle_full(key, cx)))
                    .child(if full {
                        "Show less".to_string()
                    } else {
                        format!("Show all ({hidden} more lines)")
                    }),
            )
        }))
}

pub fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

/// The row of a compaction in progress, shaped like the note that
/// replaces it once the summary lands.
pub fn compacting() -> AnyElement {
    rule_note("Compacting earlier messages for the model")
        .id("compacting-context")
        .debug_selector(|| "compacting-context".into())
        .into_any_element()
}

pub fn note(note: &Note, cwd: &str) -> AnyElement {
    if let Note::Voice { voice, .. } = note
        && voice.action == ev_protocol::VOICE_UTTERANCE
    {
        return crate::voice::spoken(&voice.role, &voice.text, false);
    }
    let text = match note {
        Note::ForkCreated { fork, .. } => format!("Fork created: {}", fork.title),
        Note::ForkOrigin { origin, .. } => format!("Forked from {}", origin.title),
        Note::DiagramRepair(repair) => {
            let status = if repair.status == "requested" {
                "interrupted"
            } else {
                &repair.status
            };
            return diagram_repair(repair, status);
        }
        Note::Discard { text, reason, .. } => format!("Discarded {text:?}: {reason}"),
        Note::Compact { .. } => "Earlier messages compacted for the model".into(),
        Note::FileEdit { edit, .. } => format!(
            "Human edit by {}: {} (+{}, -{})",
            edit.client,
            crate::inspector::workspace_path(&edit.edit.path, cwd),
            edit.edit.added,
            edit.edit.removed
        ),
        Note::Close { .. } => "Session closed".into(),
        Note::Voice { voice, .. } => voice_note(voice),
        Note::Error(err) => format!("Could not read {err}"),
    };
    rule_note(text).into_any_element()
}

fn diagram_repair_title(status: &str) -> &'static str {
    match status {
        "requested" => "Diagram needs correction · fixing automatically",
        "corrected" => "Diagram corrected automatically",
        "stopped" => "Diagram could not be corrected automatically",
        "unavailable" => "Diagram validation unavailable",
        "interrupted" => "Diagram correction interrupted",
        "resolved" => "Diagram needs correction",
        _ => "Diagram repair update",
    }
}

pub fn turn_note(note: &Note, cwd: &str, turn: &Turn) -> AnyElement {
    match note {
        Note::DiagramRepair(repair) => diagram_repair(repair, turn.diagram_repair_status(repair)),
        _ => self::note(note, cwd),
    }
}

fn diagram_repair(repair: &ev_protocol::DiagramRepair, status: &str) -> AnyElement {
    // plain text keeps validator output distinct from model-authored markdown.
    let detail = format!(
        "Attempt {} · {} block {}\n{}",
        repair.attempt, repair.language, repair.block, repair.diagnostic
    );
    div()
        .debug_selector(|| "diagram-repair-note".into())
        .flex()
        .gap_2()
        .text_xs()
        .text_color(gpui::rgb(0x00b7_791f))
        .child(
            div()
                .debug_selector(|| "diagram-repair-warning".into())
                .child("⚠︎"),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .whitespace_normal()
                .child(diagram_repair_title(status))
                .child(
                    div()
                        .debug_selector(|| "diagram-repair-diagnostic".into())
                        .child(detail),
                ),
        )
        .into_any_element()
}

/// Quiet text set into a thin rule across the column.
pub(crate) fn rule_note(text: impl Into<SharedString>) -> Div {
    rule_note_content(div().whitespace_normal().child(text.into()))
}

pub(crate) fn rule_note_content(content: impl IntoElement) -> Div {
    div()
        .flex()
        .items_center()
        .text_xs()
        .text_color(theme::faint())
        .child(div().flex_none().w(px(24.)).h(px(1.)).bg(theme::border()))
        .child(div().min_w_0().mx_2().child(content))
        .child(div().flex_1().h(px(1.)).bg(theme::border()))
}

/// A voice event in words, for the notes that bracket an attachment.
fn voice_note(voice: &ev_protocol::Voice) -> String {
    match voice.action.as_str() {
        ev_protocol::VOICE_START => "Voice started".into(),
        ev_protocol::VOICE_END => "Voice ended".into(),
        _ => voice.text.clone(),
    }
}

/// A fact's level as a small quiet chip: project, machine, or session.
pub fn level_chip(level: &str) -> Div {
    div()
        .flex_none()
        .px(px(5.))
        .h(px(16.))
        .flex()
        .items_center()
        .rounded(px(4.))
        .bg(theme::hover())
        .text_size(px(10.5))
        .text_color(theme::faint())
        .child(level.to_string())
}

fn thinking_duration(ms: u64) -> String {
    if ms < 1000 {
        format!("{ms}ms")
    } else {
        format!("{}s", ms / 1000)
    }
}

#[test]
fn thinking_duration_boundaries() {
    for (ms, expected) in [
        (0, "0ms"),
        (35, "35ms"),
        (999, "999ms"),
        (1000, "1s"),
        (1999, "1s"),
    ] {
        assert_eq!(thinking_duration(ms), expected);
    }
}

/// What ev showed the model of its memory, as a quiet line like a call's:
/// how many facts and of which levels; open, each fact with its level.
#[expect(
    clippy::too_many_arguments,
    clippy::fn_params_excessive_bools,
    reason = "independent capture and disclosure flags mirror the projected thinking row"
)]
pub fn thinking(
    row: usize,
    text: &str,
    duration_ms: Option<u64>,
    ended: bool,
    truncated: bool,
    interrupted: bool,
    open: bool,
    on_toggle: impl Fn(&mut gpui::App) + 'static,
) -> AnyElement {
    let label = if interrupted {
        "Thought (interrupted)".to_owned()
    } else if !ended {
        "Thinking...".to_owned()
    } else if let Some(ms) = duration_ms {
        format!("Thought for {}", thinking_duration(ms))
    } else {
        "Thought".to_owned()
    };
    let line = call_line(ElementId::NamedInteger("thinking".into(), row as u64))
        .debug_selector(|| "thinking-toggle".into())
        .on_click(move |_, _, cx| on_toggle(cx))
        .child(chevron(open))
        .child(mark(&Status::Done, Icon::CircleDot))
        .child(
            div()
                .debug_selector(|| "activity-title".into())
                .text_color(theme::muted())
                .child(label),
        )
        .when(truncated, |line| {
            line.child(
                div()
                    .text_color(theme::muted())
                    .child("(capture limit reached)"),
            )
        });
    let mut body = div().flex().flex_col().child(line);
    if open {
        body = body.child(border::single(
            div()
                .debug_selector(|| "thinking-text".into())
                .ml(px(DISCLOSURE_WIDTH + MARK_WIDTH))
                .pl_3()
                .border_l_1()
                .border_color(theme::border())
                .text_size(px(theme::SMALL))
                .text_color(theme::muted())
                .child(crate::selection::plain(text.to_owned())),
        ));
    }
    body.into_any_element()
}

pub fn recalled(
    row: usize,
    recall: &ev_protocol::Recall,
    open: bool,
    on_toggle: impl Fn(&mut gpui::App) + 'static,
) -> AnyElement {
    let n = recall.facts.len();
    let mut levels: Vec<&str> = Vec::new();
    for f in &recall.facts {
        if !levels.contains(&f.level.as_str()) {
            levels.push(&f.level);
        }
    }
    let mut detail = levels.join(", ");
    if !recall.forgotten.is_empty() {
        let gone = format!("{} forgotten", recall.forgotten.len());
        detail = if detail.is_empty() {
            gone
        } else {
            format!("{detail} · {gone}")
        };
    }
    let noun = if n == 1 { "memory" } else { "memories" };
    let line = call_line(ElementId::NamedInteger("recalled".into(), row as u64))
        .on_click(move |_, _, cx| on_toggle(cx))
        .child(chevron(open))
        .child(mark(&Status::Done, Icon::Bookmark))
        .child(call_text(
            "memory",
            "Recalled",
            format!("{n} {noun}"),
            theme::muted(),
        ))
        .children(details(vec![(detail, Tone::Faint)]))
        .child(div().flex_1());
    let mut card = div().flex().flex_col().child(line);
    if open {
        let facts = recall.facts.iter().map(|f| {
            div()
                .flex()
                .items_start()
                .gap_2()
                .py_0p5()
                .child(level_chip(&f.level).mt(px(1.)))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(theme::SMALL))
                        .text_color(theme::muted())
                        .child(crate::markdown::render_text(&crate::markdown::inline(
                            &f.text,
                        ))),
                )
        });
        card = card.child(border::single(
            div()
                .ml(px(MARK_CENTER))
                .pl(px(MARK_WIDTH - MARK_CENTER))
                .border_l_1()
                .border_color(theme::border())
                .flex()
                .flex_col()
                .children(facts),
        ));
    }
    card.into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Render, TestAppContext, Window};

    #[test]
    fn experiment_details_keep_hypothesis_and_expected_text() {
        let call = ev_protocol::ToolCall {
            id: "e".into(),
            name: "experiment".into(),
            arguments: serde_json::json!({"command":"printf exact", "hypothesis":"all bytes\nremain", "expected":"exact output"}),
        };
        assert_eq!(
            experiment_metadata(&call).as_deref(),
            Some("Hypothesis: all bytes\nremain\nExpected: exact output")
        );
        assert_eq!(tools::shell_hint(&call), "printf exact");
    }

    #[test]
    fn diagram_repair_labels_do_not_impersonate_messages_or_keep_fixing() {
        assert_eq!(
            diagram_repair_title("requested"),
            "Diagram needs correction · fixing automatically"
        );
        assert_eq!(
            diagram_repair_title("corrected"),
            "Diagram corrected automatically"
        );
        assert_eq!(
            diagram_repair_title("stopped"),
            "Diagram could not be corrected automatically"
        );
        assert_eq!(
            diagram_repair_title("unavailable"),
            "Diagram validation unavailable"
        );
        assert!(!diagram_repair_title("interrupted").contains("fixing"));
        assert!(!diagram_repair_title("resolved").contains("fixing"));
        assert!(!diagram_repair_title("future-status").contains("fixing"));
    }

    struct DiagramRepairRow;

    impl Render for DiagramRepairRow {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            diagram_repair(
                &ev_protocol::DiagramRepair {
                    attempt: 2,
                    block: 1,
                    language: "svg".into(),
                    diagnostic: "Remove the external image reference".into(),
                    ..Default::default()
                },
                "stopped",
            )
        }
    }

    #[gpui::test]
    fn diagram_repair_row_renders_warning_and_actionable_diagnostic(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| DiagramRepairRow);
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("diagram-repair-note").is_some());
        assert!(cx.debug_bounds("diagram-repair-warning").is_some());
        assert!(cx.debug_bounds("diagram-repair-diagnostic").is_some());
    }

    struct UserBubble {
        text: String,
        view: Entity<SessionView>,
    }

    impl Render for UserBubble {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .child(user(
                    (
                        0,
                        Key {
                            call: None,
                            entry: 0,
                            item: 0,
                        },
                    ),
                    &self.text,
                    &[],
                    None,
                    false,
                    &self.view,
                    None,
                ))
                .debug_selector(|| "user-bubble".into())
        }
    }

    fn user_bubble_context(cx: &mut TestAppContext, text: String) -> &mut gpui::VisualTestContext {
        use gpui::AppContext as _;

        let view = cx.update(|cx| {
            cx.new(|cx| {
                let (tx, rx) = async_channel::unbounded();
                std::mem::forget(tx);
                SessionView::with_feed(
                    "test".into(),
                    "session".into(),
                    crate::bench_client(),
                    crate::subagent::Clients::default(),
                    rx,
                    cx,
                )
            })
        });
        let (_, cx) = cx.add_window_view(move |_, _| UserBubble { text, view });
        cx
    }

    #[gpui::test]
    fn user_bubble_renders_code_spans_and_copies_the_raw_prompt(cx: &mut TestAppContext) {
        let text = "Run `git ci`; **keep literal** and [link](https://example.com).";
        let parsed = crate::markdown::code_spans(text);
        assert_eq!(
            parsed.text,
            "Run git ci; **keep literal** and [link](https://example.com)."
        );
        assert_eq!(
            parsed
                .spans
                .iter()
                .map(|(range, span)| (&parsed.text[range.clone()], *span))
                .collect::<Vec<_>>(),
            [("git ci", crate::markdown::Span::Code)]
        );
        let cx = user_bubble_context(cx, text.into());
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(
            cx.debug_bounds("user-bubble").is_some(),
            "the user bubble renders"
        );
        assert!(
            cx.debug_bounds("user-code").is_some(),
            "inline code in the user bubble uses code styling"
        );
        let copy = cx.debug_bounds("user-copy").expect("copy control renders");
        cx.simulate_click(copy.center(), gpui::Modifiers::default());
        assert_eq!(
            cx.read_from_clipboard().and_then(|item| item.text()),
            Some(text.into())
        );
    }

    struct EditLabel(f32, String, &'static str);

    impl Render for EditLabel {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            call_line("edit-label".into())
                .w(px(self.0))
                .debug_selector(|| "edit-header".into())
                .child(
                    call_text(self.2, "Edited", self.1.clone(), theme::muted())
                        .debug_selector(|| "edit-text".into()),
                )
                .children(details(vec![
                    ("+3".into(), Tone::Added),
                    ("-1".into(), Tone::Removed),
                ]))
                .child(disclosure(true))
        }
    }

    #[gpui::test]
    fn long_file_paths_keep_the_filename_and_location_visible(cx: &mut TestAppContext) {
        let path = format!(
            "/work/{}highlighting_tests.rs:37",
            "long-directory/".repeat(20)
        );
        for (width, path, name) in [
            (360., path.clone()),
            (480., path),
            (280., format!("/work/{}.rs:37", "long-basename".repeat(20))),
            (280., format!("{}.rs:37", "long-basename".repeat(20))),
            (280., "highlighting_tests.rs:37".into()),
        ]
        .into_iter()
        .flat_map(|case| ["edit_file", "write_file", "read_file"].map(|name| (case.clone(), name)))
        .map(|((width, path), name)| (width, path, name))
        {
            let (_, cx) = cx.add_window_view(|_, _| EditLabel(width, path, name));
            cx.update(|window, cx| window.draw(cx).clear());
            let header = cx.debug_bounds("edit-header").unwrap();
            let text = cx.debug_bounds("edit-text").unwrap();
            let path = cx.debug_bounds("file-path").unwrap();
            assert!(path.size.width > px(100.), "{name} {width}: {path:?}");
            assert!(path.right() <= text.right(), "the path stays in its text");
            assert!(
                text.right() < header.right(),
                "leave room for counts and disclosure"
            );
        }
    }

    #[test]
    fn test_file_headings_shorten_paths_but_not_package_names() {
        assert_eq!(
            test_file_label("/work/project/tests/main.rs", true, "/work/project"),
            "./tests/main.rs"
        );
        assert_eq!(
            test_file_label("tests/main.rs", true, "/work/project"),
            "./tests/main.rs"
        );
        for name in ["github.com/org/project/pkg", "test-binary"] {
            assert_eq!(test_file_label(name, false, "/work/project"), name);
        }
        assert_eq!(
            test_file_label("/other/tests/main.rs", true, "/work/project"),
            "/other/tests/main.rs"
        );
    }

    #[test]
    fn a_long_effect_folds_to_its_first_lines() {
        let short = "run make test\nin /w";
        assert_eq!(effect_shown(short, false), (short.to_string(), 0));
        let long = (1..=9)
            .map(|i| format!("line {i}"))
            .collect::<Vec<_>>()
            .join("\n");
        let (shown, hidden) = effect_shown(&long, false);
        assert_eq!(shown.lines().count(), EFFECT_LINES);
        assert_eq!(hidden, 9 - EFFECT_LINES);
        assert_eq!(effect_shown(&long, true), (long.clone(), 0));
        // one line more than the fold shows whole: a link for one line
        // saves nothing.
        let five = (1..=5)
            .map(|i| format!("l{i}"))
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(effect_shown(&five, false).1, 0);
    }
    use ev_protocol::{ToolCall, ToolResult};
    use serde_json::json;

    fn remote(id: &str) -> ToolCallItem {
        ToolCallItem {
            time: chrono::DateTime::parse_from_rfc3339("2026-10-18T10:00:00Z").unwrap(),
            call: ToolCall {
                id: id.into(),
                name: "mcp__team__lookup".into(),
                arguments: json!({"query": "private"}),
            },
            result: None,
            child: None,
        }
    }

    #[test]
    fn remote_group_runs_like_others_and_hides_arguments() {
        let (first, queued) = (remote("first"), remote("queued"));
        let calls = [&first, &queued];
        assert_eq!(run_status(&calls, true), Status::Running);
        assert_eq!(tools::activity_run_tally(&calls), "2 MCP calls");
        assert_eq!(tools::display_hint(&queued), "lookup on team");
        assert_eq!(tool_icon(&queued.call.name), Icon::Plug);
        assert_eq!(tool_icon("mcp_search"), Icon::Search);
    }

    #[test]
    fn approval_identity_requires_both_call_id_and_callable_in_this_turn() {
        let tool = remote("first");
        let mut approval = Approval {
            call_id: "first".into(),
            tool: tool.call.name.clone(),
            ..Approval::default()
        };
        let mut turn = Turn {
            id: "turn".into(),
            start: tool.time,
            end: None,
            items: vec![ev_protocol::Item::Tool(tool)],
            calls: vec![],
        };
        assert_eq!(
            approval_label(&turn, &approval).as_deref(),
            Some("lookup on team")
        );
        approval.tool = "other".into();
        assert_eq!(approval_label(&turn, &approval), None);
        approval.tool = "mcp__team__lookup".into();
        approval.call_id = "other".into();
        assert_eq!(approval_label(&turn, &approval), None);
        turn.items.clear();
        assert_eq!(approval_label(&turn, &approval), None);
    }

    #[test]
    fn approval_bar_scopes_paths_without_changing_commands_or_identity() {
        for (name, arguments) in [
            ("shell", json!({"command": "printf hello"})),
            ("read_file", json!({"path": "/tmp/readme"})),
        ] {
            let mut tool = remote("ordinary");
            tool.call.name = name.into();
            tool.call.arguments = arguments;
            let expected = tools::hint(&tool.call);
            assert_ne!(expected, "");
            let mut approval = Approval {
                call_id: tool.call.id.clone(),
                tool: name.into(),
                ..Approval::default()
            };
            let turn = Turn {
                id: "turn".into(),
                start: tool.time,
                end: None,
                items: vec![ev_protocol::Item::Tool(tool)],
                calls: vec![],
            };
            assert_eq!(approval_hint(&turn, &approval, ""), Some(expected.clone()));
            let scoped = if name == "read_file" {
                "./readme"
            } else {
                &expected
            };
            assert_eq!(
                approval_hint(&turn, &approval, "/tmp"),
                Some(scoped.to_string())
            );
            assert_eq!(approval_label(&turn, &approval), None);
            approval.tool = "wrong".into();
            assert_eq!(approval_hint(&turn, &approval, ""), None);
            approval.tool = name.into();
            approval.call_id = "wrong".into();
            assert_eq!(approval_hint(&turn, &approval, ""), None);
        }
    }

    #[test]
    fn a_run_fails_when_its_last_shell_call_fails() {
        let shell = |code: i32| {
            let time = chrono::DateTime::parse_from_rfc3339("2026-10-18T10:00:00Z").unwrap();
            ToolCallItem {
                time,
                call: ToolCall {
                    id: format!("c{code}"),
                    name: "shell".into(),
                    arguments: json!({"command": format!("exit {code}")}),
                },
                result: Some(ToolResult {
                    seq: 0,
                    time,
                    text: json!({"id": "sh1", "exit_code": code}).to_string(),
                    failed: false,
                    interrupted: false,
                    skipped: false,
                    facts: None,
                    run: None,
                    attachments: None,
                }),
                child: None,
            }
        };
        let (fail, pass) = (shell(1), shell(0));
        assert!(matches!(run_status(&[&fail], false), Status::Failed(_)));
        assert!(matches!(
            run_status(&[&pass, &fail], false),
            Status::Failed(_)
        ));
        // a test run that fails before a fix, or a grep without a match,
        // does not fail a run that ends well.
        assert_eq!(run_status(&[&fail, &pass], false), Status::Done);
        assert_eq!(run_status(&[&fail], true), Status::Running);
    }

    #[test]
    fn expanded_command_caps_large_unicode_text() {
        // 界 takes 3 bytes: the cap keeps 6666 of them and counts the rest.
        let command = "界".repeat(EXPANDED_CHARS);
        let text = command_text(&command);
        let (kept, rest) = text.split_once('\n').expect("a capped command");
        assert_eq!(kept, format!("$ {}", "界".repeat(6666)));
        assert_eq!(
            rest,
            format!("... {} more characters", EXPANDED_CHARS - 6666)
        );
        assert_eq!(command_text("  echo ok\n"), "$ echo ok");
    }
}

#[cfg(test)]
mod setup_tests {
    use super::*;

    #[test]
    fn setup_steps_only_confirm_recorded_success() {
        let mut setup = ev_protocol::Setup {
            start: chrono::Utc::now().fixed_offset(),
            end: None,
            repository: "repo".into(),
            base_ref: "main".into(),
            path: "/work".into(),
            branch: "ev/task/s".into(),
            commit: "abc".into(),
            skills: Vec::new(),
            instructions: String::new(),
            instruction_sources: Vec::new(),
            failed: false,
            error: None,
        };
        assert_eq!(setup_status(&setup), "pending");
        let pending = setup_steps(&setup);
        assert!(pending[0].starts_with("Selected base commit"));
        assert!(!pending[0].contains("repo"));
        assert!(!pending[1].contains("/work"));
        assert!(pending[1].starts_with("Pending"));
        assert!(pending[2].starts_with("Pending"));
        setup.end = Some(setup.start);
        assert_eq!(setup_status(&setup), "ready");
        assert!(setup_steps(&setup)[1].starts_with("Created independent workspace volume"));
        assert!(setup_steps(&setup)[2].starts_with("Loaded instructions and skills"));
        setup.failed = true;
        assert_eq!(setup_status(&setup), "failed");
        assert!(setup_steps(&setup)[1].starts_with("Not completed"));
        assert!(setup_steps(&setup)[2].starts_with("Not completed"));
    }
}

pub(crate) fn setup_status(setup: &ev_protocol::Setup) -> &'static str {
    if setup.failed {
        "failed"
    } else if setup.end.is_some() {
        "ready"
    } else {
        "pending"
    }
}

pub(crate) fn setup_steps(setup: &ev_protocol::Setup) -> [String; 3] {
    let base = if setup.commit.is_empty() {
        "Pending base commit"
    } else {
        "Selected base commit"
    };
    let ready = setup.end.is_some() && !setup.failed;
    let pending = if setup.failed {
        "Not completed"
    } else {
        "Pending"
    };
    let volume = if ready {
        "Created independent workspace volume".to_string()
    } else {
        format!("{pending}: independent workspace volume")
    };
    let instructions = if ready {
        "Loaded instructions and skills".to_string()
    } else {
        format!("{pending}: instructions and skills")
    };
    [base.to_string(), volume, instructions]
}

pub fn setup(
    row: usize,
    entry: usize,
    setup: &ev_protocol::Setup,
    open: bool,
    view: &Entity<SessionView>,
) -> AnyElement {
    let keyboard_view = view.clone();
    let view = view.clone();
    let color = if setup.failed {
        theme::danger()
    } else {
        theme::muted()
    };
    let duration = setup
        .end
        .map(|end| format!("{}s", (end - setup.start).num_seconds()));
    call_line(ElementId::NamedInteger("setup".into(), row as u64))
        .focusable()
        .tab_index(0)
        .focus(|s| s.bg(theme::hover()))
        .on_key_down(move |event, _, cx| {
            if setup_toggle_key(&event.keystroke.key) {
                cx.stop_propagation();
                keyboard_view.update(cx, |v, cx| v.toggle_setup(entry, cx));
            }
        })
        .on_click(move |_, _, cx| view.update(cx, |v, cx| v.toggle_setup(entry, cx)))
        .child(mark(&Status::Done, Icon::ListChecks))
        .child(div().text_color(color).child("Session setup"))
        .child(
            div()
                .ml_2()
                .text_color(theme::faint())
                .child(setup_status(setup)),
        )
        .children(duration.map(|text| div().ml_2().text_color(theme::faint()).child(text)))
        .child(disclosure(open))
        .into_any_element()
}

fn setup_toggle_key(key: &str) -> bool {
    matches!(key, "enter" | "space")
}

fn setup_detail(label: &'static str, value: &str) -> Option<Div> {
    (!value.is_empty()).then(|| {
        div()
            .min_w_0()
            .w_full()
            .whitespace_normal()
            .text_color(theme::muted())
            .child(format!("{label}: {value}"))
    })
}

fn setup_step(
    setup: &ev_protocol::Setup,
    index: usize,
    step: String,
    cwd: &str,
    view: &Entity<SessionView>,
) -> Div {
    let confirmed = if index == 0 {
        !setup.commit.is_empty()
    } else {
        setup.end.is_some() && !setup.failed
    };
    let icon = if confirmed {
        Icon::CircleCheck
    } else {
        Icon::Circle
    };
    div()
        .flex()
        .items_start()
        .py_1()
        .child(mark(&Status::Done, icon))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .flex_col()
                .gap_1()
                .child(div().text_color(theme::text()).child(step))
                .when(index == 0, |s| {
                    s.children(setup_detail("Repository", &setup.repository))
                        .children(setup_detail("Base", &setup.base_ref))
                        .children(setup_detail("Commit", &setup.commit))
                })
                .when(index == 1, |s| {
                    s.children(setup_detail(
                        "Location",
                        &crate::inspector::workspace_path(&setup.path, cwd),
                    ))
                    .children(setup_detail("Branch", &setup.branch))
                })
                .when(index == 2 && confirmed, |s| {
                    s.child(setup_context(setup, cwd, view))
                }),
        )
}

fn setup_context(setup: &ev_protocol::Setup, cwd: &str, view: &Entity<SessionView>) -> Div {
    let owner = view.clone();
    div()
        .flex()
        .flex_col()
        .gap_1()
        .children(setup.instruction_sources.iter().take(50).map(|source| {
            div()
                .text_color(theme::muted())
                .whitespace_normal()
                .child(crate::inspector::workspace_path(&source.path, cwd))
        }))
        .when(setup.instruction_sources.len() > 50, |s| {
            s.child(format!(
                "{} more instruction files",
                setup.instruction_sources.len() - 50
            ))
        })
        .when(setup.instruction_sources.is_empty(), |s| {
            s.child(
                div()
                    .text_color(theme::faint())
                    .child(if setup.instructions.is_empty() {
                        "No instruction files recorded"
                    } else {
                        "Frozen project instructions · source metadata unavailable"
                    }),
            )
        })
        .child(div().text_color(theme::muted()).child(format!(
            "{} skills available · catalog, not loaded bodies",
            setup.skills.len()
        )))
        .child(
            clickable("inspect-setup-prompt")
                .debug_selector(|| "inspect-setup-prompt".into())
                .text_color(theme::muted())
                .hover(|s| s.text_color(theme::text()))
                .on_click(move |_, window, cx| {
                    owner.update(cx, |v, cx| {
                        v.inspect_prompt(None, crate::session::prompts::Page::Sources, window, cx);
                    });
                })
                .child("Inspect instructions and prompt"),
        )
}

pub fn setup_details(
    setup: &ev_protocol::Setup,
    cwd: &str,
    view: &Entity<SessionView>,
) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .text_size(px(theme::SMALL))
        .text_color(theme::muted())
        .children(
            setup_steps(setup)
                .into_iter()
                .enumerate()
                .map(|(index, step)| setup_step(setup, index, step, cwd, view)),
        )
        .children(setup.error.as_ref().map(|error| {
            div()
                .min_w_0()
                .whitespace_normal()
                .py_1()
                .text_color(theme::danger())
                .child(format!("{}: {}", error.phase, error.message))
        }))
        .into_any_element()
}

#[cfg(test)]
mod selection_identity_tests {
    use super::*;
    use gpui::{Context, Render, TestAppContext, Window};

    struct Items;
    impl Render for Items {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().flex().flex_col().children((0..4).map(|item| {
                let key = Key {
                    call: (item == 3).then_some((0, 2)),
                    entry: 0,
                    item: if item == 3 { 2 } else { item },
                };
                // answers key their scope; a tool card keys itself.
                let body = if item < 2 {
                    let text = format!("answer {item}");
                    crate::selection::scope_as(hashed("answer-selection", key), |selection| {
                        selection.text(
                            gpui::StyledText::new(text.clone()),
                            text,
                            crate::selection::Join::BLOCK,
                        )
                    })
                    .into_any_element()
                } else {
                    expanded_body(
                        &Body::Command {
                            command: format!("echo tool-{item}"),
                            output: format!("tool-{item}"),
                        },
                        item,
                        false,
                        |_, _| {},
                    )
                    .into_any_element()
                };
                div()
                    .id(hashed("selection-item", key))
                    .child(body)
                    .debug_selector(move || format!("selection-item-{item}"))
            }))
        }
    }

    struct RemoteDetails;
    impl Render for RemoteDetails {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .w(px(180.))
                .child(expanded_body(
                    &Body::Mcp {
                        callable: "mcp__opaque".into(),
                        arguments: "{\"issue\": \"ABC-1\"}".into(),
                        output: "result".into(),
                    },
                    0,
                    false,
                    |_, _| {},
                ))
                .debug_selector(|| "narrow-mcp".into())
        }
    }

    #[gpui::test]
    fn mcp_details_render_at_narrow_width(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| RemoteDetails);
        cx.update(|window, cx| window.draw(cx).clear());
        let bounds = cx.debug_bounds("narrow-mcp").unwrap();
        assert_eq!(bounds.size.width, px(180.));
        assert!(bounds.size.height > px(24.));
    }

    #[gpui::test]
    fn multiple_answers_and_tools_have_independent_selection_state(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Items);
        cx.update(|window, cx| window.draw(cx).clear());
        for item in 0..4 {
            let bounds = cx
                .debug_bounds(match item {
                    0 => "selection-item-0",
                    1 => "selection-item-1",
                    2 => "selection-item-2",
                    _ => "selection-item-3",
                })
                .unwrap();
            let offset = if item < 2 {
                gpui::point(px(1.), px(8.))
            } else {
                gpui::point(px(DISCLOSURE_WIDTH + MARK_WIDTH + 13.), px(20.))
            };
            let from = bounds.origin + offset;
            let to = from + gpui::point(px(160.), px(0.));
            cx.simulate_mouse_down(from, MouseButton::Left, gpui::Modifiers::default());
            cx.simulate_mouse_move(to, Some(MouseButton::Left), gpui::Modifiers::default());
            cx.simulate_mouse_up(to, MouseButton::Left, gpui::Modifiers::default());
            cx.simulate_keystrokes("cmd-c");
            assert_eq!(
                cx.read_from_clipboard().and_then(|item| item.text()),
                Some(if item < 2 {
                    format!("answer {item}")
                } else {
                    format!("$ echo tool-{item}")
                })
            );
        }
    }
}

#[cfg(test)]
mod activity_tests;
