//! flat callback replay with compact event tags for dispatch filtering.

use crate::{
    FileDropEvent, MouseDownEvent, MouseExitEvent, MouseMoveEvent, MouseUpEvent, ScrollWheelEvent,
};
use std::{any::TypeId, ops::Range};

pub(super) struct MouseListeners<Listener> {
    listeners: Vec<Option<Listener>>,
    tags: Vec<u8>,
    event_mask: u8,
}

impl<Listener> Default for MouseListeners<Listener> {
    fn default() -> Self {
        Self {
            listeners: Vec::new(),
            tags: Vec::new(),
            event_mask: 0,
        }
    }
}

// registration monomorphizes the TypeId comparisons; dispatch classifies
// once. unrecognized types retain safe callback downcasts in one group.
#[inline]
fn event_tag(event_type: TypeId) -> u8 {
    if event_type == TypeId::of::<MouseMoveEvent>() {
        0
    } else if event_type == TypeId::of::<MouseDownEvent>() {
        1
    } else if event_type == TypeId::of::<MouseUpEvent>() {
        2
    } else if event_type == TypeId::of::<ScrollWheelEvent>() {
        3
    } else if event_type == TypeId::of::<MouseExitEvent>() {
        4
    } else if event_type == TypeId::of::<FileDropEvent>() {
        5
    } else {
        6
    }
}

impl<Listener> MouseListeners<Listener> {
    pub(super) fn len(&self) -> usize {
        self.listeners.len()
    }

    pub(super) fn clear(&mut self) {
        self.tags.clear();
        self.event_mask = 0;
        // callback captures may panic while dropping; leave metadata empty first.
        self.listeners.clear();
    }

    #[inline]
    pub(super) fn push(&mut self, event_type: TypeId, listener: Listener) {
        let tag = event_tag(event_type);
        self.listeners.push(Some(listener));
        self.tags.push(tag);
        self.event_mask |= 1 << tag;
    }

    pub(super) fn reuse_range(&mut self, previous: &mut Self, range: Range<usize>) {
        let tags = &previous.tags[range.clone()];
        if tags.is_empty() {
            return;
        }
        self.tags.extend_from_slice(tags);
        self.listeners
            .extend(previous.listeners[range].iter_mut().map(Option::take));
        // the source may contain event types outside the reused range.
        // retaining those bits only disables shortcuts, never callbacks.
        self.event_mask |= previous.event_mask;
    }

    pub(super) fn dispatch(
        &mut self,
        event_type: TypeId,
        mut handler: impl FnMut(&mut Listener, bool) -> bool,
    ) {
        let tag = event_tag(event_type);
        let bit = 1 << tag;
        if self.event_mask & bit == 0 {
            return;
        }

        if self.event_mask == bit {
            for listener in &mut self.listeners {
                if !handler(listener.as_mut().unwrap(), true) {
                    return;
                }
            }
            for listener in self.listeners.iter_mut().rev() {
                if !handler(listener.as_mut().unwrap(), false) {
                    return;
                }
            }
        } else {
            let full_len = self.tags.len() / BLOCK_SIZE * BLOCK_SIZE;
            let (full_listeners, tail_listeners) = self.listeners.split_at_mut(full_len);
            let (full_tags, tail_tags) = self.tags.split_at(full_len);
            for (listeners, tags) in full_listeners
                .chunks_exact_mut(BLOCK_SIZE)
                .zip(full_tags.chunks_exact(BLOCK_SIZE))
            {
                if !dispatch_block(listeners, tags, tag, true, &mut handler) {
                    return;
                }
            }
            for (listener, stored_tag) in tail_listeners.iter_mut().zip(tail_tags) {
                if *stored_tag == tag && !handler(listener.as_mut().unwrap(), true) {
                    return;
                }
            }
            for (listener, stored_tag) in tail_listeners.iter_mut().zip(tail_tags).rev() {
                if *stored_tag == tag && !handler(listener.as_mut().unwrap(), false) {
                    return;
                }
            }
            for (listeners, tags) in full_listeners
                .chunks_exact_mut(BLOCK_SIZE)
                .zip(full_tags.chunks_exact(BLOCK_SIZE))
                .rev()
            {
                if !dispatch_block(listeners, tags, tag, false, &mut handler) {
                    return;
                }
            }
        }
    }
}

const BLOCK_SIZE: usize = 16;

#[inline]
fn dispatch_block<Listener>(
    listeners: &mut [Option<Listener>],
    tags: &[u8],
    tag: u8,
    capture: bool,
    handler: &mut impl FnMut(&mut Listener, bool) -> bool,
) -> bool {
    debug_assert_eq!(listeners.len(), BLOCK_SIZE);
    debug_assert_eq!(tags.len(), BLOCK_SIZE);
    let first = tags[0];
    let repeated = [first; BLOCK_SIZE];
    // uniform runs need one fixed-size comparison rather than a tag
    // branch for each callback. safe downcasts remain in the callbacks.
    if tags == repeated.as_slice() {
        if first != tag {
            return true;
        }
        if capture {
            for listener in listeners {
                if !handler(listener.as_mut().unwrap(), true) {
                    return false;
                }
            }
        } else {
            for listener in listeners.iter_mut().rev() {
                if !handler(listener.as_mut().unwrap(), false) {
                    return false;
                }
            }
        }
    } else if capture {
        for (listener, stored_tag) in listeners.iter_mut().zip(tags) {
            if *stored_tag == tag && !handler(listener.as_mut().unwrap(), true) {
                return false;
            }
        }
    } else {
        for (listener, stored_tag) in listeners.iter_mut().zip(tags).rev() {
            if *stored_tag == tag && !handler(listener.as_mut().unwrap(), false) {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{any::Any, cell::Cell, rc::Rc};

    fn kind<Event: 'static>() -> TypeId {
        TypeId::of::<Event>()
    }

    fn ids(listeners: &mut MouseListeners<usize>, event_type: TypeId) -> Vec<usize> {
        let mut ids = Vec::new();
        listeners.dispatch(event_type, |listener, capture| {
            if capture {
                ids.push(*listener);
            }
            true
        });
        ids
    }

    fn mixed() -> MouseListeners<usize> {
        let mut listeners = MouseListeners::default();
        for (event_type, id) in [
            (kind::<MouseMoveEvent>(), 0),
            (kind::<MouseDownEvent>(), 1),
            (kind::<MouseMoveEvent>(), 2),
            (kind::<ScrollWheelEvent>(), 3),
            (kind::<MouseDownEvent>(), 4),
        ] {
            listeners.push(event_type, id);
        }
        listeners
    }

    #[test]
    fn mixed_registration_order_is_preserved_within_each_type() {
        let mut listeners = mixed();
        assert_eq!(listeners.len(), 5);
        assert_eq!(ids(&mut listeners, kind::<MouseMoveEvent>()), [0, 2]);
        assert_eq!(ids(&mut listeners, kind::<MouseDownEvent>()), [1, 4]);
        assert_eq!(ids(&mut listeners, kind::<ScrollWheelEvent>()), [3]);
        assert!(ids(&mut listeners, kind::<()>()).is_empty());
    }

    #[test]
    fn cached_ranges_preserve_flat_registration_offsets() {
        let mut previous = mixed();
        let mut next = MouseListeners::default();
        next.push(kind::<ScrollWheelEvent>(), 10);
        next.push(kind::<MouseDownEvent>(), 11);
        next.reuse_range(&mut previous, 1..4);
        next.push(kind::<MouseMoveEvent>(), 12);
        assert_eq!(next.len(), 6);
        assert_eq!(ids(&mut next, kind::<MouseMoveEvent>()), [2, 12]);
        assert_eq!(ids(&mut next, kind::<MouseDownEvent>()), [11, 1]);
        assert_eq!(ids(&mut next, kind::<ScrollWheelEvent>()), [10, 3]);

        let mut third = MouseListeners::default();
        third.push(kind::<MouseMoveEvent>(), 20);
        third.reuse_range(&mut next, 2..5);
        assert_eq!(third.len(), 4);
        assert_eq!(ids(&mut third, kind::<MouseMoveEvent>()), [20, 2]);
        assert_eq!(ids(&mut third, kind::<MouseDownEvent>()), [1]);
        assert_eq!(ids(&mut third, kind::<ScrollWheelEvent>()), [3]);
    }

    #[test]
    fn clear_retains_capacity_without_retaining_tags_or_callbacks() {
        let mut listeners = mixed();
        let callback_capacity = listeners.listeners.capacity();
        let tag_capacity = listeners.tags.capacity();
        listeners.clear();
        assert_eq!(listeners.len(), 0);
        assert_eq!(listeners.listeners.capacity(), callback_capacity);
        assert_eq!(listeners.tags.capacity(), tag_capacity);
        assert_eq!(listeners.event_mask, 0);
        listeners.push(kind::<MouseDownEvent>(), 10);
        assert!(ids(&mut listeners, kind::<MouseMoveEvent>()).is_empty());
        assert_eq!(ids(&mut listeners, kind::<MouseDownEvent>()), [10]);
    }

    #[test]
    fn partial_replay_mask_never_admits_an_unrelated_known_type() {
        let mut previous = mixed();
        let mut next = MouseListeners::default();
        next.reuse_range(&mut previous, 0..1);
        assert_ne!(next.event_mask, 1 << event_tag(kind::<MouseMoveEvent>()));
        assert_eq!(ids(&mut next, kind::<MouseMoveEvent>()), [0]);
        assert!(ids(&mut next, kind::<MouseDownEvent>()).is_empty());
        assert!(ids(&mut next, kind::<ScrollWheelEvent>()).is_empty());
    }

    #[test]
    fn an_empty_replay_range_does_not_change_the_mask() {
        let mut previous = mixed();
        let mut next = MouseListeners::default();
        next.reuse_range(&mut previous, 1..1);
        assert_eq!(next.len(), 0);
        assert_eq!(next.event_mask, 0);
    }

    type Callback = Box<dyn FnMut(bool, &mut Trace)>;

    #[test]
    fn clear_keeps_parallel_storage_consistent_if_a_capture_drop_panics() {
        struct PanicOnce {
            panic: Rc<Cell<bool>>,
            drops: Rc<Cell<usize>>,
        }

        impl Drop for PanicOnce {
            fn drop(&mut self) {
                self.drops.set(self.drops.get() + 1);
                assert!(!self.panic.replace(false), "capture drop panic");
            }
        }

        let panic = Rc::new(Cell::new(true));
        let drops = Rc::new(Cell::new(0));
        let mut listeners = MouseListeners::default();
        for id in 0..32 {
            let event_type = if id % 2 == 0 {
                kind::<MouseMoveEvent>()
            } else {
                kind::<MouseDownEvent>()
            };
            listeners.push(
                event_type,
                PanicOnce {
                    panic: panic.clone(),
                    drops: drops.clone(),
                },
            );
        }

        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| listeners.clear()));
        assert!(result.is_err());
        assert_eq!(drops.get(), 32);
        assert_eq!(listeners.len(), 0);
        assert!(listeners.tags.is_empty());
        assert_eq!(listeners.event_mask, 0);

        listeners.push(
            kind::<ScrollWheelEvent>(),
            PanicOnce {
                panic,
                drops: drops.clone(),
            },
        );
        let mut calls = 0;
        listeners.dispatch(kind::<ScrollWheelEvent>(), |_, _| {
            calls += 1;
            true
        });
        assert_eq!(calls, 2);
        listeners.clear();
        assert_eq!(drops.get(), 33);
    }

    #[derive(Default)]
    struct Trace {
        calls: Vec<(usize, bool, usize)>,
        stop: Option<(usize, bool)>,
        stopped: bool,
    }

    fn callback(id: usize) -> Callback {
        let mut calls = 0;
        Box::new(move |capture, trace| {
            calls += 1;
            trace.calls.push((id, capture, calls));
            if trace.stop == Some((id, capture)) {
                trace.stopped = true;
            }
        })
    }

    fn dispatch(listeners: &mut MouseListeners<Callback>, event_type: TypeId, trace: &mut Trace) {
        listeners.dispatch(event_type, |listener, capture| {
            listener(capture, trace);
            !trace.stopped
        });
    }

    #[test]
    fn stateful_capture_and_bubble_order_survives_cached_replay() {
        let mut previous = MouseListeners::default();
        for (event_type, id) in [
            (kind::<MouseMoveEvent>(), 0),
            (kind::<MouseDownEvent>(), 1),
            (kind::<MouseMoveEvent>(), 2),
            (kind::<ScrollWheelEvent>(), 3),
        ] {
            previous.push(event_type, callback(id));
        }
        let mut trace = Trace::default();
        dispatch(&mut previous, kind::<MouseMoveEvent>(), &mut trace);
        assert_eq!(
            trace.calls,
            [(0, true, 1), (2, true, 1), (2, false, 2), (0, false, 2)]
        );

        let mut next = MouseListeners::default();
        next.push(kind::<ScrollWheelEvent>(), callback(4));
        next.reuse_range(&mut previous, 0..4);
        previous.clear();
        trace.calls.clear();
        dispatch(&mut next, kind::<MouseMoveEvent>(), &mut trace);
        assert_eq!(
            trace.calls,
            [(0, true, 3), (2, true, 3), (2, false, 4), (0, false, 4)]
        );
        trace.calls.clear();
        dispatch(&mut next, kind::<ScrollWheelEvent>(), &mut trace);
        assert_eq!(
            trace.calls,
            [(4, true, 1), (3, true, 1), (3, false, 2), (4, false, 2)]
        );
    }

    #[test]
    fn matching_handlers_can_stop_capture_or_bubble_in_both_paths() {
        for mixed in [false, true] {
            for stop in [(0, true), (2, true), (2, false), (0, false)] {
                let mut listeners = MouseListeners::default();
                listeners.push(kind::<MouseMoveEvent>(), callback(0));
                if mixed {
                    listeners.push(kind::<MouseDownEvent>(), callback(1));
                }
                listeners.push(kind::<MouseMoveEvent>(), callback(2));
                let mut trace = Trace {
                    stop: Some(stop),
                    ..Trace::default()
                };
                dispatch(&mut listeners, kind::<MouseMoveEvent>(), &mut trace);
                let expected = [(0, true, 1), (2, true, 1), (2, false, 2), (0, false, 2)];
                let last = expected
                    .iter()
                    .position(|(id, capture, _)| (*id, *capture) == stop)
                    .unwrap();
                assert_eq!(trace.calls, expected[..=last]);
            }
        }
    }

    #[test]
    fn uniform_matching_blocks_and_scalar_tails_keep_global_phase_order() {
        for len in [0, 1, 15, 16, 17, 31, 32, 33, 63, 64, 65] {
            let mut listeners = MouseListeners::default();
            for id in 0..len {
                listeners.push(kind::<MouseMoveEvent>(), callback(id));
            }
            listeners.event_mask |= 1 << event_tag(kind::<MouseDownEvent>());
            let mut trace = Trace::default();
            dispatch(&mut listeners, kind::<MouseMoveEvent>(), &mut trace);
            let expected = (0..len)
                .map(|id| (id, true, 1))
                .chain((0..len).rev().map(|id| (id, false, 2)))
                .collect::<Vec<_>>();
            assert_eq!(trace.calls, expected, "length {len}");
        }
    }

    #[test]
    fn uniform_other_blocks_are_skipped_before_and_after_matching_blocks() {
        let mut listeners = MouseListeners::default();
        for id in 0..51 {
            let event_type = if (0..16).contains(&id) || id == 49 {
                kind::<MouseDownEvent>()
            } else if (32..48).contains(&id) {
                kind::<ScrollWheelEvent>()
            } else {
                kind::<MouseMoveEvent>()
            };
            listeners.push(event_type, callback(id));
        }
        let mut trace = Trace::default();
        dispatch(&mut listeners, kind::<MouseMoveEvent>(), &mut trace);
        let matching = (16..32).chain([48, 50]).collect::<Vec<_>>();
        let expected = matching
            .iter()
            .map(|id| (*id, true, 1))
            .chain(matching.iter().rev().map(|id| (*id, false, 2)))
            .collect::<Vec<_>>();
        assert_eq!(trace.calls, expected);
    }

    #[test]
    fn propagation_stops_at_uniform_mixed_and_tail_boundaries() {
        for len in [15, 16, 17, 31, 32, 33, 64, 65] {
            for mixed_tags in [false, true] {
                let matching = (0..len - 1)
                    .filter(|id| !mixed_tags || id % 7 != 6)
                    .collect::<Vec<_>>();
                let complete = matching
                    .iter()
                    .map(|id| (*id, true, 1))
                    .chain(matching.iter().rev().map(|id| (*id, false, 2)))
                    .collect::<Vec<_>>();
                for stop_id in [0, 14, 15, 16, 17, 30, 31, 32, len - 2] {
                    if !matching.contains(&stop_id) {
                        continue;
                    }
                    for capture in [true, false] {
                        let mut listeners = MouseListeners::default();
                        for id in 0..len {
                            let event_type = if matching.contains(&id) {
                                kind::<MouseMoveEvent>()
                            } else {
                                kind::<MouseDownEvent>()
                            };
                            listeners.push(event_type, callback(id));
                        }
                        let mut trace = Trace {
                            stop: Some((stop_id, capture)),
                            ..Trace::default()
                        };
                        dispatch(&mut listeners, kind::<MouseMoveEvent>(), &mut trace);
                        let last = complete
                            .iter()
                            .position(|(id, phase, _)| (*id, *phase) == (stop_id, capture))
                            .unwrap();
                        assert_eq!(
                            trace.calls,
                            complete[..=last],
                            "length {len}, mixed={mixed_tags}, stop={stop_id}/{capture}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn polluted_masks_preserve_state_across_replayed_full_blocks() {
        let mut source = MouseListeners::default();
        source.push(kind::<MouseDownEvent>(), callback(999));
        for id in 0..128 {
            source.push(kind::<MouseMoveEvent>(), callback(id));
        }
        source.push(kind::<ScrollWheelEvent>(), callback(998));
        let mut previous = MouseListeners::default();
        previous.reuse_range(&mut source, 1..129);
        let mut next = MouseListeners::default();
        for frame in 0..6 {
            let mut trace = Trace::default();
            dispatch(&mut previous, kind::<MouseMoveEvent>(), &mut trace);
            let expected = (0..128)
                .map(|id| (id, true, frame * 2 + 1))
                .chain((0..128).rev().map(|id| (id, false, frame * 2 + 2)))
                .collect::<Vec<_>>();
            assert_eq!(trace.calls, expected, "frame {frame}");
            assert_ne!(
                previous.event_mask,
                1 << event_tag(kind::<MouseMoveEvent>())
            );
            next.reuse_range(&mut previous, 0..128);
            previous.clear();
            std::mem::swap(&mut previous, &mut next);
        }
    }

    type ErasedCallback = Box<dyn FnMut(&dyn Any, &mut Vec<usize>)>;

    #[test]
    fn unknown_types_keep_safe_downcasts_in_the_fallback_group() {
        struct FutureEvent;
        struct OtherFutureEvent;
        let mut listeners = MouseListeners::<ErasedCallback>::default();
        listeners.push(
            kind::<FutureEvent>(),
            Box::new(|event, trace| {
                if event.is::<FutureEvent>() {
                    trace.push(1);
                }
            }),
        );
        listeners.push(
            kind::<OtherFutureEvent>(),
            Box::new(|event, trace| {
                if event.is::<OtherFutureEvent>() {
                    trace.push(2);
                }
            }),
        );
        let mut trace = Vec::new();
        listeners.dispatch(kind::<FutureEvent>(), |listener, _| {
            listener(&FutureEvent, &mut trace);
            true
        });
        assert_eq!(trace, [1, 1]);
        trace.clear();
        listeners.dispatch(kind::<OtherFutureEvent>(), |listener, _| {
            listener(&OtherFutureEvent, &mut trace);
            true
        });
        assert_eq!(trace, [2, 2]);
    }

    #[test]
    fn full_unknown_tag_blocks_keep_each_callback_safe_downcast() {
        struct FutureEvent;
        struct OtherFutureEvent;
        let mut listeners = MouseListeners::<ErasedCallback>::default();
        for id in 0..48 {
            let (event_type, callback): (TypeId, ErasedCallback) = if id % 2 == 0 {
                (
                    kind::<FutureEvent>(),
                    Box::new(move |event, trace| {
                        if event.is::<FutureEvent>() {
                            trace.push(id);
                        }
                    }),
                )
            } else {
                (
                    kind::<OtherFutureEvent>(),
                    Box::new(move |event, trace| {
                        if event.is::<OtherFutureEvent>() {
                            trace.push(id);
                        }
                    }),
                )
            };
            listeners.push(event_type, callback);
        }
        listeners.event_mask |= 1 << event_tag(kind::<MouseMoveEvent>());
        let mut trace = Vec::new();
        listeners.dispatch(kind::<FutureEvent>(), |listener, _| {
            listener(&FutureEvent, &mut trace);
            true
        });
        let matching = (0..48).step_by(2).collect::<Vec<_>>();
        let expected = matching
            .iter()
            .copied()
            .chain(matching.iter().rev().copied())
            .collect::<Vec<_>>();
        assert_eq!(trace, expected);
    }

    struct OwnedListener {
        calls: Rc<Cell<usize>>,
        drops: Rc<Cell<usize>>,
    }

    impl Drop for OwnedListener {
        fn drop(&mut self) {
            self.drops.set(self.drops.get() + 1);
        }
    }

    #[test]
    fn replay_moves_exclusively_owned_callback_state_once() {
        let calls = Rc::new(Cell::new(0));
        let drops = Rc::new(Cell::new(0));
        let mut previous = MouseListeners::default();
        previous.push(
            kind::<MouseMoveEvent>(),
            OwnedListener {
                calls: calls.clone(),
                drops: drops.clone(),
            },
        );
        let mut next = MouseListeners::default();
        for frame in 0..6 {
            previous.dispatch(kind::<MouseMoveEvent>(), |listener, capture| {
                if capture {
                    listener.calls.set(listener.calls.get() + 1);
                }
                true
            });
            next.reuse_range(&mut previous, 0..1);
            previous.clear();
            std::mem::swap(&mut previous, &mut next);
            assert_eq!(calls.get(), frame + 1);
            assert_eq!(drops.get(), 0);
        }
        previous.clear();
        assert_eq!(drops.get(), 1);
    }
}
