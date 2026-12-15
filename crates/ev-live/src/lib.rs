//! The data plane of ev-desk: connections, follows, folding, the row
//! model, the session directory, and published snapshots. Nothing here
//! draws. See docs/ev-desk/README.md.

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
pub mod machine;
pub mod memory;
mod memory_connection;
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
    ApprovalLine, ArchiveLine, Attention, Directory, DirectorySnap, DirectoryUpdate, Extra,
    FILTERED_EVERY, Filter, Hidden, Interner, LabelLine, LastTurn, MachineSnap, MachineStatus,
    PREVIEW, PlanLine, ProjectFilter, SessionKey, SessionStatus, SidebarBody, SidebarRow, Summary,
    SummaryChange, TurnEnd,
};
pub use facts::{Described, EndedTurn, SessionFacts, SkillCatalog};
pub use file::{
    FileBaseline, FileReadError, FileWatch, FileWatchState, MAX_FILE_BYTES, SaveError, Unsupported,
};
pub use firehose::{Firehose, Params};
pub use hub::{
    Blobs, CallsWatch, Config, DocumentImages, FILE_REQUESTS, FILE_WAITING, FileRequests, Hub,
    MemoryWatch, NotificationsWatch, Retired, UPLOADS,
};
pub use machine::{Chart, MachineHealth, MachineWatch};
pub use memory::{
    Gone, MemoryAct, MemoryDone, MemoryListWatch, MemoryRow, MemoryScope, MemorySnap, Recover,
    Suggestion,
};
pub use memory_connection::MemoryConnection;
pub use notifications::{Entry as NotificationEntry, Notifications};
pub use plan::{PlanDraft, PlanState};
pub use projects::{Project, ProjectRepo, Projects};
pub use query::{PromptRevision, ShellTranscript, TurnPrompt};
pub use request::{
    Command, Fate, ForkImage, ForkInput, ForkRequest, Forked, GoalCommand, Image, MemoryAnswer,
    MemoryEvent, MemoryRequest, OUTCOMES, Outcome, Refreshed, RequestError, RequestFailure,
    RequestId, Requests, SessionRequests, SubmitBinding, SubmitMode, UploadError,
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

pub use ev_client::{
    Act, Create, FactChange, FactDraft, Info, MemoryList, Models, Notification, NotifySignal,
    Proposal, Provider, Tidy,
};
pub use ev_protocol::{Attachment, DirectoryListing, DirectoryStatus, FileContent, FileEntry};
pub use ev_protocol::{Fact, FileChange, Version, WorkProject};
pub use providers::{ProviderError, ProviderRequest, Providers};
pub use source::{ClientConfig, ClientSource};

pub use terminal::{
    ClientTerminals, InputRefused, KeyName, Mods, SyntheticTerminals, TerminalError,
    TerminalHandle, TerminalOptions, TerminalSnap, TerminalSource,
};
