//! A window of another size: the end of the feed stays in view if it was.

use super::FeedTab;
use ev_draw::geom::Rect;
use ev_ui::PaintCx;
use ev_ui::surface::Anchor;

impl FeedTab {
    /// Before a paint into a view of another width, or in a window of
    /// another height, than the last one: when the end of the feed is in
    /// view, the surface sticks to it until the rows there have their new
    /// heights. The row at the top would otherwise hold its place and push
    /// the end out of view. A composer that grows moves nothing.
    pub(super) fn hold_end(&mut self, cx: &PaintCx) {
        let Some(view) = self.view.rect(cx) else {
            return;
        };
        let shown = self.view.surface().shown_viewport();
        let window = cx.geometry().node(0).map_or(0.0, |root| root.rect().h);
        let before = std::mem::replace(&mut self.window_height, window);
        let same = |a: f32, b: f32| (a - b).abs() < 0.5;
        if shown.w <= 0.0
            || (same(shown.w, view.w) && same(before, window))
            || self.placing
            || self.restore.is_some()
            || !self.end_shows(shown)
        {
            return;
        }
        self.holds_end = Some(self.seen);
        self.view.surface_mut().scroll_to(Anchor::Tail);
    }

    /// Whether the rows, with any that came since, end inside `shown`, the
    /// view of the last paint.
    #[allow(clippy::cast_possible_truncation)] // relative to the view: small
    fn end_shows(&self, shown: Rect) -> bool {
        let surface = self.view.surface();
        let first = self.list.rows().get(0);
        first
            .and_then(|row| surface.row_top(row.id.0))
            .is_some_and(|top| {
                let end = f64::from(top) + surface.content_extent();
                end as f32 <= shown.y + shown.h + 1.0
            })
    }
}
