//! Stable tab capture and drops against the presentation that received Up.

use std::sync::Arc;

use ev_draw::chunk::{Chunk, ChunkBuilder};
use ev_draw::color::Paint;
use ev_draw::frame::Slot;
use ev_draw::geom::{Point, Rect, Scale, Size};
use ev_draw::instance::Instance;
use ev_draw::text::{Lines, TextStyle};
use ev_host::{Button, Event, Key, KeyState, PointerKind};
use ev_ui::{EventCx, Geometry, Id, PaintCx, Role, Ui};

use crate::app::Desk;
use crate::chrome::titlebar;
use crate::pane_ops::{pane_node, pane_scope};
use crate::panes::{Arrangement, Axis, Direction, Layout, PaneId, Resource};
use crate::theme::{height, role};
use crate::workbench::solve_viewport;

#[derive(Clone, Copy)]
enum Destination {
    Append(PaneId),
    Insert {
        pane: PaneId,
        before: Option<Resource>,
        cue: Rect,
        clip: Rect,
    },
    Split(Split),
}

#[derive(Clone, Copy)]
struct Split {
    pane: PaneId,
    axis: Axis,
    side: Direction,
    extent: f32,
}

impl Split {
    fn apply(self, panes: &mut Arrangement, layout: &Layout, resource: Resource) -> Option<PaneId> {
        if !panes.can_split(self.pane, resource, self.axis) || !panes.freeze(layout) {
            return None;
        }
        panes.split_on(self.pane, resource, self.axis, self.side, self.extent)
    }

    fn preview(
        self,
        panes: &Arrangement,
        layout: &Layout,
        resource: Resource,
        size: Size,
        scale: f32,
    ) -> Option<Rect> {
        let mut panes = panes.clone();
        let new = self.apply(&mut panes, layout, resource)?;
        let mut after = Layout::default();
        let _ = solve_viewport(&panes, size, scale, &mut after);
        after.pane(new)
    }
}

pub(crate) struct TabDrag {
    source: PaneId,
    resource: Resource,
    node: Id,
    #[cfg(target_os = "macos")]
    press: Point,
    pointer: Point,
    active: bool,
    released: bool,
    target: Option<Destination>,
    caption: Option<Caption>,
}

struct Caption {
    title: String,
    width: f32,
    style: TextStyle,
    scale: Scale,
    chunk: Chunk,
}

fn strip_node(pane: PaneId) -> Id {
    [Id::new("pane-root"), Id::new("tabs-bar"), Id::new("tabs")]
        .into_iter()
        .fold(pane_scope(pane), Id::within)
}

fn tab_node(pane: PaneId, local: Id) -> Id {
    Id::within(strip_node(pane), local)
}

fn destination(
    panes: &Arrangement,
    geometry: Geometry<'_>,
    point: Point,
    source: PaneId,
    resource: Resource,
    local_tab: impl Fn(Resource) -> Option<Id>,
) -> Option<Destination> {
    let mut node = geometry.hit(point)?;
    loop {
        if node.in_float() {
            return None;
        }
        if let Some(pane) = panes
            .panes()
            .iter()
            .find(|pane| pane_node(pane.id()) == node.id())
        {
            let rect = node.rect();
            if !rect.intersect(node.clip()).contains(point) {
                return None;
            }
            if point.y < rect.y + height::STRIP {
                let strip = geometry.get(strip_node(pane.id()))?;
                let clip = strip.rect().intersect(strip.clip());
                if !clip.contains(point) {
                    return None;
                }
                let mut before = None;
                let mut edge = clip.x;
                for &tab in pane.tabs().iter().filter(|&&tab| tab != resource) {
                    let Some(node) =
                        local_tab(tab).and_then(|id| geometry.get(tab_node(pane.id(), id)))
                    else {
                        continue;
                    };
                    let rect = node.rect().intersect(clip);
                    if rect.is_empty() {
                        // If the next tab is entirely to the right, the
                        // visible end is an insertion point, not necessarily append.
                        if node.rect().x >= clip.max().x {
                            before = Some(tab);
                            break;
                        }
                        continue;
                    }
                    if point.x < rect.x + rect.w / 2.0 {
                        before = Some(tab);
                        edge = rect.x;
                        break;
                    }
                    edge = rect.max().x;
                }
                let x = edge.clamp(clip.x, (clip.max().x - 2.0).max(clip.x));
                return Some(Destination::Insert {
                    pane: pane.id(),
                    before,
                    cue: Rect::new(x, rect.y + 5.0, 2.0, height::STRIP - 10.0),
                    clip,
                });
            }
            let body = body_rect(rect);
            return if let Some((axis, side)) = split_edge(body, point) {
                panes
                    .can_split(pane.id(), resource, axis)
                    .then_some(Destination::Split(Split {
                        pane: pane.id(),
                        axis,
                        side,
                        extent: axis.extent(rect),
                    }))
            } else {
                (pane.id() != source).then_some(Destination::Append(pane.id()))
            };
        }
        node = geometry.node(node.parent()?)?;
    }
}

fn body_rect(rect: Rect) -> Rect {
    Rect::new(
        rect.x,
        rect.y + height::STRIP,
        rect.w,
        (rect.h - height::STRIP).max(0.0),
    )
}

fn split_edge(body: Rect, point: Point) -> Option<(Axis, Direction)> {
    let mut best = None;
    let mut nearest = 1.0 / 3.0;
    for axis in Axis::BOTH {
        let fraction = (axis.position(point) - axis.start(body)) / axis.extent(body);
        // Measure from each actual edge to keep exact corner ties horizontal.
        let trailing =
            (axis.start(body) + axis.extent(body) - axis.position(point)) / axis.extent(body);
        for (distance, side) in [(fraction, Direction::Previous), (trailing, Direction::Next)] {
            if distance < nearest {
                nearest = distance;
                best = Some((axis, side));
            }
        }
    }
    best
}

impl Desk {
    #[cfg(target_os = "macos")]
    pub(crate) fn satellite_drag(&self) -> Option<(PaneId, Resource, Point)> {
        let drag = self.tab_drag.as_ref()?;
        (self.can_drag_pane()
            && matches!(drag.resource, Resource::Session(_))
            && self.panes.placement(drag.resource) == Some(drag.source)
            && (drag.active
                || (drag.pointer.x - drag.press.x).powi(2)
                    + (drag.pointer.y - drag.press.y).powi(2)
                    > 64.0))
            .then_some((drag.source, drag.resource, drag.pointer))
    }

    #[cfg(target_os = "macos")]
    pub(crate) fn rejoin_slot(
        &self,
        geometry: Geometry<'_>,
        point: Point,
        resource: Resource,
    ) -> Option<(PaneId, Option<Resource>)> {
        if !self.can_drag_pane() {
            return None;
        }
        let target = destination(
            &self.panes,
            geometry,
            point,
            self.panes.command(),
            resource,
            |tab| titlebar::drag_tab(&self.tabs, (&self.views, &self.pages), tab).map(|(id, _)| id),
        );
        if let Some(Destination::Insert { pane, before, .. }) = target {
            return Some((pane, before));
        }
        // The last tab can tear out of a workbench with no presented strip.
        (self.panes.selected().next().is_none()
            && point.y >= 0.0
            && point.y < height::STRIP
            && point.x >= self.workbench.viewport.x
            && point.x < self.workbench.viewport.max().x)
            .then(|| (self.panes.command(), None))
    }

    pub(crate) fn dragging_pane(&self) -> Option<PaneId> {
        self.tab_drag.as_ref().map(|drag| drag.source)
    }
    pub(crate) fn drag_scroll_pointer(&self) -> Option<Point> {
        let drag = self.tab_drag.as_ref()?;
        (drag.active && !drag.released && self.workbench.viewport.contains(drag.pointer))
            .then_some(drag.pointer)
    }

    fn can_drag_pane(&self) -> bool {
        !self.covered()
            && self.preview.is_none()
            && (self.in_satellite() || (self.palette.is_none() && !self.expansion.blocked()))
    }

    fn tab_drop_target(
        &self,
        geometry: Geometry<'_>,
        point: Point,
        drag: &TabDrag,
    ) -> Option<Destination> {
        destination(
            &self.panes,
            geometry,
            point,
            drag.source,
            drag.resource,
            |tab| titlebar::drag_tab(&self.tabs, (&self.views, &self.pages), tab).map(|(id, _)| id),
        )
    }

    pub(crate) fn pane_drag_input(&mut self, cx: &mut EventCx, target: Option<Id>, event: &Event) {
        if !self.can_drag_pane() || matches!(event, Event::Focus(false)) {
            self.tab_drag = None;
            return;
        }
        if matches!(event, Event::Key(key) if key.state == KeyState::Down && key.key == Key::Escape)
            && self.tab_drag.take().is_some()
        {
            self.restore_selected_focus();
            cx.handled();
            cx.request_frame();
            return;
        }
        match event {
            Event::Pointer(pointer)
                if pointer.kind == PointerKind::Down
                    && pointer.button.is_none_or(|button| button == Button::Left) =>
            {
                self.tab_drag = None;
                let Some(target) = target.and_then(|id| cx.geometry().get(id)) else {
                    return;
                };
                if target.role() != Role::Tab || target.in_float() {
                    return;
                }
                let found = self.panes.panes().iter().find_map(|pane| {
                    pane.tabs().iter().find_map(|resource| {
                        let (id, _) =
                            titlebar::drag_tab(&self.tabs, (&self.views, &self.pages), *resource)?;
                        (tab_node(pane.id(), id) == target.id()).then_some((pane.id(), *resource))
                    })
                });
                if let Some((source, resource)) = found {
                    self.tab_drag = Some(TabDrag {
                        source,
                        resource,
                        node: target.id(),
                        #[cfg(target_os = "macos")]
                        press: Point::new(pointer.position.0, pointer.position.1),
                        pointer: Point::new(pointer.position.0, pointer.position.1),
                        active: false,
                        released: false,
                        target: None,
                        caption: None,
                    });
                }
            }
            Event::Pointer(pointer) => {
                if let Some(mut drag) = self.tab_drag.take() {
                    if !drag.released {
                        drag.pointer = Point::new(pointer.position.0, pointer.position.1);
                        if pointer.kind == PointerKind::Up
                            && pointer.button.is_none_or(|button| button == Button::Left)
                        {
                            drag.target = self.tab_drop_target(cx.geometry(), drag.pointer, &drag);
                            drag.released = true;
                        }
                    }
                    self.tab_drag = Some(drag);
                }
            }
            Event::Scroll(scroll) => {
                if let Some(drag) = &mut self.tab_drag {
                    let point = Point::new(scroll.position.0, scroll.position.1);
                    if !drag.released && drag.pointer != point {
                        drag.pointer = point;
                        cx.request_frame();
                    }
                }
            }
            _ => {}
        }
    }

    pub(crate) fn apply_pane_drop(&mut self, ui: &mut Ui) {
        let Some(mut drag) = self.tab_drag.take() else {
            return;
        };
        if !self.can_drag_pane()
            || !self.resource_exists(drag.resource)
            || self.panes.placement(drag.resource) != Some(drag.source)
        {
            return;
        }
        let response = ui.response_full(drag.node);
        if let Some(native) = response.drag() {
            drag.active = true;
            if native.ended {
                #[cfg(target_os = "macos")]
                if drag.released && matches!(drag.resource, Resource::Session(_)) {
                    self.satellite_release = Some((drag.source, drag.resource));
                }
                if let Some(target) = drag
                    .target
                    .filter(|_| drag.released && !self.in_satellite())
                {
                    let changed = match target {
                        Destination::Append(pane) => self.panes.place(pane, drag.resource),
                        Destination::Insert { pane, before, .. } => {
                            self.panes.insert_tab(pane, drag.resource, before)
                        }
                        Destination::Split(split) => split
                            .apply(&mut self.panes, &self.workbench.layout, drag.resource)
                            .is_some(),
                    };
                    if changed {
                        self.tabs_changed();
                    }
                }
                self.restore_selected_focus();
                return;
            }
        } else if drag.active || !response.pressed() {
            return;
        }
        self.tab_drag = Some(drag);
    }

    pub(crate) fn paint_pane_drag(&mut self, cx: &mut PaintCx) {
        let Some(mut drag) = self.tab_drag.take() else {
            return;
        };
        if !self.resource_exists(drag.resource)
            || self.panes.placement(drag.resource) != Some(drag.source)
        {
            return;
        }
        if drag.active && self.can_drag_pane() {
            cx.frame().layer();
            let target = if drag.released {
                drag.target
            } else {
                self.tab_drop_target(cx.geometry(), drag.pointer, &drag)
            };
            if let Some((rect, clip)) =
                target.and_then(|target| self.drag_cue(cx, target, drag.resource))
            {
                let clip = rect.intersect(clip);
                if !clip.is_empty() {
                    let slot = cx.frame().slot(Slot::new(Point::default(), clip, 1.0));
                    cx.frame().over(
                        Instance::quad(rect, Paint::indexed(role::FILL_2))
                            .border(1.0, Paint::indexed(role::LINE_STRONG)),
                        slot,
                    );
                }
            }
            let label = match target {
                Some(Destination::Split(Split {
                    axis: Axis::Vertical,
                    side: Direction::Previous,
                    ..
                })) => Some("Split above"),
                Some(Destination::Split(Split {
                    axis: Axis::Vertical,
                    side: Direction::Next,
                    ..
                })) => Some("Split below"),
                _ => None,
            };
            self.paint_drag_caption(cx, &mut drag, label);
        }
        self.tab_drag = Some(drag);
    }

    fn drag_cue(
        &self,
        cx: &mut PaintCx,
        target: Destination,
        resource: Resource,
    ) -> Option<(Rect, Rect)> {
        match target {
            Destination::Insert { cue, clip, .. } => Some((cue, clip)),
            Destination::Append(pane) => {
                let node = cx.geometry().get(pane_node(pane))?;
                Some((body_rect(node.rect()), node.clip()))
            }
            Destination::Split(split) => {
                let viewport = self.workbench.viewport;
                let size = cx.frame().size();
                let scale = cx.scale().0;
                let snap = |value: f32| (value * scale).round() / scale;
                let rect = split.preview(
                    &self.panes,
                    &self.workbench.layout,
                    resource,
                    Size::new((snap(size.w) - viewport.x).max(0.0), snap(size.h)),
                    scale,
                )?;
                Some((self.workbench.translated(rect), viewport))
            }
        }
    }

    fn paint_drag_caption(&self, cx: &mut PaintCx, drag: &mut TabDrag, label: Option<&str>) {
        let Some((_, title)) =
            titlebar::drag_tab(&self.tabs, (&self.views, &self.pages), drag.resource)
        else {
            return;
        };
        let title = label.unwrap_or(title);
        let size = cx.frame().size();
        let width = 200.0_f32.min(size.w - 24.0);
        if width < 48.0 {
            return;
        }
        let style = self.styles.ui;
        let scale = cx.scale();
        if drag.caption.as_ref().is_none_or(|caption| {
            caption.title != title
                || caption.width.to_bits() != width.to_bits()
                || caption.style != style
                || caption.scale != scale
                || caption.chunk.is_stale(&self.cx.atlas)
        }) {
            let words = crate::text::ellipsize(
                &self.cx.shapes,
                &*self.cx.shaper,
                title,
                style,
                width - 24.0,
            );
            let shaped =
                self.cx
                    .shapes
                    .shape(&*self.cx.shaper, &words, &[crate::text::run(&words, style)]);
            let mut lines = Lines::default();
            shaped.wrap(None, &mut lines);
            let width = (shaped.width() + 24.0).min(width);
            let mut builder = ChunkBuilder::default();
            builder.back(
                Instance::quad(
                    Rect::new(0.0, 0.0, width, 28.0),
                    Paint::indexed(role::BG_RAISED),
                )
                .radius(6.0)
                .border(1.0, Paint::indexed(role::LINE)),
            );
            builder.text(
                Point::new(12.0, (28.0 - style.line_height) / 2.0),
                &shaped,
                &Arc::new(lines),
                &*self.cx.shaper,
                &self.cx.atlas,
                scale,
            );
            drag.caption = Some(Caption {
                title: title.to_owned(),
                width: 200.0_f32.min(size.w - 24.0),
                style,
                scale,
                chunk: builder.finish(Size::new(width, 28.0), &self.cx.arena),
            });
        }
        let caption = drag.caption.as_ref().expect("built caption");
        if caption.chunk.is_stale(&self.cx.atlas) {
            cx.request_frame();
            return;
        }
        let clip = Rect::new(0.0, 0.0, size.w, size.h);
        if clip.is_empty() {
            return;
        }
        let at = Point::new(
            (drag.pointer.x + 12.0).min((size.w - caption.chunk.size().w).max(0.0)),
            (drag.pointer.y + 12.0).min((size.h - 28.0).max(0.0)),
        );
        let slot = cx.frame().slot(Slot::new(at, clip, 1.0));
        cx.frame().layer();
        cx.frame().draw(&caption.chunk, slot);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_edges_choose_one_side_and_horizontal_wins_corner_ties() {
        let body = Rect::new(80.0, 40.0, 400.0, 200.0);
        for (point, expected) in [
            ((120.0, 60.0), Some((Axis::Horizontal, Direction::Previous))),
            ((440.0, 220.0), Some((Axis::Horizontal, Direction::Next))),
            ((120.0, 50.0), Some((Axis::Vertical, Direction::Previous))),
            ((440.0, 230.0), Some((Axis::Vertical, Direction::Next))),
            ((280.0, 140.0), None),
        ] {
            assert_eq!(split_edge(body, Point::new(point.0, point.1)), expected);
        }
    }
}
