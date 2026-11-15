//! An activity group's header.
//!
//! The header reads: a chevron, a mark (running work, a failure, or a
//! finished run), the label ("3 commands") in muted ink with the thought
//! count beside it, the last call's hint while the group runs or a tally
//! once it is done, how many calls failed in the failure color, and at the
//! right the lines added and removed and the time it took. The items
//! under the header are separate rows, nested one level deeper; the
//! indent guide is drawn by them. A click anywhere on the header toggles
//! the fold.

use ev_draw::geom::{Point, Rect};
use ev_live::row::GroupHead;
use ev_ui::slot;

use super::tool::right_side;
use super::{Canvas, GUTTER_CHEVRON, GUTTER_ICON, LABEL, LEVEL, LINE, fmt, tint};
use crate::feed::hit::Hit;
use crate::icons::Icon;
use crate::theme::slots;

/// The group's header line, as the old viewer's: a chevron, the gantt
/// icon, the label and the tally in 12 point text, then at the right how
/// many calls failed, the lines changed and the time.
pub fn group(c: &mut Canvas, head: &GroupHead) -> f32 {
    let st = c.st;
    let (x, right) = (c.left, c.right());
    let (top, bottom) = (0.0, 0.0);
    let text = top + (LINE - LABEL) / 2.0;
    let chevron = if c.row.open() {
        Icon::ChevronDown
    } else {
        Icon::ChevronRight
    };
    c.icon(
        chevron,
        Point::new(x, top + (LINE - GUTTER_CHEVRON) / 2.0),
        GUTTER_CHEVRON,
        slots::FAINT,
    );
    let ink = if head.running {
        slot::TEXT_DIM
    } else if head.failed > 0 {
        slots::FAILED
    } else {
        slots::FAINT
    };
    c.icon(
        Icon::ChartGantt,
        Point::new(x + GUTTER_CHEVRON, top + (LINE - GUTTER_ICON) / 2.0),
        GUTTER_ICON,
        ink,
    );
    let mut at = x + LEVEL;
    at += c.label(&head.label, tint(st.row_title, slot::TEXT), at, text) + 8.0;
    if head.thoughts > 0 && head.calls > 0 {
        let words = fmt::count(u64::from(head.thoughts), "thought", "thoughts");
        at += c.label(&words, tint(st.row_title, slot::TEXT_DIM), at, text) + 8.0;
    }
    let failed = match head.failed {
        0 => String::new(),
        1 => "1 call failed".to_owned(),
        n => format!("{n} calls failed"),
    };
    let timing = head.elapsed_ms.map(fmt::duration).unwrap_or_default();
    // the failures sit left of the lines changed here, unlike a call's
    // status, which is the last thing on its line
    let mut edge = right_side(
        c,
        ("", slots::FAINT),
        &timing,
        (head.added, head.removed),
        (right, text),
    );
    if !failed.is_empty() {
        edge -= c.label_right(&failed, tint(st.faint, slots::FAILED), edge, text) + 12.0;
    }
    // the live command while it runs, the tally once it is done
    let (words, style) = match (&head.preview, head.running) {
        (Some(preview), true) => (preview.as_ref(), st.mono_dim),
        _ => (head.tally.as_ref(), tint(st.row_title, slot::TEXT_DIM)),
    };
    let room = edge - at - 8.0;
    if room > 24.0 && !words.is_empty() {
        let shown = c.fit(words, style, room);
        c.label(&shown, style, at, text);
    }
    c.hit(
        Rect::new(x - 4.0, top - 2.0, c.w + 8.0, LINE + 4.0),
        Hit::Fold,
    );
    top + LINE + bottom
}
