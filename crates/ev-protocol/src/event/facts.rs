//! What a tool's result says about its work, for a viewer to show without
//! reading the result's text.
use super::{DelegationReason, Plan, PlanProposal};
use serde::{Deserialize, Serialize};

/// What a tool call did, for the viewer to show without parsing the
/// result text. A call sets at most one field, except that a shell run
/// may add `tests`, a file change may add `diff`, and a subagent wait
/// may add `subagents`; unknown kinds are ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Facts {
    pub shell: Option<ShellFacts>,
    /// A test run the shell command reported; dropped when malformed.
    #[serde(deserialize_with = "lenient")]
    pub tests: Option<TestFacts>,
    pub edit: Option<EditFacts>,
    /// The hunks of a file change; dropped when malformed.
    #[serde(deserialize_with = "lenient")]
    pub diff: Option<DiffFacts>,
    pub read: Option<ReadFacts>,
    pub search: Option<SearchFacts>,
    pub subagent: Option<SubagentFacts>,
    /// All results named by a multi-child Wait; `subagent` still names the first.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub subagents: Vec<SubagentFacts>,
    pub plan: Option<Plan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<PlanProposal>,
}

/// One observation of a shell process; `exit_code` is `None` while it runs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ShellFacts {
    pub id: String,
    pub exit_code: Option<i64>,
    pub duration_ms: i64,
    pub background: bool,
    pub output_bytes: u64,
    pub output_lines: u64,
    pub truncated: bool,
}

/// Decodes a value or nothing, so a malformed optional fact never fails
/// its message.
pub(super) fn lenient<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = serde_json::Value::deserialize(d)?;
    Ok(serde_json::from_value(value).ok())
}

// test case statuses.
pub const TEST_FAIL: &str = "fail";

pub const TEST_SKIP: &str = "skip";

/// A test run a shell command reported: the cases of each file (or
/// package) and the totals.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct TestFacts {
    /// go, cargo, pytest, jest, or vitest.
    pub runner: String,
    pub files: Vec<TestFile>,
    pub totals: TestTotals,
}

/// One file, package, or test binary; `tests` may count more cases than
/// `cases` lists when the runner does not list passing ones.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct TestFile {
    pub file: String,
    pub tests: u64,
    pub cases: Vec<TestCase>,
}

impl TestFile {
    pub fn failed(&self) -> usize {
        self.cases.iter().filter(|c| c.failed()).count()
    }
}

/// One test: `pass`, `fail`, or `skip`, with why it failed or was
/// skipped.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct TestCase {
    pub name: String,
    pub status: String,
    pub duration_ms: i64,
    pub message: String,
    pub location: String,
}

impl TestCase {
    pub fn failed(&self) -> bool {
        self.status == TEST_FAIL
    }
}

/// The case counts of a run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct TestTotals {
    pub tests: u64,
    pub passed: u64,
    pub failed: u64,
    pub skipped: u64,
}

/// A file that `edit_file` or `write_file` changed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct EditFacts {
    pub path: String,
    pub added: u64,
    pub removed: u64,
    pub created: bool,
    /// The content before and after the change, by hash.
    pub before_hash: String,
    pub after_hash: String,
    /// The bounded first version retained by the server for net changes.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub before: String,
}

/// How a session changed one file, from before its first change to now:
/// `net` when the server can vouch for it, and `note` when the reader
/// should know more, such as a change made elsewhere.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct FileChange {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub human_edits: Option<u32>,
    pub path: String,
    pub edits: u64,
    pub created: bool,
    pub added: u64,
    pub removed: u64,
    pub net: Option<DiffFacts>,
    /// In the summary view, whether the file has net line counts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub net_available: Option<bool>,
    pub note: String,
}

/// How a file changed, as unified hunks numbered as the lines of the file
/// before and after; `more` counts the lines left out past the limit.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct DiffFacts {
    pub path: String,
    pub hunks: Vec<Hunk>,
    pub more: u64,
}

/// One changed region with its context. A range starts at its first
/// line, from 1, or at the line before it when empty. Each line starts
/// with ' ' for context, '-' when removed, or '+' when added.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct Hunk {
    pub old_start: u64,
    pub old_lines: u64,
    pub new_start: u64,
    pub new_lines: u64,
    /// The line above the hunk that names where it is, such as a
    /// function's signature.
    pub section: String,
    pub lines: Vec<String>,
}

/// The lines `read_file` returned, from 1; `end` is zero past the end.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct ReadFacts {
    pub path: String,
    pub start: u64,
    pub end: u64,
    pub total: u64,
}

/// The results of `glob_files` or `grep_files`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct SearchFacts {
    pub matches: u64,
    pub files: u64,
    pub limited: bool,
}

/// The child session of a `subagent` call and how its turn ended.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub struct SubagentFacts {
    pub child: String,
    pub machine: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<DelegationReason>,
}
