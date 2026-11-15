//! How a row of the feed looks. This first version draws every row of
//! the current row model as one line of its kind and its first text; the
//! painters per row family replace it.

use std::sync::Arc;

use ev_draw::geom::{Point, Size};
use ev_draw::text::ShapeCache;
use ev_live::RowBody;
use ev_ui::surface::{Prepare, PrepareCx, Prepared};

use super::model::FeedRow;
use crate::text::{ellipsize, put, run};
use crate::theme::{Styles, size};

/// Whether the reader can fold the row (a click toggles it).
pub fn foldable(body: &RowBody) -> bool {
    matches!(
        body,
        RowBody::Tool(_) | RowBody::Group(_) | RowBody::Turn(_)
    )
}

/// Prepares the feed's rows.
pub struct FeedPrepare {
    /// The text styles.
    pub styles: Styles,
    /// Shaped text kept across rows.
    pub shapes: Arc<ShapeCache>,
}

fn line_of(body: &RowBody) -> &str {
    match body {
        RowBody::Text(t) => &t.text,
        RowBody::Tool(t) => &t.hint,
        RowBody::Turn(t) => &t.prompt,
        RowBody::TurnEnd(t) => &t.label,
        RowBody::Group(g) => &g.label,
        _ => "row",
    }
}

impl Prepare for FeedPrepare {
    type Row = FeedRow;

    fn estimate(&self, _row: &FeedRow, _width: f32) -> f32 {
        28.0
    }

    fn prepare(&self, row: &FeedRow, cx: &mut PrepareCx<'_>) -> Prepared {
        let w = (cx.width - 2.0 * size::INSET).max(40.0);
        let shown = ellipsize(
            &self.shapes,
            cx.shaper,
            line_of(row.body()),
            self.styles.body,
            w,
        );
        put(
            cx,
            &self.shapes,
            (&shown, &[run(&shown, self.styles.body)]),
            Point::new(size::INSET, 4.0),
            None,
        );
        let chunk = cx.builder.finish(Size::new(cx.width, 28.0), cx.arena);
        Prepared {
            height: 28.0,
            chunk,
        }
    }
}
