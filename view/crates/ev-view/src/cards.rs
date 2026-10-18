//! The rows of a transcript: turn headers and footers, messages, tool
//! calls and runs of them, approvals, and notes.

use ev_protocol::{Approval, Decision, Note, ToolCallItem, Turn};
use gpui::{
    AnyElement, ClipboardItem, Div, ElementId, Entity, FontWeight, IntoElement, MouseButton,
    ParentElement, SharedString, Stateful, Styled, div, prelude::*, px, relative,
};

use crate::markdown::{self, Block};
use crate::session::{SessionView, short};
use crate::theme;
use crate::tools::{self, Body, Status};

/// The most text an expanded call lays out, so one huge result cannot
/// stall the window.
const EXPANDED_CHARS: usize = 20_000;
/// How many lines of output an expanded call shows before "Show all".
const EXPANDED_LINES: usize = 40;

/// A disclosure mark: open or closed.
pub fn chevron(open: bool) -> Div {
    div()
        .w(px(14.))
        .flex_none()
        .text_xs()
        .text_color(theme::faint())
        .child(if open { "▾" } else { "▸" })
}

/// A small text button that copies `text`; it shows while the pointer is
/// over its message.
fn copy_button(id: ElementId, text: &str) -> impl IntoElement {
    let text = text.to_string();
    div()
        .id(id)
        .px_2()
        .rounded_md()
        .text_xs()
        .text_color(gpui::transparent_black())
        .group_hover("message", |b| b.text_color(theme::faint()))
        .cursor_pointer()
        .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
        .child("Copy")
}

/// A row that clicks: it takes the press, so that a click never starts a
/// window drag in the bar above.
pub fn clickable(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
}

/// A strip that moves the window when dragged and zooms it on a double
/// click, as a title bar does.
pub fn drag_region(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .on_mouse_down(MouseButton::Left, |e, window, _| {
            if e.click_count == 2 {
                window.titlebar_double_click();
            } else {
                window.start_window_move();
            }
        })
}

pub fn turn_header(
    turn: &Turn,
    number: usize,
    entry: usize,
    collapsed: Option<&str>,
    view: &Entity<SessionView>,
) -> AnyElement {
    let view = view.clone();
    let state = match &turn.end {
        None => Some(("running", theme::accent())),
        Some((_, end)) if end.status == "done" || end.status.is_empty() => None,
        Some((_, end)) if end.status == "failed" => Some(("failed", theme::danger())),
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
                .text_sm()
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
    row.into_any_element()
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
            "{} in · {} out",
            theme::tokens(end.usage.input_tokens),
            theme::tokens(end.usage.output_tokens)
        )));
    if !end.error.is_empty() {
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
const PROMPT_LINES: usize = 12;

pub fn user(
    row: usize,
    key: (usize, usize),
    text: &str,
    full: bool,
    view: &Entity<SessionView>,
) -> AnyElement {
    let text = text.trim();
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
        .ml_2()
        .max_w(relative(0.82))
        .px_4()
        .py_2p5()
        .rounded_xl()
        .bg(theme::raised())
        .border_1()
        .border_color(theme::border())
        .child(shown);
    if long {
        let view = view.clone();
        bubble = bubble.child(
            div().pt_1().flex().child(
                clickable(ElementId::NamedInteger("more".into(), row as u64))
                    .px_1()
                    .mx(px(-4.))
                    .rounded_sm()
                    .text_sm()
                    .text_color(theme::link())
                    .hover(|b| b.bg(theme::hover()))
                    .on_click(move |_, _, cx| view.update(cx, |v, cx| v.toggle_full(key, cx)))
                    .child(if full {
                        "Show less".to_string()
                    } else {
                        format!("Show more ({} lines)", lines - PROMPT_LINES)
                    }),
            ),
        );
    }
    div()
        .group("message")
        .flex()
        .justify_end()
        .items_start()
        .child(div().mt_2().flex_none().child(copy_button(
            ElementId::NamedInteger("copy".into(), row as u64),
            text,
        )))
        .child(bubble)
        .into_any_element()
}

pub fn assistant(row: usize, text: &str, blocks: &[Block], interrupted: bool) -> AnyElement {
    let mut message = div()
        .group("message")
        .relative()
        .child(markdown::render(blocks));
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
        .child(div().absolute().top(px(-22.)).right_0().child(copy_button(
            ElementId::NamedInteger("copy".into(), row as u64),
            text,
        )))
        .into_any_element()
}

/// A dot for a call that is still running or that failed; nothing for
/// one that went well.
fn status_dot(status: &Status) -> Div {
    let color = match status {
        Status::Running => Some(theme::accent()),
        Status::Done | Status::Background(_) => None,
        Status::Failed(_) => Some(theme::danger()),
    };
    let dot = div().w(px(12.)).flex_none().flex().items_center();
    match color {
        Some(color) => dot.child(div().size(px(6.)).rounded_full().bg(color)),
        None => dot,
    }
}

/// The part of a line after its verb: a command in mono, other arguments
/// in the text face.
fn argument(name: &str, hint: String) -> Div {
    let arg = div()
        .child(hint)
        .ml_1p5()
        .flex_1()
        .min_w_0()
        .truncate()
        .text_color(theme::muted());
    if name == "shell" {
        arg.font_family(theme::MONO).text_xs()
    } else {
        arg
    }
}

/// What a reader opened of a call: its output, and all of it.
#[derive(Debug, Clone, Copy)]
pub struct Shown {
    pub expanded: bool,
    pub full: bool,
}

pub fn tool(
    row: usize,
    key: (usize, usize),
    tool: &ToolCallItem,
    (status, body, shown): (&Status, &Body, Shown),
    machine: &str,
    view: &Entity<SessionView>,
) -> AnyElement {
    let expanded = shown.expanded;
    let toggle = view.clone();
    let mark = if expanded {
        chevron(true)
    } else {
        // a closed call shows its mark only under the pointer.
        chevron(false)
            .text_color(gpui::transparent_black())
            .group_hover("call", |c| c.text_color(theme::faint()))
    };
    let mut line = clickable(ElementId::NamedInteger("tool".into(), row as u64))
        .group("call")
        .flex()
        .items_center()
        .h(px(28.))
        .px_2()
        .rounded_md()
        .text_sm()
        .hover(|line| line.bg(theme::hover()))
        .on_click(move |_, _, cx| toggle.update(cx, |v, cx| v.toggle(key, cx)))
        .child(mark)
        .child(
            div()
                .flex_none()
                .text_color(theme::text())
                .child(tools::verb(&tool.call.name).to_string()),
        )
        .child(argument(&tool.call.name, tools::hint(&tool.call)));
    if let Some(child) = &tool.child {
        let machine = if child.machine.is_empty() {
            machine.to_string()
        } else {
            child.machine.clone()
        };
        line = line.child(child_link(row, view, machine, child.session.clone()));
    }
    let detail = match status {
        Status::Failed(why) => div().text_color(theme::danger()).child(why.clone()),
        Status::Running => div().text_color(theme::accent()).child("running"),
        Status::Background(_) => div().text_color(theme::faint()).child(status.label()),
        Status::Done => div().text_color(theme::faint()).child(
            tool.result
                .as_ref()
                .map(|r| theme::duration((r.time - tool.time).num_milliseconds()))
                .unwrap_or_default(),
        ),
    };
    line = line
        .child(div().ml_3().flex_none().text_xs().child(detail))
        .child(status_dot(status).ml_2());
    let mut card = div().flex().flex_col().child(line);
    if expanded {
        let more = view.clone();
        let show_all = move |_: &gpui::ClickEvent, _: &mut gpui::Window, cx: &mut gpui::App| {
            more.update(cx, |v, cx| v.toggle_full(key, cx));
        };
        card = card.child(expanded_body(body, row, shown.full, show_all));
    }
    card.into_any_element()
}

/// A run of calls between two messages, shown as one line until opened.
pub fn run(
    key: (usize, usize),
    calls: &[&ToolCallItem],
    open: bool,
    running: bool,
    view: &Entity<SessionView>,
) -> AnyElement {
    let view = view.clone();
    let failed = calls
        .iter()
        .any(|c| c.result.as_ref().is_some_and(|r| r.failed || r.interrupted));
    let mut line = clickable(ElementId::NamedInteger(
        "run".into(),
        (key.0 as u64) << 32 | key.1 as u64,
    ))
    .flex()
    .items_center()
    .h(px(28.))
    .px_2()
    .rounded_md()
    .text_sm()
    .hover(|line| line.bg(theme::hover()))
    .on_click(move |_, _, cx| view.update(cx, |v, cx| v.toggle_run(key, cx)))
    .child(chevron(open))
    .child(
        div()
            .flex_none()
            .text_color(theme::muted())
            .child(format!("{} tool calls", calls.len())),
    );
    let last = calls.last().filter(|_| running);
    line = match last {
        Some(call) => line.child(
            div()
                .ml_3()
                .flex_1()
                .min_w_0()
                .flex()
                .items_center()
                .child(
                    div()
                        .size(px(6.))
                        .flex_none()
                        .rounded_full()
                        .bg(theme::accent()),
                )
                .child(
                    div()
                        .ml_2()
                        .flex_none()
                        .text_color(theme::text())
                        .child(tools::verb(&call.call.name).to_string()),
                )
                .child(argument(&call.call.name, tools::hint(&call.call))),
        ),
        None => line.child(
            div()
                .ml_3()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(theme::faint())
                .child(tools::tally(calls.iter().map(|c| c.call.name.as_str()))),
        ),
    };
    if failed && last.is_none() {
        line = line.child(status_dot(&Status::Failed(String::new())).ml_2());
    }
    line.into_any_element()
}

fn child_link(
    row: usize,
    view: &Entity<SessionView>,
    machine: String,
    session: String,
) -> impl IntoElement {
    let view = view.clone();
    let text = format!("Open {} on {machine}", short(&session));
    clickable(ElementId::NamedInteger("child".into(), row as u64))
        .ml_3()
        .flex_none()
        .px_2()
        .rounded_md()
        .text_xs()
        .text_color(theme::link())
        .hover(|link| link.bg(theme::selected()))
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            let (machine, session) = (machine.clone(), session.clone());
            view.update(cx, |_, cx| {
                cx.emit(crate::session::OpenSession { machine, session });
            });
        })
        .child(text)
}

fn output_block(text: String, color: gpui::Rgba) -> Div {
    div()
        .px_4()
        .py_3()
        .font_family(theme::MONO)
        .text_xs()
        .text_color(color)
        .child(text)
}

/// Text cut to its first lines, unless the reader asked for all, and how
/// many lines it left out.
fn clip(text: &str, full: bool) -> (String, usize) {
    let text = cap(text.trim_end());
    if full {
        return (text, 0);
    }
    let total = text.lines().count();
    if total <= EXPANDED_LINES + 5 {
        return (text, 0);
    }
    let shown: Vec<&str> = text.lines().take(EXPANDED_LINES).collect();
    (shown.join("\n"), total - EXPANDED_LINES)
}

fn expanded_body(
    body: &Body,
    row: usize,
    full: bool,
    show_all: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> Div {
    let panel = div()
        .ml(px(22.))
        .mt_1()
        .mb_2()
        .flex()
        .flex_col()
        .rounded_lg()
        .overflow_hidden()
        .bg(theme::code_bg());
    let empty = |text: &str| text.trim().is_empty();
    let output = |text: &str, color| {
        let (text, hidden) = clip(text, full);
        let block = output_block(text, color);
        if hidden == 0 {
            return block;
        }
        block.child(
            div().pt_2().flex().child(
                clickable(ElementId::NamedInteger("all".into(), row as u64))
                    .px_1()
                    .mx(px(-4.))
                    .rounded_sm()
                    .font_family(theme::SANS)
                    .text_color(theme::link())
                    .hover(|b| b.bg(theme::hover()))
                    .on_click(show_all)
                    .child(format!("Show all ({hidden} more lines)")),
            ),
        )
    };
    match body {
        Body::Text(text) if empty(text) => {
            panel.child(output_block("no output".into(), theme::faint()))
        }
        Body::Text(text) => panel.child(output(text, theme::code())),
        Body::Command {
            command,
            output: out,
        } => {
            let panel = panel.child(
                output_block(format!("$ {}", command.trim()), theme::text())
                    .border_b_1()
                    .border_color(theme::border()),
            );
            if empty(out) {
                panel.child(output_block("no output".into(), theme::faint()))
            } else {
                panel.child(output(out, theme::muted()))
            }
        }
        Body::Diff { old, new, result } => panel
            .child(diff_side(old, "- ", theme::removed()))
            .child(diff_side(new, "+ ", theme::added()))
            .child(
                output_block(cap(result), theme::faint())
                    .border_t_1()
                    .border_color(theme::border()),
            ),
    }
}

fn diff_side(text: &str, prefix: &str, color: gpui::Rgba) -> Div {
    let lines: Vec<String> = cap(text)
        .lines()
        .map(|line| format!("{prefix}{line}"))
        .collect();
    output_block(lines.join("\n"), color).py_2()
}

fn cap(text: &str) -> String {
    if text.len() <= EXPANDED_CHARS {
        return text.to_string();
    }
    let mut end = EXPANDED_CHARS;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}\n... {} more characters", &text[..end], text.len() - end)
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

pub fn approval(
    approval: &Approval,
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
    let line = div()
        .flex()
        .items_center()
        .h(px(28.))
        .px_2()
        .text_sm()
        .child(div().w(px(14.)).flex_none())
        .child(div().flex_none().text_color(color).child(state))
        .child(
            div()
                .ml_1p5()
                .min_w_0()
                .truncate()
                .text_color(theme::muted())
                .child(SharedString::from(format!(
                    "{} · {}",
                    approval.tool, approval.effect
                ))),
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
        .child(actions)
        .into_any_element()
}

pub fn capitalize(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().chain(chars).collect())
        .unwrap_or_default()
}

pub fn note(note: &Note) -> AnyElement {
    let text = match note {
        Note::Discard { text, reason, .. } => format!("Discarded {text:?}: {reason}"),
        Note::Compact { .. } => "Earlier messages compacted for the model".into(),
        Note::Close { .. } => "Session closed".into(),
        Note::Error(err) => format!("Could not read {err}"),
    };
    div()
        .flex()
        .items_center()
        .text_xs()
        .text_color(theme::faint())
        .child(div().w(px(24.)).h(px(1.)).bg(theme::border()))
        .child(div().mx_2().child(text))
        .child(div().flex_1().h(px(1.)).bg(theme::border()))
        .into_any_element()
}
