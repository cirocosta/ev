//! Quiet rows: notes of the system, recalled memories, the workspace
//! line before the first turn, and a thinking segment's head.

use std::fmt::Write as _;

use ev_draw::geom::{Point, Rect};
use ev_live::row::{
    MemoryRow, NoteKind, NoteRow, SetupLine, SetupState, ThinkingHead, ThinkingState,
};
use ev_ui::slot;

use super::{Canvas, LABEL, chevron, lines_guess, tint};
use crate::feed::hit::Hit;
use crate::theme::slots;

/// The workspace line's height.
pub const ESTIMATE_SETUP: f32 = 32.0;
/// The height of a head line (a thinking segment, a memory recall).
pub const HEAD: f32 = 28.0;

pub fn estimate_note(n: &NoteRow, width: f32) -> f32 {
    let detail = if n.detail.is_empty() {
        0.0
    } else {
        lines_guess(&n.detail, width - 16.0, 6.4) * 16.0 + 2.0
    };
    12.0 + lines_guess(&n.text, width - 16.0, 6.4) * 16.0 + detail
}

pub fn estimate_memory(m: &MemoryRow, width: f32, open: bool) -> f32 {
    if !open {
        return HEAD;
    }
    HEAD + m
        .facts
        .iter()
        .map(|f| lines_guess(&f.text, width - 60.0, 6.4) * 16.0 + 4.0)
        .sum::<f32>()
        + 6.0
}

/// A note: what the system did, in small ink, with its detail under it.
pub fn note(c: &mut Canvas, n: &NoteRow) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    // a mode change is a rule too, as the old viewer draws it
    // (`144c5067:crates/ev-view/src/cards.rs:2541`): quiet text, no
    // button, no model message
    if matches!(n.kind, NoteKind::Close | NoteKind::Mode) {
        return rule_note(c, &n.text);
    }
    let (glyph, text_style) = match n.kind {
        NoteKind::Error => ("\u{26A0}", st.error),
        NoteKind::Mail => ("\u{2709}", st.small),
        NoteKind::Fork => ("\u{2442}", st.small),
        NoteKind::Compact | NoteKind::CompactRequested => ("\u{2193}", st.small),
        NoteKind::Close => ("\u{25A0}", st.faint),
        NoteKind::Discard => ("\u{2715}", st.faint),
        NoteKind::Voice => ("\u{25CF}", st.small),
        NoteKind::Mode | NoteKind::Diagram | NoteKind::FileEdit => ("\u{2022}", st.small),
    };
    let top = 6.0;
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
            Point::new(x + 18.0, top),
            Some(w - 18.0),
        );
    if counts {
        super::tool::right_side(c, ("", 0), "", n.lines, (c.right(), top));
    }
    if !n.detail.is_empty() {
        y += 2.0;
        y += c.put(&n.detail, st.faint, Point::new(x + 18.0, y), Some(w - 18.0));
    }
    y + 6.0
}

/// The old viewer's `rule_note`: quiet text set into a hairline across
/// the column, a 24 point stub of the rule before it and the rest after,
/// 8 points of air around the words.
fn rule_note(c: &mut Canvas, text: &str) -> f32 {
    const STUB: f32 = 24.0;
    const AIR: f32 = 8.0;
    let st = c.st;
    let (x, right) = (c.left, c.right());
    // the old gap above the row is 16, which the row before does not keep
    let top = 17.0;
    let middle = (top + LABEL / 2.0 - 0.5).floor();
    c.rule(x, middle, STUB);
    let words = c.label(text, st.faint, x + STUB + AIR, top);
    let after = x + STUB + AIR + words + AIR;
    c.rule(after, middle, right - after);
    top + LABEL + 6.0
}

/// A recall of memories: the label, and the facts when open.
pub fn memory(c: &mut Canvas, m: &MemoryRow) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    let foldable = c.row.foldable();
    let open = !foldable || c.row.open();
    if foldable {
        c.label(
            chevron(c.row.open()),
            tint(st.mono_dim, slots::FAINT),
            x,
            5.0,
        );
    }
    c.label(
        &m.label,
        tint(st.title, slot::TEXT_DIM),
        x + if foldable { 16.0 } else { 0.0 },
        5.0,
    );
    if foldable {
        c.hit(Rect::new(x - 4.0, 0.0, w + 8.0, HEAD), Hit::Fold);
    }
    let mut y = HEAD;
    if !open {
        return y;
    }
    for fact in &m.facts {
        let level = c.label(&fact.level, st.mono_dim, x + 16.0, y);
        y += c.put(
            &fact.text,
            st.muted,
            Point::new(x + 24.0 + level.max(44.0), y - 1.0),
            Some(w - 24.0 - level.max(44.0)),
        ) + 4.0;
    }
    if m.more > 0 {
        c.label(&format!("+{} more", m.more), st.faint, x + 16.0, y);
        y += 20.0;
    }
    y + 6.0
}

/// The workspace line before the first turn.
pub fn setup(c: &mut Canvas, s: &SetupLine) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    let (text, style) = match s.state {
        SetupState::Pending => ("Preparing workspace\u{2026}".to_owned(), st.faint),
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
            (line, st.faint)
        }
    };
    let shown = c.fit(&text, style, w);
    c.label(&shown, style, x, 8.0);
    ESTIMATE_SETUP
}

/// A thinking segment's head: its label, with the fold.
pub fn thinking(c: &mut Canvas, t: &ThinkingHead) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    let foldable = c.row.foldable();
    if foldable {
        c.label(
            chevron(c.row.open()),
            tint(st.mono_dim, slots::FAINT),
            x,
            5.0,
        );
    }
    let mut at = x + 16.0;
    if t.state == ThinkingState::Live {
        c.label("\u{25CF}", tint(st.small, slot::TEXT_DIM), at, 5.0);
        at += 15.0;
    }
    at += c.label(&t.label, tint(st.muted, slot::TEXT_DIM), at, 5.0) + 8.0;
    if t.truncated {
        c.label("(capture limit reached)", st.faint, at, 5.0);
    }
    if foldable {
        c.hit(Rect::new(x - 4.0, 0.0, w + 8.0, HEAD), Hit::Fold);
    }
    HEAD
}
