//! Rows that wait for the reader or plan the work: approvals, questions
//! and the turn's plan.
//!
//! An approval that waits is a bordered card: "Requested approval", the
//! tool, what the call would do (four lines), and where to decide; the
//! composer holds the buttons. A decided approval is one line:
//! "Approved" or "Denied" (or the recorded reason), the tool and the first
//! line of the effect. A question that waits shows its queries and their
//! options with "Answer in composer"; once answered it shows each query
//! and the reader's reply, and when withdrawn the reason.

use ev_draw::geom::{Point, Rect};
use ev_live::row::{
    ApprovalRow, Decision, PlanRow, QueryRow, QuestionRow, QuestionState, StepStatus,
};
use ev_ui::slot;

use super::call;
use super::{Canvas, chevron, lines_guess, tint};
use crate::feed::hit::Hit;
use crate::feed::model::FeedRow;
use crate::theme::{MONO_LINE, slots};

const PAD: f32 = 14.0;
const SETTLED: f32 = 30.0;

pub fn estimate_approval(row: &FeedRow, a: &ApprovalRow, width: f32) -> f32 {
    if a.decision != Decision::Pending {
        return SETTLED;
    }
    let (effect, call, hidden) = call::detail(&a.effect, row.call().map(|c| &**c), row.open());
    let room = width - 2.0 * PAD - 2.0 * CALL_PAD;
    let mut lines = lines_guess(&effect, room, 7.2);
    if let Some(call) = &call {
        lines += lines_guess(call, room, 7.2);
    }
    16.0 + 24.0
        + lines * MONO_LINE
        + 2.0 * CALL_PAD
        + 28.0
        + if hidden > 0 || row.open() { 22.0 } else { 0.0 }
}

pub fn estimate_question(q: &QuestionRow, width: f32) -> f32 {
    let w = width - 2.0 * PAD;
    match q.state {
        QuestionState::Pending => {
            let queries: f32 = q
                .queries
                .iter()
                .map(|query| {
                    lines_guess(&query.question, w, 7.0) * 20.0
                        + query.options.len() as f32 * 20.0
                        + 8.0
                })
                .sum();
            16.0 + 20.0 + queries + 34.0
        }
        QuestionState::Answered => {
            SETTLED
                + q.queries
                    .iter()
                    .map(|query| lines_guess(&query.question, w, 7.0) * 20.0 + 22.0)
                    .sum::<f32>()
        }
        QuestionState::Withdrawn => SETTLED + 6.0,
    }
}

pub fn estimate_plan(plan: &PlanRow, width: f32, open: bool) -> f32 {
    let head = 34.0;
    if !open {
        return head;
    }
    head + plan
        .steps
        .iter()
        .map(|s| lines_guess(&s.text, width - 40.0, 7.0) * 20.0 + 4.0)
        .sum::<f32>()
        + 8.0
}

/// Space inside the box a call is shown in.
const CALL_PAD: f32 = 8.0;

/// An approval.
pub fn approval(c: &mut Canvas, a: &ApprovalRow) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    if a.decision != Decision::Pending {
        let (glyph, word, color) = match a.decision {
            Decision::Approved => ("\u{2713}", "Approved", slots::RUNNING),
            _ => ("\u{2715}", "Denied", slots::FAILED),
        };
        c.label(glyph, tint(st.small, color), x, 7.0);
        let reason = a.reason.trim();
        let said = if reason.is_empty() { word } else { reason };
        let said = c.fit(said, tint(st.title, color), w * 0.4);
        let mut at = x + 18.0;
        at += c.label(&said, tint(st.title, color), at, 7.0) + 10.0;
        at += c.label(&a.tool, st.mono_dim, at, 7.0) + 10.0;
        let first = a.effect.lines().next().unwrap_or("");
        let room = x + w - at;
        let first = c.fit(first, st.faint, room);
        c.label(&first, st.faint, at, 7.0);
        return SETTLED;
    }
    let top = 6.0;
    let inner = w - 2.0 * PAD;
    let mut y = top + 12.0;
    let head = tint(st.title, slots::WAITING);
    let used = c.label("Requested approval", head, x + PAD, y);
    c.label(&a.tool, st.mono_dim, x + PAD + used + 10.0, y);
    y += 26.0;
    // what the reader is asked to allow, in the monospace font and a box:
    // the effect the server wrote, and the call's command or path when the
    // effect does not say it; a few lines unless they ask for all
    let open = c.row.open();
    let (effect, call, hidden) = call::detail(&a.effect, c.row.call().map(|k| &**k), open);
    let style = super::lined(st.mono, MONO_LINE);
    let room = inner - 2.0 * CALL_PAD;
    for text in std::iter::once(effect).chain(call) {
        if text.is_empty() {
            continue;
        }
        let used = c.put(
            &text,
            style,
            Point::new(x + PAD + CALL_PAD, y + CALL_PAD),
            Some(room),
        );
        c.framed(
            Rect::new(x + PAD, y, inner, used + 2.0 * CALL_PAD),
            slots::CODE_BG,
            slot::BORDER,
            6.0,
        );
        y += used + 2.0 * CALL_PAD + 6.0;
    }
    if hidden > 0 || open {
        let words = if open {
            "Show less".to_owned()
        } else {
            format!("Show all ({hidden} more lines)")
        };
        let width = c.label(&words, tint(st.small, slots::LINK), x + PAD, y + 2.0);
        c.hit(
            Rect::new(x + PAD - 4.0, y - 2.0, width + 8.0, 22.0),
            Hit::Fold,
        );
        y += 22.0;
    }
    y += 8.0;
    let hint = if a.required {
        "A person must decide: Approve or Deny below."
    } else {
        "Approve or Deny below."
    };
    c.label(hint, st.faint, x + PAD, y);
    y += 26.0;
    let rect = Rect::new(x, top, w, y - top);
    c.framed(rect, slot::SURFACE, slots::WAITING, 8.0);
    y + 8.0
}

fn answer_line(c: &mut Canvas, query: &QueryRow, x: f32, mut y: f32, w: f32) -> f32 {
    let st = c.st;
    y += c.put(&query.question, st.body, Point::new(x, y), Some(w));
    if query.answer.is_empty() {
        c.label("(no answer)", st.faint, x + 14.0, y + 1.0);
    } else {
        let used = c.put(
            &format!("\u{2192} {}", query.answer),
            tint(st.body, slots::RUNNING),
            Point::new(x, y + 1.0),
            Some(w),
        );
        y += used - 18.0;
    }
    y + 24.0
}

/// A question.
pub fn question(c: &mut Canvas, q: &QuestionRow) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    match q.state {
        QuestionState::Withdrawn => {
            c.label("Question withdrawn", tint(st.title, slot::TEXT_DIM), x, 8.0);
            let reason = q.reason.trim();
            if !reason.is_empty() {
                let room = w - 160.0;
                let shown = c.fit(reason, st.faint, room);
                c.label(&shown, st.faint, x + 150.0, 8.0);
            }
            SETTLED
        }
        QuestionState::Answered => {
            let text = match q.queries.len() {
                1 => "Asked 1 question".to_owned(),
                n => format!("Asked {n} questions"),
            };
            c.label(&text, tint(st.title, slot::TEXT_DIM), x, 8.0);
            let mut y = SETTLED;
            for query in &q.queries {
                y = answer_line(c, query, x + 14.0, y - 4.0, w - 14.0);
            }
            y
        }
        QuestionState::Pending => {
            let top = 6.0;
            let inner = w - 2.0 * PAD;
            let mut y = top + 12.0;
            c.label("Question", tint(st.title, slots::QUESTION), x + PAD, y);
            y += 26.0;
            for query in &q.queries {
                y += c.put(
                    &query.question,
                    st.body,
                    Point::new(x + PAD, y),
                    Some(inner),
                );
                for option in &query.options {
                    let mark = if option.recommended {
                        "\u{2605}"
                    } else {
                        "\u{2022}"
                    };
                    let line = if option.description.is_empty() {
                        format!("{mark} {}", option.title)
                    } else {
                        format!("{mark} {} \u{2013} {}", option.title, option.description)
                    };
                    let shown = c.fit(&line, st.muted, inner - 14.0);
                    c.label(
                        &shown,
                        tint(st.muted, slot::TEXT_DIM),
                        x + PAD + 14.0,
                        y + 1.0,
                    );
                    y += 20.0;
                }
                y += 8.0;
            }
            let width = c.label(
                "Answer in composer",
                tint(st.small, slots::LINK),
                x + PAD,
                y,
            );
            c.hit(
                Rect::new(x, y - 4.0, width + 2.0 * PAD, 26.0),
                Hit::Composer,
            );
            y += 30.0;
            c.framed(
                Rect::new(x, top, w, y - top),
                slot::SURFACE,
                slots::QUESTION,
                8.0,
            );
            y + 8.0
        }
    }
}

/// The turn's plan: a header and a step per line.
pub fn plan(c: &mut Canvas, plan: &PlanRow) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    let foldable = c.row.foldable();
    let open = !foldable || c.row.open();
    let top = 8.0;
    if foldable {
        c.label(
            chevron(c.row.open()),
            tint(st.mono_dim, slots::FAINT),
            x,
            top,
        );
    }
    let mut at = x + if foldable { 16.0 } else { 0.0 };
    let title = if plan.title.is_empty() {
        "Plan"
    } else {
        &plan.title
    };
    at += c.label(title, tint(st.title, slot::TEXT_DIM), at, top) + 10.0;
    let done = format!("{}/{}", plan.done, plan.steps.len());
    c.label(&done, st.faint, at, top);
    if foldable {
        c.hit(Rect::new(x - 4.0, 0.0, w + 8.0, 34.0), Hit::Fold);
    }
    let mut y = 34.0;
    if !open {
        return y;
    }
    if !plan.goal.is_empty() {
        y += c.put(
            &plan.goal,
            st.faint,
            Point::new(x + 16.0, y - 4.0),
            Some(w - 16.0),
        ) + 2.0;
    }
    for step in &plan.steps {
        let (glyph, color) = match step.status {
            StepStatus::Done => ("\u{2713}", slots::RUNNING),
            StepStatus::InProgress => ("\u{25D0}", slots::WAITING),
            StepStatus::Pending => ("\u{25CB}", slots::FAINT),
        };
        let line = crate::feed::paint::lined(tint(st.body, color), st.body.line_height);
        c.put(glyph, line, Point::new(x + 16.0, y), None);
        let style = if step.status == StepStatus::Done {
            st.muted
        } else {
            st.body
        };
        y += c.put(&step.text, style, Point::new(x + 36.0, y), Some(w - 36.0)) + 4.0;
    }
    y + 8.0
}
