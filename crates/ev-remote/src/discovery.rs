//! Cached discovery of compatible ev peers over a same-owner Tailscale network.

use crate::Error;
use crate::http::{self, Endpoint};
use crate::tailnet::{Daemon, Machine};
use nix::errno::Errno;
use nix::poll::{PollFd, PollFlags, poll};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::io;
use std::net::{
    IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, SocketAddrV6, TcpListener, TcpStream,
};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, RwLockReadGuard, mpsc};
use std::time::{Duration, Instant};

pub const PORTS: [u16; 10] = [7448, 7449, 7450, 7451, 7452, 7453, 7454, 7455, 7456, 7457];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Server {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unix: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub diagnostic: String,
    pub dns: String,
    pub os: String,
    pub online: bool,
    #[serde(default, rename = "self", skip_serializing_if = "std::ops::Not::not")]
    pub self_: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<Value>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub build: String,
}

impl Server {
    pub fn named(&self, name: &str) -> bool {
        if name.is_empty() {
            return false;
        }
        if self.name.to_ascii_lowercase().starts_with("ssh:")
            || name.to_ascii_lowercase().starts_with("ssh:")
        {
            return self.name.eq_ignore_ascii_case(name);
        }
        self.name.eq_ignore_ascii_case(name)
            || self
                .dns
                .trim_end_matches('.')
                .eq_ignore_ascii_case(name.trim_end_matches('.'))
    }

    pub(crate) fn answered(&mut self, info: &Value) {
        self.host = info.get("host").filter(|value| !value.is_null()).cloned();
        info.get("build")
            .and_then(Value::as_str)
            .unwrap_or("")
            .clone_into(&mut self.build);
        if let Some(os) = self
            .host
            .as_ref()
            .and_then(|host| host.get("os"))
            .and_then(Value::as_str)
        {
            self.os = os.into();
        }
    }
}

#[derive(Default)]
struct Cache {
    generation: u64,
    at: Option<Instant>,
    servers: Vec<Server>,
    last: HashMap<String, String>,
}

impl Cache {
    fn fresh(&self, asked: Instant, refresh: bool) -> bool {
        // a refresh that finished while this caller waited is fresh enough.
        self.at
            .is_some_and(|at| at >= asked || (!refresh && at.elapsed() < Duration::from_secs(5)))
    }
}

#[derive(Clone)]
pub enum Resolution {
    Scoped(Server),
    Snapshot(u64, Vec<Server>),
}

#[derive(Debug, Clone)]
pub enum ResolveDnsError {
    /// No capacity for this lookup now; this says nothing about reachability.
    Busy,
    Unavailable(Error),
}

impl From<Error> for ResolveDnsError {
    fn from(error: Error) -> Self {
        Self::Unavailable(error)
    }
}

// Two independent cold routes can probe alongside the four full-refresh
// slots. Joined callers occupy blocking workers. Their slots are retained
// until leader completion, even if the caller disconnects.
const SCOPED_ROUTES: usize = 2;
const SCOPED_WAITERS: usize = 8;
type ScopedResult = Result<Resolution, ResolveDnsError>;
type ScopedRoutes = Mutex<HashMap<String, ScopedRoute>>;

#[derive(Default)]
struct ScopedRoute {
    waiters: Vec<mpsc::Sender<ScopedResult>>,
    fallback: bool,
}

enum ScopedAdmission<'a> {
    Lead(ScopedLookup<'a>),
    Join(mpsc::Receiver<ScopedResult>),
}

struct ScopedLookup<'a> {
    routes: &'a ScopedRoutes,
    name: Option<&'a str>,
}

impl ScopedLookup<'_> {
    fn take_route(&mut self) -> Option<ScopedRoute> {
        self.name
            .take()
            .and_then(|name| self.routes.lock().ok()?.remove(name))
    }

    fn complete(mut self, result: &ScopedResult) {
        // Unregister before notifying: later cold calls must ask status again.
        if let Some(route) = self.take_route() {
            for waiter in route.waiters {
                let _ = waiter.send(result.clone());
            }
        }
    }
}

impl Drop for ScopedLookup<'_> {
    fn drop(&mut self) {
        // On unwind, release the slot and disconnect all waiters.
        self.take_route();
    }
}

pub struct Discovery {
    daemon: Arc<Daemon>,
    #[cfg(any(test, feature = "test-support"))]
    fixture_port: Option<u16>,
    cache: RwLock<Cache>,
    full: Mutex<()>,
    scoped: ScopedRoutes,
}

impl Discovery {
    pub fn new(daemon: Arc<Daemon>) -> Self {
        Self {
            daemon,
            #[cfg(any(test, feature = "test-support"))]
            fixture_port: None,
            cache: RwLock::default(),
            full: Mutex::default(),
            scoped: Mutex::default(),
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn fixture(daemon: Arc<Daemon>, port: u16) -> Self {
        Self {
            fixture_port: Some(port),
            ..Self::new(daemon)
        }
    }

    #[cfg(feature = "test-support")]
    pub fn fixture_waiters(&self, name: &str) -> usize {
        self.scoped
            .lock()
            .unwrap()
            .get(name)
            .map_or(0, |route| route.waiters.len())
    }

    #[cfg_attr(not(any(test, feature = "test-support")), allow(clippy::unused_self))]
    fn ports(&self) -> &[u16] {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(port) = &self.fixture_port {
            return std::slice::from_ref(port);
        }
        &PORTS
    }

    pub fn list(&self, refresh: bool) -> Result<Vec<Server>, Error> {
        self.snapshot(refresh).map(|(_, servers)| servers)
    }

    /// A successful refresh advances the generation once; cached reads retain it.
    /// Return both values under the same owner so concurrent refreshes cannot
    /// attach a newer generation to an older list.
    pub fn snapshot(&self, refresh: bool) -> Result<(u64, Vec<Server>), Error> {
        self.snapshot_from(refresh, Instant::now(), None, self.ports())
    }

    /// Use the full snapshot when warm or ambiguous. A scoped result never
    /// publishes a snapshot, even when the selected peer does not answer.
    pub fn resolve_dns(&self, name: &str) -> Result<Resolution, ResolveDnsError> {
        let asked = Instant::now();
        let name = name.trim_end_matches('.');
        if !name.contains('.')
            || name
                .get(..4)
                .is_some_and(|s| s.eq_ignore_ascii_case("ssh:"))
        {
            let (generation, servers) = self.snapshot_from(false, asked, None, self.ports())?;
            return Ok(Resolution::Snapshot(generation, servers));
        }
        if let Some(snapshot) = self.cached_resolution(asked)? {
            return Ok(snapshot);
        }
        // The daemon and probe ports are fixed per Discovery. The calling
        // identity and saved profiles belong to the caller, not this lookup.
        let name = name.to_ascii_lowercase();
        match self.admit_scoped(&name) {
            Ok(ScopedAdmission::Join(waiter)) => {
                if let Some(snapshot) = self.cached_resolution(asked)? {
                    return Ok(snapshot);
                }
                let result = waiter
                    .recv()
                    .map_err(|_| Error("scoped discovery worker stopped".into()))?;
                if !matches!(result, Ok(Resolution::Snapshot(..)))
                    && let Some(snapshot) = self.cached_resolution(asked)?
                {
                    return Ok(snapshot);
                }
                result
            }
            Ok(ScopedAdmission::Lead(lookup)) => {
                let result = self.resolve_cold_dns(&name, asked);
                lookup.complete(&result);
                result
            }
            Err(error) => self.cached_resolution(asked)?.ok_or(error),
        }
    }

    fn admit_scoped<'a>(&'a self, name: &'a str) -> Result<ScopedAdmission<'a>, ResolveDnsError> {
        let mut routes = self.scoped.lock().map_err(|_| lock_error())?;
        if let Some(route) = routes.get_mut(name) {
            if route.waiters.len() >= SCOPED_WAITERS {
                return Err(ResolveDnsError::Busy);
            }
            let (send, recv) = mpsc::channel();
            route.waiters.push(send);
            return Ok(ScopedAdmission::Join(recv));
        }
        if routes.values().filter(|route| !route.fallback).count() >= SCOPED_ROUTES {
            return Err(ResolveDnsError::Busy);
        }
        routes.insert(name.into(), ScopedRoute::default());
        Ok(ScopedAdmission::Lead(ScopedLookup {
            routes: &self.scoped,
            name: Some(name),
        }))
    }

    fn cached_resolution(&self, asked: Instant) -> Result<Option<Resolution>, Error> {
        let cache = self.read_cache()?;
        Ok(cache
            .fresh(asked, false)
            .then(|| Resolution::Snapshot(cache.generation, cache.servers.clone())))
    }

    fn resolve_cold_dns(&self, name: &str, asked: Instant) -> ScopedResult {
        if let Some(snapshot) = self.cached_resolution(asked)? {
            return Ok(snapshot);
        }
        let machines = self.daemon.machines();
        if let Ok(machines) = &machines {
            let mut matches = machines
                .iter()
                .filter(|machine| machine.dns.trim_end_matches('.').eq_ignore_ascii_case(name));
            if let (Some(machine), None) = (matches.next(), matches.next()) {
                let cache = self.read_cache()?;
                if cache.fresh(asked, false) {
                    return Ok(Resolution::Snapshot(
                        cache.generation,
                        cache.servers.clone(),
                    ));
                }
                let hint = cache.last.get(&machine.dns).cloned();
                drop(cache);
                return Ok(Resolution::Scoped(discover_machine(
                    machine,
                    hint.as_deref(),
                    self.ports(),
                )));
            }
        }
        // Waiting on the full owner must not occupy a probe slot. Bound
        // these flights separately so a stalled refresh cannot accumulate
        // blocking workers and waiters for arbitrary DNS names.
        {
            let mut routes = self.scoped.lock().map_err(|_| lock_error())?;
            if routes.values().filter(|route| route.fallback).count() >= SCOPED_ROUTES {
                drop(routes);
                return self.cached_resolution(asked)?.ok_or(ResolveDnsError::Busy);
            }
            routes
                .get_mut(name)
                .expect("lookup owns its route")
                .fallback = true;
        }
        // let an in-flight full refresh satisfy this lookup even if status failed.
        let (generation, servers) =
            self.snapshot_from(false, asked, Some(machines), self.ports())?;
        Ok(Resolution::Snapshot(generation, servers))
    }

    fn read_cache(&self) -> Result<RwLockReadGuard<'_, Cache>, Error> {
        self.cache.read().map_err(|_| lock_error())
    }

    fn snapshot_from(
        &self,
        refresh: bool,
        asked: Instant,
        machines: Option<Result<Vec<Machine>, Error>>,
        ports: &[u16],
    ) -> Result<(u64, Vec<Server>), Error> {
        // only the full refresh owner publishes; scoped reads can borrow hints
        // even while this owner is probing peers.
        let _full = self.full.lock().map_err(|_| lock_error())?;
        let cache = self.read_cache()?;
        if cache.fresh(asked, refresh) {
            return Ok((cache.generation, cache.servers.clone()));
        }
        let machines = machines.unwrap_or_else(|| self.daemon.machines())?;
        // At most four machines and ten ports per machine are probed at once.
        // A large tailnet cannot allocate one thread for every device. a free
        // worker takes the next machine, so a slow peer holds only its slot.
        let next = AtomicUsize::new(0);
        let last = &cache.last;
        // slots keep daemon order for equal names, whichever answers first.
        let slots: Vec<OnceLock<Server>> = machines.iter().map(|_| OnceLock::new()).collect();
        std::thread::scope(|scope| {
            let workers: Vec<_> = (0..machines.len().min(4))
                .map(|_| {
                    scope.spawn(|| {
                        loop {
                            let index = next.fetch_add(1, Ordering::Relaxed);
                            let (Some(machine), Some(slot)) =
                                (machines.get(index), slots.get(index))
                            else {
                                break;
                            };
                            let hint = last.get(&machine.dns).map(String::as_str);
                            let _ = slot.set(discover_machine(machine, hint, ports));
                        }
                    })
                })
                .collect();
            // join every worker so an unjoined panic cannot re-panic here.
            let panicked = workers
                .into_iter()
                .map(std::thread::ScopedJoinHandle::join)
                .filter(Result::is_err)
                .count();
            if panicked > 0 {
                return Err(Error("discovery worker panicked".into()));
            }
            Ok(())
        })?;
        let mut servers: Vec<_> = slots.into_iter().filter_map(OnceLock::into_inner).collect();
        servers.sort_by(|a, b| b.self_.cmp(&a.self_).then_with(|| a.name.cmp(&b.name)));
        // keep only addresses that answered now: a remembered one that
        // stops answering slowly would spend the whole probe budget.
        let last = servers
            .iter()
            .filter(|server| !server.url.is_empty())
            .map(|server| (server.dns.clone(), server.url.clone()))
            .collect();
        drop(cache);
        let mut cache = self.cache.write().map_err(|_| lock_error())?;
        cache.last = last;
        cache.at = Some(Instant::now());
        cache.servers.clone_from(&servers);
        cache.generation = cache.generation.wrapping_add(1);
        Ok((cache.generation, servers))
    }
}

fn lock_error() -> Error {
    Error("discovery lock poisoned".into())
}

fn discover_machine(machine: &Machine, last: Option<&str>, ports: &[u16]) -> Server {
    let mut server = Server {
        name: machine.name.clone(),
        dns: machine.dns.clone(),
        os: machine.os.clone(),
        online: machine.online,
        self_: machine.self_,
        ..Server::default()
    };
    let Some(ip) = machine.addr() else {
        return server;
    };
    if machine.self_
        || !machine.online
        || machine.os.eq_ignore_ascii_case("ios")
        || machine.os.eq_ignore_ascii_case("android")
    {
        return server;
    }
    let started = Instant::now();
    // the remembered address is keyed by full dns name, since shared peers
    // can repeat a short name; reuse it only while the peer still owns its ip.
    if let Some(last) = last
        && let Some(address) = last.strip_prefix("http://")
        && address
            .parse::<SocketAddr>()
            .is_ok_and(|address| machine.addrs.contains(&address.ip()))
        && let Ok(info) = probe_tcp(address, Duration::from_millis(800))
    {
        if let Err(error) = check_api(&info) {
            server.diagnostic = error.0;
        } else {
            server.url = last.into();
            server.answered(&info);
            return server;
        }
    }
    let until = started + Duration::from_millis(800);
    if Instant::now() < until {
        match scan_ports(ip, last, until, ports) {
            Some(Ok((url, info))) => {
                server.diagnostic.clear();
                server.url = url;
                server.answered(&info);
            }
            Some(Err(error)) if server.diagnostic.is_empty() => server.diagnostic = error.0,
            _ => {}
        }
    }
    server
}

const INFO_PATH: &str = "/v1/info";
const INFO_LIMIT: usize = 1 << 20;

fn scan_ports(
    ip: IpAddr,
    last: Option<&str>,
    until: Instant,
    ports: &[u16],
) -> Option<Result<(String, Value), Error>> {
    let (cancelled, cancel) = UnixStream::pair().ok()?;
    // HTTP uses blocking I/O; keep a handle to shut it down. Taking the
    // array prevents a just-connected probe from starting HTTP after cancel.
    let active = Mutex::new(Some([const { None }; PORTS.len()]));
    std::thread::scope(|scope| {
        let mut tasks = ports
            .iter()
            .copied()
            .enumerate()
            .filter_map(|(rank, port)| {
                let address = SocketAddr::new(ip, port);
                if Instant::now() >= until
                    || last.is_some_and(|last| last == format!("http://{address}"))
                {
                    return None;
                }
                // Start connects here so a late worker cannot dial after cancel.
                let socket = socket2::Socket::new(
                    socket2::Domain::for_address(address),
                    socket2::Type::STREAM,
                    None,
                )
                .ok()?;
                socket.set_nonblocking(true).ok()?;
                let pending = match socket.connect(&address.into()) {
                    Ok(()) => false,
                    Err(e) if e.raw_os_error() == Some(Errno::EINPROGRESS as i32) => true,
                    Err(_) => return None,
                };
                let (cancelled, active) = (&cancelled, &active);
                Some(scope.spawn(move || {
                    if pending {
                        await_connect(&socket, cancelled, until).ok()?;
                    }
                    socket.set_nonblocking(false).ok()?;
                    let stream = TcpStream::from(socket);
                    active.lock().unwrap().as_mut()?[rank] = Some(stream.try_clone().ok()?);
                    let result = ev_client::get_on(
                        ev_client::Conn::Tcp(stream),
                        INFO_PATH,
                        http::HOST,
                        None,
                        INFO_LIMIT,
                        until,
                    );
                    if let Some(sockets) = active.lock().unwrap().as_mut() {
                        sockets[rank] = None;
                    }
                    let (status, bytes) = result.ok()?;
                    read_info(status, &bytes).ok().map(|info| (address, info))
                }))
            })
            .collect::<Vec<_>>()
            .into_iter();
        // Joining in rank order proves that no higher port can still win.
        let mut mismatch = None;
        let winner = tasks.find_map(|task| {
            let (address, info) = task.join().ok().flatten()?;
            if let Err(error) = check_api(&info) {
                mismatch.get_or_insert(error);
                return None;
            }
            Some((address, info))
        });
        if winner.is_some() {
            let sockets = active.lock().unwrap().take().unwrap();
            drop(cancel); // wakes every pending connect
            for socket in sockets.into_iter().flatten() {
                let _ = socket.shutdown(Shutdown::Both);
            }
        }
        for task in tasks {
            let _ = task.join();
        }
        winner
            .map(|(address, info)| Ok((format!("http://{address}"), info)))
            .or_else(|| mismatch.map(Err))
    })
}

fn await_connect(
    socket: &socket2::Socket,
    cancelled: &UnixStream,
    until: Instant,
) -> io::Result<()> {
    let mut fds = [
        PollFd::new(cancelled.as_fd(), PollFlags::POLLIN),
        PollFd::new(socket.as_fd(), PollFlags::POLLOUT),
    ];
    loop {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        // Round up so poll does not time out before the shared deadline.
        let millis = u16::try_from(left.as_nanos().div_ceil(1_000_000)).unwrap_or(u16::MAX);
        match poll(&mut fds, millis) {
            Err(Errno::EINTR) | Ok(0) => {}
            Err(error) => return Err(error.into()),
            Ok(_) if fds[0].any() == Some(true) => return Err(io::ErrorKind::Interrupted.into()),
            Ok(_) => return socket.take_error()?.map_or(Ok(()), Err),
        }
    }
}

fn probe_tcp(address: &str, timeout: Duration) -> Result<Value, Error> {
    let (status, bytes) = http::get(
        &Endpoint::Tcp(address.into()),
        INFO_PATH,
        None,
        INFO_LIMIT,
        timeout,
    )?;
    read_info(status, &bytes)
}

pub(crate) fn read_info(status: u16, bytes: &[u8]) -> Result<Value, Error> {
    if status != 200 {
        return Err(Error("peer did not admit this machine".into()));
    }
    let info: Value = serde_json::from_slice(bytes)?;
    peer_api(&info)?;
    Ok(info)
}

fn peer_api(info: &Value) -> Result<u64, Error> {
    info.get("api")
        .and_then(Value::as_u64)
        .ok_or_else(|| Error("peer did not report an ev API version".into()))
}

/// Check only the version. Other fields can have a different shape on an
/// incompatible server and should never appear in the diagnostic.
pub fn check_api(info: &Value) -> Result<(), Error> {
    let api = peer_api(info)?;
    let ours = u64::from(ev_protocol::API);
    if api == ours {
        return Ok(());
    }
    let update = if api < ours {
        "the remote machine"
    } else {
        "this machine"
    };
    Err(Error(format!(
        "the remote ev server speaks API {api}; this machine speaks API {ours}. Update ev on {update}."
    )))
}

/// An owner-bound listener. Explicit TCP listeners must use bearer admission;
/// only this listener may admit peers based on the Tailscale owner check.
pub struct Listener {
    pub listener: TcpListener,
    pub name: String,
    pub admission: Admission,
    pub online_phones: Vec<IpAddr>,
}

impl Listener {
    pub fn bind(daemon: Arc<Daemon>) -> Result<Self, Error> {
        let machines = daemon.machines()?;
        let machine = machines
            .iter()
            .find(|machine| machine.self_)
            .ok_or_else(|| Error("tailscale reported no self machine".into()))?;
        let ip = machine
            .addr()
            .filter(|_| machine.user != 0)
            .ok_or_else(|| Error("this machine has no Tailscale address or owner".into()))?;
        let mut last_error = None;
        for port in PORTS {
            match TcpListener::bind(SocketAddr::new(ip, port)) {
                Ok(listener) => {
                    return Ok(Self {
                        listener,
                        name: machine.name.clone(),
                        online_phones: online_phones(&machines, machine.owner(), ip),
                        admission: Admission {
                            daemon,
                            owner: machine.owner(),
                            dns: machine.dns.clone(),
                            seen: Mutex::new(HashMap::new()),
                        },
                    });
                }
                Err(error) => last_error = Some(error),
            }
        }
        Err(Error(format!(
            "bind Tailscale listener: {}",
            last_error.map_or_else(|| "no ports".into(), |error| error.to_string())
        )))
    }
}

/// Admits the devices of the user who owns this machine. A tagged machine
/// has no such user and admits none; its listener still takes the server's
/// token.
pub struct Admission {
    daemon: Arc<Daemon>,
    /// Read once, when the listener binds.
    owner: i64,
    /// This machine's full name on its tailnet, read with the owner.
    dns: String,
    seen: Mutex<HashMap<IpAddr, Instant>>,
}

impl Admission {
    /// Online phones under the bound listener's owner and in its address family.
    pub fn online_phones(&self, local: IpAddr) -> Result<Vec<IpAddr>, Error> {
        let machines = self.daemon.machines()?;
        if !machines.iter().any(|machine| {
            machine.self_
                && self.owner != 0
                && machine.owner() == self.owner
                && machine.addrs.contains(&local)
        }) {
            return Ok(Vec::new());
        }
        Ok(online_phones(&machines, self.owner, local))
    }

    /// Whether the HTTP host is an address, a short name or a tailnet name.
    /// A device alone cannot vouch for an arbitrary site open in its browser.
    pub fn addressed(&self, host: &str) -> bool {
        if let Some(address) = host.strip_prefix('[') {
            return match address.strip_suffix(']') {
                Some(ip) => ip.parse::<Ipv6Addr>().is_ok(),
                None => host.parse::<SocketAddrV6>().is_ok(),
            };
        }
        let name = match host.split_once(':') {
            Some((name, port)) if !port.starts_with('+') && port.parse::<u16>().is_ok() => name,
            Some(_) => return false,
            None => host,
        };
        let name = name.strip_suffix('.').unwrap_or(name);
        if !name.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        }) {
            return false;
        }
        !name.contains('.')
            || name.parse::<Ipv4Addr>().is_ok()
            || name.eq_ignore_ascii_case(self.dns.trim_end_matches('.'))
            || name.eq_ignore_ascii_case(http::HOST)
            || name.to_ascii_lowercase().ends_with(".ts.net")
    }

    /// Whether `remote` was admitted within the last minute: answered
    /// from memory, without asking the daemon. So a device that is tagged or
    /// changes owner keeps its access for up to that minute.
    pub fn admitted(&self, remote: SocketAddr) -> bool {
        self.seen.lock().is_ok_and(|seen| {
            seen.get(&remote.ip())
                .is_some_and(|at| at.elapsed() < Duration::from_secs(60))
        })
    }
    pub fn check(&self, remote: SocketAddr) -> Result<(), Error> {
        if self.admitted(remote) {
            return Ok(());
        }
        let caller = self.daemon.who_is(&remote.to_string())?;
        if self.owner == 0 || caller.user != self.owner {
            return Err(Error(format!(
                "{} is not a device of this server's owner",
                caller.machine
            )));
        }
        let mut seen = self
            .seen
            .lock()
            .map_err(|_| Error("owner cache lock poisoned".into()))?;
        seen.retain(|_, at| at.elapsed() < Duration::from_secs(60));
        seen.insert(remote.ip(), Instant::now());
        Ok(())
    }
}

fn online_phones(machines: &[Machine], owner: i64, local: IpAddr) -> Vec<IpAddr> {
    if owner == 0 {
        return Vec::new();
    }
    let mut phones: Vec<_> = machines
        .iter()
        .filter(|machine| {
            !machine.self_
                && machine.owner() == owner
                && machine.online
                && (machine.os.eq_ignore_ascii_case("ios")
                    || machine.os.eq_ignore_ascii_case("android"))
        })
        .filter_map(|machine| {
            machine
                .addrs
                .iter()
                .copied()
                .find(|ip| ip.is_ipv4() == local.is_ipv4())
        })
        .collect();
    phones.sort_unstable();
    phones.dedup();
    phones
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture(
        responses: Vec<(u16, serde_json::Value)>,
    ) -> (tempfile::TempDir, Arc<Daemon>, std::thread::JoinHandle<()>) {
        slow_fixture(responses, Duration::ZERO, None)
    }

    /// Serve each response once, in order, after `delay`.
    fn slow_fixture(
        responses: Vec<(u16, serde_json::Value)>,
        delay: Duration,
        calls: Option<Arc<AtomicUsize>>,
    ) -> (tempfile::TempDir, Arc<Daemon>, std::thread::JoinHandle<()>) {
        use std::io::{BufRead as _, BufReader, Write as _};
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("tailscale.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            for (status, value) in responses {
                let (mut connection, _) = listener.accept().unwrap();
                connection
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut reader = BufReader::new(connection.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                }
                if let Some(calls) = &calls {
                    calls.fetch_add(1, Ordering::Relaxed);
                }
                std::thread::sleep(delay);
                let body = serde_json::to_vec(&value).unwrap();
                write!(
                    connection,
                    "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                )
                .unwrap();
                connection.write_all(&body).unwrap();
            }
        });
        (temporary, Arc::new(Daemon::at_socket(path)), server)
    }

    #[test]
    fn announcements_select_only_online_same_owner_phones() {
        let status = serde_json::json!({
            "Self": {"DNSName":"studio.example.","TailscaleIPs":["127.0.0.1","::1"],"UserID":42},
            "Peer": {
                "iphone": {"OS":"iOS","Online":true,"UserID":42,"TailscaleIPs":["100.1.2.3","fd7a::1"]},
                "android": {"OS":"android","Online":true,"UserID":42,"TailscaleIPs":["fd7a::2"]},
                "other": {"OS":"iOS","Online":true,"UserID":43,"TailscaleIPs":["100.1.2.4"]},
                "offline": {"OS":"android","Online":false,"UserID":42,"TailscaleIPs":["100.1.2.5"]},
                "desktop": {"OS":"macOS","Online":true,"UserID":42,"TailscaleIPs":["100.1.2.6"]},
                "unknown": {"OS":"iOS","UserID":42,"TailscaleIPs":["100.1.2.7"]},
                "unowned": {"OS":"iOS","Online":true,"TailscaleIPs":["100.1.2.8"]}
            }
        });
        let mut changed = status.clone();
        changed["Self"]["UserID"] = 43.into();
        let (_temporary, daemon, server) =
            fixture(vec![(200, status.clone()), (200, status), (200, changed)]);
        let listener = Listener::bind(daemon).unwrap();
        assert_eq!(listener.name, "studio");
        assert_eq!(
            listener.online_phones,
            ["100.1.2.3".parse::<IpAddr>().unwrap()]
        );
        assert_eq!(
            listener
                .admission
                .online_phones("::1".parse().unwrap())
                .unwrap(),
            [
                "fd7a::1".parse::<IpAddr>().unwrap(),
                "fd7a::2".parse().unwrap()
            ]
        );
        assert_eq!(
            listener
                .admission
                .online_phones(listener.listener.local_addr().unwrap().ip())
                .unwrap(),
            Vec::<IpAddr>::new(),
        );
        server.join().unwrap();
    }

    use std::io::{BufRead as _, BufReader, Read as _, Write as _};
    use std::net::TcpStream;

    // keep every candidate bound, including the ones a test doesn't answer.
    fn cold_fixture(count: usize, test: impl FnOnce(&[TcpListener]) -> Option<usize>) {
        let listeners = PORTS.map(|_| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            listener
        });
        let ports = listeners
            .each_ref()
            .map(|listener| listener.local_addr().unwrap().port());
        let peers: serde_json::Map<_, _> = (0..count)
            .map(|i| (i.to_string(), serde_json::json!({
                "DNSName": format!("peer{i}.example."), "Online": true, "TailscaleIPs": ["127.0.0.1"]
            })))
            .collect();
        let (_temporary, daemon, server) = fixture(vec![(
            200,
            serde_json::json!({
                "Self": {"DNSName": "self.example.", "UserID": 42}, "Peer": peers
            }),
        )]);
        std::thread::scope(|scope| {
            let snapshot = scope.spawn(move || {
                Discovery::new(daemon)
                    .snapshot_from(true, Instant::now(), None, &ports)
                    .unwrap()
            });
            let winner = test(&listeners);
            let (_, servers) = snapshot.join().unwrap();
            assert_eq!(servers.len(), count + 1);
            for peer in servers.iter().filter(|server| !server.self_) {
                assert_eq!(
                    peer.url,
                    winner.map_or_else(String::new, |rank| format!(
                        "http://127.0.0.1:{}",
                        ports[rank]
                    ))
                );
            }
        });
        server.join().unwrap();
    }

    fn info_request(listener: &TcpListener) -> TcpStream {
        let until = Instant::now() + Duration::from_secs(2);
        let mut stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(error)
                    if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < until =>
                {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Err(error) => panic!("accept info request: {error}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut reader = BufReader::new(&mut stream);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        assert_eq!(line, "GET /v1/info HTTP/1.1\r\n");
        while line != "\r\n" {
            line.clear();
            assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        }
        stream
    }

    fn reply(mut stream: &TcpStream, status: u16, api: u64) {
        let body = serde_json::json!({"api": api}).to_string();
        write!(
            stream,
            "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    }

    #[test]
    fn incompatible_peer_reports_which_ev_to_update() {
        let ours = u64::from(ev_protocol::API);
        for (api, update) in [(ours - 1, "the remote machine"), (ours + 1, "this machine")] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            listener.set_nonblocking(true).unwrap();
            let port = listener.local_addr().unwrap().port();
            let machine = Machine {
                name: "peer".into(),
                online: true,
                addrs: vec!["127.0.0.1".parse().unwrap()],
                dns: "peer.example.".into(),
                os: "linux".into(),
                user: 42,
                tagged: false,
                self_: false,
            };
            let peer = std::thread::scope(|scope| {
                scope.spawn(|| reply(&info_request(&listener), 200, api));
                discover_machine(&machine, None, &[port])
            });
            assert_eq!(peer.url, "");
            assert_eq!(
                peer.diagnostic,
                format!(
                    "the remote ev server speaks API {api}; this machine speaks API {ours}. Update ev on {update}."
                )
            );
        }
    }

    fn scoped_peers() -> (TcpListener, TcpListener, u16) {
        let a = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = a.local_addr().unwrap().port();
        let b = TcpListener::bind((std::net::Ipv6Addr::LOCALHOST, port)).unwrap();
        a.set_nonblocking(true).unwrap();
        b.set_nonblocking(true).unwrap();
        (a, b, port)
    }

    fn scoped_status(peers: &[(&str, &str)]) -> Value {
        let peers: serde_json::Map<_, _> = peers
            .iter()
            .map(|(name, ip)| {
                (
                    (*name).into(),
                    serde_json::json!({
                        "DNSName": name, "Online": true, "TailscaleIPs": [ip]
                    }),
                )
            })
            .collect();
        serde_json::json!({"Self": {"DNSName": "self.example."}, "Peer": peers})
    }

    fn scoped_url(result: ScopedResult) -> String {
        match result.unwrap() {
            Resolution::Scoped(peer) => peer.url,
            Resolution::Snapshot(..) => panic!("expected a scoped result"),
        }
    }

    #[test]
    fn scoped_healthy_peer_finishes_while_another_peer_and_full_refresh_are_held() {
        let (a, b, port) = scoped_peers();
        let full = scoped_status(&[
            ("a.example", "127.0.0.1"),
            ("c.example", "127.0.0.1"),
            ("d.example", "127.0.0.1"),
            ("e.example", "127.0.0.1"),
            ("f.example", "127.0.0.1"),
        ]);
        let scoped = scoped_status(&[("a.example", "127.0.0.1"), ("b.example", "::1")]);
        let (_temporary, daemon, status) =
            fixture(vec![(200, full), (200, scoped.clone()), (200, scoped)]);
        let discovery = Discovery::fixture(daemon, port);
        std::thread::scope(|scope| {
            let full = scope.spawn(|| discovery.snapshot(true).unwrap());
            let full_probes: Vec<_> = (0..4).map(|_| info_request(&a)).collect();
            let slow = scope.spawn(|| discovery.resolve_dns("a.example"));
            let held = info_request(&a);
            let started = Instant::now();
            let healthy = scope.spawn(|| discovery.resolve_dns("b.example"));
            let fast = info_request(&b);
            assert!(matches!(
                discovery.resolve_dns("c.example"),
                Err(ResolveDnsError::Busy)
            ));
            let extra_probe = a.accept();
            assert_eq!(b.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
            reply(&fast, 200, ev_protocol::API.into());
            assert_eq!(
                scoped_url(healthy.join().unwrap()),
                format!("http://[::1]:{port}")
            );
            let elapsed = started.elapsed();
            eprintln!("held A, healthy B: {elapsed:?}");
            assert!(
                elapsed < Duration::from_millis(500),
                "B waited for A: {elapsed:?}"
            );
            assert_eq!(extra_probe.unwrap_err().kind(), io::ErrorKind::WouldBlock);
            assert!(!slow.is_finished());
            assert_eq!(discovery.read_cache().unwrap().generation, 0);
            reply(&held, 200, ev_protocol::API.into());
            assert_eq!(
                scoped_url(slow.join().unwrap()),
                format!("http://127.0.0.1:{port}")
            );
            for probe in &full_probes {
                reply(probe, 200, ev_protocol::API.into());
            }
            reply(&info_request(&a), 200, ev_protocol::API.into());
            assert_eq!(full.join().unwrap().0, 1);
        });
        status.join().unwrap();
    }

    #[test]
    fn scoped_fallbacks_do_not_hold_probe_slots() {
        let (a, _b, port) = scoped_peers();
        let (_temporary, daemon, status) = fixture(vec![
            (503, Value::Null),
            (503, Value::Null),
            (200, scoped_status(&[("a.example", "127.0.0.1")])),
        ]);
        let discovery = Discovery::fixture(daemon, port);
        std::thread::scope(|scope| {
            let full = discovery.full.lock().unwrap();
            let first = scope.spawn(|| discovery.resolve_dns("missing.example"));
            let second = scope.spawn(|| discovery.resolve_dns("ambiguous.example"));
            let until = Instant::now() + Duration::from_millis(500);
            while discovery
                .scoped
                .lock()
                .unwrap()
                .values()
                .filter(|route| route.fallback)
                .count()
                != 2
            {
                assert!(Instant::now() < until, "fallback calls not admitted");
                std::thread::sleep(Duration::from_millis(1));
            }
            let healthy = scope.spawn(|| discovery.resolve_dns("a.example"));
            reply(&info_request(&a), 200, ev_protocol::API.into());
            assert_eq!(
                scoped_url(healthy.join().unwrap()),
                format!("http://127.0.0.1:{port}")
            );
            drop(full);
            assert!(first.join().unwrap().is_err());
            assert!(second.join().unwrap().is_err());
        });
        status.join().unwrap();
    }

    #[test]
    fn scoped_same_route_shares_only_in_flight_work() {
        let (a, b, port) = scoped_peers();
        // If the second caller asks for status independently it gets B instead
        // of sharing A. After A completes, B is the new cold route.
        let calls = Arc::new(AtomicUsize::new(0));
        let (_temporary, daemon, status) = slow_fixture(
            vec![
                (200, scoped_status(&[("a.example", "127.0.0.1")])),
                (200, scoped_status(&[("a.example", "::1")])),
            ],
            Duration::ZERO,
            Some(calls.clone()),
        );
        let discovery = Discovery::fixture(daemon, port);
        std::thread::scope(|scope| {
            let leader = scope.spawn(|| discovery.resolve_dns("a.example"));
            let held = info_request(&a);
            let waiter = scope.spawn(|| discovery.resolve_dns("A.EXAMPLE."));
            let until = Instant::now() + Duration::from_millis(500);
            while discovery
                .scoped
                .lock()
                .unwrap()
                .get("a.example")
                .is_none_or(|route| route.waiters.is_empty())
            {
                assert!(Instant::now() < until, "waiter did not join the held route");
                std::thread::sleep(Duration::from_millis(1));
            }
            // Receiver drops model a failed notification, not HTTP cancellation.
            let disconnected: Vec<_> = (1..SCOPED_WAITERS)
                .map(|_| match discovery.admit_scoped("a.example").unwrap() {
                    ScopedAdmission::Join(waiter) => waiter,
                    ScopedAdmission::Lead(_) => panic!("expected to join the held route"),
                })
                .collect();
            assert!(matches!(
                discovery.resolve_dns("a.example"),
                Err(ResolveDnsError::Busy)
            ));
            drop(disconnected);
            assert!(matches!(
                discovery.resolve_dns("a.example"),
                Err(ResolveDnsError::Busy)
            ));
            reply(&held, 200, ev_protocol::API.into());
            let first = scoped_url(leader.join().unwrap());
            assert_eq!(scoped_url(waiter.join().unwrap()), first);
            assert!(discovery.scoped.lock().unwrap().is_empty());
            assert_eq!(
                calls.load(Ordering::Relaxed),
                1,
                "same route repeated status"
            );
            assert_eq!(a.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
            assert_eq!(b.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
            let next = scope.spawn(|| discovery.resolve_dns("a.example"));
            reply(&info_request(&b), 200, ev_protocol::API.into());
            assert_eq!(
                scoped_url(next.join().unwrap()),
                format!("http://[::1]:{port}")
            );
            assert_eq!(a.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
            assert_eq!(b.accept().unwrap_err().kind(), io::ErrorKind::WouldBlock);
        });
        status.join().unwrap();
        assert_eq!(calls.load(Ordering::Relaxed), 2);
    }

    #[test]
    #[ignore = "loopback timing sample; run explicitly"]
    fn scoped_uncontended_cold() {
        const SAMPLES: usize = 51;
        let (a, _b, port) = scoped_peers();
        let status = scoped_status(&[("a.example", "127.0.0.1")]);
        let (_temporary, daemon, status) = fixture(vec![(200, status); SAMPLES]);
        let discovery = Discovery::fixture(daemon, port);
        let peer = std::thread::spawn(move || {
            for _ in 0..SAMPLES {
                reply(&info_request(&a), 200, ev_protocol::API.into());
            }
        });
        let expected = format!("http://127.0.0.1:{port}");
        let mut timings = [Duration::ZERO; SAMPLES];
        for timing in &mut timings {
            let started = Instant::now();
            let result = discovery.resolve_dns("a.example");
            *timing = started.elapsed();
            assert_eq!(scoped_url(result), expected);
        }
        timings.sort_unstable();
        eprintln!(
            "uncontended cold: p50 {:?}, p95 {:?}",
            timings[SAMPLES / 2],
            timings[48]
        );
        peer.join().unwrap();
        status.join().unwrap();
    }

    #[test]
    fn pending_connect_poll_observes_cancellation() {
        // Fill the send buffer without reading the other end, so POLLOUT
        // cannot win the poll even on hosts without a pending TCP connect.
        let (mut blocked, _peer) = UnixStream::pair().unwrap();
        blocked.set_nonblocking(true).unwrap();
        let error = loop {
            if let Err(error) = blocked.write_all(&[0; 4096]) {
                break error;
            }
        };
        assert_eq!(error.kind(), io::ErrorKind::WouldBlock);
        let socket = socket2::Socket::from(std::os::fd::OwnedFd::from(blocked));
        let mut fds = [PollFd::new(socket.as_fd(), PollFlags::POLLOUT)];
        assert_eq!(poll(&mut fds, 0u16).unwrap(), 0);
        let (cancelled, cancel) = UnixStream::pair().unwrap();
        std::thread::scope(|scope| {
            let waiting = scope.spawn(|| {
                await_connect(&socket, &cancelled, Instant::now() + Duration::from_secs(2))
            });
            drop(cancel);
            assert_eq!(
                waiting.join().unwrap().unwrap_err().kind(),
                io::ErrorKind::Interrupted
            );
        });
    }

    #[test]
    fn cold_winner_closes_silent_lower_port_before_snapshot_returns() {
        cold_fixture(1, |listeners| {
            let winner = info_request(&listeners[0]);
            let mut silent = info_request(&listeners[1]);
            // watchdog is well inside the scan budget: a budget-expiry EOF
            // would pass a plain check for closure before snapshot return.
            silent
                .set_read_timeout(Some(Duration::from_millis(500)))
                .unwrap();
            reply(&winner, 200, ev_protocol::API.into());
            assert_eq!(
                silent
                    .read(&mut [0])
                    .expect("winner must close the silent port"),
                0
            );
            Some(0)
        });
    }

    #[test]
    fn cold_winner_waits_for_silent_higher_port() {
        cold_fixture(1, |listeners| {
            let mut silent = info_request(&listeners[0]);
            let mut lower = info_request(&listeners[1]);
            reply(&lower, 200, ev_protocol::API.into());
            assert_eq!(lower.read(&mut [0]).unwrap(), 0);
            silent.set_nonblocking(true).unwrap();
            assert!(
                matches!(silent.peek(&mut [0]), Err(e) if e.kind() == io::ErrorKind::WouldBlock)
            );
            silent.set_nonblocking(false).unwrap();
            assert_eq!(silent.read(&mut [0]).unwrap(), 0);
            Some(1)
        });
    }

    #[test]
    fn cold_winner_prefers_higher_port_even_when_it_answers_last() {
        cold_fixture(1, |listeners| {
            let first = info_request(&listeners[0]);
            let mut second = info_request(&listeners[1]);
            reply(&second, 200, ev_protocol::API.into());
            assert_eq!(second.read(&mut [0]).unwrap(), 0);
            reply(&first, 200, ev_protocol::API.into());
            Some(0)
        });
    }

    #[test]
    fn cold_scan_can_exhaust_all_ports_without_a_winner() {
        cold_fixture(1, |listeners| {
            for (i, listener) in listeners.iter().enumerate() {
                let stream = info_request(listener);
                if i % 2 == 0 {
                    reply(&stream, 403, ev_protocol::API.into());
                } else {
                    reply(&stream, 200, u64::MAX);
                }
            }
            None
        });
    }

    #[test]
    fn cold_scan_drains_its_ports_before_reusing_a_machine_slot() {
        cold_fixture(5, |listeners| {
            let active: Vec<Vec<_>> = listeners
                .iter()
                .map(|listener| (0..4).map(|_| info_request(listener)).collect())
                .collect();
            // All 40 probes are held open. The fifth machine cannot dial yet.
            for listener in listeners {
                assert!(
                    matches!(listener.accept(), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
                );
            }
            reply(&active[0][0], 200, ev_protocol::API.into());
            let next = info_request(&listeners[0]);
            // allow the winning machine's FIN to reach each lower rank.
            for rank in &active[1..] {
                let mut fds: Vec<_> = rank
                    .iter()
                    .map(|stream| PollFd::new(stream.as_fd(), PollFlags::POLLIN))
                    .collect();
                assert_ne!(
                    poll(&mut fds, 100u16).unwrap(),
                    0,
                    "missing losing socket EOF"
                );
                let closed = rank
                    .iter()
                    .filter(|stream| {
                        stream.set_nonblocking(true).unwrap();
                        match stream.peek(&mut [0]) {
                            Ok(0) => true,
                            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => false,
                            result => panic!("expected silent port or EOF, got {result:?}"),
                        }
                    })
                    .count();
                assert_eq!(closed, 1);
            }
            for stream in active[0][1..].iter().chain([&next]) {
                reply(stream, 200, ev_protocol::API.into());
            }
            Some(0)
        });
    }

    /// A loopback ev peer that answers each info request once `hold` returns.
    fn peer(build: &str, hold: impl Fn() + Send + 'static) -> String {
        use std::io::{BufRead as _, BufReader, Write as _};
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let info = serde_json::json!({"api": ev_protocol::API, "build": build});
        let body = serde_json::to_vec(&info).unwrap();
        std::thread::spawn(move || {
            for connection in listener.incoming() {
                let mut connection = connection.unwrap();
                let mut reader = BufReader::new(connection.try_clone().unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 2 {
                    line.clear();
                }
                hold();
                let head = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len());
                let _ = connection.write_all(head.as_bytes());
                let _ = connection.write_all(&body);
            }
        });
        url
    }

    #[test]
    fn fresh_success_advances_generation_but_cached_or_failed_reads_do_not() {
        let status = serde_json::json!({"Self":{"DNSName":"self.example.","UserID":42},"Peer":{}});
        let (_temporary, daemon, server) = fixture(vec![
            (200, status.clone()),
            (200, status),
            (500, serde_json::json!({"error":"offline"})),
        ]);
        let discovery = Discovery::new(daemon);
        let (first, machines) = discovery.snapshot(false).unwrap();
        assert_eq!(machines.len(), 1);
        assert_eq!(first, 1);
        assert_eq!(discovery.snapshot(false).unwrap().0, first);
        assert_eq!(discovery.snapshot(true).unwrap().0, first + 1);
        assert!(discovery.snapshot(true).is_err());
        assert_eq!(discovery.snapshot(false).unwrap().0, first + 1);
        server.join().unwrap();
    }

    #[test]
    fn a_refresh_asked_during_another_shares_its_result() {
        let status = serde_json::json!({"Self":{"DNSName":"self.example.","UserID":42},"Peer":{}});
        // one answer only: a second status request finds no server.
        let (_temporary, daemon, server) =
            slow_fixture(vec![(200, status)], Duration::from_millis(300), None);
        let discovery = Arc::new(Discovery::new(daemon));
        let first = std::thread::spawn({
            let discovery = Arc::clone(&discovery);
            move || discovery.snapshot(true).map(|(generation, _)| generation)
        });
        std::thread::sleep(Duration::from_millis(100));
        let second = discovery.snapshot(true).map(|(generation, _)| generation);
        assert_eq!(first.join().unwrap().unwrap(), 1);
        assert_eq!(second.unwrap(), 1);
        server.join().unwrap();
    }

    #[test]
    fn a_refresh_forgets_addresses_that_no_longer_answer() {
        let status = serde_json::json!({
            "Self":{"DNSName":"self.example.","UserID":42},
            "Peer":{"k":{"DNSName":"peer.example.","TailscaleIPs":["100.64.0.2"],"Online":false}},
        });
        let (_temporary, daemon, server) = fixture(vec![(200, status)]);
        let discovery = Discovery::new(daemon);
        discovery
            .cache
            .write()
            .unwrap()
            .last
            .insert("peer.example".into(), "http://100.64.0.2:7448".into());
        let (_, servers) = discovery.snapshot(true).unwrap();
        assert!(servers.iter().any(|s| s.name == "peer" && s.url.is_empty()));
        assert!(discovery.cache.read().unwrap().last.is_empty());
        server.join().unwrap();
    }

    #[test]
    fn remembered_addresses_belong_to_one_peer_and_its_current_ips() {
        // tailscale shares peers under full names, so two can share a label.
        let node = |dns: &str, ip: &str| serde_json::json!({"DNSName":dns,"TailscaleIPs":[ip],"Online":true});
        let status = serde_json::json!({
            "Self":{"DNSName":"self.example.","UserID":42},
            "Peer":{
                "1":node("same.first.example.", "127.0.0.1"),
                "2":node("same.second.example.", "127.0.0.1"),
                "3":node("same.third.example.", "::1"),
            },
        });
        let (_temporary, daemon, server) = fixture(vec![(200, status.clone()), (200, status)]);
        let (first, second) = (peer("first", || {}), peer("second", || {}));
        let discovery = Discovery::new(daemon);
        let mut cache = discovery.cache.write().unwrap();
        cache
            .last
            .insert("same.first.example".into(), first.clone());
        cache
            .last
            .insert("same.second.example".into(), second.clone());
        // the third peer moved to ::1, so its remembered 127.0.0.1 is stale.
        cache
            .last
            .insert("same.third.example".into(), second.clone());
        drop(cache);
        // the second refresh dials only what the first one remembered.
        for _ in 0..2 {
            let (_, servers) = discovery.snapshot(true).unwrap();
            let found: Vec<_> = servers
                .iter()
                .map(|s| (&*s.dns, &*s.url, &*s.build))
                .collect();
            assert_eq!(
                found,
                [
                    ("self.example", "", ""),
                    ("same.first.example", &*first, "first"),
                    ("same.second.example", &*second, "second"),
                    ("same.third.example", "", ""),
                ]
            );
        }
        server.join().unwrap();
    }

    #[test]
    fn a_free_probe_slot_takes_the_next_machine_while_others_are_held() {
        use std::sync::atomic::AtomicBool;
        let node = |dns: &str| serde_json::json!({"DNSName":dns,"TailscaleIPs":["127.0.0.1"],"Online":true});
        // self and three held peers take the first four slots; in fixed
        // waves "same.second" would wait until all three held peers answer.
        let names = ["same.first.", "b.", "c.", "same.second.", "e."];
        let status = serde_json::json!({
            "Self":{"DNSName":"self.example.","UserID":42},
            "Peer":names.iter().enumerate().map(|(i, dns)| (i.to_string(), node(dns))).collect::<serde_json::Map<_, _>>(),
        });
        let (_temporary, daemon, server) = fixture(vec![(200, status)]);
        let later = Arc::new(AtomicBool::new(false));
        let missed = Arc::new(AtomicBool::new(false));
        let (active, peak) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
        let urls: Vec<_> = names
            .iter()
            .enumerate()
            .map(|(i, dns)| {
                let (later, missed) = (Arc::clone(&later), Arc::clone(&missed));
                let (active, peak) = (Arc::clone(&active), Arc::clone(&peak));
                peer(dns, move || {
                    peak.fetch_max(active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    if i == 3 {
                        later.store(true, Ordering::SeqCst);
                    } else if i < 3 {
                        let until = Instant::now() + Duration::from_millis(600);
                        while !later.load(Ordering::SeqCst) && Instant::now() < until {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        missed.fetch_or(!later.load(Ordering::SeqCst), Ordering::SeqCst);
                    }
                    // overlap holds, so a fifth worker would show in the peak.
                    std::thread::sleep(Duration::from_millis(50));
                    active.fetch_sub(1, Ordering::SeqCst);
                })
            })
            .collect();
        let discovery = Discovery::new(daemon);
        for (dns, url) in names.iter().zip(&urls) {
            let mut cache = discovery.cache.write().unwrap();
            cache
                .last
                .insert(dns.trim_end_matches('.').into(), url.clone());
        }
        let (_, servers) = discovery.snapshot(true).unwrap();
        assert!(
            !missed.load(Ordering::SeqCst),
            "a held peer delayed the next probe"
        );
        assert!(peak.load(Ordering::SeqCst) <= 4);
        // equal short names keep daemon order, whichever answered first.
        let found: Vec<_> = servers.iter().map(|s| (&*s.dns, &*s.url)).collect();
        let row = |i: usize| (names[i].trim_end_matches('.'), &*urls[i]);
        assert_eq!(
            found,
            [("self.example", ""), row(1), row(2), row(4), row(0), row(3)]
        );
        server.join().unwrap();
    }

    #[test]
    fn admission_denies_tagged_and_foreign_owners_and_caches_only_success() {
        let who = |owner| serde_json::json!({"Node":{"DNSName":"caller.example."},"UserProfile":{"ID":owner}});
        let (_temporary, daemon, server) =
            fixture(vec![(200, who(0)), (200, who(7)), (200, who(42))]);
        let admission = Admission {
            daemon,
            owner: 42,
            dns: "server.example.".into(),
            seen: Mutex::new(HashMap::new()),
        };
        let address = "100.64.0.1:54321".parse().unwrap();
        assert!(admission.check(address).is_err());
        assert!(admission.check(address).is_err());
        admission.check(address).unwrap();
        admission.check(address).unwrap();
        assert_eq!(admission.seen.lock().unwrap().len(), 1);
        server.join().unwrap();
    }

    #[test]
    fn only_this_machines_own_names_address_it() {
        let admission = Admission {
            daemon: Arc::new(Daemon::new()),
            owner: 42,
            dns: "Studio.tailnet.example.".into(),
            seen: Mutex::new(HashMap::new()),
        };
        for host in [
            "100.64.0.1",
            "100.64.0.1:7448",
            "[fd7a::1]",
            "[fd7a::1]:7448",
            "localhost:7448",
            "studio",
            "Studio.:7448",
            "studio.tail1234.ts.net:7448",
            "Studio.Tail1234.TS.NET.:7448",
            "studio.tailnet.example:7448",
            http::HOST,
        ] {
            assert!(admission.addressed(host), "{host}");
        }
        for host in [
            "evil.example",
            "evil.example:7448",
            "EVIL.example.:7448",
            "100.64.0.1.evil.example:7448",
            "ts.net.evil.example",
            "evilts.net",
            "studio.tailnet.example.evil.example",
            "[evil.example]:7448",
            ":7448",
            "studio:bad-port",
            "studio:+7448",
            "[fd7a::1",
            "[fd7a::1]extra",
            "two names",
        ] {
            assert!(!admission.addressed(host), "{host}");
        }
    }

    #[test]
    fn admission_needs_an_untagged_owner_on_both_sides() {
        let local = |id: Value, tags: Value| serde_json::json!({"DNSName":"server.example.","TailscaleIPs":["127.0.0.1"],"UserID":id,"Tags":tags});
        let who = |id: i64, tags: Value| serde_json::json!({"Node":{"DNSName":"caller.example.","Tags":tags},"UserProfile":{"ID":id}});
        let tag = || serde_json::json!(["tag:ci"]);
        let null = || Value::Null;
        let mine = || local(42.into(), null());
        let no_profile = serde_json::json!({"Node":{"DNSName":"caller.example."}});
        for (case, local, caller, admitted) in [
            ("same owner", mine(), who(42, null()), true),
            ("no tags left", mine(), who(42, serde_json::json!([])), true),
            ("other owner", mine(), who(7, null()), false),
            ("tagged caller", mine(), who(42, tag()), false),
            (
                "tagged server",
                local(42.into(), tag()),
                who(42, null()),
                false,
            ),
            (
                "both tagged",
                local(42.into(), tag()),
                who(42, tag()),
                false,
            ),
            ("caller has no ID", mine(), who(0, null()), false),
            ("no profile", mine(), no_profile, false),
            ("tags not a list", mine(), who(42, "tag:ci".into()), false),
            (
                "tag not a name",
                mine(),
                who(42, serde_json::json!([7])),
                false,
            ),
        ] {
            let phone = serde_json::json!({"OS":"iOS","Online":true,"UserID":local["UserID"],"TailscaleIPs":["100.1.2.3"]});
            let status = serde_json::json!({"Self":local,"Peer":{"phone":phone}});
            let owned = status["Self"]["UserID"] == 42 && status["Self"]["Tags"].is_null();
            let (_temporary, daemon, server) = fixture(vec![(200, status), (200, caller)]);
            let listener = Listener::bind(daemon).unwrap();
            assert_eq!(listener.online_phones.len(), usize::from(owned), "{case}");
            let address = "100.64.0.1:54321".parse().unwrap();
            let checked = listener.admission.check(address);
            assert_eq!(checked.is_ok(), admitted, "{case}: {checked:?}");
            assert_eq!(listener.admission.admitted(address), admitted, "{case}");
            server.join().unwrap();
        }
    }

    #[test]
    fn a_server_with_an_unknown_owner_does_not_listen() {
        for (id, tags) in [
            (0, Value::Null),
            (0, serde_json::json!(["tag:server"])),
            (42, "tag:server".into()),
        ] {
            let case = format!("{id} {tags}");
            let status = serde_json::json!({"Self":{"DNSName":"server.example.","TailscaleIPs":["127.0.0.1"],"UserID":id,"Tags":tags}});
            let (_temporary, daemon, server) = fixture(vec![(200, status)]);
            assert!(Listener::bind(daemon).is_err(), "{case}");
            server.join().unwrap();
        }
    }

    #[test]
    fn a_device_tagged_after_its_admission_is_refused_within_a_minute() {
        let who = |tags: Value| serde_json::json!({"Node":{"DNSName":"caller.example.","Tags":tags},"UserProfile":{"ID":42}});
        let (_temporary, daemon, server) = fixture(vec![
            (200, who(Value::Null)),
            (200, who(serde_json::json!(["tag:ci"]))),
        ]);
        let admission = Admission {
            daemon,
            owner: 42,
            dns: "server.example.".into(),
            seen: Mutex::new(HashMap::new()),
        };
        let address: SocketAddr = "100.64.0.1:54321".parse().unwrap();
        let age = |seconds| {
            let at = Instant::now().checked_sub(Duration::from_secs(seconds));
            *admission
                .seen
                .lock()
                .unwrap()
                .get_mut(&address.ip())
                .unwrap() = at.unwrap();
        };
        admission.check(address).unwrap();
        // the daemon is not asked again until the minute is over.
        age(55);
        admission.check(address).unwrap();
        age(60);
        assert!(!admission.admitted(address));
        assert!(admission.check(address).is_err());
        server.join().unwrap();
    }

    #[test]
    fn ssh_machine_names_require_prefix() {
        let server = Server {
            name: "ssh:mini".into(),
            ..Server::default()
        };
        assert!(!server.named("mini"));
        assert!(!server.named(""));
        assert!(server.named("SSH:MINI"));
    }
}
