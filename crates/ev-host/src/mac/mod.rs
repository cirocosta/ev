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
//! Objective-C exceptions: `AppKit` raises them for bad arguments and for
//! messages a receiver does not support (the first one met was
//! `characters` sent to a flags-changed event). An exception that
//! reaches a Rust `catch_unwind` boundary aborts the process with
//! "Rust cannot catch foreign exceptions" and no name, so `guard` and
//! `try_appkit` catch them, write `ev-host: <where>: Objective-C
//! exception <name>: <reason>` to stderr, and take a fallback. Guarded:
//!
//! - every method `AppKit`, `QuartzCore` or a run loop calls on our
//!   classes (the `guard`/`guard_or` wrapper: view, window delegate,
//!   application delegate, display link, timers), whatever it does inside;
//! - every handler call (`Handler::start`, `event`, `command`, `wake`):
//!   the handler reaches `AppKit` through `Host` and `Window`, and an
//!   exception ends that one item, not the process;
//! - the calls that carry application data into `AppKit`: menu bar
//!   construction (titles, key equivalents), the pasteboard, window title
//!   and content size, and the input method calls `interpretKeyEvents:`,
//!   `invalidateCharacterCoordinates` and `discardMarkedText`.
//!
//! Not guarded, because they take no application data and cannot throw
//! on any state the host can be in: property getters on a live window
//! or view, `CATransaction` and layer geometry set from the view's own
//! bounds, cursor and tracking-area setup at window creation, and
//! `NSEvent` readers that are valid for every event type (`type`,
//! `keyCode` on key events, `locationInWindow`, `modifierFlags`). The
//! event readers that are valid for some types only (`characters`,
//! `isARepeat`, `clickCount`, scroll deltas) are called only after the
//! event type is known; the view's own guard still covers a mistake.
//!
//! Accessibility: the content view is one `AXGroup` named for the window,
//! with its frame, and no children. A full implementation exposes one
//! element per node from the toolkit's geometry table (its rectangles,
//! roles, labels and focus order), answers `accessibilityHitTest:` from
//! it, posts focus and value-changed notifications, and exposes the text
//! field's value, selection and `AXPress` through the same table.
//!
//! Scripted input: events posted with `CGEvent::post_to_pid` skip the
//! window server's routing. Measured on macOS 26 with a bare window: mouse
//! moves and key events arrive when the application is already key, but
//! mouse button down and up never do (the same holds for the old viewer),
//! so a click cannot be scripted that way. Posting to the HID event tap
//! with the application active is routed like hardware input and works for
//! clicks, hover and typing (`scripts/parity-input.swift`).
//!
//! Rendering: a window's `CAMetalLayer` has no device until the renderer
//! sets one (see [`metal_layer`]). The frame clock delivers timing only;
//! the renderer asks the layer for a drawable (`nextDrawable`) as late as
//! it can, after its commands are encoded, and presents it. What a
//! `FrameKind::Resize` frame must do differently is documented there.
#![allow(unsafe_code)]

mod app;
#[cfg(feature = "native-browser")]
mod browser;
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
mod secure;
#[cfg(feature = "native-measure")]
mod selection_input;
mod synth;
mod timers;
mod usage;
mod view;
mod wake;
mod window;

pub use app::run;
#[cfg(feature = "native-browser")]
pub(super) use browser::available as native_browser_available;
#[cfg(feature = "native-measure")]
pub use host::measurement_now;
pub use present::on_presented;
#[doc(hidden)]
pub use probe::{accessibility, input_client, remove_frame_clock, set_marked_text};
#[cfg(feature = "native-measure")]
pub use selection_input::{DragEvent, PointerInjector, PointerReceipt};
pub use synth::ScrollInjector;
pub use usage::{ProcessUsage, process_usage};
pub use window::{MacWindow, metal_layer};
