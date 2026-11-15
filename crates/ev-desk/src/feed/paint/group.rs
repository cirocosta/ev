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

use ev_draw::geom::Rect;
use ev_live::row::GroupHead;
use ev_ui::slot;

use super::tool::{HEIGHT, right_meta};
use super::{Canvas, chevron, fmt, tint};
use crate::feed::hit::Hit;
use crate::theme::slots;

const TOP: f32 = 6.0;

/// The group's header line.
pub fn group(c: &mut Canvas, head: &GroupHead) -> f32 {
    let st = c.st;
    let (x, right) = (c.left, c.right());
    c.label(
        chevron(c.row.open()),
        tint(st.mono_dim, slots::FAINT),
        x,
        TOP,
    );
    let (glyph, color) = if head.running {
        ("\u{25CF}", slots::RUNNING)
    } else if head.failed > 0 {
        ("\u{2715}", slots::FAILED)
    } else {
        ("\u{2713}", slots::FAINT)
    };
    c.label(glyph, tint(st.small, color), x + 15.0, TOP);
    let mut at = x + 32.0;
    at += c.label(&head.label, tint(st.title, slot::TEXT_DIM), at, TOP) + 8.0;
    if head.thoughts > 0 && head.calls > 0 {
        let text = format!(
            "\u{b7} {}",
            fmt::count(u64::from(head.thoughts), "thought", "thoughts")
        );
        at += c.label(&text, st.faint, at, TOP) + 10.0;
    }
    let meta = head.elapsed_ms.map(fmt::duration).unwrap_or_default();
    let edge = right_meta(c, &meta, (head.added, head.removed), right, None);
    if head.failed > 0 {
        let text = if head.failed == 1 {
            "1 call failed".to_owned()
        } else {
            format!("{} calls failed", head.failed)
        };
        let width = c.width(&text, st.error) + 12.0;
        if at + width < edge {
            c.label(&text, st.error, at, TOP);
            at += width;
        }
    }
    // the preview while it runs, the tally once it is done
    let (text, style) = match (&head.preview, head.running) {
        (Some(preview), true) => (preview.as_ref(), st.mono_dim),
        _ => (head.tally.as_ref(), st.faint),
    };
    let room = edge - at - 8.0;
    if room > 24.0 && !text.is_empty() {
        let shown = c.fit(text, style, room);
        c.label(&shown, style, at, TOP);
    }
    c.hit(Rect::new(x - 4.0, 0.0, c.w + 8.0, HEIGHT), Hit::Fold);
    HEIGHT
}
