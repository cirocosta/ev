//! The data plane of ev-desk: connections, follows, folding, the row
//! model, the session directory, and published snapshots. Nothing here
//! draws. See docs/ev-desk/README.md.

pub mod directory;
pub mod firehose;
pub mod hub;
mod pace;
#[cfg(feature = "perf")]
pub mod perf;
mod query;
pub mod request;
pub mod row;
pub mod session;
pub mod slot;
pub mod source;
mod supervise;
pub mod terminal;
pub mod tree;

pub use directory::{
    Directory, DirectorySnap, DirectoryUpdate, Interner, MachineSnap, MachineStatus, SessionKey,
    SessionStatus, Summary, SummaryChange,
};
pub use firehose::{Firehose, Params};
pub use hub::{Blobs, Config, Hub, Retired};
pub use query::{PromptRevision, ShellTranscript, TurnPrompt};
pub use request::{
    Command, OUTCOMES, Outcome, RequestError, RequestFailure, RequestId, Requests, SessionRequests,
    SubmitMode,
};
pub use row::{Fold, Row, RowBody, RowId, ToolState, dump};
pub use session::{Controller, Folder, PendingInput, SessionSnap, Status, Totals};
pub use slot::{Slot, Wakes};
pub use source::{Batch, BoxFuture, Signal, Source};
pub use tree::{Change, MAX_REGIONS, Tree};

pub use ev_client::{Models, Provider};
pub use source::{ClientConfig, ClientSource};

pub use terminal::{
    ClientTerminals, InputRefused, KeyName, Mods, SyntheticTerminals, TerminalError,
    TerminalHandle, TerminalOptions, TerminalSnap, TerminalSource,
};
