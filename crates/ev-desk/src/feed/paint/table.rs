//! A table row: the cells of one row of a table, in the columns the
//! whole table shares.
//!
//! Rows are prepared one at a time. For now every column gets an equal
//! share of the width, which aligns the rows of one table with each other
//! whatever they hold.

use std::ops::Range;

use ev_draw::geom::{Point, Rect};
use ev_draw::text::{Align as TextAlign, TextStyle};
use ev_live::row::model::{Align, TextBlock};
use ev_ui::slot;

use super::Canvas;
use super::text::inline;

/// The height a table row takes before it is painted.
pub fn estimate(cells: &[Range<u32>], w: f32, per: f32, line: f32) -> f32 {
    let cols = cells.len().max(1) as f32;
    let widest = cells
        .iter()
        .map(|r| (r.end - r.start) as f32)
        .fold(0.0, f32::max);
    10.0 + ((widest * per) / (w / cols - 16.0).max(20.0))
        .ceil()
        .max(1.0)
        * line
}

/// Paints one row of a table at `(x, w, y)`, the body's left edge, width
/// and top; returns its height.
pub fn row(
    c: &mut Canvas,
    b: &TextBlock,
    base: TextStyle,
    (header, cells, aligns): (bool, &[Range<u32>], &[Align]),
    (left, width, top_of_row): (f32, f32, f32),
) -> f32 {
    let st = c.st;
    let cols = cells.len().max(1);
    let share = width / cols as f32;
    let style = if header {
        TextStyle {
            font: st.fonts.bold,
            ..base
        }
    } else {
        base
    };
    let inner = (share - 16.0).max(20.0);
    let top = 5.0;
    let mut tallest = base.line_height;
    for (n, cell) in cells.iter().enumerate() {
        let range = (cell.start as usize).min(b.text.len())..(cell.end as usize).min(b.text.len());
        let align = match aligns.get(n).copied().unwrap_or(Align::None) {
            Align::Right => TextAlign::End,
            Align::Center => TextAlign::Center,
            Align::None | Align::Left => TextAlign::Start,
        };
        let at = Point::new(left + share * n as f32 + 8.0, top_of_row + top);
        let h = inline(c, b, style, range, at, inner, align);
        tallest = tallest.max(h);
    }
    let height = top + tallest + 5.0;
    let slot = if header { slot::TEXT_DIM } else { slot::BORDER };
    c.quad(
        Rect::new(left, top_of_row + height - 1.0, width, 1.0),
        slot,
        0.0,
    );
    height
}
