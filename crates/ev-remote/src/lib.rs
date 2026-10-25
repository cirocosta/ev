//! Private host transports and verified worker installation.
//!
//! This crate owns only its subprocesses and temporary directories. It never
//! changes the caller's SSH configuration or admits a new host key.

pub mod bundle;
pub mod discovery;
pub mod docker;
mod exec;
mod http;
pub mod pod;
pub mod ssh;
pub mod tailnet;
pub mod worker;

use std::fmt;

#[derive(Debug, Clone)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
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
