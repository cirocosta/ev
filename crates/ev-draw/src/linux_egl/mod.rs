//! Experimental retained OpenGL renderer for the surfaceless Linux
//! diagnostic: a surfaceless EGL pbuffer or an opt-in SDL drawable.
#![allow(unsafe_code)]

mod blocks;
mod context;
mod flight;
mod image;
#[cfg(feature = "linux-preview")]
mod sdl;
mod surface;
mod timer;
#[cfg(feature = "linux-preview")]
mod x11_wait;
pub use blocks::RetainedBlocks;

mod draw;
mod glyph_pages;
pub use draw::{FenceReport, RetainedGl, TimedFrame};

#[cfg(feature = "linux-preview")]
pub use sdl::{SdlCursor, SdlEvent, SdlSize, SdlStamped, SdlWake};

mod worker;
pub use worker::{DiscardCause, GraphicsConfig, GraphicsWorker, SubmissionReport};
