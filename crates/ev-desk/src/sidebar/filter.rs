//! The sidebar's filters: a search query, a machine and a project.
//!
//! The directory cannot filter on the runtime yet (`ev-live` has no
//! `Hub::set_directory_filter`), so the application filters the snapshot
//! it shows: a worker of its own takes the newest directory snapshot and
//! the filters, builds the filtered rows, and hands them back, so the UI
//! thread never walks the sessions. [`Worker::submit`] is the one place to
//! switch to the hub's filter once it exists: it would set the filter and
//! the snapshots would arrive already filtered.
//!
//! The words of the query must all appear, in any order, in a session's
//! title, its machine, its project, or its working directory, ignoring
//! case, as the old viewer matches.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use ev_host::Waker;
use ev_live::{DirectorySnap, Summary, Tree};

use super::model::row_id;
use super::paint::PROJECT;

/// What the filters ask for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Spec {
    /// The search box's text.
    pub query: String,
    /// Only this machine's sessions.
    pub machine: Option<String>,
    /// Only this project's sessions: `Some("")` is the unassigned ones,
    /// the only project the directory knows.
    pub project: Option<String>,
}

impl Spec {
    /// Whether every session shows.
    pub fn is_empty(&self) -> bool {
        self.query.trim().is_empty() && self.machine.is_none() && self.project.is_none()
    }

    /// Whether `summary` passes the filters.
    pub fn matches(&self, summary: &Summary) -> bool {
        if self
            .machine
            .as_deref()
            .is_some_and(|machine| machine != &*summary.key.machine)
        {
            return false;
        }
        self.query.split_whitespace().all(|word| {
            let word = word.to_lowercase();
            [
                &*summary.title,
                &*summary.key.machine,
                PROJECT,
                &*summary.cwd,
            ]
            .iter()
            .any(|field| field.to_lowercase().contains(&word))
        })
    }
}

/// The rows of `snap` that pass `spec`. A child whose parent does not
/// pass starts a branch of its own, so it does not hang from nothing.
pub fn filter_rows(snap: &DirectorySnap, spec: &Spec) -> Tree<Arc<Summary>> {
    let mut kept: rustc_hash::FxHashSet<u64> = rustc_hash::FxHashSet::default();
    let mut rows = Tree::new();
    for summary in &snap.rows {
        if !spec.matches(summary) {
            continue;
        }
        kept.insert(row_id(&summary.key));
        let orphan = summary.depth > 0
            && summary
                .parent
                .as_ref()
                .is_none_or(|parent| !kept.contains(&row_id(parent)));
        if orphan {
            rows.push(Arc::new(Summary {
                depth: 0,
                parent: None,
                ..(**summary).clone()
            }));
        } else {
            rows.push(Arc::clone(summary));
        }
    }
    rows
}

/// A snapshot like `snap` that lists `rows`.
pub fn with_rows(snap: &DirectorySnap, rows: Tree<Arc<Summary>>) -> DirectorySnap {
    DirectorySnap {
        rows,
        running: snap.running,
        waiting: snap.waiting,
        total: snap.total,
        machines: Arc::clone(&snap.machines),
        generation: snap.generation,
        changes: Arc::from([]),
        prev_generation: snap.prev_generation,
        full: true,
    }
}

struct Job {
    ticket: u64,
    source: Arc<DirectorySnap>,
    spec: Spec,
}

/// What the worker built for a job.
pub struct Done {
    /// The ticket of the job.
    pub ticket: u64,
    /// The snapshot the job filtered, to hand back to the hub.
    pub source: Arc<DirectorySnap>,
    /// The filtered snapshot.
    pub filtered: Arc<DirectorySnap>,
}

/// The thread that filters, and the mailbox it answers in.
pub struct Worker {
    jobs: Sender<Job>,
    done: Arc<Mutex<Option<Done>>>,
    ticket: u64,
}

impl Worker {
    /// Starts the thread; it ends when the worker is dropped. `waker`
    /// wakes the UI thread when an answer waits.
    pub fn new(waker: Waker) -> Self {
        let (jobs, inbox) = channel::<Job>();
        let done: Arc<Mutex<Option<Done>>> = Arc::new(Mutex::new(None));
        let mailbox = Arc::clone(&done);
        std::thread::Builder::new()
            .name("ev-desk-filter".into())
            .spawn(move || serve(&inbox, &mailbox, &waker))
            .ok();
        Self {
            jobs,
            done,
            ticket: 0,
        }
    }

    /// Asks for `source` filtered by `spec`; the answer to the latest
    /// ask is the one that is kept. Returns the ticket.
    pub fn submit(&mut self, source: Arc<DirectorySnap>, spec: Spec) -> u64 {
        self.ticket += 1;
        let _ = self.jobs.send(Job {
            ticket: self.ticket,
            source,
            spec,
        });
        self.ticket
    }

    /// Drops the answers of every ask so far: the filters are off.
    pub fn invalidate(&mut self) {
        self.ticket += 1;
    }

    /// The answer, when one waits.
    pub fn take(&self) -> Option<Done> {
        self.done.lock().ok()?.take()
    }

    /// Whether an answer waits.
    pub fn waiting(&self) -> bool {
        self.done.lock().is_ok_and(|done| done.is_some())
    }

    /// The ticket of the latest ask.
    pub fn latest(&self) -> u64 {
        self.ticket
    }
}

fn serve(inbox: &Receiver<Job>, mailbox: &Mutex<Option<Done>>, waker: &Waker) {
    while let Ok(mut job) = inbox.recv() {
        // only the newest ask is worth answering
        while let Ok(newer) = inbox.try_recv() {
            job = newer;
        }
        let rows = filter_rows(&job.source, &job.spec);
        let filtered = Arc::new(with_rows(&job.source, rows));
        if let Ok(mut done) = mailbox.lock() {
            *done = Some(Done {
                ticket: job.ticket,
                source: job.source,
                filtered,
            });
        }
        waker.wake();
    }
}

#[cfg(test)]
mod tests {
    use ev_live::{SessionKey, SessionStatus};

    use super::*;

    fn summary(id: &str, title: &str, machine: &str, depth: u8) -> Arc<Summary> {
        Arc::new(Summary {
            key: SessionKey::new(machine, id),
            title: title.into(),
            status: SessionStatus::Idle,
            updated_ms: 0,
            parent: (depth > 0).then(|| SessionKey::new(machine, "root")),
            depth,
            cwd: "/work/atlas".into(),
            activity: "".into(),
        })
    }

    fn snap(rows: &[Arc<Summary>]) -> DirectorySnap {
        let mut tree = Tree::new();
        for row in rows {
            tree.push(Arc::clone(row));
        }
        DirectorySnap {
            rows: tree,
            ..DirectorySnap::empty()
        }
    }

    #[test]
    fn every_word_must_match_in_any_order_ignoring_case() {
        let s = summary("a", "Fix the Flaky test", "alpha", 0);
        let spec = |q: &str| Spec {
            query: q.into(),
            ..Spec::default()
        };
        assert!(spec("flaky fix").matches(&s));
        assert!(spec("  ALPHA  ").matches(&s));
        assert!(spec("atlas").matches(&s), "the directory counts");
        assert!(spec("unassigned").matches(&s), "so does the project");
        assert!(!spec("flaky absent").matches(&s));
        assert!(spec("").matches(&s));
    }

    #[test]
    fn a_machine_filter_keeps_only_that_machine() {
        let a = summary("a", "one", "alpha", 0);
        let b = summary("b", "two", "beta", 0);
        let spec = Spec {
            machine: Some("beta".into()),
            ..Spec::default()
        };
        let rows = filter_rows(&snap(&[a, b]), &spec);
        let ids: Vec<_> = rows.iter().map(|s| s.key.id.to_string()).collect();
        assert_eq!(ids, ["b"]);
    }

    #[test]
    fn a_child_without_its_parent_starts_a_branch() {
        let root = summary("root", "parent", "alpha", 0);
        let child = summary("c", "needle", "alpha", 1);
        let spec = Spec {
            query: "needle".into(),
            ..Spec::default()
        };
        let rows = filter_rows(&snap(&[root, child]), &spec);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows.get(0).map(|s| s.depth), Some(0));
        assert!(Spec::default().is_empty());
        assert!(!spec.is_empty());
    }
}
