//! The goal line: pinned atop the transcript while a session works
//! toward a goal, it says the objective, where the goal stands, the
//! turns used of its budget, and Jev's verdicts, with Pause, Resume,
//! Edit, and Clear.

use ev_protocol::{Goal, Verdict};
use gpui::{Div, Entity, FontWeight, Rgba, Stateful, div, prelude::*, px, relative};

use crate::cards::clickable;
use crate::icons::{self, Icon};
use crate::session::SessionView;
use crate::theme;

/// How a goal stands, in a word and a color; a working goal whose turn
/// ended waits for Jev.
pub fn status(goal: &Goal, running: bool) -> (&'static str, &'static str, Rgba) {
    match goal.status.as_str() {
        "working" | "auditing" if !running => ("auditing", "Jev is checking", theme::faint()),
        "working" | "auditing" => ("working", "Working", theme::accent()),
        "verified" => ("verified", "Verified", theme::added()),
        "paused" => ("paused", "Paused", theme::attention()),
        _ => ("cleared", "Cleared", theme::faint()),
    }
}

/// The goal line, with its verdicts when `history` is open.
pub fn line(goal: &Goal, running: bool, history: bool, view: &Entity<SessionView>) -> Div {
    let (key, word, color) = status(goal, running);
    let actions = match key {
        "working" | "auditing" => vec![("pause", "Pause"), ("edit", "Edit"), ("clear", "Clear")],
        "paused" => vec![("resume", "Resume"), ("edit", "Edit"), ("clear", "Clear")],
        _ => vec![("clear", "Clear")],
    };
    let toggle = view.clone();
    let head = div()
        .flex()
        .items_center()
        .gap_2()
        .text_size(px(12.))
        .child(icons::icon(Icon::Target, 13., color))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text())
                .child("Goal"),
        )
        .child(chip(word, color))
        .child(
            div()
                .text_color(theme::faint())
                .child(format!("Turn {} of {}", goal.used, goal.budget)),
        )
        .child(div().flex_1())
        .children(actions.into_iter().map(|(action, label)| {
            let view = view.clone();
            quiet(format!("goal/{action}"), label, action == "resume").on_click(
                move |_, window, cx| {
                    view.update(cx, |view, cx| view.goal_action(action, window, cx));
                },
            )
        }))
        .children((!goal.audits.is_empty()).then(|| {
            clickable("goal/history")
                .flex()
                .items_center()
                .gap_0p5()
                .px_1()
                .rounded_sm()
                .text_color(theme::faint())
                .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
                .on_click(move |_, _, cx| toggle.update(cx, SessionView::toggle_goal_history))
                .child(match goal.audits.len() {
                    1 => "1 verdict".to_string(),
                    n => format!("{n} verdicts"),
                })
                .child(icons::icon(
                    if history {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    },
                    11.,
                    theme::faint(),
                ))
        }));
    let mut body = div()
        .w_full()
        .max_w(px(theme::MEASURE))
        .px_3()
        .py_2p5()
        .flex()
        .flex_col()
        .gap_1p5()
        .rounded(px(9.))
        .border_1()
        .border_color(theme::border())
        .bg(theme::raised())
        .child(head)
        .child(
            div()
                .text_size(px(13.))
                .line_clamp(2)
                .child(goal.objective.clone()),
        )
        .child(progress(goal, color));
    if let Some(note) = note(goal, key) {
        body = body.child(
            div()
                .text_size(px(12.))
                .text_color(theme::muted())
                .line_clamp(2)
                .child(note),
        );
    }
    if history {
        body = body.child(verdicts(&goal.audits));
    }
    div().px_6().pt_2().pb_1().flex().child(body)
}

/// Why it paused or how it ended, or what Jev said last.
fn note(goal: &Goal, key: &str) -> Option<String> {
    if !goal.reason.is_empty() && key != "working" {
        return Some(goal.reason.clone());
    }
    goal.last()
        .filter(|_| key == "working" || key == "auditing")
        .map(|v| format!("Jev, last turn: {}", lower(&v.reason)))
}

/// The turns used of the budget, as a thin bar.
fn progress(goal: &Goal, color: Rgba) -> Div {
    #[allow(clippy::cast_precision_loss)] // a fraction of a bar
    let fill = (goal.used as f32 / goal.budget.max(1) as f32).clamp(0., 1.);
    div()
        .h(px(3.))
        .w_full()
        .rounded_full()
        .bg(theme::hover())
        .child(div().h_full().w(relative(fill)).rounded_full().bg(color))
}

/// Jev's verdicts on the goal's turns, newest first.
fn verdicts(audits: &[Verdict]) -> Div {
    div()
        .pt_1()
        .flex()
        .flex_col()
        .gap_1()
        .border_t_1()
        .border_color(theme::border())
        .children(audits.iter().enumerate().rev().map(|(i, v)| {
            let (word, color) = match v.verdict.as_str() {
                "verified" => ("verified", theme::added()),
                "not_done" => ("not done", theme::attention()),
                _ => ("uncertain", theme::accent()),
            };
            div()
                .pt_1()
                .flex()
                .gap_2()
                .text_size(px(12.))
                .child(
                    div()
                        .w(px(52.))
                        .flex_none()
                        .text_color(theme::faint())
                        .child(format!("Turn {}", i + 1)),
                )
                .child(
                    div()
                        .flex_none()
                        .text_color(color)
                        .child(format!("Jev {word}")),
                )
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_color(theme::muted())
                        .child(v.reason.clone()),
                )
        }))
}

fn chip(word: &'static str, color: Rgba) -> Div {
    let mut tint = color;
    tint.a = 0.12;
    div()
        .h(px(18.))
        .px(px(7.))
        .flex()
        .items_center()
        .rounded_full()
        .bg(tint)
        .text_color(color)
        .text_size(px(11.5))
        .font_weight(FontWeight::MEDIUM)
        .child(word)
}

fn quiet(id: String, label: &'static str, primary: bool) -> Stateful<Div> {
    clickable(gpui::ElementId::Name(id.into()))
        .h(px(22.))
        .px_2()
        .flex()
        .items_center()
        .rounded(px(5.))
        .text_size(px(12.))
        .text_color(if primary {
            theme::text()
        } else {
            theme::muted()
        })
        .when(primary, |b| b.font_weight(FontWeight::MEDIUM))
        .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
        .child(label)
}

fn lower(text: &str) -> String {
    let mut chars = text.chars();
    chars
        .next()
        .map(|c| c.to_lowercase().chain(chars).collect())
        .unwrap_or_default()
}
