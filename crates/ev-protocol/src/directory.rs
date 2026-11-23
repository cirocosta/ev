use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// The error code of a host listing refused because every reader is taken.
/// The same request may be sent again.
pub const DIRECTORY_BUSY: &str = "directory_busy";

/// Names of immediate folders on a trusted host, without file or Git data.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct HostDirectories {
    pub names: Vec<String>,
    pub truncated: bool,
}

/// A bounded live view of a session-relative directory.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct DirectoryListing {
    pub path: String,
    pub entries: Vec<FileEntry>,
    pub truncated: bool,
    /// The entries carry no git status: ask for a [`DirectoryStatus`].
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub git_deferred: bool,
}

/// An ordinary file or directory, never a symbolic link.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct FileEntry {
    pub name: String,
    pub directory: bool,
    /// Live working-tree status, not an edit attributed to this session.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub git_status: String,
}

/// Live working-tree status of the names in one directory; clean names
/// are absent.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct DirectoryStatus {
    pub path: String,
    pub entries: HashMap<String, String>,
}
