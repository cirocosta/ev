//! Bounded document presentation, media preparation, and resource loading.

pub mod diagram;
pub mod file_preview;
pub mod images;
pub mod markdown;
pub mod svg;
use ev_view_editor::file_editor;
use ev_view_ui::{border, perf, selection, theme};
#[cfg(feature = "perf")]
pub mod bench;

#[cfg(all(test, feature = "perf"))]
#[global_allocator]
static ALLOCATOR: ev_view_ui::bench::alloc::Counting = ev_view_ui::bench::alloc::Counting;
