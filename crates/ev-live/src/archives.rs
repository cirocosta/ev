//! The Archives library as one published snapshot: every archived
//! session, filtered by the reader's search and sorted, built on the
//! runtime.
//!
//! Contract: [`Hub::archives`](crate::Hub::archives) publishes an
//! [`ArchiveSnap`]; [`Hub::set_archives`](crate::Hub::set_archives) opens
//! the library and sets its search. While the library is closed the task
//! that builds it waits and reads nothing: a hub nobody asks costs
//! nothing, and the snapshot it left is dropped. While it is open, a
//! change of the directory or of the search rebuilds the snapshot, at most
//! once per publish interval. The UI reads `rows` by index and never
//! filters, sorts or scans.
//!
//! A record is a session that is closed, that holds an approved summary,
//! or whose ancestor is closed (an archived owner keeps its delegated
//! history reachable), as the old viewer listed them, most recently
//! updated first, then by id. The search matches every word, in any case,
//! in the title, the summary, a label, the machine or the repository.

use std::borrow::Cow;
use std::hash::BuildHasher;
use std::sync::Arc;
use std::time::Duration;

use rustc_hash::FxBuildHasher;
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

use crate::directory::{
    ArchiveLine, DirectorySnap, MachineStatus, SessionKey, SessionStatus, Summary,
};
use crate::slot::Slot;

/// What the library says of a record's state.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ArchiveState {
    /// "Reviewed": a summary was approved and the cleanup is done.
    Reviewed,
    /// "Not reviewed".
    NotReviewed,
    /// "Cleanup pending": a workspace is still to be cleaned up.
    CleanupPending,
}

impl ArchiveState {
    /// The words of the row's second line.
    pub fn label(self) -> &'static str {
        match self {
            Self::Reviewed => "Reviewed",
            Self::NotReviewed => "Not reviewed",
            Self::CleanupPending => "Cleanup pending",
        }
    }
}

/// One archived session as the library lists it.
#[derive(Clone, Debug)]
pub struct ArchiveRecord {
    pub summary: Arc<Summary>,
    /// The session's machine does not answer: the listing may be out of
    /// date and its full record needs a connection.
    pub offline: bool,
}

impl ArchiveRecord {
    /// What the listing says of the archive, when it says more than
    /// `closed`.
    pub fn line(&self) -> Option<&ArchiveLine> {
        self.summary.extra.as_ref()?.archive.as_deref()
    }

    pub fn state(&self) -> ArchiveState {
        match self.line() {
            Some(line) if line.cleanup_pending => ArchiveState::CleanupPending,
            Some(line) if line.reviewed => ArchiveState::Reviewed,
            _ => ArchiveState::NotReviewed,
        }
    }

    /// Whether "Review this archive" or "Finish archive cleanup" applies.
    pub fn reviewable(&self) -> bool {
        self.line()
            .is_none_or(|line| !line.retained && (!line.reviewed || line.cleanup_pending))
    }

    /// Whether the record has an approved summary.
    pub fn reviewed(&self) -> bool {
        self.line().is_some_and(|line| line.reviewed)
    }

    /// The record's searchable text, lowercase: title, machine, summary,
    /// repository and labels.
    fn haystack(&self) -> String {
        let mut text = String::with_capacity(160);
        text.push_str(&self.summary.title);
        text.push(' ');
        text.push_str(&self.summary.key.machine);
        if let Some(line) = self.line() {
            for part in [&*line.summary, &*line.repo] {
                text.push(' ');
                text.push_str(part);
            }
            for label in &*line.labels {
                text.push(' ');
                text.push_str(label);
            }
        }
        text.to_lowercase()
    }
}

/// The records the search keeps, in order.
#[derive(Debug, Default)]
pub struct ArchiveSnap {
    pub rows: Arc<[ArchiveRecord]>,
    /// How many records there are, whatever the search.
    pub total: u32,
    /// The search the rows follow.
    pub query: Arc<str>,
    /// Records of more than one machine show: rows name theirs.
    pub machines: bool,
    /// Key hashes and row positions, sorted for [`ArchiveSnap::position`].
    index: Arc<[(u64, usize)]>,
    /// Counts the snapshots built.
    pub built: u64,
    /// The snapshot `changed` is relative to.
    pub prev: u64,
    /// The one region of `rows` that differs from the rows of snapshot
    /// `prev`: the old rows `.0` became the new rows `.1`. `None` when
    /// the rows are the same. A reader that last applied another
    /// snapshot replaces its rows whole. It is found on the runtime, so
    /// a list of thousands of records costs the UI only the region.
    pub changed: Option<(std::ops::Range<usize>, std::ops::Range<usize>)>,
}

impl ArchiveSnap {
    /// Where `key` sits in `rows`: O(log n + k) for k matching hashes.
    pub fn position(&self, key: &SessionKey) -> Option<usize> {
        // Keys on different machines can share an id and therefore a hash.
        let hash = FxBuildHasher.hash_one(key);
        let start = self.index.partition_point(|&(h, _)| h < hash);
        self.index[start..]
            .iter()
            .take_while(|&&(h, _)| h == hash)
            .map(|&(_, at)| at)
            .find(|&at| self.rows.get(at).is_some_and(|r| r.summary.key == *key))
    }
}

/// What the UI asks of the task.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Control {
    pub open: bool,
    pub query: Arc<str>,
}

/// Every archived session of `dir`, most recently updated first.
fn collect(dir: &DirectorySnap) -> Vec<ArchiveRecord> {
    let offline: Vec<&Arc<str>> = dir
        .machines
        .iter()
        .filter(|m| matches!(m.status, MachineStatus::Lost(_)))
        .map(|m| &m.name)
        .collect();
    let mut records = Vec::new();
    // rows are in path order: the closed flags of the open ancestors
    let mut closed_above: Vec<bool> = Vec::new();
    for summary in &dir.rows {
        closed_above.truncate(usize::from(summary.depth));
        let inherited = closed_above.last().copied().unwrap_or(false);
        let closed = summary.status == SessionStatus::Closed;
        closed_above.push(inherited || closed);
        let reviewed = summary
            .extra
            .as_ref()
            .and_then(|e| e.archive.as_ref())
            .is_some_and(|a| a.reviewed);
        if closed || reviewed || inherited {
            records.push(ArchiveRecord {
                offline: offline.iter().any(|m| ***m == *summary.key.machine),
                summary: Arc::clone(summary),
            });
        }
    }
    records.sort_by(|a, b| {
        b.summary
            .updated_ms
            .cmp(&a.summary.updated_ms)
            .then_with(|| a.summary.key.id.cmp(&b.summary.key.id))
            .then_with(|| a.summary.key.machine.cmp(&b.summary.key.machine))
    });
    records
}

/// What the archived part of `dir` is, as one number and a count: the
/// identities of the summaries that are records, and which machines are
/// offline. A summary is a new allocation when it changes, and the
/// builder holds the ones it listed, so an address that matches is the
/// same summary. It reads the rows once and builds and clones nothing:
/// the scan is what a tick of a live session costs, not a list that is
/// collected and sorted to be found equal.
fn fingerprint(dir: &DirectorySnap, closed_above: &mut Vec<bool>) -> (u64, usize) {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64;
    let mut count = 0;
    let mut mix = |value: u64| {
        hash = (hash ^ value).wrapping_mul(0x0100_0000_01b3);
    };
    for machine in dir.machines.iter() {
        if matches!(machine.status, MachineStatus::Lost(_)) {
            mix(Arc::as_ptr(&machine.name).cast::<u8>() as usize as u64);
        }
    }
    closed_above.clear();
    for summary in &dir.rows {
        closed_above.truncate(usize::from(summary.depth));
        let inherited = closed_above.last().copied().unwrap_or(false);
        let closed = summary.status == SessionStatus::Closed;
        closed_above.push(inherited || closed);
        if closed || inherited || is_reviewed(summary) {
            count += 1;
            mix(Arc::as_ptr(summary) as usize as u64);
        }
    }
    (hash, count)
}

fn is_reviewed(summary: &Summary) -> bool {
    summary
        .extra
        .as_ref()
        .and_then(|e| e.archive.as_ref())
        .is_some_and(|a| a.reviewed)
}

/// The region between the rows that two lists share at their ends.
fn region(
    old: &[ArchiveRecord],
    new: &[ArchiveRecord],
) -> Option<(std::ops::Range<usize>, std::ops::Range<usize>)> {
    let same = |a: &ArchiveRecord, b: &ArchiveRecord| {
        Arc::ptr_eq(&a.summary, &b.summary) && a.offline == b.offline
    };
    let head = old.iter().zip(new).take_while(|(a, b)| same(a, b)).count();
    if head == old.len() && head == new.len() {
        return None;
    }
    let tail = old[head..]
        .iter()
        .rev()
        .zip(new[head..].iter().rev())
        .take_while(|(a, b)| same(a, b))
        .count();
    Some((head..old.len() - tail, head..new.len() - tail))
}

fn snapshot(
    all: &[ArchiveRecord],
    haystacks: &mut Option<Vec<String>>,
    query: &Arc<str>,
    built: u64,
    before: &ArchiveSnap,
) -> ArchiveSnap {
    let lower = query.to_lowercase();
    let words: Vec<&str> = lower.split_whitespace().collect();
    let rows: Cow<'_, [ArchiveRecord]> = if words.is_empty() {
        Cow::Borrowed(all)
    } else {
        let texts =
            haystacks.get_or_insert_with(|| all.iter().map(ArchiveRecord::haystack).collect());
        Cow::Owned(
            all.iter()
                .zip(texts.iter())
                .filter(|(_, text)| words.iter().all(|word| text.contains(word)))
                .map(|(record, _)| record.clone())
                .collect(),
        )
    };
    let changed = region(&before.rows, &rows);
    let (rows, index, machines) = if changed.is_none() {
        // the row identities and order also determine the index and machines
        (
            Arc::clone(&before.rows),
            Arc::clone(&before.index),
            before.machines,
        )
    } else {
        let mut index: Vec<_> = rows
            .iter()
            .enumerate()
            .map(|(at, row)| (FxBuildHasher.hash_one(&row.summary.key), at))
            .collect();
        index.sort_unstable();
        let machines = rows.split_first().is_some_and(|(first, rest)| {
            rest.iter()
                .any(|r| r.summary.key.machine != first.summary.key.machine)
        });
        let rows = match rows {
            Cow::Borrowed(rows) => Arc::from(rows),
            Cow::Owned(rows) => Arc::from(rows),
        };
        (rows, index.into(), machines)
    };
    ArchiveSnap {
        total: u32::try_from(all.len()).unwrap_or(u32::MAX),
        query: Arc::clone(query),
        machines,
        rows,
        index,
        built,
        prev: before.built,
        changed,
    }
}

/// What the task keeps between directory generations.
#[derive(Default)]
pub(crate) struct Builder {
    all: Vec<ArchiveRecord>,
    /// The lowercase text of each record, built when a search first needs
    /// it after the records changed, not for every snapshot.
    haystacks: Option<Vec<String>>,
    taken: Option<u64>,
    shown: Option<Arc<str>>,
    built: u64,
    /// What the records of the list were when it was built: a directory
    /// that reads the same builds nothing.
    print: Option<(u64, usize)>,
    scratch: Vec<bool>,
    /// How many lists this builder collected: a test proves a quiet
    /// directory collects none (`probe` only).
    #[cfg(feature = "probe")]
    pub(crate) lists: Arc<std::sync::atomic::AtomicU64>,
}

impl Builder {
    /// Takes `dir`, the snapshot of `generation`, for `query`: the new
    /// snapshot when the list or the search changed, else nothing. A
    /// directory that moved without changing an archived record (a live
    /// session ticking) builds and publishes nothing: the window would
    /// take a frame to show the same list.
    pub(crate) fn step(
        &mut self,
        dir: &DirectorySnap,
        generation: u64,
        query: &Arc<str>,
        before: &ArchiveSnap,
    ) -> Option<ArchiveSnap> {
        let mut changed = false;
        if self.taken != Some(generation) {
            self.taken = Some(generation);
            let print = fingerprint(dir, &mut self.scratch);
            if self.print != Some(print) {
                let next = collect(dir);
                #[cfg(feature = "probe")]
                self.lists
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                self.print = Some(print);
                if region(&self.all, &next).is_some() {
                    self.all = next;
                    self.haystacks = None;
                    changed = true;
                }
            }
        }
        if !changed && self.shown.as_ref() == Some(query) {
            return None;
        }
        self.built += 1;
        self.shown = Some(Arc::clone(query));
        Some(snapshot(
            &self.all,
            &mut self.haystacks,
            query,
            self.built,
            before,
        ))
    }

    /// Frees what the open library held. Whether it held anything.
    pub(crate) fn close(&mut self) -> bool {
        let held = self.taken.take().is_some();
        if held {
            self.all = Vec::new();
            self.haystacks = None;
            self.shown = None;
            self.print = None;
        }
        held
    }
}

/// The task: idle while the library is closed, rebuilding while open.
pub(crate) async fn run(
    directory: Slot<DirectorySnap>,
    out: Slot<ArchiveSnap>,
    mut control: watch::Receiver<Control>,
    cancel: CancellationToken,
    interval: Duration,
    #[cfg(feature = "probe")] lists: Arc<std::sync::atomic::AtomicU64>,
) {
    let mut builder = Builder {
        #[cfg(feature = "probe")]
        lists,
        ..Builder::default()
    };
    loop {
        let wanted = control.borrow_and_update().clone();
        let mut generation = 0;
        if wanted.open {
            // the generation first: a publish after the load wakes the wait
            generation = directory.generation();
            if let Some(next) =
                builder.step(&directory.load(), generation, &wanted.query, &out.load())
            {
                out.publish(Arc::new(next));
            }
            tokio::select! {
                () = cancel.cancelled() => return,
                () = tokio::time::sleep(interval) => {}
            }
        } else if builder.close() {
            // closed: free what the page held
            out.publish(Arc::default());
        }
        tokio::select! {
            () = cancel.cancelled() => return,
            changed = control.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            () = async {
                if wanted.open {
                    directory.changed(generation).await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::firehose::{Firehose, Params};

    #[test]
    fn positions_distinguish_the_same_id_on_two_machines() {
        let mut sessions = Firehose::new(Params {
            sessions: 2,
            ..Params::default()
        })
        .summaries();
        let rows = ["alpha", "beta"].map(|machine| {
            let mut summary = sessions.pop().unwrap();
            summary.key = SessionKey::new(machine, "same");
            summary.title = "shared title".into();
            summary.extra = None;
            summary.status = SessionStatus::Closed;
            ArchiveRecord {
                summary: Arc::new(summary),
                offline: false,
            }
        });
        let mut texts = None;
        let all = snapshot(&rows, &mut texts, &"".into(), 1, &ArchiveSnap::default());
        let position =
            |snap: &ArchiveSnap, machine| snap.position(&SessionKey::new(machine, "same"));
        assert_eq!(position(&all, "alpha"), Some(0));
        assert_eq!(position(&all, "beta"), Some(1));
        assert_eq!(position(&all, "gamma"), None);

        let filtered = snapshot(&rows, &mut texts, &"beta".into(), 2, &all);
        assert_eq!(position(&filtered, "alpha"), None);
        assert_eq!(position(&filtered, "beta"), Some(0));
    }
}
