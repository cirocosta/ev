//! The [`Recorder`]: debounced, coalescing record writes off the UI thread.
//!
//! Contract:
//!
//! - [`Recorder::put`] and [`Recorder::remove`] return at once. They only
//!   take a lock long enough to replace the pending operation of a file.
//! - The pending operations are keyed by path, so the newest value of a
//!   file wins and the queue is bounded by [`MAX_FILES`] distinct files (by default),
//!   not by the rate of change. A change to a new file beyond that bound
//!   is refused with [`Busy`] instead of blocking.
//! - The background thread writes a file [`DELAY`] after its first pending
//!   change (later changes within the window replace the value but do not
//!   move the deadline), so a file is written at most once per window and
//!   never waits longer than it.
//! - [`Recorder::flush`] writes everything pending now and waits for it,
//!   for at most [`FLUSH_WAIT`]. Dropping the recorder flushes and joins.
//! - Writes are atomic (see `atomic`). Failures are reported by the next
//!   `flush`; the file keeps its old content.

use std::collections::HashMap;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;

use super::atomic;

/// How long a file's first change waits for company before it is written:
/// the product's 750 ms (`docs/desk.md`, what persists).
pub const DELAY: Duration = Duration::from_millis(750);

/// The most distinct files that may be pending at once.
pub const MAX_FILES: usize = 256;

/// How long [`Recorder::flush`] waits for the writer. A test run has many
/// writers that wait for one disk.
pub const FLUSH_WAIT: Duration = Duration::from_secs(if cfg!(test) { 120 } else { 10 });

/// What a pending file will become.
enum Op {
    Write(Vec<u8>),
    Transaction(Box<dyn FnOnce() -> io::Result<()> + Send>, Receipt),
    Remove,
}

/// The outcome of one exact write, independent of the drained diagnostics.
#[derive(Clone, Default)]
pub(crate) struct Receipt(Arc<Mutex<Option<WriteResult>>>);

type WriteResult = Result<(), Arc<io::Error>>;

impl Receipt {
    pub(crate) fn result(&self) -> Option<Result<(), Arc<io::Error>>> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn finish(&self, result: io::Result<()>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(result.map_err(Arc::new));
    }
}

struct Pending {
    op: Op,
    due: Instant,
}

#[derive(Default)]
struct State {
    pending: HashMap<PathBuf, Pending>,
    /// Bumped by each `flush`; the writer drains everything when it moves.
    flush_asked: u64,
    /// The `flush_asked` the writer has finished.
    flush_done: u64,
    closed: bool,
    failures: Vec<Failure>,
    omitted_failures: usize,
}

impl State {
    fn failed(&mut self, failure: Failure) {
        if self.failures.len() < MAX_FILES {
            self.failures.push(failure);
        } else {
            self.omitted_failures = self.omitted_failures.saturating_add(1);
        }
    }
}

struct Shared {
    delay: Duration,
    max_files: usize,
    state: Mutex<State>,
    /// Wakes the writer: new work, a flush, or close.
    work: Condvar,
    /// Wakes `flush`: the writer finished a round.
    done: Condvar,
}

fn lock(shared: &Shared) -> MutexGuard<'_, State> {
    // a panic elsewhere leaves the queue as whole as it was.
    shared.state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The queue is full of other files: nothing was recorded.
#[derive(Debug, PartialEq, Eq)]
pub struct Busy;

impl fmt::Display for Busy {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{MAX_FILES} records are waiting to be written")
    }
}

impl std::error::Error for Busy {}

/// A write that failed.
#[derive(Debug)]
pub struct Failure {
    /// The record.
    pub path: PathBuf,
    /// What the system said.
    pub error: io::Error,
}

impl fmt::Display for Failure {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(out, "{}: {}", self.path.display(), self.error)
    }
}

/// What a flush could not do.
#[derive(Debug)]
pub struct FlushError {
    /// First failures since the last flush, up to [`MAX_FILES`].
    pub failures: Vec<Failure>,
    /// Further failures omitted from the bounded report.
    pub omitted_failures: usize,
    /// The writer did not finish within [`FLUSH_WAIT`].
    pub timed_out: bool,
}

impl FlushError {
    pub(crate) fn include_workbench(&mut self, failure: Failure) {
        // keep the workbench cause even when the ordinary failure report is full
        if self.failures.len() == MAX_FILES {
            self.failures.pop();
            self.omitted_failures = self.omitted_failures.saturating_add(1);
        }
        self.failures.push(failure);
    }
}

impl fmt::Display for FlushError {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.timed_out {
            write!(out, "records were not written within {FLUSH_WAIT:?}")?;
        }
        for failure in &self.failures {
            write!(out, "{failure}; ")?;
        }
        if self.omitted_failures != 0 {
            write!(out, "{} more failures", self.omitted_failures)?;
        }
        Ok(())
    }
}

impl std::error::Error for FlushError {}

/// Writes records on a thread of its own.
pub struct Recorder {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    // This must outlive queued writes and all flush handles sharing us.
    // Drop joins the writer before the lock's destructor unlocks it.
    workbench_lock: Option<super::WorkbenchLock>,
}

impl Recorder {
    /// A recorder with the default debounce.
    pub fn new() -> io::Result<Self> {
        Self::with_delay(DELAY)
    }

    /// A recorder that waits `delay` before it writes a changed file.
    pub fn with_delay(delay: Duration) -> io::Result<Self> {
        Self::with_limits(delay, MAX_FILES)
    }

    /// A recorder with its own debounce and its own bound on pending files.
    pub fn with_limits(delay: Duration, max_files: usize) -> io::Result<Self> {
        Self::start(delay, max_files, None)
    }

    pub(crate) fn with_workbench_lock(
        delay: Duration,
        lock: Option<super::WorkbenchLock>,
    ) -> io::Result<Self> {
        Self::start(delay, MAX_FILES, lock)
    }

    fn start(
        delay: Duration,
        max_files: usize,
        workbench_lock: Option<super::WorkbenchLock>,
    ) -> io::Result<Self> {
        let shared = Arc::new(Shared {
            delay,
            max_files,
            state: Mutex::new(State::default()),
            work: Condvar::new(),
            done: Condvar::new(),
        });
        let thread = std::thread::Builder::new()
            .name("record-writer".into())
            .spawn({
                let shared = Arc::clone(&shared);
                move || run(&shared)
            })?;
        Ok(Self {
            shared,
            thread: Some(thread),
            workbench_lock,
        })
    }

    /// Records `bytes` as the next content of `path`.
    pub fn put(&self, path: &Path, bytes: Vec<u8>) -> Result<(), Busy> {
        self.set(path, Op::Write(bytes))
    }

    /// Coalesces a workbench transaction under its manifest path.
    pub(crate) fn transact(
        &self,
        path: &Path,
        save: impl FnOnce() -> io::Result<()> + Send + 'static,
    ) -> Result<Receipt, Busy> {
        let receipt = Receipt::default();
        self.set(path, Op::Transaction(Box::new(save), receipt.clone()))?;
        Ok(receipt)
    }

    /// Records `value` as JSON; a value that does not serialize is dropped
    /// and logged, as it cannot be a record.
    pub fn put_json(&self, path: &Path, value: &impl Serialize) -> Result<(), Busy> {
        match serde_json::to_vec(value) {
            Ok(bytes) => self.put(path, bytes),
            Err(error) => {
                eprintln!("ev-view: cannot encode record {}: {error}", path.display());
                Ok(())
            }
        }
    }

    /// Removes `path` (no error when it is already gone).
    pub fn remove(&self, path: &Path) -> Result<(), Busy> {
        self.set(path, Op::Remove)
    }

    fn set(&self, path: &Path, op: Op) -> Result<(), Busy> {
        let mut state = lock(&self.shared);
        if state.closed {
            return Ok(());
        }
        let full = state.pending.len() >= self.shared.max_files;
        match state.pending.get_mut(path) {
            // the deadline stays: an endless stream of changes cannot
            // starve the write.
            Some(pending) => {
                if let Op::Transaction(_, receipt) = &pending.op {
                    receipt.finish(Err(io::Error::other("write superseded")));
                }
                pending.op = op;
            }
            None if full => return Err(Busy),
            None => {
                let due = Instant::now() + self.shared.delay;
                state.pending.insert(path.to_owned(), Pending { op, due });
            }
        }
        drop(state);
        self.shared.work.notify_one();
        Ok(())
    }

    /// Writes everything pending and waits, for at most [`FLUSH_WAIT`].
    pub fn flush(&self) -> Result<(), FlushError> {
        let deadline = Instant::now() + FLUSH_WAIT;
        let mut state = lock(&self.shared);
        state.flush_asked += 1;
        let mine = state.flush_asked;
        self.shared.work.notify_one();
        let mut timed_out = false;
        while state.flush_done < mine {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                timed_out = true;
                break;
            };
            state = self
                .shared
                .done
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
        let failures = std::mem::take(&mut state.failures);
        let omitted_failures = std::mem::take(&mut state.omitted_failures);
        if failures.is_empty() && !timed_out {
            Ok(())
        } else {
            Err(FlushError {
                failures,
                omitted_failures,
                timed_out,
            })
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        lock(&self.shared).closed = true;
        self.shared.work.notify_one();
        if let Some(thread) = self.thread.take() {
            // the writer drains the queue before it ends.
            let _ = thread.join();
        }
        drop(self.workbench_lock.take());
    }
}

fn run(shared: &Shared) {
    let mut state = lock(shared);
    loop {
        let drain_all = state.closed || state.flush_asked > state.flush_done;
        let now = Instant::now();
        let due: Vec<PathBuf> = state
            .pending
            .iter()
            .filter(|(_, pending)| drain_all || pending.due <= now)
            .map(|(path, _)| path.clone())
            .collect();
        if due.is_empty() {
            if state.closed {
                state.flush_done = state.flush_asked;
                shared.done.notify_all();
                return;
            }
            // a flush with nothing to write is done.
            state.flush_done = state.flush_asked;
            shared.done.notify_all();
            let next = state.pending.values().map(|pending| pending.due).min();
            state = match next {
                Some(at) => {
                    let wait = at.saturating_duration_since(now);
                    shared
                        .work
                        .wait_timeout(state, wait)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => shared
                    .work
                    .wait(state)
                    .unwrap_or_else(PoisonError::into_inner),
            };
            continue;
        }
        let asked = state.flush_asked;
        let batch: Vec<(PathBuf, Op)> = due
            .into_iter()
            .filter_map(|path| state.pending.remove(&path).map(|p| (path, p.op)))
            .collect();
        drop(state);
        let failures: Vec<Failure> = batch
            .into_iter()
            .filter_map(|(path, op)| apply(path, op))
            .collect();
        state = lock(shared);
        for failure in failures {
            state.failed(failure);
        }
        state.flush_done = state.flush_done.max(asked);
        shared.done.notify_all();
    }
}

fn apply(path: PathBuf, op: Op) -> Option<Failure> {
    let result = match op {
        Op::Write(bytes) => atomic::write(&path, &bytes),
        Op::Transaction(save, receipt) => {
            receipt.finish(save());
            return None;
        }
        Op::Remove => match std::fs::remove_file(&path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            other => other,
        },
    };
    result.err().map(|error| Failure { path, error })
}

#[cfg(test)]
mod tests;
