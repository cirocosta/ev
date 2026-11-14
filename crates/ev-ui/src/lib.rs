//! The ev-desk toolkit: frame scheduling, layout, widgets, focus and
//! key dispatch, surfaces over snapshots, and the prepare pool.
//! See docs/ev-desk/README.md.
//!
//! # Contract
//!
//! The chrome of a window is declared again every frame into a flat node
//! array in per-frame memory (`ui`), laid out in three passes (`layout`),
//! painted into retained chunks that rebuild only when their hash changes
//! (`paint`), and committed as the geometry table that the next frame's
//! input is resolved against (`interact`, `geometry`). A [`Driver`] joins a
//! host window, a renderer and an [`App`]. The `paint` and `layout`
//! modules state exactly what invalidates what and how sizes resolve.
//!
//! Limits: one window per driver; left-to-right text; the node array is
//! meant for chrome (hundreds of nodes), not for lists that grow without
//! bound, which are surfaces.

mod core;
mod driver;
mod geometry;
mod id;
mod input;
mod interact;
mod layout;
mod node;
mod paint;
#[cfg(feature = "perf")]
pub mod perf;
#[cfg(feature = "perf")]
pub mod perf_surface;
mod state;
mod style;
pub mod surface;
mod text_cache;
mod theme;
mod ui;

pub use driver::{App, Driver, EventCx, FRAME_TIMER, FrameStats, PhaseTimes};
pub use geometry::{GeoNode, Geometry};
pub use id::Id;
pub use input::{Drag, DropState, Input, KeyPress, Response, UiEvent};
pub use paint::PaintCx;
pub use style::{Align, Anchor, Direction, Edges, Role, Side, Sizing, Style};
pub use theme::{Theme, slot};
pub use ui::Ui;
