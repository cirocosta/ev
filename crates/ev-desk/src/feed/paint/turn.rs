//! A turn's header and its end.
//!
//! The header is a chevron, "Turn N", the start time (in the offset the
//! event was recorded in, so a row paints the same anywhere), the state
//! when the turn did not finish normally, and a rule. Folded, the rule
//! gives way to the first line of the prompt. A click anywhere on the
//! header toggles the fold, except on "Prompt" at its right, which opens
//! the instructions and the prompt the model received. The end is a
//! quiet line: "Worked for 2m 5s", the tokens and the cost, then the error
//! of a failed turn in the failure color, cut to the line as the old
//! viewer cuts it; for a connection without an API key, a button to its
//! settings.

use std::fmt::Write as _;

use ev_draw::geom::{Point, Rect};
use ev_live::row::{TurnEndRow, TurnHead, TurnState};
use ev_ui::slot;

use super::{Canvas, LABEL, LEVEL, fmt, lined, lines_guess, tint};
use crate::feed::hit::Hit;
use crate::theme::slots;

/// A turn header's height: one line; the 24 above it is the gap above.
pub const ESTIMATE_TURN: f32 = ROW;
/// The header's row: one line.
const ROW: f32 = LABEL;
/// An ordinary turn ends on one line; missing credentials show a recovery block.
const END_LINE: f32 = LABEL;
/// The old viewer's gap between two parts of the header.
const GAP: f32 = 12.0;

/// `Turn N`, its start, then a rule or the prompt, the state and
/// "Prompt", as the old viewer lays them out in a 24 point row.
pub fn turn(c: &mut Canvas, head: &TurnHead) -> f32 {
    let st = c.st;
    let x = c.left;
    let top = 0.0;
    let text = top;
    // the label is on edge 0 like prose; the chevron hangs in the 24
    // points left of it
    c.gutter_chevron(c.row.open(), x - LEVEL, (top, ROW));
    let mut at = x;
    let title = format!("Turn {}", head.number);
    at += c.label(&title, st.turn_title, at, text) + 8.0;
    let time = crate::zone::local(head.start, "%H:%M");
    at += c.label(&time, st.faint, at, text);

    // from the right: "Prompt", then the state; what is left is the
    // rule's, or the folded prompt's
    let mut right = c.right();
    let prompt_edge = if head.human_shell {
        right -= c.label_right(
            "Shell",
            tint(st.small, crate::theme::role::MODE_SHELL),
            right,
            text,
        ) + GAP;
        None
    } else {
        right -= c.label_right("Prompt", st.small, right, text) + GAP;
        Some(right)
    };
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
    c.hit(
        Rect::new(0.0, 0.0, prompt_edge.unwrap_or(c.right()), height),
        Hit::Fold,
    );
    if let Some(edge) = prompt_edge {
        c.hit(
            Rect::new(edge, 0.0, (c.right() - edge).max(0.0), height),
            Hit::Prompt,
        );
    }
    height
}

/// The end of a turn.
pub fn end(c: &mut Canvas, end: &TurnEndRow) -> f32 {
    let st = c.st;
    let mut top = 0.0;
    let (x, right) = (c.left, c.right());
    // recovery guidance wraps in full, with its action below it
    // (`144c5067:crates/ev-view/src/session/credentials.rs:30-64`).
    if let Some(connection) = &end.missing_key {
        let label = lined(st.small, LABEL);
        let heading = format!("No API key for connection {connection}");
        let mut y = c.put(
            &heading,
            tint(label, slots::FAILED),
            Point::new(x, top),
            Some(c.w),
        ) + ADVICE_GAP;
        y += c.put(ADVICE, label, Point::new(x, y), Some(c.w)) + ACTION_GAP;
        let text = "Open connection settings";
        let width = c.width(text, st.small) + 20.0;
        let rect = Rect::new(x, y, width, crate::theme::height::CONTROL);
        c.framed(rect, slot::SURFACE, slot::BORDER, 6.0);
        c.label(
            text,
            tint(st.small, slots::LINK),
            rect.x + 10.0,
            rect.y + (rect.h - LABEL) / 2.0,
        );
        c.hit(rect, Hit::OpenSettings);
        // the recovery block also keeps the ordinary summary below it
        // (`144c5067:crates/ev-view/src/session/credentials.rs:65`).
        top = rect.y + rect.h + ACTION_GAP;
    }
    let mut at = x + c.label(&end.label, st.small, x, top) + 12.0;
    let mut meta = String::new();
    if end.missing_key.is_some() || end.input_tokens > 0 || end.output_tokens > 0 {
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
    at += c.label(&meta, st.small, at, top) + 12.0;
    // the error ends the line, one line cut to the room left
    // (`144c5067:crates/ev-view/src/cards.rs:285`)
    if let Some(error) = end.error.as_deref().filter(|e| !e.is_empty()) {
        let shown = c.fit(error, st.error, (right - at).max(0.0));
        c.label(&shown, st.error, at, top);
    }
    top + END_LINE
}

/// What a turn that had no key for its connection tells the reader.
const ADVICE: &str =
    "Nothing was sent. Save a key for the connection, then try again; this conversation is kept.";
const ADVICE_GAP: f32 = crate::theme::space::S4;
const ACTION_GAP: f32 = crate::theme::space::S8;

/// The end's height includes recovery guidance, its action and summary.
pub fn estimate_end(end: &TurnEndRow, width: f32) -> f32 {
    if let Some(connection) = &end.missing_key {
        // count the heading's pieces without allocating in the estimate.
        (lines_guess("No API key for connection ", width, 7.2)
            + lines_guess(connection, width, 7.2))
            * LABEL
            + ADVICE_GAP
            + lines_guess(ADVICE, width, 7.2) * LABEL
            + ACTION_GAP
            + crate::theme::height::CONTROL
            + ACTION_GAP
            + END_LINE
    } else {
        END_LINE
    }
}
