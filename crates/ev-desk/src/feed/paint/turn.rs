//! A turn's header and its end.
//!
//! The header is a chevron, "Turn N", the start time (in the offset the
//! event was recorded in, so a row paints the same anywhere), the state
//! when the turn did not finish normally, and a rule. Folded, the rule
//! gives way to the first line of the prompt. A click anywhere on the
//! header toggles the fold, except on "Prompt" at its right, which opens
//! the instructions and the prompt the model received. The snapshot holds
//! the first line of the prompt and no instructions, so the control is
//! drawn dim and does nothing until the model carries them. The end is a quiet line: "Worked for 2m 5s",
//! the tokens and the cost, the error of a failed turn in the failure
//! color, and for a connection without an API key a button to its
//! settings.

use std::fmt::Write as _;

use ev_draw::geom::{Point, Rect};
use ev_live::row::{TurnEndRow, TurnHead, TurnState};
use ev_ui::slot;

use super::{Canvas, LABEL, chevron, fmt, lines_guess, tint};
use crate::feed::hit::Hit;
use crate::theme::slots;

/// A turn header's height.
pub const ESTIMATE_TURN: f32 = 40.0;
const END_LINE: f32 = 34.0;

/// `Turn N`, its start and state, then a rule or the prompt.
pub fn turn(c: &mut Canvas, head: &TurnHead) -> f32 {
    let top = 14.0;
    let st = c.st;
    let x = c.left;
    c.label(
        chevron(c.row.open()),
        tint(st.mono_dim, slots::FAINT),
        x,
        top,
    );
    let mut at = x + 16.0;
    let title = format!("Turn {}", head.number);
    at += c.label(&title, tint(st.title, slot::TEXT_DIM), at, top) + 10.0;
    let time = crate::zone::local(head.start, "%H:%M");
    at += c.label(&time, st.faint, at, top) + 10.0;
    let state = match head.state {
        TurnState::Running => Some(("running", slots::RUNNING)),
        TurnState::Failed => Some(("failed", slots::FAILED)),
        TurnState::Interrupted => Some(("interrupted", slot::TEXT_DIM)),
        TurnState::Done => None,
    };
    if let Some((text, color)) = state {
        at += c.label(text, tint(st.small, color), at, top) + 10.0;
    }
    // "Prompt": a pill at the right, dim because it has nothing to open
    let pill = c.width("Prompt", st.small) + 16.0;
    let right = c.right() - pill - 10.0;
    let pill_at = Rect::new(c.right() - pill, top - 3.0, pill, 24.0);
    c.framed(pill_at, slot::BACKGROUND, slot::BORDER, 6.0);
    c.label("Prompt", st.faint, pill_at.x + 8.0, top);
    if c.row.open() {
        c.rule(at, top + 9.0, right - at);
    } else {
        let room = right - at;
        let prompt = c.fit(&head.prompt, st.faint, room);
        c.label(&prompt, st.faint, at, top);
    }
    // a click folds, except on the control
    let rect = Rect::new(0.0, 0.0, pill_at.x - 4.0, ESTIMATE_TURN);
    c.hit(rect, Hit::Fold);
    ESTIMATE_TURN
}

/// The end of a turn.
pub fn end(c: &mut Canvas, end: &TurnEndRow) -> f32 {
    let st = c.st;
    let top = 8.0;
    let (x, right) = (c.left, c.right());
    let failed = end.state == TurnState::Failed;
    let label_style = if failed || end.missing_key.is_some() {
        tint(st.small, slot::TEXT_DIM)
    } else {
        st.small
    };
    let mut at = x + c.label(&end.label, label_style, x, top) + 12.0;
    let mut meta = String::new();
    if end.input_tokens > 0 || end.output_tokens > 0 {
        let _ = write!(
            meta,
            "{} in \u{b7} {} out",
            fmt::tokens(end.input_tokens),
            fmt::tokens(end.output_tokens)
        );
    }
    if let Some(cost) = end.cost_usd {
        if !meta.is_empty() {
            meta.push_str(" \u{b7} ");
        }
        meta.push_str(&fmt::cost(cost));
    }
    if end.missing_key.is_none() {
        at += c.label(&meta, st.faint, at, top);
    }
    let _ = at;
    let mut height = END_LINE;
    if end.missing_key.is_some() {
        // the action: a pill that opens the connection's settings
        let text = "Open connection settings";
        let width = c.width(text, st.small) + 20.0;
        let rect = Rect::new((right - width).max(x), 4.0, width, 24.0);
        c.framed(rect, slot::SURFACE, slot::BORDER, 6.0);
        c.label(text, tint(st.small, slots::LINK), rect.x + 10.0, 7.0);
        c.hit(rect, Hit::OpenSettings);
    }
    if let Some(error) = end.error.as_deref().filter(|e| !e.is_empty()) {
        let style = st.error;
        let used = c.put(error, style, Point::new(x, top + LABEL + 2.0), Some(c.w));
        height += used + 2.0;
    }
    height
}

/// The end's height without shaping.
pub fn estimate_end(end: &TurnEndRow, width: f32) -> f32 {
    let error = end
        .error
        .as_deref()
        .map_or(0.0, |e| lines_guess(e, width, 6.4) * 16.0 + 2.0);
    END_LINE + error
}
