//! Ready diagram presentation shared by the feed and the Markdown preview:
//! immutable retained tiles under a mutable, bounded viewport per row, and
//! the quiet header whose words show only while the reader is on it.

use super::{
    observe::Status,
    refine::{Demand, Refinement},
    viewport::Viewport,
};
use crate::md_preview::TileRetirement;
use crate::pictures::Pictures;
use ev_draw::{
    frame::{Frame, Slot, SlotId},
    geom::{Point, Rect, Size},
    image::{ImageDraw, ImageKey},
};
use ev_ui::surface::{Prepare, RowList, Surface, SurfaceHit};
use ev_ui::{Id, PaintCx, SurfaceView};
use rustc_hash::FxHashMap;

use crate::feed::hit::{EXPAND, EXPAND_CONTROL, Hit};

/// A row that can hold a ready Mermaid drawing.
pub(crate) trait PoseRow {
    /// The row's revision when it shows a Mermaid drawing, not its source.
    fn diagram_rev(&self) -> Option<u32>;
}

#[derive(Clone, Copy, PartialEq)]
struct Header {
    id: u64,
    index: usize,
    origin: Point,
    width: f32,
    scale: ev_draw::geom::Scale,
    buttons: [Option<Rect>; 3],
    /// The row shows a drawing's source, so its switch says "Diagram";
    /// a drawing, or an SVG picture, says "Source".
    source_shown: bool,
    /// A ready drawing's panel and label origin: its words show only
    /// while the reader is on it.
    quiet: Option<(Rect, Point)>,
}

const HEADER_LABELS: [&str; 3] = ["Fit", "Source", "Expand"];
/// Where Expand is in [`HEADER_LABELS`].
const EXPAND_ACTION: usize = 2;

/// What a header action asks of its row's owner.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Action {
    Fit,
    Source,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Scene {
    pub row: u64,
    revision: u32,
    layout: ImageKey,
    tiles: ImageKey,
    area: Rect,
    width: f32,
}

struct Pose {
    scene: Scene,
    viewport: Viewport,
    refinement: Refinement,
}

impl Pose {
    fn new(scene: Scene) -> Self {
        Self {
            scene,
            viewport: Self::fitted(scene),
            refinement: Refinement::default(),
        }
    }

    /// The view of `scene` before anyone moved it.
    fn fitted(scene: Scene) -> Viewport {
        Viewport::inline(
            Size::new(scene.area.w, scene.area.h),
            Size::new(scene.width, scene.area.h),
        )
    }

    fn fit(&mut self, retirement: TileRetirement<'_>) {
        self.viewport.fit();
        self.refinement.clear(retirement);
    }
}

/// The poses of one surface's diagrams and the headers it presented.
#[derive(Default)]
pub(crate) struct Poses {
    pans: FxHashMap<u64, Pose>,
    active: Vec<u64>,
    headers: Vec<Header>,
    presented_tiles: Vec<(ImageKey, Status)>,
    /// The header action that had keyboard focus when the headers were
    /// last declared, and its row: arrows pan that drawing.
    /// The header button with keyboard focus: its id, its row, and which
    /// of [`HEADER_LABELS`] it is.
    keyed: Option<(Id, u64, usize)>,
    /// Every Expand button the headers declared, with its row: the
    /// keyboard can move onto one between frames, before it is painted
    /// focused. Cleared and refilled each declaration, so it keeps its
    /// room.
    expands: Vec<(Id, u64)>,
}

/// The current scene of the presented ready drawing in `row`.
pub(crate) fn scene<L, P>(view: &SurfaceView<L, P>, row: u64) -> Option<Scene>
where
    L: RowList,
    P: Prepare<Row = L::Row>,
    L::Row: PoseRow,
{
    let surface = view.surface();
    let shown = surface.shown_rows().find(|shown| shown.id == row)?;
    let chunk = shown.chunk?;
    let area = chunk.hit_rect(EXPAND)?;
    let revision = surface.row_at(surface.row_index(row)?)?.diagram_rev()?;
    // validate against the presented revision, not just membership.
    if !surface.hit_is_current(&current(shown.index, row)) {
        return None;
    }
    // The presented chunk owns the fitted content geometry even before
    // the reader creates a pose.
    let content = chunk.image_content()?;
    let tiles = chunk.images().get(content.first)?.key;
    let width = content.size.w;
    if !width.is_finite() || width <= 0.0 {
        return None;
    }
    Some(Scene {
        row,
        revision,
        layout: content.key,
        tiles,
        area,
        width,
    })
}

fn current(index: usize, id: u64) -> SurfaceHit {
    SurfaceHit {
        index,
        id,
        present: true,
        hit: None,
        local: Point::default(),
    }
}

impl Poses {
    #[cfg(feature = "probe")]
    pub(crate) fn seed_offscreen(&mut self, count: usize) {
        let scene = self.pans.values().next().expect("a presented pose").scene;
        for row in (u64::MAX - count as u64)..u64::MAX {
            self.pans.insert(row, Pose::new(Scene { row, ..scene }));
        }
    }

    #[cfg(feature = "probe")]
    pub(crate) fn counts(&self) -> (usize, usize) {
        (self.pans.len(), self.active.len())
    }

    #[cfg(feature = "probe")]
    pub(crate) fn tile_storage(&self, active: bool) -> (usize, usize) {
        self.pans
            .iter()
            .filter(|(id, _)| self.active.contains(id) == active)
            .fold((0, 0), |(bytes, len), (_, pose)| {
                let (pose_bytes, pose_len) = pose.refinement.tile_storage();
                (bytes + pose_bytes, len + pose_len)
            })
    }

    /// The ready drawing whose body is under `point`.
    pub(crate) fn diagram_at<L, P>(view: &SurfaceView<L, P>, point: Point) -> Option<Scene>
    where
        L: RowList,
        P: Prepare<Row = L::Row>,
        L::Row: PoseRow,
    {
        if !view.presented_clip().contains(point) {
            return None;
        }
        let hit = view.surface().hit(point)?;
        if hit.hit != Some(EXPAND) {
            return None;
        }
        scene(view, hit.id)
    }

    /// The drawing under `point` when it is wider than its body now.
    pub(crate) fn pan_at<L, P>(&self, view: &SurfaceView<L, P>, point: Point) -> Option<Scene>
    where
        L: RowList,
        P: Prepare<Row = L::Row>,
        L::Row: PoseRow,
    {
        let scene = Self::diagram_at(view, point)?;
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

    /// Moves the view of `scene` by `by`: positive x shows more of its
    /// right, positive y more of its bottom. Returns whether it moved.
    pub(crate) fn pan_by<L, P>(
        &mut self,
        view: &SurfaceView<L, P>,
        scene: Scene,
        by: (f32, f32),
        retirement: TileRetirement<'_>,
    ) -> bool
    where
        L: RowList,
        P: Prepare<Row = L::Row>,
        L::Row: PoseRow,
    {
        if !by.0.is_finite() || !by.1.is_finite() || self::scene(view, scene.row) != Some(scene) {
            return false;
        }
        // moved on a copy first: a pan that changes nothing (an arrow at
        // an edge) makes no pose
        let before = self
            .pans
            .get(&scene.row)
            .filter(|pose| pose.scene == scene)
            .map_or_else(|| Pose::fitted(scene), |pose| pose.viewport);
        let mut after = before;
        after.scroll((-by.0, -by.1));
        if after == before {
            return false;
        }
        self.pose(scene, retirement).viewport = after;
        true
    }

    /// Pans the drawing whose header action `focused` has keyboard focus
    /// by `by`; returns whether it moved. A drawing that cannot move that
    /// way leaves the key to ordinary handling.
    pub(crate) fn key_pan<L, P>(
        &mut self,
        view: &SurfaceView<L, P>,
        focused: Id,
        by: (f32, f32),
        retirement: TileRetirement<'_>,
    ) -> bool
    where
        L: RowList,
        P: Prepare<Row = L::Row>,
        L::Row: PoseRow,
    {
        let Some((_, row, _)) = self.keyed.filter(|(id, ..)| *id == focused) else {
            return false;
        };
        let Some(scene) = scene(view, row) else {
            return false;
        };
        self.pan_by(view, scene, by, retirement)
    }

    /// Whether a header action of this surface has keyboard focus `focused`.
    pub(crate) fn keyed(&self, focused: Id) -> bool {
        self.keyed.is_some_and(|(id, ..)| id == focused)
    }

    /// The row whose Expand button is `focused`, if it is one of this
    /// surface's.
    pub(crate) fn keyed_expand(&self, focused: Id) -> Option<u64> {
        self.expands
            .iter()
            .find(|&&(id, _)| id == focused)
            .map(|&(_, row)| row)
    }

    /// Forgets the focused header action, as when the headers are not
    /// declared.
    pub(crate) fn unkey(&mut self) {
        self.keyed = None;
        self.expands.clear();
    }

    pub(crate) fn magnify<L, P>(
        &mut self,
        view: &SurfaceView<L, P>,
        scene: Scene,
        amount: f32,
        point: Point,
        retirement: TileRetirement<'_>,
    ) -> bool
    where
        L: RowList,
        P: Prepare<Row = L::Row>,
        L::Row: PoseRow,
    {
        if self::scene(view, scene.row) != Some(scene) {
            return false;
        }
        let Some(shown) = view.surface().shown_rows().find(|row| row.id == scene.row) else {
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

    /// Restores the overview of the drawing in `row`.
    pub(crate) fn fit<L, P>(
        &mut self,
        view: &SurfaceView<L, P>,
        row: u64,
        retirement: TileRetirement<'_>,
    ) where
        L: RowList,
        P: Prepare<Row = L::Row>,
        L::Row: PoseRow,
    {
        if let Some(scene) = scene(view, row) {
            self.pose(scene, retirement).fit(retirement);
        }
    }

    pub(crate) fn retire(&mut self, retirement: TileRetirement<'_>) {
        self.presented_tiles.clear();
        for id in self.active.drain(..) {
            if let Some(pose) = self.pans.get_mut(&id) {
                pose.refinement.deactivate(retirement);
            }
        }
    }

    pub(crate) fn changed(&mut self, pictures: &Pictures) -> bool {
        let mut changed = false;
        // only draws from the last presented frame can need an idle redraw.
        for (key, previous) in &mut self.presented_tiles {
            let status = crate::diagram::observe::status(pictures.store(), *key);
            changed |= status != *previous;
            *previous = status;
        }
        for id in &self.active {
            if let Some(pose) = self.pans.get_mut(id) {
                changed |= pose.refinement.changed(pictures);
            }
        }
        changed
    }

    fn update_active<L, P>(&mut self, view: &SurfaceView<L, P>, retirement: TileRetirement<'_>)
    where
        L: RowList,
        P: Prepare<Row = L::Row>,
        L::Row: PoseRow,
    {
        let surface = view.surface();
        // retire only previously active work; historical poses are not frame work.
        for id in self.active.drain(..) {
            if !surface.shown_rows().any(|shown| shown.id == id)
                && let Some(pose) = self.pans.get_mut(&id)
            {
                pose.refinement.deactivate(retirement);
            }
        }
        for shown in surface.shown_rows() {
            if self.pans.contains_key(&shown.id) {
                self.active.push(shown.id);
            }
        }
        for at in (0..self.active.len()).rev() {
            let id = self.active[at];
            if scene(view, id) != self.pans.get(&id).map(|pose| pose.scene) {
                if let Some(mut pose) = self.pans.remove(&id) {
                    pose.refinement.clear(retirement);
                }
                self.active.swap_remove(at);
            } else if let Some(pose) = self.pans.get_mut(&id)
                && let Some(rect) = surface.presented_rect(id)
                && pose
                    .scene
                    .area
                    .translate(rect.x, rect.y)
                    .intersect(view.presented_clip())
                    .is_empty()
            {
                pose.refinement.deactivate(retirement);
                self.active.swap_remove(at);
            }
        }
    }

    /// Paints `view`, presenting each ready drawing through its pose.
    // preserve layer order within one visible row traversal
    #[allow(clippy::too_many_arguments, clippy::too_many_lines)]
    pub(crate) fn paint<L, P>(
        &mut self,
        view: &mut SurfaceView<L, P>,
        cx: &mut PaintCx,
        (layout_width, prepared): (Option<f32>, bool),
        quiet_row: Option<u64>,
        pictures: &Pictures,
        waker: &ev_host::Waker,
        retirement: TileRetirement<'_>,
    ) where
        L: RowList,
        P: Prepare<Row = L::Row>,
        L::Row: PoseRow,
    {
        let start = cx.frame().image_draws().len();
        let factor = cx.scale().0;
        let pans = &mut self.pans;
        view.paint_with_layout_width(
            cx,
            layout_width,
            prepared,
            |surface: &Surface<L, P>, id, chunk, frame, row_slot| {
                // Keep the row's room, but hand its cue to the rail now,
                // even if the surface is drawing an older prepared chunk.
                if quiet_row == Some(id) {
                    return;
                }
                let Some(content) = chunk.image_content() else {
                    frame.draw(chunk, row_slot);
                    return;
                };
                let area = chunk.hit_rect(EXPAND).expect("tagged diagram body");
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
                    return;
                }
                let pose = pans.get_mut(&id).filter(|pose| {
                    let scene = pose.scene;
                    let Some(index) = surface.row_index(id) else {
                        return false;
                    };
                    surface.hit_is_current(&current(index, id))
                        && surface
                            .row_at(index)
                            .is_some_and(|r| r.diagram_rev() == Some(scene.revision))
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
            },
        );
        self.update_active(view, retirement);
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
                    crate::diagram::observe::status(pictures.store(), draw.key),
                ));
            }
        }
    }

    /// Notes the headers of the chunks `surface` presented; returns
    /// whether they changed.
    pub(crate) fn track_headers<L, P>(
        &mut self,
        surface: &Surface<L, P>,
        scale: ev_draw::geom::Scale,
    ) -> bool
    where
        L: RowList,
        P: Prepare<Row = L::Row>,
    {
        let mut headers = 0;
        let mut changed = false;
        for row in surface.shown_rows() {
            let Some(chunk) = row.chunk else {
                continue;
            };
            let Some(source) = chunk.hit_rect(Hit::Source.id()) else {
                continue;
            };
            let expand = chunk.hit_rect(EXPAND_CONTROL);
            let header = Header {
                id: row.id,
                index: row.index,
                origin: Point::new(row.rect.x, row.rect.y),
                width: chunk.size().w,
                scale,
                buttons: [chunk.hit_rect(Hit::Fit.id()), Some(source), expand],
                // only a source panel marks its header for copying
                source_shown: chunk.hit_rect(crate::feed::copy::CODE_HEADER).is_some(),
                quiet: expand
                    .and(chunk.hit_rect(EXPAND))
                    .map(crate::feed::paint::visual::header_of),
            };
            if let Some(previous) = self.headers.get_mut(headers) {
                changed |= *previous != header;
                *previous = header;
            } else {
                self.headers.push(header);
                changed = true;
            }
            headers += 1;
        }
        changed |= self.headers.len() != headers;
        self.headers.truncate(headers);
        changed
    }

    /// Declares the header actions over the places the chunks keep, as
    /// buttons the keyboard reaches, and their words while the pointer is
    /// on the drawing or an action has keyboard focus. Returns the row
    /// and action the reader pressed.
    pub(crate) fn declare_headers<L, P>(
        &mut self,
        ui: &mut ev_ui::Ui,
        styles: &crate::theme::Styles,
        (view, node): (&SurfaceView<L, P>, Id),
        layout_width: Option<f32>,
    ) -> Option<(u64, Action)>
    where
        L: RowList,
        P: Prepare<Row = L::Row>,
    {
        use ev_ui::{Align, Anchor, Sizing, Style};

        let mut activated = None;
        self.keyed = None;
        self.expands.clear();
        for n in 0..self.headers.len() {
            let header = self.headers[n];
            if ui.input().scale != header.scale
                || layout_width.is_some_and(|width| (header.width - width).abs() >= 0.01)
            {
                continue;
            }
            let Some(row) = view.surface().row_rect(header.id) else {
                continue;
            };
            let Some(area) = ui.rect(node) else {
                continue;
            };
            let at = |rect: Rect| Point::new(rect.x + row.x - area.x, row.y - area.y + rect.y);
            let mut focused = false;
            for (action, local) in header.buttons.into_iter().enumerate() {
                let Some(rect) = local else { continue };
                let id = Id::new("diagram-header")
                    .with(header.id)
                    .with(action as u64);
                let label = if action == 1 && header.source_shown {
                    "Diagram"
                } else {
                    HEADER_LABELS[action]
                };
                let anchor = Anchor::Inside {
                    id: node,
                    x: Align::Start,
                    y: Align::Start,
                    offset: at(rect),
                };
                let style = Style::row().size(Sizing::Fixed(rect.w), Sizing::Fixed(rect.h));
                let width_guard = layout_width.is_none().then_some(header.width);
                let response = ui.painted_button(id, label, anchor, (node, width_guard), &style);
                if ui.focused() == Some(response.id()) {
                    focused = true;
                    self.keyed = Some((response.id(), header.id, action));
                }
                if action == EXPAND_ACTION {
                    self.expands.push((response.id(), header.id));
                }
                // Expand establishes the modal barrier in pre-input, like the canvas press.
                if action < 2
                    && response.clicked()
                    && header_is_current(ui, view.surface(), header, rect, response.id())
                {
                    let action = if action == 0 {
                        Action::Fit
                    } else {
                        Action::Source
                    };
                    activated = Some((header.id, action));
                }
            }
            if let Some((panel, label)) = header.quiet {
                let panel = panel.translate(row.x, row.y).intersect(area);
                // keyboard users reach the actions without hovering
                if ui
                    .input()
                    .pointer
                    .is_some_and(|point| panel.contains(point))
                    || (focused && ui.focus_visible())
                {
                    quiet_words(ui, styles, header, (node, area), (&at, label));
                }
            }
        }
        activated
    }
}

fn header_is_current<L, P>(
    ui: &ev_ui::Ui,
    surface: &Surface<L, P>,
    header: Header,
    rect: Rect,
    id: Id,
) -> bool
where
    L: RowList,
    P: Prepare<Row = L::Row>,
{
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
        && surface.hit_is_current(&current(header.index, header.id))
}

/// The words of a ready drawing's header, over the places its chunk
/// keeps. Decorations let the pointer reach the chunk's own hits; they
/// show only while their whole place is in the surface, because they are
/// not clipped to it.
fn quiet_words(
    ui: &mut ev_ui::Ui,
    styles: &crate::theme::Styles,
    header: Header,
    (node, area): (Id, Rect),
    (at, label): (&dyn Fn(Rect) -> Point, Point),
) {
    use crate::theme::space;
    use ev_ui::{Align, Anchor, Edges, Sizing, Style};

    let text = crate::feed::paint::visual::header_style(styles);
    let name = Rect::new(label.x, label.y, 0.0, text.line_height);
    let words = header
        .buttons
        .into_iter()
        .zip(HEADER_LABELS)
        .filter_map(|(rect, words)| Some((rect?, words)))
        .chain(std::iter::once((name, "mermaid")));
    for (n, (rect, words)) in words.enumerate() {
        let offset = at(rect);
        let shown = Rect::new(area.x + offset.x, area.y + offset.y, rect.w, rect.h);
        let inside = shown.x >= area.x - 0.5
            && shown.y >= area.y - 0.5
            && shown.x + shown.w <= area.x + area.w + 0.5
            && shown.y + shown.h <= area.y + area.h + 0.5;
        if !inside {
            continue;
        }
        let anchor = Anchor::Inside {
            id: node,
            x: Align::Start,
            y: Align::Start,
            offset,
        };
        // an action's words end one inset before its place's edge, as the
        // retained geometry measured them
        let style = if rect.w > 0.0 {
            Style::row()
                .size(Sizing::Fixed(rect.w), Sizing::Fixed(rect.h))
                .padding(Edges {
                    left: 0.0,
                    right: space::S4,
                    top: space::S4,
                    bottom: 0.0,
                })
                .align(Align::End, Align::Start)
        } else {
            Style::row()
        };
        let id = Id::new("diagram-words").with(header.id).with(n as u64);
        ui.floating_decoration(id, anchor, &style, |ui| {
            ui.label(Id::new("l"), words, &text, false);
        });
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
