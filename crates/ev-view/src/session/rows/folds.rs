//! What a reader opened or folded, which persists with the session.

use ev_protocol::Turn;
use rustc_hash::FxHashSet;

use super::TestRow;
use crate::session::Key;

/// What a reader opened or folded.
#[derive(Debug, Default, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Folds {
    /// activity sections whose state differs from `compact`: the
    /// exceptions a reader or a reveal made to the mode.
    #[serde(default)]
    pub(in crate::session) activities: FxHashSet<Key>,
    /// the compact mode `activities` are exceptions to; a state saved
    /// before the mode existed reads as off, where the set held collapses.
    #[serde(default)]
    pub(in crate::session) compact: bool,
    pub(in crate::session) setup: rustc_hash::FxHashSet<usize>,
    /// Tool calls whose output, or child, shows.
    pub(in crate::session) calls: rustc_hash::FxHashSet<Key>,
    /// Turns shown open, by entry; the others show as one line.
    pub(in crate::session) open: rustc_hash::FxHashSet<usize>,
    /// Prompts and open calls that show all of their text, not only its
    /// start.
    pub(in crate::session) full: rustc_hash::FxHashSet<Key>,
    /// explicit previews survive replay; automatically opened answers do not become saved choices.
    #[serde(default)]
    pub(in crate::session) preview: rustc_hash::FxHashSet<Key>,
    #[serde(skip)]
    pub(in crate::session) auto_full: rustc_hash::FxHashSet<Key>,
    /// the newest answer is never a collapsible preview.
    #[serde(skip)]
    pub(in crate::session) latest: Option<Key>,
    /// Structured results shown as raw output, or programs shown as source,
    /// independently of the text cap.
    pub(in crate::session) raw: rustc_hash::FxHashSet<Key>,
    /// Process origins explicitly opened as their original tool observations.
    #[serde(default)]
    pub(in crate::session) shells: rustc_hash::FxHashSet<Key>,
    #[serde(default)]
    pub(in crate::session) mcp_sections: rustc_hash::FxHashSet<(Key, u8)>,
    /// Plans the reader opened or folded, by their first call: a plan is
    /// open while its turn runs, and folds once the turn ends.
    pub(in crate::session) plans: rustc_hash::FxHashSet<Key>,
    /// Files and cases of test runs the reader opened or folded, by call,
    /// file, and case: those that failed open, the others fold.
    pub(in crate::session) tests: rustc_hash::FxHashSet<(Key, usize, Option<usize>)>,
    /// Diagrams shown as their source, by message and source hash.
    pub(in crate::session) sources: rustc_hash::FxHashSet<(Key, u64)>,
}

impl Folds {
    /// Whether an activity section shows only its header.
    pub(in crate::session) fn activity_collapsed(&self, key: Key) -> bool {
        // the set is often empty, and hashing a key costs more than the check.
        self.compact != (!self.activities.is_empty() && self.activities.contains(&key))
    }

    /// Opens a section without changing the mode, as a jump does.
    pub(in crate::session) fn reveal_activity(&mut self, key: Key) {
        if self.compact {
            self.activities.insert(key);
        } else {
            self.activities.remove(&key);
        }
    }

    /// Follows `compact` from now on. Without `keep`, as the toggle does,
    /// every section follows it, even in a state already under it, such
    /// as a restore still to land. With `keep`, those sections keep what
    /// they show and later ones follow; a state already under the mode
    /// keeps its exceptions.
    pub(in crate::session) fn set_compact(&mut self, compact: bool, keep: Option<&[Key]>) {
        match keep {
            Some(_) if self.compact == compact => {}
            Some(keys) => {
                self.activities = (keys.iter().copied())
                    .filter(|key| self.activity_collapsed(*key) != compact)
                    .collect();
            }
            None => self.activities.clear(),
        }
        self.compact = compact;
    }

    pub(in crate::session) fn text_full(&self, key: Key) -> bool {
        self.latest == Some(key)
            || self.full.contains(&key)
            || (self.auto_full.contains(&key) && !self.preview.contains(&key))
    }

    /// The streaming answer will land as `to`, no longer `from`, and takes
    /// what it shows along: `from` now names the item that landed.
    pub(in crate::session) fn move_stream(&mut self, from: Key, to: Key) {
        let moved = |key: Key| if key == from { to } else { key };
        self.latest = self.latest.map(moved);
        for set in [&mut self.auto_full, &mut self.full, &mut self.preview] {
            if set.remove(&from) {
                set.insert(to);
            }
        }
        self.sources = (self.sources.drain())
            .map(|(key, hash)| (moved(key), hash))
            .collect();
    }

    pub(in crate::session) fn plan_open(&self, turn: &Turn, key: Key) -> bool {
        turn.end.is_none() != self.plans.contains(&key)
    }

    /// Whether a call's tests show their files: those of a run that
    /// failed do until the reader folds them, the others once opened.
    pub(in crate::session) fn tests_open(&self, key: Key, failed: bool) -> bool {
        failed != self.calls.contains(&key)
    }

    pub(in crate::session) fn test_open(&self, row: TestRow, failed: bool) -> bool {
        failed != self.tests.contains(&(row.key(), row.file, row.case))
    }

    /// Whether a file-edit diff shows unless the reader chose otherwise.
    pub(in crate::session) fn diff_open(
        &self,
        key: Key,
        cwd: &str,
        tool: &ev_protocol::ToolCallItem,
    ) -> bool {
        Self::diff_default(cwd, tool) != self.calls.contains(&key)
    }

    /// Whether a file-edit diff shows before the reader chooses: when it
    /// edits a file within the session directory.
    pub(in crate::session) fn diff_default(cwd: &str, tool: &ev_protocol::ToolCallItem) -> bool {
        let path = tool
            .result
            .as_ref()
            .and_then(|result| result.facts.as_ref())
            .and_then(|facts| facts.edit.as_ref())
            .map(|edit| edit.path.as_str())
            .filter(|path| !path.is_empty())
            .or_else(|| {
                tool.call
                    .arguments
                    .get("path")
                    .and_then(|path| path.as_str())
            });
        path.is_some_and(|path| super::paths::diff_inside(cwd, path))
    }
}
