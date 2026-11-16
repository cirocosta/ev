//! bounded admission and the boundary between available and painted glyphs.

use std::sync::Arc;

use rustc_hash::{FxHashMap, FxHashSet};

use super::Look;

#[derive(Clone)]
struct Seen {
    key: Arc<str>,
    usable: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Exclusions {
    /// unique keys retained in scratch but omitted by final admission.
    pub tracked_keys: usize,
    /// calls omitted when their priority's scratch was full; repeats count.
    pub overflow_occurrences: usize,
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Flushed {
    pub ticket: u64,
    pub changed: bool,
    pub usable: bool,
    pub exclusions: Exclusions,
}

pub(super) struct Admission {
    limit: usize,
    seen: [Vec<Seen>; 3],
    indices: [FxHashMap<Arc<str>, usize>; 3],
    admitted: Vec<Arc<str>>,
    current: Vec<Arc<str>>,
    shared: Option<Arc<[Arc<str>]>>,
    membership: FxHashSet<Arc<str>>,
    ticket: u64,
    overflow_occurrences: usize,
}

impl Admission {
    pub fn new(limit: usize) -> Self {
        Self {
            limit,
            seen: std::array::from_fn(|_| Vec::new()),
            indices: std::array::from_fn(|_| FxHashMap::default()),
            admitted: Vec::new(),
            current: Vec::new(),
            shared: None,
            membership: FxHashSet::default(),
            ticket: 0,
            overflow_occurrences: 0,
        }
    }

    pub fn begin(&mut self) {
        for (seen, indices) in self.seen.iter_mut().zip(&mut self.indices) {
            seen.clear();
            indices.clear();
        }
        self.overflow_occurrences = 0;
    }

    /// cache hits supply their existing key; misses allocate only if tracked.
    pub fn record(&mut self, look: Look, text: &str, cached: Option<&Arc<str>>, usable: bool) {
        let priority = match look {
            Look::Range => 0,
            Look::Faint => 1,
            Look::Span => 2,
        };
        debug_assert!(text.starts_with(look.tag()));
        let seen = &mut self.seen[priority];
        let indices = &mut self.indices[priority];
        if let Some(&at) = indices.get(text) {
            seen[at].usable &= usable;
        } else if seen.len() < self.limit {
            let key = cached.map_or_else(|| Arc::from(text), Arc::clone);
            debug_assert_eq!(&*key, text);
            indices.insert(Arc::clone(&key), seen.len());
            seen.push(Seen { key, usable });
        } else {
            self.overflow_occurrences += 1;
        }
    }

    /// finalize before the caller inserts/evicts anything in the glyph cache.
    pub fn finish(&mut self) -> Flushed {
        self.admitted.clear();
        let mut usable = true;
        let mut tracked_keys = 0;
        for seen in &self.seen {
            for entry in seen {
                if self.admitted.len() < self.limit {
                    self.admitted.push(Arc::clone(&entry.key));
                    usable &= entry.usable;
                } else {
                    tracked_keys += 1;
                }
            }
        }
        let changed = self.current != self.admitted;
        if changed {
            std::mem::swap(&mut self.current, &mut self.admitted);
            self.shared = None;
            self.membership.clear();
            self.membership.extend(self.current.iter().cloned());
            self.ticket += 1;
        }
        Flushed {
            ticket: self.ticket,
            changed,
            usable,
            exclusions: Exclusions {
                tracked_keys,
                overflow_occurrences: self.overflow_occurrences,
            },
        }
    }

    pub fn keys(&self) -> &[Arc<str>] {
        &self.current
    }

    /// only a missing-key job needs an independently retained descriptor.
    pub fn shared_keys(&mut self) -> Arc<[Arc<str>]> {
        Arc::clone(
            self.shared
                .get_or_insert_with(|| self.current.as_slice().into()),
        )
    }

    #[cfg(feature = "probe")]
    pub fn witness(&self) -> std::sync::Weak<[Arc<str>]> {
        Arc::downgrade(self.shared.as_ref().expect("a pending glyph descriptor"))
    }

    pub fn contains(&self, key: &str) -> bool {
        self.membership.contains(key)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Stable {
    pub owner: u64,
    pub ownership: u64,
    pub cache: u64,
    pub scale: u32,
    pub atlas: u64,
    pub presentation: u64,
    pub as_of: i64,
}

impl Stable {
    pub fn glyphs(self, ticket: u64) -> Identity {
        Identity {
            owner: self.owner,
            ownership: self.ownership,
            cache: self.cache,
            scale: self.scale,
            atlas: self.atlas,
            ticket,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Identity {
    pub owner: u64,
    pub ownership: u64,
    pub cache: u64,
    pub scale: u32,
    pub atlas: u64,
    pub ticket: u64,
}

#[derive(Default)]
pub(super) struct Readiness {
    receipt: Option<(Identity, Exclusions)>,
    painting: Option<Stable>,
    painted: Option<(Stable, u64, Exclusions)>,
}

impl Readiness {
    pub fn unpainted(&mut self) {
        self.painting = None;
        self.painted = None;
    }
    pub fn invalidate(&mut self) {
        self.receipt = None;
        self.painting = None;
        self.painted = None;
    }

    pub fn ready(&mut self, stable: Stable, ticket: u64, exclusions: Exclusions) {
        self.receipt = Some((stable.glyphs(ticket), exclusions));
    }

    pub fn begin(&mut self, stable: Stable) {
        if self
            .painted
            .is_some_and(|(previous, _, _)| previous != stable)
        {
            self.painted = None;
        }
        self.painting = Some(stable);
    }

    pub fn finish(&mut self, stable: Stable, flushed: Flushed) {
        self.painted = (self.painting.take() == Some(stable)
            && flushed.usable
            && self.receipt == Some((stable.glyphs(flushed.ticket), flushed.exclusions)))
        .then_some((stable, flushed.ticket, flushed.exclusions));
    }

    pub fn settled(&self, stable: Stable, ticket: u64, exclusions: Exclusions) -> bool {
        self.receipt == Some((stable.glyphs(ticket), exclusions))
            && self.painted == Some((stable, ticket, exclusions))
    }
}

#[cfg(test)]
mod tests;
