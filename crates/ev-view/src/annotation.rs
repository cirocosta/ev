//! A texture-borrowing, vector-only screenshot markup surface.
// screenshot coordinates are bounded well below f32's exact integer range.
#![allow(clippy::cast_precision_loss)]
pub mod geometry;
#[cfg(feature = "perf")]
pub mod perf;
#[cfg(test)]
mod tests;

use crate::icons::{self, Icon};
use geometry::{Color, MAX_SHAPES, Position, Shape, Tool};
use gpui::{
    BorderStyle, Bounds, Context, Div, EventEmitter, FocusHandle, KeyDownEvent, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, PathBuilder, Pixels, Point,
    RenderImage, Subscription, Window, canvas, div, img, point, prelude::*, px, quad, rgb, size,
};
use std::sync::Arc;

pub enum EditorEvent {
    Cancel,
    Save(Vec<Shape>),
}
impl EventEmitter<EditorEvent> for Editor {}

pub struct Toolbar {
    editor: gpui::Entity<Editor>,
    _changes: Subscription,
}

impl Toolbar {
    pub fn new(editor: gpui::Entity<Editor>, cx: &mut Context<Self>) -> Self {
        let changes = cx.observe(&editor, |_, _, cx| cx.notify());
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

pub struct Editor {
    image: Arc<RenderImage>,
    inline: bool,
    width: u32,
    height: u32,
    focus: FocusHandle,
    bounds: Bounds<Pixels>,
    tool: Tool,
    color: Color,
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

    pub fn focus(&self, window: &mut Window) {
        self.focus.focus(window);
    }

    pub fn set_saving(&mut self, saving: bool, cx: &mut Context<Self>) {
        self.saving = saving;
        self.live = None;
        cx.notify();
    }

    pub fn fail(&mut self, error: String, cx: &mut Context<Self>) {
        self.saving = false;
        self.error = Some(error);
        cx.notify();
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

    fn begin(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.focus(window);
        if self.saving || self.shapes.len() == MAX_SHAPES || !self.bounds.contains(&event.position)
        {
            return;
        }
        let start = self.position(event.position);
        self.live = Some(Shape {
            tool: self.tool,
            color: self.color,
            start,
            end: start,
            width: 4.,
        });
        cx.stop_propagation();
        cx.notify();
    }

    fn drag(&mut self, event: &MouseMoveEvent, _: &mut Window, cx: &mut Context<Self>) {
        let end = self.position(event.position);
        if let Some(shape) = &mut self.live {
            shape.end = end;
            cx.notify();
        }
    }

    fn finish(&mut self, event: &MouseUpEvent, window: &mut Window, cx: &mut Context<Self>) {
        // focus notifications run after drawing; a release can arrive first.
        if !self.focus.is_focused(window) {
            self.cancel_stroke(cx);
            return;
        }
        let end = self.position(event.position);
        if let Some(mut shape) = self.live.take() {
            shape.end = end;
            if shape.valid() {
                self.redo.clear();
                self.shapes.push(shape);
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

    fn done(&mut self, cx: &mut Context<Self>) {
        if self.saving {
            return;
        }
        self.set_saving(true, cx);
        self.error = None;
        cx.emit(EditorEvent::Save(self.shapes.clone()));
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
        // GPUI otherwise translates into a focused div's synthetic click.
        cx.stop_propagation();
        cx.notify();
    }

    fn edit_key(&mut self, key: &gpui::Keystroke) {
        match key.key.as_str() {
            "z" if key.modifiers.platform || key.modifiers.control => {
                if key.modifiers.shift {
                    self.redo();
                } else {
                    self.undo();
                }
            }
            "a" if !key.modifiers.modified() => self.tool = Tool::Arrow,
            "r" if !key.modifiers.modified() => self.tool = Tool::Rectangle,
            _ => {}
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap_2()
            .p_3()
            .text_color(rgb(0x00f1_f4f8))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_center()
                    .gap_1()
                    .p_1()
                    .rounded_lg()
                    .bg(rgb(0x0026_2c38))
                    .shadow_md()
                    .children([
                        self.button(Control::Tool(Tool::Arrow), cx),
                        self.button(Control::Tool(Tool::Rectangle), cx),
                        self.button(Control::Color(Color::Red), cx),
                        self.button(Control::Color(Color::Blue), cx),
                        self.button(Control::Color(Color::Yellow), cx),
                        self.button(Control::Undo, cx),
                        self.button(Control::Redo, cx),
                        self.button(Control::Cancel, cx),
                        self.button(Control::Done, cx),
                    ]),
            )
            .children(
                self.inline
                    .then(|| self.error.clone())
                    .flatten()
                    .map(|error| div().px_2().text_color(rgb(0x00ff_aaaa)).child(error)),
            )
            .child(div().text_xs().text_color(if self.inline { crate::theme::muted() } else { rgb(0x00aa_b3c2) }).child(
                "A Arrow · R Rectangle · Cmd/Ctrl Z Undo · Cmd/Ctrl Shift Z Redo · Esc Cancel",
            ))
    }

    fn enabled(&self, control: Control) -> bool {
        if matches!(control, Control::Cancel) {
            return true;
        }
        if self.saving {
            return false;
        }
        match control {
            Control::Undo => !self.shapes.is_empty(),
            Control::Redo => !self.redo.is_empty(),
            _ => true,
        }
    }

    fn selected(&self, control: Control) -> bool {
        match control {
            Control::Tool(tool) => self.tool == tool,
            Control::Color(color) => self.color == color,
            _ => false,
        }
    }

    fn button(&self, control: Control, cx: &mut Context<Self>) -> gpui::Stateful<Div> {
        let label = control.label();
        let enabled = self.enabled(control);
        let mut button = div()
            .id(label)
            .debug_selector(move || format!("annotation-{label}"))
            .flex()
            .items_center()
            .justify_center()
            .gap_1()
            .px_2()
            .py_1()
            .rounded_md()
            .text_size(px(12.))
            .text_color(rgb(if !enabled {
                0x0098_a2b3
            } else if matches!(control, Control::Done) {
                0x0017_1b24
            } else {
                0x00f1_f4f8
            }))
            .bg(rgb(if matches!(control, Control::Done) {
                0x00f1_f4f8
            } else if self.selected(control) {
                0x0046_536b
            } else {
                0x0026_2c38
            }));
        if let Some(icon) = control.icon() {
            button = button.child(icons::icon(icon, 16., rgb(0x00ff_ffff)));
        }
        button = match control {
            Control::Color(color) => button.child(
                div()
                    .size(px(18.))
                    .rounded_full()
                    .bg(rgb(color.rgb()))
                    .border_2()
                    .border_color(rgb(if self.selected(control) {
                        0x00ff_ffff
                    } else {
                        0x0059_6273
                    })),
            ),
            Control::Done if self.saving => button.child("Saving…"),
            _ => button.child(label),
        };
        if enabled {
            button = button
                .cursor_pointer()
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
        self.focus_loss = Some(window.on_focus_out(&self.focus, cx, move |_, _, cx| {
            let _ = weak.update(cx, Self::cancel_stroke);
        }));
    }
}

#[derive(Clone, Copy)]
enum Control {
    Tool(Tool),
    Color(Color),
    Undo,
    Redo,
    Cancel,
    Done,
}

impl Control {
    fn label(self) -> &'static str {
        match self {
            Self::Tool(Tool::Arrow) => "Arrow",
            Self::Tool(Tool::Rectangle) => "Rectangle",
            Self::Color(Color::Red) => "Red",
            Self::Color(Color::Blue) => "Blue",
            Self::Color(Color::Yellow) => "Yellow",
            Self::Undo => "Undo",
            Self::Redo => "Redo",
            Self::Cancel => "Cancel",
            Self::Done => "Apply",
        }
    }

    fn icon(self) -> Option<Icon> {
        match self {
            Self::Tool(Tool::Arrow) => Some(Icon::ArrowUpRight),
            Self::Tool(Tool::Rectangle) => Some(Icon::Square),
            Self::Undo => Some(Icon::Undo),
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

fn paint(shape: &Shape, bounds: Bounds<Pixels>, width: u32, window: &mut Window) {
    let scale = f32::from(bounds.size.width) / width as f32;
    let radius = px(shape.width * scale / 2.);
    let color = rgb(shape.color.rgb());
    for (start, end) in shape.segments() {
        let map = |p: Position| bounds.origin + point(px(p.x * scale), px(p.y * scale));
        let (start, end) = (map(start), map(end));
        let mut path = PathBuilder::stroke(radius * 2.);
        path.move_to(start);
        path.line_to(end);
        if let Ok(path) = path.build() {
            window.paint_path(path, color);
        }
        for center in [start, end] {
            window.paint_quad(quad(
                Bounds::new(
                    center - point(radius, radius),
                    size(radius * 2., radius * 2.),
                ),
                radius,
                color,
                px(0.),
                color,
                BorderStyle::Solid,
            ));
        }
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
            .when(!self.inline, |this| this.bg(rgb(0x0010_141c)))
            .text_color(rgb(0x00ff_ffff))
            .on_key_down(cx.listener(Self::key))
            .capture_key_up(|_, _, cx| cx.stop_propagation())
            .when(!self.inline, |this| this.child(self.toolbar(cx)))
            .children(
                self.error
                    .clone()
                    .filter(|_| !self.inline)
                    .map(|error| div().px_2().text_color(rgb(0x00ff_aaaa)).child(error)),
            )
            .child(
                div()
                    .id("annotation-image")
                    .cursor(gpui::CursorStyle::Crosshair)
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
                                    Some(gpui::ContentMask { bounds }),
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
