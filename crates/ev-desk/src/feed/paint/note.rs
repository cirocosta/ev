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
use crate::theme::{slots, space};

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

/// A recall's one line, as quiet as a thinking head: the chevron, "Recalled
/// 3 memories" and the count of other searchable memories, cut to the room.
pub fn memory(c: &mut Canvas, memory: &MemoryRow) -> f32 {
    let st = c.st;
    let (x, right) = (c.left, c.right());
    let foldable = c.row.foldable();
    if foldable {
        c.gutter_chevron(c.row.open(), x, (0.0, HEAD));
    }
    let at = x + LEVEL;
    let at = at + c.label(&memory.label, tint(st.row_title, slot::TEXT_DIM), at, 0.0) + space::S8;
    if let Some(text) = memory.available.as_deref() {
        let shown = c.fit(text, st.faint, (right - at).max(0.0));
        c.label(&shown, st.faint, at, 0.0);
    }
    if foldable {
        c.hit(Rect::new(x - 4.0, -2.0, c.w + 8.0, HEAD + 4.0), Hit::Fold);
    }
    HEAD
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
    // the kind's icon in the gutter, as the calls around it have; the
    // whole line still opens the thought
    let (icon_ink, ink) = match t.state {
        ThinkingState::Done => (slots::FAINT, slot::TEXT_DIM),
        ThinkingState::Live => (slot::TEXT_DIM, slot::TEXT),
        ThinkingState::Interrupted => (slots::WAITING, slot::TEXT_DIM),
    };
    c.gutter_kind(crate::icons::Icon::Brain, icon_ink, x, (0.0, HEAD));
    let at = x + LEVEL;
    let style = super::activity_text(&st, ink);
    let label = c.fit(&t.label, style, c.right() - at);
    let width = c.label(&label, style, at, 0.0);
    if t.truncated {
        let meta = at + width + space::S8;
        let limit = "(capture limit reached)";
        if c.width(limit, st.small) <= c.right() - meta {
            c.label(limit, st.small, meta, 0.0);
        }
    }
    if foldable {
        c.hit(Rect::new(x - 4.0, -2.0, w + 8.0, HEAD + 4.0), Hit::Fold);
    }
    HEAD
}
