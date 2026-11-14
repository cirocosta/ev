//! The non-drawing services of ev-desk, the desktop viewer: command line,
//! paths, single instance, presentation records, shortcuts, panic log, and
//! the `sessions` and `dump` commands. Nothing here opens a window or
//! depends on a window crate, so every module tests on Linux.
//!
//! See `docs/ev-desk/README.md` for where this crate sits.

pub mod app;
pub mod cli;
pub mod dump;
pub mod instance;
pub mod log;
pub mod paths;
pub mod record;
pub mod sessions;
pub mod shortcuts;
