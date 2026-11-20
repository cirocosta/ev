//! Experimental retained OpenGL renderer for the surfaceless Linux
//! diagnostic. The only target is an EGL pbuffer, not a window.
#![allow(unsafe_code)]

mod blocks;
mod context;
mod flight;
pub use blocks::RetainedBlocks;

mod draw;
pub use draw::{FenceReport, RetainedGl, TimedFrame};
