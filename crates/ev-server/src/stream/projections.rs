//! Replay records as a view projects them, kept per session and view
//! while the journal's lineage holds. A journal only grows within its
//! lineage, so a record's projection never changes: a reopen copies what
//! an earlier open projected and projects only the records after it.
use super::{EventView, Matchers, project_lines};
use axum::body::Bytes;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

/// The most sessions and views kept at once.
const KEPT: usize = 8;
/// The most projected bytes kept in all. Past it the other sessions'
/// projections go first; a session that alone needs more keeps none,
/// and its opens project afresh.
const BUDGET: usize = 64 << 20;

type Key = (String, EventView);

#[derive(Default)]
pub(crate) struct Projections(Mutex<HashMap<Key, Arc<Entry>>>);

#[derive(Default)]
struct Entry {
    kept: Mutex<Kept>,
    /// The projected bytes `kept` holds, readable without its lock.
    bytes: AtomicUsize,
}

/// What opens of one session in one view projected.
#[derive(Default)]
struct Kept {
    lineage: String,
    /// Records `0..covered` were projected.
    covered: u64,
    /// The records the view changed, by index, ascending; the others
    /// are sent as journaled.
    changed: Vec<(u64, Bytes)>,
    bytes: usize,
}

impl Projections {
    fn entry(&self, key: &Key) -> Arc<Entry> {
        let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if map.len() >= KEPT && !map.contains_key(key) {
            map.clear();
        }
        map.entry(key.clone()).or_default().clone()
    }

    /// Drops other sessions' projections, largest first, until what is
    /// kept fits the budget.
    fn trim(&self, key: &Key) {
        let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let bytes = |entry: &Entry| entry.bytes.load(Ordering::Relaxed);
        let mut total: usize = map.values().map(|entry| bytes(entry)).sum();
        while total > BUDGET {
            let largest = map
                .iter()
                .filter(|(other, _)| *other != key)
                .max_by_key(|(_, entry)| bytes(entry))
                .map(|(other, entry)| (other.clone(), bytes(entry)));
            let Some((other, size)) = largest else {
                break;
            };
            map.remove(&other);
            total -= size;
        }
    }

    /// Forgets every kept projection, as a restart does.
    #[cfg(feature = "perf")]
    pub(crate) fn clear(&self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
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
        let key = (id.to_owned(), view);
        let entry = if lineage.is_empty() {
            Arc::default()
        } else {
            self.entry(&key)
        };
        let mut kept = entry.kept.lock().unwrap_or_else(PoisonError::into_inner);
        if kept.lineage != lineage {
            *kept = Kept {
                lineage,
                ..Kept::default()
            };
        }
        let matchers = Matchers::new();
        let mut walk = Walk::new(&mut kept, after);
        // what a failed walk kept still counts against the budget.
        let projected = replay(&mut walk, attached, view, &matchers);
        walk.finish();
        entry.bytes.store(kept.bytes, Ordering::Relaxed);
        drop(kept);
        self.trim(&key);
        projected
    }
}

/// Walks `attached`'s replay, putting each projected record in place.
fn replay(
    walk: &mut Walk<'_>,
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

/// One pass over a replay's records in order, reusing and extending
/// what is kept.
struct Walk<'a> {
    kept: &'a mut Kept,
    index: u64,
    /// The next kept change at or after `index`.
    position: usize,
    /// Whether this replay continues what is kept, so its new records
    /// can be kept too.
    extends: bool,
}

impl<'a> Walk<'a> {
    fn new(kept: &'a mut Kept, after: u64) -> Self {
        let position = kept.changed.partition_point(|(index, _)| *index < after);
        let extends = after <= kept.covered;
        Self {
            kept,
            index: after,
            position,
            extends,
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
            let change = self.kept.changed.get(self.position);
            return Ok(match change {
                Some((at, bytes)) if *at == index => {
                    self.position += 1;
                    Some(bytes.clone())
                }
                _ => None,
            });
        }
        let projected = project_lines(line, view, matchers)?.map(Bytes::from);
        if self.extends {
            if let Some(bytes) = &projected {
                self.kept.bytes += bytes.len();
                self.kept.changed.push((index, bytes.clone()));
            }
            self.kept.covered = index + 1;
        }
        Ok(projected)
    }

    fn finish(self) {
        if self.kept.bytes > BUDGET {
            let lineage = std::mem::take(&mut self.kept.lineage);
            *self.kept = Kept {
                lineage,
                ..Kept::default()
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trim_drops_the_largest_other_session_first() {
        let projections = Projections::default();
        let key = |id: &str| (id.to_owned(), EventView::Compact);
        for (id, bytes) in [("a", 40 << 20), ("b", 10 << 20), ("c", 20 << 20)] {
            projections
                .entry(&key(id))
                .bytes
                .store(bytes, Ordering::Relaxed);
        }
        // 70 MiB kept: dropping a, the largest other than c, fits it.
        projections.trim(&key("c"));
        let map = projections.0.lock().unwrap();
        let mut kept: Vec<_> = map.keys().map(|(id, _)| id.as_str()).collect();
        kept.sort_unstable();
        assert_eq!(kept, ["b", "c"]);
        drop(map);
        // one session over the budget alone keeps its entry here; its walk
        // drops what it projected.
        projections
            .entry(&key("c"))
            .bytes
            .store(BUDGET + 1, Ordering::Relaxed);
        projections.trim(&key("c"));
        assert_eq!(projections.0.lock().unwrap().len(), 1);
    }
}
