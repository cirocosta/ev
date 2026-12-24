//! The machines the local server knows: who they are, how to reach
//! them, and which ones discovery no longer finds.
//!
//! State is the truth here and a wake is a hint: every reader looks at
//! the registry before it waits and again after each wake, and the wake
//! (`changed`) carries no data.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ev_client::{Client, Endpoint, Server, Transport};
use parking_lot::Mutex;
use rustc_hash::FxHashSet;
use tokio::sync::{Notify, OnceCell, watch};
use tokio::time::Instant;

use super::ClientConfig;

/// The name the local machine goes by until a discovery names it.
pub(super) const LOCAL: &str = "local";
const FILE_RETRY: Duration = Duration::from_secs(30);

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
    registration: u64,
    current: Arc<AtomicBool>,
    capabilities: Arc<OnceCell<Capabilities>>,
    /// advances on invalidation, not on an optional-capability cache miss
    capability_epoch: u64,
    file_current: Arc<AtomicBool>,
    file_retry: Option<Instant>,
    client: Client,
}

impl Known {
    fn routed(&self, beacon: &Beacon) -> Routed {
        Routed {
            transport: self.transport.clone(),
            generation: beacon.generation,
            moved: beacon.moved.subscribe(),
            origin: Arc::clone(&beacon.origin),
            registration: self.registration,
            current: self.current.clone(),
            capabilities: Arc::clone(&self.capabilities),
            capability_epoch: self.capability_epoch,
            file_current: Arc::clone(&self.file_current),
            file_blocked: self.file_retry.is_some(),
        }
    }

    fn invalidate_capabilities(&mut self) {
        self.capabilities = Arc::default();
        self.capability_epoch += 1;
    }

    fn reset_capabilities(&mut self) {
        self.invalidate_capabilities();
        self.file_retry = None;
        self.reset_file();
    }

    fn reset_file(&mut self) {
        self.file_current.store(false, Ordering::Release);
        self.file_current = Arc::new(AtomicBool::new(true));
    }
}

/// Where a machine was last reached, kept for as long as the registry
/// lives, even after the machine is forgotten: a machine that returns at
/// the same endpoint moved nothing, and an open follow tells by this.
struct Beacon {
    endpoint: Endpoint,
    /// The endpoint of an open follow outlives a temporary discovery absence.
    origin: Arc<AtomicBool>,
    /// Rises whenever the endpoint (url, socket path or token) changes.
    generation: u64,
    /// Holds `generation`; a follow waits on it.
    moved: watch::Sender<u64>,
}

/// A follow's route to its machine: the transport, the generation of
/// the endpoint it was made for, and a wake for when that changes.
pub(super) struct Routed {
    pub(super) transport: Transport,
    pub(super) generation: u64,
    /// A hint only: look at [`Registry::moved_since`] after each wake.
    pub(super) moved: watch::Receiver<u64>,
    pub(super) origin: Arc<AtomicBool>,
    registration: u64,
    pub(super) current: Arc<AtomicBool>,
    pub(super) capabilities: Arc<OnceCell<Capabilities>>,
    capability_epoch: u64,
    pub(super) file_current: Arc<AtomicBool>,
    pub(super) file_blocked: bool,
}

/// Keep only the capabilities used by the data plane. The full server
/// report can also contain a large model catalogue.
#[derive(Debug)]
#[allow(clippy::struct_excessive_bools)] // one flag for each capability
pub(super) struct Capabilities {
    pub(super) session_inputs: Result<(), ev_client::Error>,
    pub(super) guarded_answer: bool,
    pub(super) file_read: bool,
    pub(super) assistant: bool,
    pub(super) named_assistants: bool,
    pub(super) pull_write_viewer: bool,
}

impl Routed {
    pub(super) async fn capabilities(&self) -> Result<&Capabilities, ev_client::Error> {
        self.capabilities
            .get_or_try_init(|| async {
                let info = self.transport.info().await?;
                let has = |name: &str| {
                    info.api == ev_protocol::API && info.capabilities.iter().any(|cap| cap == name)
                };
                Ok(Capabilities {
                    session_inputs: info.require_session_inputs(),
                    guarded_answer: has(ev_protocol::GUARDED_ANSWER_CAPABILITY),
                    file_read: has(ev_protocol::CONDITIONAL_FILE_READ_CAPABILITY),
                    assistant: has(ev_protocol::ASSISTANT_CAPABILITY),
                    named_assistants: has(ev_protocol::NAMED_ASSISTANTS_CAPABILITY),
                    pull_write_viewer: has(ev_protocol::PULL_WRITE_VIEWER_CAPABILITY),
                })
            })
            .await
    }

    /// Resolves when the machine's endpoint generation may have moved;
    /// never when the registry is gone.
    pub(super) async fn moved_wake(&mut self) {
        if self.moved.changed().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

#[derive(Default)]
pub(super) struct State {
    machines: BTreeMap<Arc<str>, Known>,
    beacons: BTreeMap<Arc<str>, Beacon>,
    registrations: u64,
    /// True until the next registration: what a machine not held is known by.
    absent: Arc<AtomicBool>,
    /// The local machine's name, once discovery gave it.
    local_name: Option<Arc<str>>,
    /// Why the last discovery failed; cleared by one that succeeded.
    discovery_error: Option<Arc<str>>,
    /// When discovery last answered, well or not.
    discovered: Option<Instant>,
    /// Whether any discovery has succeeded.
    found_once: bool,
}

impl State {
    /// Whether this is the local server under a name it no longer has. An
    /// open tab keeps its route; the directory lists only the new name.
    fn renamed(&self, name: &str, known: &Known) -> bool {
        known.local && self.local_name.as_deref().is_some_and(|now| now != name)
    }

    fn listing_error(&self, known: &Known) -> Option<&Arc<str>> {
        known
            .local
            .then_some(self.discovery_error.as_ref())
            .flatten()
    }
}

/// The identity of a listing endpoint, across discovery and forgetting.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct ListingRoute {
    registration: u64,
    generation: u64,
}

/// What a machine's task needs to list it.
pub(super) struct Target {
    pub(super) transport: Transport,
    pub(super) route: ListingRoute,
    pub(super) missing_since: Option<Instant>,
    /// The local machine has another name now.
    pub(super) renamed: bool,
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
            state: Mutex::new(State {
                absent: Arc::new(AtomicBool::new(true)),
                ..State::default()
            }),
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

    /// Selects the original registration and its transport in one lock.
    pub(super) fn transport_on_route(
        &self,
        machine: &str,
        route: &crate::DirectoryRoute,
    ) -> Option<Transport> {
        let state = self.state.lock();
        let known = state.machines.get(machine)?;
        Arc::ptr_eq(&known.current, &route.current).then(|| known.transport.clone())
    }

    /// Pin the follow origin, optional creation route and verification together.
    pub(super) fn submit_route(
        &self,
        machine: &str,
        origin: &crate::DirectoryRoute,
        start: Option<&crate::DirectoryRoute>,
    ) -> Option<Routed> {
        let state = self.state.lock();
        let known = state.machines.get(machine)?;
        let beacon = state.beacons.get(machine)?;
        if !Arc::ptr_eq(&beacon.origin, &origin.current)
            || start.is_some_and(|route| !Arc::ptr_eq(&known.current, &route.current))
        {
            return None;
        }
        Some(known.routed(beacon))
    }

    /// Recheck a refused capability on the next explicit request. Missing
    /// optional support is not evidence that the route or its other capabilities changed.
    pub(super) fn recheck_capabilities(&self, machine: &str, route: &Routed) {
        let mut state = self.state.lock();
        if let Some(known) = state.machines.get_mut(machine)
            && Arc::ptr_eq(&known.capabilities, &route.capabilities)
        {
            if known
                .capabilities
                .get()
                .is_some_and(|caps| caps.session_inputs.is_err())
            {
                known.invalidate_capabilities();
            } else {
                known.capabilities = Arc::default();
            }
        }
    }

    pub(super) fn routed(&self, machine: &str) -> Option<Routed> {
        let state = self.state.lock();
        Some(
            state
                .machines
                .get(machine)?
                .routed(state.beacons.get(machine)?),
        )
    }

    /// A negative watch capability is retried without polling old file bodies.
    pub(super) fn routed_file(&self, machine: &str) -> Option<Routed> {
        {
            let mut state = self.state.lock();
            let known = state.machines.get_mut(machine)?;
            if known
                .file_retry
                .is_some_and(|until| Instant::now() >= until)
            {
                known.reset_capabilities();
            }
        }
        self.routed(machine)
    }

    pub(super) fn refuse_file_watch(&self, machine: &str, route: &Routed) {
        let mut state = self.state.lock();
        if state
            .beacons
            .get(machine)
            .is_some_and(|beacon| beacon.generation == route.generation)
            && let Some(known) = state.machines.get_mut(machine)
            && known.registration == route.registration
            && known.capability_epoch == route.capability_epoch
            && Arc::ptr_eq(&known.file_current, &route.file_current)
        {
            if route.capabilities.get().is_some_and(|caps| caps.file_read) {
                // Compare with the probe that admitted the watch, even after a
                // soft refresh. The server may have changed, including input support.
                known.invalidate_capabilities();
            }
            known.file_retry = Some(Instant::now() + FILE_RETRY);
            known.reset_file();
        }
    }

    /// A reconnect can expose a new server at the same endpoint.
    pub(super) fn reset_capabilities(&self, machine: &str, generation: u64) {
        let mut state = self.state.lock();
        if state
            .beacons
            .get(machine)
            .is_some_and(|beacon| beacon.generation == generation)
            && let Some(known) = state.machines.get_mut(machine)
        {
            known.reset_capabilities();
        }
    }

    pub(super) fn follow_origin(
        &self,
        machine: &str,
        generation: u64,
    ) -> Option<Arc<crate::DirectoryRoute>> {
        let state = self.state.lock();
        let beacon = state.beacons.get(machine)?;
        (beacon.generation == generation).then(|| {
            Arc::new(crate::DirectoryRoute::new(
                Arc::clone(&beacon.origin),
                self.changed.subscribe(),
            ))
        })
    }

    pub(super) fn voice_route(
        &self,
        machine: &str,
        origin: &crate::DirectoryRoute,
    ) -> Option<(Client, crate::DirectoryRoute)> {
        let state = self.state.lock();
        let known = state.machines.get(machine)?;
        if !Arc::ptr_eq(&state.beacons.get(machine)?.origin, &origin.current) {
            return None;
        }
        Some((
            known.client.clone(),
            crate::DirectoryRoute::new(known.current.clone(), self.changed.subscribe()),
        ))
    }

    /// The stamp a folder listing of `machine` starts under. Without a
    /// registration it lasts until one is made.
    pub(super) fn directory_route(&self, machine: &str) -> crate::DirectoryRoute {
        let changed = self.changed.subscribe();
        let state = self.state.lock();
        let current = state
            .machines
            .get(machine)
            .map_or(&state.absent, |known| &known.current);
        crate::DirectoryRoute::new(Arc::clone(current), changed)
    }

    /// Bind a still-current follow origin to the registration under one lock.
    pub(super) fn transcript_route(
        &self,
        machine: &str,
        origin: &crate::DirectoryRoute,
    ) -> Option<crate::DirectoryRoute> {
        let state = self.state.lock();
        let known = state.machines.get(machine)?;
        let beacon = state.beacons.get(machine)?;
        if !origin.is_current() || !Arc::ptr_eq(&beacon.origin, &origin.current) {
            return None;
        }
        Some(crate::DirectoryRoute::new(
            Arc::clone(&known.current),
            self.changed.subscribe(),
        ))
    }

    pub(super) fn registered_route(&self, machine: &str) -> Option<crate::DirectoryRoute> {
        let state = self.state.lock();
        let known = state.machines.get(machine)?;
        Some(crate::DirectoryRoute::new(
            Arc::clone(&known.current),
            self.changed.subscribe(),
        ))
    }

    /// Whether this one-shot route still exists in the same registration
    /// and generation. A follow may survive removal and rediscovery at an
    /// unchanged endpoint, but a pending read must not.
    pub(super) fn holds_route(&self, machine: &str, route: &Routed) -> bool {
        let state = self.state.lock();
        state.machines.get(machine).is_some_and(|known| {
            known.registration == route.registration
                && state
                    .beacons
                    .get(machine)
                    .is_some_and(|beacon| beacon.generation == route.generation)
        })
    }

    /// Whether capability negotiation still belongs to the same route epoch.
    pub(super) fn holds_capabilities(&self, machine: &str, route: &Routed) -> bool {
        let state = self.state.lock();
        state.machines.get(machine).is_some_and(|known| {
            known.registration == route.registration
                && known.capability_epoch == route.capability_epoch
                && state
                    .beacons
                    .get(machine)
                    .is_some_and(|beacon| beacon.generation == route.generation)
        })
    }

    pub(super) fn holds_file_capabilities(&self, machine: &str, route: &Routed) -> bool {
        self.holds_capabilities(machine, route) && route.file_current.load(Ordering::Acquire)
    }

    /// The transport and generation of `machine` if its endpoint is not
    /// the one of generation `seen`. A machine that is not held now has
    /// no news: what a follow has stays good until one returns.
    pub(super) fn moved_since(&self, machine: &str, seen: u64) -> Option<(Transport, u64)> {
        let state = self.state.lock();
        let known = state.machines.get(machine)?;
        let beacon = state.beacons.get(machine)?;
        (beacon.generation != seen).then(|| (known.transport.clone(), beacon.generation))
    }

    /// A blocking client for `machine`, for the calls that have no async
    /// form: run it on the blocking pool.
    pub(super) fn client(&self, machine: &str) -> Option<Client> {
        self.state
            .lock()
            .machines
            .get(machine)
            .map(|known| known.client.clone())
    }

    pub(super) fn client_on_route(&self, machine: &str, route: &Routed) -> Option<Client> {
        let state = self.state.lock();
        let known = state.machines.get(machine)?;
        Arc::ptr_eq(&known.current, &route.current).then(|| known.client.clone())
    }

    /// The names of the machines to list.
    pub(super) fn names(&self) -> Vec<Arc<str>> {
        let state = self.state.lock();
        let listed = state.machines.iter();
        listed
            .filter(|(name, known)| !state.renamed(name, known))
            .map(|(name, _)| Arc::clone(name))
            .collect()
    }

    pub(super) fn target(&self, machine: &str) -> Option<Target> {
        let state = self.state.lock();
        let known = state.machines.get(machine)?;
        Some(Target {
            transport: known.transport.clone(),
            route: ListingRoute {
                registration: known.registration,
                generation: known.generation,
            },
            missing_since: known.missing_since,
            renamed: state.renamed(machine, known),
            error: state.listing_error(known).cloned(),
        })
    }

    /// Applies a nonblocking publication only while the target's endpoint,
    /// presence and local discovery error still match. The registry cannot
    /// change them between the check and enqueuing in a reserved channel slot.
    pub(super) fn for_target(&self, machine: &str, target: &Target, apply: impl FnOnce()) -> bool {
        let state = self.state.lock();
        let current = state.machines.get(machine).is_some_and(|known| {
            known.registration == target.route.registration
                && known.generation == target.route.generation
                && known.missing_since == target.missing_since
                && state.listing_error(known) == target.error.as_ref()
        });
        if current {
            apply();
        }
        current
    }

    /// The last discovery's error, including one already reported to
    /// the directory: an explicit check must still return it.
    pub(super) fn discovery_error(&self) -> Option<Arc<str>> {
        self.state.lock().discovery_error.clone()
    }

    /// Why `machine` has no route: the discovery's own failure when it
    /// failed, so a command says what the restored tab says, else that
    /// the machine is not known.
    pub(super) fn unknown(&self, machine: &str) -> String {
        self.discovery_error().map_or_else(
            || format!("machine {machine} is not known"),
            |why| why.to_string(),
        )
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

    /// Takes in every server a discovery found.
    #[cfg(test)]
    pub(super) fn found(&self, servers: Vec<Server>, now: Instant) {
        self.take_in(servers, true, now);
    }

    /// Takes in what a discovery found. Unless these are `all` the
    /// servers, a machine that is not among them is not missing.
    pub(super) fn take_in(&self, servers: Vec<Server>, all: bool, now: Instant) {
        let mut guard = self.state.lock();
        let state = &mut *guard;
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
                    if known.missing_since.take().is_some() {
                        known.reset_capabilities();
                        changed = true;
                    }
                }
                Some(known) => {
                    // a transport that cannot be made leaves the old one.
                    if let Ok(transport) = server.client.transport() {
                        known.current.store(false, Ordering::Release);
                        known.current = Arc::new(AtomicBool::new(true));
                        known.reset_capabilities();
                        known.transport = transport;
                        known.client = server.client;
                        known.generation += 1;
                        let endpoint = known.client.endpoint().clone();
                        note_endpoint(&mut state.beacons, &name, &endpoint);
                        known.missing_since = None;
                        changed = true;
                    }
                }
                None => {
                    if let Ok(transport) = server.client.transport() {
                        note_endpoint(&mut state.beacons, &name, server.client.endpoint());
                        state.registrations += 1;
                        state.absent.store(false, Ordering::Release);
                        state.absent = Arc::new(AtomicBool::new(true));
                        let registration = state.registrations;
                        state.machines.insert(
                            name,
                            Known {
                                transport,
                                generation: 0,
                                local: server.local,
                                missing_since: None,
                                registration,
                                current: Arc::new(AtomicBool::new(true)),
                                capabilities: Arc::default(),
                                capability_epoch: 0,
                                file_current: Arc::new(AtomicBool::new(true)),
                                file_retry: None,
                                client: server.client,
                            },
                        );
                        changed = true;
                    }
                }
            }
        }
        for (name, known) in &mut state.machines {
            if (all || known.local) && !seen.contains(name) && known.missing_since.is_none() {
                known.missing_since = Some(now);
                changed = true;
            }
        }
        drop(guard);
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
        let gone = state.machines.get(machine).is_some_and(|known| {
            if known.missing_since.is_some() {
                known.current.store(false, Ordering::Release);
                known.file_current.store(false, Ordering::Release);
                true
            } else {
                false
            }
        });
        if gone {
            state.machines.remove(machine);
        }
        drop(state);
        if gone {
            self.bump();
        }
    }
}

/// Records that `name` is reached at `endpoint`, and raises its
/// generation when that is not where it was.
fn note_endpoint(beacons: &mut BTreeMap<Arc<str>, Beacon>, name: &Arc<str>, endpoint: &Endpoint) {
    match beacons.get_mut(name) {
        Some(beacon) if beacon.endpoint != *endpoint => {
            beacon.origin.store(false, Ordering::Release);
            beacon.origin = Arc::new(AtomicBool::new(true));
            beacon.endpoint = endpoint.clone();
            beacon.generation += 1;
            beacon.moved.send_replace(beacon.generation);
        }
        Some(_) => {}
        None => {
            beacons.insert(
                Arc::clone(name),
                Beacon {
                    endpoint: endpoint.clone(),
                    origin: Arc::new(AtomicBool::new(true)),
                    generation: 0,
                    moved: watch::channel(0).0,
                },
            );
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registered_route_tracks_only_the_named_machine() {
        let server = |machine: &str, address| Server {
            machine: machine.to_owned(),
            client: Client::from_url(address, "regression").unwrap(),
            local: false,
            host: None,
            build: String::new(),
        };
        let registry = Registry::new();
        let now = Instant::now();
        let absent = registry.directory_route("alpha");
        assert!(registry.registered_route("alpha").is_none());
        registry.found(vec![server("beta", "http://127.0.0.1:1234")], now);
        assert!(!absent.is_current(), "the folder cache still expires");
        assert!(registry.registered_route("alpha").is_none());

        registry.found(vec![server("alpha", "http://127.0.0.1:1235")], now);
        let first = registry.registered_route("alpha").unwrap();
        registry.found(vec![server("alpha", "http://127.0.0.1:1236")], now);
        assert!(!first.is_current());
        assert_ne!(Some(first), registry.registered_route("alpha"));
    }

    #[test]
    fn transcript_route_binds_only_the_current_follow_origin() {
        let server = |address| Server {
            machine: "remote".into(),
            client: Client::from_url(address, "regression").unwrap(),
            local: false,
            host: None,
            build: String::new(),
        };
        let registry = Registry::new();
        let now = Instant::now();
        registry.found(vec![server("http://127.0.0.1:1234")], now);
        let route = registry.routed("remote").unwrap();
        let origin = registry.follow_origin("remote", route.generation).unwrap();
        let registration = registry.registered_route("remote").unwrap();
        assert_ne!(*origin, registration);
        assert!(registry.transcript_route("remote", &registration).is_none());
        assert_eq!(
            registry.transcript_route("remote", &origin),
            Some(registration)
        );

        registry.found(vec![server("http://127.0.0.1:1235")], now);
        assert!(!origin.is_current());
        assert!(registry.transcript_route("remote", &origin).is_none());
    }

    #[tokio::test]
    async fn declining_on_an_old_server_does_not_invalidate_an_unrelated_supported_request() {
        let registry = Registry::new();
        registry.found(
            vec![Server {
                machine: "remote".into(),
                client: Client::from_url("http://127.0.0.1:1234", "regression").unwrap(),
                local: false,
                host: None,
                build: String::new(),
            }],
            Instant::now(),
        );
        let decline = registry.routed("remote").unwrap();
        let send = registry.routed("remote").unwrap();
        decline
            .capabilities
            .set(super::Capabilities {
                session_inputs: Ok(()),
                guarded_answer: false,
                file_read: false,
                assistant: false,
                named_assistants: false,
                pull_write_viewer: false,
            })
            .unwrap();
        assert!(send.capabilities().await.unwrap().session_inputs.is_ok());
        assert!(!decline.capabilities().await.unwrap().guarded_answer);

        // Schedule the refusal between the unrelated probe and its route check.
        registry.recheck_capabilities("remote", &decline);
        assert!(registry.holds_route("remote", &send));
        assert!(registry.holds_capabilities("remote", &send));

        let retry = registry.routed("remote").unwrap();
        assert!(retry.capabilities.get().is_none(), "retry must probe again");
        registry.recheck_capabilities("remote", &decline);
        assert!(Arc::ptr_eq(
            &retry.capabilities,
            &registry.routed("remote").unwrap().capabilities
        ));
        registry.reset_capabilities("remote", send.generation);
        assert!(!registry.holds_capabilities("remote", &send));
        assert!(!registry.holds_capabilities("remote", &retry));
    }

    #[test]
    fn capability_cache_expires_on_reconnect_and_route_replacement() {
        let server = |address| Server {
            machine: "remote".to_owned(),
            client: Client::from_url(address, "regression").unwrap(),
            local: false,
            host: None,
            build: String::new(),
        };
        let registry = Registry::new();
        let now = Instant::now();
        registry.found(vec![server("http://127.0.0.1:1234")], now);
        let first = registry.routed("remote").unwrap();
        let file = crate::FolderRoute(Arc::clone(&first.file_current));
        let directory = registry.registered_route("remote").unwrap();
        assert!(registry.holds_capabilities("remote", &first));
        registry.reset_capabilities("remote", first.generation);
        assert!(!registry.holds_capabilities("remote", &first));
        assert!(!file.is_current(), "a held file result must become stale");
        assert!(
            directory.is_current(),
            "the unrelated directory route stays current"
        );
        let reconnected = registry.routed("remote").unwrap();
        assert!(registry.holds_capabilities("remote", &reconnected));
        registry.found(vec![server("http://127.0.0.1:1235")], now);
        assert!(!registry.holds_capabilities("remote", &reconnected));
        // A late reset from the old generation must not invalidate the replacement.
        let replacement = registry.routed("remote").unwrap();
        registry.reset_capabilities("remote", reconnected.generation);
        assert!(registry.holds_capabilities("remote", &replacement));
        registry.found(Vec::new(), now);
        registry.found(vec![server("http://127.0.0.1:1235")], now);
        assert!(!registry.holds_capabilities("remote", &replacement));
        assert!(registry.holds_capabilities("remote", &registry.routed("remote").unwrap()));
    }

    #[tokio::test(start_paused = true)]
    async fn unsupported_file_watch_rechecks_without_repeated_file_requests() {
        let registry = Registry::new();
        let server = Server {
            machine: "remote".into(),
            client: Client::from_url("http://127.0.0.1:1234", "regression").unwrap(),
            local: false,
            host: None,
            build: String::new(),
        };
        registry.found(vec![server], Instant::now());
        let initial = registry.routed_file("remote").unwrap();
        let decline = registry.routed("remote").unwrap();
        initial
            .capabilities
            .set(super::Capabilities {
                session_inputs: Ok(()),
                guarded_answer: false,
                file_read: true,
                assistant: false,
                named_assistants: false,
                pull_write_viewer: false,
            })
            .unwrap();
        assert!(initial.capabilities().await.unwrap().file_read);
        assert!(!decline.capabilities().await.unwrap().guarded_answer);

        // A refused decline rotates the probe after the watch was admitted,
        // but before the reply contradicts its positive file capability.
        registry.recheck_capabilities("remote", &decline);
        let preflight = registry.routed("remote").unwrap();
        assert!(preflight.capabilities.get().is_none());
        assert!(registry.holds_file_capabilities("remote", &initial));
        registry.refuse_file_watch("remote", &initial);
        let blocked = registry.routed_file("remote").unwrap();
        assert!(blocked.file_blocked, "the contradiction must start backoff");
        assert!(!registry.holds_capabilities("remote", &preflight));
        assert!(!initial.file_current.load(Ordering::Acquire));
        tokio::time::advance(FILE_RETRY.checked_sub(Duration::from_millis(1)).unwrap()).await;
        assert!(registry.routed_file("remote").unwrap().file_blocked);
        tokio::time::advance(Duration::from_millis(1)).await;
        let retried = registry.routed_file("remote").unwrap();
        assert!(!retried.file_blocked);
        assert!(!Arc::ptr_eq(&initial.capabilities, &retried.capabilities));
        assert!(!blocked.file_current.load(Ordering::Acquire));
        retried
            .capabilities
            .set(super::Capabilities {
                session_inputs: Ok(()),
                guarded_answer: true,
                file_read: true,
                assistant: false,
                named_assistants: false,
                pull_write_viewer: false,
            })
            .unwrap();
        assert!(retried.capabilities().await.unwrap().file_read);

        // Another reply from the original watch can't poison the fresh retry.
        registry.refuse_file_watch("remote", &initial);
        assert!(registry.holds_file_capabilities("remote", &retried));
        assert!(!registry.routed_file("remote").unwrap().file_blocked);
    }

    #[test]
    fn cached_directories_expire_when_the_same_name_changes_route() {
        let server = |address| Server {
            machine: "remote".to_owned(),
            client: Client::from_url(address, "regression").unwrap(),
            local: false,
            host: None,
            build: String::new(),
        };
        let known = Registry::new();
        let now = Instant::now();
        let absent = known.directory_route("remote");
        known.found(vec![server("http://127.0.0.1:1234")], now);
        let first = known.routed("remote").unwrap();
        let first_stamp = known.directory_route("remote");
        assert!(first_stamp.is_current());
        assert!(known.transport_on_route("remote", &first_stamp).is_some());
        assert!(!absent.is_current(), "a registration ends an absence");

        known.found(vec![server("http://127.0.0.1:1235")], now);
        let second = known.routed("remote").unwrap();
        let second_stamp = known.directory_route("remote");
        assert!(!first_stamp.is_current());
        assert!(!known.holds_route("remote", &first));
        assert!(second_stamp.is_current());
        assert!(known.transport_on_route("remote", &first_stamp).is_none());
        assert!(known.transport_on_route("remote", &second_stamp).is_some());

        known.found(Vec::new(), now);
        known.forget("remote");
        assert!(!second_stamp.is_current());
        assert!(!known.holds_route("remote", &second));
        known.found(vec![server("http://127.0.0.1:1235")], now);
        assert!(known.transport_on_route("remote", &second_stamp).is_none());
    }
}
