//! What a tab does for the pictures of its rows: paints again the rows
//! whose images the store reports, and switches a diagram between its
//! drawing and its source.

use ev_live::SessionKey;
use ev_ui::surface::Change;
use rustc_hash::FxHashSet;

use super::FeedTab;
use crate::feed::model::one;

impl FeedTab {
    /// The index of the row with `id`. Row ids are hashes, not ordered,
    /// so a bisection cannot find them: the surface's height index keeps
    /// a map from id to chunk and answers in a few steps whatever the
    /// length of the list.
    pub fn index_of(&self, id: u64) -> Option<usize> {
        self.view.surface().row_index(id)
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

    /// Moves the ready feed diagram's retained presentation, clamped to its body.
    pub(crate) fn pan(
        &mut self,
        index: usize,
        by: f32,
        retirement: crate::md_preview::TileRetirement<'_>,
    ) {
        let Some(row) = self.list.rows().get(index) else {
            return;
        };
        let id = row.id.0;
        if let Some(scene) = self.pan_scene(id) {
            self.pan_scene_by(scene, by, retirement);
        }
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

    pub(crate) fn ready_svg_hit(
        &self,
        hit: &ev_ui::surface::SurfaceHit,
        store: &ev_draw::image::ImageStore,
    ) -> Option<ev_draw::image::ImageKey> {
        use crate::feed::hit::Hit;
        let surface = self.view.surface();
        if self.list.sources().contains(&hit.id) || !surface.hit_is_current(hit) {
            return None;
        }
        let row = surface.shown_rows().find(|row| row.id == hit.id)?;
        let chunk = row.chunk?;
        if chunk.hit(hit.local) != Some(Hit::ExpandSvg.id()) {
            return None;
        }
        // a ready SVG fence contributes one picture to its row.
        let [draw] = chunk.images() else { return None };
        matches!(store.peek(draw.key), ev_draw::image::ImageState::Ready(_)).then_some(draw.key)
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
