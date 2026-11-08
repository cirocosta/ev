//! A texture-borrowing, vector-only drawing surface: markup over an image,
//! or a blank canvas.
// screenshot coordinates are bounded well below f32's exact integer range.
#![allow(clippy::cast_precision_loss)]
pub mod geometry;
#[cfg(feature = "perf")]
pub mod perf;
#[cfg(test)]
mod tests;

use crate::icons::{self, Icon};
use crate::theme;
use ev_gui::{
    Bounds, Context, Div, EventEmitter, FocusHandle, KeyDownEvent, LineCap, LineJoin, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, PathBuilder, PathStyle, Pixels, Point,
    RenderImage, StrokeOptions, Subscription, Window, canvas, div, img, point, prelude::*, px, rgb,
    size,
};
use geometry::{
    Color, MAX_POINTS, MAX_SEGMENTS, MAX_SHAPES, Mark, POINT_GAP, Position, Shape, Stroke, Tool,
    Weight,
};
use std::sync::Arc;

pub enum EditorEvent {
    Cancel,
    Save(Vec<Shape>),
}
impl EventEmitter<EditorEvent> for Editor {}

pub struct Toolbar {
    editor: ev_gui::Entity<Editor>,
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
            _changes: changes,
        }
    }
}

impl Render for Toolbar {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.editor.update(cx, |editor, cx| editor.toolbar(cx))
    }
}

#[derive(PartialEq)]
struct Shown {
    tool: Tool,
    color: Color,
    weight: Weight,
    marks: bool,
    redo: bool,
    saving: bool,
    error: Option<String>,
}

pub struct Editor {
    image: Arc<RenderImage>,
    inline: bool,
    width: u32,
    height: u32,
    focus: FocusHandle,
    bounds: Bounds<Pixels>,
    tool: Tool,
    color: Color,
    weight: Weight,
    shapes: Vec<Shape>,
    redo: Vec<Shape>,
    live: Option<Shape>,
    saving: bool,
    error: Option<String>,
    activation: Option<Subscription>,
    focus_loss: Option<Subscription>,
}

impl Editor {
    pub fn new(image: Arc<RenderImage>, width: u32, height: u32, cx: &mut Context<Self>) -> Self {
        Self {
            image,
            inline: false,
            width: width.max(1),
            height: height.max(1),
            focus: cx.focus_handle(),
            bounds: Bounds::default(),
            tool: Tool::Arrow,
            color: Color::Red,
            weight: Weight::Medium,
            shapes: Vec::new(),
            redo: Vec::new(),
            live: None,
            saving: false,
            error: None,
            activation: None,
            focus_loss: None,
        }
    }

    pub fn inline(&mut self, tool: Tool, color: Color) {
        self.inline = true;
        self.tool = tool;
        self.color = color;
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

    pub fn fail(&mut self, error: String, cx: &mut Context<Self>) {
        self.saving = false;
        self.error = Some(error);
        cx.notify();
    }

    /// Applies the marks, as the Apply button does.
    pub fn done(&mut self, cx: &mut Context<Self>) {
        if !self.enabled(Control::Done) {
            return;
        }
        self.set_saving(cx);
        self.error = None;
        cx.emit(EditorEvent::Save(self.shapes.clone()));
    }

    fn cancel_stroke(&mut self, cx: &mut Context<Self>) {
        if self.live.take().is_some() {
            cx.notify();
        }
    }

    fn position(&self, point: Point<Pixels>) -> Position {
        Position {
            x: ((f32::from(point.x - self.bounds.origin.x) / f32::from(self.bounds.size.width))
                * self.width as f32)
                .clamp(0., self.width as f32),
            y: ((f32::from(point.y - self.bounds.origin.y) / f32::from(self.bounds.size.height))
                * self.height as f32)
                .clamp(0., self.height as f32),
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
        self.focus(window);
        if self.saving || self.shapes.len() == MAX_SHAPES || !self.bounds.contains(&event.position)
        {
            return;
        }
        if self.segments() >= MAX_SEGMENTS {
            self.error = Some("This drawing is full. Remove a mark before adding another.".into());
            cx.notify();
            return;
        }
        let start = self.position(event.position);
        let width = self.weight.width();
        self.live = match self.tool {
            Tool::Freehand => Some(Shape::freehand(self.color, start, width)),
            tool => Shape::stroke(
                tool,
                self.color,
                Stroke {
                    start,
                    end: start,
                    width,
                },
            ),
        };
        if self.live.is_some() {
            cx.stop_propagation();
        }
        cx.notify();
    }

    fn drag(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let at = self.position(event.position);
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
            }
            cx.notify();
        }
    }

    fn finish(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        // focus notifications run after drawing; a release can arrive first.
        if !self.focus.is_focused(window) {
            self.cancel_stroke(cx);
            return;
        }
        let at = self.position(event.position);
        if let Some(mut shape) = self.live.take() {
            match &mut shape.mark {
                Mark::Freehand(_, points) => {
                    if points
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
            }
            if shape.valid() {
                self.redo.clear();
                self.shapes.push(shape);
                self.error = None;
            }
            cx.notify();
        }
    }

    fn undo(&mut self) {
        self.live = None;
        if let Some(shape) = self.shapes.pop() {
            self.redo.push(shape);
        }
    }

    fn redo(&mut self) {
        self.live = None;
        if let Some(shape) = self.redo.pop() {
            self.shapes.push(shape);
        }
    }

    fn key(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        if event.keystroke.key == "escape" {
            if self.live.is_some() {
                self.cancel_stroke(cx);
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

    fn edit_key(&mut self, key: &ev_gui::Keystroke) {
        let plain = !key.modifiers.modified();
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
            "1" => self.weight = Weight::Thin,
            "2" => self.weight = Weight::Medium,
            "3" => self.weight = Weight::Thick,
            _ => {}
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        // two rows keep every control inside the preview's caption row.
        let mut tools = Vec::new();
        for tool in Tool::DRAWING {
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
        styles.push(self.button(Control::Cancel, cx));
        styles.push(self.button(Control::Done, cx));
        div()
            .flex()
            .flex_none()
            .flex_col()
            .gap_1()
            .child(div().flex().items_center().gap_0p5().children(tools))
            .child(div().flex().items_center().gap_0p5().children(styles))
            .children(self.error.clone().filter(|_| self.inline).map(|error| {
                div()
                    .id("annotation-error")
                    .debug_selector(|| "annotation-error".into())
                    .max_w(px(280.))
                    .text_xs()
                    .text_color(theme::danger())
                    .child(error)
            }))
    }

    /// What the toolbar shows of the editor.
    fn shown(&self) -> Shown {
        Shown {
            tool: self.tool,
            color: self.color,
            weight: self.weight,
            marks: !self.shapes.is_empty(),
            redo: !self.redo.is_empty(),
            saving: self.saving,
            error: self.error.clone(),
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
            Control::Undo | Control::Done => !self.shapes.is_empty(),
            Control::Redo => !self.redo.is_empty(),
            _ => true,
        }
    }

    fn selected(&self, control: Control) -> bool {
        match control {
            Control::Tool(tool) => self.tool == tool,
            Control::Color(color) => self.color == color,
            Control::Weight(weight) => self.weight == weight,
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
                .on_click(cx.listener(move |this, _, _, cx| this.control(control, cx)));
        }
        button
    }

    fn control(&mut self, control: Control, cx: &mut Context<Self>) {
        if !self.enabled(control) {
            return;
        }
        match control {
            Control::Tool(tool) => self.tool = tool,
            Control::Color(color) => self.color = color,
            Control::Weight(weight) => self.weight = weight,
            Control::Undo => self.undo(),
            Control::Redo => self.redo(),
            Control::Cancel => cx.emit(EditorEvent::Cancel),
            Control::Done => self.done(cx),
        }
        cx.notify();
    }

    fn observe(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.activation.is_some() {
            return;
        }
        self.activation = Some(cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                this.cancel_stroke(cx);
            }
        }));
        let weak = cx.weak_entity();
        self.focus_loss = Some(window.on_focus_out(&self.focus, cx, move |_, cx| {
            let _ = weak.update(cx, Self::cancel_stroke);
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
fn paint(shape: &Shape, bounds: Bounds<Pixels>, width: u32, window: &mut Window) {
    let scale = f32::from(bounds.size.width) / width as f32;
    let color = rgb(shape.color.rgb());
    let line = shape.stroke_width() * scale;
    let style = StrokeOptions::default()
        .with_line_width(line)
        .with_line_cap(LineCap::Round)
        .with_line_join(LineJoin::Round);
    let mut path = PathBuilder::stroke(px(line)).with_style(PathStyle::Stroke(style));
    let map = |p: Position| bounds.origin + point(px(p.x * scale), px(p.y * scale));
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
        let entity = cx.entity();
        let (width, height) = (self.width, self.height);
        let shapes: Vec<_> = self
            .shapes
            .iter()
            .chain(self.live.iter())
            .cloned()
            .collect();
        div()
            .id("annotation-editor")
            .debug_selector(|| "annotation-editor".into())
            .occlude()
            .on_mouse_move(|_, _, cx| cx.stop_propagation())
            .on_scroll_wheel(|_, _, cx| cx.stop_propagation())
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .when(!self.inline, |this| this.bg(theme::ground()))
            .text_color(theme::text())
            .on_key_down(cx.listener(Self::key))
            .capture_key_up(|_, _, cx| cx.stop_propagation())
            .when(!self.inline, |this| this.child(self.toolbar(cx)))
            .children(
                self.error
                    .clone()
                    .filter(|_| !self.inline)
                    .map(|error| div().px_2().text_color(theme::danger()).child(error)),
            )
            .child(
                div()
                    .id("annotation-image")
                    .cursor(ev_gui::CursorStyle::Crosshair)
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .on_mouse_down(MouseButton::Left, cx.listener(Self::begin))
                    .on_mouse_move(cx.listener(Self::drag))
                    .on_mouse_up(MouseButton::Left, cx.listener(Self::finish))
                    .on_mouse_up_out(MouseButton::Left, cx.listener(Self::finish))
                    .child(
                        img(self.image.clone())
                            .debug_selector(|| "annotation-texture".into())
                            .absolute()
                            .top_0()
                            .left_0()
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    )
                    .child(
                        canvas(
                            move |bounds, _, cx| {
                                let bounds = fitted(bounds, width, height);
                                entity.update(cx, |this, cx| {
                                    if this.bounds != bounds {
                                        this.cancel_stroke(cx);
                                    }
                                    this.bounds = bounds;
                                });
                                bounds
                            },
                            move |_, bounds, window, _| {
                                window.with_content_mask(
                                    Some(ev_gui::ContentMask { bounds }),
                                    |window| {
                                        for shape in &shapes {
                                            paint(shape, bounds, width, window);
                                        }
                                    },
                                );
                            },
                        )
                        .absolute()
                        .top_0()
                        .left_0()
                        .size_full(),
                    ),
            )
    }
}
