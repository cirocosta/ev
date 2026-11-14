//! The rows of a transcript: turn headers and footers, messages, tool
//! calls and groups of them, approvals, and notes.

use ev_gui::{
    AnyElement, App, ClipboardItem, Div, ElementId, Entity, FontWeight, IntoElement, MouseButton,
    ParentElement, SharedString, Stateful, Styled, Svg, div, prelude::*, px, relative,
};
use ev_protocol::{
    Approval, Decision, Note, Plan, STEP_DONE, STEP_IN_PROGRESS, Step, TURN_DONE, ToolCallItem,
    Turn,
};

use crate::border;

mod browser;
mod change;
pub(crate) mod disclosure;
mod group_summary;
mod layer;
mod mcp;
mod memory_detail;
mod output;
mod path;
mod program;
#[cfg(test)]
mod program_tests;
mod sessions;
use crate::icons::{self, Icon};
use crate::session::{Key, SessionView, ToolCache};
use crate::theme;
use crate::tools::{self, Body, CaseStatus, Delivery, Status, TestCase, TestFile, Tests, Tone};
pub use layer::layer;
pub use path::PathText;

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

/// A small text button that runs `copy`, which reads the message on the
/// click so that drawing one does not copy it. It shows while the pointer
/// is over its message or over the button itself, which may sit outside
/// the message. Faded out rather than hidden: a hidden element takes no
/// clicks.
fn copy_button(
    row: usize,
    view: &Entity<SessionView>,
    copy: impl Fn(&mut SessionView, &mut ev_gui::Context<SessionView>) + 'static,
) -> Stateful<Div> {
    let view = view.clone();
    div()
        .id(ElementId::NamedInteger("copy".into(), row as u64))
        .p_1()
        .rounded_md()
        .cursor_pointer()
        .opacity(0.)
        .group_hover("message", |b| b.opacity(1.))
        .hover(|b| b.opacity(1.).bg(theme::hover()))
        .on_click(move |_, _, cx| view.update(cx, |v, cx| copy(v, cx)))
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
                .child(SharedString::new(prompt.lines().next().unwrap_or_default())),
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

/// A session's companion usage as lines of text, none when no call is
/// recorded: the total, which names the model when one made every call,
/// else followed by a line for each model. `count` writes a token count.
/// A cost is the sum the provider reported, and left out when it
/// reported none.
pub fn companion_usage(
    figure: &ev_protocol::CompanionUsage,
    count: impl Fn(i64) -> String,
) -> Vec<String> {
    let part = |calls: u64, usage: &ev_protocol::model::Usage| {
        let mut part = format!(
            "{calls} {} · {} in · {} out",
            if calls == 1 { "call" } else { "calls" },
            count(usage.input_tokens),
            count(usage.output_tokens)
        );
        if let Some(cost) = theme::cost(usage.cost_usd) {
            part = format!("{part} · {cost}");
        }
        part
    };
    if figure.is_empty() {
        return Vec::new();
    }
    let total = part(figure.calls, &figure.usage);
    match figure.models.as_slice() {
        [only] if !only.model.is_empty() => {
            vec![format!("Companion usage · {} · {total}", only.model)]
        }
        // a call recorded without its model has no name to show.
        [_] => vec![format!("Companion usage · {total}")],
        models => std::iter::once(format!("Companion usage · {total}"))
            .chain(models.iter().map(|m| {
                let model = if m.model.is_empty() {
                    "unnamed model"
                } else {
                    &m.model
                };
                format!("{model} · {}", part(m.calls, &m.usage))
            }))
            .collect(),
    }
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
    // a failed compaction and a missing key say their error in the row above.
    if !end.error.is_empty()
        && end.reason != ev_protocol::EndReason::Compaction
        && missing_key(end).is_none()
    {
        line = line.child(
            div()
                .ml_3()
                .min_w_0()
                .truncate()
                .text_color(theme::danger())
                .debug_selector(|| "turn-end-error".into())
                .child(end.error.clone()),
        );
    }
    line.into_any_element()
}

/// The connection whose missing API key ended a turn, when its end names
/// one.
pub fn missing_key(end: &ev_protocol::TurnEnd) -> Option<&str> {
    (end.reason == ev_protocol::EndReason::Credentials && !end.connection.is_empty())
        .then_some(end.connection.as_str())
}

/// How many lines of a prompt show before "Show more".
const PROMPT_LINES: usize = 6;

/// An image of a user message, with its thumbnail once decoded.
pub type Shot<'a> = (
    &'a ev_protocol::Attachment,
    Option<std::sync::Arc<ev_gui::RenderImage>>,
);

/// The fill a prompt sits in, which sets the reader's words apart.
fn prompt_bubble() -> Div {
    div()
        .max_w(relative(0.9))
        .px_3p5()
        .py_2p5()
        .rounded(px(8.))
        .text_size(px(theme::SMALL))
        .bg(theme::bubble())
}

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
    let mut bubble = prompt_bubble();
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
                    .when(fork.is_some(), ev_gui::Styled::flex)
                    .when(!text.is_empty(), |controls| {
                        controls.child(
                            copy_button(row, view, move |v, cx| v.copy_message(key, cx))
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
                .when(!text.is_empty(), ev_gui::Styled::mt_1p5)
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
    .children(image.clone().map(|image| {
        ev_gui::img(image)
            .w(px(w - 2.))
            .h(px(h - 2.))
            .rounded(px(7.))
    }))
    .into_any_element()
}

/// An assistant message: its Markdown, drawn by the caller, and copy and
/// fork controls above it.
pub fn assistant(
    row: usize,
    view: &Entity<SessionView>,
    copy: impl Fn(&mut SessionView, &mut ev_gui::Context<SessionView>) + 'static,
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
                .when(fork.is_some(), ev_gui::Styled::flex)
                .children(fork)
                .child(copy_button(row, view, copy).debug_selector(|| "assistant-copy".into())),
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

// a real press: ev-gui clicks a focused control on the release.
#[cfg(test)]
pub(crate) fn press(cx: &mut ev_gui::VisualTestContext, key: &str) {
    cx.simulate_keystrokes(key);
    cx.simulate_event(ev_gui::KeyUpEvent {
        keystroke: ev_gui::Keystroke::parse(key).unwrap(),
    });
}

/// A call's icon before its text: faint once it ran, a spinner while it
/// runs, red when it failed.
fn mark(status: &Status, icon: Icon) -> Svg {
    let (icon, color) = match status {
        Status::Done | Status::Background(_) | Status::Skipped => (icon, theme::faint()),
        Status::Running => (Icon::Loader, theme::accent()),
        Status::Failed(_) => (icon, theme::danger()),
    };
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
fn file_path(hint: String) -> Div {
    div()
        .flex()
        .min_w_0()
        .truncate()
        .font_family(theme::MONO)
        .font_weight(FontWeight::NORMAL)
        .text_xs()
        .text_color(target_color())
        .debug_selector(|| "file-path".into())
        .child(PathText::new(hint))
}

/// What `tool` did, as its row words it. Most verbs are static, so
/// drawing one copies nothing.
fn verb(tool: &ToolCallItem) -> SharedString {
    tools::call_verb(&tool.call, tool.result.as_ref()).into()
}

/// Neutral verbs take the activity group title's tone; outcomes retain
/// their color.
pub(crate) fn action_color(color: ev_gui::Rgba) -> ev_gui::Rgba {
    if color == theme::text() || color == theme::muted() || color == theme::faint() {
        theme::muted()
    } else {
        color
    }
}

/// What a neutral verb acts on takes the group breakdown's tone, a step
/// quieter than the verb.
pub(crate) fn target_color() -> ev_gui::Rgba {
    theme::faint()
}

/// An action prefix within one shaped label, without another layout node.
pub(crate) fn action_label(
    text: String,
    action_end: usize,
    color: ev_gui::Rgba,
) -> ev_gui::StyledText {
    ev_gui::StyledText::new(text).with_highlights([(
        0..action_end,
        ev_gui::HighlightStyle {
            color: Some(action_color(color).into()),
            ..Default::default()
        },
    )])
}

/// A call's verb, at most part of its row.
fn verb_cell(verb: impl Into<SharedString>, color: ev_gui::Rgba, selector: &'static str) -> Div {
    div()
        .flex_none()
        .max_w(relative(0.45))
        .min_w_0()
        .truncate()
        .debug_selector(move || selector.into())
        .text_color(action_color(color))
        .child(verb.into())
}

/// What a call did in words: the verb, then its argument, a command in
/// mono and other arguments in the text face.
fn call_text(name: &str, verb: impl Into<SharedString>, hint: String, color: ev_gui::Rgba) -> Div {
    let label = div()
        .flex()
        .items_center()
        .min_w_0()
        .text_color(color)
        .child(verb_cell(verb, color, "activity-action"));
    if hint.is_empty() {
        return label;
    }
    let arg = div()
        .ml_1()
        .flex_1()
        .min_w_0()
        .truncate()
        .debug_selector(|| "activity-target".into())
        .text_color(target_color());
    let arg = if matches!(name, "edit_file" | "write_file" | "read_file") {
        file_path(hint).ml_1().flex_1()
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
fn activity_text(
    tool: &ToolCallItem,
    key: Option<Key>,
    cwd: &str,
    color: ev_gui::Rgba,
    views: &ToolCache,
) -> Div {
    if tool.call.name == "ask" {
        return div()
            .flex()
            .items_center()
            .min_w_0()
            .text_color(color)
            .child(verb_cell(verb(tool), color, "activity-action").mr_1())
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_color(target_color())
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
        let host = tools::shell_host(&tool.call);
        return div()
            .flex()
            .items_center()
            .min_w_0()
            .text_color(color)
            .child(verb_cell(verb(tool), color, "activity-shell-action"))
            .child(command_preview(tool, key, views))
            .children(host.map(|host| {
                div()
                    .ml_2()
                    .flex_shrink_0()
                    .max_w(relative(0.35))
                    .min_w_0()
                    .truncate()
                    .text_color(theme::faint())
                    .debug_selector(|| "activity-shell-host".into())
                    .child(format!("on {host}"))
            }));
    }
    if let Some(text) = memory_detail::forgotten_text(tool) {
        return call_text("memory", "Removed memory", text.to_string(), color);
    }
    call_text(
        &tool.call.name,
        verb(tool),
        tools::display_hint_in(tool, cwd),
        color,
    )
}

fn command_preview(tool: &ToolCallItem, key: Option<Key>, views: &ToolCache) -> Div {
    div()
        .ml_2()
        .flex_1()
        .min_w_0()
        .truncate()
        .font_family(theme::MONO)
        .text_xs()
        .text_color(target_color())
        .debug_selector(|| "activity-command-preview".into())
        // a call without its own key is shown uncached, never
        // cached under an unrelated group key.
        .child(key.map_or_else(
            || tools::shell_hint(&tool.call).into(),
            |key| views.shell_hint(key, &tool.call),
        ))
}

fn agent_label(
    key: Key,
    tool: &ToolCallItem,
    color: ev_gui::Rgba,
    (machine, delegation): (&str, Option<&ev_protocol::DelegationState>),
    view: &Entity<SessionView>,
) -> Option<AnyElement> {
    let child = tool.child.as_ref();
    let session = child.map(|c| c.session.as_str()).or_else(|| {
        (tool.call.name == "subagent")
            .then(|| {
                tool.call
                    .arguments
                    .get("session")
                    .and_then(serde_json::Value::as_str)
            })
            .flatten()
    });
    let session = session.filter(|s| !s.is_empty())?;
    let route = child
        .map(|c| c.machine.as_str())
        .filter(|m| !m.is_empty())
        .or_else(|| {
            tool.call
                .arguments
                .get("machine")
                .and_then(serde_json::Value::as_str)
                .filter(|m| !m.is_empty())
        })
        .or_else(|| delegation.map(|d| d.machine.as_str()))
        .unwrap_or_default();
    let machine = crate::subagent::linked_machine(route, machine).to_string();
    let task = tool
        .call
        .arguments
        .get("task")
        .and_then(serde_json::Value::as_str)
        .filter(|task| !task.trim().is_empty())
        .or_else(|| delegation.map(|d| d.task.as_str()))
        .unwrap_or_default();
    let verb = tools::call_verb(&tool.call, tool.result.as_ref());
    Some(
        div()
            .flex()
            .items_center()
            .flex_1()
            .min_w_0()
            .debug_selector(|| "activity-title".into())
            .child(verb_cell(
                if task.is_empty() && !verb.ends_with("agent") {
                    format!("{verb} agent").into()
                } else {
                    SharedString::from(verb)
                },
                color,
                "activity-child-action",
            ))
            .when(!task.trim().is_empty(), |label| {
                label.child(
                    div()
                        .ml_1()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .overflow_hidden()
                        .text_color(target_color())
                        .debug_selector(|| "activity-child-task".into())
                        .child(path::PathText::plain(
                            task.split_whitespace().collect::<Vec<_>>().join(" "),
                        )),
                )
            })
            .child(
                session_link(key, view, machine, session.to_string(), task.to_string())
                    .max_w(relative(0.5))
                    .min_w_0()
                    .truncate(),
            )
            .into_any_element(),
    )
}

fn activity_label(
    key: Key,
    tool: &ToolCallItem,
    cwd: &str,
    (color, expanded): (ev_gui::Rgba, bool),
    (machine, delegation): (&str, Option<&ev_protocol::DelegationState>),
    views: &ToolCache,
    view: &Entity<SessionView>,
) -> AnyElement {
    if let Some(label) = agent_label(key, tool, color, (machine, delegation), view) {
        return label;
    }
    let text = if expanded && memory_detail::forgotten_text(tool).is_some() {
        call_text("memory", "Removed memory", String::new(), color)
    } else {
        activity_text(tool, Some(key), cwd, color, views)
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
    let line = tool
        .call
        .arguments
        .get("start_line")
        .and_then(serde_json::Value::as_u64)
        .and_then(|line| usize::try_from(line).ok())
        .unwrap_or(1);
    let click = view.clone();
    clickable(hashed("read-open", key))
        .debug_selector(|| "read-open-editor".into())
        .flex_1()
        .min_w_0()
        .focusable()
        .tab_index(0)
        .focus(|label| label.bg(theme::hover()))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            click.update(cx, |view, cx| view.open_card_file(key, &path, line, cx));
        })
        .child(label)
        .into_any_element()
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
    show_all: impl Fn(&mut ev_gui::Window, &mut ev_gui::App) + 'static,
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

fn issue_activity_label(tool: &ToolCallItem, label: String, color: ev_gui::Rgba) -> Div {
    let action_end = verb(tool).len();
    let chrome_start = label.rfind(" · ").unwrap_or(label.len());
    let end = label.len();
    div()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_color(target_color())
        .debug_selector(|| "jira-activity-label".into())
        .child(ev_gui::StyledText::new(label).with_highlights([
            (
                0..action_end,
                ev_gui::HighlightStyle {
                    color: Some(action_color(color).into()),
                    ..Default::default()
                },
            ),
            (
                chrome_start..end,
                ev_gui::HighlightStyle {
                    color: Some(theme::faint().into()),
                    ..Default::default()
                },
            ),
        ]))
}

pub fn tool(
    row: usize,
    key: Key,
    tool: &ToolCallItem,
    (status, body, listing, shown): (&Status, &Body, Option<Listing<'_>>, Shown),
    (machine, cwd, delegation): (&str, &str, Option<&ev_protocol::DelegationState>),
    views: &ToolCache,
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
            if let Some(label) = tools::mcp::issue_label(&tool.call, result, mcp_preview) {
                issue_activity_label(tool, label, color).into_any_element()
            } else {
                let scope = (machine, delegation);
                activity_label(key, tool, cwd, (color, expanded), scope, views, view)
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
        let show_all = move |_: &mut ev_gui::Window, cx: &mut ev_gui::App| {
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

fn live_hint(mut line: ev_gui::Stateful<Div>, shown: &Shown) -> ev_gui::Stateful<Div> {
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
    let toggle = view.clone();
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
    let click = view.clone();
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
        .child(tools::display_hint(tool));
    div()
        .flex()
        .items_center()
        .h(px(24.))
        .text_size(px(theme::ACTIVITY_TEXT))
        .text_color(target_color())
        .pl(px(DISCLOSURE_WIDTH))
        .child(mark(status, Icon::Bookmark))
        .child(verb_cell(verb(tool), theme::faint(), "activity-action"))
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
                .text_color(target_color())
                .debug_selector(|| "activity-title".into())
                .child(action_label(ran, 3, theme::faint())),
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
                .text_color(target_color())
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

type Toggle = Box<dyn Fn(&ev_gui::ClickEvent, &mut ev_gui::Window, &mut ev_gui::App) + 'static>;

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

fn test_mark(icon: Icon, color: ev_gui::Rgba) -> Div {
    div()
        .w(px(TEST_MARK))
        .flex_none()
        .flex()
        .items_center()
        .child(icons::icon(icon, 13., color))
}

/// A test file keeps its target neutral; its mark and summary carry failure.
pub fn test_file(
    row: usize,
    file: &TestFile,
    cwd: &str,
    open: bool,
    toggle: impl Fn(&ev_gui::ClickEvent, &mut ev_gui::Window, &mut ev_gui::App) + 'static,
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
    .child(test_mark(Icon::FileCode, color))
    .child(
        div()
            .min_w_0()
            .truncate()
            .text_color(target_color())
            .child(if file.is_path {
                file_path(test_file_label(&file.name, true, cwd)).into_any_element()
            } else {
                div().child(file.name.clone()).into_any_element()
            }),
    )
    .child(
        div()
            .flex_none()
            .text_color(color)
            .child(format!(", {}", file.summary)),
    );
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
    toggle: impl Fn(&ev_gui::ClickEvent, &mut ev_gui::Window, &mut ev_gui::App) + 'static,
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
            call_text("plan", "Updated plan:", plan.title.clone(), theme::muted())
                .flex_1()
                .debug_selector(|| "activity-title".into()),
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

/// A section of thinking and tool calls, shown as one line until opened.
#[allow(clippy::too_many_arguments)]
pub fn activity(
    row: usize,
    key: Key,
    calls: &[&ToolCallItem],
    last_key: Option<Key>,
    cwd: &str,
    open: bool,
    (running, failed): (bool, usize),
    thinking: usize,
    views: &ToolCache,
    view: &Entity<SessionView>,
) -> AnyElement {
    let view = view.clone();
    let status = if running {
        Status::Running
    } else if failed > 0 {
        Status::Failed(String::new())
    } else {
        group_status(calls)
    };
    // aggregate activity can stay live for thinking or an earlier process.
    let last = calls.last().filter(|call| running && call.result.is_none());
    let line = call_line(ElementId::NamedInteger("activity".into(), row as u64))
        .debug_selector(|| "activity-group-toggle".into())
        .on_click(move |_, _, cx| {
            view.update(cx, |v, cx| v.toggle_activity(key, cx));
        })
        .child(chevron(open))
        .child(mark(&status, Icon::ChartGantt))
        .child(
            div()
                .flex_none()
                .text_color(theme::muted())
                .debug_selector(|| "activity-title".into())
                .child(group_summary::group_label(calls, thinking)),
        );
    let line = line.when(!calls.is_empty() && thinking > 0, |line| {
        line.child(
            div()
                .ml_2()
                .text_color(theme::faint())
                .text_xs()
                .debug_selector(|| "activity-thinking-count".into())
                .child(tools::plural(thinking, "thought", "thoughts")),
        )
    });
    let line = if let Some(call) = last {
        line.child(
            div()
                .ml_2()
                .min_w_0()
                .debug_selector(|| "activity-command-preview".into())
                .child(activity_text(call, last_key, cwd, theme::faint(), views)),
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
                .debug_selector(|| "activity-tally".into())
                .child(if calls.is_empty() {
                    String::new()
                } else {
                    group_summary::tally(calls)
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

/// layout follows all metadata displayed by the shared group header: this
/// takes the group's calls one at a time and hashes what the header says
/// of them, so that a layout walks a section without collecting it.
#[derive(Default)]
pub(crate) struct GroupShape {
    summary: group_summary::Facts,
    changes: (u64, u64),
    tests: Option<(u64, u64)>,
    timing: tools::timing::Group,
}

impl GroupShape {
    pub(crate) fn add(&mut self, call: &ToolCallItem) {
        self.summary.add(call);
        let (added, removed) = tools::changes(&call.call, call.result.as_ref());
        self.changes = (self.changes.0 + added, self.changes.1 + removed);
        if let Some((tests, failed)) = tools::group_tests(&[call]) {
            let (t, f) = self.tests.unwrap_or_default();
            self.tests = Some((t + tests, f + failed));
        }
        self.timing.add(call);
    }
}

impl std::hash::Hash for GroupShape {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.summary.hash(state);
        self.changes.hash(state);
        self.tests.hash(state);
        self.timing.shown().hash(state);
    }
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
    let (tests, failed) = tools::group_tests(calls)?;
    let ran = format!("Ran {}", tools::count_tests(tests, 0));
    Some(
        div()
            .ml_2()
            .flex_none()
            .flex()
            .text_size(px(theme::ACTIVITY_TEXT))
            .text_color(target_color())
            .child(action_label(ran, 3, theme::faint()))
            .when(failed > 0, |d| {
                d.child(
                    div()
                        .text_color(theme::danger())
                        .child(format!(", {failed} failed")),
                )
            }),
    )
}

/// `activity` already counts non-zero exits as failures; this covers a call
/// recorded as both skipped and failed, which that count leaves out.
fn group_status(calls: &[&ToolCallItem]) -> Status {
    let erred = calls
        .iter()
        .any(|c| c.result.as_ref().is_some_and(|r| r.failed || r.interrupted));
    if erred {
        Status::Failed(String::new())
    } else {
        Status::Done
    }
}

/// The lines a group added and removed, as diff colors show them.
fn sums(calls: &[&ToolCallItem]) -> Vec<(String, Tone)> {
    let (added, removed) = tools::group_changes(calls);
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
) -> Stateful<Div> {
    let name = crate::session::short(&session).to_string();
    session_link_named("child-name", key, view, machine, session, task, name)
}

/// A link to another session: a subagent's child, or a note's sender. `id`
/// separates the two element identities a row can hold.
fn session_link_named(
    id: &'static str,
    key: Key,
    view: &Entity<SessionView>,
    machine: String,
    session: String,
    task: String,
    name: String,
) -> Stateful<Div> {
    let tooltip = view.clone();
    let tooltip_machine = machine.clone();
    let tooltip_session = session.clone();
    let mouse = view.clone();
    clickable(hashed(id, key))
        .debug_selector(|| "activity-child-name".into())
        .ml_1()
        .flex_none()
        .tooltip(move |_, cx| {
            let tip = tooltip
                .read(cx)
                .agent_tip(key, &tooltip_machine, &tooltip_session, &task);
            cx.new(|_| tip).into()
        })
        .rounded_md()
        .text_color(theme::link())
        .hover(|link| link.bg(theme::selected()))
        .focusable()
        .tab_index(0)
        .focus(|link| link.bg(theme::selected()))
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

fn output_block(id: &'static str, text: String, color: ev_gui::Rgba) -> Stateful<Div> {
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
    show_all: impl Fn(&mut ev_gui::Window, &mut ev_gui::App) + 'static,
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
    toggle: impl Fn(&mut ev_gui::Window, &mut ev_gui::App) + 'static,
) -> Stateful<Div> {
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
        .on_click(move |_, window, cx| toggle(window, cx))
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
    let end = text.floor_char_boundary(EXPANDED_CHARS);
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
        None => ("Requested approval".to_string(), theme::accent()),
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

pub fn peer_sent(
    key: Key,
    tool: &ToolCallItem,
    summary: &str,
    delivery: Delivery,
    machine: &str,
    expanded: bool,
    view: &Entity<SessionView>,
) -> AnyElement {
    let call_status = tools::status(&tool.call, tool.result.as_ref());
    let action = if matches!(call_status, Status::Failed(_)) {
        theme::danger()
    } else {
        theme::faint()
    };
    let recipients = tool
        .call
        .arguments
        .get("recipients")
        .and_then(serde_json::Value::as_array);
    let mut header = div()
        .flex()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_color(target_color())
        .debug_selector(|| "peer-sent-header".into())
        .child(verb_cell(verb(tool), action, "activity-action"));
    if let Some([recipient]) = recipients.map(Vec::as_slice)
        && let Some(link) = peer_recipient(key, recipient, machine, view)
    {
        header = header.child(link);
    } else {
        header = header.child(format!(
            " {}",
            tools::plural(recipients.map_or(0, Vec::len), "session", "sessions")
        ));
    }
    // the last paragraph of the summary is the delivery sentence itself.
    let status = summary.rsplit("\n\n").next().unwrap_or_default();
    let toggle = view.clone();
    let line = call_line(hashed("peer-sent", key))
        .debug_selector(|| "peer-sent-row".into())
        .focusable()
        .tab_index(0)
        .on_click(move |_, _, cx| {
            toggle.update(cx, |v, cx| v.toggle_full(key, cx));
        })
        .child(chevron(expanded))
        .child(mark(&call_status, tool_icon("session_send")))
        .child(header)
        .child(
            div()
                .ml_3()
                .flex_none()
                .text_sm()
                .text_color(theme::faint())
                .child(delivery.label()),
        );
    let mut card = div().id(hashed("peer-note", key)).child(line);
    if expanded {
        if let Some(recipients) = recipients.filter(|recipients| recipients.len() > 1) {
            for (index, recipient) in recipients.iter().enumerate() {
                if let Some(link) = peer_recipient(key, recipient, machine, view) {
                    card = card.child(
                        div()
                            .id(("peer-recipient", index))
                            .pl(px(DISCLOSURE_WIDTH + MARK_WIDTH))
                            .child(link),
                    );
                }
            }
        }
        if delivery != Delivery::Accepted {
            card = card.child(
                div()
                    .pl(px(DISCLOSURE_WIDTH + MARK_WIDTH))
                    .text_sm()
                    .text_color(theme::muted())
                    .child(status.to_owned()),
            );
        }
        let body = tool
            .call
            .arguments
            .get("text")
            .and_then(serde_json::Value::as_str)
            .unwrap_or_default()
            .to_owned();
        card = card.child(
            div()
                .debug_selector(|| "peer-sent-body".into())
                .pl(px(DISCLOSURE_WIDTH + MARK_WIDTH))
                .py_1()
                .text_size(px(theme::ACTIVITY_TEXT))
                .text_color(theme::muted())
                .child(body),
        );
    }
    card.into_any_element()
}

fn peer_recipient(
    key: Key,
    recipient: &serde_json::Value,
    machine: &str,
    view: &Entity<SessionView>,
) -> Option<AnyElement> {
    let session = recipient
        .get("session")?
        .as_str()
        .filter(|s| !s.is_empty())?;
    let route = recipient
        .get("machine")
        .and_then(serde_json::Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(machine);
    Some(
        session_link(
            key,
            view,
            route.to_owned(),
            session.to_owned(),
            String::new(),
        )
        .into_any_element(),
    )
}

pub fn peer_mail(
    key: Key,
    mail: &ev_protocol::peer::Mail,
    delivered: bool,
    machine: String,
    full: bool,
    view: &Entity<SessionView>,
) -> AnyElement {
    let mut card = div()
        .debug_selector(|| "peer-mail-note".into())
        .max_w(relative(0.9))
        .px_3p5()
        .py_2p5()
        .rounded(px(8.))
        .bg(theme::bubble())
        .flex()
        .flex_col()
        .gap_1()
        .child(
            div()
                .flex()
                .flex_wrap()
                .min_w_0()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .min_w_0()
                        .items_center()
                        .text_sm()
                        .text_color(theme::faint())
                        .child("Received a note claiming to be from")
                        .child(session_link_named(
                            "peer-name",
                            key,
                            view,
                            machine,
                            mail.from.session.clone(),
                            String::new(),
                            "another session".into(),
                        )),
                )
                .child(
                    div()
                        .debug_selector(|| "peer-mail-status".into())
                        .flex_none()
                        .text_sm()
                        .text_color(theme::faint())
                        .child(if delivered { "Delivered" } else { "Waiting" }),
                ),
        )
        .child(peer_preview(&mail.text, full));
    if full {
        for evidence in &mail.evidence {
            card = card.child(div().text_color(theme::muted()).child(format!(
                "Sender-provided evidence: {} · record {} · {}{}\n{}",
                evidence.source.session,
                evidence.seq,
                evidence.digest,
                if evidence.truncated {
                    " · truncated"
                } else {
                    ""
                },
                evidence.text
            )));
        }
    }
    if mail.text.chars().count() > PEER_PREVIEW_CHARS || !mail.evidence.is_empty() {
        let toggle = view.clone();
        card = card.child(
            link_button(hashed("peer-mail-full", key))
                .on_click(move |_, _, cx| toggle.update(cx, |v, cx| v.toggle_full(key, cx)))
                .child(if full { "Show less" } else { "Show details" }),
        );
    }
    div().flex().items_start().child(card).into_any_element()
}

pub fn peer_history(key: Key, text: &str, full: bool, view: &Entity<SessionView>) -> AnyElement {
    let mut card = div()
        .w_full()
        .p_4()
        .bg(theme::raised())
        .border_l_2()
        .border_color(theme::muted())
        .flex()
        .flex_col()
        .gap_2()
        .child(div().text_color(theme::muted()).child("Earlier peer note"))
        .child(peer_preview(text, full));
    if text.chars().count() > PEER_PREVIEW_CHARS {
        let toggle = view.clone();
        card = card.child(
            link_button(hashed("peer-history-full", key))
                .on_click(move |_, _, cx| toggle.update(cx, |v, cx| v.toggle_full(key, cx)))
                .child(if full { "Show less" } else { "Show full note" }),
        );
    }
    card.into_any_element()
}

/// Characters of a note a collapsed card shows.
const PEER_PREVIEW_CHARS: usize = 400;

fn peer_preview(text: &str, full: bool) -> String {
    if full || text.chars().count() <= PEER_PREVIEW_CHARS {
        return text.to_owned();
    }
    format!(
        "{}...",
        text.chars().take(PEER_PREVIEW_CHARS).collect::<String>()
    )
}

pub fn note(note: &Note, cwd: &str) -> AnyElement {
    if let Note::Voice { voice, .. } = note
        && voice.action == ev_protocol::VOICE_UTTERANCE
    {
        return crate::voice::spoken(&voice.role, &voice.text, false);
    }
    let text = match note {
        Note::ModeTransition { transition, .. } => {
            return rule_note(mode_transition_label(*transition))
                .line_height(px(16.))
                .debug_selector(|| "mode-transition-separator".into())
                .into_any_element();
        }
        // `note_card` draws these itself and never gets here.
        Note::PeerMail { .. }
        | Note::PeerMailHistory { .. }
        | Note::ForkCreated { .. }
        | Note::ForkOrigin { .. } => return div().into_any_element(),
        Note::DiagramRepair(repair) => {
            let status = if repair.status == "requested" {
                "interrupted"
            } else {
                &repair.status
            };
            return diagram_repair(repair, status);
        }
        Note::Discard { text, reason, .. } => format!("Discarded {text:?}: {reason}"),
        Note::CompactRequested { .. } => return compact_requested(),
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

/// A turn that the reader's `/compact` started opens with the command as
/// its prompt; the compaction's note follows. It has no copy or fork
/// controls: there is no message to copy or fork from.
fn compact_requested() -> AnyElement {
    div()
        .flex()
        .items_start()
        .debug_selector(|| "compact-requested".into())
        .child(prompt_bubble().child(ev_protocol::COMPACT_LABEL))
        .into_any_element()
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
        .text_color(ev_gui::rgb(0x00b7_791f))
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

pub(crate) fn mode_transition_label(transition: ev_protocol::ModeTransition) -> &'static str {
    use ev_protocol::ModeTransition::{
        GoalCleared, GoalPaused, GoalReplaced, GoalResumed, GoalStarted, GoalVerified, PlanEntered,
        PlanExited, PlanImplemented,
    };
    match transition {
        PlanEntered => "Entered Plan mode",
        PlanExited => "Left Plan mode",
        PlanImplemented { goal: true } => "Plan accepted - Goal started",
        PlanImplemented { goal: false } => "Plan accepted for implementation",
        GoalStarted => "Goal started",
        GoalReplaced => "Goal replaced",
        GoalPaused => "Goal paused",
        GoalResumed => "Goal resumed",
        GoalVerified => "Goal verified",
        GoalCleared => "Goal cleared",
    }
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
    on_toggle: impl Fn(&mut ev_gui::App) + 'static,
) -> AnyElement {
    let (label, detail) = if interrupted {
        ("Thought", Some("(interrupted)".to_owned()))
    } else if !ended {
        ("Thinking...", None)
    } else if let Some(ms) = duration_ms {
        ("Thought", Some(format!("for {}", thinking_duration(ms))))
    } else {
        ("Thought", None)
    };
    let line = call_line(ElementId::NamedInteger("thinking".into(), row as u64))
        .debug_selector(|| "thinking-toggle".into())
        .on_click(move |_, _, cx| on_toggle(cx))
        .child(chevron(open))
        .child(mark(&Status::Done, Icon::Brain))
        .child(
            div()
                .debug_selector(|| "activity-title".into())
                .flex()
                .gap_1()
                .text_color(theme::faint())
                .child(label)
                .children(detail.map(|text| div().child(text))),
        )
        .when(truncated, |line| {
            line.child(
                div()
                    .ml_1()
                    .text_color(theme::faint())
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

/// What ev showed the model of its memory, as a quiet line like a call's:
/// how many facts and of which levels; open, each fact with its level.
pub fn recalled(
    row: usize,
    recall: &ev_protocol::Recall,
    open: bool,
    on_toggle: impl Fn(&mut ev_gui::App) + 'static,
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
    let line = call_line(ElementId::NamedInteger("recalled".into(), row as u64))
        .on_click(move |_, _, cx| on_toggle(cx))
        .child(chevron(open))
        .child(mark(&Status::Done, Icon::Bookmark))
        .child(call_text(
            "memory",
            "Recalled",
            tools::plural(n, "memory", "memories"),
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
mod action_tests;

#[cfg(test)]
mod activity_tests;

#[cfg(test)]
mod selection_identity_tests;

#[cfg(test)]
mod setup_tests;

#[cfg(test)]
mod tests;
