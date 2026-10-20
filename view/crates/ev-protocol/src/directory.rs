use serde::{Deserialize, Serialize};

/// A bounded live view of a session-relative directory.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct DirectoryListing {
    pub path: String,
    pub entries: Vec<FileEntry>,
    pub truncated: bool,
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
