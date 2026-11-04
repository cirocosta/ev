//! Jev under a turn: the independent auditor's verdict on a turn that
//! ended claiming its work done, named and in plain words, with a "Why"
//! that shows what it read and how sure it was.

use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

use ev_client::Verdict;
use ev_gui::{Div, Entity, FontWeight, ParentElement, Rgba, Styled, div, prelude::*, px, relative};
use ev_protocol::{
    VERDICT_CHECKING, VERDICT_NOT_DONE, VERDICT_UNAVAILABLE, VERDICT_UNCERTAIN, VERDICT_VERIFIED,
};

use crate::cards::clickable;
use crate::icons::{self, Icon};
use crate::session::SessionView;
use crate::theme;

/// Jev's verdicts on a session's turns, and what the reader opened.
#[derive(Debug, Default)]
pub struct Verdicts {
    by_turn: HashMap<String, Verdict>,
    /// Turns whose "Why" is open.
    open: HashSet<String>,
    /// Whether the session's notification offers Continue.
    pub can_continue: bool,
    /// Whether the goal line lists the goal's verdicts.
    pub goal_open: bool,
}

impl Verdicts {
    /// Keeps a verdict; true when that changed what shows. A verdict that
    /// says Jev is checking never replaces one Jev gave.
    pub fn put(&mut self, v: &Verdict) -> bool {
        if v.turn.is_empty() {
            return false;
        }
        match self.by_turn.get(&v.turn) {
            Some(old) if old == v => false,
            Some(old) if !judged(v) && judged(old) => false,
            _ => {
                self.by_turn.insert(v.turn.clone(), v.clone());
                true
            }
        }
    }

    pub fn get(&self, turn: &str) -> Option<&Verdict> {
        self.by_turn.get(turn)
    }

    pub fn toggle(&mut self, turn: &str) {
        if !self.open.remove(turn) {
            self.open.insert(turn.to_string());
        }
    }

    pub fn is_open(&self, turn: &str) -> bool {
        self.open.contains(turn)
    }

    /// What can change in the line of `turn`, for the list to measure it
    /// again when it does.
    pub fn shape(&self, turn: &str, last: bool) -> u64 {
        let Some(v) = self.by_turn.get(turn) else {
            return 0;
        };
        let mut h = std::collections::hash_map::DefaultHasher::new();
        v.verdict.hash(&mut h);
        v.reason.hash(&mut h);
        v.time.hash(&mut h);
        self.is_open(turn).hash(&mut h);
        (last && self.can_continue).hash(&mut h);
        h.finish() | 1
    }
}

/// What every steer of Jev's Continue starts with, as the server
/// writes it.
const CONTINUATION: &str = "Jev, an independent completion auditor, reviewed your last turn: ";

/// The reason of a steer that Jev's Continue sent, or `None` for words
/// the reader wrote.
pub fn continuation(text: &str) -> Option<&str> {
    let rest = text.strip_prefix(CONTINUATION)?;
    // the reason ends where the steer's own words start.
    Some(rest.split(". ").next().unwrap_or(rest))
}

/// What the steer that resumes a goal starts with, as the server writes
/// it.
pub const RESUME: &str = "Resume working toward the goal: ";

/// A turn that Jev's Continue started, in place of the reader's bubble:
/// named, with the reason it gave.
pub fn continued(reason: &str) -> ev_gui::AnyElement {
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .text_size(px(12.5))
        .child(icons::icon(Icon::CornerDownRight, 13., theme::attention()))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::attention())
                .child("Continued after Jev"),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(theme::muted())
                .child(format!("\u{b7} {}", crate::cards::capitalize(reason))),
        )
        .into_any_element()
}

/// A turn that resumed a goal, in place of the steer the server wrote.
pub fn resumed() -> ev_gui::AnyElement {
    div()
        .flex()
        .items_center()
        .gap_1p5()
        .text_size(px(12.5))
        .child(icons::icon(Icon::Target, 13., theme::attention()))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::attention())
                .child("Resumed the goal"),
        )
        .into_any_element()
}

/// Whether Jev gave a verdict, rather than checking still or failing to.
fn judged(v: &Verdict) -> bool {
    !matches!(v.verdict.as_str(), VERDICT_CHECKING | VERDICT_UNAVAILABLE)
}

/// How a verdict reads: its icon, color, and words.
fn look(v: &Verdict) -> (Icon, Rgba, &'static str) {
    match v.verdict.as_str() {
        VERDICT_VERIFIED => (Icon::BadgeCheck, theme::added(), "verified"),
        VERDICT_NOT_DONE => (Icon::CircleAlert, theme::attention(), "not done"),
        VERDICT_UNCERTAIN => (Icon::CircleHelp, theme::accent(), "uncertain"),
        VERDICT_CHECKING => (Icon::Loader, theme::faint(), "is checking this turn"),
        _ => (Icon::CircleX, theme::faint(), "could not check"),
    }
}

/// The verdict's line under a turn's end, and its "Why" when open.
/// `continues` offers Continue, which steers with Jev's reason.
pub fn line(v: &Verdict, open: bool, continues: bool, view: &Entity<SessionView>) -> Div {
    let (icon, color, word) = look(v);
    let judged = judged(v);
    let turn = v.turn.clone();
    let toggle = view.clone();
    let mut row = div()
        .flex()
        .items_center()
        .gap_1p5()
        .text_size(px(12.))
        .child(icons::icon(icon, 13., color))
        .child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .text_color(if judged { color } else { theme::faint() })
                .child(format!("Jev {word}")),
        )
        .children((!v.reason.is_empty()).then(|| {
            div()
                .min_w_0()
                .truncate()
                .text_color(theme::muted())
                .child(format!("\u{b7} {}", v.reason))
        }))
        .child(div().flex_1());
    if judged {
        row = row.child(
            clickable(ev_gui::ElementId::Name(format!("jev-why/{turn}").into()))
                .flex_none()
                .flex()
                .items_center()
                .gap_0p5()
                .px_1()
                .rounded_sm()
                .text_color(theme::faint())
                .hover(|b| b.text_color(theme::text()).bg(theme::hover()))
                .on_click(move |_, _, cx| {
                    toggle.update(cx, |view, cx| view.toggle_why(&turn, cx));
                })
                .child("Why")
                .child(icons::icon(
                    if open {
                        Icon::ChevronDown
                    } else {
                        Icon::ChevronRight
                    },
                    11.,
                    theme::faint(),
                )),
        );
    }
    if continues {
        let view = view.clone();
        row = row.child(
            crate::notify::button("jev-continue".into(), "Continue", true, false)
                .h(px(22.))
                .text_size(px(12.))
                .on_click(move |_, _, cx| view.update(cx, SessionView::continue_jev)),
        );
    }
    let mut out = div()
        .mt_1p5()
        .max_w(px(theme::MEASURE))
        .flex()
        .flex_col()
        .child(row);
    if open && judged {
        out = out.child(why(v));
    }
    out
}

/// What Jev read and how sure it was.
fn why(v: &Verdict) -> Div {
    let mut body = div()
        .mt_2()
        .ml(px(19.))
        .max_w(px(560.))
        .p_3()
        .flex()
        .flex_col()
        .gap_2p5()
        .rounded(px(8.))
        .bg(theme::raised())
        .border_1()
        .border_color(theme::border())
        .text_size(px(12.))
        .text_color(theme::muted());
    if let Some(e) = v.evidence.as_ref().filter(|e| !e.objective.is_empty()) {
        body = body.child(
            div()
                .flex()
                .flex_col()
                .gap_0p5()
                .child(label("Asked"))
                .child(
                    div()
                        .text_color(theme::text())
                        .line_clamp(3)
                        .child(e.objective.clone()),
                ),
        );
    }
    body = body.child(
        div()
            .flex()
            .flex_col()
            .gap_1()
            .child(label("Finished?"))
            .children(CHOICES.iter().map(|(choice, name)| {
                let p = v.probabilities.get(*choice).copied().unwrap_or(0.);
                bar(name, p, *choice == v.choice)
            })),
    );
    if !v.gap.is_empty() {
        body = body.child(div().flex().gap_1().child(label("Main gap")).child(
            div().text_color(theme::text()).child(format!(
                "{} ({:.0}%)",
                gap(&v.gap),
                v.gap_confidence * 100.
            )),
        ));
    }
    body.child(
        div()
            .text_size(px(11.5))
            .text_color(theme::faint())
            .child(footnote(v)),
    )
}

const CHOICES: [(&str, &str); 4] = [
    ("finish", "Done"),
    ("continue", "More work"),
    ("awaiting-user", "Needs you"),
    ("blocked", "Can't tell"),
];

fn label(text: &'static str) -> Div {
    div()
        .flex_none()
        .text_size(px(11.5))
        .text_color(theme::faint())
        .child(text)
}

/// One choice's probability as a thin bar.
fn bar(name: &str, p: f64, chosen: bool) -> Div {
    #[allow(clippy::cast_possible_truncation)] // a fraction of a bar
    let fill = p.clamp(0., 1.) as f32;
    let color = if chosen {
        theme::text()
    } else {
        theme::faint()
    };
    div()
        .flex()
        .items_center()
        .gap_2()
        .child(
            div()
                .w(px(72.))
                .flex_none()
                .text_color(if chosen {
                    theme::text()
                } else {
                    theme::muted()
                })
                .child(name.to_string()),
        )
        .child(
            div()
                .flex_1()
                .h(px(4.))
                .rounded_full()
                .bg(theme::hover())
                .child(div().h_full().w(relative(fill)).rounded_full().bg(color)),
        )
        .child(
            div()
                .w(px(34.))
                .flex_none()
                .flex()
                .justify_end()
                .text_color(theme::faint())
                .child(format!("{:.0}%", p * 100.)),
        )
}

fn gap(gap: &str) -> &str {
    match gap {
        "none" => "none",
        "unverified" => "checks not shown to pass",
        "incomplete" => "requested work left undone",
        "failing" => "checks failing",
        "needs-user" => "needs your decision",
        "unclear" => "too little evidence",
        other => other,
    }
}

/// What Jev read, and the audit's model and cost.
fn footnote(v: &Verdict) -> String {
    let mut parts = Vec::new();
    if let Some(e) = &v.evidence {
        let mut read = format!(
            "Read {} {} and {} tool {}",
            e.messages,
            plural(e.messages, "message"),
            e.tool_results,
            plural(e.tool_results, "result")
        );
        if e.truncated {
            read.push_str(", some clipped");
        }
        parts.push(read);
    }
    if !v.model.is_empty() {
        parts.push(v.model.clone());
    }
    if let Some(u) = &v.usage {
        parts.push(format!(
            "{} in \u{b7} {} out",
            theme::tokens(u.input_tokens),
            theme::tokens(u.output_tokens)
        ));
    }
    parts.join(" \u{b7} ")
}

fn plural(n: u32, word: &str) -> String {
    if n == 1 {
        word.to_string()
    } else {
        format!("{word}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn verdict(turn: &str, verdict: &str) -> Verdict {
        Verdict {
            turn: turn.into(),
            verdict: verdict.into(),
            ..Verdict::default()
        }
    }

    #[test]
    fn checking_never_hides_a_verdict() {
        let mut v = Verdicts::default();
        assert!(v.put(&verdict("t1", "checking")));
        assert!(v.put(&verdict("t1", "not_done")));
        assert!(!v.put(&verdict("t1", "checking")), "a late listing");
        assert_eq!(v.get("t1").unwrap().verdict, "not_done");
        assert!(!v.put(&verdict("", "verified")));
        let before = v.shape("t1", true);
        v.toggle("t1");
        assert_ne!(v.shape("t1", true), before, "opening Why measures again");
        assert_eq!(v.shape("t2", true), 0);
    }

    #[test]
    fn continuations_show_their_reason() {
        let steer = format!("{CONTINUATION}the checks were not run. Inspect the state.");
        assert_eq!(continuation(&steer), Some("the checks were not run"));
        assert_eq!(continuation("Add the parser"), None);
    }
}
