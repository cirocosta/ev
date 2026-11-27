//! Quiet rows: notes of the system, recalled memories, the workspace
//! line before the first turn, and a thinking segment's head.

use std::fmt::Write as _;

use ev_draw::geom::{Point, Rect};
use ev_live::row::{
    MemoryFact, MemoryRow, NoteKind, NoteRow, SetupLine, SetupState, ThinkingHead, ThinkingState,
};
use ev_ui::slot;

use super::{Canvas, LABEL, LEVEL, lines_guess, tint};
use crate::feed::hit::Hit;
use crate::theme::{height, slots, space};

/// The workspace line's height.
pub const ESTIMATE_SETUP: f32 = LABEL;
/// The height of a head line (a thinking segment, a memory recall).
pub const HEAD: f32 = LABEL;

pub fn estimate_note(n: &NoteRow, width: f32) -> f32 {
    let detail = if n.detail.is_empty() {
        0.0
    } else {
        lines_guess(&n.detail, width - LEVEL, 6.4) * 16.0 + 4.0
    };
    lines_guess(&n.text, width - LEVEL, 6.4) * 16.0 + detail
}

/// Room for the level label and the gap before a fact's text.
const FACT_INSET: f32 = space::S48 + space::S16;

pub fn estimate_memory(m: &MemoryRow, width: f32) -> f32 {
    HEAD + m
        .available
        .as_deref()
        .map_or(0.0, |text| space::S4 + lines_guess(text, width, 6.4) * 16.0)
}

pub fn estimate_fact(fact: &MemoryFact, width: f32) -> f32 {
    (lines_guess(fact.text(), width - FACT_INSET, 6.4) * 16.0).max(LABEL)
}

/// A note: what the system did, in small ink, with its detail under it.
pub fn note(c: &mut Canvas, n: &NoteRow) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    let (glyph, text_style) = match n.kind {
        NoteKind::Close | NoteKind::Mode => return rule_note(c, &n.text),
        NoteKind::Error => ("\u{26A0}", st.error),
        NoteKind::Mail => ("\u{2709}", st.small),
        NoteKind::Fork => ("\u{2442}", st.small),
        NoteKind::Compact | NoteKind::CompactRequested => ("\u{2193}", st.small),
        NoteKind::Discard => ("\u{2715}", st.small),
        NoteKind::VoiceDelegation(_) => {
            let width = c.label(&n.text, st.small, x + LEVEL, 0.0);
            c.hit(Rect::new(x + LEVEL, 0.0, width, HEAD), Hit::VoiceTurn);
            return HEAD;
        }
        NoteKind::Voice => ("\u{25CF}", st.small),
        NoteKind::Diagram | NoteKind::FileEdit => ("\u{2022}", st.small),
    };
    let top = 0.0;
    // a file edit's counts sit at the right as a tool call's do
    let counts = n.lines != (0, 0);
    let w = if counts { w - 90.0 } else { w };
    let glyph_color = if n.kind == NoteKind::Error {
        slots::FAILED
    } else {
        slots::FAINT
    };
    c.label(glyph, tint(st.small, glyph_color), x, top);
    let mut y = top
        + c.put(
            &n.text,
            text_style,
            Point::new(x + LEVEL, top),
            Some(w - LEVEL),
        );
    if counts {
        super::tool::right_side(c, ("", 0), "", n.lines, (c.right(), top));
    }
    if !n.detail.is_empty() {
        y += 4.0;
        y += c.put(
            &n.detail,
            st.small,
            Point::new(x + LEVEL, y),
            Some(w - LEVEL),
        );
    }
    y
}

/// The old viewer's `rule_note`: quiet text set into a hairline across
/// the column, a 24 point stub of the rule before it and the rest after,
/// 8 points of air around the words.
fn rule_note(c: &mut Canvas, text: &str) -> f32 {
    const STUB: f32 = 16.0;
    const AIR: f32 = 8.0;
    let st = c.st;
    let (x, right) = (c.left, c.right());
    let top = 0.0;
    let middle = (top + LABEL / 2.0 - 0.5).floor();
    c.rule(x, middle, STUB);
    let words = c.label(text, st.small, x + STUB + AIR, top);
    let after = x + STUB + AIR + words + AIR;
    c.rule(after, middle, right - after);
    top + LABEL
}

/// A recall's heading and the count of other searchable memories.
pub fn memory(c: &mut Canvas, memory: &MemoryRow) -> f32 {
    let st = c.st;
    let x = c.left + LEVEL;
    c.label(&memory.label, tint(st.row_title, slot::TEXT_DIM), x, 0.0);
    HEAD + memory.available.as_deref().map_or(0.0, |text| {
        space::S4
            + c.put(
                text,
                st.small,
                Point::new(x, HEAD + space::S4),
                Some(c.w - LEVEL),
            )
    })
}

pub fn memory_fact(c: &mut Canvas, fact: &MemoryFact) -> f32 {
    let st = c.st;
    let text = fact.text();
    if fact.range.start == 0 {
        let level = c.fit(&fact.level, st.mono_dim, FACT_INSET - space::S8);
        c.label(&level, st.mono_dim, c.left, 0.0);
    }
    if text.is_empty() {
        return LABEL;
    }
    let used = c.put(
        text,
        st.muted,
        Point::new(c.left + FACT_INSET, 0.0),
        Some((c.w - FACT_INSET).max(24.0)),
    );
    c.cx.builder.select_last_text(0);
    used.max(LABEL)
}

/// Reserve the geometry for the feed's real keyboard-focusable control.
pub fn memory_control(c: &mut Canvas, top: f32) -> f32 {
    c.cx.builder.hit(
        Rect::new(c.left, top, c.w, height::CONTROL),
        crate::feed::recall::CONTROL_BOUNDS,
    );
    top + height::CONTROL
}

/// The workspace line before the first turn.
pub fn setup(c: &mut Canvas, s: &SetupLine) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    let (text, style) = match s.state {
        SetupState::Pending => ("Preparing workspace\u{2026}".to_owned(), st.small),
        SetupState::Failed => {
            let why = s.error.as_deref().unwrap_or("workspace failed");
            (format!("Workspace failed: {why}"), st.error)
        }
        SetupState::Ready => {
            let mut line = format!("Working in {}", s.cwd);
            if !s.repository.is_empty() {
                let _ = write!(line, " \u{b7} {}", s.repository);
            }
            if !s.branch.is_empty() {
                let _ = write!(line, " @ {}", s.branch);
            }
            (line, st.small)
        }
    };
    let shown = c.fit(&text, style, w);
    c.label(&shown, style, x, 0.0);
    ESTIMATE_SETUP
}

/// A thinking segment's head: its label, with the fold.
pub fn thinking(c: &mut Canvas, t: &ThinkingHead) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    let foldable = c.row.foldable();
    if foldable {
        c.gutter_chevron(c.row.open(), x, (0.0, LABEL));
    }
    let mut at = x + LEVEL;
    if t.state == ThinkingState::Live {
        c.label("\u{25CF}", tint(st.small, slot::TEXT_DIM), at, 0.0);
        at += 15.0;
    }
    at += c.label(&t.label, tint(st.row_title, slot::TEXT_DIM), at, 0.0) + 8.0;
    if t.truncated {
        c.label("(capture limit reached)", st.small, at, 0.0);
    }
    if foldable {
        c.hit(Rect::new(x - 4.0, -2.0, w + 8.0, HEAD + 4.0), Hit::Fold);
    }
    HEAD
}
