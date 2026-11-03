//! Native file editing and bounded worker-owned syntax highlighting.

pub mod draft_editor;
pub mod file_editor;
pub mod find;
#[cfg(feature = "perf")]
use ev_view_ui::bench;
use ev_view_ui::{editor, theme};

#[cfg(all(test, feature = "perf"))]
#[global_allocator]
static ALLOCATOR: ev_view_ui::bench::alloc::Counting = ev_view_ui::bench::alloc::Counting;
