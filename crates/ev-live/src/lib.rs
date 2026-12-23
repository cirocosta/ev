//! The data plane of ev-desk: connections, follows, folding, the row
//! model, the session directory, and published snapshots. Nothing here
//! draws. See docs/architecture.md.

mod archive_ops;
pub mod archives;
pub mod changes;
pub mod defaults;
pub mod directory;
mod facts;
pub mod file;
pub mod firehose;
pub mod github_pulls;
pub mod hub;
pub mod journal;
pub mod machine;
pub mod notifications;
mod pace;
#[cfg(feature = "perf")]
pub mod perf;
pub mod plan;
pub mod projects;
pub mod providers;
mod query;
pub mod request;
pub mod row;
pub mod session;
pub mod slot;
pub mod source;
pub mod status;
pub mod summary;
mod supervise;

/// Leads words the standing assistant wrote where a reader would take them
/// for their own. A delivered input says so in its own text.
const FROM_ASSISTANT: &str = "From the assistant: ";
pub mod terminal;
pub mod timeline;
#[cfg(feature = "probe")]
pub mod trace;
pub mod tree;

pub use archive_ops::{
    ArchiveError, ArchiveMode, ArchiveReport, ArchiveStep, DeleteError, DeletePlan, DeleteReport,
    PlanRefusal, Selection,
};
pub use archives::{ArchiveRecord, ArchiveSnap, ArchiveState};
pub use changes::{ChangesSnap, ChangesWatch, NetAnswer, NetFile, StepsAnswer, StepsFile};
pub use defaults::ServerDefaults;
pub use directory::{
    ApprovalLine, ArchiveLine, Attention, Descendants, Directory, DirectorySnap, DirectoryUpdate,
    Extra, Filter, Interner, LabelFilter, LabelLine, LastTurn, MachineSnap, MachineStatus,
    PlanLine, ProjectFilter, SessionKey, SessionStatus, SidebarRow, Summary, SummaryChange,
    TurnEnd,
};
pub use facts::{Described, EndedTurn, SessionFacts, SkillCatalog};
pub use file::{
    FileBaseline, FileReadError, FileWatch, FileWatchState, MAX_FILE_BYTES, SaveError, Unsupported,
};
pub use firehose::{Firehose, Params};
pub use hub::{
    Blobs, CallsWatch, Config, DocumentImages, FILE_REQUESTS, FILE_WAITING, FileRequests, Hub,
    NotificationsWatch, Retired, UPLOADS,
};
pub use machine::{Chart, MachineHealth, MachineWatch};
pub use notifications::{Entry as NotificationEntry, Notifications};
pub use plan::{PlanDraft, PlanState};
pub use projects::{Project, Projects};
pub use query::ShellTranscript;
pub use request::{
    Command, Fate, ForkImage, ForkInput, ForkRequest, Forked, GoalCommand, Image, OUTCOMES,
    Outcome, Refreshed, RequestError, RequestFailure, RequestId, Requests, SessionRequests,
    SubmitBinding, SubmitMode, UploadError,
};
pub use row::{Fold, Row, RowBody, RowId, ToolState, dump};
pub use session::{ChildAction, Controller, Folder, PendingInput, SessionSnap, Status, Totals};
pub use slot::{Slot, Wakes};
pub use source::{
    Batch, BoxFuture, CreatedSession, DeferredHead, DirectoryError, DirectoryFailure,
    DirectoryRoute, DocumentImageRequest, FolderRead, FolderRoute, HostDirectoryReply, OpenFile,
    Relisted, Signal, Source,
};
pub use timeline::{TimelineSnap, TimelineWatch};
pub use tree::{Change, MAX_REGIONS, Tree};

pub use ev_client::{Act, Create, Info, Models, Notification, NotifySignal, Provider};
pub use ev_protocol::{Attachment, DirectoryListing, DirectoryStatus, FileContent, FileEntry};
pub use ev_protocol::{FileChange, WorkProject};
pub use providers::{ProviderError, ProviderRequest, Providers};
pub use source::{ClientConfig, ClientSource};

pub use terminal::{
    ClientTerminals, InputRefused, KeyName, Mods, SyntheticTerminals, TerminalError,
    TerminalHandle, TerminalOptions, TerminalSnap, TerminalSource,
};
