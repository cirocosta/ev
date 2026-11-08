//! A texture-borrowing, vector-only drawing surface: markup over an image,
//! or a blank canvas.
// screenshot coordinates are bounded well below f32's exact integer range.
#![allow(clippy::cast_precision_loss)]
pub mod geometry;
#[cfg(feature = "perf")]
pub mod perf;
#[cfg(test)]
mod tests;
pub mod text;

use crate::icons::{self, Icon};
use crate::theme;
use ev_gui::{
    Bounds, Context, Div, EventEmitter, FocusHandle, Focusable, KeyDownEvent, LineCap, LineJoin,
    MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, PathBuilder, PathStyle, Pixels,
    Point, RenderImage, StrokeOptions, Subscription, Window, canvas, div, point, prelude::*, px,
    rgb, size,
};
use ev_view_ui::editor::{Editor as LabelInput, EditorEvent as LabelEvent};
use geometry::{
    Color, MAX_POINTS, MAX_SEGMENTS, MAX_SHAPES, Mark, POINT_GAP, Position, Shape, Stroke, Text,
    Tool, Weight,
};
use std::sync::Arc;

pub enum EditorEvent {
    Cancel,
    Save(Vec<Shape>),
}
impl EventEmitter<EditorEvent> for Editor {}

pub struct Toolbar {
    editor: ev_gui::Entity<Editor>,
    actions: bool,
    _changes: Subscription,
}

impl Toolbar {
    pub fn new(editor: ev_gui::Entity<Editor>, cx: &mut Context<Self>) -> Self {
        // the editor notifies on every pointer move of a stroke; the
        // toolbar draws again only when what it shows changes.
        let mut shown = editor.read(cx).shown();
        let changes = cx.observe(&editor, move |_, editor, cx| {
            let now = editor.read(cx).shown();
            if now != shown {
                shown = now;
                cx.notify();
            }
        });
        Self {
            editor,
            actions: true,
            _changes: changes,
        }
    }

    /// A document surface owns Save and Close; keep image Apply/Cancel out of it.
    pub fn tools(editor: ev_gui::Entity<Editor>, cx: &mut Context<Self>) -> Self {
        let mut toolbar = Self::new(editor, cx);
        toolbar.actions = false;
        toolbar
    }
}

impl Render for Toolbar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.editor
            .update(cx, |editor, cx| editor.toolbar(self.actions, cx))
    }
}

// independent toolbar invalidation inputs, not mutually exclusive states.
#[allow(clippy::struct_excessive_bools)]
#[derive(PartialEq)]
struct Shown {
    tool: Tool,
    color: Color,
    weight: Weight,
    marks: bool,
    undo: bool,
    redo: bool,
    saving: bool,
}

/// One change, small enough to revert exactly.
#[derive(Clone)]
enum Step {
    Add {
        shape: Shape,
        id: String,
    },
    Remove {
        index: usize,
        shape: Shape,
        id: String,
    },
    Batch(Vec<Step>),
    Replace {
        index: usize,
        before: Shape,
        after: Shape,
    },
}

/// What a drag moves, by index, so a stack change cannot retarget it.
#[derive(Clone)]
enum Drag {
    Create,
    Move {
        index: usize,
        from: Position,
        origin: Shape,
    },
    GroupMove {
        from: Position,
        origins: Vec<(usize, Shape)>,
    },
    Marquee {
        from: Position,
        current: Position,
        base: Vec<usize>,
    },
    Resize {
        index: usize,
        corner: Corner,
        origin: Shape,
    },
    Pan {
        from: Point<Pixels>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

impl Corner {
    const ALL: [Corner; 4] = [
        Corner::TopLeft,
        Corner::TopRight,
        Corner::BottomLeft,
        Corner::BottomRight,
    ];

    fn opposite(self) -> Self {
        match self {
            Self::TopLeft => Self::BottomRight,
            Self::TopRight => Self::BottomLeft,
            Self::BottomLeft => Self::TopRight,
            Self::BottomRight => Self::TopLeft,
        }
    }

    fn at(self, (low, high): (Position, Position)) -> Position {
        Position {
            x: match self {
                Self::TopLeft | Self::BottomLeft => low.x,
                Self::TopRight | Self::BottomRight => high.x,
            },
            y: match self {
                Self::TopLeft | Self::TopRight => low.y,
                Self::BottomLeft | Self::BottomRight => high.y,
            },
        }
    }

    fn cursor(self) -> ev_gui::CursorStyle {
        match self {
            Self::TopLeft | Self::BottomRight => ev_gui::CursorStyle::ResizeUpLeftDownRight,
            Self::TopRight | Self::BottomLeft => ev_gui::CursorStyle::ResizeUpRightDownLeft,
        }
    }
}

/// The smallest box a resize leaves, in image pixels.
const MIN_MARK: f32 = 8.;
/// One line of wheel turns the sheet by this much.
const ZOOM_STEP: f32 = 0.1;
const MIN_ZOOM: f32 = 0.25;
const MAX_ZOOM: f32 = 8.;

/// The sheet's rect, zoomed and panned, clipped to the drawing element.
fn visible(area: Bounds<Pixels>, sheet: Bounds<Pixels>) -> Bounds<Pixels> {
    let low = point(
        sheet.origin.x.max(area.origin.x),
        sheet.origin.y.max(area.origin.y),
    );
    let high = point(
        sheet.right().min(area.right()),
        sheet.bottom().min(area.bottom()),
    );
    Bounds::new(
        low,
        size(
            px(f32::from(high.x - low.x).max(0.)),
            px(f32::from(high.y - low.y).max(0.)),
        ),
    )
}
/// The size a new label takes: the stroke weight decides it.
fn text_size(weight: Weight) -> f32 {
    weight.width() * 8.
}
/// How close a press must be to a mark or a handle, in screen points.
const REACH: f32 = 6.;
/// Steps kept for undo: enough for a sheet, bounded for memory.
const MAX_HISTORY: usize = 512;

pub struct Editor {
    image: Arc<RenderImage>,
    inline: bool,
    width: u32,
    height: u32,
    focus: FocusHandle,
    /// The drawing element's rect, which holds the zoomed sheet.
    area: Bounds<Pixels>,
    /// The sheet's rect at fit zoom, before `zoom` and `pan`.
    bounds: Bounds<Pixels>,
    /// 1.0 shows the whole sheet; the wheel moves it toward 8.
    zoom: f32,
    /// The image pixel at the sheet's top-left corner of `bounds`.
    pan: Position,
    tool: Tool,
    color: Color,
    weight: Weight,
    shapes: Vec<Shape>,
    preview: Vec<Shape>,
    ids: Vec<String>,
    /// What undo would revert and redo would replay, newest last.
    history: Vec<Step>,
    undone: Vec<Step>,
    live: Option<Shape>,
    /// The mark the Select tool holds, by index into `shapes`.
    selected: Option<usize>,
    additional: Vec<usize>,
    /// The label that keys are typing into, by index into `shapes`.
    editing: Option<usize>,
    label_input: ev_gui::Entity<LabelInput>,
    label_before: Option<Shape>,
    _label_changes: Subscription,
    label_events: Option<Subscription>,
    /// Whether the space bar is held, which makes a drag pan the sheet.
    pan_pending: bool,
    drag: Option<Drag>,
    saving: bool,
    error: Option<String>,
    activation: Option<Subscription>,
    focus_loss: Option<Subscription>,
}

impl Editor {
    pub fn new(image: Arc<RenderImage>, width: u32, height: u32, cx: &mut Context<Self>) -> Self {
        let label_input = cx.new(|cx| {
            LabelInput::new("", cx)
                .single_line()
                .max_bytes(geometry::MAX_TEXT)
        });
        let label_changes = cx.observe(&label_input, |this, _, cx| {
            this.sync_label(cx);
            cx.notify();
        });
        Self {
            image,
            inline: false,
            width: width.max(1),
            height: height.max(1),
            focus: cx.focus_handle(),
            area: Bounds::default(),
            bounds: Bounds::default(),
            zoom: 1.,
            pan: Position { x: 0., y: 0. },
            tool: Tool::Arrow,
            color: Color::Red,
            weight: Weight::Medium,
            shapes: Vec::new(),
            preview: Vec::new(),
            ids: Vec::new(),
            history: Vec::new(),
            undone: Vec::new(),
            live: None,
            selected: None,
            additional: Vec::new(),
            editing: None,
            label_input,
            label_before: None,
            _label_changes: label_changes,
            label_events: None,
            pan_pending: false,
            drag: None,
            saving: false,
            error: None,
            activation: None,
            focus_loss: None,
        }
    }

    /// The current shapes, in paint order.
    pub fn shapes(&self) -> &[Shape] {
        &self.shapes
    }

    /// The stable identity and shape of each mark, in paint order.
    pub fn scene(&self) -> impl Iterator<Item = (&str, &Shape)> {
        self.ids.iter().map(String::as_str).zip(&self.shapes)
    }

    /// The identities of the selected marks, in paint order.
    pub fn selected_ids(&self) -> Vec<&str> {
        self.selection()
            .into_iter()
            .filter_map(|index| self.ids.get(index).map(String::as_str))
            .collect()
    }

    fn selection(&self) -> Vec<usize> {
        let mut indices = self.additional.clone();
        indices.extend(self.selected);
        indices.sort_unstable();
        indices.dedup();
        indices.retain(|index| *index < self.shapes.len());
        indices
    }

    fn set_selection(&mut self, mut indices: Vec<usize>) {
        indices.sort_unstable();
        indices.dedup();
        self.selected = indices.first().copied();
        self.additional = indices.into_iter().skip(1).collect();
    }

    fn validate_scene(&self, marks: &[(String, Shape)]) -> Result<(), String> {
        let mut ids = std::collections::HashSet::new();
        if marks.len() > MAX_SHAPES
            || marks
                .iter()
                .map(|(_, shape)| shape.segment_count())
                .sum::<usize>()
                > MAX_SEGMENTS
        {
            return Err("The drawing exceeds its mark or segment limit".into());
        }
        for (id, shape) in marks {
            if id.is_empty()
                || !ids.insert(id)
                || !shape.valid()
                || matches!(&shape.mark, Mark::Freehand(_, points) if points.len() > MAX_POINTS)
                || shape
                    .stroke_width()
                    .is_some_and(|width| width > self.width.max(self.height) as f32 * 2.)
                || shape.points().iter().any(|p| {
                    p.x < 0. || p.y < 0. || p.x > self.width as f32 || p.y > self.height as f32
                })
            {
                return Err("Invalid or duplicate scene mark".into());
            }
        }
        Ok(())
    }

    /// Replaces the local scene and clears transient selection and undo history.
    pub fn load_scene(
        &mut self,
        marks: Vec<(String, Shape)>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if self.editing.is_some() {
            return Err("Finish the current label edit before loading a scene".into());
        }
        self.validate_scene(&marks)?;
        self.abandon_drag();
        (self.ids, self.shapes) = marks.into_iter().unzip();
        self.preview.clear();
        self.history.clear();
        self.undone.clear();
        self.selected = None;
        self.additional.clear();
        self.editing = None;
        cx.notify();
        Ok(())
    }

    /// Shows bounded, non-interactive additions without changing the scene.
    /// An empty vector clears the preview; invalid input leaves it unchanged.
    pub fn preview_additions(
        &mut self,
        additions: Vec<Shape>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if additions.len() > MAX_SHAPES {
            return Err("The drawing exceeds its mark or segment limit".into());
        }
        let marks: Vec<_> = additions
            .iter()
            .cloned()
            .enumerate()
            .map(|(index, shape)| (index.to_string(), shape))
            .collect();
        self.validate_scene(&marks)?;
        self.preview = additions;
        cx.notify();
        Ok(())
    }

    /// Appends validated additions as one undoable transaction.
    pub fn append_additions(
        &mut self,
        additions: Vec<(String, Shape)>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        self.seed_ids();
        if self.editing.is_some() || self.drag.is_some() {
            return Err("Finish the current edit before adding marks".into());
        }
        let mut all: Vec<_> = self
            .ids
            .iter()
            .cloned()
            .zip(self.shapes.iter().cloned())
            .collect();
        all.extend(additions.iter().cloned());
        self.validate_scene(&all)?;
        if additions.is_empty() {
            return Ok(());
        }
        self.abandon_drag();
        let mut steps = Vec::with_capacity(additions.len());
        for (id, shape) in additions {
            self.ids.push(id.clone());
            self.shapes.push(shape.clone());
            steps.push(Step::Add { shape, id });
        }
        self.record(Step::Batch(steps));
        cx.notify();
        Ok(())
    }

    fn seed_ids(&mut self) {
        self.ids.truncate(self.shapes.len());
        while self.ids.len() < self.shapes.len() {
            self.ids.push(ev_client::new_input_id());
        }
    }

    pub fn inline(&mut self, tool: Tool, color: Color) {
        self.inline = true;
        self.tool = tool;
        self.color = color;
    }

    /// ancestor key handlers must leave text keys to the native label input.
    pub fn is_editing_label(&self) -> bool {
        self.editing.is_some()
    }

    /// Whether a pointer gesture holds an uncommitted mark or transformation.
    pub fn has_active_mark(&self) -> bool {
        self.live.is_some()
            || matches!(
                self.drag,
                Some(Drag::Move { .. } | Drag::GroupMove { .. } | Drag::Resize { .. })
            )
    }

    /// Whether closing the editor would lose a mark, drawn or in progress.
    pub fn has_marks(&self) -> bool {
        !self.shapes.is_empty() || self.live.is_some()
    }

    pub fn focus(&self, window: &mut Window) {
        self.focus.focus(window);
    }

    pub fn set_saving(&mut self, cx: &mut Context<Self>) {
        self.saving = true;
        self.live = None;
        cx.notify();
    }

    pub fn finish_saving(&mut self, cx: &mut Context<Self>) {
        self.saving = false;
        self.error = None;
        cx.notify();
    }

    pub fn fail(&mut self, error: String, cx: &mut Context<Self>) {
        self.saving = false;
        self.error = Some(error);
        cx.notify();
    }

    /// Applies the marks, as the Apply button does. A label still being
    /// typed is part of them, and an empty one leaves nothing to apply.
    pub fn done(&mut self, cx: &mut Context<Self>) {
        if !self.finish_label_edit(cx) {
            return;
        }
        if !self.enabled(Control::Done) {
            return;
        }
        self.set_saving(cx);
        self.error = None;
        cx.emit(EditorEvent::Save(self.shapes.clone()));
    }

    fn cancel_stroke(&mut self, cx: &mut Context<Self>) {
        self.abandon_drag();
        cx.notify();
    }

    fn abandon_drag(&mut self) {
        self.live = None;
        match self.drag.take() {
            Some(Drag::Move { index, origin, .. } | Drag::Resize { index, origin, .. }) => {
                if let Some(shape) = self.shapes.get_mut(index) {
                    *shape = origin;
                }
            }
            Some(Drag::Marquee { base, .. }) => self.set_selection(base),
            Some(Drag::GroupMove { origins, .. }) => {
                for (index, origin) in origins {
                    if let Some(shape) = self.shapes.get_mut(index) {
                        *shape = origin;
                    }
                }
            }
            _ => {}
        }
    }

    fn position(&self, point: Point<Pixels>) -> Position {
        let at = self.untouched(point);
        Position {
            x: at.x.clamp(0., self.width as f32),
            y: at.y.clamp(0., self.height as f32),
        }
    }

    /// Screen points per image pixel: the fitted scale, zoomed.
    fn scale(&self) -> f32 {
        if self.width == 0 {
            return 0.;
        }
        f32::from(self.bounds.size.width) / self.width as f32 * self.zoom
    }

    /// Where image pixel (0, 0) sits on screen.
    fn origin(&self) -> Point<Pixels> {
        let scale = self.scale();
        self.bounds.origin - point(px(self.pan.x * scale), px(self.pan.y * scale))
    }

    /// The sheet's rect inside the drawing element. The paint pass takes
    /// window coordinates, where elements that sit inside `#annotation-image`
    /// take its own.
    fn local(&self) -> Bounds<Pixels> {
        let sheet = self.sheet();
        Bounds::new(sheet.origin - self.area.origin, sheet.size)
    }

    /// The sheet's rect on screen: the visible part of the zoomed drawing.
    fn sheet(&self) -> Bounds<Pixels> {
        let scale = self.scale();
        Bounds::new(
            self.origin(),
            size(
                px(self.width as f32 * scale),
                px(self.height as f32 * scale),
            ),
        )
    }

    /// Zooms about `focus`, the pointer or the middle of the sheet, keeping
    /// the image pixel under it still.
    fn zoom_to(&mut self, zoom: f32, focus: Point<Pixels>) {
        let held = self.untouched(focus);
        self.zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        let scale = self.scale();
        if scale <= 0. {
            return;
        }
        let base = self.bounds.origin;
        self.pan = Position {
            x: held.x - f32::from(focus.x - base.x) / scale,
            y: held.y - f32::from(focus.y - base.y) / scale,
        };
        self.clamp_pan();
    }

    /// The image pixel under `at`, before a change of zoom.
    fn untouched(&self, at: Point<Pixels>) -> Position {
        let scale = self.scale();
        if scale <= 0. {
            return Position { x: 0., y: 0. };
        }
        let base = self.bounds.origin;
        Position {
            x: self.pan.x + f32::from(at.x - base.x) / scale,
            y: self.pan.y + f32::from(at.y - base.y) / scale,
        }
    }

    /// Keeps the window inside the sheet, or the sheet centred in the
    /// element when the whole sheet fits.
    fn clamp_pan(&mut self) {
        let scale = self.scale();
        if scale <= 0. {
            return;
        }
        let visible_w = f32::from(self.bounds.size.width) / scale;
        let visible_h = f32::from(self.bounds.size.height) / scale;
        let (w, h) = (self.width as f32, self.height as f32);
        self.pan.x = if visible_w >= w {
            (w - visible_w) / 2.
        } else {
            self.pan.x.clamp(0., w - visible_w)
        };
        self.pan.y = if visible_h >= h {
            (h - visible_h) / 2.
        } else {
            self.pan.y.clamp(0., h - visible_h)
        };
    }

    /// How far a press can miss and still reach what it aims at.
    fn reach(&self) -> f32 {
        if self.scale() > 0. {
            REACH / self.scale()
        } else {
            REACH
        }
    }

    /// The handle under `at`, when the selection has one there.
    fn handle_at(&self, at: Position) -> Option<(usize, Corner)> {
        if !self.additional.is_empty() {
            return None;
        }
        let index = self.selected?;
        let box_of = self.shapes.get(index)?.bounds();
        Corner::ALL
            .into_iter()
            .find(|corner| corner.at(box_of).distance(at) <= self.reach())
            .map(|corner| (index, corner))
    }

    /// The mark under `at`, the newest first.
    fn mark_at(&self, at: Position) -> Option<usize> {
        let reach = self.reach();
        self.shapes.iter().rposition(|shape| shape.hit(at, reach))
    }

    /// `delta` moved no further than the sheet allows. A mark wider than
    /// the sheet has no room to move along that axis.
    fn inside(&self, shape: &Shape, delta: Position) -> Position {
        let (low, high) = shape.bounds();
        let (w, h) = (self.width as f32, self.height as f32);
        let room = |delta: f32, low: f32, high: f32| {
            let (a, b) = (-low, high);
            if a <= b { delta.clamp(a, b) } else { 0. }
        };
        Position {
            x: room(delta.x, low.x, w - high.x),
            y: room(delta.y, low.y, h - high.y),
        }
    }

    fn record(&mut self, step: Step) {
        self.undone.clear();
        self.history.push(step);
        if self.history.len() > MAX_HISTORY {
            self.history.remove(0);
        }
    }

    /// The segments drawn so far, which bounds every stroke a frame paints.
    fn segments(&self) -> usize {
        self.shapes
            .iter()
            .chain(self.live.iter())
            .map(Shape::segment_count)
            .sum()
    }

    fn begin(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.seed_ids();
        if self.saving || !self.sheet().contains(&event.position) {
            return;
        }
        if !self.finish_label_edit(cx) {
            cx.stop_propagation();
            return;
        }
        self.focus(window);
        let at = self.position(event.position);
        if self.pan_pending {
            self.drag = Some(Drag::Pan {
                from: event.position,
            });
            self.set_selection(Vec::new());
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.tool == Tool::Select {
            self.begin_selection(event, at, window, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.shapes.len() == MAX_SHAPES {
            return;
        }
        if self.tool == Tool::Text {
            let shape = Shape::text(self.color, at, text_size(self.weight), Arc::from(""), 0.);
            self.shapes.push(shape);
            self.ids.push(ev_client::new_input_id());
            self.additional.clear();
            self.selected = Some(self.shapes.len() - 1);
            self.start_label(self.shapes.len() - 1, false, window, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if self.segments() >= MAX_SEGMENTS {
            self.error = Some("This drawing is full. Remove a mark before adding another.".into());
            cx.notify();
            return;
        }
        let width = self.weight.width();
        self.live = match self.tool {
            Tool::Freehand => Some(Shape::freehand(self.color, at, width)),
            tool => Shape::stroke(
                tool,
                self.color,
                Stroke {
                    start: at,
                    end: at,
                    width,
                },
            ),
        };
        if self.live.is_some() {
            self.drag = Some(Drag::Create);
            self.set_selection(Vec::new());
            cx.stop_propagation();
        }
        cx.notify();
    }

    fn begin_selection(
        &mut self,
        event: &MouseDownEvent,
        at: Position,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let hit = self.mark_at(at);
        if event.click_count == 2
            && let Some(index) = hit
            && self.shapes[index].label().is_some()
        {
            self.start_label(index, true, window, cx);
            cx.stop_propagation();
            return;
        }
        if event.modifiers.shift {
            let mut selection = self.selection();
            if let Some(index) = hit {
                if selection.contains(&index) {
                    selection.retain(|item| *item != index);
                } else {
                    selection.push(index);
                }
                self.set_selection(selection);
                self.drag = None;
            } else {
                self.drag = Some(Drag::Marquee {
                    from: at,
                    current: at,
                    base: selection,
                });
            }
        } else if let Some((index, corner)) = self.handle_at(at) {
            self.drag = Some(Drag::Resize {
                index,
                corner,
                origin: self.shapes[index].clone(),
            });
        } else if let Some(index) = hit {
            let mut selection = self.selection();
            if !selection.contains(&index) {
                selection = vec![index];
                self.set_selection(selection.clone());
            }
            if selection.len() == 1 {
                self.drag = Some(Drag::Move {
                    index,
                    from: at,
                    origin: self.shapes[index].clone(),
                });
            } else {
                let origins = selection
                    .into_iter()
                    .map(|index| (index, self.shapes[index].clone()))
                    .collect();
                self.drag = Some(Drag::GroupMove { from: at, origins });
            }
        } else {
            self.set_selection(Vec::new());
            self.drag = Some(Drag::Marquee {
                from: at,
                current: at,
                base: Vec::new(),
            });
        }
    }

    fn drag(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let at = self.position(event.position);
        match self.drag.clone() {
            Some(Drag::Pan { from }) => {
                let scale = self.scale();
                if scale > 0. {
                    self.pan.x -= f32::from(event.position.x - from.x) / scale;
                    self.pan.y -= f32::from(event.position.y - from.y) / scale;
                    self.clamp_pan();
                }
                self.drag = Some(Drag::Pan {
                    from: event.position,
                });
                cx.notify();
            }
            Some(Drag::Move {
                index,
                from,
                origin,
            }) => {
                let moved = self.inside(
                    &origin,
                    Position {
                        x: at.x - from.x,
                        y: at.y - from.y,
                    },
                );
                if let Some(shape) = self.shapes.get_mut(index) {
                    *shape = origin.clone();
                    shape.translate(moved.x, moved.y);
                }
                self.drag = Some(Drag::Move {
                    index,
                    from,
                    origin,
                });
                cx.notify();
            }
            Some(Drag::GroupMove { from, origins }) => {
                self.move_group(at, from, &origins);
                cx.notify();
            }
            Some(Drag::Marquee { from, base, .. }) => {
                self.select_marquee(from, at, &base);
                self.drag = Some(Drag::Marquee {
                    from,
                    current: at,
                    base,
                });
                cx.notify();
            }
            Some(Drag::Resize {
                index,
                corner,
                origin,
            }) => {
                let anchor = corner.opposite().at(origin.bounds());
                let moved = Position {
                    x: keep_from(anchor.x, at.x, MIN_MARK).clamp(0., self.width as f32),
                    y: keep_from(anchor.y, at.y, MIN_MARK).clamp(0., self.height as f32),
                };
                let usable = (moved.x - anchor.x).abs() >= 1. && (moved.y - anchor.y).abs() >= 1.;
                if usable && let Some(current) = self.shapes.get(index) {
                    let remaining = self.segments().saturating_sub(current.segment_count());
                    let mut candidate = origin.clone();
                    candidate.set_bounds(anchor, moved);
                    // a resized label sets wider, so its box follows its size.
                    if let Mark::Text(text) = &mut candidate.mark {
                        text.width = text::width(&text.body, text.size);
                    }
                    if remaining.saturating_add(candidate.segment_count()) <= MAX_SEGMENTS {
                        self.shapes[index] = candidate;
                        self.error = None;
                    } else {
                        self.error = Some(
                            "This drawing is full. Remove a mark before adding another.".into(),
                        );
                    }
                }
                cx.notify();
            }
            _ => {
                if let Some(shape) = &mut self.live {
                    match &mut shape.mark {
                        Mark::Freehand(_, points) => {
                            let last = points.last().copied().unwrap_or(at);
                            if points.len() >= MAX_POINTS || last.distance(at) < POINT_GAP {
                                return;
                            }
                            Arc::make_mut(points).push(at);
                        }
                        Mark::Arrow(stroke)
                        | Mark::Line(stroke)
                        | Mark::Rectangle(stroke)
                        | Mark::Ellipse(stroke) => stroke.end = at,
                        Mark::Text(_) => {}
                    }
                    cx.notify();
                }
            }
        }
    }

    fn select_marquee(&mut self, from: Position, at: Position, base: &[usize]) {
        let low = Position {
            x: from.x.min(at.x),
            y: from.y.min(at.y),
        };
        let high = Position {
            x: from.x.max(at.x),
            y: from.y.max(at.y),
        };
        let mut selected = base.to_vec();
        for (index, shape) in self.shapes.iter().enumerate() {
            let (a, b) = shape.bounds();
            if a.x >= low.x && a.y >= low.y && b.x <= high.x && b.y <= high.y {
                selected.push(index);
            }
        }
        self.set_selection(selected);
    }

    fn move_group(&mut self, at: Position, from: Position, origins: &[(usize, Shape)]) {
        let mut low = Position {
            x: f32::INFINITY,
            y: f32::INFINITY,
        };
        let mut high = Position {
            x: f32::NEG_INFINITY,
            y: f32::NEG_INFINITY,
        };
        for (_, shape) in origins {
            let (a, b) = shape.bounds();
            low.x = low.x.min(a.x);
            low.y = low.y.min(a.y);
            high.x = high.x.max(b.x);
            high.y = high.y.max(b.y);
        }
        let room = |delta: f32, low: f32, high: f32, extent: f32| {
            if -low <= extent - high {
                delta.clamp(-low, extent - high)
            } else {
                0.
            }
        };
        let dx = room(at.x - from.x, low.x, high.x, self.width as f32);
        let dy = room(at.y - from.y, low.y, high.y, self.height as f32);
        for (index, origin) in origins {
            if let Some(shape) = self.shapes.get_mut(*index) {
                *shape = origin.clone();
                shape.translate(dx, dy);
            }
        }
    }

    fn finish(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        // focus notifications run after drawing; a release can arrive first.
        if !self.focus.is_focused(window) {
            self.cancel_stroke(cx);
            return;
        }
        let at = self.position(event.position);
        match self.drag.take() {
            Some(Drag::GroupMove { origins, .. }) => {
                let steps: Vec<_> = origins
                    .into_iter()
                    .filter_map(|(index, before)| {
                        let after = self.shapes.get(index)?.clone();
                        (after != before).then_some(Step::Replace {
                            index,
                            before,
                            after,
                        })
                    })
                    .collect();
                if !steps.is_empty() {
                    self.record(Step::Batch(steps));
                }
                cx.notify();
            }
            Some(Drag::Marquee { .. }) => {
                cx.notify();
            }
            Some(Drag::Move { index, origin, .. } | Drag::Resize { index, origin, .. }) => {
                // a click that moved nothing changes nothing.
                if self.shapes.get(index).is_some_and(|shape| *shape != origin) {
                    let after = self.shapes[index].clone();
                    self.record(Step::Replace {
                        index,
                        before: origin,
                        after,
                    });
                }
                cx.notify();
            }
            _ => {
                if let Some(mut shape) = self.live.take() {
                    match &mut shape.mark {
                        Mark::Freehand(_, points) => {
                            if points.len() < MAX_POINTS
                                && points
                                    .last()
                                    .is_none_or(|last| last.distance(at) >= POINT_GAP)
                            {
                                Arc::make_mut(points).push(at);
                            }
                        }
                        Mark::Arrow(stroke)
                        | Mark::Line(stroke)
                        | Mark::Rectangle(stroke)
                        | Mark::Ellipse(stroke) => stroke.end = at,
                        Mark::Text(_) => {}
                    }
                    let fits =
                        self.segments().saturating_add(shape.segment_count()) <= MAX_SEGMENTS;
                    if shape.valid() && fits {
                        let id = ev_client::new_input_id();
                        self.record(Step::Add {
                            shape: shape.clone(),
                            id: id.clone(),
                        });
                        self.shapes.push(shape);
                        self.ids.push(id);
                        self.error = None;
                    } else if shape.valid() {
                        self.error = Some(
                            "This drawing is full. Remove a mark before adding another.".into(),
                        );
                    }
                    cx.notify();
                }
            }
        }
    }

    /// Reverts the newest step. A drag in flight is abandoned: the indices
    /// it holds may no longer name the marks it started on.
    fn undo(&mut self) {
        self.abandon_drag();
        self.set_selection(Vec::new());
        let Some(step) = self.history.pop() else {
            return;
        };
        self.apply_step(&step, false);
        self.undone.push(step);
    }

    fn redo(&mut self) {
        self.abandon_drag();
        self.set_selection(Vec::new());
        let Some(step) = self.undone.pop() else {
            return;
        };
        self.apply_step(&step, true);
        self.history.push(step);
    }

    fn apply_step(&mut self, step: &Step, forward: bool) {
        match step {
            Step::Batch(steps) => {
                if forward {
                    for step in steps {
                        self.apply_step(step, true);
                    }
                } else {
                    for step in steps.iter().rev() {
                        self.apply_step(step, false);
                    }
                }
            }
            Step::Add { shape, id } => {
                if forward {
                    self.shapes.push(shape.clone());
                    self.ids.push(id.clone());
                } else {
                    self.shapes.pop();
                    self.ids.pop();
                }
            }
            Step::Remove { index, shape, id } => {
                if forward {
                    self.shapes.remove(*index);
                    self.ids.remove(*index);
                } else {
                    self.shapes.insert(*index, shape.clone());
                    self.ids.insert(*index, id.clone());
                }
            }
            Step::Replace {
                index,
                before,
                after,
            } => {
                if let Some(slot) = self.shapes.get_mut(*index) {
                    *slot = if forward {
                        after.clone()
                    } else {
                        before.clone()
                    };
                }
            }
        }
    }

    /// Removes the selected mark, keeping the place it can return to.
    fn delete(&mut self) {
        self.seed_ids();
        self.abandon_drag();
        let selection = self.selection();
        self.set_selection(Vec::new());
        let mut steps = Vec::new();
        for index in selection.into_iter().rev() {
            let shape = self.shapes.remove(index);
            let id = self.ids.remove(index);
            steps.push(Step::Remove { index, shape, id });
        }
        if !steps.is_empty() {
            self.record(Step::Batch(steps));
        }
        self.live = None;
    }

    fn duplicate(&mut self) {
        self.seed_ids();
        self.abandon_drag();
        let selection = self.selection();
        if selection.is_empty() {
            return;
        }
        let extra_segments: usize = selection
            .iter()
            .map(|index| self.shapes[*index].segment_count())
            .sum();
        if self.shapes.len() + selection.len() > MAX_SHAPES
            || self.segments().saturating_add(extra_segments) > MAX_SEGMENTS
        {
            self.error = Some("This drawing is full. Remove a mark before adding another.".into());
            return;
        }
        let mut dx: f32 = 10.;
        let mut dy: f32 = 10.;
        for index in &selection {
            let (_, high) = self.shapes[*index].bounds();
            dx = dx.min((self.width as f32 - high.x).max(0.));
            dy = dy.min((self.height as f32 - high.y).max(0.));
        }
        let mut steps = Vec::new();
        let mut selected = Vec::new();
        for index in selection {
            let mut shape = self.shapes[index].clone();
            shape.translate(dx, dy);
            let id = ev_client::new_input_id();
            selected.push(self.shapes.len());
            self.shapes.push(shape.clone());
            self.ids.push(id.clone());
            steps.push(Step::Add { shape, id });
        }
        self.set_selection(selected);
        self.record(Step::Batch(steps));
        self.error = None;
    }

    fn wheel(&mut self, event: &ev_gui::ScrollWheelEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        let delta = match event.delta {
            ev_gui::ScrollDelta::Pixels(delta) => f32::from(delta.y) / 50.,
            ev_gui::ScrollDelta::Lines(delta) => delta.y,
        };
        if delta == 0. {
            return;
        }
        let zoom = self.zoom * (1. + delta * ZOOM_STEP);
        self.zoom_to(zoom, event.position);
        cx.stop_propagation();
        cx.notify();
    }

    fn key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        // the child owns text input, navigation, clipboard and composition keys.
        if self.is_editing_label() {
            return;
        }
        if !self.saving
            && event.keystroke.key == "enter"
            && !event.keystroke.modifiers.modified()
            && self.selection().len() == 1
            && let Some(index) = self.selected
            && self.shapes[index].label().is_some()
        {
            self.start_label(index, true, window, cx);
            cx.stop_propagation();
            return;
        }
        if event.keystroke.key == "space" {
            self.pan_pending = true;
        }
        if event.keystroke.key == "escape" {
            if self.live.is_some() || self.drag.is_some() {
                self.cancel_stroke(cx);
            } else if self.selected.is_some() {
                self.set_selection(Vec::new());
                // the first escape drops the selection, the next the editor.
            } else {
                cx.emit(EditorEvent::Cancel);
            }
        } else if !self.saving {
            self.edit_key(&event.keystroke);
        }
        // this overlay owns all keys, including Space and the key-up which
        // ev-gui otherwise translates into a focused div's synthetic click.
        cx.stop_propagation();
        cx.notify();
    }

    fn key_up(&mut self, event: &ev_gui::KeyUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_editing_label() {
            return;
        }
        if event.keystroke.key == "space" {
            self.pan_pending = false;
            self.drag = None;
            cx.notify();
        }
        // the overlay owns the key-up ev-gui would turn into a click.
        cx.stop_propagation();
    }

    fn edit_key(&mut self, key: &ev_gui::Keystroke) {
        let plain = !key.modifiers.modified();
        if key.key == "d"
            && (key.modifiers.platform || key.modifiers.control)
            && !key.modifiers.shift
        {
            self.duplicate();
            return;
        }
        if key.key == "z" && (key.modifiers.platform || key.modifiers.control) {
            if key.modifiers.shift {
                self.redo();
            } else {
                self.undo();
            }
            return;
        }
        if !plain {
            return;
        }
        for tool in [Tool::Select, Tool::Text].into_iter().chain(Tool::DRAWING) {
            if key.key == tool.key().to_string() {
                self.tool = tool;
                return;
            }
        }
        match key.key.as_str() {
            "0" | "f" => {
                self.zoom = 1.;
                self.pan = Position { x: 0., y: 0. };
            }
            "delete" | "backspace" if self.selected.is_some() => self.delete(),
            "1" => self.choose_weight(Weight::Thin),
            "2" => self.choose_weight(Weight::Medium),
            "3" => self.choose_weight(Weight::Thick),
            _ => {}
        }
    }

    fn toolbar(&self, actions: bool, cx: &mut Context<Self>) -> Div {
        // two rows keep every control inside the preview's caption row.
        let mut tools = Vec::new();
        for tool in Tool::ALL {
            tools.push(self.button(Control::Tool(tool), cx));
        }
        tools.push(self.button(Control::Undo, cx));
        tools.push(self.button(Control::Redo, cx));
        let mut styles = Vec::new();
        for color in Color::ALL {
            styles.push(self.button(Control::Color(color), cx));
        }
        for weight in Weight::ALL {
            styles.push(self.button(Control::Weight(weight), cx));
        }
        if actions {
            styles.push(self.button(Control::Cancel, cx));
            styles.push(self.button(Control::Done, cx));
        }
        div()
            .flex()
            .flex_none()
            .flex_col()
            .gap_1()
            .child(div().flex().items_center().gap_0p5().children(tools))
            .child(div().flex().items_center().gap_0p5().children(styles))
    }

    /// What the toolbar shows of the editor.
    fn shown(&self) -> Shown {
        Shown {
            tool: self.tool,
            color: self.color,
            weight: self.weight,
            marks: !self.shapes.is_empty(),
            undo: self.enabled(Control::Undo),
            redo: !self.undone.is_empty(),
            saving: self.saving,
        }
    }

    fn enabled(&self, control: Control) -> bool {
        if matches!(control, Control::Cancel) {
            return true;
        }
        if self.saving {
            return false;
        }
        match control {
            Control::Undo => {
                !self.history.is_empty()
                    || self
                        .editing
                        .and_then(|index| self.shapes.get(index))
                        .and_then(Shape::label)
                        .is_some_and(|text| !text.body.is_empty())
            }
            Control::Done => !self.shapes.is_empty(),
            Control::Redo => !self.undone.is_empty(),
            _ => true,
        }
    }

    fn selected(&self, control: Control) -> bool {
        match control {
            Control::Tool(tool) => self.tool == tool,
            Control::Color(color) => self.shown_color() == color,
            Control::Weight(weight) => self.shown_weight() == weight,
            _ => false,
        }
    }

    fn button(&self, control: Control, cx: &mut Context<Self>) -> ev_gui::Stateful<Div> {
        let label = control.label();
        let enabled = self.enabled(control);
        let color = if !enabled {
            theme::faint()
        } else if matches!(control, Control::Done) {
            theme::ground()
        } else {
            theme::text()
        };
        let mut button = div()
            .id(label)
            .debug_selector(move || format!("annotation-{label}"))
            .when_some(control.tip(), |button, tip| {
                button.tooltip(move |_, cx| cx.new(|_| crate::cards::Tip(tip)).into())
            })
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .h(px(28.))
            .min_w(px(24.))
            .rounded_md()
            .text_size(px(12.))
            .text_color(color)
            .when(matches!(control, Control::Cancel | Control::Done), |b| {
                b.px_2()
            })
            .when(matches!(control, Control::Done), |b| {
                b.bg(if enabled {
                    theme::text()
                } else {
                    theme::hover()
                })
            })
            .when(self.selected(control), |b| b.bg(theme::selected()));
        button = match control {
            Control::Color(swatch) => button.child(
                div()
                    .size(px(12.))
                    .rounded_full()
                    .bg(rgb(swatch.rgb()))
                    .border_1()
                    .border_color(theme::border()),
            ),
            Control::Weight(weight) => button.child(
                div()
                    .w(px(12.))
                    .h(px(weight.width().max(2.)))
                    .rounded_full()
                    .bg(color),
            ),
            Control::Done if self.saving => button.child("Saving…"),
            _ => match control.icon() {
                Some(icon) => button.child(icons::icon(icon, 14., color)),
                None => button.child(label),
            },
        };
        if enabled {
            button = button
                .cursor_pointer()
                .hover(move |b| {
                    let (fill, foreground) = control.hover_colors();
                    b.bg(fill).text_color(foreground)
                })
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.control(control, cx);
                    if this.editing.is_some() {
                        window.focus(&this.label_input.focus_handle(cx));
                    } else {
                        this.focus(window);
                    }
                }));
        }
        button
    }

    fn control(&mut self, control: Control, cx: &mut Context<Self>) {
        if !self.enabled(control) {
            return;
        }
        if !self.finish_label_edit(cx) {
            return;
        }
        match control {
            Control::Tool(tool) => self.tool = tool,
            Control::Color(color) => {
                self.color = color;
                self.restyle(|shape| shape.color = color);
            }
            Control::Weight(weight) => self.choose_weight(weight),
            Control::Undo => self.undo(),
            Control::Redo => self.redo(),
            Control::Cancel => cx.emit(EditorEvent::Cancel),
            Control::Done => self.done(cx),
        }
        cx.notify();
    }

    fn start_label(
        &mut self,
        index: usize,
        existing: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.abandon_drag();
        self.set_selection(vec![index]);
        self.label_before = existing.then(|| self.shapes[index].clone());
        let body = self.shapes[index]
            .label()
            .expect("a text mark")
            .body
            .clone();
        self.label_input
            .update(cx, |input, cx| input.set_text(&body, cx));
        self.editing = Some(index);
        self.error = None;
        self.pan_pending = false;
        window.focus(&self.label_input.focus_handle(cx));
        cx.notify();
    }

    /// provisional input is drawn by the child, never copied into the scene.
    fn sync_label(&mut self, cx: &Context<Self>) {
        let input = self.label_input.read(cx);
        if input.is_composing() {
            return;
        }
        if let Some(index) = self.editing
            && let Some(shape) = self.shapes.get_mut(index)
            && let Mark::Text(text) = &mut shape.mark
        {
            text.body = Arc::from(input.text());
            text.width = text::width(input.text(), text.size);
        }
    }

    /// commits the current label as one history step before save or selection changes.
    /// returns false with visible feedback if composition or an empty existing label
    /// must be resolved first. callers must not save a scene when this returns false.
    pub fn finish_label_edit(&mut self, cx: &mut Context<Self>) -> bool {
        let Some(index) = self.editing else {
            return true;
        };
        if self.label_input.read(cx).is_composing() {
            self.error = Some("Finish text composition before leaving this label.".into());
            cx.notify();
            return false;
        }
        self.sync_label(cx);
        let after = self.shapes[index].clone();
        if after.label().is_some_and(|text| text.body.is_empty()) && self.label_before.is_some() {
            self.error =
                Some("A label cannot be empty. Enter text or press Escape to cancel.".into());
            cx.notify();
            return false;
        }
        self.editing = None;
        self.error = None;
        if let Some(before) = self.label_before.take() {
            if before != after {
                self.record(Step::Replace {
                    index,
                    before,
                    after,
                });
            }
        } else if after.label().is_some_and(|text| text.body.is_empty()) {
            self.shapes.remove(index);
            self.ids.remove(index);
            self.set_selection(Vec::new());
        } else {
            self.record(Step::Add {
                shape: after,
                id: self.ids[index].clone(),
            });
        }
        cx.notify();
        true
    }

    fn cancel_label(&mut self, cx: &mut Context<Self>) {
        if let Some(index) = self.editing.take() {
            if let Some(before) = self.label_before.take() {
                self.shapes[index] = before;
            } else {
                self.shapes.remove(index);
                self.ids.remove(index);
                self.set_selection(Vec::new());
            }
        }
        self.error = None;
        cx.notify();
    }

    fn choose_weight(&mut self, weight: Weight) {
        self.weight = weight;
        self.restyle(|shape| shape.set_width(weight.width()));
    }

    /// Applies `change` to the selected mark as one undoable step.
    fn restyle(&mut self, change: impl Fn(&mut Shape)) {
        self.abandon_drag();
        let mut steps = Vec::new();
        for index in self.selection() {
            let before = self.shapes[index].clone();
            let mut after = before.clone();
            change(&mut after);
            if after != before {
                self.shapes[index] = after.clone();
                steps.push(Step::Replace {
                    index,
                    before,
                    after,
                });
            }
        }
        if !steps.is_empty() {
            self.record(Step::Batch(steps));
        }
    }

    /// The color the toolbar shows: the selection's, or the tool's.
    fn shown_color(&self) -> Color {
        self.selected
            .and_then(|index| self.shapes.get(index))
            .map_or(self.color, |shape| shape.color)
    }

    fn shown_weight(&self) -> Weight {
        self.selected
            .and_then(|index| self.shapes.get(index))
            .and_then(Shape::weight)
            .unwrap_or(self.weight)
    }

    /// Hands, once space says the next drag pans.
    fn cursor(&self) -> ev_gui::CursorStyle {
        match (&self.drag, self.pan_pending) {
            (Some(Drag::Pan { .. }), _) => ev_gui::CursorStyle::ClosedHand,
            (_, true) => ev_gui::CursorStyle::OpenHand,
            _ => ev_gui::CursorStyle::Crosshair,
        }
    }

    fn observe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.activation.is_some() {
            return;
        }
        self.label_events = Some(cx.subscribe_in(
            &self.label_input,
            window,
            |this, _, event, window, cx| match event {
                LabelEvent::Send | LabelEvent::Queue => {
                    if this.finish_label_edit(cx) {
                        this.focus(window);
                    }
                }
                LabelEvent::Interrupt => {
                    this.cancel_label(cx);
                    this.focus(window);
                }
                _ => {}
            },
        ));
        self.activation = Some(cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                // a key-up that never arrives must not leave the sheet
                // waiting for a pan.
                this.pan_pending = false;
                this.cancel_stroke(cx);
            }
        }));
        let weak = cx.weak_entity();
        self.focus_loss = Some(window.on_focus_out(&self.focus, cx, move |_, cx| {
            let _ = weak.update(cx, |this, cx| {
                this.pan_pending = false;
                this.cancel_stroke(cx);
            });
        }));
    }
}

#[derive(Clone, Copy)]
enum Control {
    Tool(Tool),
    Color(Color),
    Weight(Weight),
    Undo,
    Redo,
    Cancel,
    Done,
}

impl Control {
    fn label(self) -> &'static str {
        match self {
            Self::Tool(Tool::Select) => "Select",
            Self::Tool(Tool::Arrow) => "Arrow",
            Self::Tool(Tool::Rectangle) => "Rectangle",
            Self::Tool(Tool::Ellipse) => "Ellipse",
            Self::Tool(Tool::Line) => "Line",
            Self::Tool(Tool::Freehand) => "Freehand",
            Self::Tool(Tool::Text) => "Text",
            Self::Color(color) => color.name(),
            Self::Weight(weight) => weight.name(),
            Self::Undo => "Undo",
            Self::Redo => "Redo",
            Self::Cancel => "Cancel",
            Self::Done => "Apply",
        }
    }

    fn tip(self) -> Option<&'static str> {
        Some(match self {
            Self::Done => return None,
            Self::Tool(Tool::Select) => "Select and move (V)",
            Self::Tool(Tool::Arrow) => "Arrow (A)",
            Self::Tool(Tool::Rectangle) => "Rectangle (R)",
            Self::Tool(Tool::Ellipse) => "Ellipse (E)",
            Self::Tool(Tool::Line) => "Line (L)",
            Self::Tool(Tool::Freehand) => "Draw freehand (P)",
            Self::Tool(Tool::Text) => "Text (T)",
            Self::Color(Color::Red) => "Red ink",
            Self::Color(Color::Blue) => "Blue ink",
            Self::Color(Color::Yellow) => "Yellow ink",
            Self::Color(Color::Green) => "Green ink",
            Self::Color(Color::Black) => "Black ink",
            Self::Weight(Weight::Thin) => "Thin stroke (1)",
            Self::Weight(Weight::Medium) => "Medium stroke (2)",
            Self::Weight(Weight::Thick) => "Thick stroke (3)",
            Self::Undo => "Undo (Cmd/Ctrl Z)",
            Self::Redo => "Redo (Cmd/Ctrl Shift Z)",
            Self::Cancel => "Cancel (Esc)",
        })
    }

    fn hover_colors(self) -> (ev_gui::Rgba, ev_gui::Rgba) {
        if matches!(self, Self::Done) {
            (theme::muted(), theme::ground())
        } else {
            (theme::hover(), theme::text())
        }
    }

    fn icon(self) -> Option<Icon> {
        match self {
            Self::Tool(Tool::Select) => Some(Icon::MousePointer2),
            Self::Tool(Tool::Arrow) => Some(Icon::ArrowUpRight),
            Self::Tool(Tool::Rectangle) => Some(Icon::Square),
            Self::Tool(Tool::Ellipse) => Some(Icon::Ellipse),
            Self::Tool(Tool::Line) => Some(Icon::Minus),
            Self::Tool(Tool::Freehand) => Some(Icon::Pencil),
            Self::Tool(Tool::Text) => Some(Icon::Type),
            Self::Undo => Some(Icon::Undo),
            Self::Redo => Some(Icon::Redo),
            _ => None,
        }
    }
}

/// `value` pushed away from `anchor` until the box is `min` wide on that
/// axis, so a resize cannot collapse a mark to nothing.
fn keep_from(anchor: f32, value: f32, min: f32) -> f32 {
    if value >= anchor {
        value.max(anchor + min)
    } else {
        value.min(anchor - min)
    }
}

fn fitted(bounds: Bounds<Pixels>, width: u32, height: u32) -> Bounds<Pixels> {
    let scale = (f32::from(bounds.size.width) / width as f32)
        .min(f32::from(bounds.size.height) / height as f32);
    let size = size(px(width as f32 * scale), px(height as f32 * scale));
    Bounds::new(
        bounds.origin
            + point(
                (bounds.size.width - size.width) / 2.,
                (bounds.size.height - size.height) / 2.,
            ),
        size,
    )
}

/// Paints `shape` as one path of round-capped segments. Round caps drawn
/// as quads between the segments' paths would interleave paths with quads,
/// and the GPU ends its main pass for each batch of paths.
fn paint(shape: &Shape, origin: Point<Pixels>, scale: f32, ghost: bool, window: &mut Window) {
    let color = ev_gui::Hsla::from(rgb(shape.color.rgb())).opacity(if ghost { 0.5 } else { 1. });
    let line = shape.stroke_width().unwrap_or(0.) * scale;
    let style = StrokeOptions::default()
        .with_line_width(line)
        .with_line_cap(LineCap::Round)
        .with_line_join(LineJoin::Round);
    let mut path = PathBuilder::stroke(px(line)).with_style(PathStyle::Stroke(style));
    let map = |p: Position| origin + point(px(p.x * scale), px(p.y * scale));
    for (start, end) in shape.segments() {
        path.move_to(map(start));
        path.line_to(map(end));
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, color);
    }
}

impl Render for Editor {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.observe(window, cx);
        let labels: Vec<_> = self
            .shapes
            .iter()
            .enumerate()
            .filter_map(|(index, shape)| {
                let text = shape.label()?;
                let editing = self.editing == Some(index);
                (!text.body.is_empty() && !editing)
                    .then(|| (index, text.clone(), editing, shape.color))
            })
            .collect();
        let selected = if self.editing.is_some() {
            Vec::new()
        } else {
            self.selection()
        };
        let selection = selected.first().and_then(|first| {
            let (mut low, mut high) = self.shapes.get(*first)?.bounds();
            for index in selected.iter().skip(1) {
                let (a, b) = self.shapes.get(*index)?.bounds();
                low.x = low.x.min(a.x);
                low.y = low.y.min(a.y);
                high.x = high.x.max(b.x);
                high.y = high.y.max(b.y);
            }
            let scale = self.scale();
            let origin = self.local().origin;
            let map = |p: Position| origin + point(px(p.x * scale), px(p.y * scale));
            Some((map(low), map(high), selected.len() == 1))
        });
        let selection = if let Some(Drag::Marquee { from, current, .. }) = &self.drag {
            let scale = self.scale();
            let origin = self.local().origin;
            let low = Position {
                x: from.x.min(current.x),
                y: from.y.min(current.y),
            };
            let high = Position {
                x: from.x.max(current.x),
                y: from.y.max(current.y),
            };
            let map = |p: Position| origin + point(px(p.x * scale), px(p.y * scale));
            Some((map(low), map(high), false))
        } else {
            selection
        };
        div()
            .id("annotation-editor")
            .debug_selector(|| "annotation-editor".into())
            .occlude()
            .on_mouse_move(|_, _, cx| cx.stop_propagation())
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .when(!self.inline, |this| this.bg(theme::ground()))
            .text_color(theme::text())
            .on_key_down(cx.listener(Self::key))
            .on_key_up(cx.listener(Self::key_up))
            .when(!self.inline, |this| this.child(self.toolbar(true, cx)))
            .child(self.drawing(cx, selection, &labels))
    }
}

impl Editor {
    /// The sheet, its strokes, its labels, and the selection over them.
    fn drawing(
        &self,
        cx: &mut Context<Self>,
        selection: Option<(Point<Pixels>, Point<Pixels>, bool)>,
        labels: &[(usize, Text, bool, Color)],
    ) -> impl IntoElement {
        let entity = cx.entity();
        let image = self.image.clone();
        let (width, height) = (self.width, self.height);
        let layers = self.mark_layers(labels, cx);
        div()
            .id("annotation-image")
            .cursor(self.cursor())
            .relative()
            .overflow_hidden()
            .flex_1()
            .min_h_0()
            .w_full()
            .on_mouse_down(MouseButton::Left, cx.listener(Self::begin))
            .on_mouse_move(cx.listener(Self::drag))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::finish))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::finish))
            .on_scroll_wheel(cx.listener(Self::wheel))
            .child(
                canvas(
                    {
                        let prepaint = entity.clone();
                        move |area, window, cx| {
                            let bounds = fitted(area, width, height);
                            let changed = prepaint.update(cx, |this, cx| {
                                let changed = this.area != area || this.bounds != bounds;
                                if this.bounds != bounds {
                                    this.cancel_stroke(cx);
                                }
                                this.area = area;
                                this.bounds = bounds;
                                changed
                            });
                            if changed {
                                // render-time labels and handles must use this layout's sheet.
                                let view = prepaint.entity_id();
                                window.on_next_frame(move |_, cx| cx.notify(view));
                            }
                            bounds
                        }
                    },
                    move |_, _, window, cx| {
                        // the sheet moves with the strokes, so zoom never
                        // leaves one behind the other.
                        let sheet = entity.read(cx).sheet();
                        let area = entity.read(cx).area;
                        let mask = visible(area, sheet);
                        if f32::from(mask.size.width) <= 0. || f32::from(mask.size.height) <= 0. {
                            return;
                        }
                        window.with_content_mask(Some(ev_gui::ContentMask { bounds: mask }), |w| {
                            let _ = w.paint_image(sheet, ev_gui::Corners::default(), image.clone());
                        });
                    },
                )
                .absolute()
                .top_0()
                .left_0()
                .size_full(),
            )
            .children(layers)
            .children(selection.map(|(low, high, handles)| selection_layer(low, high, handles)))
            // feedback must not resize the viewport and cancel an active drag.
            .children(self.error.clone().map(|error| {
                div()
                    .id("annotation-error")
                    .debug_selector(|| "annotation-error".into())
                    .absolute()
                    .left(px(8.))
                    .right(px(8.))
                    .bottom(px(8.))
                    .px_2()
                    .py_1()
                    .bg(theme::panel())
                    .rounded_md()
                    .text_xs()
                    .text_color(theme::danger())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(error)
            }))
            .children(self.label_overlay())
    }

    fn mark_layers(
        &self,
        labels: &[(usize, Text, bool, Color)],
        cx: &Context<Self>,
    ) -> Vec<ev_gui::AnyElement> {
        let entity = cx.entity();
        let mut layers = Vec::new();
        let mut paths = Vec::new();
        for (index, shape) in self.painted().into_iter().enumerate() {
            if shape.label().is_some() {
                if !paths.is_empty() {
                    layers.push(path_layer(
                        std::mem::take(&mut paths),
                        false,
                        entity.clone(),
                    ));
                }
                if let Some(label) = labels.iter().find(|label| label.0 == index)
                    && let Some(layer) =
                        text_layer(std::slice::from_ref(label), self.local(), self.width, false)
                {
                    layers.push(layer.into_any_element());
                }
            } else {
                paths.push(shape);
            }
        }
        if !paths.is_empty() {
            layers.push(path_layer(paths, false, entity.clone()));
        }
        let mut paths = Vec::new();
        for (index, shape) in self.preview.iter().enumerate() {
            if let Some(text) = shape.label() {
                if !paths.is_empty() {
                    layers.push(path_layer(std::mem::take(&mut paths), true, entity.clone()));
                }
                let label = (
                    index + self.shapes.len() + 1,
                    text.clone(),
                    false,
                    shape.color,
                );
                if let Some(layer) = text_layer(&[label], self.local(), self.width, true) {
                    layers.push(layer.into_any_element());
                }
            } else {
                paths.push(shape.clone());
            }
        }
        if !paths.is_empty() {
            layers.push(path_layer(paths, true, entity.clone()));
        }
        layers
    }

    /// the native editor lives in sheet coordinates and clips at the sheet edge.
    fn label_overlay(&self) -> Option<impl IntoElement> {
        let index = self.editing?;
        let shape = self.shapes.get(index)?;
        let text = shape.label()?;
        let sheet = self.local();
        let mask = visible(self.area, self.sheet());
        let mask_origin = mask.origin - self.area.origin;
        let offset = sheet.origin - mask_origin;
        let scale = self.scale();
        let font_size = (text.size * scale).max(1.);
        Some(
            div()
                .absolute()
                .left(mask_origin.x)
                .top(mask_origin.y)
                .w(mask.size.width)
                .h(mask.size.height)
                .overflow_hidden()
                .child(
                    div()
                        .id("annotation-label-input")
                        .debug_selector(move || format!("annotation-text-{index}"))
                        .absolute()
                        .left(offset.x + px(text.at.x * scale))
                        .top(offset.y + px(text.at.y * scale))
                        .w(px(((self.width as f32 - text.at.x) * scale).max(font_size)))
                        .text_size(px(font_size))
                        .line_height(px(font_size * geometry::LABEL_LINE))
                        .text_color(rgb(shape.color.rgb()))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(self.label_input.clone()),
                ),
        )
    }

    /// The marks a frame paints, the one being drawn last.
    fn painted(&self) -> Vec<Shape> {
        self.shapes
            .iter()
            .chain(self.live.iter())
            .cloned()
            .collect()
    }
}

/// A contiguous run of paths preserves batching without crossing a label.
fn path_layer(
    shapes: Vec<Shape>,
    ghost: bool,
    entity: ev_gui::Entity<Editor>,
) -> ev_gui::AnyElement {
    canvas(
        |_, _, _| (),
        move |_, (), window, cx| {
            let editor = entity.read(cx);
            let mask = visible(editor.area, editor.sheet());
            if f32::from(mask.size.width) <= 0. || f32::from(mask.size.height) <= 0. {
                return;
            }
            let origin = editor.origin();
            let scale = editor.scale();
            window.with_content_mask(Some(ev_gui::ContentMask { bounds: mask }), |window| {
                for shape in &shapes {
                    paint(shape, origin, scale, ghost, window);
                }
            });
        },
    )
    .absolute()
    .top_0()
    .left_0()
    .size_full()
    .into_any_element()
}

/// The labels of the sheet, clipped to it and sized with the fitted scale.
fn text_layer(
    labels: &[(usize, Text, bool, Color)],
    fitted: Bounds<Pixels>,
    width: u32,
    ghost: bool,
) -> Option<impl IntoElement> {
    if labels.is_empty() {
        return None;
    }
    let scale = if width == 0 {
        0.
    } else {
        f32::from(fitted.size.width) / width as f32
    };
    Some(
        div()
            .id(("annotation-labels", labels[0].0))
            .debug_selector(|| "annotation-labels".into())
            .absolute()
            .left(px(f32::from(fitted.origin.x)))
            .top(px(f32::from(fitted.origin.y)))
            .w(px(f32::from(fitted.size.width)))
            .h(px(f32::from(fitted.size.height)))
            .overflow_hidden()
            .children(labels.iter().map(|(index, text, editing, color)| {
                let size = (text.size * scale).max(1.);
                div()
                    .id(("annotation-text", *index))
                    .debug_selector(move || format!("annotation-text-{index}"))
                    .absolute()
                    .left(px(text.at.x * scale))
                    .top(px(text.at.y * scale))
                    .flex()
                    .items_start()
                    .text_size(px(size))
                    .line_height(px(size * geometry::LABEL_LINE))
                    .whitespace_nowrap()
                    .text_color(ev_gui::Hsla::from(rgb(color.rgb())).opacity(if ghost {
                        0.5
                    } else {
                        1.
                    }))
                    .child(text.body.to_string())
                    .children(
                        editing
                            .then(|| div().w(px(1.)).h(px(size)).bg(theme::accent()).flex_none()),
                    )
            })),
    )
}

/// The box and handles of the selected mark. They sit inside the drawing
/// element, so a press on one still reaches the editor to start a resize.
fn selection_layer(low: Point<Pixels>, high: Point<Pixels>, handles: bool) -> impl IntoElement {
    let size = point(
        px(f32::from(high.x - low.x).max(0.)),
        px(f32::from(high.y - low.y).max(0.)),
    );
    let handle = |corner: Corner, at: Point<Pixels>| {
        div()
            .id(("annotation-handle", corner as usize))
            .debug_selector(move || format!("annotation-handle-{}", corner as usize))
            .absolute()
            .left(px(f32::from(at.x - low.x) - 3.5))
            .top(px(f32::from(at.y - low.y) - 3.5))
            .size(px(7.))
            .rounded(px(2.))
            .bg(theme::accent())
            .border_1()
            .border_color(theme::ground())
            .cursor(corner.cursor())
    };
    let corners = [
        (Corner::TopLeft, low),
        (Corner::TopRight, point(high.x, low.y)),
        (Corner::BottomLeft, point(low.x, high.y)),
        (Corner::BottomRight, point(high.x, high.y)),
    ];
    div()
        .id("annotation-selection")
        .debug_selector(|| "annotation-selection".into())
        .absolute()
        .left(px(f32::from(low.x)))
        .top(px(f32::from(low.y)))
        .w(px(f32::from(size.x)))
        .h(px(f32::from(size.y)))
        .border_1()
        .border_color(theme::accent())
        .children(
            handles
                .then(|| corners.map(|(corner, at)| handle(corner, at)))
                .into_iter()
                .flatten(),
        )
}
