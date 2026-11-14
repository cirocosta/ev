//! Drawing for ev-desk: geometry, color, text, the glyph atlas, display
//! chunks, frames, and the renderers. See docs/ev-desk/README.md.
//!
//! Everything here is platform independent and safe code; the CoreText and
//! Metal backends plug into the `Shaper`, `Blocks`, and `Renderer` traits.

pub mod arena;
pub mod atlas;
pub mod chunk;
pub mod color;
pub mod frame;
pub mod geom;
pub mod instance;
#[cfg(feature = "perf")]
pub mod perf;
pub mod render;
pub mod text;
