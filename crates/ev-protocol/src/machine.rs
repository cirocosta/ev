//! Optional execution-host health measurements.
use serde::{Deserialize, Serialize};

/// Capacity of the filesystem containing the server's state directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Disk {
    /// The server state path used to select the filesystem, not a mount inventory.
    pub path: String,
    /// Total filesystem capacity in bytes.
    pub total: u64,
    /// Bytes available to the server account, excluding reserved space.
    pub available: u64,
}
