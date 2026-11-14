//! The macOS host, a binding to `AppKit` through the `objc2` crates. It is
//! the only code in the crate that may use unsafe, and every unsafe
//! block says why it holds.
//!
//! Contract: [`run`] owns the main thread. Every callback reaches the
//! handler on that thread, one at a time; an event that `AppKit` causes
//! while a callback runs (a resize inside `open_window`) waits in a queue
//! until the callback returns. A panic in the handler prints and aborts
//! the process rather than unwind through Objective-C frames.
//!
//! Rendering: a window's `CAMetalLayer` has no device until the renderer
//! sets one. The renderer must call `layer.setDevice(..)` (see
//! [`metal_layer`]) before the first `Window::request_frame`; the frame
//! clock cannot produce drawables without it, so an earlier request prints
//! an error and does nothing.
#![allow(unsafe_code)]

mod app;
mod clipboard;
mod cursor;
mod host;
mod input;
mod link;
mod menu;
mod usage;
mod view;
mod wake;
mod window;

pub use app::run;
pub use link::frame_drawable;
pub use usage::{ProcessUsage, process_usage};
pub use window::{MacWindow, metal_layer};
