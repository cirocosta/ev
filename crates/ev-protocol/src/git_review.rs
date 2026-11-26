//! Read-only Git review on a host's worktree. Ref names are for display
//! and selection. Object IDs pin subsequent requests to the same trees.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repository {
    /// Route that answered discovery. Filled in by the live client.
    #[serde(default)]
    pub machine: String,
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

/// The configured GitHub identity of the selected worktree, without credentials.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct GitHubRepository {
    pub web_url: String,
    pub owner: String,
    pub name: String,
}

/// Both object formats supported by Git use a full, lowercase hex ID.
pub fn valid_commit(id: &str) -> bool {
    matches!(id.len(), 40 | 64) && crate::is_lower_hex(id, id.len())
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Query {
    pub root: String,
    pub operation: Operation,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    Checkouts,
    Discover,
    GitHubRepository,
    History { scope: HistoryScope, offset: usize },
    Commit { id: String },
    Files { trees: Trees },
    Patch { trees: Trees, path: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum HistoryScope {
    /// The reachable history of refs captured when the tab opened.
    Tips {
        commits: Vec<String>,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        search: String,
    },
    /// Reachable from head and not base, in review order.
    Range { base: String, head: String },
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trees {
    /// Absent for a patch against the empty tree of a root commit.
    pub base: Option<String>,
    pub head: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum Answer {
    Checkouts(Checkouts),
    Repository(Repository),
    GitHubRepository(GitHubRepository),
    History(History),
    Commit(Commit),
    Files(Vec<File>),
    Patch(Patch),
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkouts {
    /// Route that answered the listing. Filled in by the live client.
    #[serde(default)]
    pub machine: String,
    pub directories: Vec<String>,
    pub truncated: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct History {
    pub commits: Vec<Commit>,
    pub next: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<usize>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub id: String,
    pub parents: Vec<String>,
    pub author: String,
    pub date: String,
    pub subject: String,
    pub message: String,
}

impl Commit {
    pub fn trees(&self) -> Trees {
        Trees {
            base: self.parents.first().cloned(),
            head: self.id.clone(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct File {
    pub path: String,
    pub status: FileStatus,
    pub added: u64,
    pub removed: u64,
    pub binary: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unreadable_path: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<ModeChange>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    Added,
    Modified,
    Deleted,
    TypeChanged,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeChange {
    pub before: String,
    pub after: String,
}

/// Git-specific metadata stays separate from the hunk's numbered lines.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Patch {
    pub diff: crate::DiffFacts,
    #[serde(default)]
    pub unreadable_text: bool,
    #[serde(default)]
    pub no_newline_before: bool,
    #[serde(default)]
    pub no_newline_after: bool,
}
