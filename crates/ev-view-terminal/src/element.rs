//! the element that draws a terminal's rows and takes its mouse.
//!
//! rows arrive already shaped from [`Terminal::paint_state`], so painting only
//! places runs on the grid; the background of a styled run is a quad and the
//! glyphs come from the shaped line, which is the same path the file editor
//! draws its text with. a frame with nothing new in it reuses the last one.

// a cell is a small whole number and a window is a few thousand points, so the
// casts between them are exact in practice.
#![allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]

use std::rc::Rc;

use crate::screen::{Color, CursorShape};
use ev_gui::{
    App, AvailableSpace, Bounds, ContentMask, DispatchPhase, Element, ElementId,
    ElementInputHandler, Entity, GlobalElementId, IntoElement, LayoutId, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, Pixels, Point, ScrollWheelEvent, Style,
    TextAlign, Window, fill, point, px, relative, size,
};

use crate::{Metrics, Painted, Shaped, Terminal, palette::color};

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
            // being drawn is what makes output worth a frame, so a shell in a
            // tab nobody is looking at never wakes the window.
            terminal.watch(true);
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
        let rows: Rc<Vec<Vec<Shaped>>> = painted.rows.clone();
        let cols = painted.cols();
        let visible = rows.len();
        let cursor = painted.cursor.filter(|_| painted.focused);

        // a row scrolled partly out of view must not draw past the edges.
        window.with_content_mask(Some(ContentMask { bounds }), |window| {
            window.paint_quad(fill(bounds, color(painted.background)));
            for (index, runs) in rows.iter().enumerate() {
                let top = bounds.origin.y + metrics.line * index as f32;
                // backgrounds first, so the cursor sits above them and below
                // the glyphs it is drawn under.
                for (x, width, _, style) in runs {
                    if !default_background(style.bg) {
                        window.paint_quad(fill(
                            Bounds::new(
                                point(bounds.origin.x + metrics.cell * *x as f32, top),
                                size(metrics.cell * *width as f32, metrics.line),
                            ),
                            color(style.bg),
                        ));
                    }
                }
                if let Some(cursor) = cursor
                    && cursor.line == index
                {
                    paint_cursor(
                        window,
                        point(bounds.origin.x, top),
                        cursor.column as f32,
                        metrics,
                        cursor.shape,
                        painted.cursor_color,
                    );
                }
                for (x, width, line, _) in runs {
                    let origin = point(bounds.origin.x + metrics.cell * *x as f32, top);
                    // fallback glyph advances may exceed their server-owned cells.
                    let cells =
                        Bounds::new(origin, size(metrics.cell * *width as f32, metrics.line));
                    window.with_content_mask(Some(ContentMask { bounds: cells }), |window| {
                        let _ = line.paint(
                            origin,
                            metrics.line,
                            TextAlign::Left,
                            Some(cells),
                            window,
                            cx,
                        );
                    });
                }
            }
        });

        // text the platform resolves itself lands in the same pty as keys do.
        let focus = self.terminal.read(cx).focus().clone();
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.terminal.clone()),
            cx,
        );
        self.mouse(bounds, metrics, cols, visible, window);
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
        let down = self.terminal.clone();
        window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
            if phase != DispatchPhase::Bubble
                || event.button != MouseButton::Left
                || !bounds.contains(&event.position)
            {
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
        let moving = self.terminal.clone();
        window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
            if phase != DispatchPhase::Capture
                || event.pressed_button != Some(MouseButton::Left)
                || !bounds.contains(&event.position)
            {
                return;
            }
            if let Some((line, column)) = Self::cell(event.position, bounds, metrics, cols, rows) {
                moving.update(cx, |terminal, cx| terminal.drag_move(line, column, cx));
            }
        });
        let up = self.terminal.clone();
        window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
            if phase != DispatchPhase::Capture
                || event.button != MouseButton::Left
                || !bounds.contains(&event.position)
            {
                return;
            }
            up.update(cx, Terminal::drag_end);
        });
        let wheel = self.terminal.clone();
        window.on_mouse_event(move |event: &ScrollWheelEvent, phase, _, cx| {
            if phase != DispatchPhase::Bubble || !bounds.contains(&event.position) {
                return;
            }
            let pixels = event.delta.pixel_delta(metrics.line).y;
            // positive delta walks up the screen, which is into the history.
            let lines = (pixels / metrics.line).round() as i32;
            if lines != 0 {
                wheel.update(cx, |terminal, cx| terminal.scroll(lines, cx));
            }
        });
    }
}

/// the mark that shows where typing goes, in the shape the program asked for.
fn paint_cursor(
    window: &mut Window,
    row_origin: Point<Pixels>,
    column: f32,
    metrics: Metrics,
    shape: CursorShape,
    tint: Color,
) {
    if let Some(bounds) = cursor_bounds(row_origin, column, metrics, shape) {
        // a tint under the glyph keeps the character it sits on readable.
        let opacity = match shape {
            CursorShape::Block => 0.45,
            CursorShape::HollowBlock => 0.2,
            _ => 1.,
        };
        window.paint_quad(fill(bounds, color(tint).opacity(opacity)));
    }
}

fn cursor_bounds(
    row_origin: Point<Pixels>,
    column: f32,
    metrics: Metrics,
    shape: CursorShape,
) -> Option<Bounds<Pixels>> {
    let origin = row_origin + point(metrics.cell * column, px(0.));
    let bounds = match shape {
        CursorShape::Block | CursorShape::HollowBlock => {
            Bounds::new(origin, size(metrics.cell, metrics.line))
        }
        CursorShape::Underline => Bounds::new(
            origin + point(px(0.), metrics.line - px(2.)),
            size(metrics.cell, px(2.)),
        ),
        CursorShape::Beam => Bounds::new(origin, size(px(2.), metrics.line)),
        CursorShape::Hidden => return None,
    };
    Some(bounds)
}

/// whether a background is the panel's own, which needs no quad.
fn default_background(background: Color) -> bool {
    matches!(background, Color::Background)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_shapes_use_the_text_rows_window_origin() {
        let metrics = Metrics {
            cell: px(8.),
            line: px(20.),
            font: px(14.),
        };
        let origin = point(px(160.), px(95.));
        for (shape, offset, dimensions) in [
            (
                CursorShape::Block,
                point(px(0.), px(0.)),
                size(px(8.), px(20.)),
            ),
            (
                CursorShape::HollowBlock,
                point(px(0.), px(0.)),
                size(px(8.), px(20.)),
            ),
            (
                CursorShape::Beam,
                point(px(0.), px(0.)),
                size(px(2.), px(20.)),
            ),
            (
                CursorShape::Underline,
                point(px(0.), px(18.)),
                size(px(8.), px(2.)),
            ),
        ] {
            for column in [0., 5., 30.] {
                let bounds = cursor_bounds(origin, column, metrics, shape).unwrap();
                assert_eq!(
                    bounds.origin,
                    origin + point(px(8.) * column, px(0.)) + offset,
                    "{shape:?}, column {column}"
                );
                assert_eq!(bounds.size, dimensions);
            }
        }
        assert!(cursor_bounds(origin, 0., metrics, CursorShape::Hidden).is_none());
    }
}
