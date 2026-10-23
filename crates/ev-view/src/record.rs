//! The viewer's own records: small JSON files beside the local server's
//! socket, in `$EV_STATE`, read when the window opens and written after
//! a change. A record that is missing or unreadable reads as none, and a
//! failed write only costs what the record held.

use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;

/// Where the record `name` lives, such as `view-seen.json`.
pub fn path(name: impl AsRef<Path>) -> Option<PathBuf> {
    ev_client::default_socket()
        .parent()
        .map(|dir| dir.join(name))
}

/// The record at `path`, if there is one that reads.
pub fn load<T: DeserializeOwned>(path: Option<&Path>) -> Option<T> {
    let bytes = std::fs::read(path?).ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Writes a record through a temporary file, so that a crash never
/// leaves half of one.
pub fn save((path, bytes): (PathBuf, Vec<u8>)) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("json.tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, &path);
    }
}
