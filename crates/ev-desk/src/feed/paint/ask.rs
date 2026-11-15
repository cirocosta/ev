//! Rows that wait for the reader or plan the work: approvals, questions
//! and the turn's plan.
//!
//! An approval that waits is not a card, as in the old viewer: a line
//! with the state "Requested approval" in the accent and the tool, the
//! effect the server wrote (four lines, then "Show all (N more lines)"),
//! and the row of buttons, Approve and then Deny, with what answering
//! asks of the reader ("Answering takes control from ...", "Sending").
//! The effect shows once: the call's own text (`ApprovalRow::subject`)
//! follows it only when the effect does not already say it. A decided
//! approval is one line: "Approved", "Denied" or the recorded reason,
//! then the tool and the first line of the effect. A question that waits
//! shows its queries and their options with "Answer in composer"; once
//! answered it shows each query and the reader's reply, and when
//! withdrawn the reason.

use ev_draw::geom::{Point, Rect};
use ev_draw::text::TextStyle;
use ev_live::row::{
    ApprovalRow, Decision, PlanRow, QueryRow, QuestionRow, QuestionState, StepStatus,
};
use ev_ui::slot;

use super::{Canvas, LABEL, LEVEL, lines_guess, tint};
use crate::chrome::controls::{Kind, Look, State, look};
use crate::feed::hit::Hit;
use crate::feed::model::FeedRow;
use crate::theme::{MONO_LINE, slots};

const PAD: f32 = crate::theme::space::S12;
/// The height of an approval's line, settled or waiting: one label line.
const LINE: f32 = LABEL;
/// The space between the lines of a card.
const STEP: f32 = crate::theme::space::S4;
/// How far the effect and the buttons sit in from the row's edge: one
/// level.
pub const INDENT: f32 = LEVEL;
/// The lines of the effect that show before "Show all".
const EFFECT_LINES: usize = 4;
/// The height of the "Show all" link's line.
const LINK_LINE: f32 = LABEL;
/// The space above the buttons.
const BUTTONS_GAP: f32 = crate::theme::space::S8;
/// The height of a button: the control height, as every button has.
pub const BUTTON: f32 = crate::theme::height::CONTROL;
/// The space between the two buttons.
const BUTTONS_APART: f32 = 8.0;
/// The padding of a button, right and left.
const BUTTON_PAD: f32 = crate::theme::space::S12;

pub fn estimate_approval(row: &FeedRow, a: &ApprovalRow, width: f32) -> f32 {
    if a.decision != Decision::Pending {
        return LINE;
    }
    let (text, hidden) = asked(a, row.open());
    let lines = lines_guess(&text, width - INDENT - 8.0, 7.2);
    let link = if hidden > 0 || row.open() {
        STEP + LINK_LINE
    } else {
        0.0
    };
    LINE + STEP + lines * MONO_LINE + link + BUTTONS_GAP + BUTTON
}

pub fn estimate_question(q: &QuestionRow, width: f32) -> f32 {
    let w = width - 2.0 * PAD;
    match q.state {
        QuestionState::Pending | QuestionState::Withdrawn => LINE,
        QuestionState::Answered => {
            LINE + q
                .queries
                .iter()
                .map(|query| {
                    crate::theme::space::S8 + lines_guess(&query.question, w, 7.0) * 20.0 + 22.0
                })
                .sum::<f32>()
        }
    }
}

pub fn estimate_plan(plan: &PlanRow, width: f32, open: bool) -> f32 {
    if !open {
        return LINE;
    }
    LINE + plan
        .steps
        .iter()
        .map(|s| STEP + lines_guess(&s.text, width - 40.0, 7.0) * 20.0)
        .sum::<f32>()
}

/// What a waiting approval asks to allow: the effect the server wrote,
/// and the call's own text when the effect does not say it; the first
/// lines unless `full`, and how many lines are left out.
fn asked(a: &ApprovalRow, full: bool) -> (String, usize) {
    let effect = a.effect.trim();
    let subject = a.subject.trim();
    let text = if subject.is_empty() || effect.contains(subject) {
        effect.to_owned()
    } else {
        format!("{effect}\n{subject}")
    };
    let lines = text.lines().count();
    if full || lines <= EFFECT_LINES + 1 {
        return (text, 0);
    }
    let kept = text.lines().take(EFFECT_LINES).collect::<Vec<_>>();
    (kept.join("\n"), lines - EFFECT_LINES)
}

/// The most lines of an approval's text that stay folded: the row's
/// default fold is closed when there are some.
pub fn hidden_lines(a: &ApprovalRow) -> usize {
    asked(a, false).1
}

/// An approval.
pub fn approval(c: &mut Canvas, a: &ApprovalRow) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    let first = x + INDENT;
    let top = (LINE - LABEL) / 2.0;
    if a.decision != Decision::Pending {
        let (word, color) = match a.decision {
            // ADDED is the diff's faint background tint, not an ink
            Decision::Approved => ("Approved", slots::RUNNING),
            _ if a.reason.trim().is_empty() => ("Denied", slots::FAILED),
            _ => ("", slots::FAINT),
        };
        let reason = a.reason.trim();
        let said = if word.is_empty() { reason } else { word };
        let said = c.fit(said, tint(st.small, color), w * 0.4);
        let mut at = first;
        at += c.label(&said, tint(st.small, color), at, top) + 6.0;
        let text = a.effect.trim();
        let line = text.lines().next().unwrap_or("");
        let more = if text.lines().nth(1).is_some() {
            " ..."
        } else {
            ""
        };
        let summary = format!("{} \u{b7} {line}{more}", a.tool);
        let summary = c.fit(&summary, st.small, x + w - at);
        c.label(&summary, st.small, at, top);
        return LINE;
    }
    let head = tint(st.small, ev_ui::slot::ACCENT);
    let used = c.label("Requested approval", head, first, top);
    c.label(&a.tool, st.small, first + used + 6.0, top);
    let mut y = LINE;
    // what the reader is asked to allow, in the monospace font: a few
    // lines unless they ask for all
    let open = c.row.open();
    let (text, hidden) = asked(a, open);
    if !text.is_empty() {
        let style = super::lined(tint(st.mono, slot::TEXT_DIM), MONO_LINE);
        y += STEP;
        y += c.put(&text, style, Point::new(first, y), Some(w - INDENT - 8.0));
    }
    if hidden > 0 || open {
        let words = if open {
            "Show less".to_owned()
        } else {
            format!("Show all ({hidden} more lines)")
        };
        y += STEP;
        let width = c.label(&words, tint(st.small, slots::LINK), first, y);
        c.hit(
            Rect::new(first - 4.0, y - 2.0, width + 8.0, LINK_LINE + 4.0),
            Hit::Fold,
        );
        y += LINK_LINE;
    }
    y += BUTTONS_GAP;
    // Approve answers what waits: the attention button; then Deny, the
    // secondary one. The card is part of a prepared row, a chunk of
    // drawn shapes and hit regions that cannot host the toolkit nodes the
    // button component is made of (it reads the pointer and the
    // keyboard focus from them), so the buttons are drawn here from the
    // component's own values: its look at rest (`controls::look`), the
    // control height, the control radius, 12 points of padding and the
    // label style of its kind (`controls::label_style`). A row has no
    // pointer state, so there is no hover or pressed look; the click is
    // a hit region of the row. A test ties Approve to the component's
    // Attention at rest.
    let mut at = first;
    for (name, approve) in [("Approve", true), ("Deny", false)] {
        let kind = if approve {
            Kind::Attention
        } else {
            Kind::Secondary
        };
        let button = TextStyle {
            line_height: LABEL,
            ..crate::chrome::controls::label_style(kind, (st.row_title, st.row_title_new))
        };
        let Look { fill, ink } = look(kind, State::Rest);
        let fill = fill.map_or(ev_ui::slot::HOVER, |(slot, _)| slot);
        let width = c.width(name, button) + 2.0 * BUTTON_PAD;
        let rect = Rect::new(at, y, width, BUTTON);
        c.quad(rect, fill, crate::theme::radius::CONTROL);
        c.label(
            name,
            tint(button, ink),
            at + BUTTON_PAD,
            y + (BUTTON - LABEL) / 2.0,
        );
        c.hit(rect, Hit::Decide(approve));
        at += width + BUTTONS_APART;
    }
    // what answering asks of the reader, and that it is on its way
    if let Some(note) = c.row.note() {
        for line in note.lines() {
            at += 4.0;
            at += c.label(line, st.faint, at, y + (BUTTON - LABEL) / 2.0) + 8.0;
        }
    }
    y + BUTTON
}

fn answer_line(c: &mut Canvas, query: &QueryRow, x: f32, mut y: f32, w: f32) -> f32 {
    let st = c.st;
    y += crate::theme::space::S8;
    y += c.put(&query.question, st.body, Point::new(x, y), Some(w));
    if query.answer.is_empty() {
        c.label("(no answer)", st.faint, x, y);
        y += LABEL;
    } else {
        y += c.put(
            &format!("\u{2192} {}", query.answer),
            tint(st.body, slots::RUNNING),
            Point::new(x, y),
            Some(w),
        );
    }
    y
}

/// A question.
pub fn question(c: &mut Canvas, q: &QuestionRow) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    match q.state {
        QuestionState::Withdrawn => {
            c.label("Question withdrawn", tint(st.title, slot::TEXT_DIM), x, 0.0);
            let reason = q.reason.trim();
            if !reason.is_empty() {
                let room = w - 160.0;
                let shown = c.fit(reason, st.faint, room);
                c.label(&shown, st.faint, x + 150.0, 0.0);
            }
            LINE
        }
        QuestionState::Answered => {
            let text = match q.queries.len() {
                1 => "Asked 1 question".to_owned(),
                n => format!("Asked {n} questions"),
            };
            c.label(&text, tint(st.title, slot::TEXT_DIM), x, 0.0);
            let mut y = LINE;
            for query in &q.queries {
                y = answer_line(c, query, x + LEVEL, y, w - LEVEL);
            }
            y
        }
        QuestionState::Pending => {
            // one clickable line, as in the old viewer: how many it
            // asked, and that the answer is written in the composer
            let top = (LINE - LABEL) / 2.0;
            let first = x + INDENT;
            c.label("?", tint(st.small, slots::FAINT), x, top);
            let asked = match q.queries.len() {
                1 => "Asked 1 question".to_owned(),
                n => format!("Asked {n} questions"),
            };
            let used = c.label(&asked, tint(st.small, slots::FAINT), first, top);
            let state = c.label(
                "Answer in composer",
                tint(st.small, slots::LINK),
                first + used + 8.0,
                top,
            );
            c.hit(
                Rect::new(x, -2.0, used + state + INDENT + 16.0, LINE + 4.0),
                Hit::Composer,
            );
            LINE
        }
    }
}

/// The turn's plan: a header and a step per line.
pub fn plan(c: &mut Canvas, plan: &PlanRow) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    let foldable = c.row.foldable();
    let open = !foldable || c.row.open();
    let top = 0.0;
    if foldable {
        c.gutter_chevron(c.row.open(), x, (top, LABEL));
    }
    let mut at = x + LEVEL;
    let title = if plan.title.is_empty() {
        "Plan"
    } else {
        &plan.title
    };
    at += c.label(title, tint(st.title, slot::TEXT_DIM), at, top) + 10.0;
    let done = format!("{}/{}", plan.done, plan.steps.len());
    c.label(&done, st.faint, at, top);
    if foldable {
        c.hit(Rect::new(x - 4.0, -2.0, w + 8.0, LINE + 4.0), Hit::Fold);
    }
    let mut y = LINE;
    if !open {
        return y;
    }
    if !plan.goal.is_empty() {
        y += STEP;
        y += c.put(
            &plan.goal,
            st.faint,
            Point::new(x + LEVEL, y),
            Some(w - LEVEL),
        );
    }
    for step in &plan.steps {
        let (glyph, color) = match step.status {
            StepStatus::Done => ("\u{2713}", slots::RUNNING),
            StepStatus::InProgress => ("\u{25D0}", slot::TEXT_DIM),
            StepStatus::Pending => ("\u{25CB}", slots::FAINT),
        };
        let line = crate::feed::paint::lined(tint(st.body, color), st.body.line_height);
        y += STEP;
        c.put(glyph, line, Point::new(x + LEVEL, y), None);
        let style = if step.status == StepStatus::Done {
            st.muted
        } else {
            st.body
        };
        let indent = LEVEL + 20.0;
        y += c.put(
            &step.text,
            style,
            Point::new(x + indent, y),
            Some(w - indent),
        ) + 4.0;
    }
    y + 8.0
}
