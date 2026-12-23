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
//! - A field this version does not know survives a rewrite in an `extra`
//!   map. Downgrading to the old `ev-view` reader is not supported.

use std::path::{Path, PathBuf};

pub mod atomic;
pub(crate) mod draft_payload;
pub mod layout;
pub(crate) mod recorder;
mod seen;
mod small;
pub mod workbench;

pub use layout::{Compact, Layout};
pub use recorder::{Busy, DELAY, Failure, FlushError, Recorder};
pub use seen::Seen;
pub use small::{CardOperation, Drafts, ForkIntent, Placement};
pub use workbench::WorkbenchFile;

pub(crate) struct OpenWorkbench {
    pub loaded: workbench::Loaded,
    pub layout: Layout,
    pub seen: Seen,
    pub writer_lock: Option<WorkbenchLock>,
}

/// Owns the isolated workbench's exclusive lock. Closing our descriptor
/// is not enough if a concurrently forked child inherited it before exec.
pub(crate) struct WorkbenchLock(std::fs::File);

impl Drop for WorkbenchLock {
    fn drop(&mut self) {
        // Unlock the shared open file description explicitly; an inherited
        // descriptor is not another writer. Then close this descriptor.
        if let Err(error) = self.0.unlock() {
            eprintln!("ev-view: cannot unlock workbench: {error}");
        }
    }
}

/// The record files under one state directory.
#[derive(Clone, Debug)]
pub struct Records {
    state: PathBuf,
    isolated: bool,
    #[cfg(feature = "probe")]
    draft_read_gate: Option<std::sync::Arc<DraftReadGate>>,
}

/// Holds payload reads from a fixture's records until the test releases them.
#[cfg(feature = "probe")]
#[derive(Debug, Default)]
pub struct DraftReadGate {
    started: std::sync::atomic::AtomicUsize,
    released: std::sync::Mutex<bool>,
    wake: std::sync::Condvar,
}

#[cfg(feature = "probe")]
impl DraftReadGate {
    pub fn started(&self) -> usize {
        self.started.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub fn release(&self) {
        *self.released.lock().unwrap() = true;
        self.wake.notify_all();
    }

    fn pass(&self) -> std::io::Result<()> {
        self.started
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (released, _) = self
            .wake
            .wait_timeout_while(
                self.released.lock().unwrap(),
                std::time::Duration::from_secs(5),
                |released| !*released,
            )
            .unwrap();
        if *released {
            Ok(())
        } else {
            Err(std::io::Error::other("test did not release payload read"))
        }
    }
}

impl Records {
    /// The records of `state`, normally `$EV_STATE`.
    pub fn new(state: impl Into<PathBuf>) -> Self {
        Self {
            state: state.into(),
            isolated: false,
            #[cfg(feature = "probe")]
            draft_read_gate: None,
        }
    }

    #[cfg(feature = "probe")]
    #[must_use]
    pub fn with_draft_read_gate(mut self, gate: std::sync::Arc<DraftReadGate>) -> Self {
        self.draft_read_gate = Some(gate);
        self
    }

    pub(crate) fn isolated(mut self) -> Self {
        self.isolated = true;
        self
    }

    pub(crate) fn open_workbench(&self) -> std::io::Result<OpenWorkbench> {
        use rustix::fs::{Mode, OFlags, open, openat};
        use std::os::unix::fs::MetadataExt;

        if !self.isolated {
            return Ok(OpenWorkbench {
                loaded: WorkbenchFile::load(&self.workbench()),
                layout: Layout::load(&self.layout()),
                seen: Seen::load(&self.seen()),
                writer_lock: None,
            });
        }
        let path = self.workbench_directory();
        let lock = || -> std::io::Result<_> {
            atomic::private_directory(&path)?;
            let flags = OFlags::NOFOLLOW | OFlags::CLOEXEC;
            let dir = std::fs::File::from(open(&path, flags | OFlags::DIRECTORY, Mode::empty())?);
            let uid = rustix::process::geteuid().as_raw();
            let meta_dir = dir.metadata()?;
            if meta_dir.uid() != uid || meta_dir.mode() & 0o077 != 0 {
                return Err(std::io::Error::other("workbench directory is not private"));
            }
            let file = std::fs::File::from(openat(
                &dir,
                "writer.lock",
                flags | OFlags::RDWR | OFlags::CREATE | OFlags::NONBLOCK,
                Mode::RUSR | Mode::WUSR,
            )?);
            let meta = file.metadata()?;
            if !meta.is_file() || meta.uid() != uid || meta.mode() & 0o077 != 0 || meta.nlink() != 1
            {
                return Err(std::io::Error::other(
                    "workbench lock is not a private regular file",
                ));
            }
            file.try_lock().map_err(|err| match err {
                std::fs::TryLockError::WouldBlock => std::io::Error::new(
                    std::io::ErrorKind::WouldBlock,
                    "another viewer owns this workbench; close it and retry",
                ),
                std::fs::TryLockError::Error(err) => err,
            })?;
            let writer_lock = WorkbenchLock(file);
            // Compare resolved directory identities: a relative legacy link can
            // name this directory just as an absolute link can.
            match std::fs::metadata(self.state.join("view-workbench")) {
                Ok(legacy) if legacy.dev() == meta_dir.dev() && legacy.ino() == meta_dir.ino() => {
                    return Err(std::io::Error::other(
                        "legacy workbench aliases the isolated store",
                    ));
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            let loaded = workbench::WorkbenchFile::load_isolated(&dir).map_err(|error| {
                std::io::Error::new(error.kind(), format!("workbench.json: {error}"))
            })?;
            Ok(OpenWorkbench {
                loaded,
                layout: atomic::read_json_at::<Layout>(&dir, &self.layout())?
                    .unwrap_or_default()
                    .clamped(),
                seen: atomic::read_json_at(&dir, &self.seen())?
                    .unwrap_or_else(|| Seen::new(chrono::Utc::now().fixed_offset())),
                writer_lock: Some(writer_lock),
            })
        };
        lock().map_err(|err| std::io::Error::new(err.kind(), format!("{}: {err}", path.display())))
    }

    /// `view-layout.json`.
    pub fn layout(&self) -> PathBuf {
        self.viewer_state_record("view-layout.json")
    }

    /// `view-seen.json`.
    pub fn seen(&self) -> PathBuf {
        self.viewer_state_record("view-seen.json")
    }

    fn viewer_state_record(&self, name: &str) -> PathBuf {
        if self.isolated {
            self.workbench_directory().join(name)
        } else {
            self.state.join(name)
        }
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

    /// `view-question-operations/`: card operations on their way.
    pub fn question_operations(&self) -> PathBuf {
        self.state.join("view-question-operations")
    }

    /// `view-workbench/`.
    pub fn workbench_directory(&self) -> PathBuf {
        self.state.join(if self.isolated {
            "view-workbench-v2"
        } else {
            "view-workbench"
        })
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
    #[test]
    fn closing_the_workbench_owner_releases_an_inherited_descriptor() {
        let dir = tempfile::tempdir().unwrap();
        let records = Records::new(dir.path()).isolated();
        let opened = records.open_workbench().unwrap();
        let inherited = opened.writer_lock.as_ref().unwrap().0.try_clone().unwrap();
        assert_eq!(
            records.open_workbench().err().unwrap().kind(),
            std::io::ErrorKind::WouldBlock
        );
        drop(opened);
        let next = records
            .open_workbench()
            .expect("the original owner released its lock");
        // The duplicate stays open, as a forked child can keep the same
        // open file description until it execs.
        drop(inherited);
        assert_eq!(
            records.open_workbench().err().unwrap().kind(),
            std::io::ErrorKind::WouldBlock
        );
        drop(next);
    }

    use super::*;

    #[test]
    fn the_workbench_lock_survives_the_recorders_final_write() {
        use std::sync::mpsc;
        use std::time::Duration;

        let dir = tempfile::tempdir().unwrap();
        let records = Records::new(dir.path()).isolated();
        let opened = records.open_workbench().unwrap();
        // This transaction is drained by dropping the recorder, rather than
        // by the ordinary debounce or an explicit flush.
        let recorder =
            Recorder::with_workbench_lock(Duration::from_secs(30), opened.writer_lock).unwrap();
        let path = records.workbench_directory().join("finished");
        let destination = path.clone();
        let (entered, active) = mpsc::channel();
        let (release, released) = mpsc::channel();
        recorder
            .transact(&path, move || {
                entered.send(()).unwrap();
                released.recv().map_err(std::io::Error::other)?;
                atomic::write(&destination, b"done")
            })
            .unwrap();
        let retiring = std::thread::spawn(move || drop(recorder));
        active.recv_timeout(Duration::from_secs(10)).unwrap();
        let blocked = records.open_workbench().err().map(|error| error.kind());
        // Always let the recorder finish before checking the assertion.
        release.send(()).unwrap();
        retiring.join().unwrap();
        assert_eq!(blocked, Some(std::io::ErrorKind::WouldBlock));
        assert_eq!(std::fs::read(path).unwrap(), b"done");
        let _next = records
            .open_workbench()
            .expect("the final write released its lock");
    }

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
