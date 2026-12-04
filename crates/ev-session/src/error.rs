use std::fmt;

pub(crate) const POOL_CAPACITY: &str = "pool_capacity";

/// The closed set of failures produced by session operations.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    ArchiveIncarnationMismatch,
    ArchiveTurnMismatch,
    ChildBlockers,
    Cancelled,
    Closed,
    Conflict,
    /// The client's replay cursor exceeds the journal's current boundary.
    Cursor,
    Forbidden,
    Invalid,
    NotController,
    NotFound,
    /// A file was replaced, but confirmation failed. Reload before retrying.
    SavedUncertain,
    /// Workspace preparation was unavailable before session admission.
    SourceUnavailable,
    Unavailable,
}

impl ErrorCode {
    /// The stable code exposed by HTTP and streaming responses.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ArchiveIncarnationMismatch => "archive_incarnation_mismatch",
            Self::ArchiveTurnMismatch => "archive_turn_mismatch",
            Self::ChildBlockers => "child_blockers",
            Self::Cancelled => "cancelled",
            Self::Closed => "closed",
            Self::Conflict => "conflict",
            Self::Cursor => "cursor",
            Self::Forbidden => "forbidden",
            Self::Invalid => "invalid",
            Self::NotController => "not_controller",
            Self::NotFound => "not_found",
            Self::SavedUncertain => "saved_uncertain",
            Self::SourceUnavailable => "source_unavailable",
            Self::Unavailable => "unavailable",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionError {
    pub code: ErrorCode,
    pub message: String,
    /// A machine-readable refinement of the stable error code, when known.
    pub reason: Option<&'static str>,
    pub children: Option<Vec<ev_protocol::ChildBlocker>>,
}

impl SessionError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            children: None,
            reason: None,
        }
    }
    pub(crate) fn child_blockers(message: &str, children: Vec<ev_protocol::ChildBlocker>) -> Self {
        Self {
            children: Some(children),
            ..Self::new(ErrorCode::ChildBlockers, message)
        }
    }
    pub fn unavailable(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Unavailable, message)
    }
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Invalid, message)
    }
    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(ErrorCode::Conflict, message)
    }
    pub(crate) fn steer_turn_mismatch() -> Self {
        Self {
            reason: Some("steer_turn_mismatch"),
            ..Self::conflict("the turn this input steers is not running")
        }
    }
    pub fn closed() -> Self {
        Self::new(ErrorCode::Closed, "the session is closed")
    }
    pub fn not_found() -> Self {
        Self::new(ErrorCode::NotFound, "no such session")
    }
}
impl fmt::Display for SessionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for SessionError {}
impl From<std::io::Error> for SessionError {
    fn from(e: std::io::Error) -> Self {
        Self::new(ErrorCode::Unavailable, e.to_string())
    }
}
impl From<ev_protocol::AuthorityError> for SessionError {
    fn from(error: ev_protocol::AuthorityError) -> Self {
        Self::invalid(error.to_string())
    }
}
impl From<serde_json::Error> for SessionError {
    fn from(e: serde_json::Error) -> Self {
        Self::invalid(e.to_string())
    }
}
pub type Result<T> = std::result::Result<T, SessionError>;

/// Keeps store codes, but dirty and cancelled are invalid and JSON errors say "invalid stored JSON".
pub(crate) fn dirty_as_invalid(error: ev_store::Error) -> SessionError {
    match error {
        ev_store::Error::Dirty(message) => SessionError::invalid(message),
        ev_store::Error::Json(error) => {
            SessionError::invalid(format!("invalid stored JSON: {error}"))
        }
        ev_store::Error::Cancelled => SessionError::invalid("operation cancelled"),
        other => dirty_as_conflict(other),
    }
}

/// Keeps store codes, but dirty is a conflict, cancelled is unavailable and JSON errors are bare.
pub(crate) fn dirty_as_conflict(error: ev_store::Error) -> SessionError {
    match error {
        ev_store::Error::NotFound(message) => SessionError::new(ErrorCode::NotFound, message),
        ev_store::Error::Conflict(message) | ev_store::Error::Dirty(message) => {
            SessionError::conflict(message)
        }
        ev_store::Error::Invalid(message) => SessionError::invalid(message),
        ev_store::Error::Json(error) => SessionError::invalid(error.to_string()),
        ev_store::Error::Io(error) => error.into(),
        ev_store::Error::Cancelled => SessionError::unavailable("operation cancelled"),
    }
}

/// Reports every store error as unavailable, with its display text.
#[allow(
    clippy::needless_pass_by_value,
    reason = "adapts owned errors for Result::map_err"
)]
pub(crate) fn store_unavailable(error: ev_store::Error) -> SessionError {
    SessionError::unavailable(error.to_string())
}
