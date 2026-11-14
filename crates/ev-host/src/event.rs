//! The events a window delivers. They own their data and carry no OS
//! type; the one platform payload, a frame's drawable, hides behind an
//! opaque handle that the platform module knows how to open.

use std::any::Any;
use std::fmt;
use std::path::PathBuf;
use std::rc::Rc;

use crate::keys::{Key, Modifiers};
use crate::types::{Appearance, Time};

/// One event for one window.
#[derive(Clone, Debug)]
pub enum Event {
    /// Draw now.
    Frame(FrameTime),
    /// The content size or the scale changed. Delivered synchronously, also
    /// during a live resize.
    Resized {
        /// Content size in logical pixels.
        size: (f32, f32),
        /// Device pixels per logical pixel.
        scale: f32,
    },
    /// The pointer moved, entered, left, or a button changed.
    Pointer(Pointer),
    /// A scroll wheel or trackpad delta. Never coalesced or dropped.
    Scroll(Scroll),
    /// A key went down or up.
    Key(KeyEvent),
    /// The input method produced or changed text.
    Text(TextEvent),
    /// The window gained or lost key focus.
    Focus(bool),
    /// The system appearance changed.
    Appearance(Appearance),
    /// The window became visible (true) or fully occluded or minimized.
    Visibility(bool),
    /// Files were dropped on the window.
    FilesDropped {
        /// Drop position in logical pixels.
        position: (f32, f32),
        /// The dropped files.
        paths: Vec<PathBuf>,
    },
    /// Files are being dragged over the window.
    FilesHover {
        /// Current position in logical pixels.
        position: (f32, f32),
    },
    /// A file drag left the window without dropping.
    FilesLeft,
    /// The user asked to close the window. The handler decides; closing
    /// happens through `Host::close_window`.
    CloseRequested,
}

/// Timing of one frame. Times share the timebase of `Host::now`.
#[derive(Clone)]
pub struct FrameTime {
    /// When the callback began.
    pub now: Time,
    /// When this frame will be on screen.
    pub target: Time,
    /// When the frame's commands should be committed to make `target`. On
    /// macOS this is much earlier than `target`: the display pipeline
    /// takes several refreshes after the deadline. Equal to `target` when
    /// the host has no better answer.
    pub deadline: Time,
    /// The refresh interval in nanoseconds.
    pub interval: u64,
    drawable: Option<Rc<dyn Any>>,
}

impl FrameTime {
    /// A frame with no platform payload.
    pub fn new(now: Time, target: Time, interval: u64) -> Self {
        Self {
            now,
            target,
            deadline: target,
            interval,
            drawable: None,
        }
    }

    /// Sets the commit deadline when it differs from `target`.
    #[must_use]
    pub fn with_deadline(mut self, deadline: Time) -> Self {
        self.deadline = deadline;
        self
    }

    /// Attaches the platform's drawable, opaque to portable code.
    #[must_use]
    pub fn with_drawable(mut self, drawable: Rc<dyn Any>) -> Self {
        self.drawable = Some(drawable);
        self
    }

    /// The platform payload, for the platform module to downcast.
    pub fn drawable(&self) -> Option<&Rc<dyn Any>> {
        self.drawable.as_ref()
    }
}

impl fmt::Debug for FrameTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrameTime")
            .field("now", &self.now)
            .field("target", &self.target)
            .field("deadline", &self.deadline)
            .field("interval", &self.interval)
            .field("drawable", &self.drawable.is_some())
            .finish()
    }
}

/// A pointer button.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Button {
    /// Primary.
    Left,
    /// Secondary.
    Right,
    /// Middle or any further button, by its platform number.
    Other(u8),
}

/// What the pointer did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PointerKind {
    /// Moved, or dragged when `button` is set.
    Moved,
    /// A button went down.
    Down,
    /// A button went up.
    Up,
    /// The pointer entered the window.
    Entered,
    /// The pointer left the window.
    Left,
}

/// A pointer event.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pointer {
    /// What happened.
    pub kind: PointerKind,
    /// Logical pixels from the content's top-left corner.
    pub position: (f32, f32),
    /// The button that changed, or the one held during a drag.
    pub button: Option<Button>,
    /// Consecutive clicks at this spot, 1 for a single click; 0 when no
    /// button is involved.
    pub clicks: u8,
    /// Modifiers down.
    pub modifiers: Modifiers,
}

/// The unit of a scroll delta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollUnit {
    /// Logical pixels: a trackpad or a precise wheel.
    Pixels,
    /// Lines: a notched wheel.
    Lines,
}

/// Where a scroll is in a trackpad gesture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollPhase {
    /// A wheel: no gesture.
    None,
    /// Fingers touched down and began to move.
    Began,
    /// Fingers are moving.
    Changed,
    /// Fingers lifted.
    Ended,
    /// Momentum began after the fingers lifted.
    MomentumBegan,
    /// Momentum continues.
    Momentum,
    /// Momentum ended.
    MomentumEnded,
}

/// A scroll event.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Scroll {
    /// How far the content should move, after the user's natural-scrolling
    /// setting; positive y moves content down.
    pub delta: (f32, f32),
    /// The unit of `delta`.
    pub unit: ScrollUnit,
    /// The gesture phase.
    pub phase: ScrollPhase,
    /// Pointer position in logical pixels.
    pub position: (f32, f32),
    /// Modifiers down.
    pub modifiers: Modifiers,
}

/// Whether a key went down or up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyState {
    /// Pressed.
    Down,
    /// Released.
    Up,
}

/// A key event.
#[derive(Clone, Debug, PartialEq)]
pub struct KeyEvent {
    /// Down or up.
    pub state: KeyState,
    /// Which key.
    pub key: Key,
    /// Modifiers down.
    pub modifiers: Modifiers,
    /// The press came from auto-repeat.
    pub repeat: bool,
    /// The text the press types, only when no input method consumed it
    /// and no command modifier is down. A key that composition consumed
    /// arrives as `Event::Text` instead and has no `Key` event.
    pub text: Option<String>,
}

/// Text from the input method. Offsets count UTF-16 code units.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TextEvent {
    /// Final text to insert at the caret, ending any composition.
    Commit(String),
    /// Final text that replaces the given range of `TextInput::text`, as
    /// the press-and-hold accent menu does.
    CommitReplacing {
        /// The text.
        text: String,
        /// Start and end of the replaced range.
        range: (usize, usize),
    },
    /// Marked (uncommitted) text and the selection inside it.
    Compose {
        /// The marked text; replaces earlier marked text.
        text: String,
        /// Selected range inside `text`.
        selection: (usize, usize),
    },
    /// The composition ended with nothing to insert.
    CancelCompose,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_time_carries_an_opaque_payload() {
        let plain = FrameTime::new(Time::from_nanos(1), Time::from_nanos(9), 8);
        assert!(plain.drawable().is_none());
        let with = plain.clone().with_drawable(Rc::new(7_u32));
        let payload = with.drawable().and_then(|d| d.downcast_ref::<u32>());
        assert_eq!(payload, Some(&7));
        assert_eq!(with.target.as_nanos(), 9);
        assert!(format!("{with:?}").contains("drawable: true"));
    }
}
