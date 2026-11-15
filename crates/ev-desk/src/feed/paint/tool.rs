//! A tool call: one line, and a subagent's child row.
//!
//! The line reads left to right: the fold chevron (when the call has
//! detail), a mark of how it stands, the verb in muted ink, the hint
//! (the command, path or query) in faint monospace cut to fit with an
//! ellipsis, the reason of a failure in the failure color, and at the
//! right the duration and counts. A click anywhere on the line toggles
//! its detail.

use std::borrow::Cow;

use ev_draw::geom::{Point, Rect};
use ev_live::row::{ChildRef, ProcessStatus, ToolLine, ToolState};
use ev_ui::slot;

use super::{ACTIVITY_BOTTOM, ACTIVITY_TOP, Canvas, LABEL, LINE, fmt, tint};
use crate::feed::hit::Hit;
use crate::feed::model::FeedRow;
use crate::icons::Icon;
use crate::theme::slots;

/// The space above a call's line and below it: an activity that does not
/// sit in a group has the old viewer's gaps to the prose around it, and
/// an open one has the rows of its detail below it instead.
pub fn margins(row: &FeedRow) -> (f32, f32) {
    if row.nesting() > 1 {
        (0.0, 0.0)
    } else {
        (ACTIVITY_TOP, if row.open() { 0.0 } else { ACTIVITY_BOTTOM })
    }
}

/// A call's or a group's row height with the space around it.
pub fn height(row: &FeedRow) -> f32 {
    let (top, bottom) = margins(row);
    top + LINE + bottom
}

/// The width of the chevron's and the mark's columns: a 12 point icon
/// and 2, a 14 point icon and 6.
const CHEVRON: f32 = 14.0;
const MARK: f32 = 20.0;
/// The old viewer's icon sizes.
const CHEVRON_ICON: f32 = 12.0;
const MARK_ICON: f32 = 14.0;
/// Between the groups at the right of a line (`ml_3`).
const GAP: f32 = 12.0;

/// The icon of a tool, by name.
fn icon_of(name: &str) -> Icon {
    match name {
        "shell" | "experiment" => Icon::Terminal,
        "read_file" => Icon::FileText,
        "write_file" | "edit_file" => Icon::FilePen,
        "glob_files" => Icon::Folder,
        "grep_files" | "mcp_search" => Icon::Search,
        "subagent" => Icon::Users,
        "machines" => Icon::Server,
        "memory" | "skill" => Icon::Bookmark,
        "browser" => Icon::Globe,
        other if other == "mcp_select_tool" || other.starts_with("mcp__") => Icon::Plug,
        _ => Icon::CircleCheck,
    }
}

/// A call's icon and its ink: faint once it ran, the second ink while it runs
/// (the old viewer's spinner; running has no hue), the failure color when it failed.
pub fn mark(name: &str, state: ToolState) -> (Icon, u8) {
    match state {
        ToolState::Running => (Icon::Loader, slot::TEXT_DIM),
        ToolState::Failed | ToolState::Interrupted => (icon_of(name), slots::FAILED),
        ToolState::Background | ToolState::Done | ToolState::Skipped => {
            (icon_of(name), slots::FAINT)
        }
    }
}

/// What sits at the right of a line, from the right edge in: the status
/// words, the time, then the lines added and removed. Returns the left
/// edge of what it wrote. A part that is empty leaves no gap.
pub fn right_side(
    c: &mut Canvas,
    (status, tone): (&str, u8),
    timing: &str,
    (added, removed): (u64, u64),
    (right, y): (f32, f32),
) -> f32 {
    let st = c.st;
    let mut edge = right;
    if !status.is_empty() {
        edge -= c.label_right(status, tint(st.faint, tone), edge, y) + GAP;
    }
    if !timing.is_empty() {
        edge -= c.label_right(timing, st.faint, edge, y) + 8.0;
    }
    if added > 0 || removed > 0 {
        // "+2 -11": one text each, 4 apart
        if removed > 0 {
            let text = format!("-{removed}");
            edge -= c.label_right(&text, tint(st.faint, slots::FAILED), edge, y) + 4.0;
        }
        if added > 0 {
            let text = format!("+{added}");
            edge -= c.label_right(&text, tint(st.faint, slots::RUNNING), edge, y) + GAP;
        }
    }
    edge
}

/// One tool call.
pub fn tool(c: &mut Canvas, line: &ToolLine) -> f32 {
    let st = c.st;
    let (x, right) = (c.left, c.right());
    let (top, bottom) = margins(c.row);
    c.rule_top = top;
    c.rule_bottom = bottom;
    let text = top + (LINE - LABEL) / 2.0;
    if c.row.foldable() {
        let chevron = if c.row.open() {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        };
        c.icon(
            chevron,
            Point::new(x, top + (LINE - CHEVRON_ICON) / 2.0),
            CHEVRON_ICON,
            slots::FAINT,
        );
    }
    let (icon, ink) = mark(&line.name, line.state);
    c.icon(
        icon,
        Point::new(x + CHEVRON, top + (LINE - MARK_ICON) / 2.0),
        MARK_ICON,
        ink,
    );
    let at = x + CHEVRON + MARK;

    // the words at the right: how it ended, the time, the lines changed
    let mut timing = Vec::with_capacity(2);
    if let Some(ms) = line.duration_ms {
        timing.push(fmt::duration(ms));
    }
    if let Some((total, failed)) = line.tests {
        timing.push(if failed > 0 {
            format!(
                "{} \u{b7} {failed} failed",
                fmt::count(total, "test", "tests")
            )
        } else {
            fmt::count(total, "test", "tests")
        });
    }
    let timing = timing.join(" \u{b7} ");
    // a process surface says where the process stands in the product's
    // words; any other failure says why
    let failed = line.state == ToolState::Failed;
    let reason = line.reason.as_deref().filter(|r| !r.is_empty());
    let (status, tone) = match (line.process, reason) {
        (Some(process), _) => (
            process.label().into_owned(),
            if matches!(process, ProcessStatus::Failed(_)) {
                slots::FAILED
            } else {
                slots::FAINT
            },
        ),
        (None, Some(reason)) => (
            c.fit(reason, st.faint, (right - at) * 0.4).into_owned(),
            if failed { slots::FAILED } else { slots::FAINT },
        ),
        (None, None) => (String::new(), slots::FAINT),
    };
    let edge = right_side(
        c,
        (&status, tone),
        &timing,
        (line.added, line.removed),
        (right, text),
    );

    // the verb in muted ink (the failure color when it failed), then the
    // hint, one space after it: a path in monospace, the rest in sans
    let verb_style = tint(
        st.faint,
        if failed {
            slots::FAILED
        } else {
            slot::TEXT_DIM
        },
    );
    let space = c.width(" ", verb_style);
    let verb_w = c.label(&line.verb, verb_style, at, text);
    let hint_at = at + verb_w + space;
    let hint_style = if matches!(&*line.name, "read_file" | "write_file" | "edit_file") {
        st.mono_dim
    } else {
        st.faint
    };
    // a finished file change names where it starts, as `path:line`
    let named = match c.row.edit_line() {
        Some(at) => Cow::Owned(format!("{}:{at}", line.hint)),
        None => Cow::Borrowed(&*line.hint),
    };
    let hint = c.fit(&named, hint_style, (edge - hint_at - GAP).max(20.0));
    c.label(&hint, hint_style, hint_at, text);
    if c.row.foldable() {
        let rect = Rect::new(x - 6.0, top, c.w + 12.0, LINE);
        c.hit(rect, Hit::Fold);
    }
    top + LINE + bottom
}

/// A subagent's child session: its task, its status, and an "Open"
/// button that opens the session in a tab.
pub fn child(c: &mut Canvas, child: &ChildRef) -> f32 {
    let st = c.st;
    let (x, right) = (c.left, c.right());
    let (top, bottom) = margins(c.row);
    c.rule_top = top;
    c.rule_bottom = bottom;
    let y = top + (LINE - LABEL) / 2.0;
    let (glyph, color) = match &*child.status {
        "running" => ("\u{25CF}", slot::TEXT_DIM),
        "done" | "completed" => ("\u{2713}", slots::FAINT),
        "failed" | "error" => ("\u{2715}", slots::FAILED),
        "interrupted" | "cancelled" => ("\u{25A0}", slots::WAITING),
        _ => ("\u{25CB}", slots::FAINT),
    };
    // the chevron says whether the child's rows are open below the row
    let chevron = if c.row.inline() {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    c.icon(
        chevron,
        Point::new(x, top + (LINE - CHEVRON_ICON) / 2.0),
        CHEVRON_ICON,
        slots::FAINT,
    );
    c.label(glyph, tint(st.small, color), x + CHEVRON, y);
    let pill_w = c.width("Open", st.small) + 20.0;
    let pill = Rect::new(right - pill_w, top, pill_w, LINE);
    c.framed(pill, slot::SURFACE, slot::BORDER, 6.0);
    c.label("Open", tint(st.small, slots::LINK), pill.x + 10.0, y);
    c.hit(pill, Hit::OpenChild);
    let mut at = x + 2.0 * CHEVRON + 2.0;
    let status = if child.machine.is_empty() {
        child.status.to_string()
    } else {
        format!("{} \u{b7} {}", child.status, child.machine)
    };
    let status_w = c.width(&status, st.faint);
    let room = (pill.x - at - status_w - 24.0).max(40.0);
    let task = c.fit(&child.task, st.muted, room);
    at += c.label(&task, tint(st.muted, slot::TEXT_DIM), at, y) + 12.0;
    c.label(&status, st.faint, at, y);
    top + LINE + bottom
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_running_call_has_no_hue_and_a_finished_one_keeps_its_own() {
        assert_eq!(
            mark("bash", ToolState::Running),
            (Icon::Loader, slot::TEXT_DIM)
        );
        assert_eq!(mark("bash", ToolState::Failed).1, slots::FAILED);
        assert_eq!(mark("bash", ToolState::Done).1, slots::FAINT);
    }
}
