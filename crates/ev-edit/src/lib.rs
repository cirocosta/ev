//! ev-edit.
#![allow(clippy::single_range_in_vec_init)]
pub mod buffer;
pub mod changes;
pub mod doc;
pub mod editor;
pub mod find;
pub mod grid;
pub mod highlight;
mod paint;
pub mod palette;
#[cfg(feature = "perf")]
pub mod perf;
pub mod preview;
pub mod session;
pub mod testing;
mod view;
mod vim;
mod worker;
