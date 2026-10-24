//! Firecracker process ownership, not guest readiness or host provisioning.
//!
//! Start uses existing files only. Dropping a start future does not abandon its
//! child: a dedicated OS thread owns spawn, kill and reap, independent of Tokio's
//! lifetime. Dropping the last runtime handle requests forced cleanup; explicit
//! `close` also waits for it and reports errors. Neither path is a clean shutdown.

use std::path::PathBuf;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

pub const VERSION: &str = "1.17.0";

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("microVM I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid microVM configuration or evidence: {0}")]
    Invalid(&'static str),
    #[error("microVM disk is in use; stop its owner before retrying")]
    DiskBusy,
    #[error("microVM operation canceled")]
    Canceled,
    #[error("microVM operation exceeded its deadline")]
    Timeout,
    #[error("Firecracker API: {0}")]
    Api(&'static str),
    #[error("microVM worker failed: {0}")]
    Worker(String),
    #[error("microVM workers require Linux x86_64 with KVM")]
    Unsupported,
}

/// All ancestors must be operator-controlled. Start never creates backing disks,
/// downloads assets, changes networking, or substitutes missing storage.
#[derive(Debug)]
pub struct Config {
    pub id: String,
    pub executable: PathBuf,
    pub kernel: PathBuf,
    pub root_disk: PathBuf,
    pub data_disk: PathBuf,
    /// Must not exist. Record this incarnation before calling start.
    pub directory: PathBuf,
    pub cpus: u32,
    pub memory_mib: u32,
    /// A regular file, never a potentially blocking pipe. The caller retains it.
    pub log: Option<std::fs::File>,
}

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
mod linux;
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub(crate) use linux::{LaunchPrepared, check_disk};
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
pub use linux::{Runtime, RuntimeEvidence, observe_process, terminate_orphan};

/// Actual reaped result. Forced teardown cannot establish guest flush or health.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exit {
    pub code: Option<i32>,
    pub signal: Option<i32>,
    pub forced: bool,
}

/// The setup deadline is independent of any deadlines on the returned stream.
#[cfg(unix)]
pub async fn dial_vsock(
    path: &std::path::Path,
    port: u32,
    cancel: &CancellationToken,
) -> Result<tokio::net::UnixStream, Error> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    if port == 0 || port == u32::MAX {
        return Err(Error::Invalid("vsock port must be 1..4294967294"));
    }
    let exchange = async {
        let mut stream = tokio::net::UnixStream::connect(path).await?;
        stream
            .write_all(format!("CONNECT {port}\n").as_bytes())
            .await?;
        let mut line = Vec::with_capacity(14);
        for _ in 0..14 {
            let byte = stream.read_u8().await?;
            if byte == b'\n' {
                let text = std::str::from_utf8(&line)
                    .map_err(|_| Error::Api("invalid vsock acknowledgement"))?;
                let value = text.strip_prefix("OK ").and_then(|s| s.parse::<u32>().ok());
                if !value.is_some_and(|p| p > 0 && p != u32::MAX && text == format!("OK {p}")) {
                    return Err(Error::Api("invalid vsock acknowledgement"));
                }
                return Ok(stream);
            }
            line.push(byte);
        }
        Err(Error::Api("vsock acknowledgement exceeds 14 bytes"))
    };
    tokio::select! {
        biased;
        () = cancel.cancelled() => Err(Error::Canceled),
        result = tokio::time::timeout(Duration::from_secs(2), exchange) => result.map_err(|_| Error::Timeout)?,
    }
}

#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
mod unsupported;
#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
pub use unsupported::{Runtime, RuntimeEvidence, observe_process, terminate_orphan};

#[cfg(all(test, unix))]
mod tests;
