//! Machine lifecycle ownership, separate from session logs.
//!
//! Recorded authority is never a claim of current process liveness. The runtime
//! owns concrete effects; the cluster supervisor orders them after durable intent.

pub mod cluster;
#[cfg(target_os = "linux")]
mod fsutil;
pub mod runtime;
#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod testutil;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("machine journal I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("machine journal codec: {0}")]
    Codec(#[from] serde_json::Error),
    #[error("invalid machine transition: {0}")]
    Fold(#[from] ev_protocol::machine::FoldError),
    #[error("invalid machine journal: {0}")]
    Invalid(&'static str),
    #[error("machine journal has an exclusive writer")]
    Locked,
    #[error("machine journal is full; retain it and stop the worker")]
    Full,
    #[error("machine journal durability is uncertain; close and recover before retrying")]
    Poisoned,
    #[error("machine operation canceled")]
    Canceled,
    #[error("machine asset download: {0}")]
    Download(&'static str),
    #[error("machine owner: {0}")]
    Owner(&'static str),
    #[error("machine worker: {0}")]
    Worker(String),
    #[error(transparent)]
    Runtime(#[from] runtime::Error),
    #[error("machine journals are unsupported on this platform")]
    Unsupported,
}
