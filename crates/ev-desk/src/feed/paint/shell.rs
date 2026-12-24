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

use super::{Canvas, LABEL, LEVEL, tint};
use crate::feed::hit::Hit;

/// The head's height: one line.
pub const HEIGHT: f32 = LABEL;
const TOP: f32 = 0.0;

/// "Original observations", with how many calls it holds.
pub fn originals(c: &mut Canvas, head: &OriginalsHead) -> f32 {
    let st = c.st;
    let (x, w) = (c.left, c.w);
    c.gutter_chevron(c.row.open(), x, (TOP, LABEL));
    let mut at = x + LEVEL;
    let title_style = tint(st.muted, slot::TEXT_DIM);
    let title = super::tool::bounded_fit(c, "Original observations", title_style, c.right() - at);
    at += c.label(&title, title_style, at, TOP) + 10.0;
    let mut meta = super::fmt::count(u64::from(head.count), "observation", "observations");
    if head.hidden > 0 {
        let _ = write!(meta, " \u{b7} {} older not shown", head.hidden);
    }
    let meta = super::tool::bounded_fit(c, &meta, st.small, c.right() - at);
    c.label(&meta, st.small, at, TOP);
    c.hit(Rect::new(x - 4.0, -2.0, w + 8.0, HEIGHT + 4.0), Hit::Fold);
    HEIGHT
}
