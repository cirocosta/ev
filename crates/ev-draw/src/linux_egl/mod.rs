//! Experimental retained OpenGL renderer for the surfaceless Linux
//! diagnostic: a surfaceless EGL pbuffer or an opt-in SDL drawable.
#![allow(unsafe_code)]

mod blocks;
mod context;
mod flight;
#[cfg(feature = "linux-sdl")]
mod sdl;
mod surface;
pub use blocks::RetainedBlocks;

mod draw;
pub use draw::{FenceReport, RetainedGl, TimedFrame};

#[cfg(feature = "linux-sdl")]
pub use sdl::{SdlEvent, SdlSize, SdlWake};

mod worker;
pub use worker::{DiscardCause, GraphicsWorker, SubmissionReport};
