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

use super::{Canvas, LABEL, LEVEL, fmt, lines_guess, tint};
use crate::feed::hit::Hit;
use crate::icons::Icon;
use crate::theme::slots;

/// A turn header's height: the old viewer's 24 point row under 14 points
/// of space, which the first row of a feed has and a later one has as
/// the 8 below the end of the turn before it.
pub const ESTIMATE_TURN: f32 = 38.0;
/// The old header's row.
const ROW: f32 = 24.0;
const TOP: f32 = 14.0;
/// The space above a folded header: the old viewer puts 6 points between
/// folded headers, and 14 above the first row and 22 above a header that
/// follows a turn's end (8 below that end and the 14 here).
const TOP_FOLDED: f32 = 6.0;
/// The end of a turn: its text sits 6 points under the row's top (the old
/// viewer's 10 point gap, less the half-leading the answer's line has).
const END_TOP: f32 = 6.0;
const END_LINE: f32 = END_TOP + LABEL + 8.0;
/// The old viewer's gap between two parts of the header.
const GAP: f32 = 12.0;

/// `Turn N`, its start, then a rule or the prompt, the state and
/// "Prompt", as the old viewer lays them out in a 24 point row.
pub fn turn(c: &mut Canvas, head: &TurnHead) -> f32 {
    let st = c.st;
    let x = c.left;
    let top = if c.row.open() { TOP } else { TOP_FOLDED };
    // text sits in an 18 point line centered in the row
    let text = top + (ROW - LABEL) / 2.0;
    let chevron = if c.row.open() {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    c.icon(
        chevron,
        Point::new(x, top + (ROW - 12.0) / 2.0),
        12.0,
        slots::FAINT,
    );
    let mut at = x + LEVEL;
    let title = format!("Turn {}", head.number);
    at += c.label(&title, st.turn_title, at, text) + 8.0;
    let time = crate::zone::local(head.start, "%H:%M");
    at += c.label(&time, st.faint, at, text);

    // from the right: "Prompt", then the state; what is left is the
    // rule's, or the folded prompt's
    let mut right = c.right();
    right -= c.label_right("Prompt", st.faint, right, text) + GAP;
    let prompt_edge = right;
    let state = match head.state {
        TurnState::Running => Some(("running", slot::TEXT_DIM)),
        TurnState::Failed => Some(("failed", slots::FAILED)),
        TurnState::Interrupted => Some(("interrupted", slot::TEXT_DIM)),
        TurnState::Done => None,
    };
    if let Some((word, color)) = state {
        let width = c.width(word, st.faint);
        right -= GAP + width;
        c.label(word, tint(st.faint, color), right, text);
        // a dot of 6 points, 6 before the word
        let dot = Rect::new(right - 12.0, top + (ROW - 6.0) / 2.0, 6.0, 6.0);
        c.quad(dot, color, 3.0);
        right = dot.x;
    }
    if c.row.open() {
        let from = at + GAP;
        c.rule(from, top + ROW / 2.0 - 0.5, (right - GAP - from).max(0.0));
    } else {
        // the folded header gives the rule's room to the prompt's first line
        let from = at + GAP;
        let room = right - GAP - from;
        let prompt = c.fit(&head.prompt, st.thought, room);
        c.label(&prompt, st.thought, from, text);
    }
    // a click folds, except on "Prompt", which opens the turn's whole
    // prompt in the right panel
    let height = top + ROW;
    let rect = Rect::new(0.0, 0.0, prompt_edge, height);
    c.hit(rect, Hit::Fold);
    let pill = Rect::new(prompt_edge, 0.0, (c.right() - prompt_edge).max(0.0), height);
    c.hit(pill, Hit::Prompt);
    height
}

/// The end of a turn.
pub fn end(c: &mut Canvas, end: &TurnEndRow) -> f32 {
    let st = c.st;
    let top = END_TOP;
    let (x, right) = (c.left, c.right());
    // the old viewer sets the whole line in faint ink
    let label_style = st.faint;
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
