//! Native file editing and bounded worker-owned syntax highlighting.

pub mod file_editor;
pub mod find;
#[cfg(feature = "perf")]
use ev_view_ui::bench;
use ev_view_ui::{editor, theme};
