//! The rows a merged shell process adds to its call: the head of the
//! folded "Original observations".
//!
//! The call that started a process is one `Tool` row: its line shows the
//! structural preview and the status in the product's five wordings, and
//! the rows nested under it are the command, the terminal output, and the
//! originals. The head folds the calls that reported on the process; each
//! is a `Tool` row one level deeper, with its own output under it.

use std::fmt::Write as _;

use ev_draw::geom::Rect;
use ev_live::row::OriginalsHead;
use ev_ui::slot;

use super::{Canvas, chevron, tint};
use crate::feed::hit::Hit;
use crate::theme::slots;

/// The head's height.
pub const HEIGHT: f32 = 28.0;
const TOP: f32 = 5.0;

/// "Original observations", with how many calls it holds.
pub fn originals(c: &mut Canvas, head: &OriginalsHead) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    c.label(
        chevron(c.row.open()),
        tint(st.mono_dim, slots::FAINT),
        x,
        TOP,
    );
    let mut at = x + 16.0;
    at += c.label(
        "Original observations",
        tint(st.muted, slot::TEXT_DIM),
        at,
        TOP,
    ) + 10.0;
    let mut meta = super::fmt::count(u64::from(head.count), "observation", "observations");
    if head.hidden > 0 {
        let _ = write!(meta, " \u{b7} {} older not shown", head.hidden);
    }
    c.label(&meta, st.faint, at, TOP);
    c.hit(Rect::new(x - 4.0, 0.0, w + 8.0, HEIGHT), Hit::Fold);
    HEIGHT
}
