//! Feed-only image presentation: immutable tiles, mutable bounded viewport.

use super::FeedTab;
use crate::md_preview::TileRetirement;
use crate::md_preview::expanded::{
    refine::{Demand, Refinement},
    viewport::Viewport,
};
use ev_draw::{
    frame::{Frame, Slot, SlotId},
    geom::{Point, Rect, Size},
    image::{ImageDraw, ImageKey},
};
use ev_ui::{Id, PaintCx, surface::Row};

use crate::feed::hit::{EXPAND_CONTROL, Hit};

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Header {
    id: u64,
    index: usize,
    origin: Point,
    width: f32,
    scale: ev_draw::geom::Scale,
    buttons: [Option<Rect>; 3],
}

const HEADER_LABELS: [&str; 3] = ["Fit", "Source", "Expand"];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Scene {
    pub row: u64,
    revision: u32,
    layout: ImageKey,
    tiles: ImageKey,
    area: Rect,
    width: f32,
}

pub(super) struct Pose {
    scene: Scene,
    viewport: Viewport,
    refinement: Refinement,
}

impl Pose {
    fn new(scene: Scene) -> Self {
        Self {
            scene,
            viewport: Viewport::inline(
                Size::new(scene.area.w, scene.area.h),
                Size::new(scene.width, scene.area.h),
            ),
            refinement: Refinement::default(),
        }
    }

    fn fit(&mut self, retirement: TileRetirement<'_>) {
        self.viewport.fit();
        self.refinement.clear(retirement);
    }
}

impl FeedTab {
    #[cfg(feature = "probe")]
    pub fn seed_offscreen_diagram_poses(&mut self, count: usize) {
        let scene = self.pans.values().next().expect("a presented pose").scene;
        for row in (u64::MAX - count as u64)..u64::MAX {
            self.pans.insert(row, Pose::new(Scene { row, ..scene }));
        }
    }

    #[cfg(feature = "probe")]
    pub fn diagram_pose_counts(&self) -> (usize, usize) {
        (self.pans.len(), self.active_pans.len())
    }

    #[cfg(feature = "probe")]
    pub fn diagram_tile_storage(&self, active: bool) -> (usize, usize) {
        self.pans
            .iter()
            .filter(|(id, _)| self.active_pans.contains(id) == active)
            .fold((0, 0), |(bytes, len), (_, pose)| {
                let (pose_bytes, pose_len) = pose.refinement.tile_storage();
                (bytes + pose_bytes, len + pose_len)
            })
    }

    pub(crate) fn pan_scene(&self, row: u64) -> Option<Scene> {
        let surface = self.view.surface();
        let shown = surface.shown_rows().find(|shown| shown.id == row)?;
        let chunk = shown.chunk?;
        let area = chunk.hit_rect(crate::feed::hit::EXPAND)?;
        let current = surface.row_at(surface.row_index(row)?)?;
        if current.source() {
            return None;
        }
        let ev_live::RowBody::Text(block) = current.body() else {
            return None;
        };
        if !matches!(&block.kind, ev_live::row::model::BlockKind::Diagram { lang } if &**lang == "mermaid")
        {
            return None;
        }
        // validate against the presented revision, not just membership.
        let hit = ev_ui::surface::SurfaceHit {
            index: shown.index,
            id: row,
            present: true,
            hit: None,
            local: Point::default(),
        };
        if !surface.hit_is_current(&hit) {
            return None;
        }
        let revision = current.rev();
        // The presented chunk owns the fitted content geometry even before
        // the reader creates a pose.
        let content = chunk.image_content()?;
        let tiles = chunk.images().get(content.first)?.key;
        let layout = content.key;
        let width = content.size.w;
        if !width.is_finite() || width <= 0.0 {
            return None;
        }
        Some(Scene {
            row,
            revision,
            layout,
            tiles,
            area,
            width,
        })
    }

    pub(crate) fn contains_presented(&self, point: Point) -> bool {
        self.view.presented_clip().contains(point)
    }

    pub(crate) fn diagram_at(&self, point: Point) -> Option<Scene> {
        if !self.contains_presented(point) {
            return None;
        }
        let hit = self.view.surface().hit(point)?;
        if hit.hit != Some(crate::feed::hit::EXPAND) {
            return None;
        }
        self.pan_scene(hit.id)
    }

    pub(crate) fn pan_at(&self, point: Point) -> Option<Scene> {
        let scene = self.diagram_at(point)?;
        let zoom = self
            .pans
            .get(&scene.row)
            .filter(|pose| pose.scene == scene)
            .map_or(1.0, |pose| pose.viewport.zoom);
        (scene.width * zoom > scene.area.w + 0.5).then_some(scene)
    }

    fn pose(&mut self, scene: Scene, retirement: TileRetirement<'_>) -> &mut Pose {
        let pose = self
            .pans
            .entry(scene.row)
            .or_insert_with(|| Pose::new(scene));
        if pose.scene != scene {
            pose.refinement.clear(retirement);
            *pose = Pose::new(scene);
        }
        pose
    }

    fn pan_control_rect(&self, id: u64, chunk: &ev_draw::chunk::Chunk) -> Option<Rect> {
        if let Some(rect) = chunk.hit_rect(crate::feed::hit::Hit::Pan(false).id()) {
            return Some(rect);
        }
        let pose = self.pans.get(&id)?;
        let scene = self.pan_scene(id)?;
        let size = crate::theme::height::SMALL;
        let area = scene.area;
        if pose.scene != scene
            || scene.width * pose.viewport.zoom <= area.w + 0.5
            || area.w < 2.0 * size
            || area.h < size
        {
            return None;
        }
        // pinch-created overflow has no footer; overlay controls without relayout.
        Some(Rect::new(
            area.x + area.w - 2.0 * size,
            area.y + area.h - size,
            size,
            size,
        ))
    }

    pub(super) fn track_pan_controls(&mut self, scale: ev_draw::geom::Scale) -> bool {
        let (mut count, mut headers) = (0, 0);
        let mut changed = false;
        for row in self.view.surface().shown_rows() {
            let Some(chunk) = row.chunk else {
                continue;
            };
            if let Some(source) = chunk.hit_rect(Hit::Source.id()) {
                let header = Header {
                    id: row.id,
                    index: row.index,
                    origin: Point::new(row.rect.x, row.rect.y),
                    width: chunk.size().w,
                    scale,
                    buttons: [
                        chunk.hit_rect(Hit::Fit.id()),
                        Some(source),
                        chunk.hit_rect(EXPAND_CONTROL),
                    ],
                };
                if let Some(previous) = self.diagram_headers.get_mut(headers) {
                    changed |= *previous != header;
                    *previous = header;
                } else {
                    self.diagram_headers.push(header);
                    changed = true;
                }
                headers += 1;
            }
            let Some(local) = self.pan_control_rect(row.id, chunk) else {
                continue;
            };
            let shown = (row.id, local.translate(row.rect.x, row.rect.y));
            if let Some(previous) = self.pan_controls.get_mut(count) {
                changed |= *previous != shown;
                *previous = shown;
            } else {
                self.pan_controls.push(shown);
                changed = true;
            }
            count += 1;
        }
        changed |= self.diagram_headers.len() != headers || self.pan_controls.len() != count;
        self.diagram_headers.truncate(headers);
        self.pan_controls.truncate(count);
        changed
    }

    pub(crate) fn diagram_expand_id(serial: u64, row: u64) -> Id {
        let resource = crate::pane_ops::resource_node(crate::panes::Resource::Session(serial));
        let scope = Id::within(resource, Id::new("tab").with(serial));
        Id::within(scope, Id::new("diagram-header").with(row).with(2))
    }

    pub(crate) fn diagram_header_controls(
        &mut self,
        ui: &mut ev_ui::Ui,
        layout_width: Option<f32>,
        retirement: TileRetirement<'_>,
    ) {
        use ev_ui::{Align, Anchor, Sizing, Style};

        let feed = Id::new("feed");
        for n in 0..self.diagram_headers.len() {
            let header = self.diagram_headers[n];
            if ui.input().scale != header.scale
                || layout_width.is_some_and(|width| (header.width - width).abs() >= 0.01)
            {
                continue;
            }
            let surface = self.view.surface();
            let Some(row) = surface.row_rect(header.id) else {
                continue;
            };
            let Some(area) = ui.rect(feed) else {
                continue;
            };
            let mut activated = None;
            for (action, local) in header.buttons.into_iter().enumerate() {
                let Some(rect) = local else { continue };
                let id = Id::new("diagram-header")
                    .with(header.id)
                    .with(action as u64);
                let label = if action == 1 && header.buttons[2].is_none() {
                    "Diagram"
                } else {
                    HEADER_LABELS[action]
                };
                let anchor = Anchor::Inside {
                    id: feed,
                    x: Align::Start,
                    y: Align::Start,
                    offset: Point::new(rect.x, row.y - area.y + rect.y),
                };
                let style = Style::row().size(Sizing::Fixed(rect.w), Sizing::Fixed(rect.h));
                let width_guard = layout_width.is_none().then_some(header.width);
                let response = ui.painted_button(id, label, anchor, (feed, width_guard), &style);
                // Expand establishes the modal barrier in pre-input, like the canvas press.
                if action < 2
                    && response.clicked()
                    && self.header_is_current(ui, header, rect, response.id())
                {
                    activated = Some(action);
                }
            }
            if let Some(action) = activated
                && let Some(index) = self.view.surface().row_index(header.id)
            {
                if action == 0 {
                    self.fit_diagram(index, retirement);
                } else {
                    self.toggle_source(index);
                }
                ui.request_frame();
            }
        }
    }

    fn header_is_current(&self, ui: &ev_ui::Ui, header: Header, rect: Rect, id: Id) -> bool {
        let Some(node) = ui.geometry().get(id) else {
            return false;
        };
        let painted = rect.translate(header.origin.x, header.origin.y);
        let actual = node.rect();
        let epsilon = 0.51 / header.scale.0;
        node.focusable()
            && (actual.x - painted.x).abs() < epsilon
            && (actual.y - painted.y).abs() < epsilon
            && (actual.x + actual.w - painted.x - painted.w).abs() < epsilon
            && (actual.y + actual.h - painted.y - painted.h).abs() < epsilon
            && self
                .view
                .surface()
                .hit_is_current(&ev_ui::surface::SurfaceHit {
                    index: header.index,
                    id: header.id,
                    present: true,
                    hit: None,
                    local: Point::default(),
                })
    }

    pub(crate) fn pan_controls(
        &mut self,
        ui: &mut ev_ui::Ui,
        marks: &mut crate::icons::FloatMarks,
        retirement: TileRetirement<'_>,
    ) {
        use crate::chrome::controls::{IconButton, icon_button};
        use crate::icons::Icon;
        use ev_ui::{Align, Anchor, Id, Sizing, Style};

        let feed = Id::new("feed");
        let Some(area) = ui.rect(feed) else {
            return;
        };
        // declare only the controls of currently presented, ready rows.
        for n in 0..self.pan_controls.len() {
            let (id, _) = self.pan_controls[n];
            let Some(scene) = self.pan_scene(id) else {
                continue;
            };
            let surface = self.view.surface();
            let Some(row) = surface.row_rect(id) else {
                continue;
            };
            let Some(local) = surface
                .shown_rows()
                .find(|row| row.id == id)
                .and_then(|row| row.chunk)
                .and_then(|chunk| self.pan_control_rect(id, chunk))
            else {
                continue;
            };
            let rect = local.translate(row.x, row.y);
            if rect.x < area.x
                || rect.y < area.y
                || rect.x + 2.0 * rect.w > area.x + area.w
                || rect.y + rect.h > area.y + area.h
            {
                continue;
            }
            let float = Id::new("diagram-pan").with(id);
            let full = ui.scoped(float);
            let anchor = Anchor::Inside {
                id: feed,
                x: Align::Start,
                y: Align::Start,
                offset: Point::new(rect.x - area.x, rect.y - area.y),
            };
            let style = Style::row().size(Sizing::Fixed(2.0 * rect.w), Sizing::Fixed(rect.h));
            let mut by = None;
            ui.floating_control(float, anchor, feed, &style, |ui| {
                for (name, label, icon, step) in [
                    ("left", "Scroll diagram left", Icon::ArrowLeft, -240.0),
                    ("right", "Scroll diagram right", Icon::ArrowRight, 240.0),
                ] {
                    if icon_button(
                        ui,
                        marks.marks(),
                        Id::new(name),
                        label,
                        icon,
                        IconButton {
                            size: (rect.w, rect.h),
                            ..IconButton::INLINE
                        },
                    ) {
                        by = Some(step);
                    }
                }
            });
            marks.seal(full);
            if let Some(by) = by {
                self.pan_scene_by(scene, by, retirement);
            }
        }
    }

    pub(crate) fn pan_scene_by(
        &mut self,
        scene: Scene,
        by: f32,
        retirement: TileRetirement<'_>,
    ) -> bool {
        if !by.is_finite() || self.pan_scene(scene.row) != Some(scene) {
            return false;
        }
        let pose = self.pose(scene, retirement);
        let before = pose.viewport;
        pose.viewport.scroll((-by, 0.0));
        before != pose.viewport
    }

    pub(crate) fn magnify_scene(
        &mut self,
        scene: Scene,
        amount: f32,
        point: Point,
        retirement: TileRetirement<'_>,
    ) -> bool {
        if self.pan_scene(scene.row) != Some(scene) {
            return false;
        }
        let Some(shown) = self
            .view
            .surface()
            .shown_rows()
            .find(|row| row.id == scene.row)
        else {
            return false;
        };
        let local = Point::new(
            point.x - shown.rect.x - scene.area.x,
            point.y - shown.rect.y - scene.area.y,
        );
        let pose = self.pose(scene, retirement);
        let before = pose.viewport;
        pose.viewport.magnify(amount, local);
        before != pose.viewport
    }

    pub(crate) fn fit_diagram(&mut self, index: usize, retirement: TileRetirement<'_>) {
        let Some(row) = self.list.rows().get(index) else {
            return;
        };
        if let Some(scene) = self.pan_scene(row.id.0) {
            self.pose(scene, retirement).fit(retirement);
        }
    }

    pub(crate) fn retire_refinement(&mut self, retirement: TileRetirement<'_>) {
        self.presented_tiles.clear();
        for id in self.active_pans.drain(..) {
            if let Some(pose) = self.pans.get_mut(&id) {
                pose.refinement.deactivate(retirement);
            }
        }
    }

    pub(crate) fn refinement_changed(&mut self) -> bool {
        let pictures = &self.prepare.pictures;
        let mut changed = false;
        // only draws from the last presented frame can need an idle redraw.
        for (key, previous) in &mut self.presented_tiles {
            let status = crate::md_preview::expanded::observe::status(pictures.store(), *key);
            changed |= status != *previous;
            *previous = status;
        }
        for id in &self.active_pans {
            if let Some(pose) = self.pans.get_mut(id) {
                changed |= pose.refinement.changed(pictures);
            }
        }
        changed
    }

    fn update_active_pans(&mut self, retirement: TileRetirement<'_>) {
        // retire only previously active work; historical poses are not frame work.
        for id in self.active_pans.drain(..) {
            if !self.view.surface().shown_rows().any(|shown| shown.id == id)
                && let Some(pose) = self.pans.get_mut(&id)
            {
                pose.refinement.deactivate(retirement);
            }
        }
        for shown in self.view.surface().shown_rows() {
            if self.pans.contains_key(&shown.id) {
                self.active_pans.push(shown.id);
            }
        }
        for at in (0..self.active_pans.len()).rev() {
            let id = self.active_pans[at];
            if self.pan_scene(id) != self.pans.get(&id).map(|pose| pose.scene) {
                if let Some(mut pose) = self.pans.remove(&id) {
                    pose.refinement.clear(retirement);
                }
                self.active_pans.swap_remove(at);
            } else if let Some(pose) = self.pans.get_mut(&id)
                && let Some(rect) = self.view.surface().presented_rect(id)
                && pose
                    .scene
                    .area
                    .translate(rect.x, rect.y)
                    .intersect(self.view.presented_clip())
                    .is_empty()
            {
                pose.refinement.deactivate(retirement);
                self.active_pans.swap_remove(at);
            }
        }
    }

    // preserve layer order within one visible row traversal
    #[allow(clippy::too_many_lines)]
    pub(crate) fn paint_panned(
        &mut self,
        cx: &mut PaintCx,
        layout_width: Option<f32>,
        prepared: bool,
        retirement: TileRetirement<'_>,
    ) {
        let start = cx.frame().image_draws().len();
        let factor = cx.scale().0;
        let pictures = &self.prepare.pictures;
        let pans = &mut self.pans;
        let waker = &self.waker;
        self.view.paint_with_layout_width(
            cx,
            layout_width,
            prepared,
            |surface, id, chunk, frame, row_slot| {
                let Some(content) = chunk.image_content() else {
                    frame.draw(chunk, row_slot);
                    return;
                };
                let area = chunk
                    .hit_rect(crate::feed::hit::EXPAND)
                    .expect("tagged diagram body");
                let [width, height, cols, rows] = content.raster;
                let grid = ev_raster::diagram::Grid {
                    width,
                    height,
                    cols,
                    rows,
                };
                let end = content.first + (cols as usize * rows as usize);
                let (before, rest) = chunk.images().split_at(content.first);
                let (tiles, after) = rest.split_at(end - content.first);
                let row = frame.slots()[row_slot.0 as usize];
                let origin = Point::new(row.offset[0] + area.x, row.offset[1] + area.y);
                let clip = Rect::new(row.clip[0], row.clip[1], row.clip[2], row.clip[3]);
                let window = clip.intersect(Rect::new(origin.x, origin.y, area.w, area.h));
                frame.draw_spans(chunk, row_slot);
                frame.images(before, row_slot);
                if window.is_empty() {
                    frame.images(after, row_slot);
                } else {
                    let pose = pans.get_mut(&id).filter(|pose| {
                        let scene = pose.scene;
                        let Some(index) = surface.row_index(id) else {
                            return false;
                        };
                        surface.hit_is_current(&ev_ui::surface::SurfaceHit {
                            index,
                            id,
                            present: true,
                            hit: None,
                            local: Point::default(),
                        }) && surface
                            .row_at(index)
                            .is_some_and(|r| r.rev() == scene.revision && !r.source())
                            && scene.layout == content.key
                            && scene.tiles == tiles[0].key
                            && scene.area == area
                    });
                    let local = window.translate(-origin.x, -origin.y);
                    let slot = frame.slot(Slot::new(origin, window, 1.0));
                    overview(
                        frame,
                        slot,
                        tiles,
                        grid,
                        content.factor,
                        area,
                        local,
                        pose.as_ref().map(|pose| &pose.viewport),
                    );
                    frame.images(after, row_slot);
                    if let Some(pose) = pose {
                        let scene = pose.scene;
                        let paint = |draw| frame.image(draw, slot);
                        if let Some(diagram) = content.layout::<ev_raster::diagram::Diagram>() {
                            pose.refinement.paint(
                                pictures,
                                &diagram,
                                Demand {
                                    layout: scene.layout,
                                    dark: pictures.dark(),
                                    fit: scene.area.h / diagram.size().1,
                                    factor,
                                    clip: local,
                                },
                                &pose.viewport,
                                waker,
                                retirement,
                                paint,
                            );
                        }
                    }
                }
            },
        );
        self.update_active_pans(retirement);
        let pictures = &self.prepare.pictures;
        // sample appended keys before the renderer can demand them.
        self.presented_tiles.clear();
        let frame = cx.frame();
        for (draw, slot) in &frame.image_draws()[start..] {
            let slot = frame.slots()[slot.0 as usize];
            let window = Rect::new(slot.clip[0], slot.clip[1], slot.clip[2], slot.clip[3]);
            if !draw
                .rect
                .translate(slot.offset[0], slot.offset[1])
                .intersect(window)
                .is_empty()
            {
                self.presented_tiles.push((
                    draw.key,
                    crate::md_preview::expanded::observe::status(pictures.store(), draw.key),
                ));
            }
        }
    }
}

// Expand the inverse range by one raster pixel for floating-point roundoff;
// the final intersection is authoritative at exact tile boundaries.
#[allow(clippy::too_many_arguments)]
fn overview(
    frame: &mut Frame,
    slot: SlotId,
    tiles: &[ImageDraw],
    grid: ev_raster::diagram::Grid,
    factor: f32,
    area: Rect,
    clip: Rect,
    pose: Option<&Viewport>,
) -> usize {
    let view = pose.map_or(clip, |pose| pose.visible_in(clip));
    let mut visits = 0;
    for (col, row) in grid.near(
        [
            view.x * factor,
            view.y * factor,
            (view.x + view.w) * factor,
            (view.y + view.h) * factor,
        ],
        1.0,
    ) {
        visits += 1;
        let mut draw = tiles[row as usize * grid.cols as usize + col as usize];
        draw.rect = draw.rect.translate(-area.x, -area.y);
        if let Some(pose) = pose {
            draw = pose.refinement(draw);
        }
        if !draw.rect.intersect(clip).is_empty() {
            frame.image(draw, slot);
        }
    }
    visits
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_raster::diagram::{Grid, TILE};

    #[test]
    // test grid coordinates and dimensions are small integers
    #[allow(clippy::cast_precision_loss)]
    fn overview_append_matches_full_run_and_visits_only_visible_range() {
        for factor in [1.0, 1.25, 1.5, 2.0] {
            for cols in [12, 120] {
                let grid = Grid {
                    width: cols * TILE - 13,
                    height: 2 * TILE - 21,
                    cols,
                    rows: 2,
                };
                let logical = Size::new(grid.width as f32 / factor, grid.height as f32 / factor);
                let side = TILE as f32 / factor;
                let area = Rect::new(12.25, 37.5, side * 1.5, logical.h);
                let mut tiles = Vec::new();
                for r in 0..grid.rows {
                    for c in 0..grid.cols {
                        let (x, y, w, h) = grid.tile(c, r).unwrap();
                        tiles.push(ImageDraw::new(
                            Rect::new(
                                area.x + x as f32 / factor,
                                area.y + y as f32 / factor,
                                w as f32 / factor,
                                h as f32 / factor,
                            ),
                            ImageKey(u64::from(r * cols + c)),
                        ));
                    }
                }
                let mut pose = Viewport::inline(Size::new(area.w, area.h), logical);
                pose.magnify(0.37, Point::new(side * 0.7, side * 0.8));
                pose.scroll((-1_000_000.0, -side * 0.13));
                for (pose, clip) in [
                    (None, Rect::new(0.0, 0.0, side, side)),
                    (
                        None,
                        Rect::new(side * 0.9, side * 0.9, side * 0.6, side * 0.3),
                    ),
                    (
                        Some(&pose),
                        Rect::new(side * 0.1, side * 0.45, side, side * 0.4),
                    ),
                ] {
                    let mut frame = Frame::new();
                    let slot = frame.slot(Slot::new(Point::default(), clip, 1.0));
                    let visits = overview(&mut frame, slot, &tiles, grid, factor, area, clip, pose);
                    let expected = tiles
                        .iter()
                        .filter_map(|&draw| {
                            let mut draw = draw;
                            draw.rect = draw.rect.translate(-area.x, -area.y);
                            if let Some(pose) = pose {
                                draw = pose.refinement(draw);
                            }
                            (!draw.rect.intersect(clip).is_empty()).then_some((draw, slot))
                        })
                        .collect::<Vec<_>>();
                    assert_ne!(
                        expected,
                        [] as [(ev_draw::image::ImageDraw, ev_draw::frame::SlotId); 0]
                    );
                    assert_eq!(frame.image_draws(), expected);
                    assert_eq!(frame.slots().len(), 1);
                    eprintln!(
                        "factor={factor} grid={cols}x2 visits={visits} appended={}",
                        expected.len()
                    );
                    assert!(
                        visits <= 4,
                        "viewport work grew with retained width: {visits}"
                    );
                }
            }
        }
    }
}
