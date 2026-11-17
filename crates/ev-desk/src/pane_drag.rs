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
use crate::panes::{Arrangement, Direction, PaneId, Resource};
use crate::theme::{height, role};

#[derive(Clone, Copy)]
enum Destination {
    Append(PaneId, bool),
    Split(PaneId, Direction),
}

pub(crate) struct TabDrag {
    source: PaneId,
    resource: Resource,
    node: Id,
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

fn tab_node(pane: PaneId, local: Id) -> Id {
    let mut scope = pane_scope(pane);
    for id in [
        Id::new("pane-root"),
        Id::new("tabs-bar"),
        Id::new("tabs"),
        local,
    ] {
        scope = Id::within(scope, id);
    }
    scope
}

fn destination(
    panes: &Arrangement,
    geometry: Geometry<'_>,
    point: Point,
    source: PaneId,
    resource: Resource,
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
                return (pane.id() != source).then_some(Destination::Append(pane.id(), true));
            }
            let fraction = (point.x - rect.x) / rect.w;
            let side = if fraction < 1.0 / 3.0 {
                Some(Direction::Previous)
            } else if fraction > 2.0 / 3.0 {
                Some(Direction::Next)
            } else {
                None
            };
            return if let Some(side) = side {
                (!(pane.tabs().len() == 1 && pane.tabs()[0] == resource))
                    .then_some(Destination::Split(pane.id(), side))
            } else {
                (pane.id() != source).then_some(Destination::Append(pane.id(), false))
            };
        }
        node = geometry.node(node.parent()?)?;
    }
}

impl Desk {
    pub(crate) fn dragging_pane(&self) -> Option<PaneId> {
        self.tab_drag.as_ref().map(|drag| drag.source)
    }
    fn can_drag_pane(&self) -> bool {
        !self.covered()
            && self.preview.is_none()
            && self.palette.is_none()
            && !self.expansion.blocked()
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
                        let (id, _) = titlebar::drag_tab(&self.tabs, &self.views, *resource)?;
                        (tab_node(pane.id(), id) == target.id()).then_some((pane.id(), *resource))
                    })
                });
                if let Some((source, resource)) = found {
                    self.tab_drag = Some(TabDrag {
                        source,
                        resource,
                        node: target.id(),
                        pointer: Point::new(pointer.position.0, pointer.position.1),
                        active: false,
                        released: false,
                        target: None,
                        caption: None,
                    });
                }
            }
            Event::Pointer(pointer) => {
                if let Some(drag) = &mut self.tab_drag {
                    if drag.released {
                        return;
                    }
                    drag.pointer = Point::new(pointer.position.0, pointer.position.1);
                    if pointer.kind == PointerKind::Up
                        && pointer.button.is_none_or(|button| button == Button::Left)
                    {
                        drag.target = destination(
                            &self.panes,
                            cx.geometry(),
                            drag.pointer,
                            drag.source,
                            drag.resource,
                        );
                        drag.released = true;
                    }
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
            || self.resource_owner(drag.resource).is_none()
            || self.panes.placement(drag.resource) != Some(drag.source)
        {
            return;
        }
        let response = ui.response_full(drag.node);
        if let Some(native) = response.drag() {
            drag.active = true;
            if native.ended {
                if let Some(target) = drag.target.filter(|_| drag.released) {
                    let pane = match target {
                        Destination::Append(pane, _) | Destination::Split(pane, _) => pane,
                    };
                    if self.panes.pane(pane).is_none() {
                        return;
                    }
                    for at in 0..self.panes.panes().len() {
                        let pane = self.panes.panes()[at].id();
                        if let Some(rect) = ui.geometry().rect(pane_node(pane)) {
                            self.panes.set_width(pane, rect.w);
                        }
                    }
                    match target {
                        Destination::Append(pane, _) => {
                            self.panes.place(pane, drag.resource);
                        }
                        Destination::Split(pane, side) => {
                            self.panes.split(pane, drag.resource, side);
                        }
                    }
                    self.tabs_changed();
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
        if self.resource_owner(drag.resource).is_none()
            || self.panes.placement(drag.resource) != Some(drag.source)
        {
            return;
        }
        if drag.active && self.can_drag_pane() {
            cx.frame().layer();
            if let Some(target) = destination(
                &self.panes,
                cx.geometry(),
                drag.pointer,
                drag.source,
                drag.resource,
            ) {
                let (pane, strip, side) = match target {
                    Destination::Append(pane, strip) => (pane, strip, None),
                    Destination::Split(pane, side) => (pane, false, Some(side)),
                };
                if let Some(node) = cx.geometry().get(pane_node(pane)) {
                    let mut rect = node.rect();
                    if strip {
                        rect.h = height::STRIP;
                    } else {
                        rect.y += height::STRIP;
                        rect.h = (rect.h - height::STRIP).max(0.0);
                    }
                    if let Some(side) = side {
                        rect.w /= 2.0;
                        if side == Direction::Next {
                            rect.x += rect.w;
                        }
                    }
                    let clip = rect.intersect(node.clip());
                    if !clip.is_empty() {
                        let slot = cx.frame().slot(Slot::new(Point::default(), clip, 1.0));
                        cx.frame().over(
                            Instance::quad(rect, Paint::indexed(role::FILL_2))
                                .border(1.0, Paint::indexed(role::LINE_STRONG)),
                            slot,
                        );
                    }
                }
            }
            self.paint_drag_caption(cx, &mut drag);
        }
        self.tab_drag = Some(drag);
    }

    fn paint_drag_caption(&self, cx: &mut PaintCx, drag: &mut TabDrag) {
        let Some((_, title)) = titlebar::drag_tab(&self.tabs, &self.views, drag.resource) else {
            return;
        };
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
