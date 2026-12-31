//! Lazy native MCP clients with execution-host trust and turn-owned resources.
mod config;
mod idle;
mod oauth;
mod runtime;
mod schema;
mod transport;

pub use config::{Config, Entry, OAuthConfig, Server, decode};
pub use oauth::Auth;
pub use runtime::{
    Builtin, Health, Manager, Match, ToolDefinition, ToolResult, nearest, tool_name,
};

use std::fmt;

pub(crate) const MAX_MESSAGE: usize = 50 << 20;
pub(crate) const MAX_ARGUMENTS: usize = 3200 << 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Message(String),
    Cancelled(&'static str),
}
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Message(text) => text.fmt(f),
            Self::Cancelled(text) => text.fmt(f),
        }
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        Self::Message(value.to_string())
    }
}
impl From<serde_json::Error> for Error {
    fn from(value: serde_json::Error) -> Self {
        Self::Message(value.to_string())
    }
}
pub type Result<T> = std::result::Result<T, Error>;
pub(crate) fn err(text: impl Into<String>) -> Error {
    Error::Message(text.into())
}
pub(crate) fn check_cancel(cancel: &std::sync::atomic::AtomicBool) -> Result<()> {
    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        Err(Error::Cancelled("MCP operation cancelled"))
    } else {
        Ok(())
    }
}
pub(crate) fn digest(bytes: &[u8]) -> String {
    use sha2::Digest;
    use std::fmt::Write;
    sha2::Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut text, byte| {
            let _ = write!(text, "{byte:02x}");
            text
        })
}
