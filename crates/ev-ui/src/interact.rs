//! Input resolved against the geometry table of the frame on screen.
//!
//! Each event is applied the moment it arrives, in order, so a down and
//! an up that both come between two frames still produce one click. The
//! result is interaction state (hover, press, focus, drag) plus edge
//! events (clicks) that the next build turns into [`Response`]s and the
//! end of that build clears. Every method reports whether it changed
//! anything the screen can show, which is what lets the driver stay idle.
//!
//! Rules: the pressed node captures the pointer, so only it can be hovered
//! until the button goes up; a click needs the pointer still over the
//! pressed node on release; Tab and Shift-Tab walk focusable nodes in
//! declaration order and wrap; Enter and Space click the focused node.
//!
//! Limits: one pressed node (the primary button); the secondary button
//! only clicks. Focus is not trapped inside a dialog.

use ev_draw::geom::Point;
use ev_host::{Button, Key, KeyEvent, KeyState, Pointer, PointerKind, Scroll, ScrollUnit};

use crate::id::Id;
use crate::input::{Drag, Input, KeyPress, Response};
use crate::node::{Table, flag};
use crate::state::{ScrollState, StateStore};

#[derive(Copy, Clone, PartialEq)]
enum Edge {
    Click,
    Double,
    Secondary,
}

#[derive(Copy, Clone, PartialEq)]
struct DragState {
    id: Id,
    start: Point,
    current: Point,
    reported: Point,
    ended: bool,
}

impl DragState {
    fn moved(&self) -> bool {
        self.start != self.current
    }
}

#[derive(PartialEq)]
struct Snapshot {
    hover: Option<Id>,
    pressed: Option<Id>,
    focus: Option<Id>,
    drag: Option<DragState>,
    edges: usize,
}

/// Where an event went.
pub(crate) enum Routed {
    /// The toolkit used it; `changed` says whether pixels may differ.
    Consumed { changed: bool },
    /// Nobody here wanted it: offer it to the application.
    ToApp { target: Option<Id> },
}

/// Hover, press, focus, drag, and the clicks since the last frame.
pub(crate) struct Interaction {
    pub hover: Option<Id>,
    pub pressed: Option<Id>,
    pub focus: Option<Id>,
    secondary: Option<Id>,
    press_clicks: u8,
    drag: Option<DragState>,
    edges: Vec<(Id, Edge)>,
}

fn point((x, y): (f32, f32)) -> Point {
    // a NaN or infinite position from a broken host would poison hit tests
    if x.is_finite() && y.is_finite() {
        Point::new(x, y)
    } else {
        Point::new(f32::MIN, f32::MIN)
    }
}

impl Interaction {
    pub fn new() -> Self {
        Self {
            hover: None,
            pressed: None,
            focus: None,
            secondary: None,
            press_clicks: 0,
            drag: None,
            edges: Vec::new(),
        }
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot {
            hover: self.hover,
            pressed: self.pressed,
            focus: self.focus,
            drag: self.drag,
            edges: self.edges.len(),
        }
    }

    /// The `HIT` node under `at`, if the topmost thing there is one.
    fn target(table: &Table, at: Point) -> Option<Id> {
        let i = table.hit(at)?;
        table.has(i, flag::HIT).then(|| table.id(i))
    }

    /// Hover follows the pointer, except that a pressed node captures it.
    fn retarget(&mut self, table: &Table, at: Point) {
        let under = Self::target(table, at);
        self.hover = match self.pressed {
            Some(p) => (under == Some(p)).then_some(p),
            None => under,
        };
    }

    /// A pointer event. Returns whether anything visible changed.
    pub fn pointer(&mut self, table: &Table, input: &mut Input, p: &Pointer) -> bool {
        let before = self.snapshot();
        let at = point(p.position);
        input.modifiers = p.modifiers;
        match p.kind {
            PointerKind::Moved | PointerKind::Entered => {
                input.pointer = Some(at);
                self.retarget(table, at);
                if let (Some(_), Some(d)) = (self.pressed, &mut self.drag) {
                    d.current = at;
                }
            }
            PointerKind::Left => {
                input.pointer = None;
                self.hover = None;
            }
            PointerKind::Down => {
                input.pointer = Some(at);
                match p.button {
                    Some(Button::Left) | None => self.press(table, at, p.clicks),
                    Some(Button::Right) => {
                        self.secondary = Self::target(table, at);
                        self.retarget(table, at);
                    }
                    Some(Button::Other(_)) => self.retarget(table, at),
                }
            }
            PointerKind::Up => {
                input.pointer = Some(at);
                match p.button {
                    Some(Button::Left) | None => self.release(table, at),
                    Some(Button::Right) => {
                        let under = Self::target(table, at);
                        if let Some(id) = self.secondary.take().filter(|&s| Some(s) == under) {
                            self.edges.push((id, Edge::Secondary));
                        }
                        self.retarget(table, at);
                    }
                    Some(Button::Other(_)) => self.retarget(table, at),
                }
            }
        }
        before != self.snapshot()
    }

    fn press(&mut self, table: &Table, at: Point, clicks: u8) {
        let target = table.hit(at).filter(|&i| table.has(i, flag::HIT));
        self.pressed = target.map(|i| table.id(i));
        self.press_clicks = clicks;
        self.hover = self.pressed;
        self.drag = self.pressed.map(|id| DragState {
            id,
            start: at,
            current: at,
            reported: at,
            ended: false,
        });
        // a press on something that cannot take focus lets go of focus
        self.focus = target
            .filter(|&i| table.has(i, flag::FOCUS))
            .map(|i| table.id(i));
    }

    fn release(&mut self, table: &Table, at: Point) {
        let Some(pressed) = self.pressed.take() else {
            return;
        };
        if Self::target(table, at) == Some(pressed) {
            self.edges.push((pressed, Edge::Click));
            if self.press_clicks >= 2 {
                self.edges.push((pressed, Edge::Double));
            }
        }
        if let Some(d) = &mut self.drag {
            d.current = at;
            d.ended = true;
            if !d.moved() {
                self.drag = None;
            }
        }
        self.retarget(table, at);
    }

    /// A key event: Tab moves focus, Enter and Space click the focused
    /// node, the rest is for the application.
    pub fn key(&mut self, table: &Table, input: &mut Input, k: &KeyEvent) -> Routed {
        let before = self.snapshot();
        input.modifiers = k.modifiers;
        let down = k.state == KeyState::Down;
        if down {
            input.keys.push(KeyPress {
                key: k.key,
                modifiers: k.modifiers,
                repeat: k.repeat,
            });
        }
        let plain = !(k.modifiers.ctrl() || k.modifiers.alt() || k.modifiers.meta());
        let focused = self.focus.and_then(|id| table.find(id));
        match k.key {
            Key::Tab if plain => {
                let next = table.focus_step(self.focus, !k.modifiers.shift());
                if next.is_none() {
                    return Routed::ToApp { target: self.focus };
                }
                if down {
                    self.focus = next;
                }
            }
            Key::Enter | Key::Space
                if plain && focused.is_some_and(|i| table.has(i, flag::HIT)) =>
            {
                if let (true, Some(id)) = (down && !k.repeat, self.focus) {
                    self.edges.push((id, Edge::Click));
                }
            }
            _ => return Routed::ToApp { target: self.focus },
        }
        Routed::Consumed {
            changed: before != self.snapshot(),
        }
    }

    /// A wheel or trackpad delta.
    pub fn scroll(
        &mut self,
        table: &Table,
        states: &mut StateStore,
        input: &mut Input,
        s: &Scroll,
        line: f32,
    ) -> Routed {
        let at = point(s.position);
        input.pointer = Some(at);
        input.modifiers = s.modifiers;
        let before = self.snapshot();
        self.retarget(table, at);
        let Some(i) = table.wheel_target(at) else {
            return Routed::ToApp {
                target: Self::target(table, at),
            };
        };
        if table.has(i, flag::WHEEL) {
            return Routed::ToApp {
                target: Some(table.id(i)),
            };
        }
        if !table.has(i, flag::SCROLL) {
            // a floating layer blocks the wheel for what lies below it
            return Routed::Consumed {
                changed: before != self.snapshot(),
            };
        }
        let axis = table.style(i).direction.axis();
        let unit = if s.unit == ScrollUnit::Lines {
            line
        } else {
            1.0
        };
        let (dx, dy) = s.delta;
        let along = if axis == 0 { dx } else { dy };
        // a plain vertical wheel also drives a horizontal scroller
        let along = if along == 0.0 { dx + dy } else { along };
        let delta = if along.is_finite() { along * unit } else { 0.0 };
        let content = table.scroll_of(i).map_or(0.0, |s| s.content);
        let max = (content - table.size[i][axis]).max(0.0);
        let state = states.get::<ScrollState>(table.id(i));
        let next = (state.offset - delta).clamp(0.0, max);
        let moved = (next - state.offset).abs() > 1e-3;
        state.offset = next;
        Routed::Consumed {
            changed: moved || before != self.snapshot(),
        }
    }

    /// Re-resolves hover and drops state that points at nodes the new
    /// table lacks. Returns whether hover changed, which needs a frame.
    pub fn refresh(&mut self, table: &Table, input: &Input) -> bool {
        let before = self.snapshot();
        if self.pressed.is_some_and(|id| table.find(id).is_none()) {
            self.pressed = None;
            self.drag = None;
        }
        if self.focus.is_some_and(|id| table.find(id).is_none()) {
            self.focus = None;
        }
        if let Some(at) = input.pointer {
            self.retarget(table, at);
        }
        before.hover != self.hover || before.pressed != self.pressed || before.focus != self.focus
    }

    /// Cancels the press, as when the window loses key focus.
    pub fn cancel_press(&mut self) -> bool {
        let before = self.snapshot();
        self.pressed = None;
        self.secondary = None;
        self.drag = None;
        before != self.snapshot()
    }

    /// The response for a node, from the state the events produced.
    pub fn response(&self, id: Id, rect: Option<ev_draw::geom::Rect>) -> Response {
        let edge = |e: Edge| self.edges.iter().any(|&(i, k)| i == id && k == e);
        Response {
            id,
            rect,
            hovered: self.hover == Some(id),
            pressed: self.pressed == Some(id),
            clicked: edge(Edge::Click),
            double_clicked: edge(Edge::Double),
            secondary_clicked: edge(Edge::Secondary),
            focused: self.focus == Some(id),
            drag: self.drag.filter(|d| d.id == id && d.moved()).map(|d| Drag {
                start: d.start,
                current: d.current,
                delta: Point::new(d.current.x - d.reported.x, d.current.y - d.reported.y),
                ended: d.ended,
            }),
        }
    }

    /// Ends a frame's build: clicks are used up, drag deltas restart, a
    /// finished drag goes away.
    pub fn end_frame(&mut self) {
        self.edges.clear();
        if let Some(d) = &mut self.drag {
            d.reported = d.current;
            if d.ended {
                self.drag = None;
            }
        }
    }
}
