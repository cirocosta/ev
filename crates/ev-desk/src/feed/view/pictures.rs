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
        !ids.is_empty() && self.bump_rows(&ids)
    }

    /// Prepares the shown rows among `ids` again, keeping each old chunk on
    /// screen until its new one is ready; returns whether any was shown.
    fn bump_rows(&mut self, ids: &[u64]) -> bool {
        let changes: Vec<Change> = ids
            .iter()
            .filter_map(|id| self.index_of(*id))
            .map(one)
            .collect();
        if changes.is_empty() {
            return false;
        }
        self.list = self.list.with_bumped(ids);
        self.view
            .surface_mut()
            .set_rows(self.list.clone(), &changes);
        true
    }

    pub(crate) fn rasters_need_frame(&self, changed: &[(SessionKey, u64)]) -> bool {
        self.prepare.rasters.as_ref().is_some_and(|rasters| {
            rasters.needs_frame(|key| {
                changed
                    .iter()
                    .any(|(session, id)| session == &self.key && *id == key)
            })
        })
    }

    pub(crate) fn retire_rasters(&mut self) -> bool {
        let Some(rasters) = &self.prepare.rasters else {
            return false;
        };
        let changed = rasters.clear();
        self.bump_rows(&changed)
    }

    pub(super) fn raster_scope_matches(&self, other: &ev_live::SessionSnap) -> bool {
        self.snap.same_source(other)
            && self.snap.reset_epoch == other.reset_epoch
            && self.snap.facts.cwd == other.facts.cwd
    }

    fn raster_scope_current(&self) -> bool {
        self.snap.status == ev_live::Status::Live
            && self
                .snap
                .image_origin()
                .is_none_or(ev_live::DirectoryRoute::is_current)
            && self.raster_scope_matches(&self.slot.load())
    }

    pub(crate) fn fence_rasters(&mut self) {
        if self.prepare.rasters.as_ref().is_some_and(|rasters| {
            !rasters.scope_matches(&self.snap.facts.cwd, self.snap.reset_epoch)
        }) || !self.raster_scope_current()
        {
            self.retire_rasters();
        }
    }

    /// Feed image path resolutions and reads queued on this thread.
    #[cfg(feature = "probe")]
    pub fn raster_work_here() -> (u64, u64) {
        super::super::rasters::WORK_HERE.with(std::cell::Cell::get)
    }

    pub(crate) fn sync_rasters(&mut self, hub: &ev_live::Hub) -> bool {
        use super::super::rasters::Target;
        use ev_live::{RowBody, row::model::BlockKind};
        use ev_ui::surface::SurfaceHit;
        if !self.raster_scope_current() {
            return false;
        }
        let Some(rasters) = &self.prepare.rasters else {
            return false;
        };
        let surface = self.view.surface();
        let clip = surface
            .shown_viewport()
            .intersect(self.view.presented_clip());
        let root = &self.snap.facts.cwd;
        let targets = surface.shown_rows().filter_map(|shown| {
            if shown.chunk.is_none() || shown.rect.intersect(clip).is_empty() {
                return None;
            }
            let row = self.list.rows().get(shown.index)?;
            if row.id.0 != shown.id {
                return None;
            }
            let RowBody::Text(block) = &*row.body else {
                return None;
            };
            let BlockKind::Image { url } = &block.kind else {
                return None;
            };
            // keep an admitted URL through picture-only repaint bumps, but
            // never admit a new URL using a retained chunk for an older body.
            if !rasters.contains(shown.id, url)
                && !surface.hit_is_current(&SurfaceHit {
                    index: shown.index,
                    id: shown.id,
                    present: true,
                    hit: None,
                    local: ev_draw::geom::Point::default(),
                })
            {
                return None;
            }
            Some(Target {
                row: shown.id,
                url: std::sync::Arc::clone(url),
                path: rasters.resolve(root, url)?,
            })
        });
        let changed = rasters.sync(
            targets,
            (&self.key, root, self.snap.reset_epoch),
            (&hub.document_images(), self.snap.image_origin()),
            &self.waker,
        );
        self.bump_rows(&changed)
    }

    pub(crate) fn ready_raster_hit(
        &self,
        hit: &ev_ui::surface::SurfaceHit,
        url: &str,
    ) -> Option<ev_draw::image::ImageKey> {
        let surface = self.view.surface();
        if !surface.hit_is_current(hit) || !self.raster_scope_current() {
            return None;
        }
        let key = self.prepare.rasters.as_ref()?.ready(hit.id, url)?;
        let row = surface.shown_rows().find(|row| row.id == hit.id)?;
        row.chunk?
            .images()
            .iter()
            .any(|image| image.key == key)
            .then_some(key)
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
        self.bump_rows(diagrams);
    }

    /// The ids of the rows of this feed that hold a diagram or an SVG
    /// picture: the rows a theme switch paints again.
    pub fn diagram_rows(&self) -> Vec<u64> {
        self.list
            .rows()
            .iter()
            .filter(|row| paints_theme(&row.body))
            .map(|row| row.id.0)
            .collect()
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

    /// Whether the row `id` shows its fence's text instead of its drawing.
    #[cfg(all(target_os = "macos", feature = "perf"))]
    pub(crate) fn source_shown(&self, id: u64) -> bool {
        self.list.sources().contains(&id)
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

/// Whether the row holds a diagram or an SVG picture, whose pixels follow
/// the theme.
pub(crate) fn paints_theme(body: &ev_live::RowBody) -> bool {
    use ev_live::row::model::BlockKind;
    let ev_live::RowBody::Text(text) = body else {
        return false;
    };
    match &text.kind {
        BlockKind::Diagram { .. } => true,
        BlockKind::Code { lang, .. } => &**lang == "svg",
        _ => false,
    }
}
