//! An activity group's header.
//!
//! The header reads as the iOS app's tool group does: a chevron, then
//! the intent or a sentence of what ran in the ink
//! of a call's verb. While the group runs, the last call's hint or
//! a running mark follows it. How many calls failed is in the failure
//! color, and at
//! the right, while it runs, the lines added and removed, and the time
//! it took. The items
//! under the header are separate rows, nested one level deeper. A click
//! anywhere on the header toggles the fold.

use ev_draw::geom::Rect;
use ev_live::row::GroupHead;
use ev_ui::slot;

use super::tool::right_side;
use super::{Canvas, LABEL, LEVEL, LINE, fmt, tint};
use crate::feed::hit::Hit;
use crate::icons::Icon;
use crate::theme::{slots, space};

const PAD: f32 = space::S2;
pub(super) const HEIGHT: f32 = LINE + 2.0 * PAD;

pub(super) fn title_room(width: f32) -> f32 {
    width - 2.0 * LEVEL - space::S8
}

/// The group's header line: disclosure, label, status and tally, then
/// the failures, lines changed and time at the right. The state mark
/// follows the label to keep text on the feed's nesting grid.
pub fn group(c: &mut Canvas, head: &GroupHead) -> f32 {
    let st = c.st;
    let (x, right) = (c.left, c.right());
    let top = PAD;
    let bounds = Rect::new(x - PAD, 0.0, c.w + 2.0 * PAD, HEIGHT);
    // no frame: the fold chevron marks the disclosure, and a box would
    // compete with the prose around it
    let text = top + (LINE - LABEL) / 2.0;
    // one glyph in the gutter: the fold chevron
    c.gutter_chevron(c.row.open(), x, (top, LINE));
    let mut at = x + LEVEL;
    // disclosure, the primary label and the state survive at narrow widths.
    let title_style = super::activity_title(&st);
    let label = c.fit(head.title(), title_style, title_room(c.w));
    at += c.label(&label, title_style, at, text) + space::S8;
    let failed = match head.failed {
        0 => String::new(),
        1 => "1 call failed".to_owned(),
        n => format!("{n} calls failed"),
    };
    let timing = head.elapsed_ms.and_then(fmt::notable).unwrap_or_default();
    // reserve secondary summaries before painting either end of the line.
    // a failure remains visible in the icon when its count cannot fit.
    let mut room = right - at - LEVEL - space::S8;
    let failed_width = c.width(&failed, st.faint) + space::S12;
    let show_failed = !failed.is_empty() && failed_width <= room;
    if show_failed {
        room -= failed_width;
    }
    // the counts of each edit add up while the run goes on. once it is
    // over the turn's own list says what changed, each line once
    let (added, removed) = if head.running {
        (head.added, head.removed)
    } else {
        (0, 0)
    };
    let mut changes_width = 0.0;
    if added > 0 {
        changes_width += c.width(&format!("+{added}"), st.faint) + space::S12;
    }
    if removed > 0 {
        changes_width += c.width(&format!("-{removed}"), st.faint) + space::S4;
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
            (added, removed)
        } else {
            (0, 0)
        },
        (right, text),
    );
    if show_failed {
        edge -= c.label_right(&failed, tint(st.faint, slots::FAILED), edge, text) + space::S12;
    }
    let preview = head.preview.as_deref().filter(|hint| !hint.is_empty());
    // use one status slot. when the failure count cannot fit, keep its
    // ink even if the live call has no preview.
    let hidden_failure = head.failed > 0 && !show_failed;
    let mark = if head.running && preview.is_none() {
        let ink = if hidden_failure {
            slots::FAILED
        } else {
            slot::TEXT_DIM
        };
        Some((Icon::Loader, ink))
    } else if hidden_failure {
        Some((Icon::CircleAlert, slots::FAILED))
    } else {
        None
    };
    if let Some((icon, ink)) = mark {
        c.gutter_kind(icon, ink, at, (top, LINE));
        at += LEVEL;
    }
    let (words, style) = match (preview, head.running) {
        (Some(preview), true) => (preview, super::activity_path(&st)),
        _ => (
            head.tally.as_ref(),
            super::activity_text(&st, slot::TEXT_DIM),
        ),
    };
    let room = edge - at - space::S8;
    if room > 24.0 && !words.is_empty() {
        let shown = c.fit(words, style, room);
        c.label(&shown, style, at, text);
    }
    c.hit(bounds, Hit::Fold);
    HEIGHT
}
