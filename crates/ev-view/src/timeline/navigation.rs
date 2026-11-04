//! A brush freezes the visible clock until release, even as new events arrive.

use super::*;

#[derive(Debug)]
pub(super) struct Brush {
    pub(super) model: Rc<Model>,
    bounds: Bounds<Pixels>,
    pub(super) shown: (f64, f64),
    anchor: f64,
    position: Point<Pixels>,
    twice: bool,
    pub(super) preview: Option<(f64, f64)>,
}

impl SessionView {
    pub(super) fn panel_brush(
        &mut self,
        position: Point<Pixels>,
        twice: bool,
        cx: &mut ev_gui::Context<Self>,
    ) {
        let Some(model) = self.flame_model() else {
            return;
        };
        if self.panel.graph {
            self.panel_click(&model, position, twice, cx);
            return;
        }
        let bounds = self.panel.bounds.get();
        let shown = self.panel.window(&model.chart);
        let fraction =
            f64::from(f32::from(position.x - bounds.left()) / f32::from(bounds.size.width).max(1.))
                .clamp(0., 1.);
        self.panel.gesture = Some(Brush {
            model,
            bounds,
            shown,
            anchor: shown.0 + fraction * (shown.1 - shown.0),
            position,
            twice,
            preview: None,
        });
    }

    pub(crate) fn panel_move(&mut self, position: Point<Pixels>, cx: &mut ev_gui::Context<Self>) {
        if let Some((anchor, height)) = self.panel.resizing {
            self.panel.height = Some((height + f32::from(position.y) - anchor).clamp(90., 2000.));
            cx.notify();
            return;
        }
        if self.panel.gesture.as_ref().is_some_and(|brush| {
            let current = self.panel.bounds.get();
            current.origin != brush.bounds.origin || current.size.width != brush.bounds.size.width
        }) {
            self.panel.gesture = None;
            cx.notify();
        }
        let Some(brush) = self.panel.gesture.as_mut() else {
            return;
        };
        let width = f64::from(f32::from(brush.bounds.size.width).max(1.));
        let length = brush.shown.1 - brush.shown.0;
        let x = brush.shown.0
            + (f64::from(f32::from(position.x - brush.bounds.left())) / width).clamp(0., 1.)
                * length;
        if brush.preview.is_none() && (x - brush.anchor).abs() / length * width < 3. {
            return;
        }
        let start = x.min(brush.anchor).min(brush.shown.1 - 0.001);
        let end = x
            .max(brush.anchor)
            .max(start + MIN_WINDOW.min(length))
            .min(brush.shown.1);
        brush.preview = Some((start, end));
        self.panel.hover = None;
        cx.notify();
    }

    fn panel_release_at(&mut self, position: Point<Pixels>, cx: &mut ev_gui::Context<Self>) {
        self.panel_move(position, cx);
        self.panel_release(cx);
    }

    pub(crate) fn panel_release(&mut self, cx: &mut ev_gui::Context<Self>) {
        if let Some(brush) = self.panel.gesture.take() {
            if let Some((start, end)) = brush.preview {
                self.panel.zoom.push((
                    (
                        brush.model.chart.time_at(start),
                        brush.model.chart.time_at(end),
                    ),
                    "Selected range".into(),
                ));
                self.panel.path.clear();
                self.panel.hover = None;
            } else {
                self.panel_click(&brush.model, brush.position, brush.twice, cx);
            }
            cx.notify();
        }
        if self.panel.resizing.take().is_some() {
            cx.notify();
        }
    }
}

pub(super) fn range_label((start, end): Range) -> String {
    let Some(start) = chrono::DateTime::from_timestamp_millis(start) else {
        return String::new();
    };
    let Some(end) = chrono::DateTime::from_timestamp_millis(end) else {
        return String::new();
    };
    let format = if start.date_naive() == end.date_naive() {
        "%H:%M:%S"
    } else {
        "%b %d %H:%M:%S"
    };
    format!(
        "{} – {} UTC · {} elapsed",
        start.format(format),
        end.format(format),
        theme::duration((end - start).num_milliseconds())
    )
}

pub(super) fn preview(
    bounds: Bounds<Pixels>,
    shown: (f64, f64),
    selected: (f64, f64),
    chart: &Chart,
    window: &mut Window,
    cx: &mut App,
) {
    let width = f64::from(f32::from(bounds.size.width));
    #[allow(clippy::cast_possible_truncation)]
    let (left, right) = (
        ((selected.0 - shown.0) / (shown.1 - shown.0) * width) as f32,
        ((selected.1 - shown.0) / (shown.1 - shown.0) * width) as f32,
    );
    for (x, w) in [
        (0., left),
        (right, (f32::from(bounds.size.width) - right).max(0.)),
    ] {
        window.paint_quad(fill(
            Bounds::new(
                bounds.origin + point(px(x), px(0.)),
                size(px(w), bounds.size.height),
            ),
            theme::fade(theme::panel(), 0.65),
        ));
    }
    let range = Bounds::new(
        bounds.origin + point(px(left), px(0.)),
        size(px((right - left).max(1.)), bounds.size.height),
    );
    window.paint_quad(outline(
        range,
        Hsla::from(theme::link()),
        ev_gui::BorderStyle::Solid,
    ));
    let label = range_label((chart.time_at(selected.0), chart.time_at(selected.1)));
    let label_bounds = Bounds::new(
        bounds.origin + point(px(4.), px(0.)),
        size(bounds.size.width - px(8.), px(ROW)),
    );
    window.paint_quad(fill(label_bounds, theme::raised()));
    paint_label(label_bounds, &label, theme::text(), window, cx);
}

pub(crate) fn interactions(root: Div, cx: &mut ev_gui::Context<SessionView>) -> Div {
    root.on_mouse_move(cx.listener(|view, e: &ev_gui::MouseMoveEvent, _, cx| {
        if e.pressed_button == Some(ev_gui::MouseButton::Left) {
            view.panel_move(e.position, cx);
        }
    }))
    .on_mouse_up(
        ev_gui::MouseButton::Left,
        cx.listener(|view, e: &ev_gui::MouseUpEvent, _, cx| view.panel_release_at(e.position, cx)),
    )
    .on_mouse_up_out(
        ev_gui::MouseButton::Left,
        cx.listener(|view, e: &ev_gui::MouseUpEvent, _, cx| view.panel_release_at(e.position, cx)),
    )
    .on_drag_move(|e: &ev_gui::DragMoveEvent<Resizing>, _, cx| {
        let view = e.drag(cx).0.clone();
        let _ = view.update(cx, |view, cx| view.panel_move(e.event.position, cx));
    })
    .on_drop(|drag: &Resizing, _, cx| {
        let _ = drag.0.update(cx, SessionView::panel_release);
    })
}
