//! The feed's ready diagrams: poses and quiet headers over retained rows.

use super::FeedTab;
use crate::feed::model::FeedRow;
use crate::feed::pose::{Action, PoseRow, Poses, Scene};
use crate::md_preview::TileRetirement;
use ev_draw::geom::Point;
use ev_ui::{Id, PaintCx, surface::Row};

impl PoseRow for FeedRow {
    fn diagram_rev(&self) -> Option<u32> {
        let ev_live::RowBody::Text(block) = self.body() else {
            return None;
        };
        (!self.source()
            && matches!(&block.kind, ev_live::row::model::BlockKind::Diagram { lang } if &**lang == "mermaid"))
        .then(|| self.rev())
    }
}

impl FeedTab {
    #[cfg(feature = "probe")]
    pub fn seed_offscreen_diagram_poses(&mut self, count: usize) {
        self.poses.seed_offscreen(count);
    }

    #[cfg(feature = "probe")]
    pub fn diagram_pose_counts(&self) -> (usize, usize) {
        self.poses.counts()
    }

    #[cfg(feature = "probe")]
    pub fn diagram_tile_storage(&self, active: bool) -> (usize, usize) {
        self.poses.tile_storage(active)
    }

    pub(crate) fn pan_scene(&self, row: u64) -> Option<Scene> {
        crate::feed::pose::scene(&self.view, row)
    }

    pub(crate) fn contains_presented(&self, point: Point) -> bool {
        self.view.presented_clip().contains(point)
    }

    pub(crate) fn diagram_at(&self, point: Point) -> Option<Scene> {
        Poses::diagram_at(&self.view, point)
    }

    pub(crate) fn pan_at(&self, point: Point) -> Option<Scene> {
        self.poses.pan_at(&self.view, point)
    }

    pub(super) fn track_diagram_headers(&mut self, scale: ev_draw::geom::Scale) -> bool {
        self.poses.track_headers(self.view.surface(), scale)
    }

    pub(crate) fn diagram_expand_id(serial: u64, row: u64) -> Id {
        let resource = crate::pane_ops::resource_node(crate::panes::Resource::Session(serial));
        let scope = Id::within(resource, Id::new("tab").with(serial));
        Id::within(scope, Id::new("diagram-header").with(row).with(2))
    }

    pub(crate) fn diagram_header_controls(
        &mut self,
        ui: &mut ev_ui::Ui,
        styles: &crate::theme::Styles,
        layout_width: Option<f32>,
        retirement: TileRetirement<'_>,
    ) {
        let declared =
            self.poses
                .declare_headers(ui, styles, (&self.view, Id::new("feed")), layout_width);
        if let Some((row, action)) = declared
            && let Some(index) = self.view.surface().row_index(row)
        {
            match action {
                Action::Fit => self.fit_diagram(index, retirement),
                Action::Source => self.toggle_source(index),
            }
            ui.request_frame();
        }
    }

    pub(crate) fn pan_scene_by(
        &mut self,
        scene: Scene,
        by: f32,
        retirement: TileRetirement<'_>,
    ) -> bool {
        self.poses.pan_by(&self.view, scene, (by, 0.0), retirement)
    }

    /// Whether the keyboard is on a header action of a drawing here.
    pub(crate) fn diagram_keyed(&self, focused: Id) -> bool {
        self.poses.keyed(focused)
    }

    /// Pans the drawing whose header action has keyboard focus; returns
    /// whether it moved.
    pub(crate) fn key_pan(
        &mut self,
        focused: Id,
        by: (f32, f32),
        retirement: TileRetirement<'_>,
    ) -> bool {
        self.poses.key_pan(&self.view, focused, by, retirement)
    }

    pub(crate) fn magnify_scene(
        &mut self,
        scene: Scene,
        amount: f32,
        point: Point,
        retirement: TileRetirement<'_>,
    ) -> bool {
        self.poses
            .magnify(&self.view, scene, amount, point, retirement)
    }

    pub(crate) fn fit_diagram(&mut self, index: usize, retirement: TileRetirement<'_>) {
        if let Some(row) = self.list.rows().get(index) {
            self.poses.fit(&self.view, row.id.0, retirement);
        }
    }

    pub(crate) fn retire_refinement(&mut self, retirement: TileRetirement<'_>) {
        self.poses.retire(retirement);
    }

    pub(crate) fn refinement_changed(&mut self) -> bool {
        self.poses.changed(&self.prepare.pictures)
    }

    pub(crate) fn paint_panned(
        &mut self,
        cx: &mut PaintCx,
        layout_width: Option<f32>,
        prepared: bool,
        retirement: TileRetirement<'_>,
    ) {
        self.poses.paint(
            &mut self.view,
            cx,
            (layout_width, prepared),
            &self.prepare.pictures,
            &self.waker,
            retirement,
        );
    }
}
