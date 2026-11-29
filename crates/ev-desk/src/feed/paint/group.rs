//! An activity group's header.
//!
//! The header reads: a chevron, the label ("3 commands") in muted ink
//! with the thought count beside it, a mark of the group's state, the
//! last call's hint while the group runs or a tally
//! once it is done, how many calls failed in the failure color, and at the
//! right the lines added and removed and the time it took. The items
//! under the header are separate rows, nested one level deeper. A click
//! anywhere on the header toggles the fold.

use ev_draw::geom::Rect;
use ev_live::row::GroupHead;
use ev_ui::slot;

use super::tool::right_side;
use super::{Canvas, LABEL, LEVEL, LINE, fmt, tint};
use crate::feed::hit::Hit;
use crate::icons::Icon;
use crate::theme::{role, slots, space};

const PAD: f32 = space::S4;
pub(super) const HEIGHT: f32 = LINE + 2.0 * PAD;

/// The group's header line: disclosure, label, status and tally, then
/// the failures, lines changed and time at the right. The state mark
/// follows the label to keep text on the feed's nesting grid.
pub fn group(c: &mut Canvas, head: &GroupHead) -> f32 {
    let st = c.st;
    let (x, right) = (c.left, c.right());
    let top = PAD;
    let bounds = Rect::new(x - PAD, 0.0, c.w + 2.0 * PAD, HEIGHT);
    // frame only the disclosure; the expanded rows stay on the reading ground.
    c.framed(bounds, role::BG, role::LINE, crate::theme::radius::CONTROL);
    let text = top + (LINE - LABEL) / 2.0;
    // one glyph in the gutter: the fold chevron
    c.gutter_chevron(c.row.open(), x, (top, LINE));
    let mut at = x + LEVEL;
    // disclosure, the primary label and the state survive at narrow widths.
    let label = c.fit(&head.label, st.row_title, right - at - LEVEL - space::S8);
    at += c.label(&label, tint(st.row_title, slot::TEXT), at, text) + space::S8;
    let failed = match head.failed {
        0 => String::new(),
        1 => "1 call failed".to_owned(),
        n => format!("{n} calls failed"),
    };
    let timing = head.elapsed_ms.map(fmt::duration).unwrap_or_default();
    // reserve secondary summaries before painting either end of the line.
    // a failure remains visible in the icon when its count cannot fit.
    let mut room = right - at - LEVEL - space::S8;
    let failed_width = c.width(&failed, st.faint) + space::S12;
    let show_failed = !failed.is_empty() && failed_width <= room;
    if show_failed {
        room -= failed_width;
    }
    let mut changes_width = 0.0;
    if head.added > 0 {
        changes_width += c.width(&format!("+{}", head.added), st.faint) + space::S12;
    }
    if head.removed > 0 {
        changes_width += c.width(&format!("-{}", head.removed), st.faint) + space::S4;
    }
    let show_changes = changes_width <= room;
    if show_changes {
        room -= changes_width;
    }
    let show_timing = c.width(&timing, st.faint) + space::S8 <= room;
    // the failures sit left of the lines changed here, unlike a call's
    // status, which is the last thing on its line
    let mut edge = right_side(
        c,
        ("", slots::FAINT),
        if show_timing { &timing } else { "" },
        if show_changes {
            (head.added, head.removed)
        } else {
            (0, 0)
        },
        (right, text),
    );
    if show_failed {
        edge -= c.label_right(&failed, tint(st.faint, slots::FAILED), edge, text) + space::S12;
    }
    if head.thoughts > 0 && head.calls > 0 {
        let words = fmt::count(u64::from(head.thoughts), "thought", "thoughts");
        let width = c.width(&words, st.row_title) + space::S8;
        if width <= edge - at - LEVEL - space::S8 {
            at += c.label(&words, tint(st.row_title, slot::TEXT_DIM), at, text) + space::S8;
        }
    }
    let (icon, ink) = if head.running {
        (
            Icon::Loader,
            if head.failed > 0 && !show_failed {
                slots::FAILED
            } else {
                slot::TEXT_DIM
            },
        )
    } else if head.failed > 0 {
        (Icon::ChartGantt, slots::FAILED)
    } else {
        (Icon::ChartGantt, slots::FAINT)
    };
    c.gutter_kind(icon, ink, at, (top, LINE));
    at += LEVEL;
    // the live command while it runs, the tally once it is done
    let (words, style) = match (&head.preview, head.running) {
        (Some(preview), true) => (preview.as_ref(), st.mono_dim),
        _ => (head.tally.as_ref(), tint(st.row_title, slot::TEXT_DIM)),
    };
    let room = edge - at - space::S8;
    if room > 24.0 && !words.is_empty() {
        let shown = c.fit(words, style, room);
        c.label(&shown, style, at, text);
    }
    c.hit(bounds, Hit::Fold);
    HEIGHT
}
