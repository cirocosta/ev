//! Publish durable records and transient frames to live subscribers.

use crate::{
    Arc, Inner, Lag, Ordering, Published, Session, TYPE_LIVE, TYPE_TEXT, Value, journal, lock,
    text, timing,
};

/// Count a full queue's loss and decide whether the subscriber stays. A
/// follower needs a fresh snapshot after a missed text delta, live reset,
/// or actual controller change,
/// even if the model stops streaming. Off the path of a frame queued.
#[cold]
fn full(fanout: &timing::Fanout, lag: &Lag, frame: &Published, control_changed: bool) -> bool {
    let kind = text(frame, "type");
    if frame["seq"].as_u64().unwrap_or(0) == 0 && kind != TYPE_LIVE {
        timing::bump(&lag.missed, 1);
        timing::bump(&fanout.dropped, 1);
        if !lag.passive || !(kind == TYPE_TEXT || control_changed) {
            return true;
        }
    }
    // publish the loss count before marking the subscription slow.
    lag.slow.swap(true, Ordering::AcqRel);
    timing::bump(&fanout.removed, 1);
    false
}

impl Session {
    /// Publish a transient frame, encoded once for every subscriber.
    pub(super) fn broadcast(&self, owner: &mut Inner, frame: Value) {
        self.broadcast_live(owner, frame, false);
    }
    pub(super) fn broadcast_live(&self, owner: &mut Inner, frame: Value, control_changed: bool) {
        if lock(&self.subscribers).senders.is_empty() {
            return;
        }
        // a JSON value always encodes: its keys are strings and its numbers
        // finite.
        let Ok(line) = journal::encode(&frame) else {
            return;
        };
        self.publish_frame(owner, Arc::new(frame), line, control_changed);
    }
    /// Hand `event` and its encoded `line` to every subscriber. A durable
    /// record is only published after its append succeeded.
    pub(super) fn publish(&self, owner: &mut Inner, event: Arc<Value>, line: bytes::Bytes) {
        self.publish_frame(owner, event, line, false);
    }
    fn publish_frame(
        &self,
        _owner: &Inner,
        event: Arc<Value>,
        line: bytes::Bytes,
        control_changed: bool,
    ) {
        let mut registry = lock(&self.subscribers);
        if registry.senders.is_empty() {
            return;
        }
        let published = Published { event, line };
        let subscribers = registry.senders.len();
        let fanout = &*self.fanout;
        #[cfg(all(test, feature = "perf"))]
        let observed = self.subscriber_walk.start();
        registry.senders.retain(|_, subscriber| {
            match subscriber.sender.try_send(published.clone()) {
                Ok(()) => true,
                Err(flume::TrySendError::Full(frame)) => {
                    full(fanout, &subscriber.lag, &frame, control_changed)
                }
                Err(flume::TrySendError::Disconnected(_)) => false,
            }
        });
        #[cfg(all(test, feature = "perf"))]
        if observed {
            self.subscriber_walk.finish();
        }
        if registry.senders.len() != subscribers {
            self.listing_changed();
        }
    }
}
