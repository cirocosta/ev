//! A turn's header and its end.
//!
//! The header is a chevron, "Turn N", the start time (in the offset the
//! event was recorded in, so a row paints the same anywhere), the state
//! when the turn did not finish normally, and a rule. Folded, the rule
//! gives way to the first line of the prompt. A click anywhere on the
//! header toggles the fold, except on "Prompt" at its right, which opens
//! the instructions and the prompt the model received. The snapshot holds
//! the first line of the prompt and no instructions, so the control is
//! drawn dim and does nothing until the model carries them. The end is a
//! quiet line: "Worked for 2m 5s", the tokens and the cost, then the error
//! of a failed turn in the failure color, cut to the line as the old
//! viewer cuts it; for a connection without an API key, a button to its
//! settings.

use std::fmt::Write as _;

use ev_draw::geom::Rect;
use ev_live::row::{TurnEndRow, TurnHead, TurnState};
use ev_ui::slot;

use super::{Canvas, LABEL, LEVEL, fmt, tint};
use crate::feed::hit::Hit;
use crate::theme::slots;

/// A turn header's height: one line; the 24 above it is the gap above.
pub const ESTIMATE_TURN: f32 = ROW;
/// The header's row: one line.
const ROW: f32 = LABEL;
/// The end of a turn is one line (a connection without a key adds a
/// button's height).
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
    let top = 0.0;
    let (x, right) = (c.left, c.right());
    // the old viewer sets the whole line in faint ink; a missing key's
    // line is in the failure color, centered on the settings button
    let missing = end.missing_key.is_some();
    let label_style = st.faint;
    let (label_ink, label_top) = if missing {
        (
            tint(st.faint, slots::FAILED),
            (crate::theme::height::CONTROL - LABEL) / 2.0,
        )
    } else {
        (label_style, top)
    };
    let mut at = x + c.label(&end.label, label_ink, x, label_top) + 12.0;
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
    if !missing {
        at += c.label(&meta, st.faint, at, top) + 12.0;
    }
    // the error ends the line, one line cut to the room left
    // (`144c5067:crates/ev-view/src/cards.rs:285`)
    if let Some(error) = end.error.as_deref().filter(|e| !e.is_empty()) {
        let style = tint(label_style, slots::FAILED);
        let shown = c.fit(error, style, (right - at).max(0.0));
        c.label(&shown, style, at, top);
    }
    let mut height = END_LINE;
    if missing {
        // the action: a pill that opens the connection's settings
        let text = "Open connection settings";
        let width = c.width(text, st.small) + 20.0;
        let rect = Rect::new(
            (right - width).max(x),
            0.0,
            width,
            crate::theme::height::CONTROL,
        );
        c.framed(rect, slot::SURFACE, slot::BORDER, 6.0);
        c.label(
            text,
            tint(st.small, slots::LINK),
            rect.x + 10.0,
            (rect.h - LABEL) / 2.0,
        );
        c.hit(rect, Hit::OpenSettings);
        // what to do, under the line
        // (`144c5067:crates/ev-view/src/session/credentials.rs:48`)
        let advice = c.fit(ADVICE, st.faint, c.w);
        c.label(&advice, st.faint, x, rect.h + ADVICE_GAP);
        height = rect.h + ADVICE_GAP + LABEL;
    }
    height
}

/// What a turn that had no key for its connection tells the reader.
const ADVICE: &str =
    "Nothing was sent. Save a key for the connection, then try again; this conversation is kept.";
const ADVICE_GAP: f32 = crate::theme::space::S4;

/// The end's height: one line, or the settings button's and the advice.
pub fn estimate_end(end: &TurnEndRow) -> f32 {
    if end.missing_key.is_some() {
        crate::theme::height::CONTROL + ADVICE_GAP + LABEL
    } else {
        END_LINE
    }
}
