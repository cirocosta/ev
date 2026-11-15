//! What a tab does for the pictures of its rows: paints again the rows
//! whose images the store reports, and switches a diagram between its
//! drawing and its source.

use ev_live::SessionKey;
use ev_ui::surface::Change;
use rustc_hash::FxHashSet;

use super::FeedTab;
use crate::feed::model::one;

impl FeedTab {
    /// The index of the row with `id`. Row ids rise with the rows, so a
    /// bisection finds it; a list where they do not (an inserted row) is
    /// walked once.
    pub(crate) fn index_of(&self, id: u64) -> Option<usize> {
        let rows = self.list.rows();
        let (mut low, mut high) = (0, rows.len());
        while low < high {
            let mid = low + (high - low) / 2;
            match rows.get(mid)?.id.0.cmp(&id) {
                std::cmp::Ordering::Less => low = mid + 1,
                std::cmp::Ordering::Greater => high = mid,
                std::cmp::Ordering::Equal => return Some(mid),
            }
        }
        rows.iter().position(|r| r.id.0 == id)
    }

    /// The store reported pictures of rows: the rows of this session
    /// among `changed` prepare again, and the old chunk stays on screen
    /// until the new one is ready. Returns whether any row did.
    pub fn pictures_changed(&mut self, reported: &[(SessionKey, u64)]) -> bool {
        let ids: Vec<u64> = reported
            .iter()
            .filter(|(session, _)| *session == self.key)
            .map(|(_, id)| *id)
            .collect();
        if ids.is_empty() {
            return false;
        }
        let changes: Vec<Change> = ids
            .iter()
            .filter_map(|id| self.index_of(*id))
            .map(one)
            .collect();
        if changes.is_empty() {
            return false;
        }
        self.list = self.list.with_bumped(&ids);
        self.view
            .surface_mut()
            .set_rows(self.list.clone(), &changes);
        true
    }

    /// The revision of the row at `index` as the surface sees it: it
    /// changes when the row's pictures asked for it to paint again.
    pub fn row_rev(&self, index: usize) -> Option<u32> {
        use ev_ui::surface::{Row, RowList};
        self.list.get(index).map(|row| row.rev())
    }

    /// Prepares every row that holds a diagram again, in the theme now
    /// shown; the old tiles stay until the new ones are ready.
    pub fn theme_changed(&mut self, diagrams: &[u64]) {
        let ids: Vec<u64> = diagrams.to_vec();
        let changes: Vec<Change> = ids
            .iter()
            .filter_map(|id| self.index_of(*id))
            .map(one)
            .collect();
        if changes.is_empty() {
            return;
        }
        self.list = self.list.with_bumped(&ids);
        self.view
            .surface_mut()
            .set_rows(self.list.clone(), &changes);
    }

    /// The ids of the rows of this feed that hold a diagram or an SVG
    /// picture: the rows a theme switch paints again.
    pub fn diagram_rows(&self) -> Vec<u64> {
        use ev_live::RowBody;
        use ev_live::row::model::BlockKind;
        self.list
            .rows()
            .iter()
            .filter(|row| match &*row.body {
                RowBody::Text(t) => match &t.kind {
                    BlockKind::Diagram { .. } => true,
                    BlockKind::Code { lang, .. } => &**lang == "svg",
                    _ => false,
                },
                _ => false,
            })
            .map(|row| row.id.0)
            .collect()
    }

    /// Scrolls the wide diagram at `index` sideways by `by` points (the
    /// painter clamps the position to the diagram).
    pub fn pan(&mut self, index: usize, by: f32) {
        let Some(row) = self.list.rows().get(index) else {
            return;
        };
        let id = row.id.0;
        let mut pans = (**self.list.pans()).clone();
        let now = pans.get(&id).copied().unwrap_or(0.0);
        pans.insert(id, (now + by).max(0.0));
        self.list = self.list.with_pans(std::sync::Arc::new(pans));
        self.view
            .surface_mut()
            .set_rows(self.list.clone(), &[one(index)]);
    }

    /// Notes that the child session under the `Child` row `id` at `index`
    /// is open in place (or not), so the row draws its mark.
    pub fn set_inline(&mut self, index: usize, id: u64, open: bool) {
        let mut inline: FxHashSet<u64> = (**self.list.inline()).clone();
        if open {
            inline.insert(id);
        } else {
            inline.remove(&id);
        }
        self.list = self.list.with_inline(std::sync::Arc::new(inline));
        self.view
            .surface_mut()
            .set_rows(self.list.clone(), &[one(index)]);
    }

    /// Whether the child under the `Child` row `id` is open in place, as
    /// the rows know it.
    pub fn inline_shown(&self, id: u64) -> bool {
        self.list.inline().contains(&id)
    }

    /// Switches the diagram at `index` between its drawing and its source.
    pub fn toggle_source(&mut self, index: usize) {
        let Some(row) = self.list.rows().get(index) else {
            return;
        };
        let id = row.id.0;
        let mut sources: FxHashSet<u64> = (**self.list.sources()).clone();
        if !sources.remove(&id) {
            sources.insert(id);
        }
        self.list = self.list.with_sources(std::sync::Arc::new(sources));
        self.view
            .surface_mut()
            .set_rows(self.list.clone(), &[one(index)]);
    }
}
