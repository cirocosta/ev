//! The events of an ev session log, the fold that checks them, and the
//! transcript that the viewer draws from them. Nothing here does I/O.
//!
//! The types are shared by the backend and its clients. A session is its
//! log: the server, the terminal, and this viewer fold the same events.

/// The HTTP API version that every ev server and client speaks: `api` in
/// `GET /v1/info`. Peers with another version refuse to talk.
pub const API: u32 = 11;

/// Input receipts and lookup, guarded setup, Plan selection, uploads, forks,
/// targeted interrupts and control transfer on fresh input admission.
pub const SESSION_INPUTS_CAPABILITY: &str = "session-inputs-v3";

/// An ordinary queued input reserves its opening turn ID.
pub const QUEUED_TURN_ID_CAPABILITY: &str = "queued-turn-id-v1";

/// Blocking question answers can name the expected incarnation and turn.
pub const GUARDED_ANSWER_CAPABILITY: &str = "guarded-answer-v1";

/// Bounded, newest-first session pages.
pub const SESSION_PAGE_CAPABILITY: &str = "session-page-v1";
pub const DEFAULT_SESSION_PAGE_SIZE: usize = 50;
pub const MAX_SESSION_PAGE_SIZE: usize = 100;

/// The server supports conditional reads for saved-file watches.
pub const CONDITIONAL_FILE_READ_CAPABILITY: &str = "conditional-file-read-v1";

/// A pull request write can name the account it was asked for, and one can
/// be looked up without driving it.
pub const PULL_WRITE_VIEWER_CAPABILITY: &str = "pull-write-viewer-v1";

/// `PUT /v1/assistant` answers the server's one lasting conversation.
pub const ASSISTANT_CAPABILITY: &str = "assistant-v1";
/// Explicit discovery and manual configuration for separately named assistants.
pub const NAMED_ASSISTANTS_CAPABILITY: &str = "named-assistants-v1";
pub mod assistants;
/// What the assistant is called until a person renames it.
pub const ASSISTANT_TITLE: &str = "Assistant";

/// Largest small recent-session count clients request as an owner-side listing hint.
pub const MAX_SESSION_LIST_LAST: usize = 64;

/// `POST /v1/sessions/{id}/forks`: copy through a recorded message.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForkSession {
    pub id: String,
    pub seq: u64,
    #[serde(
        default,
        deserialize_with = "present_string",
        skip_serializing_if = "Option::is_none"
    )]
    pub expected_incarnation: Option<String>,
    /// Omission snapshots the source at the selected message; empty overrides.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<session_labels::Label>>,
}

/// `POST /v1/sessions`: empty settings take the server's defaults.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct CreateSession {
    /// Omission permits a local child to snapshot its parent; empty overrides inheritance.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub labels: Option<Vec<session_labels::Label>>,
    pub id: String,
    pub cwd: String,
    /// Execution environment supplied only to a trusted local server.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<String>,
    /// Allocate a persistent directory instead of using an explicit cwd.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub general: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub provider: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub model: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub effort: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub permissions: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent: Option<Parent>,
}

/// A directly owned delegation that prevents a lifecycle operation.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ChildBlocker {
    pub id: String,
    pub machine: String,
    pub status: String,
    pub unverified: bool,
}

/// The parent incarnation and directly owned tasks the caller confirmed.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StopChildren {
    pub incarnation: String,
    pub children: Vec<String>,
}

/// Archive guards, review, and the internal historical receipt choice.
#[derive(Debug, Default, serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ArchiveRequest {
    #[serde(skip_deserializing)]
    pub keep_workspace: bool,
    /// The current client's explicit permission to discard the owned volume.
    pub discard_owned_volume: bool,
    pub review: Option<serde_json::Value>,
    /// The session entry's turn id, or an empty string for no active turn.
    #[serde(deserialize_with = "present_string")]
    pub expected_turn: Option<String>,
    /// The nonempty incarnation from the selected session entry.
    #[serde(deserialize_with = "present_string")]
    pub expected_incarnation: Option<String>,
    pub stop_children: Option<StopChildren>,
}

fn present_string<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    serde::Deserialize::deserialize(deserializer).map(Some)
}

/// Whether `value` is exactly `length` lowercase hexadecimal characters.
#[inline]
pub fn is_lower_hex(value: &str, length: usize) -> bool {
    value.len() == length
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub mod async_question;
pub mod authority;
pub mod command;
pub mod coordination;
pub mod git_review;
pub mod github_pulls;
mod jitter;
pub use jitter::Jitter;
pub mod machine;
pub mod model;
pub mod peer;
pub mod session_labels;
mod subagent_budget;
pub mod terminal;
pub use subagent_budget::*;
pub mod provider_metrics;
pub mod timing;
pub mod voice_room;

mod directory;
mod event;
mod goal;
mod review;
mod shell_lifecycle;
mod shells;
pub use shell_lifecycle::*;
mod state;
mod steps;
mod thinking;
mod transcript;
pub use thinking::*;

pub use authority::{AuthoritativeState, AuthorityError};
pub use directory::{
    DIRECTORY_BUSY, DirectoryListing, DirectoryStatus, FileEntry, HostDirectories,
};
pub use event::*;
pub use goal::*;
pub use shells::{ShellObservation, ShellOutput, ShellProcess, Shells};
pub use state::{FoldError, MetaRequest, State, title};
pub use steps::{Step as TurnStep, StepKind};
pub use transcript::{
    Child, Entry, Item, ModeTransition, Note, Response, Setup, ToolCallItem, ToolResult, Touched,
    Transcript, Turn, child_id,
};

pub mod providers;

mod identity;
pub use identity::{OwnerDomain, OwnerId};
