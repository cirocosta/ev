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
//! sets one (see [`metal_layer`]). The frame clock delivers timing only;
//! the renderer asks the layer for a drawable (`nextDrawable`) as late as
//! it can, after its commands are encoded, and presents it. What a
//! `FrameKind::Resize` frame must do differently is documented there.
#![allow(unsafe_code)]

mod app;
mod clipboard;
mod clock;
mod cursor;
mod guard;
mod host;
mod inbox;
mod input;
mod link;
mod menu;
mod pointer;
mod present;
mod probe;
mod synth;
mod timers;
mod usage;
mod view;
mod wake;
mod window;

pub use app::run;
pub use present::on_presented;
#[doc(hidden)]
pub use probe::{input_client, set_marked_text};
pub use synth::ScrollInjector;
pub use usage::{ProcessUsage, process_usage};
pub use window::{MacWindow, metal_layer};
