//! Draws SVG trees (diagram tiles, pictures) into textures on the GPU.
//!
//! A [`Scene`] records the paths of one target, on any thread, and
//! [`svg::draw`] fills a scene from a `usvg::Tree`. A [`Renderer`] (macOS,
//! Apple GPU) draws a scene into a texture.

// only the Metal renderer reads a scene's batches: off macOS the scene is
// built and tested, and nothing draws it
#![cfg_attr(not(target_os = "macos"), allow(dead_code))]

mod edges;
#[cfg(target_os = "macos")]
mod metal;
mod scene;
pub mod svg;

#[cfg(target_os = "macos")]
pub use metal::{Frame, Renderer, Texture};
pub use scene::{Color, Scene};
/// How a tree or a path is placed in a scene's pixels.
pub use usvg::tiny_skia_path::Transform;

/// Why a renderer could not be created or a scene not drawn.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// Metal refused something; the message says what.
    Metal(String),
    /// A target with a zero side, or one longer than a texture's.
    InvalidSize(u32, u32),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Metal(m) => write!(f, "metal: {m}"),
            Self::InvalidSize(w, h) => write!(f, "a {w}x{h} target cannot be a texture"),
        }
    }
}

impl std::error::Error for Error {}
