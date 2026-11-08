//! The CoreGraphics, CoreFoundation and Accessibility calls dictation needs,
//! and their stubs where the platform has neither.
#![allow(non_upper_case_globals, clippy::upper_case_acronyms)]

#[cfg(target_os = "macos")]
mod native;

#[cfg(target_os = "macos")]
pub use native::*;

#[cfg(not(target_os = "macos"))]
mod portable;

#[cfg(not(target_os = "macos"))]
pub use portable::*;
