//! The events of an ev session log, the fold that checks them, and the
//! transcript that the viewer draws from them. Nothing here does I/O.
//!
//! The types mirror `internal/event` in the ev Go module. A session is its
//! log: the server, the terminal, and this viewer fold the same events.

mod directory;
mod event;
mod goal;
mod mail;
mod state;
mod steps;
mod transcript;

pub use directory::{DirectoryListing, DirectoryStatus, FileEntry};
pub use event::*;
pub use goal::*;
pub use mail::*;
pub use state::{FoldError, State, title};
pub use steps::{Step as TurnStep, StepKind};
pub use transcript::{
    Child, Entry, Item, MemoryUse, Note, Response, Setup, ToolCallItem, ToolResult, Transcript,
    Turn, child_id,
};
