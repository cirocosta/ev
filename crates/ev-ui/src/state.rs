//! Retained widget state, by node id and type. An entry is created with
//! `T::default()` on first use and dropped when no frame touched it for a
//! whole frame, so state of a node that went away does not leak or come
//! back stale when an id is reused much later.
//!
//! Limits: one value per (id, type); a lookup is one hash and one type
//! check; values are boxed once, on creation.

use std::any::{Any, TypeId};

use rustc_hash::FxHashMap;

use crate::id::Id;

struct Entry {
    seen: u64,
    value: Box<dyn Any>,
}

/// The retained state table.
pub(crate) struct StateStore {
    map: FxHashMap<(Id, TypeId), Entry>,
    epoch: u64,
}

impl StateStore {
    pub fn new() -> Self {
        Self {
            map: FxHashMap::default(),
            epoch: 0,
        }
    }

    pub fn begin(&mut self) {
        self.epoch += 1;
    }

    /// The value for `id`, created if absent, marked as used this frame.
    pub fn get<T: Default + 'static>(&mut self, id: Id) -> &mut T {
        let epoch = self.epoch;
        let entry = self
            .map
            .entry((id, TypeId::of::<T>()))
            .or_insert_with(|| Entry {
                seen: epoch,
                value: Box::new(T::default()),
            });
        entry.seen = epoch;
        match entry.value.downcast_mut::<T>() {
            Some(value) => value,
            None => unreachable!("the key includes the type id"),
        }
    }

    /// Drops what no frame used since the last sweep.
    pub fn sweep(&mut self) {
        let epoch = self.epoch;
        self.map.retain(|_, e| e.seen == epoch);
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.map.len()
    }
}

/// The retained scroll offset of a scroll container.
#[derive(Default)]
pub(crate) struct ScrollState {
    pub offset: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_live_while_used_and_die_after_a_frame_without_use() {
        let mut s = StateStore::new();
        let id = Id::new("x");
        s.begin();
        *s.get::<u32>(id) = 5;
        *s.get::<String>(id) = "a".into();
        s.sweep();
        assert_eq!(s.len(), 2);
        s.begin();
        assert_eq!(*s.get::<u32>(id), 5);
        s.sweep();
        assert_eq!(s.len(), 1, "the string was not touched");
        s.begin();
        s.sweep();
        assert_eq!(s.len(), 0);
        s.begin();
        assert_eq!(*s.get::<u32>(id), 0, "a dropped value starts over");
    }
}
