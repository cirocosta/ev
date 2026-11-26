//! Window-owned pane geometry, horizontal scrolling and resize capture.

use ev_draw::color::Paint;
use ev_draw::frame::Slot;
use ev_draw::geom::{Point, Rect};
use ev_draw::instance::Instance;
use ev_host::{Button, Cursor, Event, PointerKind, ScrollPhase, ScrollUnit};
use ev_live::SessionKey;
use ev_ui::{Align, Anchor, EventCx, Id, PaintCx, Role, Sizing, Style, Ui};

use crate::app::Desk;
use crate::chrome::controls::{IconButton, icon_button};
use crate::feed::copy::{FeedClipboard, FeedCopy};
use crate::icons::Icon;
use crate::pane_ops::{pane_node, pane_scope};
use crate::panes::{MAX_WIDTH, MIN_WIDTH, PaneId, Resource};
use crate::theme::{height, role, space};
use crate::views::Body;

pub(crate) const SCOPE: Id = Id::new("workbench");
pub(crate) const VIEWPORT: Id = Id::new("viewport");
const BAR: Id = Id::new("scrollbar");
const GUTTER: f32 = 12.0;

pub(crate) fn viewport_node() -> Id {
    Id::within(SCOPE, VIEWPORT)
}
fn bar_node() -> Id {
    Id::within(SCOPE, BAR)
}
fn divider(pane: PaneId) -> Id {
    Id::new("divider").with(pane.serial())
}
fn divider_node(pane: PaneId) -> Id {
    Id::within(Id::within(SCOPE, divider(pane)), Id::new("resize"))
}

#[derive(Default)]
pub(crate) struct Workbench {
    pub widths: Vec<f32>,
    pub visible: Vec<Resource>,
    pub facts: Vec<SessionKey>,
    pub details: Vec<SessionKey>,
    pub viewport: Rect,
    pub content: f32,
    pub offset: f32,
    pub overflow: bool,
    pub focused: Option<Resource>,
    focused_pane: Option<PaneId>,
    pending: Option<f32>,
    reveal: Option<PaneId>,
    command: Option<(PaneId, Option<Resource>)>,
    resize: Option<Resize>,
    scroll_drag: Option<(f32, bool)>,
    scroll_line: f32,
    pointer: Option<Point>,
}

struct Resize {
    left: PaneId,
    right: PaneId,
    width: f32,
    total: f32,
}

impl Workbench {
    pub(crate) fn reveal_command(&mut self, pane: PaneId) {
        self.reveal = Some(pane);
    }
    pub(crate) fn acknowledge_pointer(&mut self, pane: PaneId, resource: Option<Resource>) {
        self.command = Some((pane, resource));
        self.reveal = None;
    }
    fn max(&self) -> f32 {
        (self.content - self.viewport.w).max(0.0)
    }
    fn intent(&mut self, offset: f32) {
        self.pending = Some(offset.clamp(0.0, self.max()));
    }
    fn thumb(&self, rect: Rect) -> Rect {
        let track = (rect.w - 16.0).max(0.0);
        let width = (track * self.viewport.w / self.content.max(1.0))
            .max(32.0)
            .min(track);
        let x = rect.x + 8.0 + (track - width) * self.offset / self.max().max(1.0);
        Rect::new(x, rect.y + 2.0, width, 8.0)
    }
}

impl Desk {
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
        let command = (self.panes.command(), self.command_resource());
        if self.workbench.command != Some(command) || width < self.workbench.viewport.w {
            self.workbench.reveal = Some(command.0);
        }
        self.workbench.command = Some(command);
        self.workbench.content = self.panes.widths(width, &mut self.workbench.widths);
        self.workbench.overflow =
            self.panes.panes().len() > 1 && self.workbench.content > width + 0.01;
        let height =
            (snap(ui.input().size.h) - if self.workbench.overflow { GUTTER } else { 0.0 }).max(0.0);
        self.workbench.viewport = Rect::new(left, 0.0, width, height);
        ui.absolute_scope(SCOPE, |ui| {
            let mut offset = self
                .workbench
                .pending
                .take()
                .unwrap_or_else(|| ui.scroll_offset_of(VIEWPORT));
            if let Some(pane) = self.workbench.reveal.take() {
                let mut x = 0.0;
                for (column, width) in self.panes.panes().iter().zip(&self.workbench.widths) {
                    if column.id() == pane {
                        if x < offset {
                            offset = x;
                        } else if x + width > offset + self.workbench.viewport.w {
                            offset = x + width - self.workbench.viewport.w;
                        }
                        break;
                    }
                    x += width;
                }
            }
            offset = snap(offset.clamp(0.0, self.workbench.max()));
            self.workbench.offset = offset;
            ui.set_scroll_offset(VIEWPORT, offset);
        });
        self.workbench.visible.clear();
        self.workbench.facts.clear();
        self.workbench.details.clear();
        if !self.covered() {
            let mut x = self.workbench.viewport.x - self.workbench.offset;
            for (pane, width) in self.panes.panes().iter().zip(&self.workbench.widths) {
                let edge = snap(x + width);
                let rect = Rect::new(snap(x), 0.0, edge - snap(x), height);
                if !rect.intersect(self.workbench.viewport).is_empty()
                    && let Some(resource) = pane.selected()
                {
                    self.workbench.visible.push(resource);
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
                x += width;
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
        {
            self.workbench.reveal = Some(pane);
        }
        if let Event::Pointer(pointer) = event {
            let old = self.workbench.pointer;
            self.workbench.pointer = (pointer.kind != PointerKind::Left)
                .then_some(Point::new(pointer.position.0, pointer.position.1));
            if let Some(rect) = cx.geometry().rect(bar_node()) {
                let thumb = self.workbench.thumb(rect);
                if old.is_some_and(|point| thumb.contains(point))
                    != self
                        .workbench
                        .pointer
                        .is_some_and(|point| thumb.contains(point))
                {
                    cx.request_frame();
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
            if pointer.kind == PointerKind::Down
                && pointer.button.is_none_or(|button| button == Button::Left)
                && target == Some(bar_node())
                && self.workbench.overflow
                && let Some(rect) = cx.geometry().rect(bar_node())
            {
                let thumb = self.workbench.thumb(rect);
                let inside =
                    pointer.position.0 >= thumb.x && pointer.position.0 <= thumb.x + thumb.w;
                self.workbench.scroll_drag = Some((self.workbench.offset, inside));
                if !inside {
                    let step = if pointer.position.0 < thumb.x {
                        -self.workbench.viewport.w
                    } else {
                        self.workbench.viewport.w
                    };
                    self.workbench.intent(self.workbench.offset + step);
                    cx.request_frame();
                }
            }
        }
        self.workbench_wheel(cx, event);
    }

    fn workbench_wheel(&mut self, cx: &mut EventCx, event: &Event) {
        let Event::Scroll(scroll) = event else { return };
        if !self.workbench.overflow
            || matches!(scroll.phase, ScrollPhase::MayBegin | ScrollPhase::Cancelled)
        {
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
        let pane = self.presented_pane(cx, Some(wheel.id()));
        if let Some(resource) = self.presented_resource(cx, Some(wheel.id()))
            && let Resource::View(serial) = resource
            && self
                .views
                .get(serial)
                .is_some_and(|view| matches!(view.body, Body::File(_) | Body::Terminal(_)))
        {
            return;
        }
        if let Some(pane) = pane
            && let Some(rect) = geometry.rect(pane_node(pane))
            && point.y < rect.y + height::STRIP
        {
            return;
        }
        if pane.is_none() && wheel.id() != viewport_node() && wheel.id() != bar_node() {
            return;
        }
        let (dx, dy) = scroll.delta;
        if dx.is_finite() && dx != 0.0 && dx.abs() > dy.abs() {
            let unit = if scroll.unit == ScrollUnit::Lines {
                self.workbench.scroll_line
            } else {
                1.0
            };
            let offset = self.workbench.pending.unwrap_or(self.workbench.offset);
            self.workbench.intent(offset - dx * unit);
            cx.handled_preserving_press();
            if self.workbench.pending != Some(offset) {
                cx.request_frame();
            }
        } else if wheel.id() == viewport_node() || wheel.id() == bar_node() {
            cx.handled_preserving_press();
        }
    }

    pub(crate) fn declare_panes(&mut self, ui: &mut Ui) {
        let mut clipboard = FeedClipboard::default();
        ui.absolute_scope(SCOPE, |ui| {
            ui.scroll(VIEWPORT, &Style::row().grow(), |ui| {
                let mut blank = 0.0;
                // a sidebar action may have changed the column count
                // since preparation. new panes get widths next frame.
                for at in 0..self.workbench.widths.len() {
                    let Some(pane) = self.panes.panes().get(at) else {
                        break;
                    };
                    let id = pane.id();
                    let selected = pane.selected();
                    let width = self.workbench.widths[at];
                    let visible =
                        selected.is_some_and(|resource| self.workbench.visible.contains(&resource));
                    let focused = selected.is_some() && selected == self.workbench.focused;
                    let source = self.dragging_pane() == Some(id);
                    let header_focus = self.workbench.focused_pane == Some(id);
                    if !(visible || focused || source || header_focus) {
                        blank += width;
                        continue;
                    }
                    if blank > 0.0 {
                        ui.spacer(Sizing::Fixed(blank), Sizing::GROW);
                        blank = 0.0;
                    }
                    ui.absolute_scope(pane_scope(id), |ui| {
                        let style = Style::column()
                            .size(Sizing::Fixed(width), Sizing::GROW)
                            .clip();
                        ui.control(Id::new("pane-root"), Role::None, "", &style, |ui, _| {
                            if visible || source || header_focus {
                                self.pane_strip(ui, id, at == 0);
                            } else {
                                ui.spacer(Sizing::GROW, Sizing::Fixed(height::STRIP));
                            }
                            if let Some(resource) = selected.filter(|_| visible || focused) {
                                ui.with_presentation_visible(visible, |ui| {
                                    let pane_height =
                                        (self.workbench.viewport.h - height::STRIP).max(0.0);
                                    let command = self.panes.command() == id;
                                    let mut declare = |ui: &mut Ui| {
                                        self.resource_page(
                                            ui,
                                            resource,
                                            width,
                                            pane_height,
                                            &mut clipboard,
                                        );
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
                if blank > 0.0 {
                    ui.spacer(Sizing::Fixed(blank), Sizing::GROW);
                }
            });
        });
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
        if self.workbench.overflow {
            ui.absolute_scope(SCOPE, |ui| {
                ui.drag_handle(
                    BAR,
                    &Style::row()
                        .size(Sizing::GROW, Sizing::Fixed(GUTTER))
                        .cursor(Cursor::Arrow),
                );
            });
        }
    }

    fn resize_panes(&mut self, ui: &mut Ui) {
        if self.covered() || self.expansion.blocked() {
            self.workbench.resize = None;
            return;
        }
        if let Some((offset, thumb)) = self.workbench.scroll_drag {
            let response = ui.response_full(bar_node());
            if let Some(drag) = response.drag() {
                if thumb && let Some(rect) = response.rect() {
                    let travel = (rect.w - 16.0 - self.workbench.thumb(rect).w).max(1.0);
                    self.workbench.intent(
                        offset + (drag.current.x - drag.start.x) * self.workbench.max() / travel,
                    );
                }
                if drag.ended {
                    self.workbench.scroll_drag = None;
                }
            } else if !response.pressed() {
                self.workbench.scroll_drag = None;
            }
        }
        let mut active = false;
        for at in 0..self.panes.panes().len().saturating_sub(1) {
            let (left, right) = (self.panes.panes()[at].id(), self.panes.panes()[at + 1].id());
            let Some(drag) = ui.response_full(divider_node(left)).drag() else {
                continue;
            };
            active = !drag.ended;
            if self
                .workbench
                .resize
                .as_ref()
                .is_none_or(|resize| resize.left != left || resize.right != right)
            {
                for index in 0..self.panes.panes().len() {
                    let pane = self.panes.panes()[index].id();
                    if let Some(width) = ui
                        .geometry()
                        .rect(pane_node(pane))
                        .map(|rect| rect.w)
                        .or_else(|| self.workbench.widths.get(index).copied())
                    {
                        self.panes.set_width(pane, width);
                    }
                }
                let a = self.panes.pane(left).unwrap().width();
                let b = self.panes.pane(right).unwrap().width();
                self.workbench.resize = Some(Resize {
                    left,
                    right,
                    width: a,
                    total: a + b,
                });
            }
            let resize = self.workbench.resize.as_ref().unwrap();
            let min = MIN_WIDTH.max(resize.total - MAX_WIDTH);
            let max = MAX_WIDTH.min(resize.total - MIN_WIDTH).max(min);
            let width = (resize.width + drag.current.x - drag.start.x).clamp(min, max);
            self.panes.set_width(left, width);
            self.panes.set_width(right, resize.total - width);
            if drag.ended {
                self.tabs_dirty = true;
            }
            break;
        }
        if !active && self.workbench.resize.take().is_some() {
            self.tabs_dirty = true;
        }
    }

    pub(crate) fn declare_workbench_chrome(&mut self, ui: &mut Ui) {
        ui.absolute_scope(SCOPE, |ui| {
            let mut x = self.workbench.viewport.x - self.workbench.offset;
            let count = self.panes.panes().len().min(self.workbench.widths.len());
            for at in 0..count.saturating_sub(1) {
                x += self.workbench.widths[at];
                if x < self.workbench.viewport.x
                    || x > self.workbench.viewport.x + self.workbench.viewport.w
                {
                    continue;
                }
                let pane = self.panes.panes()[at].id();
                let style = Style::column()
                    .size(Sizing::Fixed(6.0), Sizing::Fixed(self.workbench.viewport.h))
                    .cursor(Cursor::ResizeHorizontal);
                ui.floating_clipped(
                    divider(pane),
                    Anchor::Point(Point::new(x - 3.0, 0.0)),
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
        if self.sidebar_open {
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
                .fill(Paint::indexed(role::BG));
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
        for pane in self.panes.panes() {
            let id = divider_node(pane.id());
            if let Some(node) = cx.geometry().get(id) {
                let rect = node.rect();
                let clip = rect.intersect(node.clip());
                if !clip.is_empty() {
                    let slot = cx.frame().slot(Slot::new(Point::default(), clip, 1.0));
                    let active = self
                        .workbench
                        .resize
                        .as_ref()
                        .is_some_and(|resize| resize.left == pane.id())
                        || self
                            .workbench
                            .pointer
                            .is_some_and(|point| rect.contains(point));
                    cx.frame().over(
                        Instance::quad(
                            Rect::new(rect.x + 2.5, rect.y, 1.0, rect.h),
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
        if self.workbench.overflow
            && let Some(rect) = cx.rect(bar_node())
        {
            let clip = rect.intersect(cx.clip(bar_node()).unwrap_or_default());
            if clip.is_empty() {
                return;
            }
            let slot = cx.frame().slot(Slot::new(Point::default(), clip, 1.0));
            cx.frame()
                .mid(Instance::quad(rect, Paint::indexed(role::BG)), slot);
            cx.frame().mid(
                Instance::quad(
                    Rect::new(rect.x + 8.0, rect.y + 2.0, (rect.w - 16.0).max(0.0), 8.0),
                    Paint::indexed(role::FILL_1),
                )
                .radius(4.0),
                slot,
            );
            let thumb = self.workbench.thumb(rect);
            let active = self.workbench.scroll_drag.is_some()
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
