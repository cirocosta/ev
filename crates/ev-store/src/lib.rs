//! Host-owned stores and managed Git resources. Session journals remain owned by
//! the session runtime; these stores never reconstruct or snapshot session state.

pub mod fs;
pub mod git_sources;
pub mod git_volumes;
pub mod instructions;
pub mod memory;
pub mod notify;
pub mod project;
pub mod routine;

use std::io;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Dirty(String),
    #[error("operation cancelled")]
    Cancelled,
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("invalid stored JSON: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

pub fn random_id(bytes: usize) -> Result<String> {
    let mut data = vec![0; bytes];
    getrandom::fill(&mut data).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(hex(&data))
}

pub(crate) fn hex(data: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(data.len() * 2);
    for value in data {
        write!(&mut out, "{value:02x}").expect("writing a String cannot fail");
    }
    out
}

pub(crate) fn valid_hex(value: &str, size: usize) -> bool {
    value.len() == size
        && value
            .bytes()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}

pub(crate) fn invalid(message: impl Into<String>) -> Error {
    Error::Invalid(message.into())
}
