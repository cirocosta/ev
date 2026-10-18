//! The rows of a transcript: turn headers, messages, tool cards,
//! approvals, and notes.

use ev_protocol::{Approval, Decision, Note, ToolCallItem, Turn};
use gpui::{
    AnyElement, ClipboardItem, Div, ElementId, Entity, FontWeight, IntoElement, ParentElement,
    SharedString, Styled, div, prelude::*,
};

use crate::markdown::{self, Block};
use crate::session::{SessionView, short};
use crate::theme;
use crate::tools::{self, Body, Status};

/// How many lines of output a collapsed tool card shows.
const PREVIEW_LINES: usize = 3;
/// The most text an expanded card lays out, so one huge result cannot
/// stall the window.
const EXPANDED_CHARS: usize = 20_000;

fn label(text: &str) -> Div {
    div()
        .text_xs()
        .text_color(theme::muted())
        .child(SharedString::from(text.to_uppercase()))
}

/// A small text button that copies `text`.
fn copy_button(id: ElementId, text: &str) -> impl IntoElement {
    let text = text.to_string();
    div()
        .id(id)
        .text_xs()
        .text_color(theme::muted())
        .cursor_pointer()
        .hover(|button| button.text_color(theme::text()))
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(text.clone())))
        .child("copy")
}

fn message_label(name: &str, row: usize, text: &str) -> Div {
    div()
        .flex()
        .justify_between()
        .child(label(name))
        .child(copy_button(
            ElementId::NamedInteger("copy".into(), row as u64),
            text,
        ))
}

pub fn turn_header(turn: &Turn, number: usize) -> AnyElement {
    let now = chrono::Utc::now().fixed_offset();
    let (status, usage) = match &turn.end {
        Some((_, end)) => (
            end.status.clone(),
            format!(
                "{} in / {} out",
                end.usage.input_tokens, end.usage.output_tokens
            ),
        ),
        None => ("running".to_string(), String::new()),
    };
    // text set straight into a flex row gets no gap, so each part is a box.
    div()
        .mt_4()
        .pb_1()
        .flex()
        .border_b_1()
        .border_color(theme::border())
        .text_sm()
        .text_color(theme::muted())
        .child(
            div()
                .text_color(theme::text())
                .child(format!("Turn {number}")),
        )
        .child(
            div()
                .ml_3()
                .child(turn.start.format("%H:%M:%S").to_string()),
        )
        .child(div().ml_3().child(status))
        .child(
            div()
                .ml_3()
                .child(format!("{}s", turn.duration(now).num_seconds())),
        )
        .child(div().ml_auto().font_family(theme::MONO).child(usage))
        .into_any_element()
}

pub fn turn_error(error: &str) -> AnyElement {
    div()
        .text_sm()
        .text_color(theme::danger())
        .child(format!("the turn failed: {error}"))
        .into_any_element()
}

pub fn user(row: usize, text: &str) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(message_label("you", row, text))
        .child(
            div()
                .bg(theme::raised())
                .rounded_md()
                .px_3()
                .py_2()
                .child(text.to_string()),
        )
        .into_any_element()
}

pub fn assistant(row: usize, text: &str, blocks: &[Block], interrupted: bool) -> AnyElement {
    let name = if interrupted {
        "ev (interrupted)"
    } else {
        "ev"
    };
    div()
        .flex()
        .flex_col()
        .gap_1()
        .child(message_label(name, row, text))
        .child(markdown::render(blocks))
        .into_any_element()
}

pub fn tool(
    row: usize,
    key: (usize, usize),
    tool: &ToolCallItem,
    expanded: bool,
    machine: &str,
    view: &Entity<SessionView>,
) -> AnyElement {
    let status = tools::status(&tool.call, tool.result.as_ref());
    let status_color = match status {
        Status::Running => theme::accent(),
        Status::Done => theme::muted(),
        Status::Failed(_) => theme::danger(),
    };
    let duration = tool
        .result
        .as_ref()
        .map(|r| seconds((r.time - tool.time).num_milliseconds()))
        .unwrap_or_default();
    let toggle = view.clone();
    let header = div()
        .id(ElementId::NamedInteger("tool".into(), row as u64))
        .flex()
        .items_center()
        .px_3()
        .py_1()
        .bg(theme::raised())
        .font_family(theme::MONO)
        .text_sm()
        .cursor_pointer()
        .on_click(move |_, _, cx| toggle.update(cx, |v, cx| v.toggle(key, cx)))
        .child(
            div()
                .flex_none()
                .text_color(theme::muted())
                .child(if expanded { "▾" } else { "▸" }),
        )
        .child(
            div()
                .ml_2()
                .flex_none()
                .text_color(theme::tool())
                .child(tool.call.name.clone()),
        )
        .child(
            div()
                .ml_2()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(theme::muted())
                .child(tools::hint(&tool.call)),
        )
        .child(
            div()
                .ml_3()
                .flex_none()
                .text_color(status_color)
                .child(status.label()),
        )
        .child(
            div()
                .ml_3()
                .flex_none()
                .text_color(theme::muted())
                .child(duration),
        );

    let body = tools::body(&tool.call, tool.result.as_ref());
    let content = if expanded {
        expanded_body(&body)
    } else {
        collapsed_body(&body)
    };
    let mut card = div()
        .border_1()
        .border_color(theme::border())
        .rounded_md()
        .overflow_hidden()
        .child(header);
    if let Some(content) = content {
        card = card.child(content);
    }
    if let Some(child) = &tool.child {
        let machine = if child.machine.is_empty() {
            machine.to_string()
        } else {
            child.machine.clone()
        };
        card = card.child(child_link(row, view, machine, child.session.clone()));
    }
    card.into_any_element()
}

fn child_link(
    row: usize,
    view: &Entity<SessionView>,
    machine: String,
    session: String,
) -> impl IntoElement {
    let view = view.clone();
    let text = format!("open {} on {machine}", short(&session));
    div()
        .px_3()
        .py_1()
        .border_t_1()
        .border_color(theme::border())
        .child(
            div()
                .id(ElementId::NamedInteger("child".into(), row as u64))
                .text_sm()
                .text_color(theme::accent())
                .cursor_pointer()
                .hover(Styled::underline)
                .on_click(move |_, _, cx| {
                    let (machine, session) = (machine.clone(), session.clone());
                    view.update(cx, |_, cx| {
                        cx.emit(crate::session::OpenSession { machine, session });
                    });
                })
                .child(text),
        )
}

fn output_block(text: String, color: gpui::Rgba) -> Div {
    div()
        .px_3()
        .py_2()
        .font_family(theme::MONO)
        .text_sm()
        .text_color(color)
        .child(text)
}

fn collapsed_body(body: &Body) -> Option<Div> {
    let text = match body {
        Body::Text(text) | Body::Command { output: text, .. } => text,
        Body::Diff { new, .. } => new,
    };
    let (preview, hidden) = tools::preview(text, PREVIEW_LINES);
    if preview.is_empty() {
        return None;
    }
    let mut block = output_block(preview, theme::muted());
    if hidden > 0 {
        block = block.child(div().pt_1().text_xs().child(format!("{hidden} more lines")));
    }
    Some(block)
}

fn expanded_body(body: &Body) -> Option<Div> {
    match body {
        Body::Text(text) => {
            (!text.trim().is_empty()).then(|| output_block(cap(text), theme::text()))
        }
        Body::Command { command, output } => Some(
            div()
                .flex()
                .flex_col()
                .child(output_block(format!("$ {command}"), theme::tool()))
                .child(output_block(cap(output), theme::text())),
        ),
        Body::Diff { old, new, result } => Some(
            div()
                .flex()
                .flex_col()
                .child(diff_side(old, "- ", theme::removed()))
                .child(diff_side(new, "+ ", theme::added()))
                .child(output_block(cap(result), theme::muted())),
        ),
    }
}

fn diff_side(text: &str, prefix: &str, color: gpui::Rgba) -> Div {
    let lines: Vec<String> = cap(text)
        .lines()
        .map(|line| format!("{prefix}{line}"))
        .collect();
    output_block(lines.join("\n"), color)
}

/// Milliseconds as seconds with one decimal, such as `1.3s`.
fn seconds(ms: i64) -> String {
    let ms = ms.max(0);
    format!("{}.{}s", ms / 1000, ms % 1000 / 100)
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

pub fn approval(approval: &Approval, decision: Option<&Decision>) -> AnyElement {
    let answer = match decision {
        Some(d) if d.approved => "approved",
        Some(_) => "denied",
        None => "waiting for a decision",
    };
    div()
        .flex()
        .gap_2()
        .text_sm()
        .child(
            div()
                .text_color(theme::accent())
                .font_weight(FontWeight::MEDIUM)
                .child(format!("approval: {answer}")),
        )
        .child(
            div()
                .ml_2()
                .text_color(theme::muted())
                .child(format!("{} · {}", approval.tool, approval.effect)),
        )
        .into_any_element()
}

pub fn note(note: &Note) -> AnyElement {
    let text = match note {
        Note::Discard { text, reason, .. } => format!("discarded {text:?}: {reason}"),
        Note::Compact { .. } => "earlier messages compacted for the model".into(),
        Note::Close { .. } => "session closed".into(),
        Note::Error(err) => format!("could not read {err}"),
    };
    div()
        .text_sm()
        .text_color(theme::muted())
        .child(text)
        .into_any_element()
}
