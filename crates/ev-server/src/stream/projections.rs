//! Replay records as a view projects them, kept per session and view
//! while the journal's lineage holds. A journal only grows within its
//! lineage, so a record's projection never changes: a reopen copies what
//! an earlier open projected and projects only the records after it.
use super::{EventView, Matchers, project_record};
use axum::body::Bytes;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// The most sessions and views kept at once.
const KEPT: usize = 8;
/// The most projected bytes kept in all. Past it the least recently used
/// other sessions' projections go; a session that alone needs more keeps
/// none, and its opens project afresh.
const BUDGET: usize = 64 << 20;

type Key = (String, EventView);

#[derive(Default)]
pub(crate) struct Projections(Mutex<Entries>);

#[derive(Default)]
struct Entries {
    entries: HashMap<Key, Arc<Entry>>,
    /// The kept keys, least recently used first.
    order: VecDeque<Key>,
}

#[derive(Default)]
struct Entry {
    kept: Mutex<Kept>,
    /// The projected bytes `kept` holds, readable without its lock.
    bytes: AtomicUsize,
}

/// What opens of one session in one view projected.
#[derive(Clone, Default)]
struct Kept {
    lineage: String,
    /// Records `0..covered` were projected.
    covered: u64,
    /// The records the view changed, by index, in ascending runs that
    /// opens appended; the others are sent as journaled. A run never
    /// changes, so an open walks a copy of this list outside the lock.
    runs: Vec<Arc<Vec<(u64, Bytes)>>>,
    bytes: usize,
}

impl Entries {
    fn touch(&mut self, key: &Key) {
        if let Some(at) = self.order.iter().position(|kept| kept == key) {
            self.order.remove(at);
        }
        self.order.push_back(key.clone());
    }
    fn remove(&mut self, key: &Key) {
        self.entries.remove(key);
        if let Some(at) = self.order.iter().position(|kept| kept == key) {
            self.order.remove(at);
        }
    }
}

impl Entry {
    /// A copy of what is kept for `lineage`. A new lineage drops what the
    /// old one kept, and its bytes leave the budget at once: an open that
    /// keeps nothing would otherwise leave them counted.
    fn snapshot(&self, lineage: String) -> Kept {
        let mut kept = self.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.lineage != lineage {
            *kept = Kept {
                lineage,
                ..Kept::default()
            };
            self.bytes.store(0, Ordering::Relaxed);
        }
        kept.clone()
    }
}

impl Projections {
    /// The entry of `key`, now the most recently used; a new one takes
    /// the place of the least recently used once `KEPT` are kept.
    fn entry(&self, key: &Key) -> Arc<Entry> {
        let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !map.entries.contains_key(key)
            && map.entries.len() >= KEPT
            && let Some(oldest) = map.order.front().cloned()
        {
            map.remove(&oldest);
        }
        map.touch(key);
        map.entries.entry(key.clone()).or_default().clone()
    }

    /// Drops the least recently used other sessions' projections until
    /// what is kept fits the budget.
    fn trim(&self, key: &Key) {
        let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let bytes = |entry: &Entry| entry.bytes.load(Ordering::Relaxed);
        let mut total: usize = map.entries.values().map(|entry| bytes(entry)).sum();
        while total > BUDGET {
            let Some(oldest) = map.order.iter().find(|other| *other != key).cloned() else {
                break;
            };
            total -= map.entries.get(&oldest).map_or(0, |entry| bytes(entry));
            map.remove(&oldest);
        }
    }

    /// Forgets every kept projection, as a restart does.
    #[cfg(all(test, feature = "perf"))]
    pub(crate) fn clear(&self) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Entries::default();
    }

    /// Projects `attached`'s replay, which starts at record `after`.
    pub(crate) fn project(
        &self,
        id: &str,
        after: u64,
        attached: &mut ev_session::Attached,
        view: EventView,
    ) -> Result<(), serde_json::Error> {
        let live = match attached {
            ev_session::Attached::Live(subscription) => &subscription.live,
            ev_session::Attached::Dormant(dormant) => &dormant.live,
        };
        // the live frame names the journal's lineage; without one nothing
        // can be kept.
        let lineage = live["live"]["lineage"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        let matchers = Matchers::new();
        if lineage.is_empty() {
            let mut walk = Walk::new(Kept::default(), after);
            return replay(&mut walk, attached, view, &matchers);
        }
        let key = (id.to_owned(), view);
        let entry = self.entry(&key);
        let snapshot = entry.snapshot(lineage);
        // the walk copies and projects outside the lock: opens of one
        // session wait on each other only to read and extend what is kept.
        let mut walk = Walk::new(snapshot, after);
        replay(&mut walk, attached, view, &matchers)?;
        let Some((run, bytes)) = walk.extension() else {
            return Ok(());
        };
        let mut kept = entry.kept.lock().unwrap_or_else(PoisonError::into_inner);
        // another open may have extended it or a new lineage reset it
        // meanwhile; what it kept stands.
        if kept.lineage == walk.kept.lineage && kept.covered == walk.kept.covered {
            kept.covered = walk.index;
            kept.bytes += bytes;
            if !run.is_empty() {
                kept.runs.push(Arc::new(run));
            }
            entry.bytes.store(kept.bytes, Ordering::Relaxed);
        }
        drop(kept);
        self.trim(&key);
        Ok(())
    }
}

/// Walks `attached`'s replay, putting each projected record in place.
fn replay(
    walk: &mut Walk,
    attached: &mut ev_session::Attached,
    view: EventView,
    matchers: &Matchers,
) -> Result<(), serde_json::Error> {
    match attached {
        ev_session::Attached::Live(subscription) => {
            for piece in &mut subscription.replay {
                if let Some(bytes) = walk.next(piece, view, matchers)? {
                    *piece = bytes;
                }
            }
        }
        ev_session::Attached::Dormant(dormant) => {
            let mut output: Option<Vec<u8>> = None;
            let mut offset = 0;
            for line in dormant.replay.split_inclusive(|&b| b == b'\n') {
                if let Some(bytes) = walk.next(line, view, matchers)? {
                    let out = output.get_or_insert_with(|| dormant.replay[..offset].to_vec());
                    out.extend_from_slice(&bytes);
                } else if let Some(out) = &mut output {
                    out.extend_from_slice(line);
                }
                offset += line.len();
            }
            if let Some(output) = output {
                dormant.replay = output;
            }
        }
    }
    Ok(())
}

/// One pass over a replay's records in order, reusing a snapshot of what
/// is kept and gathering what extends it.
struct Walk {
    kept: Kept,
    index: u64,
    /// The next kept change at or after `index`: a run and a position.
    at: (usize, usize),
    /// Whether this replay continues what is kept, so its new records
    /// can be kept too.
    extends: bool,
    run: Vec<(u64, Bytes)>,
    bytes: usize,
    /// The most bytes kept in all, past which this walk keeps nothing.
    budget: usize,
}

impl Walk {
    fn new(kept: Kept, after: u64) -> Self {
        let run = kept
            .runs
            .partition_point(|run| run.last().is_some_and(|(index, _)| *index < after));
        let position = kept.runs.get(run).map_or(0, |changes| {
            changes.partition_point(|(index, _)| *index < after)
        });
        let extends = after <= kept.covered;
        Self {
            kept,
            index: after,
            at: (run, position),
            extends,
            run: Vec::new(),
            bytes: 0,
            budget: BUDGET,
        }
    }

    /// The projection of the record `line`, or `None` when it is sent as
    /// journaled.
    fn next(
        &mut self,
        line: &[u8],
        view: EventView,
        matchers: &Matchers,
    ) -> Result<Option<Bytes>, serde_json::Error> {
        let index = self.index;
        self.index += 1;
        if index < self.kept.covered {
            let (run, position) = self.at;
            let change = self.kept.runs.get(run).and_then(|run| run.get(position));
            return Ok(match change {
                Some((at, bytes)) if *at == index => {
                    let bytes = bytes.clone();
                    self.at = if position + 1 < self.kept.runs[run].len() {
                        (run, position + 1)
                    } else {
                        (run + 1, 0)
                    };
                    Some(bytes)
                }
                _ => None,
            });
        }
        let mut out = Vec::new();
        let projected = project_record(line, view, matchers, &mut out)?.then(|| Bytes::from(out));
        if self.extends
            && let Some(bytes) = &projected
        {
            if self.kept.bytes + self.bytes + bytes.len() > self.budget {
                // what this entry cannot keep is let go at once, not held
                // to the end of a replay that may be far larger.
                self.extends = false;
                self.run = Vec::new();
                self.bytes = 0;
            } else {
                self.bytes += bytes.len();
                self.run.push((index, bytes.clone()));
            }
        }
        Ok(projected)
    }

    /// The changed records past what is kept and their bytes, when this
    /// walk extends it.
    fn extension(&mut self) -> Option<(Vec<(u64, Bytes)>, usize)> {
        (self.extends && self.index > self.kept.covered)
            .then(|| (std::mem::take(&mut self.run), self.bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(id: &str) -> Key {
        (id.to_owned(), EventView::Compact)
    }

    #[test]
    fn a_new_session_evicts_the_least_recently_used_one() {
        let projections = Projections::default();
        for n in 0..KEPT {
            projections.entry(&key(&n.to_string()));
        }
        projections.entry(&key("new"));
        // revisited newest first, all but the oldest are still kept.
        let map = projections.0.lock().unwrap();
        let hits = (0..KEPT)
            .rev()
            .filter(|n| map.entries.contains_key(&key(&n.to_string())))
            .count();
        assert_eq!(hits, KEPT - 1);
        assert!(!map.entries.contains_key(&key("0")));
    }

    #[test]
    fn trim_drops_the_least_recently_used_other_sessions() {
        let projections = Projections::default();
        for (id, bytes) in [("a", 40 << 20), ("b", 10 << 20), ("c", 20 << 20)] {
            projections
                .entry(&key(id))
                .bytes
                .store(bytes, Ordering::Relaxed);
        }
        // 70 MiB kept: dropping a, used least recently, fits it.
        projections.trim(&key("c"));
        let map = projections.0.lock().unwrap();
        let mut kept: Vec<_> = map.entries.keys().map(|(id, _)| id.as_str()).collect();
        kept.sort_unstable();
        assert_eq!(kept, ["b", "c"]);
        drop(map);
        // one session past the budget alone keeps its entry here; its open
        // drops what it projected.
        projections
            .entry(&key("c"))
            .bytes
            .store(BUDGET + 1, Ordering::Relaxed);
        projections.trim(&key("c"));
        assert_eq!(projections.0.lock().unwrap().entries.len(), 1);
    }

    #[test]
    fn a_walk_reads_kept_runs_from_any_cursor() {
        let change = |index: u64| (index, Bytes::from(format!("{index}\n")));
        let kept = Kept {
            lineage: "l".into(),
            covered: 10,
            runs: vec![
                Arc::new(vec![change(1), change(3)]),
                Arc::new(vec![change(6)]),
            ],
            bytes: 0,
        };
        let matchers = Matchers::new();
        for after in 0..=10 {
            let mut walk = Walk::new(kept.clone(), after);
            let reused: Vec<u64> = (after..10)
                .filter(|_| {
                    walk.next(b"{}\n", EventView::Compact, &matchers)
                        .unwrap()
                        .is_some()
                })
                .collect();
            let expected: Vec<u64> = [1, 3, 6].into_iter().filter(|&i| i >= after).collect();
            assert_eq!(reused, expected, "after {after}");
        }
    }

    #[test]
    fn a_walk_past_the_budget_keeps_nothing_and_still_projects() {
        let matchers = Matchers::new();
        let line = br#"{"type":"message","seq":1,"message":{"text":"t","replay":{"items":[]}}}
"#;
        let projected = super::super::project_lines(line, EventView::Compact, &matchers)
            .unwrap()
            .unwrap();
        let mut walk = Walk::new(Kept::default(), 0);
        walk.budget = 2 * projected.len();
        for n in 0..5 {
            let out = walk.next(line, EventView::Compact, &matchers).unwrap();
            assert_eq!(out.as_deref(), Some(projected.as_slice()), "record {n}");
            assert!(walk.bytes <= walk.budget);
        }
        // the third record would pass the budget: nothing is kept.
        assert_eq!(walk.run, Vec::new());
        assert!(walk.extension().is_none());
    }

    #[test]
    fn a_new_lineage_takes_its_bytes_out_of_the_budget() {
        let projections = Projections::default();
        let entry = |id: &str, bytes: usize| {
            let entry = projections.entry(&key(id));
            entry.kept.lock().unwrap().lineage = "old".into();
            entry.kept.lock().unwrap().bytes = bytes;
            entry.bytes.store(bytes, Ordering::Relaxed);
            entry
        };
        // a 32 MiB entry resets to a new lineage and keeps nothing yet.
        let reset = entry("reset", 32 << 20);
        let hot = entry("hot", 16 << 20);
        drop(reset.snapshot("new".into()));
        assert_eq!(reset.bytes.load(Ordering::Relaxed), 0);
        // 40 MiB are kept, not 72: a third key's 24 MiB run fits beside
        // the hot entry.
        entry("third", 24 << 20);
        projections.trim(&key("third"));
        assert!(
            projections
                .0
                .lock()
                .unwrap()
                .entries
                .contains_key(&key("hot"))
        );
        drop(hot);
    }
}
