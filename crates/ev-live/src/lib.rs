//! The data plane of ev-desk: connections, follows, folding, the row
//! model, the session directory, and published snapshots. Nothing here
//! draws. See docs/ev-desk/README.md.

pub mod directory;
pub mod slot;
pub mod tree;

pub use directory::{
    Directory, DirectorySnap, DirectoryUpdate, Interner, SessionKey, SessionStatus, Summary,
    SummaryChange,
};
pub use slot::{Slot, Wakes};
pub use tree::{Change, Tree};
