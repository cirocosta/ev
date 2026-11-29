//! A tool call: one line, and a subagent's child row.
//!
//! The line reads left to right: the fold chevron (when the call has
//! detail), a mark of how it stands, the verb in muted ink, the hint
//! (the command, path or query) in faint monospace cut to fit with an
//! ellipsis, the reason of a failure in the failure color, and at the
//! right the duration and counts. A click anywhere on the line toggles
//! its detail.

use std::borrow::Cow;

use ev_draw::geom::Rect;
use ev_live::row::{ChildRef, ProcessStatus, ToolLine, ToolState};
use ev_ui::slot;

use super::{Canvas, LABEL, LEVEL, LINE, fmt, tint};
use crate::feed::hit::Hit;
use crate::feed::model::FeedRow;
use crate::icons::Icon;
use crate::theme::slots;

/// A call's or a group's row height: one line; the gap above it is
/// [`super::gap_above`]'s.
pub fn height(_row: &FeedRow) -> f32 {
    LINE
}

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
        edge -= c.label_right(status, tint(st.small, tone), edge, y) + GAP;
    }
    if !timing.is_empty() {
        edge -= c.label_right(timing, st.faint, edge, y) + 8.0;
    }
    if added > 0 || removed > 0 {
        // "+2 -11": one text each, 4 apart; a zero is not written
        let (plus, minus) = fmt::counts(added, removed);
        if !minus.is_empty() {
            edge -= c.label_right(&minus, tint(st.faint, slots::FAILED), edge, y) + 4.0;
        }
        if !plus.is_empty() {
            edge -= c.label_right(&plus, tint(st.faint, slots::RUNNING), edge, y) + GAP;
        }
    }
    edge
}

/// One tool call.
pub fn tool(c: &mut Canvas, line: &ToolLine) -> f32 {
    let st = c.st;
    let (x, right) = (c.left, c.right());
    let (top, bottom) = (0.0, 0.0);
    let text = top + (LINE - LABEL) / 2.0;
    // one glyph in the gutter: the kind icon; whether the call is open
    // shows by its output below it
    let (icon, ink) = mark(&line.name, line.state);
    c.gutter_kind(icon, ink, x, (top, LINE));
    // the icons hang in the gutter; the text starts one level in
    let at = x + LEVEL;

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
    // words, except that it ended well, which the quiet row already says
    // (as on iOS); any other failure says why
    let failed = line.state == ToolState::Failed;
    let reason = line.reason.as_deref().filter(|r| !r.is_empty());
    let (status, tone) = match (line.process, reason) {
        (Some(ProcessStatus::Completed), _) => (String::new(), slot::TEXT_DIM),
        (Some(process), _) => (
            process.label().into_owned(),
            if matches!(process, ProcessStatus::Failed(_)) {
                slots::FAILED
            } else {
                slot::TEXT_DIM
            },
        ),
        (None, Some(reason)) => (
            c.fit(reason, st.small, (right - at) * 0.4).into_owned(),
            if failed {
                slots::FAILED
            } else {
                slot::TEXT_DIM
            },
        ),
        (None, None) => (String::new(), slot::TEXT_DIM),
    };
    // the verb in muted ink (the failure color when it failed), then the
    // hint, one space after it: a path in monospace, the rest in sans
    let verb_style = tint(
        st.row_title,
        if failed { slots::FAILED } else { slot::TEXT },
    );
    let space = c.width(" ", verb_style);
    let verb_w = c.label(&line.verb, verb_style, at, text);
    let hint_at = at + verb_w + space;
    let hint_style = if matches!(&*line.name, "read_file" | "write_file" | "edit_file") {
        st.mono_dim
    } else {
        tint(st.row_title, slot::TEXT_DIM)
    };
    // a finished file change names where it starts, as `path:line`
    let named = match c.row.edit_line() {
        Some(at) => Cow::Owned(format!("{}:{at}", line.hint)),
        None => Cow::Borrowed(&*line.hint),
    };
    let suffix = count_suffix(&named);
    // the preview's count has priority when metadata would leave less
    // room than the count alone needs.
    let keep_meta = match suffix {
        Some(at) => {
            let mut width = 0.0;
            if !status.is_empty() {
                width += c.width(&status, st.small) + GAP;
            }
            if !timing.is_empty() {
                width += c.width(&timing, st.faint) + 8.0;
            }
            if line.added > 0 {
                width += c.width(&format!("+{}", line.added), st.faint) + GAP;
            }
            if line.removed > 0 {
                width += c.width(&format!("-{}", line.removed), st.faint) + 4.0;
            }
            width + c.width(&named[at..], hint_style) <= right - hint_at - GAP
        }
        None => true,
    };
    let edge = right_side(
        c,
        (if keep_meta { &status } else { "" }, tone),
        if keep_meta { &timing } else { "" },
        if keep_meta {
            (line.added, line.removed)
        } else {
            (0, 0)
        },
        (right, text),
    );
    let room = (edge - hint_at - GAP).max(0.0);
    // a preview's count of what it leaves out (" · +2 more") is never
    // cut: the body before it gives way
    let hint = match suffix {
        Some(at) if c.width(&named, hint_style) > room => {
            let (body, count) = named.split_at(at);
            let body_room = (room - c.width(count, hint_style)).max(0.0);
            let body = if body_room >= c.width(crate::text::ELLIPSIS, hint_style) {
                c.fit(body, hint_style, body_room)
            } else {
                Cow::Borrowed("")
            };
            Cow::Owned(format!("{body}{count}"))
        }
        _ => c.fit(&named, hint_style, room),
    };
    c.label(&hint, hint_style, hint_at, text);
    if c.row.foldable() {
        let rect = Rect::new(x - 6.0, top - 2.0, c.w + 12.0, LINE + 4.0);
        c.hit(rect, Hit::Fold);
    }
    top + LINE + bottom
}

/// Where a hint's count of what it leaves out starts: the ` · +N more`
/// or ` · +N lines` that ends a shell preview or title.
fn count_suffix(hint: &str) -> Option<usize> {
    let at = hint.rfind(" \u{b7} +")?;
    let rest = &hint[at + " \u{b7} +".len()..];
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    (digits > 0 && matches!(&rest[digits..], " more" | " lines")).then_some(at)
}

/// A subagent's child session: its task, its status, and an "Open"
/// button that opens the session in a tab.
pub fn child(c: &mut Canvas, child: &ChildRef) -> f32 {
    let st = c.st;
    let (x, right) = (c.left, c.right());
    let (top, bottom) = (0.0, 0.0);
    let y = top + (LINE - LABEL) / 2.0;
    let (glyph, color) = match &*child.status {
        "running" => (Icon::Loader, slot::TEXT_DIM),
        "done" | "completed" => (Icon::Check, slots::FAINT),
        "failed" | "error" => (Icon::X, slots::FAILED),
        "interrupted" | "cancelled" => (Icon::Square, slots::WAITING),
        _ => (Icon::Circle, slots::FAINT),
    };
    c.gutter_kind(glyph, color, x, (top, LINE));
    let pill_w = c.width("Open", st.small) + 20.0;
    let pill = Rect::new(right - pill_w, top, pill_w, LINE);
    c.framed(pill, slot::SURFACE, slot::BORDER, 6.0);
    c.label("Open", tint(st.small, slots::LINK), pill.x + 10.0, y);
    c.hit(pill, Hit::OpenChild);
    let mut at = x + LEVEL;
    let status = if child.machine.is_empty() {
        child.status.to_string()
    } else {
        format!("{} \u{b7} {}", child.status, child.machine)
    };
    let status_w = c.width(&status, st.small);
    let room = (pill.x - at - status_w - 24.0).max(40.0);
    let ui = tint(st.row_title, slot::TEXT_DIM);
    let task = c.fit(&child.task, ui, room);
    let used = c.label(&task, ui, at, y);
    // a child with no task starts its status on the text edge
    if used > 0.0 {
        at += used + 12.0;
    }
    c.label(&status, st.small, at, y);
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
