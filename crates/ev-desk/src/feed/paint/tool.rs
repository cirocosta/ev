//! A tool call: one line, and a subagent's child row.
//!
//! The line reads left to right: the fold chevron (when the call has
//! detail), a mark of how it stands, the verb in muted ink, the hint
//! (the command, path or query) in faint monospace cut to fit with an
//! ellipsis, the reason of a failure in the failure color, and at the
//! right the duration and counts. A click anywhere on the line toggles
//! its detail.

use ev_draw::geom::Rect;
use ev_live::row::{ChildRef, ProcessStatus, ToolLine, ToolState};
use ev_ui::slot;

use super::{Canvas, chevron, fmt, tint};
use crate::feed::hit::Hit;
use crate::theme::slots;

/// The tool line's height.
pub const HEIGHT: f32 = 30.0;
/// Where the label's top is, to center it in the line.
const TOP: f32 = 6.0;
/// The width of the chevron and of the mark columns.
const COLUMN: f32 = 15.0;

/// The glyph and palette slot that mark a call's state.
pub fn mark(state: ToolState) -> (&'static str, u8) {
    match state {
        ToolState::Running => ("\u{25CF}", slots::RUNNING),
        ToolState::Background => ("\u{25D0}", slots::RUNNING),
        ToolState::Done => ("\u{2713}", slots::FAINT),
        ToolState::Failed => ("\u{2715}", slots::FAILED),
        ToolState::Interrupted => ("\u{25A0}", slots::WAITING),
        ToolState::Skipped => ("\u{2013}", slots::FAINT),
    }
}

/// Writes the facts at the right end of a line: `meta` faint, and the
/// lines added and removed before it in their colors. Returns the left
/// edge of what it wrote.
pub fn right_meta(
    c: &mut Canvas,
    meta: &str,
    (added, removed): (u64, u64),
    right: f32,
    tone: Option<u8>,
) -> f32 {
    let st = c.st;
    let mut edge = right;
    let style = tone.map_or(st.faint, |slot| tint(st.faint, slot));
    edge -= c.label_right(meta, style, edge, TOP);
    if !meta.is_empty() {
        edge -= 12.0;
    }
    if removed > 0 {
        let text = format!("\u{2212}{removed}");
        edge -= c.label_right(&text, tint(st.small, slots::FAILED), edge, TOP) + 8.0;
    }
    if added > 0 {
        let text = format!("+{added}");
        edge -= c.label_right(&text, tint(st.small, slots::RUNNING), edge, TOP) + 8.0;
    }
    edge
}

/// One tool call.
pub fn tool(c: &mut Canvas, line: &ToolLine) -> f32 {
    let st = c.st;
    let (x, right) = (c.left, c.right());
    if c.row.foldable() {
        c.label(
            chevron(c.row.open()),
            tint(st.mono_dim, slots::FAINT),
            x,
            TOP,
        );
    }
    let (glyph, color) = mark(line.state);
    c.label(glyph, tint(st.small, color), x + COLUMN, TOP);
    let mut at = x + 2.0 * COLUMN + 2.0;

    // what sits at the right: counts, then the duration and the rest
    let mut meta = Vec::with_capacity(4);
    if let Some(ms) = line.duration_ms {
        meta.push(fmt::duration(ms));
    }
    if let Some(lines) = line.output_lines.filter(|&n| n > 0) {
        meta.push(fmt::count(lines, "line", "lines"));
    }
    if let Some((total, failed)) = line.tests {
        let text = if failed > 0 {
            format!(
                "{} \u{b7} {failed} failed",
                fmt::count(total, "test", "tests")
            )
        } else {
            fmt::count(total, "test", "tests")
        };
        meta.push(text);
    }
    // a process surface says where the process stands, in the product's
    // words; a failure shows in the failure color
    let status = line.process.map(|status| (status, status.label()));
    let failed_exit = matches!(status, Some((ProcessStatus::Failed(_), _)));
    if let Some((_, label)) = &status {
        meta.insert(0, label.to_string());
    }
    let meta = meta.join(" \u{b7} ");
    let edge = right_meta(
        c,
        &meta,
        (line.added, line.removed),
        right,
        failed_exit.then_some(slots::FAILED),
    );

    // the verb, the hint, and why it failed
    let verb_style = tint(st.muted, slot::TEXT_DIM);
    at += c.label(&line.verb, verb_style, at, TOP) + 8.0;
    // "Failed \u{b7} exit 101" already says what the reason would
    let reason = line
        .reason
        .as_deref()
        .filter(|r| !r.is_empty() && !failed_exit);
    let reason_text = reason.map(|r| c.fit(r, st.error, ((edge - at) * 0.45).max(60.0)));
    let reason_w = reason_text
        .as_deref()
        .map_or(0.0, |r| c.width(r, st.error) + 12.0);
    let room = (edge - at - reason_w).max(20.0);
    let hint = c.fit(&line.hint, st.mono_dim, room);
    let hint_w = c.label(&hint, st.mono_dim, at, TOP);
    if let Some(reason) = reason_text {
        c.label(&reason, st.error, at + hint_w + 12.0, TOP);
    }
    if c.row.foldable() {
        let rect = Rect::new(x - 6.0, 0.0, c.w + 12.0, HEIGHT);
        c.hit(rect, Hit::Fold);
    }
    HEIGHT
}

/// A subagent's child session: its task, its status, and an "Open"
/// button that opens the session in a tab.
pub fn child(c: &mut Canvas, child: &ChildRef) -> f32 {
    let st = c.st;
    let (x, right) = (c.left, c.right());
    let (glyph, color) = match &*child.status {
        "running" => ("\u{25CF}", slots::RUNNING),
        "done" | "completed" => ("\u{2713}", slots::FAINT),
        "failed" | "error" => ("\u{2715}", slots::FAILED),
        "interrupted" | "cancelled" => ("\u{25A0}", slots::WAITING),
        _ => ("\u{25CB}", slots::FAINT),
    };
    c.label(glyph, tint(st.small, color), x, TOP);
    let pill_w = c.width("Open", st.small) + 20.0;
    let pill = Rect::new(right - pill_w, 3.0, pill_w, 24.0);
    c.framed(pill, slot::SURFACE, slot::BORDER, 6.0);
    c.label("Open", tint(st.small, slots::LINK), pill.x + 10.0, TOP);
    c.hit(pill, Hit::OpenChild);
    let mut at = x + COLUMN + 2.0;
    let status = if child.machine.is_empty() {
        child.status.to_string()
    } else {
        format!("{} \u{b7} {}", child.status, child.machine)
    };
    let status_w = c.width(&status, st.faint);
    let room = (pill.x - at - status_w - 24.0).max(40.0);
    let task = c.fit(&child.task, st.muted, room);
    at += c.label(&task, tint(st.muted, slot::TEXT_DIM), at, TOP) + 12.0;
    c.label(&status, st.faint, at, TOP);
    HEIGHT + 2.0
}
