//! Window-owned pane geometry, scrolling and resize capture.

use ev_draw::color::Paint;
use ev_draw::frame::Slot;
use ev_draw::geom::{Point, Rect, Size};
use ev_draw::instance::Instance;
use ev_host::{Button, Cursor, Event, PointerKind, ScrollPhase, ScrollUnit};
use ev_live::SessionKey;
use ev_ui::{Align, Anchor, EventCx, Id, PaintCx, Role, Sizing, Style, Ui};
use rustc_hash::FxHashSet;

use crate::app::Desk;
use crate::chrome::controls::{IconButton, icon_button};
use crate::feed::copy::{FeedClipboard, FeedCopy};
use crate::icons::Icon;
use crate::pane_ops::{pane_node, pane_scope};
use crate::panes::{Arrangement, Axis, Divider, Layout, PaneId, Resource};
use crate::theme::{height, role, space};
use crate::views::Body;

pub(crate) const SCOPE: Id = Id::new("workbench");
pub(crate) const VIEWPORT: Id = Id::new("viewport");
const BAR: Id = Id::new("scrollbar");
const VERTICAL: Id = Id::new("vertical-viewport");
const VBAR: Id = Id::new("vertical-scrollbar");

fn scroll_id(axis: Axis) -> Id {
    match axis {
        Axis::Horizontal => VIEWPORT,
        Axis::Vertical => VERTICAL,
    }
}
fn bar_id(axis: Axis) -> Id {
    match axis {
        Axis::Horizontal => BAR,
        Axis::Vertical => VBAR,
    }
}
const GUTTER: f32 = 12.0;

pub(crate) fn viewport_node() -> Id {
    Id::within(SCOPE, VIEWPORT)
}
fn bar_node(axis: Axis) -> Id {
    Id::within(SCOPE, bar_id(axis))
}
fn divider(pane: PaneId) -> Id {
    Id::new("divider").with(pane.serial())
}
fn divider_node(pane: PaneId) -> Id {
    Id::within(Id::within(SCOPE, divider(pane)), Id::new("resize"))
}

/// One entry per presented list touched since the last build.
#[cfg(target_os = "macos")]
#[derive(Default)]
pub(crate) struct ListWheels {
    lists: Vec<u64>,
    /// A list exposes only a net offset. Never credit its pre-interrupt motion.
    blocked: usize,
}

#[cfg(target_os = "macos")]
impl ListWheels {
    fn record(&mut self, serial: u64) {
        if !self.lists.contains(&serial) {
            self.lists.push(serial);
        }
    }

    pub(crate) fn interrupt(&mut self) {
        self.blocked = self.lists.len();
    }

    pub(crate) fn eligible(&self, serial: u64) -> bool {
        self.lists[self.blocked..].contains(&serial)
    }

    pub(crate) fn clear(&mut self) {
        self.lists.clear();
        self.blocked = 0;
    }
}

#[derive(Default)]
pub(crate) struct Workbench {
    pub layout: Layout,
    layout_input: Option<(Size, f32, u64)>,
    layout_viewport: Size,
    pub visible: Vec<Resource>,
    #[cfg(target_os = "macos")]
    pub last_scroll: Option<(Resource, ev_host::Time)>,
    #[cfg(target_os = "macos")]
    pub list_wheels: ListWheels,
    #[cfg(target_os = "macos")]
    pub feed_wheels: FeedWheels,
    visible_resources: FxHashSet<Resource>,
    pub facts: Vec<SessionKey>,
    pub details: Vec<SessionKey>,
    pub viewport: Rect,
    scroll: [Scroll; 2],
    pub focused: Option<Resource>,
    focused_pane: Option<PaneId>,
    reveal: Option<PaneId>,
    keyboard_reveal: Option<(PaneId, Rect)>,
    command: Option<(PaneId, Option<Resource>)>,
    resize: Option<Divider>,
    transcript_widths: Vec<(u64, f32)>,
    pub(crate) transcript_releasing: bool,
    scroll_line: f32,
    pointer: Option<Point>,
}

/// How far wheels moved each session's feed since the last build.
#[cfg(target_os = "macos")]
#[derive(Default)]
pub(crate) struct FeedWheels {
    moved: Vec<(u64, f64)>,
    /// Feeds whose wheel came through a control on them, such as "Copy
    /// code". The toolkit applies those in the build.
    passed: Vec<u64>,
    interrupted: bool,
}

#[cfg(target_os = "macos")]
impl FeedWheels {
    pub(crate) fn moved(&mut self, serial: u64, by: f64) {
        self.moved.push((serial, by));
    }

    fn pass(&mut self, serial: u64) {
        self.passed.push(serial);
    }

    pub(crate) fn interrupt(&mut self) {
        self.moved.clear();
        self.interrupted = true;
    }

    /// Whether wheels moved the feed, which went `built` in this build.
    /// After an interrupt that may be a key's doing, so it does not count.
    pub(crate) fn scrolled(&self, serial: u64, built: f64) -> bool {
        let moved: f64 = self
            .moved
            .iter()
            .filter(|(feed, _)| *feed == serial)
            .map(|(_, by)| by)
            .sum();
        let passed = !self.interrupted && self.passed.contains(&serial);
        (moved + if passed { built } else { 0.0 }).abs() > 0.01
    }

    pub(crate) fn clear(&mut self) {
        self.moved.clear();
        self.passed.clear();
        self.interrupted = false;
    }
}

#[derive(Default)]
struct Scroll {
    offset: f32,
    pending: Option<f32>,
    drag: Option<(f32, bool)>,
    viewport: f32,
    content: f32,
}

impl Scroll {
    fn max(&self) -> f32 {
        (self.content - self.viewport).max(0.0)
    }
    fn overflow(&self) -> bool {
        self.max() > 0.01
    }
    fn intent(&mut self, offset: f32) {
        self.pending = Some(offset.clamp(0.0, self.max()));
    }
    fn thumb(&self, axis: Axis, rect: Rect) -> Rect {
        let track = (axis.extent(rect) - 16.0).max(0.0);
        let extent =
            (track * self.viewport / self.content.max(1.0)).clamp(32.0_f32.min(track), track);
        let main = axis.start(rect) + 8.0 + (track - extent) * self.offset / self.max().max(1.0);
        let cross = axis.cross().start(rect) + 2.0;
        axis.rect(main, cross, extent, 8.0)
    }
}

impl Workbench {
    pub(crate) fn invalidate_layout(&mut self) {
        self.layout_input = None;
    }

    fn layout_viewport(&mut self, panes: &Arrangement, size: Size, scale: f32) -> Size {
        let key = (size, scale, panes.layout_revision());
        if self.layout_input != Some(key) {
            self.layout_viewport = solve_viewport(panes, size, scale, &mut self.layout);
            self.layout_input = Some(key);
        }
        self.layout_viewport
    }

    pub(crate) fn is_visible(&self, resource: Resource) -> bool {
        self.visible_resources.contains(&resource)
    }

    /// `to` took the place of `from` after the frame was declared: this
    /// frame paints it there.
    pub(crate) fn hand_over(&mut self, from: Resource, to: Resource) {
        if self.visible_resources.remove(&from) {
            self.visible_resources.insert(to);
            for shown in &mut self.visible {
                if *shown == from {
                    *shown = to;
                }
            }
        }
    }

    pub(crate) fn reveal_command(&mut self, pane: PaneId) {
        self.reveal = Some(pane);
    }
    pub(crate) fn acknowledge_pointer(&mut self, pane: PaneId, resource: Option<Resource>) {
        self.command = Some((pane, resource));
        self.reveal = None;
    }
    fn origin(&self) -> Point {
        Point::new(
            self.viewport.x - self.scroll[0].offset,
            self.viewport.y - self.scroll[1].offset,
        )
    }
    pub(crate) fn transcript_width(&self, serial: u64) -> Option<f32> {
        self.transcript_widths
            .iter()
            .find_map(|&(id, width)| (id == serial).then_some(width))
    }

    pub(crate) fn finish_transcript_release(&mut self) {
        self.transcript_releasing = false;
        self.transcript_widths.clear();
    }

    pub(crate) fn hold_transcript_width(&mut self, serial: u64, width: Option<f32>) -> Option<f32> {
        let held = self.transcript_width(serial);
        if held.is_none()
            && self
                .resize
                .is_some_and(|drag| drag.key.axis == Axis::Horizontal)
            && let Some(width) = width
        {
            self.transcript_widths.push((serial, width));
            return Some(width);
        }
        held
    }

    pub(crate) fn pane_rect(&self, id: PaneId) -> Option<Rect> {
        self.layout.pane(id).map(|rect| self.translated(rect))
    }
    pub(crate) fn translated(&self, rect: Rect) -> Rect {
        let origin = self.origin();
        Rect::new(rect.x + origin.x, rect.y + origin.y, rect.w, rect.h)
    }
}

pub(crate) fn solve_viewport(
    panes: &Arrangement,
    size: Size,
    scale: f32,
    layout: &mut Layout,
) -> Size {
    let mut viewport = size;
    let gutter = (GUTTER * scale).round() / scale;
    loop {
        panes.layout(viewport, scale, layout);
        let next = Size::new(
            if layout.size.h > viewport.h + 0.01 {
                (size.w - gutter).max(0.0)
            } else {
                viewport.w
            },
            if layout.size.w > viewport.w + 0.01 {
                (size.h - gutter).max(0.0)
            } else {
                viewport.h
            },
        );
        if next == viewport {
            return viewport;
        }
        viewport = next;
    }
}

impl Desk {
    #[allow(clippy::too_many_lines)] // solve, reveal, then publish visibility from the same layout
    pub(crate) fn prepare_workbench(&mut self, ui: &mut Ui) {
        self.workbench.scroll_line = ui.theme().scroll_line;
        self.workbench.pointer = ui.input().pointer;
        ui.scope(Id::new("root"), |ui| {
            ui.scope(Id::new("body"), |ui| self.resize_sidebar(ui));
        });
        let now = ui.focused();
        if now != self.focused.at && self.follow_focus(ui.geometry(), now) {
            self.workbench.reveal = Some(self.panes.command());
        }
        self.workbench.focused = self.resource_in(ui.geometry(), now);
        self.workbench.focused_pane = self.pane_in(ui.geometry(), now);
        self.resize_panes(ui);
        let scale = ui.input().scale.0;
        let snap = |value: f32| (value * scale).round() / scale;
        let left = if self.sidebar_open {
            snap(self.sidebar_width)
        } else {
            0.0
        };
        let width = (snap(ui.input().size.w) - left).max(0.0);
        let height = snap(ui.input().size.h);
        let viewport = self
            .workbench
            .layout_viewport(&self.panes, Size::new(width, height), scale);
        let command = (self.panes.command(), self.command_resource());
        if self.workbench.command != Some(command)
            || viewport.w < self.workbench.viewport.w
            || viewport.h < self.workbench.viewport.h
        {
            self.workbench.reveal = Some(command.0);
        }
        self.workbench.command = Some(command);
        self.workbench.viewport = Rect::new(left, 0.0, viewport.w, viewport.h);
        let reveal = self
            .workbench
            .reveal
            .take()
            .and_then(|pane| self.workbench.layout.pane(pane));
        let keyboard = self
            .workbench
            .keyboard_reveal
            .take()
            .and_then(|(pane, field)| Some((self.workbench.layout.pane(pane)?, field)));
        ui.absolute_scope(SCOPE, |ui| {
            for axis in Axis::BOTH {
                let id = scroll_id(axis);
                let scroll = &mut self.workbench.scroll[axis.index()];
                scroll.viewport = axis.along(viewport);
                scroll.content = axis.along(self.workbench.layout.size);
                let mut offset = scroll
                    .pending
                    .take()
                    .unwrap_or_else(|| ui.scroll_offset_of(id));
                if let Some((pane, field)) = keyboard {
                    // A tall (or wide) pane can't be fully revealed. Keep the
                    // focused control in view instead of jumping to the strip.
                    let rect = if axis.extent(pane) > scroll.viewport {
                        field
                    } else {
                        pane
                    };
                    let start = axis.start(rect);
                    let end = start + axis.extent(rect);
                    if start < offset {
                        offset = start;
                    } else if end > offset + scroll.viewport && axis.extent(rect) <= scroll.viewport
                    {
                        offset = end - scroll.viewport;
                    }
                } else if let Some(rect) = reveal {
                    let start = axis.start(rect);
                    let extent = axis.extent(rect);
                    // Oversize panes reveal their leading edge, including the tab strip.
                    if start < offset || extent > scroll.viewport {
                        offset = start;
                    } else if start + extent > offset + scroll.viewport {
                        offset = start + extent - scroll.viewport;
                    }
                }
                scroll.offset = snap(offset.clamp(0.0, scroll.max()));
                ui.set_scroll_offset(id, scroll.offset);
            }
        });
        self.workbench.visible.clear();
        self.workbench.visible_resources.clear();
        self.workbench.facts.clear();
        self.workbench.details.clear();
        if !self.covered() {
            for pane in self.panes.panes() {
                if self
                    .workbench
                    .pane_rect(pane.id())
                    .is_some_and(|rect| !rect.intersect(self.workbench.viewport).is_empty())
                    && let Some(resource) = pane.selected()
                {
                    self.workbench.visible.push(resource);
                    self.workbench.visible_resources.insert(resource);
                    if let Resource::View(serial) = resource
                        && let Some(view) = self.views.get(serial)
                    {
                        let owner = match &view.body {
                            Body::Details => {
                                self.workbench.details.push(view.owner.clone());
                                Some(&view.owner)
                            }
                            Body::Files(files) => Some(&files.session),
                            _ => None,
                        };
                        if let Some(owner) = owner
                            && !self.workbench.facts.contains(owner)
                        {
                            self.workbench.facts.push(owner.clone());
                        }
                    }
                }
            }
        }
        self.sync_watches();
    }

    pub(crate) fn workbench_input(&mut self, cx: &mut EventCx, target: Option<Id>, event: &Event) {
        if self.covered() || self.expansion.blocked() {
            return;
        }
        if matches!(event, Event::Key(_) | Event::Text(..))
            && let Some(pane) = self.presented_pane(cx, target)
            && let Some(field) = target.and_then(|id| cx.geometry().rect(id))
        {
            let origin = self.workbench.origin();
            self.workbench.keyboard_reveal = Some((
                pane,
                Rect::new(field.x - origin.x, field.y - origin.y, field.w, field.h),
            ));
        }
        if let Event::Pointer(pointer) = event {
            let old = self.workbench.pointer;
            self.workbench.pointer = (pointer.kind != PointerKind::Left)
                .then_some(Point::new(pointer.position.0, pointer.position.1));
            for axis in Axis::BOTH {
                let Some(rect) = cx.geometry().rect(bar_node(axis)) else {
                    continue;
                };
                let scroll = &mut self.workbench.scroll[axis.index()];
                let thumb = scroll.thumb(axis, rect);
                let point = self.workbench.pointer;
                if old.is_some_and(|point| thumb.contains(point))
                    != point.is_some_and(|point| thumb.contains(point))
                {
                    cx.request_frame();
                }
                if pointer.kind == PointerKind::Down
                    && pointer.button.is_none_or(|button| button == Button::Left)
                    && target == Some(bar_node(axis))
                    && scroll.overflow()
                    && let Some(point) = point
                {
                    let at = axis.position(point);
                    let start = axis.start(thumb);
                    let inside = at >= start && at <= start + axis.extent(thumb);
                    scroll.drag = Some((scroll.offset, inside));
                    if !inside {
                        let step = if at < start {
                            -scroll.viewport
                        } else {
                            scroll.viewport
                        };
                        scroll.intent(scroll.offset + step);
                        cx.request_frame();
                    }
                }
            }
            if target == Some(Id::within(SCOPE, Id::new("leading")))
                && pointer.kind == PointerKind::Down
                && pointer.button.is_none_or(|button| button == Button::Left)
            {
                Self::press_on_bar(cx, pointer);
                cx.handled();
                return;
            }
        }
        self.workbench_wheel(cx, event);
    }

    fn workbench_wheel(&mut self, cx: &mut EventCx, event: &Event) {
        let Event::Scroll(scroll) = event else { return };
        if matches!(scroll.phase, ScrollPhase::MayBegin | ScrollPhase::Cancelled) {
            return;
        }
        let point = Point::new(scroll.position.0, scroll.position.1);
        let geometry = cx.geometry();
        let Some(wheel) = geometry.wheel_target(point) else {
            return;
        };
        if wheel.in_float() {
            return;
        }
        let target = wheel.id();
        let pane = self.presented_pane(cx, Some(target));
        let resource = self.presented_resource(cx, Some(target));
        let view = match resource {
            Some(Resource::View(serial)) => self.views.get(serial),
            _ => None,
        };
        if view.is_some_and(|view| matches!(view.body, Body::File(_) | Body::Terminal(_))) {
            return;
        }
        if let Some(pane) = pane
            && let Some(rect) = geometry.rect(pane_node(pane))
            && point.y < rect.y + height::STRIP
        {
            return;
        }
        let vertical = Id::within(SCOPE, VERTICAL);
        let on_bench = [
            viewport_node(),
            vertical,
            bar_node(Axis::Horizontal),
            bar_node(Axis::Vertical),
        ]
        .contains(&target);
        if pane.is_none() && !on_bench {
            return;
        }
        let (dx, dy) = scroll.delta;
        let bench_wheel = if dx.abs() > dy.abs() {
            Some((Axis::Horizontal, dx))
        } else if on_bench {
            Some((Axis::Vertical, dy))
        } else {
            None
        };
        // Never let the generic scroller map vertical wheel input into x.
        if on_bench {
            cx.handled_preserving_press();
        }
        if let Some((axis, delta)) = bench_wheel
            && delta.is_finite()
            && delta != 0.0
            && self.workbench.scroll[axis.index()].overflow()
        {
            let state = &mut self.workbench.scroll[axis.index()];
            let unit = if scroll.unit == ScrollUnit::Lines {
                self.workbench.scroll_line
            } else {
                1.0
            };
            let offset = state.pending.unwrap_or(state.offset);
            state.intent(offset - delta * unit);
            cx.handled_preserving_press();
            if state.pending != Some(offset) {
                cx.request_frame();
            }
        } else {
            #[cfg(target_os = "macos")]
            if let Some(view) = view
                && let Body::Transcript(page) = &view.body
                && page.list_scroller == Some(target)
                && dy.is_finite()
                && dy != 0.0
            {
                self.workbench.list_wheels.record(view.serial);
            }
            // a wheel straight on the feed never gets here
            #[cfg(target_os = "macos")]
            if let Some(Resource::Session(serial)) = resource
                && self
                    .tabs
                    .iter()
                    .any(|tab| tab.serial == serial && tab.data.presented_node == Some(target))
            {
                self.workbench.feed_wheels.pass(serial);
            }
        }
    }

    pub(crate) fn declare_panes(&mut self, ui: &mut Ui) {
        self.dismiss_link_menu(ui);
        let mut clipboard = FeedClipboard::default();
        ui.absolute_scope(SCOPE, |ui| {
            let viewport = self.workbench.viewport;
            let size = self.workbench.layout.size;
            ui.container(
                Id::new("pane-and-track"),
                &Style::row().size(Sizing::GROW, Sizing::Fixed(viewport.h)),
                |ui| {
                    ui.absolute_scope(SCOPE, |ui| {
                        ui.scroll(
                            VIEWPORT,
                            &Style::row()
                                .size(Sizing::Fixed(viewport.w), Sizing::Fixed(viewport.h)),
                            |ui| {
                                ui.absolute_scope(SCOPE, |ui| {
                                    let vertical = Style::column()
                                        .size(Sizing::Fixed(size.w), Sizing::Fixed(viewport.h));
                                    ui.scroll(VERTICAL, &vertical, |ui| {
                                        if !self.workbench.layout.cells.is_empty() {
                                            self.declare_cell(ui, 0, &mut clipboard);
                                        }
                                    });
                                });
                            },
                        );
                        if self.workbench.scroll[1].overflow() {
                            ui.drag_handle(
                                VBAR,
                                &Style::column()
                                    .size(Sizing::Fixed(GUTTER), Sizing::GROW)
                                    .cursor(Cursor::Arrow),
                            );
                        }
                    });
                },
            );
            if self.workbench.scroll[0].overflow() {
                ui.drag_handle(
                    BAR,
                    &Style::row()
                        .size(Sizing::Fixed(viewport.w), Sizing::Fixed(GUTTER))
                        .cursor(Cursor::Arrow),
                );
            }
        });
        self.take_feed_copy(ui, clipboard);
    }

    pub(crate) fn take_feed_copy(&mut self, ui: &mut Ui, mut clipboard: FeedClipboard) {
        if let Some((order, text)) = self.declare_link_menu(ui) {
            clipboard.offer(order, FeedCopy::Text(text));
        }
        match clipboard.latest() {
            Some((order, FeedCopy::Text(text))) => {
                ui.clipboard_set_at(&text, order);
            }
            Some((order, FeedCopy::Shell { key, row })) => {
                if let Some(request) = ui.clipboard_request_at(order) {
                    self.request_shell_copy(&key, row, request);
                }
            }
            None => {}
        }
    }

    fn declare_cell(&mut self, ui: &mut Ui, index: usize, clipboard: &mut FeedClipboard) {
        let cell = self.workbench.layout.cells[index];
        let width = Sizing::Fixed(cell.rect.w);
        let height = Sizing::Fixed(cell.rect.h);
        if let Some(axis) = cell.axis {
            let style = match axis {
                Axis::Horizontal => Style::row(),
                Axis::Vertical => Style::column(),
            }
            .size(width, height);
            ui.container(
                Id::new("split")
                    .with(cell.first.serial())
                    .with(cell.last.serial()),
                &style,
                |ui| {
                    let mut next = index + 1;
                    while next < cell.end {
                        self.declare_cell(ui, next, clipboard);
                        next = self.workbench.layout.cells[next].end;
                    }
                },
            );
            return;
        }
        let id = cell.first;
        // the sidebar can change placement after prepare: use identities, not indices
        let Some(pane) = self.panes.pane(id) else {
            ui.spacer(width, height);
            return;
        };
        let selected = pane.selected();
        let visible = selected.is_some_and(|resource| self.workbench.is_visible(resource));
        let focused = selected.is_some() && selected == self.workbench.focused;
        let source = self.dragging_pane() == Some(id);
        let header_focus = self.workbench.focused_pane == Some(id);
        if !(visible || focused || source || header_focus) {
            ui.spacer(width, height);
            return;
        }
        ui.absolute_scope(pane_scope(id), |ui| {
            let style = Style::column().size(width, height).clip();
            ui.control(Id::new("pane-root"), Role::None, "", &style, |ui, _| {
                if visible || source || header_focus {
                    self.pane_strip(ui, id, index == 0, cell.rect.w);
                } else {
                    ui.spacer(Sizing::GROW, Sizing::Fixed(height::STRIP));
                }
                if let Some(resource) = selected.filter(|_| visible || focused) {
                    ui.with_presentation_visible(visible, |ui| {
                        let pane_height = (cell.rect.h - height::STRIP).max(0.0);
                        let command = self.panes.command() == id;
                        let mut declare = |ui: &mut Ui| {
                            self.resource_page(ui, resource, cell.rect.w, pane_height, clipboard);
                        };
                        if command {
                            declare(ui);
                        } else {
                            ui.without_focus_requests(declare);
                        }
                    });
                }
            });
        });
    }

    fn resize_panes(&mut self, ui: &mut Ui) {
        if self.covered() || self.expansion.blocked() {
            self.workbench.resize = None;
            self.workbench.finish_transcript_release();
            for scroll in &mut self.workbench.scroll {
                scroll.drag = None;
            }
            return;
        }
        for axis in Axis::BOTH {
            let scroll = &mut self.workbench.scroll[axis.index()];
            if let Some((offset, thumb)) = scroll.drag {
                let response = ui.response_full(bar_node(axis));
                if let Some(drag) = response.drag() {
                    if thumb && let Some(rect) = response.rect() {
                        let travel =
                            (axis.extent(rect) - 16.0 - axis.extent(scroll.thumb(axis, rect)))
                                .max(1.0);
                        scroll.intent(
                            offset
                                + (axis.position(drag.current) - axis.position(drag.start))
                                    * scroll.max()
                                    / travel,
                        );
                    }
                    if drag.ended {
                        scroll.drag = None;
                    }
                } else if !response.pressed() {
                    scroll.drag = None;
                }
            }
        }
        let mut active = false;
        for &divider in &self.workbench.layout.dividers {
            let Some(drag) = ui.response_full(divider_node(divider.key.before)).drag() else {
                continue;
            };
            let resize = if let Some(resize) = self.workbench.resize {
                if resize.key != divider.key {
                    break;
                }
                resize
            } else {
                if !self.panes.freeze(&self.workbench.layout) {
                    break;
                }
                self.workbench.finish_transcript_release();
                if divider.key.axis == Axis::Horizontal && !drag.ended {
                    // keep the last painted transcript widths while the pane clips move.
                    for &resource in &self.workbench.visible {
                        if let Resource::Session(serial) = resource
                            && let Some(index) = self.tabs.find_serial(serial)
                            && let Some(tab) = self.tabs.get_mut(index)
                        {
                            let width = tab.data.view().surface().shown_viewport().w;
                            if width > 0.0 {
                                self.workbench.transcript_widths.push((serial, width));
                            }
                        }
                    }
                }
                divider
            };
            let axis = resize.key.axis;
            if self.panes.resize(
                resize,
                axis.position(drag.current) - axis.position(drag.start),
            ) {
                active = !drag.ended;
                if drag.ended && !self.workbench.transcript_widths.is_empty() {
                    self.workbench.transcript_releasing = true;
                }
                self.workbench.resize = Some(resize);
            }
            break;
        }
        if !active && self.workbench.resize.take().is_some() {
            if !self.workbench.transcript_releasing {
                self.workbench.finish_transcript_release();
            }
            self.tabs_dirty = true;
        }
    }

    pub(crate) fn declare_workbench_chrome(&mut self, ui: &mut Ui) {
        ui.absolute_scope(SCOPE, |ui| {
            for split in &self.workbench.layout.dividers {
                let axis = split.key.axis;
                let line = self.workbench.translated(split.line);
                let origin = Point::new(line.x, line.y);
                let rect = axis.rect(
                    axis.position(origin) - 3.0,
                    axis.cross().position(origin),
                    6.0,
                    axis.cross().extent(line),
                );
                if rect.intersect(self.workbench.viewport).is_empty() {
                    continue;
                }
                let style = Style::column()
                    .size(Sizing::Fixed(rect.w), Sizing::Fixed(rect.h))
                    .cursor(match axis {
                        Axis::Horizontal => Cursor::ResizeHorizontal,
                        Axis::Vertical => Cursor::ResizeVertical,
                    });
                ui.floating_clipped(
                    divider(split.key.before),
                    Anchor::Point(Point::new(rect.x, rect.y)),
                    VIEWPORT,
                    &style,
                    |ui| {
                        ui.drag_handle(Id::new("resize"), &Style::column().grow());
                    },
                );
            }
        });
    }

    pub(crate) fn leading_workbench_chrome(&mut self, ui: &mut Ui) {
        if self.sidebar_open || self.local.is_some() {
            return;
        }
        ui.absolute_scope(SCOPE, |ui| {
            let id = Id::new("leading");
            let float = ui.scoped(id);
            let style = Style::row()
                .size(
                    Sizing::Fixed(crate::chrome::toolbar::LIGHTS + height::CONTROL + space::S8),
                    Sizing::Fixed(height::STRIP),
                )
                .align(Align::Start, Align::Center)
                .fill(Paint::indexed(role::BG_SIDE));
            let mut toggle = false;
            ui.floating(id, Anchor::Point(Point::default()), &style, |ui| {
                ui.spacer(
                    Sizing::Fixed(crate::chrome::toolbar::LIGHTS),
                    Sizing::Fixed(1.0),
                );
                toggle = icon_button(
                    ui,
                    self.float_marks.marks(),
                    Id::new("sidebar-toggle"),
                    "Toggle Sidebar",
                    Icon::PanelLeft,
                    IconButton::CONTROL,
                );
                ui.spacer(Sizing::Fixed(space::S8), Sizing::Fixed(1.0));
            });
            self.float_marks.seal(float);
            if toggle {
                self.actions
                    .push(crate::chrome::titlebar::TabAction::ToggleSidebar);
            }
        });
    }

    pub(crate) fn paint_workbench(&mut self, cx: &mut PaintCx) {
        if self.covered() {
            return;
        }
        for divider in &self.workbench.layout.dividers {
            let axis = divider.key.axis;
            let id = divider_node(divider.key.before);
            if let Some(node) = cx.geometry().get(id) {
                let rect = node.rect();
                let clip = rect.intersect(node.clip());
                if !clip.is_empty() {
                    let slot = cx.frame().slot(Slot::new(Point::default(), clip, 1.0));
                    let active = self
                        .workbench
                        .resize
                        .as_ref()
                        .is_some_and(|resize| resize.key == divider.key)
                        || self
                            .workbench
                            .pointer
                            .is_some_and(|point| rect.contains(point));
                    cx.frame().over(
                        Instance::quad(
                            axis.rect(
                                axis.start(rect) + 2.5,
                                axis.cross().start(rect),
                                1.0,
                                axis.cross().extent(rect),
                            ),
                            Paint::indexed(if active {
                                role::LINE_STRONG
                            } else {
                                role::LINE
                            }),
                        ),
                        slot,
                    );
                }
            }
        }
        for axis in Axis::BOTH {
            let scroll = &self.workbench.scroll[axis.index()];
            let id = bar_node(axis);
            let Some(rect) = cx.rect(id).filter(|_| scroll.overflow()) else {
                continue;
            };
            let clip = rect.intersect(cx.clip(id).unwrap_or_default());
            if clip.is_empty() {
                continue;
            }
            let slot = cx.frame().slot(Slot::new(Point::default(), clip, 1.0));
            cx.frame()
                .mid(Instance::quad(rect, Paint::indexed(role::BG)), slot);
            cx.frame().mid(
                Instance::quad(
                    axis.rect(
                        axis.start(rect) + 8.0,
                        axis.cross().start(rect) + 2.0,
                        (axis.extent(rect) - 16.0).max(0.0),
                        8.0,
                    ),
                    Paint::indexed(role::FILL_1),
                )
                .radius(4.0),
                slot,
            );
            let thumb = scroll.thumb(axis, rect);
            let active = scroll.drag.is_some()
                || self
                    .workbench
                    .pointer
                    .is_some_and(|point| thumb.contains(point));
            cx.frame().over(
                Instance::quad(
                    thumb,
                    Paint::indexed(if active { role::TEXT_2 } else { role::TEXT_3 }),
                )
                .radius(4.0),
                slot,
            );
        }
    }
}
