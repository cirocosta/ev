//! The machines the local server knows: who they are, how to reach
//! them, and which ones discovery no longer finds.
//!
//! State is the truth here and a wake is a hint: every reader looks at
//! the registry before it waits and again after each wake, and the wake
//! (`changed`) carries no data.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use ev_client::{Client, Server, Transport};
use parking_lot::Mutex;
use rustc_hash::FxHashSet;
use tokio::sync::{Notify, watch};
use tokio::time::Instant;

use super::ClientConfig;

/// The name the local machine goes by until a discovery names it.
pub(super) const LOCAL: &str = "local";

/// One machine of the registry.
pub(super) struct Known {
    pub(super) transport: Transport,
    /// Counts the endpoints this machine had: a listing's entity tag is
    /// only good for the endpoint that gave it.
    pub(super) generation: u64,
    /// Whether this is the local server.
    pub(super) local: bool,
    /// Since when discovery has not found it.
    pub(super) missing_since: Option<Instant>,
    client: Client,
}

#[derive(Default)]
pub(super) struct State {
    machines: BTreeMap<Arc<str>, Known>,
    /// The local machine's name, once discovery gave it.
    local_name: Option<Arc<str>>,
    /// Why the last discovery failed; cleared by one that succeeded.
    discovery_error: Option<Arc<str>>,
    /// When discovery last answered, well or not.
    discovered: Option<Instant>,
    /// Whether any discovery has succeeded.
    found_once: bool,
}

/// What a machine's task needs to list it.
pub(super) struct Target {
    pub(super) transport: Transport,
    pub(super) generation: u64,
    pub(super) missing_since: Option<Instant>,
    /// The local machine's discovery failure, which lists nothing.
    pub(super) error: Option<Arc<str>>,
}

pub(super) struct Registry {
    state: Mutex<State>,
    /// Counts the changes of the state; waiting on it is the wake.
    changed: watch::Sender<u64>,
    /// A machine failed: discovery may know why.
    pub(super) rediscover: Notify,
    /// Only one discovery runs at a time.
    pub(super) discovering: tokio::sync::Mutex<()>,
}

impl Registry {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(State::default()),
            changed: watch::channel(0).0,
            rediscover: Notify::new(),
            discovering: tokio::sync::Mutex::new(()),
        }
    }

    pub(super) fn subscribe(&self) -> watch::Receiver<u64> {
        self.changed.subscribe()
    }

    fn bump(&self) {
        self.changed.send_modify(|n| *n += 1);
    }

    /// The transport of `machine`, if the registry has it.
    pub(super) fn transport(&self, machine: &str) -> Option<Transport> {
        self.state
            .lock()
            .machines
            .get(machine)
            .map(|known| known.transport.clone())
    }

    /// The names of the machines held.
    pub(super) fn names(&self) -> Vec<Arc<str>> {
        self.state.lock().machines.keys().cloned().collect()
    }

    pub(super) fn target(&self, machine: &str) -> Option<Target> {
        let state = self.state.lock();
        let known = state.machines.get(machine)?;
        Some(Target {
            transport: known.transport.clone(),
            generation: known.generation,
            missing_since: known.missing_since,
            error: known.local.then(|| state.discovery_error.clone()).flatten(),
        })
    }

    /// The local machine's name, `local` before discovery gave one.
    pub(super) fn local_name(&self) -> Arc<str> {
        self.state
            .lock()
            .local_name
            .clone()
            .unwrap_or_else(|| LOCAL.into())
    }

    /// Whether a discovery has succeeded.
    pub(super) fn found_once(&self) -> bool {
        self.state.lock().found_once
    }

    /// When discovery last answered.
    pub(super) fn discovered(&self) -> Option<Instant> {
        self.state.lock().discovered
    }

    /// Takes in what a discovery found.
    pub(super) fn found(&self, servers: Vec<Server>, now: Instant) {
        let mut state = self.state.lock();
        let mut changed = state.discovery_error.take().is_some();
        state.discovered = Some(now);
        state.found_once = true;
        let mut seen: FxHashSet<Arc<str>> = FxHashSet::default();
        for server in servers {
            let name: Arc<str> = match state.machines.get_key_value(server.machine.as_str()) {
                Some((name, _)) => Arc::clone(name),
                None => server.machine.as_str().into(),
            };
            if server.local {
                state.local_name = Some(Arc::clone(&name));
            }
            seen.insert(Arc::clone(&name));
            match state.machines.get_mut(&name) {
                Some(known) if known.client.endpoint() == server.client.endpoint() => {
                    changed |= known.missing_since.take().is_some();
                }
                Some(known) => {
                    // a transport that cannot be made leaves the old one.
                    if let Ok(transport) = server.client.transport() {
                        known.transport = transport;
                        known.client = server.client;
                        known.generation += 1;
                        known.missing_since = None;
                        changed = true;
                    }
                }
                None => {
                    if let Ok(transport) = server.client.transport() {
                        state.machines.insert(
                            name,
                            Known {
                                transport,
                                generation: 0,
                                local: server.local,
                                missing_since: None,
                                client: server.client,
                            },
                        );
                        changed = true;
                    }
                }
            }
        }
        for (name, known) in &mut state.machines {
            if !seen.contains(name) && known.missing_since.is_none() {
                known.missing_since = Some(now);
                changed = true;
            }
        }
        drop(state);
        if changed {
            self.bump();
        }
    }

    /// Notes that a discovery failed, and says whether `why` is news.
    pub(super) fn failed(&self, why: &Arc<str>, now: Instant, name: Option<Arc<str>>) -> bool {
        let mut state = self.state.lock();
        state.discovered = Some(now);
        if let Some(name) = name
            && state.local_name.is_none()
            && !state.machines.contains_key(&name)
        {
            state.local_name = Some(name);
        }
        let news = state.discovery_error.as_ref() != Some(why);
        state.discovery_error = Some(Arc::clone(why));
        drop(state);
        if news {
            self.bump();
        }
        news
    }

    /// Drops a machine that stayed missing.
    pub(super) fn forget(&self, machine: &str) {
        let mut state = self.state.lock();
        let gone = state
            .machines
            .get(machine)
            .is_some_and(|known| known.missing_since.is_some());
        if gone {
            state.machines.remove(machine);
        }
        drop(state);
        if gone {
            self.bump();
        }
    }
}

/// How the registry's discovery is paced.
pub(super) fn discovery_wait(config: &ClientConfig, found_once: bool) -> Duration {
    // until the local server answers once, ask as often as machines are
    // listed: it may be starting.
    if found_once {
        config.discover_interval
    } else {
        config.list_interval.min(config.discover_interval)
    }
}
