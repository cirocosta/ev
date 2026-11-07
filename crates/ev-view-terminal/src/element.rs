//! the element that draws a terminal's rows and takes its mouse.
//!
//! a grid cell is a small whole number and a window is a few thousand points,
//! so the casts between them are exact in practice, and are allowed here rather
//! than scattered through every arithmetic line.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
//!
//! rows arrive already shaped from [`Terminal::paint_state`], so painting only
//! places runs on the grid; the background of a styled run is a quad and the
//! glyphs come from the shaped line, which is the same path the file editor
//! draws its text with.

use ev_gui::{
    App, AvailableSpace, Bounds, ContentMask, DispatchPhase, Element, ElementId, Entity,
    GlobalElementId, IntoElement, LayoutId, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, ScrollWheelEvent, Style, TextAlign, Window, fill, point, px,
    relative, size,
};
use ev_view_ui::theme;

use crate::{Metrics, Painted, Terminal, color};

pub struct TerminalElement {
    pub terminal: Entity<Terminal>,
}

impl IntoElement for TerminalElement {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for TerminalElement {
    type RequestLayoutState = ();
    type PrepaintState = Painted;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        window: &mut Window,
        _: &mut App,
    ) -> (LayoutId, Self::RequestLayoutState) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = relative(1.).into();
        style.flex_grow = 1.;
        style.flex_shrink = 1.;
        style.flex_basis = relative(0.).into();
        style.min_size.width = px(0.).into();
        style.min_size.height = px(0.).into();
        let id = window.request_measured_layout(style, |known, available, _, _| {
            let definite = |space: AvailableSpace, fallback: f32| match space {
                AvailableSpace::Definite(length) => length,
                _ => px(fallback),
            };
            size(
                known
                    .width
                    .unwrap_or_else(|| definite(available.width, 600.)),
                known
                    .height
                    .unwrap_or_else(|| definite(available.height, 400.)),
            )
        });
        (id, ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        window: &mut Window,
        cx: &mut App,
    ) -> Self::PrepaintState {
        let metrics = measure(window);
        let (handle, requested) = self.terminal.update(cx, |terminal, cx| {
            terminal.set_metrics(metrics, cx);
            terminal.fit(bounds, cx);
            (terminal.focus().clone(), terminal.take_focus_request())
        });
        if requested && !handle.is_focused(window) {
            window.focus(&handle);
        }
        self.terminal
            .update(cx, |terminal, _| terminal.paint_state(window, bounds))
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        bounds: Bounds<Pixels>,
        (): &mut Self::RequestLayoutState,
        painted: &mut Self::PrepaintState,
        window: &mut Window,
        cx: &mut App,
    ) {
        let metrics = painted.metrics;
        let cols = painted.cols();
        let rows = painted.rows.len();
        let focused = painted.focused;
        let cursor = painted.cursor;

        // a row scrolled partly out of view must not draw past the edges.
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            for (index, runs) in painted.rows.iter().enumerate() {
                let top = bounds.origin.y + metrics.line * index as f32;
                for (x, width, line, style) in runs {
                    let left = bounds.origin.x + metrics.cell * *x as f32;
                    let origin = point(left, top);
                    // the panel is the default background, so only runs that
                    // differ from it need a quad of their own.
                    if !default_background(style.bg) {
                        window.paint_quad(fill(
                            Bounds::new(origin, size(metrics.cell * *width as f32, metrics.line)),
                            color(style.bg),
                        ));
                    }
                    let _ = line.paint(
                        origin,
                        metrics.line,
                        TextAlign::Left,
                        Some(bounds),
                        window,
                        cx,
                    );
                }
            }
            if focused && let Some(cursor) = cursor {
                let origin = point(
                    bounds.origin.x + metrics.cell * cursor.column as f32,
                    bounds.origin.y + metrics.line * cursor.line as f32,
                );
                window.paint_quad(fill(
                    Bounds::new(origin, size(px(2.), metrics.line)),
                    theme::terminal_cursor(),
                ));
            }
        });

        self.mouse(bounds, metrics, cols, rows, window);
    }
}

impl TerminalElement {
    /// turn a pointer position into a cell, for selection and focus.
    fn cell(
        at: Point<Pixels>,
        bounds: Bounds<Pixels>,
        metrics: Metrics,
        cols: usize,
        rows: usize,
    ) -> Option<(usize, usize)> {
        if metrics.cell <= px(0.) || metrics.line <= px(0.) {
            return None;
        }
        let local = at - bounds.origin;
        if local.x < px(0.) || local.y < px(0.) {
            return None;
        }
        let column = (local.x / metrics.cell).floor() as usize;
        let line = (local.y / metrics.line).floor() as usize;
        if line >= rows {
            return None;
        }
        Some((line, column.min(cols.saturating_sub(1))))
    }

    fn mouse(
        &self,
        bounds: Bounds<Pixels>,
        metrics: Metrics,
        cols: usize,
        rows: usize,
        window: &mut Window,
    ) {
        let terminal = self.terminal.clone();
        let down = terminal.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                return;
            }
            if let Some((line, column)) = Self::cell(event.position, bounds, metrics, cols, rows) {
                let handle = down.read(cx).focus().clone();
                window.focus(&handle);
                down.update(cx, |terminal, cx| terminal.drag_start(line, column, cx));
                // the session view would otherwise take focus back on this press.
                window.prevent_default();
            }
        });
        let mv = terminal.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
            if phase != DispatchPhase::Capture || event.pressed_button != Some(MouseButton::Left) {
                return;
            }
            if let Some((line, column)) = Self::cell(event.position, bounds, metrics, cols, rows) {
                mv.update(cx, |terminal, cx| terminal.drag_move(line, column, cx));
            }
        });
        let up = terminal.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase != DispatchPhase::Capture || event.button != MouseButton::Left {
                return;
            }
            up.update(cx, Terminal::drag_end);
        });
        let wheel = terminal;
        window.on_mouse_event(move |event: &ScrollWheelEvent, phase, _, cx| {
            if phase != DispatchPhase::Bubble || !bounds.contains(&event.position) {
                return;
            }
            let pixels = event.delta.pixel_delta(metrics.line).y;
            let lines = -(pixels / metrics.line).round() as i32;
            if lines != 0 {
                wheel.update(cx, |terminal, cx| terminal.scroll(lines, cx));
            }
        });
    }
}

/// whether a background is the panel's own, which needs no quad.
fn default_background(background: alacritty_terminal::vte::ansi::Color) -> bool {
    use alacritty_terminal::vte::ansi::{Color, NamedColor};
    matches!(background, Color::Named(NamedColor::Background))
}

/// the cell and line the current text style gives.
pub fn measure(window: &Window) -> Metrics {
    let style = window.text_style();
    let font = style.font_size.to_pixels(window.rem_size());
    let font_id = window.text_system().resolve_font(&style.font());
    let cell = window
        .text_system()
        .advance(font_id, font, 'M')
        .map_or(px(8.), |size| size.width);
    Metrics {
        cell,
        line: window.line_height(),
        font,
    }
}
