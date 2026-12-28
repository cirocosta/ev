//! Register live subscribers and deliver durable records and transient frames.

use crate::{
    Arc, ErrorCode, Inner, Lag, Ordering, Published, Result, Session, SessionError, Subscriber,
    Subscription, TYPE_LIVE, TYPE_TEXT, Value, frame, journal, json, lock, text, timing,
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

impl Subscription {
    /// Decode and take the replayed records.
    pub fn take_replay(&mut self) -> Result<Vec<Value>> {
        std::mem::take(&mut self.replay)
            .iter()
            .map(|line| serde_json::from_slice(line).map_err(Into::into))
            .collect()
    }
    /// If the session removed this subscription because its queue was
    /// full, the transient frames the queue could not take. Call it once
    /// the queue has ended: the frames it held arrive first.
    pub fn behind(&self) -> Option<u64> {
        // flume marks the end with a relaxed store, which orders nothing.
        // read-modify-writes of one atomic are ordered, though: had this
        // one come before the removal's, the removal's would read from it,
        // and the end this subscription saw would happen after its own
        // reading of it. So it reads the flag set, and the drops counted
        // before it, without the session, which may be gone.
        self.lag
            .slow
            .fetch_or(false, Ordering::AcqRel)
            .then(|| self.lag.missed.load(Ordering::Relaxed))
    }
    /// Count this subscription as its stream's attach again after the
    /// previous one ended, the stream's `count`th.
    pub fn note_reattach(&self, count: u64) {
        self.lag.reattached.store(count, Ordering::Relaxed);
        self.counted
            .fanout()
            .reattached
            .fetch_add(1, Ordering::Relaxed);
    }
}
impl Drop for Subscription {
    fn drop(&mut self) {
        if let Some(session) = self.session.upgrade() {
            let mut subscribers = lock(&session.subscribers);
            subscribers.diagnostics.remove(&self.id);
            if !self.passive {
                subscribers.active = std::time::Instant::now();
            }
            // Fanout or unload may have removed the sender already.
            if subscribers.senders.remove(&self.id).is_some() {
                session.listing_changed();
            }
        }
    }
}

impl Session {
    pub fn subscribe(self: &Arc<Self>, after: u64) -> Result<Subscription> {
        self.subscribe_as(after, false)
    }
    /// Subscribe without keeping the session loaded or counting as
    /// activity: an unload ends the subscription, after its queued frames.
    pub fn subscribe_passive(self: &Arc<Self>, after: u64) -> Result<Subscription> {
        self.subscribe_as(after, true)
    }
    fn subscribe_as(self: &Arc<Self>, after: u64, passive: bool) -> Result<Subscription> {
        let mut owner = lock(&self.inner);
        // a passive subscriber of a stopping session attaches again once
        // it unloads; a closed session still replays.
        if owner.unloaded || (passive && owner.stopping && !owner.state.closed) {
            return Err(SessionError::closed());
        }
        if !passive {
            lock(&self.subscribers).active = std::time::Instant::now();
        }
        if after > owner.journal.len() as u64 {
            return Err(SessionError::new(
                ErrorCode::Cursor,
                "the session log is shorter than the client's; attach again",
            ));
        }
        // the retained lines share their buffers, so cloning them is cheap.
        let replay = owner.journal.lines()
            [usize::try_from(after).expect("validated replay cursor")..]
            .to_vec();
        let (sender, receiver) = flume::bounded(1024);
        owner.next_subscriber += 1;
        let id = owner.next_subscriber;
        let lag = Arc::new(Lag {
            id,
            passive,
            ..Lag::default()
        });
        // Keep `inner` from the replay snapshot through registration so no
        // publish can slip between them.
        {
            let mut subscribers = lock(&self.subscribers);
            subscribers.diagnostics.insert(id, lag.clone());
            subscribers.senders.insert(
                id,
                Subscriber {
                    sender,
                    lag: lag.clone(),
                },
            );
            self.listing_changed();
        }
        let mut status = json!({"activity":owner.activity});
        if let Some((retry, started)) = &owner.provider_retry {
            let elapsed = started.elapsed().as_millis().try_into().unwrap_or(u64::MAX);
            let delay_ms = retry.delay_ms.saturating_sub(elapsed);
            if delay_ms > 0 {
                status["provider_retry"] = json!(ev_protocol::ProviderRetry {
                    delay_ms,
                    ..retry.clone()
                });
            }
        }
        let live = frame(
            "live",
            "live",
            json!({"lineage":owner.journal.lineage,"controller":owner.controller,"status":status,"text":owner.partial}),
        );
        let next = owner.journal.len() as u64;
        drop(owner);
        Ok(Subscription {
            replay,
            next,
            live,
            receiver,
            id,
            passive,
            session: Arc::downgrade(self),
            lag,
            counted: self.counted.clone(),
        })
    }

    /// End delivery; the draining streams remove their diagnostics on drop.
    pub(super) fn end_subscriptions(&self, _owner: &Inner) {
        let mut subscribers = lock(&self.subscribers);
        subscribers.senders.clear();
        self.listing_changed();
    }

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
