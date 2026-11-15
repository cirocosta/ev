//! A table row: the cells of one row of a table, in the columns the
//! whole table shares.
//!
//! The old viewer fits a table to its content, and so does this: a
//! column is as wide as its widest cell times 1.02 plus 2, plus the
//! half gap (8) it holds on each side that has a neighbor, and at most
//! 240. The widest cell comes from the table's shared shape
//! (`TableShape`, in display columns), which every row of the table
//! carries, so the rows agree on the edges. When the columns together
//! are wider than 860 points, or than the room the row has, the widest
//! shrink evenly down to 160. Header text is 12 points, medium and muted;
//! cells are 12.5; the header's rule is the full border and the rows'
//! are fainter.
//!
//! A cell's width in points is its width in display columns times the
//! advance of an average letter of the font, an estimate: the data plane
//! measures columns, not text. A table that still does not fit its room
//! shrinks past the floors to fit (the old one scrolls sideways).

use std::ops::Range;

use ev_draw::color::{Paint, PaletteIndex};
use ev_draw::geom::{Point, Rect};
use ev_draw::instance::Instance;
use ev_draw::text::{Align as TextAlign, TextStyle};
use ev_live::row::model::{Align, TableShape, TextBlock};
use ev_ui::slot;

use super::text::inline;
use super::{Canvas, tint};

/// The widest a column grows, about 32 characters.
const MAX_COLUMN: f32 = 240.0;
/// The narrowest a wide column shrinks to so that others fit.
const MIN_COLUMN: f32 = 160.0;
/// The widest a table is: the old `theme::MEASURE`.
pub const MEASURE: f32 = 860.0;
/// The space between two columns, half on each side.
const GAP: f32 = 16.0;
/// The padding above and below a cell's line.
const ROW_PAD: f32 = 5.0;
/// The size of a cell's text and of the header's.
const CELL_TEXT: f32 = 12.5;
const HEAD_TEXT: f32 = 12.0;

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

/// The columns' widths for `shape` where an average letter of the cell
/// font is `advance` wide, fitted to `room`.
pub fn columns(shape: &TableShape, advance: f32, room: f32) -> Vec<f32> {
    let count = shape.columns.len();
    let mut widths: Vec<f32> = shape
        .columns
        .iter()
        .enumerate()
        .map(|(n, column)| {
            let neighbors = f32::from(u8::from(n > 0)) + f32::from(u8::from(n + 1 < count));
            let text = column.width as f32 * advance;
            ((text * 1.02 + 2.0).ceil() + neighbors * GAP / 2.0).min(MAX_COLUMN)
        })
        .collect();
    if widths.iter().sum::<f32>() <= room {
        return widths;
    }
    // the narrow ones keep their width and the wide ones share the rest
    let mut order: Vec<usize> = (0..widths.len()).collect();
    order.sort_by(|&a, &b| widths[a].total_cmp(&widths[b]));
    let mut left = room;
    for (done, &n) in order.iter().enumerate() {
        let equal = left / (order.len() - done) as f32;
        let floor = MIN_COLUMN.min(widths[n]);
        widths[n] = widths[n].min(equal.max(floor).floor());
        left -= widths[n];
    }
    // the old table scrolls sideways past the floors; this one has no
    // scroller, so what is still too wide shares the room instead
    let total: f32 = widths.iter().sum();
    if total > room {
        for width in &mut widths {
            *width = (*width * room / total).floor();
        }
    }
    widths
}

/// Paints one row of a table at `(x, w, y)`, the body's left edge, width
/// and top; returns its height.
pub fn row(
    c: &mut Canvas,
    b: &TextBlock,
    base: TextStyle,
    (header, cells, aligns, shape): (bool, &[Range<u32>], &[Align], &TableShape),
    (left, _width, top_of_row): (f32, f32, f32),
) -> f32 {
    let st = c.st;
    let cell = TextStyle {
        size: CELL_TEXT,
        line_height: (CELL_TEXT * 1.5).round(),
        ..base
    };
    let style = if header {
        TextStyle {
            size: HEAD_TEXT,
            line_height: (HEAD_TEXT * 1.5).round(),
            ..tint(st.row_title_new, slot::TEXT_DIM)
        }
    } else {
        cell
    };
    // the table may run past the reading column, up to its own measure
    let room = MEASURE.min((c.cx.width - left - 12.0).max(80.0));
    let advance = c.width("etaoin shrdlu", cell) / 13.0;
    let widths = columns(shape, advance, room);
    let count = widths.len();
    let mut at = left;
    let mut tallest = style.line_height;
    for (n, text) in cells.iter().enumerate() {
        let width = widths.get(n).copied().unwrap_or(MIN_COLUMN);
        let before = if n > 0 { GAP / 2.0 } else { 0.0 };
        let after = if n + 1 < count { GAP / 2.0 } else { 0.0 };
        let inner = (width - before - after).max(20.0);
        let range = (text.start as usize).min(b.text.len())..(text.end as usize).min(b.text.len());
        let align = match aligns.get(n).copied().unwrap_or(Align::None) {
            Align::Right => TextAlign::End,
            Align::Center => TextAlign::Center,
            Align::None | Align::Left => TextAlign::Start,
        };
        let origin = Point::new(at + before, top_of_row + ROW_PAD);
        let h = inline(c, b, style, range, origin, inner, align);
        tallest = tallest.max(h);
        at += width;
    }
    let height = ROW_PAD + tallest + ROW_PAD;
    // the header's rule is the full border; the rows' are fainter
    let alpha = if header { 255 } else { 153 };
    let rule = Paint::Indexed {
        index: PaletteIndex(slot::BORDER),
        alpha,
    };
    c.cx.builder.back(Instance::quad(
        Rect::new(left, top_of_row + height - 1.0, (at - left).max(1.0), 1.0),
        rule,
    ));
    height
}
