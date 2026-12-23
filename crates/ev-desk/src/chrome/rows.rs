//! Long lists of rows with one fixed height: only the rows near the
//! viewport are declared, with ordinary widgets, and the others are
//! replaced by empty space as tall as they are.

use std::ops::Range;

use ev_ui::{Id, Sizing, Style, Ui};

/// Rows declared past each edge of the viewport.
const MARGIN: usize = 4;

/// The rows to declare of `len` in the scroll area `scroll`, where each
/// takes `pitch` of its height, the gap to the next one included.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(crate) fn near(ui: &mut Ui, scroll: Id, len: usize, pitch: f32) -> Range<usize> {
    let y = ui.scroll_offset_of(scroll);
    let viewport = ui.rect(scroll).map_or(ui.input().size.h, |rect| rect.h);
    let first = (y / pitch) as usize;
    let last = ((y + viewport) / pitch).ceil() as usize;
    first.saturating_sub(MARGIN).min(len)..last.saturating_add(MARGIN).min(len)
}

/// The space of `rows` that are not declared, in a column with `gap`
/// between its rows.
#[allow(clippy::cast_precision_loss)]
pub(crate) fn skipped(ui: &mut Ui, id: &str, rows: usize, pitch: f32, gap: f32) {
    if rows != 0 {
        let tall = Sizing::Fixed(rows as f32 * pitch - gap);
        ui.container(Id::new(id), &Style::row().size(Sizing::GROW, tall), |_| {});
    }
}
