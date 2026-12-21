//! A turn's header and its end.
//!
//! An open turn has no header, as in the iOS app: its prompt's bubble
//! starts it, and the row is only the space above that bubble. A folded
//! turn (a closed session's history, or one the reader folded) shows a
//! chevron, the first line of its prompt and its start time (in the
//! offset the event was recorded in, so a row paints the same anywhere);
//! a click unfolds it. The end is a quiet line: "Worked for 2m 5s", the
//! tokens and the cost. It shows while the pointer is on it or on the
//! answer above it, and its room is always kept, so nothing moves. A
//! failed turn always shows it, with the error in the failure color, cut
//! to the line as the old viewer cuts it; for a connection without an
//! API key, a button to its settings. The files the turn
//! changed are over it, in a card (see `edited`). What the model received
//! opens from the prompt's own controls; a turn with no prompt bubble
//! keeps "Context" at the end line's right.

use std::fmt::Write as _;

use ev_draw::geom::{Point, Rect};
use ev_live::row::{TurnEndRow, TurnHead, TurnState};
use ev_ui::slot;

use super::{Canvas, LABEL, LEVEL, edited, fmt, lined, lines_guess, tint};
use crate::feed::hit::Hit;
use crate::feed::model::FeedRow;
use crate::theme::slots;

/// A folded turn's height: one line.
const ROW: f32 = LABEL;
/// An ordinary turn ends on one line; missing credentials show a recovery block.
const END_LINE: f32 = LABEL;
/// The old viewer's gap between two parts of the header.
const GAP: f32 = 12.0;

/// A turn header's height: nothing while open, one line folded.
pub fn estimate_turn(row: &FeedRow) -> f32 {
    if row.open() { 0.0 } else { ROW }
}

/// Nothing for an open turn; folded, the chevron, the prompt's first
/// line, the state when the turn did not finish normally, and the start.
pub fn turn(c: &mut Canvas, head: &TurnHead) -> f32 {
    if c.row.open() {
        return 0.0;
    }
    let st = c.st;
    let x = c.left;
    let text = 0.0;
    // the chevron hangs in the 24 points left of the text
    c.gutter_chevron(false, x - LEVEL, (0.0, ROW));
    // from the right: the start time, then the state; the prompt takes
    // what is left
    let mut right = c.right();
    let time = crate::zone::local(head.start, "%H:%M");
    right -= c.label_right(&time, st.faint, right, text) + GAP;
    if head.human_shell {
        right -= c.label_right(
            "Shell",
            tint(st.small, crate::theme::role::MODE_SHELL),
            right,
            text,
        ) + GAP;
    }
    let state = match head.state {
        TurnState::Running => Some(("running", slot::TEXT_DIM)),
        TurnState::Failed => Some(("failed", slots::FAILED)),
        TurnState::Interrupted => Some(("interrupted", slot::TEXT_DIM)),
        TurnState::Done => None,
    };
    if let Some((word, color)) = state {
        let width = c.width(word, st.faint);
        right -= width;
        c.label(word, tint(st.faint, color), right, text);
        // a dot of 6 points, 6 before the word
        let dot = Rect::new(right - 12.0, (ROW - 6.0) / 2.0, 6.0, 6.0);
        c.quad(dot, color, 3.0);
        right = dot.x - GAP;
    }
    let prompt = c.fit(&head.prompt, st.thought, (right - x).max(0.0));
    c.label(&prompt, st.thought, x, text);
    c.hit(Rect::new(0.0, 0.0, c.right(), ROW), Hit::Fold);
    ROW
}

/// The end of a turn.
pub fn end(c: &mut Canvas, end: &TurnEndRow) -> f32 {
    let st = c.st;
    let mut top = edited::card(c, &end.edited);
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
    let failed = end.error.is_some() || end.missing_key.is_some();
    if !failed && !c.row.pointed() {
        return top + END_LINE;
    }
    // a turn with no prompt bubble keeps its Context here, at the right;
    // its room is taken first
    let prompt = end.prompt_here.then(|| c.width("Context", st.small));
    let prompt_x = prompt.map_or(right, |w| right - w);
    let right = prompt.map_or(right, |_| prompt_x - GAP);
    let label = c.fit(&end.label, st.small, (right - x).max(0.0));
    let mut at = x + c.label(&label, st.small, x, top) + 12.0;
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
    if at < right {
        let meta = c.fit(&meta, st.small, right - at);
        at += c.label(&meta, st.small, at, top) + 12.0;
    }
    // the error follows, one line cut to the room left
    // (`144c5067:crates/ev-view/src/cards.rs:285`)
    if let Some(error) = end.error.as_deref().filter(|e| !e.is_empty())
        && at < right
    {
        let shown = c.fit(error, st.error, right - at);
        c.label(&shown, st.error, at, top);
    }
    if let Some(width) = prompt {
        c.label("Context", st.small, prompt_x, top);
        c.hit(
            Rect::new(prompt_x - 4.0, top, width + 4.0, END_LINE),
            Hit::Context,
        );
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
    let card = edited::height(end.edited.len());
    card + if let Some(connection) = &end.missing_key {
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
