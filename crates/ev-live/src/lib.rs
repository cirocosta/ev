//! The data plane of ev-desk: connections, follows, folding, the row
//! model, the session directory, and published snapshots. Nothing here
//! draws. See docs/ev-desk/README.md.

pub mod slot;

pub use slot::{Slot, Wakes};
