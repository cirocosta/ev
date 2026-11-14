//! The OS under ev-desk: the application run loop, windows, the frame
//! clock, input, the clipboard, menus, and wakes from other threads, plus
//! a scripted host for tests. See docs/ev-desk/README.md.
//!
//! Contract: the application implements [`Handler`]; every callback runs
//! on the main thread and receives a [`Host`] to call back into. Nothing
//! outside `mac` contains unsafe code or an OS type, so the handler, the
//! scripted host ([`Script`]) and its tests build on Linux. Time comes
//! from [`Host::now`], never from the clock, so a script can fake it.

mod event;
mod keys;
#[cfg(target_os = "macos")]
pub mod mac;
mod script;
mod types;
mod waker;

use std::any::Any;

pub use event::{
    Button, Event, FrameTime, KeyEvent, KeyState, Pointer, PointerKind, Scroll, ScrollPhase,
    ScrollUnit, TextEvent,
};
pub use keys::{Key, Modifiers};
pub use script::{Script, ScriptHost, ScriptWindow};
pub use types::{
    Appearance, Command, Cursor, Menu, MenuItem, Rect, Shortcut, TextInput, Time, WindowId,
    WindowOptions,
};
pub use waker::Waker;

/// What the application implements. One handler serves the whole process
/// and every callback runs on the main thread, so it needs no locks.
pub trait Handler {
    /// The host is ready: create windows here.
    fn start(&mut self, host: &mut dyn Host);
    /// One event for one window.
    fn event(&mut self, host: &mut dyn Host, window: WindowId, event: Event);
    /// Another thread called [`Waker::wake`]. Coalesced: many wakes before
    /// the main thread runs give one call.
    fn wake(&mut self, host: &mut dyn Host);
    /// A menu item, a timer, or a system request (quit, reopen, open URLs).
    fn command(&mut self, host: &mut dyn Host, command: Command);
}

/// What a handler can ask of the OS. It is object safe so that the
/// scripted host can stand in for the real one.
pub trait Host {
    /// Opens a window and returns its id at once. The window's first
    /// [`Event::Resized`] arrives after the current callback returns.
    fn open_window(&mut self, options: WindowOptions) -> WindowId;
    /// Closes a window. No event follows; the handler already knows.
    fn close_window(&mut self, window: WindowId);
    /// The window with this id, if it is still open.
    fn window(&mut self, window: WindowId) -> Option<&mut dyn Window>;
    /// A handle other threads use to wake the main thread.
    fn waker(&self) -> Waker;
    /// Monotonic time, in the same timebase as [`FrameTime`].
    fn now(&self) -> Time;
    /// Delivers `Command::Timer(token)` once, at `at`. Setting a token
    /// that is already pending moves it.
    fn set_timer(&mut self, at: Time, token: u64);
    /// Drops a pending timer. Unknown tokens are ignored.
    fn cancel_timer(&mut self, token: u64);
    /// The clipboard's plain text, if it has any.
    fn clipboard_text(&mut self) -> Option<String>;
    /// Replaces the clipboard with plain text.
    fn set_clipboard_text(&mut self, text: &str);
    /// Replaces the application menus that follow the host's own
    /// application menu.
    fn set_menus(&mut self, menus: &[Menu]);
    /// Opens a URL with the system's handler.
    fn open_url(&mut self, url: &str);
    /// The current system appearance.
    fn appearance(&self) -> Appearance;
    /// Ends the run loop after the current callback.
    fn quit(&mut self);
}

/// One window, as the handler sees it.
pub trait Window {
    /// Content size in logical pixels.
    fn size(&self) -> (f32, f32);
    /// Device pixels per logical pixel.
    fn scale(&self) -> f32;
    /// Sets the title bar text.
    fn set_title(&mut self, title: &str);
    /// Asks for one [`Event::Frame`] at the next refresh. Idempotent.
    /// Without a request the frame clock stops, so an idle window costs
    /// nothing.
    fn request_frame(&mut self);
    /// Sets the pointer's shape while it is over the window.
    fn set_cursor(&mut self, cursor: Cursor);
    /// Turns the input method on (`Some`) or off. While on, key presses go
    /// through it, so dead keys and composition work, and `AppKit` reads the
    /// caret rectangle from here between frames.
    fn set_text_input(&mut self, input: Option<TextInput>);
    /// Whether the window is the key window.
    fn is_focused(&self) -> bool;
    /// False when the window is fully occluded or minimized.
    fn is_visible(&self) -> bool;
    /// Minimizes to the dock.
    fn minimize(&mut self);
    /// Enters or leaves full screen.
    fn toggle_fullscreen(&mut self);
    /// Starts moving the window with the pointer, for a custom title bar.
    /// Call it from a pointer-down event.
    fn start_drag(&mut self);
    /// The concrete window, so a platform module can reach what the
    /// portable trait leaves out (on macOS, the Metal layer).
    fn as_any(&mut self) -> &mut dyn Any;
}
