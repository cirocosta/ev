//! Long lists of rows with one fixed height: only the rows near the
//! viewport are declared, with ordinary widgets, and the others are
//! replaced by empty space as tall as they are.

use std::ops::Range;

use ev_ui::{Id, Sizing, Style, Ui};

/// Rows declared past each edge of the viewport.
const MARGIN: usize = 4;

/// The rows to declare of `len` in the scroll area `scroll`, where each
/// takes `pitch` of its height, the gap to the next one included. There
/// are enough for an area as high as the window, and they reach the last
/// row when the list got shorter than the offset: the area's own height
/// and its clamped offset are known only after this frame's layout.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn near(ui: &mut Ui, scroll: Id, len: usize, pitch: f32) -> Range<usize> {
    let many = (ui.input().size.h / pitch).ceil() as usize + 2 * MARGIN;
    let top = (ui.scroll_offset_of(scroll) / pitch) as usize;
    let first = top.saturating_sub(MARGIN).min(len.saturating_sub(many));
    first..(first + many).min(len)
}

/// How tall `rows` rows are, `pitch` apart.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn height(rows: usize, pitch: f32) -> f32 {
    rows as f32 * pitch
}

/// The space of `rows` that are not declared, in a column with `gap`
/// between its rows.
pub(crate) fn skipped(ui: &mut Ui, id: &str, rows: usize, pitch: f32, gap: f32) {
    if rows != 0 {
        let tall = Sizing::Fixed(height(rows, pitch) - gap);
        ui.container(Id::new(id), &Style::row().size(Sizing::GROW, tall), |_| {});
    }
}
