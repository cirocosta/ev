//! Drawing for ev-desk: geometry, color, text, the glyph atlas, display
//! chunks, frames, and the renderers. See docs/ev-desk/README.md.
//!
//! Everything here is platform independent and safe code, except the
//! macOS-only `metal` module, the one place that allows unsafe code. The
//! CoreText and Metal backends plug into the `Shaper`, `Blocks`, and `Renderer` traits.

pub mod arena;
pub mod atlas;
pub mod chunk;
pub mod color;
pub mod frame;
pub mod geom;
pub mod instance;
#[cfg(target_os = "macos")]
pub mod metal;
#[cfg(feature = "perf")]
pub mod perf;
#[cfg(all(feature = "perf", target_os = "macos"))]
mod perf_metal;
pub mod render;
pub mod text;
