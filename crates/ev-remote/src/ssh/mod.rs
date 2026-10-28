//! Literal SSH configuration suggestions, owned private tunnels and setup,
//! and session pods on machines reached over SSH.

mod onboarding;
mod pod;
mod pool;
mod process;
mod scan;
mod tunnel;

pub use onboarding::{Onboarding, Operation, Refusal, Request};
pub use pod::Ssh;
pub use pool::WorkerPool;
pub use scan::{Alias, Aliases, scan_aliases};
pub use tunnel::{Tunnel, Worker, read_workers};

use crate::Error;
use std::path::Path;

pub fn valid_alias(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && (value.as_bytes()[0].is_ascii_alphanumeric() || value.as_bytes()[0] == b'_')
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.' | b'@' | b'-'))
}

fn literal_alias(value: &str) -> bool {
    valid_alias(value)
}

pub fn validate_path(value: &str, optional: bool) -> Result<(), Error> {
    if value.is_empty() && optional {
        return Ok(());
    }
    if !Path::new(value).is_absolute()
        || value.len() > 1024
        || value.contains([':', '%', '$'])
        || value.chars().any(char::is_control)
    {
        return Err(Error("use an absolute literal path without colons, percent signs, dollar signs or control characters".into()));
    }
    Ok(())
}

pub fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\"'\"'"))
}
