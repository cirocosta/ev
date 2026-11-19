//! Read-only Git review on a host's worktree. Ref names are for display
//! and selection. Object IDs pin subsequent requests to the same trees.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repository {
    pub root: String,
    pub head: Option<String>,
    pub branch: Option<String>,
    pub refs: Vec<Reference>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reference {
    /// Fully qualified, so a tag and a branch with the same name stay distinct.
    pub name: String,
    pub commit: String,
}

/// Both object formats supported by Git use a full, lowercase hex ID.
pub fn valid_commit(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && crate::is_lower_hex(id, id.len())
}
