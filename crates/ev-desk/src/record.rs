//! The viewer's own presentation state: small JSON files beside the
//! server's socket, in `$EV_STATE`.
//!
//! None of these records is an authority. A session is its journal; a
//! record only lets a relaunch look like the window you left. When you add
//! state, ask whether the server could lose it without the session
//! changing: if not, it belongs in an event, not here.
//!
//! | File | Type | Holds |
//! | --- | --- | --- |
//! | `view-layout.json` | [`Layout`] | sidebar and inspector widths and visibility |
//! | `view-seen.json` | [`Seen`] | when the reader last saw each session |
//! | `view-placement.json` | [`Placement`] | the machine last chosen for each project |
//! | `view-shortcuts.json` | [`crate::shortcuts`] | key overrides, edited by hand too |
//! | `view-reviews/MACHINE-SESSION.json` | [`Drafts`] | unsent review comments |
//! | `view-fork-intents/TARGET.json` | [`ForkIntent`] | a pending fork and its retry identity |
//! | `view-workbench/workbench.json` | [`WorkbenchFile`] | tabs, columns, folds, scroll anchors, drafts |
//!
//! Rules, for every file:
//!
//! - A missing or unreadable record reads as empty. It is never an error
//!   for the user; the reason is logged to stderr with the path.
//! - A write is atomic (temporary file, fsync, rename), mode 0600 in a
//!   directory of mode 0700. The UI thread never writes: it hands values
//!   to the [`Recorder`], which debounces, coalesces by file, and writes
//!   on its own thread. A fork intent is the exception: it must be on disk
//!   before the request it guards, so it is written at once.
//! - Compatibility with the old `ev-view`, which may run beside this one
//!   during the transition: field names and shapes are the old ones, and
//!   a field this version does not know survives a rewrite in an `extra`
//!   map. The one shape that changes is folds and scroll anchors in the
//!   workbench, which are keyed by row id here and by index there; see
//!   [`workbench`].

use std::path::{Path, PathBuf};

pub mod atomic;
#[cfg(test)]
mod compat;
pub(crate) mod draft_payload;
pub mod layout;
pub(crate) mod recorder;
mod seen;
mod small;
pub mod workbench;

pub use layout::{Compact, Layout};
pub use recorder::{Busy, DELAY, Failure, FlushError, Recorder};
pub use seen::Seen;
pub use small::{Drafts, ForkIntent, Placement};
pub use workbench::WorkbenchFile;

/// The record files under one state directory.
#[derive(Clone, Debug)]
pub struct Records {
    state: PathBuf,
}

impl Records {
    /// The records of `state`, normally `$EV_STATE`.
    pub fn new(state: impl Into<PathBuf>) -> Self {
        Self {
            state: state.into(),
        }
    }

    /// `view-layout.json`.
    pub fn layout(&self) -> PathBuf {
        self.state.join("view-layout.json")
    }

    /// `view-seen.json`.
    pub fn seen(&self) -> PathBuf {
        self.state.join("view-seen.json")
    }

    /// `view-placement.json`.
    pub fn placement(&self) -> PathBuf {
        self.state.join("view-placement.json")
    }

    /// `view-shortcuts.json`.
    pub fn shortcuts(&self) -> PathBuf {
        self.state.join("view-shortcuts.json")
    }

    /// `view-reviews/`.
    pub fn reviews(&self) -> PathBuf {
        self.state.join("view-reviews")
    }

    /// `view-fork-intents/`.
    pub fn fork_intents(&self) -> PathBuf {
        self.state.join("view-fork-intents")
    }

    /// `view-workbench/`.
    pub fn workbench_directory(&self) -> PathBuf {
        self.state.join("view-workbench")
    }

    /// `view-workbench/workbench.json`.
    pub fn workbench(&self) -> PathBuf {
        self.workbench_directory().join("workbench.json")
    }

    /// The directory all of them are in.
    pub fn state(&self) -> &Path {
        &self.state
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_the_documented_ones() {
        let records = Records::new("/s");
        let names: Vec<PathBuf> = vec![
            records.layout(),
            records.seen(),
            records.placement(),
            records.shortcuts(),
            records.reviews(),
            records.fork_intents(),
            records.workbench_directory(),
            records.workbench(),
        ];
        let expected = [
            "/s/view-layout.json",
            "/s/view-seen.json",
            "/s/view-placement.json",
            "/s/view-shortcuts.json",
            "/s/view-reviews",
            "/s/view-fork-intents",
            "/s/view-workbench",
            "/s/view-workbench/workbench.json",
        ];
        assert_eq!(names, expected.map(PathBuf::from));
    }
}
