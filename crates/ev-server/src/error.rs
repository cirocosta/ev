//! The error every route answers with, and its JSON body.
use std::fmt;

use axum::http::{HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use serde_json::json;

#[derive(Debug)]
pub struct ServerError {
    pub(crate) status: StatusCode,
    pub(crate) code: String,
    pub(crate) message: String,
    reason: Option<&'static str>,
    children: Option<Vec<ev_protocol::ChildBlocker>>,
    /// The `Allow` header of a 405.
    pub(crate) allow: Option<String>,
}
impl ServerError {
    pub(crate) fn new(status: StatusCode, code: &str, message: impl Into<String>) -> Self {
        Self {
            status,
            code: code.into(),
            message: message.into(),
            allow: None,
            children: None,
            reason: None,
        }
    }
    pub(crate) fn method_not_allowed(allowed: &[&str]) -> Self {
        Self {
            allow: Some(allowed.join(", ")),
            ..Self::new(
                StatusCode::METHOD_NOT_ALLOWED,
                "invalid",
                "the route does not take this method",
            )
        }
    }
    pub(crate) fn invalid(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid", message)
    }
    pub(crate) fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "conflict", message)
    }
    pub(crate) fn info_settings(error: ev_provider::Error) -> Self {
        Self {
            reason: Some("provider_settings"),
            ..Self::from(error)
        }
    }
    pub(crate) fn session_page_changed() -> Self {
        Self {
            reason: Some("session_page_changed"),
            ..Self::conflict("session listing changed; restart paging")
        }
    }
    pub(crate) fn session_page_row_too_large() -> Self {
        Self {
            reason: Some("session_page_row_too_large"),
            ..Self::internal("session row exceeds page byte limit")
        }
    }
    pub(crate) fn internal(message: impl Into<String>) -> Self {
        Self::new(StatusCode::INTERNAL_SERVER_ERROR, "internal", message)
    }
    pub(crate) fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }
    pub(crate) fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not_found", message)
    }
}
impl fmt::Display for ServerError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}
impl std::error::Error for ServerError {}
impl From<std::io::Error> for ServerError {
    fn from(e: std::io::Error) -> Self {
        if e.kind() == std::io::ErrorKind::NotFound {
            return Self::not_found("no such file or directory");
        }
        Self::internal(e.to_string())
    }
}
impl ServerError {
    /// The failure to open a path the caller named. What the path itself
    /// caused is the caller's to fix, so it is no server fault; the same
    /// failure on the server's own files stays one.
    pub(crate) fn path(errno: rustix::io::Errno) -> Self {
        use rustix::io::Errno;
        match errno {
            Errno::ACCESS => Self::forbidden("permission denied"),
            Errno::NOTDIR | Errno::ISDIR => Self::invalid("the path names another kind of file"),
            Errno::LOOP => Self::invalid("the path crosses a symbolic link"),
            errno => std::io::Error::from(errno).into(),
        }
    }
}
/// A worker that panicked or was cancelled. The cause goes to the log:
/// a panic's text may name local paths, which a caller must not read.
impl From<tokio::task::JoinError> for ServerError {
    fn from(error: tokio::task::JoinError) -> Self {
        eprintln!("ev: request worker failed: {error}");
        Self::internal("the request's worker failed; see the server log")
    }
}
impl From<ev_session::SessionError> for ServerError {
    fn from(e: ev_session::SessionError) -> Self {
        use ev_session::ErrorCode;
        let status = match e.code {
            ErrorCode::NotFound => StatusCode::NOT_FOUND,
            ErrorCode::Closed => StatusCode::GONE,
            ErrorCode::ArchiveIncarnationMismatch
            | ErrorCode::ArchiveTurnMismatch
            | ErrorCode::ChildBlockers
            | ErrorCode::Conflict
            | ErrorCode::NotController
            | ErrorCode::Cursor => StatusCode::CONFLICT,
            ErrorCode::SourceUnavailable | ErrorCode::Unavailable => {
                StatusCode::SERVICE_UNAVAILABLE
            }
            ErrorCode::SavedUncertain => StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Forbidden => StatusCode::FORBIDDEN,
            ErrorCode::Cancelled | ErrorCode::Invalid => StatusCode::BAD_REQUEST,
        };
        Self {
            children: e.children,
            reason: e.reason,
            ..Self::new(status, e.code.as_str(), e.message)
        }
    }
}
impl From<ev_provider::Error> for ServerError {
    fn from(e: ev_provider::Error) -> Self {
        match e {
            ev_provider::Error::Conflict => Self::conflict(e.to_string()),
            ev_provider::Error::Io(_) => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "unavailable",
                "provider settings unavailable; check the executing server configuration",
            ),
            _ => Self::invalid(e.to_string()),
        }
    }
}
impl From<ev_store::Error> for ServerError {
    fn from(error: ev_store::Error) -> Self {
        match error {
            ev_store::Error::Conflict(message) | ev_store::Error::Dirty(message) => {
                Self::conflict(message)
            }
            ev_store::Error::NotFound(message) => Self::not_found(message),
            ev_store::Error::Invalid(message) => Self::invalid(message),
            ev_store::Error::Io(error) => error.into(),
            ev_store::Error::Cancelled => {
                Self::new(StatusCode::BAD_REQUEST, "cancelled", error.to_string())
            }
            // what the server stored, not what the caller sent.
            ev_store::Error::Json(_) => Self::internal(error.to_string()),
        }
    }
}
/// Discovery and the Tailscale daemon failing is no fault of the request.
impl From<ev_remote::Error> for ServerError {
    fn from(error: ev_remote::Error) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            error.to_string(),
        )
    }
}
impl From<ev_remote::ssh::Refusal> for ServerError {
    fn from(refusal: ev_remote::ssh::Refusal) -> Self {
        match refusal {
            ev_remote::ssh::Refusal::Conflict => {
                Self::conflict("the operation id was used for another request; use a new id")
            }
            ev_remote::ssh::Refusal::Invalid(error) => Self::invalid(error.to_string()),
        }
    }
}
impl From<ev_mcp::Error> for ServerError {
    fn from(error: ev_mcp::Error) -> Self {
        Self::invalid(error.to_string())
    }
}
impl IntoResponse for ServerError {
    fn into_response(self) -> Response {
        let mut body = json!({"error":self.message,"code":self.code});
        if let Some(reason) = self.reason {
            body["reason"] = json!(reason);
        }
        if let Some(children) = self.children {
            body["children"] = json!(children);
        }
        let mut response = (self.status, axum::Json(body)).into_response();
        if let Some(allow) = self
            .allow
            .and_then(|allow| HeaderValue::from_str(&allow).ok())
        {
            response.headers_mut().insert("Allow", allow);
        }
        response
    }
}
