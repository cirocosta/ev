//! Contiguous endpoints prepared by the layout worker, indexed like its rows.

use std::ops::Deref;

use super::{Axis, Kind, Span, TimelineSnap};
use crate::Tree;
use std::sync::Arc;

/// Index preparation performed by one layout build.
#[cfg(feature = "probe")]
#[derive(Clone, Debug, Default)]
pub struct IndexBuild {
    pub rebuilt_spans: usize,
    pub rebuilt_arrays: usize,
    pub reused_arrays: usize,
}

impl TimelineSnap {
    pub(super) fn build_index(&mut self, previous: Option<&Self>) {
        let same_axis = previous.is_some_and(|old| old.axis == self.axis);
        self.endpoints = self
            .rows
            .iter()
            .chain(&self.processes)
            .enumerate()
            .map(|(r, row)| {
                let reusable = previous.filter(|_| same_axis).and_then(|old| {
                    let before = old.row(r)?;
                    let index = old.endpoints.get(r)?;
                    if index.len() != row.len() {
                        return None;
                    }
                    let mut changed = false;
                    row.diff(before, PartialEq::eq, |_| changed = true);
                    (!changed).then_some(index)
                });
                if let Some(index) = reusable {
                    #[cfg(feature = "probe")]
                    {
                        self.index_build.reused_arrays += 1;
                    }
                    return Arc::clone(index);
                }
                #[cfg(feature = "probe")]
                {
                    self.index_build.rebuilt_spans += row.len();
                    self.index_build.rebuilt_arrays += 1;
                }
                let index = RowIndex::new(row, &self.axis);
                #[cfg(feature = "probe")]
                let index = index.tracked(&self.index_probe);
                Arc::new(index)
            })
            .collect();
    }
}

/// The geometry of one source span. Its index is the span's source index.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Endpoint {
    pub start: i64,
    pub end: i64,
    pub from: f64,
    pub to: f64,
    pub kind: Kind,
    pub open: bool,
}

impl Endpoint {
    /// The real end as the clock advances, without changing the index.
    pub fn end_at(&self, now: i64) -> i64 {
        if self.open {
            self.end.max(now)
        } else {
            self.end
        }
    }

    /// An open row's final endpoint grows through the current axis.
    pub fn axis_end(&self, axis: &Axis, now: i64) -> f64 {
        if self.open && now > self.end {
            axis.at(now, &mut 0).max(self.from)
        } else {
            self.to
        }
    }
}

/// One immutable contiguous row, shared by snapshots when its source and
/// axis did not change. Construction belongs on the layout worker.
#[derive(Debug)]
pub struct RowIndex {
    entries: Box<[Endpoint]>,
    #[cfg(feature = "probe")]
    probe: Option<IndexProbe>,
}

impl RowIndex {
    pub fn new(row: &Tree<Span>, axis: &Axis) -> Self {
        let mut hint = 0;
        let mut entries = Vec::with_capacity(row.len());
        entries.extend(row.iter().map(|span| {
            let from = axis.at(span.start, &mut hint);
            Endpoint {
                start: span.start,
                end: span.end,
                from,
                to: axis.at(span.end, &mut hint).max(from),
                kind: span.kind,
                open: span.open,
            }
        }));
        let entries = entries.into_boxed_slice();
        Self {
            entries,
            #[cfg(feature = "probe")]
            probe: None,
        }
    }

    #[cfg(feature = "probe")]
    pub(super) fn tracked(mut self, probe: &IndexProbe) -> Self {
        probe.added(self.bytes());
        self.probe = Some(probe.clone());
        self
    }

    /// Requested endpoint and owning Arc allocation bytes in a snapshot.
    /// The boxed slice has exactly len entries, with no spare capacity.
    pub fn bytes(&self) -> usize {
        self.entries.len() * std::mem::size_of::<Endpoint>()
            + std::mem::size_of::<Self>()
            + 2 * std::mem::size_of::<usize>()
    }
}

impl Deref for RowIndex {
    type Target = [Endpoint];

    fn deref(&self) -> &Self::Target {
        &self.entries
    }
}

#[cfg(feature = "probe")]
impl Drop for RowIndex {
    fn drop(&mut self) {
        if let Some(probe) = &self.probe {
            probe.removed(self.bytes());
        }
    }
}

#[cfg(feature = "probe")]
pub use memory::{IndexMemory, IndexProbe};

#[cfg(feature = "probe")]
mod memory {
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::Relaxed},
    };

    /// One layout watch's distinct index allocations, including retired ones.
    #[derive(Clone, Debug, Default)]
    pub struct IndexProbe(Arc<Counters>);

    #[derive(Debug, Default)]
    struct Counters {
        arrays: AtomicUsize,
        bytes: AtomicUsize,
        peak_arrays: AtomicUsize,
        peak_bytes: AtomicUsize,
    }

    #[derive(Clone, Copy, Debug)]
    pub struct IndexMemory {
        pub arrays: usize,
        pub bytes: usize,
        pub peak_arrays: usize,
        pub peak_bytes: usize,
    }

    impl IndexProbe {
        pub(super) fn added(&self, bytes: usize) {
            let s = &self.0;
            s.peak_arrays
                .fetch_max(s.arrays.fetch_add(1, Relaxed) + 1, Relaxed);
            s.peak_bytes
                .fetch_max(s.bytes.fetch_add(bytes, Relaxed) + bytes, Relaxed);
        }

        pub(super) fn removed(&self, bytes: usize) {
            self.0.arrays.fetch_sub(1, Relaxed);
            self.0.bytes.fetch_sub(bytes, Relaxed);
        }

        pub fn memory(&self) -> IndexMemory {
            let s = &self.0;
            IndexMemory {
                arrays: s.arrays.load(Relaxed),
                bytes: s.bytes.load(Relaxed),
                peak_arrays: s.peak_arrays.load(Relaxed),
                peak_bytes: s.peak_bytes.load(Relaxed),
            }
        }

        /// Resets peaks against the live allocations; live counts never reset.
        pub fn reset_peak(&self) {
            let s = &self.0;
            s.peak_arrays.store(s.arrays.load(Relaxed), Relaxed);
            s.peak_bytes.store(s.bytes.load(Relaxed), Relaxed);
        }
    }
}
