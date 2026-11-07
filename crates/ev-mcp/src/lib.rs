//! Lazy native MCP clients with execution-host trust and turn-owned resources.
mod config;
mod oauth;
mod runtime;
mod transport;

pub use config::{Config, Entry, OAuthConfig, Server, decode};
pub use oauth::Auth;
pub use runtime::{Health, Manager, Match, ToolDefinition, ToolResult};

use std::fmt;

pub(crate) const MAX_MESSAGE: usize = 2 << 20;
pub(crate) const MAX_ARGUMENTS: usize = 128 << 10;
/// A selection's reply is what a restart restores from, and a tool's reply
/// is cut at this size (`MAX_OUTPUT` in ev-tools).
pub(crate) const MAX_SELECTION: usize = 64 << 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(pub String);
impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
impl std::error::Error for Error {}
impl From<std::io::Error> for Error {
    fn from(value: std::io::Error) -> Self {
        Self(value.to_string())
    }
}
impl From<serde_json::Error> for Error {
    fn from(value: serde_json::Error) -> Self {
        Self(value.to_string())
    }
}
pub type Result<T> = std::result::Result<T, Error>;
pub(crate) fn err(text: impl Into<String>) -> Error {
    Error(text.into())
}
pub(crate) fn check_cancel(cancel: &std::sync::atomic::AtomicBool) -> Result<()> {
    if cancel.load(std::sync::atomic::Ordering::Acquire) {
        Err(err("MCP operation cancelled"))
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
