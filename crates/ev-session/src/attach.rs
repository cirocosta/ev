//! Attaching a viewer without loading the session. A viewer follows a
//! loaded session through a passive subscription, which an unload ends;
//! it reads a settled, unloaded session's records from its journal and
//! waits for the session to load, then attaches again from the cursor
//! after the records it has. Each attach starts from that cursor, so a
//! viewer never misses or repeats a record across the handoffs.
use crate::journal::Journal;
use crate::{
    ErrorCode, Manager, Result, SessionError, Subscription, frame, json, lock, validate_id,
};

/// How a viewer follows a session from its cursor.
pub enum Attached {
    /// The session is loaded: its records after the cursor and its live
    /// frames, until an unload ends the subscription.
    Live(Subscription),
    /// The session is not loaded and leaves nothing to do when it loads.
    Dormant(Dormant),
}
/// An unloaded session's records after the cursor, read from its journal.
pub struct Dormant {
    /// The records as journaled, one JSON line each.
    pub replay: Vec<u8>,
    /// The cursor after `replay`.
    pub next: u64,
    /// The live frame a loaded idle session would send.
    pub live: serde_json::Value,
    /// Receives a message once the session loads.
    pub loaded: flume::Receiver<()>,
}

/// Attempts before an attach gives up on a session that keeps unloading
/// between its lookup and its subscription.
const ATTEMPTS: usize = 8;

impl Manager {
    /// Follow session `id` after cursor `after` without loading it when it
    /// is settled; an unsettled session loads, so recovery and resumed
    /// work record what they must, as before.
    pub fn attach(&self, id: &str, after: u64) -> Result<Attached> {
        validate_id(id)?;
        for _ in 0..ATTEMPTS {
            let loaded = lock(&self.sessions).get(id).cloned();
            let session = match loaded {
                Some(session) => session,
                None if self.describe(id)?["settled"] != true => self.get(id)?,
                None => {
                    // watch before looking again: a load after the look
                    // signals the watch.
                    let watch = self.watch_load(id);
                    if lock(&self.sessions).contains_key(id) {
                        continue;
                    }
                    let (replay, next) = Journal::read_after(&self.path(id), after)?;
                    return Ok(Attached::Dormant(Dormant {
                        replay,
                        next,
                        live: frame(
                            "live",
                            "live",
                            json!({"controller":"","status":{"activity":""},"text":""}),
                        ),
                        loaded: watch,
                    }));
                }
            };
            match session.subscribe_passive(after) {
                Ok(subscription) => return Ok(Attached::Live(subscription)),
                // unloaded since the lookup.
                Err(error) if error.code == ErrorCode::Closed => {}
                Err(error) => return Err(error),
            }
        }
        Err(SessionError::unavailable(
            "the session kept unloading as it was attached; attach again",
        ))
    }
    /// A receiver that gets a message once session `id` loads.
    fn watch_load(&self, id: &str) -> flume::Receiver<()> {
        let (sender, receiver) = flume::bounded(1);
        let mut watches = lock(&self.watches);
        let waiting = watches.entry(id.to_owned()).or_default();
        // a viewer that left drops its receiver.
        waiting.retain(|sender| !sender.is_disconnected());
        waiting.push(sender);
        receiver
    }
    /// Signal the viewers waiting for `id` to load; call it once the
    /// session is in the map, or once its journal is deleted.
    pub(crate) fn signal_loaded(&self, id: &str) {
        if let Some(waiting) = lock(&self.watches).remove(id) {
            for sender in waiting {
                let _ = sender.try_send(());
            }
        }
    }
}
