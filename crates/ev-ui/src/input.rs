//! What the application can read about input: the frame's [`Input`] and
//! the per-node [`Response`] that a widget call returns.
//!
//! A `Response` is computed from the interaction state that the events
//! since the last frame produced; the widget call does not look at events.
//! `clicked`, `double_clicked`, `secondary_clicked` and the drag delta hold
//! for exactly one frame.

use ev_draw::geom::{Point, Rect, Scale, Size};
use ev_host::{Key, Modifiers, Time};

use crate::id::Id;

/// A key that went down since the last frame.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct KeyPress {
    /// The key.
    pub key: Key,
    /// Modifiers that were down.
    pub modifiers: Modifiers,
    /// The press came from auto-repeat.
    pub repeat: bool,
}

/// Pointer, keys and time, for the frame being built.
#[derive(Clone, Debug)]
pub struct Input {
    /// Where the pointer is, in window coordinates; `None` outside the
    /// window.
    pub pointer: Option<Point>,
    /// Modifiers down at the last pointer, scroll or key event.
    pub modifiers: Modifiers,
    /// Keys pressed since the last frame, in order, whether or not a
    /// widget consumed them.
    pub keys: Vec<KeyPress>,
    /// When the frame started, in the host's timebase.
    pub time: Time,
    /// The window's content size in logical pixels.
    pub size: Size,
    /// Device pixels per logical pixel.
    pub scale: Scale,
}

impl Default for Input {
    fn default() -> Self {
        Self {
            pointer: None,
            modifiers: Modifiers::NONE,
            keys: Vec::new(),
            time: Time::from_nanos(0),
            size: Size::default(),
            scale: Scale::default(),
        }
    }
}

impl Input {
    /// Whether `key` went down since the last frame.
    pub fn pressed(&self, key: Key) -> bool {
        self.keys.iter().any(|k| k.key == key)
    }
}

/// A drag of the pressed node.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Drag {
    /// Where the press happened.
    pub start: Point,
    /// Where the pointer is now (or was at release).
    pub current: Point,
    /// How far the pointer moved since the last frame.
    pub delta: Point,
    /// The button went up in this frame's events.
    pub ended: bool,
}

/// What happened to a node, as of the frame being built.
#[derive(Copy, Clone, Debug, PartialEq)]
// independent facts about one node, not a state machine.
#[allow(clippy::struct_excessive_bools)]
pub struct Response {
    /// The node's id, scope included.
    pub id: Id,
    /// The node's rectangle in the frame on screen; `None` for a node
    /// that frame did not have.
    pub rect: Option<Rect>,
    /// The pointer is over the node and no other node holds the pointer.
    pub hovered: bool,
    /// The primary button is down and went down on this node, wherever
    /// the pointer is now.
    pub pressed: bool,
    /// The primary button went down and up on this node since the last
    /// frame (also for the second click of a double click, and for Enter
    /// or Space on the focused node).
    pub clicked: bool,
    /// The click was the second of a double click.
    pub double_clicked: bool,
    /// The secondary button went down and up on this node.
    pub secondary_clicked: bool,
    /// The node holds keyboard focus.
    pub focused: bool,
    /// The press on this node became a drag.
    pub drag: Option<Drag>,
}

impl Response {
    /// The node's id.
    pub fn id(&self) -> Id {
        self.id
    }

    /// The node's rectangle in the frame on screen.
    pub fn rect(&self) -> Option<Rect> {
        self.rect
    }

    /// The pointer is over the node.
    pub fn hovered(&self) -> bool {
        self.hovered
    }

    /// The primary button is down on this node.
    pub fn pressed(&self) -> bool {
        self.pressed
    }

    /// The node was clicked since the last frame.
    pub fn clicked(&self) -> bool {
        self.clicked
    }

    /// The node was double clicked since the last frame.
    pub fn double_clicked(&self) -> bool {
        self.double_clicked
    }

    /// The node was clicked with the secondary button.
    pub fn secondary_clicked(&self) -> bool {
        self.secondary_clicked
    }

    /// The node holds keyboard focus.
    pub fn focused(&self) -> bool {
        self.focused
    }

    /// The drag in progress or just ended.
    pub fn drag(&self) -> Option<Drag> {
        self.drag
    }
}
