//! The feed: one open session's rows on a surface, with folds and the
//! reader's place.
//!
//! `model` adapts a snapshot's rows for a surface and the changes between
//! snapshots; `view` is one open session; `paint` is the only module that
//! knows what a row looks like (and the only one to rewrite when the
//! row model changes).

pub mod clip;
pub mod copy;
pub mod hit;
pub mod model;
pub mod paint;
mod rasters;
pub mod search;
pub mod view;

pub use model::{Before, FeedList, FeedRow, FoldAt, Folds};
pub use paint::FeedPrepare;
pub use view::{FeedTab, Restore, short};

/// The unfitted heading shared by paint, copy and keyboard focus.
fn thinking_heading(head: &ev_live::row::ThinkingHead) -> &str {
    head.preview.as_deref().unwrap_or(&head.label)
}
