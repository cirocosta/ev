//! Threads that talk to ev servers and send what they learn to the
//! window. The client blocks, so each feed runs on a thread of its own and
//! stops when the window drops the receiving end.

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, RecvTimeoutError},
};
use std::thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use ev_client::{
    Activity, Client, Endpoint, Error, Host, Listed, MachineReport, NotifySignal, Server,
    SessionInfo, Signal,
};
use ev_gui::{Context, Task};
use ev_protocol::Version;

const LIST_EVERY: Duration = Duration::from_secs(5);
const HEALTH_EVERY: Duration = Duration::from_secs(3);
const METRICS_EVERY: Duration = Duration::from_secs(3);
const DISCOVER_EVERY: Duration = Duration::from_secs(60);
/// How far back a machine's activity goes.
const ACTIVITY_WINDOW: &str = "1h";
/// What a session follow holds for its view; a first replay is one message.
/// Past this it stops reading, and what its server gives up sending comes
/// back in the replay from the follow's cursor.
const FOLLOW_QUEUE: usize = 4096;
/// What a notification or voice follow holds for its view; each starts
/// again from the server's current state when its stream is cut.
const SIGNAL_QUEUE: usize = 64;

/// The sessions of one server, or why they could not be listed.
#[derive(Debug, Clone)]
pub struct MachineSessions {
    pub server: Server,
    /// Shared with the feed: an unchanged listing is the same allocation.
    pub sessions: Result<std::sync::Arc<Vec<SessionInfo>>, String>,
    pub work_projects: Result<Vec<ev_client::WorkProject>, String>,
    /// Why the machine missed the last listing, while `sessions` holds
    /// what it listed before, so its rows neither vanish nor move.
    pub stale: Option<String>,
    /// When the machine last answered a listing.
    pub heard: Option<Instant>,
}

impl MachineSessions {
    /// The listed sessions to change in place: a copy of their own once
    /// the feed shares them, so the feed's answer stays as the server gave.
    pub fn sessions_mut(&mut self) -> Result<&mut Vec<SessionInfo>, &mut String> {
        self.sessions.as_mut().map(std::sync::Arc::make_mut)
    }

    /// Whether the machine answered the last listing.
    pub fn reachable(&self) -> bool {
        self.stale.is_none() && self.sessions.is_ok()
    }
}

/// The shared listing and a handle that wakes its existing worker.
pub struct Machines {
    pub updates: Receiver<Result<Vec<MachineSessions>, String>>,
    pub refresh: Refresh,
}

#[derive(Clone)]
pub struct Refresh(std::sync::mpsc::SyncSender<RefreshRequest>);

struct RefreshRequest {
    machine: String,
    reply: Sender<Result<Server, String>>,
}

impl Refresh {
    pub fn request(&self, machine: String) -> Result<Receiver<Result<Server, String>>, String> {
        let (reply, result) = async_channel::bounded(1);
        self.0
            .try_send(RefreshRequest { machine, reply })
            .map_err(|err| match err {
                mpsc::TrySendError::Full(_) => "machine refresh already queued".to_string(),
                mpsc::TrySendError::Disconnected(_) => "machines feed closed".to_string(),
            })?;
        Ok(result)
    }
}

#[cfg(test)]
type RequestedRefresh = (String, Sender<Result<Server, String>>);

#[cfg(test)]
pub(crate) fn refresh_fixture() -> (Refresh, impl Fn() -> RequestedRefresh) {
    let (wake, requests) = mpsc::sync_channel::<RefreshRequest>(1);
    (Refresh(wake), move || {
        let request = requests.try_recv().expect("page queued a refresh");
        (request.machine, request.reply)
    })
}

/// Lists every few seconds, discovering every minute or on request.
pub fn machines() -> Machines {
    let (tx, updates) = async_channel::bounded(1);
    let (wake, requests) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let local = Client::new(
            Endpoint::Socket(ev_client::default_socket()),
            ev_client::new_client_id("ev-view"),
        );
        run_machines(
            &tx,
            &requests,
            |fresh| {
                if fresh {
                    ev_client::discover_fresh(&local)
                } else {
                    ev_client::discover(&local)
                }
                .map_err(|err| err.to_string())
            },
            list_all,
        );
    });
    Machines {
        updates,
        refresh: Refresh(wake),
    }
}

#[derive(Default)]
struct MachineFeed {
    servers: Option<(Instant, Vec<Server>)>,
    known: Vec<MachineSessions>,
    listed: HashMap<String, Listed>,
}

impl MachineFeed {
    fn poll(
        &mut self,
        fresh: bool,
        discover: &mut impl FnMut(bool) -> Result<Vec<Server>, String>,
        list: &mut impl FnMut(&[Server], &mut HashMap<String, Listed>) -> Vec<MachineSessions>,
    ) -> Result<Vec<MachineSessions>, String> {
        let stale = self
            .servers
            .as_ref()
            .is_none_or(|(at, _)| at.elapsed() > DISCOVER_EVERY);
        if fresh || stale {
            match discover(fresh) {
                Ok(found) => self.set_servers(found),
                Err(err) if fresh => return Err(err),
                Err(_) if self.servers.is_some() => {}
                Err(err) => {
                    return Err(format!(
                        "local ev server: {err}; run ev or ev serve to start one"
                    ));
                }
            }
        }
        let servers = &self.servers.as_ref().expect("discovery succeeded").1;
        Ok(remember(&mut self.known, list(servers, &mut self.listed)))
    }

    fn set_servers(&mut self, found: Vec<Server>) {
        let previous = self
            .servers
            .as_ref()
            .map(|(_, servers)| servers.as_slice())
            .unwrap_or_default();
        for server in &found {
            let same_endpoint = previous.iter().any(|old| {
                old.machine == server.machine && old.client.endpoint() == server.client.endpoint()
            });
            if !same_endpoint {
                self.listed.remove(&server.machine);
            }
        }
        self.servers = Some((Instant::now(), found));
    }

    fn target(&self, machine: &str) -> Result<Server, String> {
        self.servers
            .as_ref()
            .and_then(|(_, servers)| {
                servers
                    .iter()
                    .find(|server| server.machine == machine)
                    .cloned()
            })
            .ok_or_else(|| format!("machine {machine} unavailable: not found by fresh discovery"))
    }
}

fn run_machines(
    tx: &Sender<Result<Vec<MachineSessions>, String>>,
    requests: &mpsc::Receiver<RefreshRequest>,
    mut discover: impl FnMut(bool) -> Result<Vec<Server>, String>,
    mut list: impl FnMut(&[Server], &mut HashMap<String, Listed>) -> Vec<MachineSessions>,
) {
    let mut state = MachineFeed::default();
    let mut request: Option<RefreshRequest> = None;
    loop {
        if tx.is_closed() {
            return;
        }
        let update = state.poll(request.is_some(), &mut discover, &mut list);
        let reply = request.as_ref().map(|r| {
            update
                .as_ref()
                .map_err(Clone::clone)
                .and_then(|_| state.target(&r.machine))
        });
        // a manual check's error belongs to its page, not the shared listing.
        if (request.is_none() || update.is_ok()) && tx.send_blocking(update).is_err() {
            return;
        }
        if let Some(request) = request.take() {
            let _ = request
                .reply
                .send_blocking(reply.expect("requested refresh"));
        }
        request = match requests.recv_timeout(LIST_EVERY) {
            Ok(request) => Some(request),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => return,
        };
    }
}

/// Waits for the daemon to reload a newly saved SSH worker, outside the UI owner.
pub(crate) fn wait_for_worker(name: &str) -> Option<MachineSessions> {
    let local = Client::new(
        Endpoint::Socket(ev_client::default_socket()),
        ev_client::new_client_id("ev-view"),
    );
    for _ in 0..15 {
        if let Ok(servers) = ev_client::discover_fresh(&local)
            && let Some(server) = servers.iter().find(|s| s.machine == name)
        {
            let machine = list_one(server, &mut Listed::default());
            if machine.sessions.is_ok() {
                return Some(machine);
            }
        }
        thread::sleep(Duration::from_secs(1));
    }
    None
}

/// Lists every server at once, so a slow machine costs the time of the
/// slowest request, not the sum of all of them. `listed` keeps what each
/// machine answered last, which an unchanged listing reuses.
fn list_all(servers: &[Server], listed: &mut HashMap<String, Listed>) -> Vec<MachineSessions> {
    let mut lasts: Vec<Listed> = servers
        .iter()
        .map(|server| listed.remove(&server.machine).unwrap_or_default())
        .collect();
    let out = thread::scope(|scope| {
        let handles: Vec<_> = servers
            .iter()
            .zip(lasts.iter_mut())
            .map(|(server, last)| scope.spawn(move || list_one(server, last)))
            .collect();
        servers
            .iter()
            .zip(handles)
            .map(|(server, handle)| {
                handle.join().unwrap_or_else(|_| MachineSessions {
                    server: server.clone(),
                    sessions: Err("listing panicked".into()),

                    work_projects: Err("listing panicked".into()),

                    stale: None,
                    heard: None,
                })
            })
            .collect()
    });
    listed.extend(servers.iter().map(|s| s.machine.clone()).zip(lasts));
    out
}

/// Lists one server, asking for its sessions and projects at
/// once.
fn list_one(server: &Server, last: &mut Listed) -> MachineSessions {
    let client = &server.client;
    let (sessions, work_projects) = thread::scope(|scope| {
        let work_projects = scope.spawn(|| client.work_projects().map_err(|e| e.to_string()));
        let sessions = client.list_again(last).map_err(|err| err.to_string());
        (
            sessions,
            work_projects
                .join()
                .unwrap_or_else(|_| Err("listing panicked".into())),
        )
    });
    let heard = sessions.is_ok().then(Instant::now);
    MachineSessions {
        server: server.clone(),
        sessions,
        work_projects,

        stale: None,
        heard,
    }
}

/// Keeps what each machine listed last: a machine that fails a listing,
/// or that discovery no longer finds, shows its last sessions marked
/// stale instead of dropping them, so the sidebar never reshuffles
/// around a gap.
fn remember(
    known: &mut Vec<MachineSessions>,
    listed: Vec<MachineSessions>,
) -> Vec<MachineSessions> {
    let mut out = Vec::with_capacity(listed.len());
    for mut m in listed {
        let last = known
            .iter()
            .position(|k| k.server.machine == m.server.machine);
        if m.work_projects.is_err()
            && let Some(i) = last
        {
            m.work_projects.clone_from(&known[i].work_projects);
        }
        match (&m.sessions, last) {
            (Ok(_), Some(i)) => known[i] = m.clone(),
            (Ok(_), None) => known.push(m.clone()),
            (Err(why), Some(i)) => {
                let why = why.clone();
                m = MachineSessions {
                    server: m.server,
                    stale: Some(why),
                    ..known[i].clone()
                };
            }
            (Err(_), None) => {}
        }
        out.push(m);
    }
    for k in known.iter() {
        if !out.iter().any(|m| m.server.machine == k.server.machine) {
            out.push(MachineSessions {
                stale: Some("not found on the tailnet".into()),
                ..k.clone()
            });
        }
    }
    out
}

/// One poll of a machine: its host facts, what runs on it, and what its
/// sessions did.
#[derive(Debug)]
pub struct Health {
    /// The running server build; an empty answer means unknown.
    pub build: Result<String, String>,
    pub host: Result<Host, String>,
    /// Configured providers, without live authentication probes.
    pub providers: Result<Vec<ev_client::provider_settings::ProviderInfo>, String>,
    pub report: Result<MachineReport, String>,
    /// What its sessions did in the last hour; `None` when the server
    /// failed to say.
    pub activity: Option<Activity>,
}

/// Asks one server about its machine every few seconds, until the window
/// stops listening: only the machine's page asks, since the activity of
/// a busy server runs to hundreds of kilobytes.
pub fn health(client: Client) -> Receiver<Health> {
    let (tx, rx) = async_channel::bounded(1);
    thread::spawn(move || {
        while !tx.is_closed() {
            let info = client.info();
            // a machine that cannot answer cannot say what it did either.
            let activity = match &info {
                Ok(_) => client.activity(ACTIVITY_WINDOW).ok(),
                Err(_) => None,
            };
            let build = info
                .as_ref()
                .map(|info| info.build.clone())
                .map_err(ToString::to_string);
            let providers = info
                .as_ref()
                .map(|info| info.service_providers.clone())
                .map_err(ToString::to_string);
            let host = match info {
                Ok(info) => info
                    .host
                    .ok_or_else(|| "this server does not report its machine".to_string()),
                Err(err) => Err(err.to_string()),
            };
            let report = client.machine().map_err(|err| err.to_string());
            let update = Health {
                build,
                host,
                providers,
                report,
                activity,
            };
            if tx.send_blocking(update).is_err() {
                return;
            }
            thread::sleep(HEALTH_EVERY);
        }
    });
    rx
}

/// What following one session reports.
#[derive(Debug)]
pub enum Followed {
    Signal(Signal),
    /// The follow ended: the session closed, or the server refused.
    Ended(Option<String>),
    /// The follow ended as the server still does not know the session.
    Missing(String),
    /// A first replay whole, held until it ended, so that a view folds it
    /// in one piece away from its drawing thread rather than in the pieces
    /// it was read in.
    Replay(Vec<Followed>),
}

impl Followed {
    /// `batch` with each replay handed over whole spread out in order.
    pub fn flatten(batch: Vec<Followed>) -> Vec<Followed> {
        if !batch.iter().any(|m| matches!(m, Followed::Replay(_))) {
            return batch;
        }
        let mut out = Vec::new();
        for message in batch {
            match message {
                Followed::Replay(replay) => out.extend(replay),
                message => out.push(message),
            }
        }
        out
    }

    /// Whether this ends a first replay: its live frame, or the follow
    /// losing or ending its stream.
    pub fn ends_replay(&self) -> bool {
        match self {
            Followed::Signal(Signal::Event(e)) => e.kind == ev_protocol::TYPE_LIVE,
            Followed::Signal(Signal::Connected | Signal::KeepAlive | Signal::Unreadable(..)) => {
                false
            }
            Followed::Signal(Signal::Lost(_) | Signal::Reset)
            | Followed::Ended(_)
            | Followed::Missing(_) => true,
            Followed::Replay(replay) => replay.iter().any(Followed::ends_replay),
        }
    }
}

/// Work a follow does on its first replay, on its own thread, as each
/// message of the replay arrives.
pub trait ReplayFold: Send + 'static {
    /// The replay's next message; returns what the replay hands over of
    /// it.
    fn push(&mut self, message: Followed) -> Followed;
    /// The replay ended, at its live frame or the stream's loss; called
    /// before the replay is handed over. A replay cut short by the
    /// follow's end has no end.
    fn end(&mut self);
}

impl ReplayFold for () {
    fn push(&mut self, message: Followed) -> Followed {
        message
    }
    fn end(&mut self) {}
}

/// Follows a session from the start of its log.
pub fn follow(client: Client, session: String) -> Receiver<Followed> {
    follow_folding(client, session, ())
}

/// Follows a session as [`follow`] does, showing `fold` its first replay
/// as it arrives, so that folding it overlaps reading it.
pub fn follow_folding(
    client: Client,
    session: String,
    fold: impl ReplayFold,
) -> Receiver<Followed> {
    follow_waiting(client, session, fold, &NOT_FOUND_WAITS)
}

/// [`follow_folding`] with its waits as an argument, so that a test can
/// see a follow give up without sitting through them.
fn follow_waiting(
    client: Client,
    session: String,
    mut fold: impl ReplayFold,
    not_found_waits: &'static [Duration],
) -> Receiver<Followed> {
    let (tx, rx) = async_channel::bounded(FOLLOW_QUEUE);
    thread::spawn(move || {
        // a subagent's call shows before its server creates the child
        // session, so a session not found yet is asked for again a few
        // times before the follow gives up.
        let mut waits = not_found_waits.iter();
        // the first replay goes over whole, once it ends.
        let mut replay = Some(Vec::new());
        // asking again goes on from what the view holds: the client's own
        // cursor ends with its follow. a log now shorter refuses this one,
        // which starts the follow over through a reset.
        let mut after = 0;
        let result = loop {
            let result = client.follow(&session, after, |signal| match signal {
                // a quiet session's stream ends once its view is gone,
                // not at its next event, which may never come.
                Signal::KeepAlive if tx.is_closed() => ControlFlow::Break(()),
                Signal::KeepAlive => ControlFlow::Continue(()),
                signal => {
                    match &signal {
                        Signal::Event(e) if e.persisted() => after = e.seq,
                        Signal::Unreadable(seq, _) => after = *seq,
                        Signal::Reset => after = 0,
                        _ => {}
                    }
                    let message = Followed::Signal(signal);
                    match &mut replay {
                        Some(held) => {
                            let ends = message.ends_replay();
                            held.push(fold.push(message));
                            if ends {
                                fold.end();
                                send(&tx, Followed::Replay(replay.take().unwrap_or_default()))
                            } else {
                                ControlFlow::Continue(())
                            }
                        }
                        None => send(&tx, message),
                    }
                }
            });
            match (&result, waits.next()) {
                (Err(err), Some(wait)) if not_found(err) && !tx.is_closed() => {
                    thread::sleep(*wait);
                }
                _ => break result,
            }
        };
        if let Some(held) = replay.filter(|held| !held.is_empty()) {
            // a closed session's stream stops at its close, with no live
            // frame; the fold took what it folded out of `held`, so it
            // must end for the view to take its transcript.
            fold.end();
            let _ = tx.send_blocking(Followed::Replay(held));
        }
        let _ = tx.send_blocking(match result {
            Err(err) if not_found(&err) => Followed::Missing(err.to_string()),
            Err(err) => Followed::Ended(Some(err.to_string())),
            Ok(()) => Followed::Ended(None),
        });
    });
    rx
}

/// How long a follow waits before asking again for a session its server
/// does not know yet: about 20 seconds in all.
const NOT_FOUND_WAITS: [Duration; 10] = [
    Duration::from_millis(250),
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(2),
    Duration::from_secs(3),
    Duration::from_secs(3),
    Duration::from_secs(3),
    Duration::from_secs(4),
];

fn not_found(err: &Error) -> bool {
    matches!(err, Error::Refused { status: 404, .. })
}

/// The notification producer's lifetime, retained by its owning feed.
#[derive(Default)]
pub struct NotificationFollow(Arc<AtomicBool>);

impl Drop for NotificationFollow {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Follows one machine's notifications until its owner drops the follow.
/// Retain the lifetime handle alongside the task delivering the receiver.
pub fn notifications(client: Client) -> (Receiver<NotifySignal>, NotificationFollow) {
    let (tx, rx) = async_channel::bounded(SIGNAL_QUEUE);
    let follow = NotificationFollow::default();
    let stop = Arc::clone(&follow.0);
    thread::spawn(move || {
        let _ = client.follow_notifications_until(&stop, |signal| send(&tx, signal));
    });
    (rx, follow)
}

/// Follows the voice of the local server. A server without voice, or
/// one that runs it only for other clients, ends the follow with why;
/// any other refusal, such as while the server restarts, is followed
/// again after a wait.
pub fn voice(client: Client) -> Receiver<Result<ev_client::VoiceSignal, String>> {
    let (tx, rx) = async_channel::bounded(SIGNAL_QUEUE);
    thread::spawn(move || {
        let mut delay = Duration::from_secs(1);
        let never = AtomicBool::new(false);
        loop {
            let refused = match client.follow_voice_until(&never, |signal| send(&tx, Ok(signal))) {
                Ok(()) => return,
                Err(Error::Refused {
                    status: 403 | 404,
                    text,
                    ..
                }) => {
                    let _ = tx.send_blocking(Err(text));
                    return;
                }
                Err(err) => err.to_string(),
            };
            let lost = ev_client::VoiceSignal::Lost(refused);
            if tx.send_blocking(Ok(lost)).is_err() {
                return;
            }
            thread::sleep(delay);
            delay = (delay * 2).min(Duration::from_secs(30));
        }
    });
    rx
}

/// What following the memory store reports.
pub enum Watched {
    Version(Box<Version>),
    /// The watch connected again and may have missed versions.
    Reconnected,
}

/// Follows the memory store's changes after `seq`, reconnecting with a
/// growing wait; the thread ends at the next keep-alive once the window
/// stops listening, or when the server refuses.
pub fn memory(client: Client, seq: u64) -> Receiver<Watched> {
    let (tx, rx) = async_channel::bounded(64);
    thread::spawn(move || watch_memory(&client, seq, &tx));
    rx
}

fn watch_memory(client: &Client, seq: u64, tx: &Sender<Watched>) {
    let mut delay = Duration::from_secs(1);
    let mut after = seq;
    let mut first = true;
    loop {
        let mut connected = false;
        let ended = client.watch_memory(after, |v| {
            if tx.is_closed() {
                return ControlFlow::Break(());
            }
            if v.seq > 0 {
                after = v.seq;
                let _ = tx.try_send(Watched::Version(Box::new(v)));
            } else if !connected {
                // the end of the replay: a reconnect may have missed some.
                connected = true;
                delay = Duration::from_secs(1);
                if !std::mem::take(&mut first) {
                    let _ = tx.try_send(Watched::Reconnected);
                }
            }
            ControlFlow::Continue(())
        });
        if tx.is_closed() || matches!(ended, Err(Error::Refused { .. })) {
            return;
        }
        thread::sleep(delay);
        delay = (delay * 2).min(Duration::from_secs(30));
    }
}

/// A response carries its requested window so late responses cannot relabel data.
pub(crate) struct ProviderMetricsUpdate {
    pub window: &'static str,
    pub result: Result<ev_client::provider_metrics::ProviderMetrics, Error>,
}

/// One bounded worker per panel; a selection wakes it to ask again, and
/// dropping the selection sender ends polling after the current
/// timeout-bounded client request.
pub(crate) fn provider_metrics(
    client: Client,
    mut window: &'static str,
) -> (Receiver<ProviderMetricsUpdate>, mpsc::Sender<&'static str>) {
    let (tx, rx) = async_channel::bounded(1);
    let (select, selected) = mpsc::channel();
    thread::spawn(move || {
        while tx
            .send_blocking(ProviderMetricsUpdate {
                window,
                result: client.provider_metrics(window),
            })
            .is_ok()
        {
            match selected.recv_timeout(METRICS_EVERY) {
                Ok(next) => window = selected.try_iter().last().unwrap_or(next),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    (rx, select)
}

/// Hands each message of a feed to the view, until the view or the
/// feed is gone.
pub fn deliver<V: 'static, T: 'static>(
    rx: Receiver<T>,
    cx: &mut Context<V>,
    mut apply: impl FnMut(&mut V, T, &mut Context<V>) + 'static,
) -> Task<()> {
    cx.spawn(async move |this, cx| {
        while let Ok(message) = rx.recv().await {
            if this
                .update(cx, |view, cx| apply(view, message, cx))
                .is_err()
            {
                return;
            }
        }
    })
}

/// A follow's next message and what waits behind it, to apply at once;
/// `None` once the follow has ended.
pub async fn next_batch(rx: &Receiver<Followed>) -> Option<Vec<Followed>> {
    let mut batch = vec![rx.recv().await.ok()?];
    while batch.len() < FOLLOW_QUEUE
        && let Ok(next) = rx.try_recv()
    {
        batch.push(next);
    }
    Some(batch)
}

/// Runs `work` away from the main thread and hands its result to the
/// view, unless the view is gone.
pub fn off_main<V: 'static, T: Send + 'static>(
    cx: &mut Context<V>,
    work: impl FnOnce() -> T + Send + 'static,
    done: impl FnOnce(&mut V, T, &mut Context<V>) + 'static,
) -> Task<()> {
    let work = cx.background_executor().spawn(async move { work() });
    cx.spawn(async move |this, cx| {
        let result = work.await;
        let _ = this.update(cx, |view, cx| done(view, result, cx));
    })
}

fn send<T>(tx: &Sender<T>, message: T) -> ControlFlow<()> {
    match tx.send_blocking(message) {
        Ok(()) => ControlFlow::Continue(()),
        Err(_) => ControlFlow::Break(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine(name: &str, sessions: Result<&[&str], &str>) -> MachineSessions {
        let info = |id: &&str| -> SessionInfo {
            serde_json::from_value(serde_json::json!({
                "id": id, "cwd": "/w", "title": "", "status": "idle",
                "updated": "2026-10-18T10:00:00Z",
            }))
            .unwrap()
        };
        MachineSessions {
            server: Server {
                machine: name.into(),
                client: Client::new(Endpoint::Socket("/nonexistent".into()), "t"),
                local: false,
                host: None,
                build: String::new(),
            },
            sessions: sessions
                .map(|ids| std::sync::Arc::new(ids.iter().map(info).collect()))
                .map_err(String::from),

            work_projects: Ok(Vec::new()),

            stale: None,
            heard: sessions.is_ok().then(Instant::now),
        }
    }

    #[test]
    fn refresh_wakes_existing_worker_and_uses_fresh_endpoint() {
        let (tx, updates) = async_channel::bounded(1);
        let (wake, requests) = mpsc::sync_channel(1);
        let refresh = Refresh(wake);
        let worker = thread::spawn(move || {
            run_machines(
                &tx,
                &requests,
                |fresh| {
                    let mut server = machine("xps", Ok(&[])).server;
                    server.build = if fresh { "fresh" } else { "cached" }.into();
                    Ok(vec![server])
                },
                |servers, _| {
                    servers
                        .iter()
                        .map(|s| {
                            let mut m = machine(&s.machine, Ok(&["a"]));
                            m.server = s.clone();
                            m
                        })
                        .collect()
                },
            );
        });
        assert_eq!(
            updates.recv_blocking().unwrap().unwrap()[0].server.build,
            "cached"
        );
        let result = refresh.request("xps".into()).unwrap();
        // a refresh wakes the five-second wait rather than waiting for a tick.
        let deadline = Instant::now() + Duration::from_secs(2);
        while result.is_empty() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(result.try_recv().unwrap().unwrap().build, "fresh");
        assert_eq!(
            updates.recv_blocking().unwrap().unwrap()[0].server.build,
            "fresh"
        );
        drop(refresh);
        worker.join().unwrap();
    }

    #[test]
    fn failed_forced_discovery_retains_state_and_reports_exact_error() {
        let mut state = MachineFeed::default();
        let mut discover = |_| Ok(vec![machine("xps", Ok(&[])).server]);
        let mut list =
            |_: &[Server], _: &mut HashMap<String, Listed>| vec![machine("xps", Ok(&["a"]))];
        state.poll(false, &mut discover, &mut list).unwrap();
        let before = state.servers.as_ref().unwrap().0;
        let error = state
            .poll(
                true,
                &mut |_| Err("forced discovery: HTTP 403".into()),
                &mut list,
            )
            .unwrap_err();
        assert_eq!(error, "forced discovery: HTTP 403");
        assert_eq!(state.servers.as_ref().unwrap().0, before);
        assert_eq!(ids(&state.known[0]), ["a"]);
        // ordinary discovery still tolerates an error with previously found servers.
        state.servers.as_mut().unwrap().0 = Instant::now()
            .checked_sub(DISCOVER_EVERY + Duration::from_secs(1))
            .unwrap();
        assert!(
            state
                .poll(false, &mut |_| Err("offline".into()), &mut list)
                .is_ok()
        );
    }

    #[test]
    fn new_endpoint_discards_conditional_listing_but_keeps_known_sessions() {
        let mut state = MachineFeed::default();
        let old = machine("xps", Ok(&["a"]));
        state.set_servers(vec![old.server.clone()]);
        state.known.push(old.clone());
        state.listed.insert("xps".into(), Listed::default());
        state.set_servers(vec![old.server.clone()]);
        assert!(state.listed.contains_key("xps"));
        let mut new = old.server;
        new.client = Client::new(Endpoint::Tcp("127.0.0.1:7449".into()), "t");
        state.set_servers(vec![new]);
        assert!(!state.listed.contains_key("xps"));
        assert_eq!(ids(&state.known[0]), ["a"]);
    }

    #[test]
    fn refreshed_target_never_uses_remembered_server() {
        let mut state = MachineFeed::default();
        let mut list = |servers: &[Server], _: &mut HashMap<String, Listed>| {
            servers
                .iter()
                .map(|s| machine(&s.machine, Ok(&["a"])))
                .collect()
        };
        state
            .poll(
                false,
                &mut |_| Ok(vec![machine("xps", Ok(&[])).server]),
                &mut list,
            )
            .unwrap();
        let update = state
            .poll(true, &mut |_| Ok(Vec::new()), &mut list)
            .unwrap();
        assert_eq!(ids(&update[0]), ["a"]);
        assert!(update[0].stale.is_some());
        assert_eq!(
            state.target("xps").unwrap_err(),
            "machine xps unavailable: not found by fresh discovery"
        );
    }

    #[test]
    fn worker_completes_failed_request_with_discovery_error() {
        let (tx, updates) = async_channel::bounded(1);
        let (wake, requests) = mpsc::sync_channel(1);
        let refresh = Refresh(wake);
        let worker = thread::spawn(move || {
            run_machines(
                &tx,
                &requests,
                |fresh| {
                    if fresh {
                        Err("discovery denied: HTTP 403".into())
                    } else {
                        Ok(Vec::new())
                    }
                },
                |_, _| Vec::new(),
            );
        });
        updates.recv_blocking().unwrap().unwrap();
        let result = refresh.request("xps".into()).unwrap();
        assert_eq!(
            result.recv_blocking().unwrap().unwrap_err(),
            "discovery denied: HTTP 403"
        );
        assert!(
            updates.try_recv().is_err(),
            "a failed check must not erase the sidebar"
        );
        drop(refresh);
        worker.join().unwrap();
    }

    #[test]
    fn closed_updates_stop_before_network_work() {
        let (tx, updates) = async_channel::bounded(1);
        let (_wake, requests) = mpsc::sync_channel(1);
        drop(updates);
        run_machines(
            &tx,
            &requests,
            |_| panic!("discovery after close"),
            |_, _| panic!("listing after close"),
        );
    }

    #[test]
    fn full_or_closed_refresh_queue_fails_without_a_pending_reply() {
        let (wake, requests) = mpsc::sync_channel(1);
        let refresh = Refresh(wake);
        let first = refresh.request("xps".into()).unwrap();
        assert!(
            refresh
                .request("mac".into())
                .unwrap_err()
                .contains("queued")
        );
        drop(requests);
        assert!(first.recv_blocking().is_err());
        assert!(
            refresh
                .request("mac".into())
                .unwrap_err()
                .contains("closed")
        );
    }

    #[test]
    fn metrics_selection_wakes_the_worker_and_its_drop_stops_it() {
        let (updates, select) = provider_metrics(
            Client::new(Endpoint::Socket("/nonexistent".into()), "t"),
            "15m",
        );
        assert_eq!(updates.recv_blocking().unwrap().window, "15m");
        let asked = Instant::now();
        select.send("1h").unwrap();
        assert_eq!(updates.recv_blocking().unwrap().window, "1h");
        drop(select);
        assert!(updates.recv_blocking().is_err(), "the worker must stop");
        // both happened without waiting out a polling interval.
        assert!(asked.elapsed() < METRICS_EVERY);
    }

    fn ids(m: &MachineSessions) -> Vec<String> {
        m.sessions
            .as_ref()
            .unwrap()
            .iter()
            .map(|s| s.id.clone())
            .collect()
    }

    #[test]
    fn a_failed_listing_keeps_the_last_sessions() {
        let mut known = Vec::new();
        let first = remember(&mut known, vec![machine("xps", Ok(&["a", "b"]))]);
        assert!(first[0].stale.is_none());
        let failed = remember(&mut known, vec![machine("xps", Err("timeout"))]);
        assert_eq!(ids(&failed[0]), ["a", "b"]);
        assert_eq!(failed[0].heard, first[0].heard, "it was last heard before");
        assert_eq!(failed[0].stale.as_deref(), Some("timeout"));
        let back = remember(&mut known, vec![machine("xps", Ok(&["c"]))]);
        assert_eq!(ids(&back[0]), ["c"]);
        assert!(back[0].stale.is_none());
    }

    #[test]
    fn a_machine_discovery_lost_stays_with_its_sessions() {
        let mut known = Vec::new();
        remember(
            &mut known,
            vec![machine("mac", Ok(&["a"])), machine("xps", Ok(&["b"]))],
        );
        let lost = remember(&mut known, vec![machine("mac", Ok(&["a"]))]);
        assert_eq!(lost.len(), 2);
        assert_eq!(ids(&lost[1]), ["b"]);
        assert!(lost[1].stale.is_some());
    }

    #[test]
    fn a_machine_never_listed_shows_its_error() {
        let mut known = Vec::new();
        let out = remember(&mut known, vec![machine("xps", Err("refused"))]);
        assert_eq!(out[0].sessions.as_deref().unwrap_err(), "refused");
        assert!(known.is_empty());
    }
}

#[cfg(test)]
mod replay_tests {
    use super::{FOLLOW_QUEUE, Followed, ReplayFold, follow_folding};
    use async_channel::Receiver;
    use ev_client::{Client, Endpoint, Signal};
    use std::future::Future as _;
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::time::{Duration, Instant};

    /// What a fold saw: the kinds of events pushed, and whether it ended.
    #[derive(Clone, Default)]
    struct Seen(std::sync::Arc<std::sync::Mutex<(Vec<String>, bool)>>);

    impl ReplayFold for Seen {
        fn push(&mut self, message: Followed) -> Followed {
            if let Followed::Signal(Signal::Event(e)) = &message {
                self.0.lock().unwrap().0.push(e.kind.clone());
            }
            message
        }
        fn end(&mut self) {
            self.0.lock().unwrap().1 = true;
        }
    }

    /// Follows a session whose stream is `lines`, then ends, with `seen`
    /// folding its first replay; returns everything the follow sent, by
    /// shape, and what the fold saw once the first message arrived.
    fn follow(lines: &[String]) -> (Vec<String>, Vec<String>, (Vec<String>, bool)) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let body = lines.join("\n") + "\n";
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap() > 2 {
                line.clear();
            }
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let seen = Seen::default();
        let rx = follow_folding(
            Client::new(Endpoint::Tcp(address), "viewer"),
            "s".into(),
            seen.clone(),
        );
        let mut got = vec![rx.recv_blocking().unwrap()];
        let folded = seen.0.lock().unwrap().clone();
        while let Ok(message) = rx.recv_blocking() {
            let ended = matches!(message, Followed::Ended(_));
            got.push(message);
            if ended {
                break;
            }
        }
        server.join().unwrap();
        let shape = |m: &Followed| match m {
            Followed::Signal(Signal::Connected) => "connected".to_string(),
            Followed::Signal(Signal::Event(e)) => e.kind.clone(),
            Followed::Signal(other) => format!("{other:?}"),
            Followed::Ended(why) => format!("ended {why:?}"),
            Followed::Missing(why) => format!("missing {why:?}"),
            Followed::Replay(_) => "replay".into(),
        };
        let Followed::Replay(replay) = &got[0] else {
            panic!(
                "not a replay: {:?}",
                got.iter().map(shape).collect::<Vec<_>>()
            );
        };
        (
            replay.iter().map(shape).collect(),
            got[1..].iter().map(shape).collect(),
            folded,
        )
    }

    fn line(json: &str) -> String {
        json.replace("TIME", "2026-10-25T00:00:00Z")
    }

    fn session() -> String {
        line(r#"{"seq":1,"time":"TIME","type":"session","session":{"id":"s","cwd":"/tmp"}}"#)
    }

    fn message() -> String {
        line(
            r#"{"seq":2,"time":"TIME","type":"message","message":{"role":"assistant","text":"hi"}}"#,
        )
    }

    /// The first replay goes over in one piece, through its live frame,
    /// folded as it arrives, and what follows it one by one.
    #[test]
    fn the_first_replay_is_handed_over_whole() {
        let (replay, rest, folded) = follow(&[
            session(),
            message(),
            line(r#"{"time":"TIME","type":"live","live":{}}"#),
            line(r#"{"seq":3,"time":"TIME","type":"close","close":{}}"#),
        ]);
        assert_eq!(
            folded,
            (
                vec!["session".into(), "message".into(), "live".into()],
                true
            ),
            "the fold ends before the replay is handed over"
        );
        assert_eq!(replay, ["connected", "session", "message", "live"]);
        assert_eq!(rest, ["close", "ended None"]);
    }

    /// A closed session's stream stops at its close, before any live
    /// frame: its replay still goes over with the fold ended, since the
    /// fold took what it folded out of the replay's events.
    #[test]
    fn a_closed_sessions_replay_is_handed_over_folded() {
        let (replay, rest, folded) = follow(&[
            session(),
            message(),
            line(r#"{"seq":3,"time":"TIME","type":"close","close":{}}"#),
        ]);
        assert_eq!(
            folded,
            (
                vec!["session".into(), "message".into(), "close".into()],
                true
            ),
            "the fold ends before the replay is handed over"
        );
        assert_eq!(replay, ["connected", "session", "message", "close"]);
        assert_eq!(rest, ["ended None"]);
    }

    /// A server that gives each connection in turn its body, then cuts it
    /// without ending the stream; its join gives the request lines.
    fn serve(bodies: Vec<String>) -> (Client, std::thread::JoinHandle<Vec<String>>) {
        answer(bodies.into_iter().map(|body| stream(&body)).collect())
    }

    /// A stream of `body` that does not end.
    fn stream(body: &str) -> String {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n",
            body.len()
        )
    }

    /// The refusal of a server that does not know the session.
    fn not_found() -> String {
        let body = r#"{"error":"no such session","code":"not_found"}"#;
        format!(
            "HTTP/1.1 404 Not Found\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    }

    /// A server that gives each connection in turn its response, then cuts
    /// it; its join gives the request lines.
    fn answer(responses: Vec<String>) -> (Client, std::thread::JoinHandle<Vec<String>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            let answer = |response: String| {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request = String::new();
                reader.read_line(&mut request).unwrap();
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap() > 2 {
                    line.clear();
                }
                // a follow that stops reading closes this mid-write.
                let _ = stream.write_all(response.as_bytes());
                request
            };
            responses.into_iter().map(answer).collect()
        });
        (Client::new(Endpoint::Tcp(address), "viewer"), server)
    }

    fn event(seq: u64) -> String {
        line(&format!(
            r#"{{"seq":{seq},"time":"TIME","type":"message","message":{{"role":"assistant","text":"hi"}}}}"#
        )) + "\n"
    }

    /// A first replay, then more events than the follow's queue holds.
    fn overflowing(last: u64) -> String {
        let mut body = session() + "\n" + &line(r#"{"time":"TIME","type":"live","live":{}}"#);
        body.push('\n');
        body.extend((2..=last).map(event));
        body
    }

    fn wait_until(what: &str, done: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "never {what}");
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// [`next_batch`] on this thread, as a view's task would await it.
    fn next_batch(rx: &Receiver<Followed>) -> Option<Vec<Followed>> {
        let mut next = std::pin::pin!(super::next_batch(rx));
        let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
        loop {
            if let std::task::Poll::Ready(batch) = next.as_mut().poll(&mut cx) {
                return batch;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// A view that stalls until the queue is full, on a stream its server
    /// then cuts mid-line, as its write deadline does, still gets every
    /// persisted event once and in order: the follow waits rather than
    /// drops, and asks again from the last it delivered.
    #[test]
    fn a_stalled_view_loses_no_persisted_event() {
        let cut = FOLLOW_QUEUE as u64 + 100;
        let closed = cut + 6;
        let mut first = overflowing(cut);
        first.push_str(&event(cut + 1)[..20]);
        let mut second: String = (cut + 1..closed).map(event).collect();
        second.push_str(&line(&format!(
            r#"{{"seq":{closed},"time":"TIME","type":"close","close":{{}}}}"#
        )));
        second.push('\n');
        let (client, server) = serve(vec![first, second]);

        let rx = super::follow(client, "s".into());
        wait_until("filled the queue", || rx.is_full());

        let (mut seqs, mut lost) = (Vec::new(), 0);
        while let Some(batch) = next_batch(&rx) {
            assert!(batch.len() <= FOLLOW_QUEUE);
            for message in Followed::flatten(batch) {
                match message {
                    Followed::Signal(Signal::Event(e)) if e.persisted() => seqs.push(e.seq),
                    Followed::Signal(Signal::Lost(_)) => lost += 1,
                    _ => {}
                }
            }
        }
        assert_eq!(seqs, (1..=closed).collect::<Vec<_>>());
        assert_eq!(lost, 1);
        let requests = server.join().unwrap();
        assert!(requests[0].contains("after=0 "), "{requests:?}");
        assert!(
            requests[1].contains(&format!("after={cut} ")),
            "{requests:?}"
        );
    }

    /// A subagent's call shows before its server creates the child session.
    #[test]
    fn a_session_not_found_yet_is_asked_for_again() {
        let close = line(r#"{"seq":3,"time":"TIME","type":"close","close":{}}"#);
        let body = format!("{}\n{}\n{close}\n", session(), message());
        let (client, server) = answer(vec![not_found(), stream(&body)]);

        let rx = super::follow(client, "s".into());

        let Followed::Replay(replay) = rx.recv_blocking().unwrap() else {
            panic!("the follow did not ask again");
        };
        let events = |m: &Followed| matches!(m, Followed::Signal(Signal::Event(_)));
        assert_eq!(replay.iter().filter(|m| events(m)).count(), 3);
        assert!(matches!(rx.recv_blocking(), Ok(Followed::Ended(None))));
        let requests = server.join().unwrap();
        assert!(requests[1].contains("after=0 "), "{requests:?}");
    }

    /// What the follow sends, spread out, up to `count` persisted events or
    /// a deadline, so that a follow that goes wrong fails a test's asserts.
    fn collect(rx: &Receiver<Followed>, count: usize) -> Vec<Followed> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut got = Vec::new();
        while seqs(&got).len() < count && Instant::now() < deadline {
            match rx.try_recv() {
                Ok(message) => got.extend(Followed::flatten(vec![message])),
                Err(_) => std::thread::sleep(Duration::from_millis(1)),
            }
        }
        got
    }

    fn seqs(got: &[Followed]) -> Vec<u64> {
        got.iter()
            .filter_map(|m| match m {
                Followed::Signal(Signal::Event(e)) if e.persisted() => Some(e.seq),
                _ => None,
            })
            .collect()
    }

    fn resets(got: &[Followed]) -> usize {
        (got.iter())
            .filter(|m| matches!(m, Followed::Signal(Signal::Reset)))
            .count()
    }

    /// A first replay of two events, through its live frame.
    fn replayed() -> String {
        format!(
            "{}\n{}\n{}\n",
            session(),
            message(),
            line(r#"{"time":"TIME","type":"live","live":{}}"#)
        )
    }

    /// A follow past its replay asks again from the last event it
    /// delivered: a 404 from a proxy in front of the server does not make
    /// it replay the log onto a view that holds it.
    #[test]
    fn a_404_on_a_reconnect_keeps_the_cursor() {
        let (client, server) = answer(vec![stream(&replayed()), not_found(), stream(&event(3))]);

        let rx = super::follow(client, "s".into());
        let got = collect(&rx, 3);
        drop(rx);

        assert_eq!(seqs(&got), [1, 2, 3]);
        assert_eq!(resets(&got), 0);
        let requests = server.join().unwrap();
        assert!(requests[1].contains("after=2 "), "{requests:?}");
        assert!(requests[2].contains("after=2 "), "{requests:?}");
    }

    /// The log stays the authority: a server whose log is shorter than the
    /// cursor refuses it, and the follow starts over through a reset.
    #[test]
    fn a_retry_past_the_end_of_the_log_resets() {
        let body = r#"{"error":"the log is shorter","code":"cursor"}"#;
        let shorter = format!(
            "HTTP/1.1 409 Conflict\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        let (client, server) = answer(vec![
            stream(&replayed()),
            not_found(),
            shorter,
            stream(&(session() + "\n")),
        ]);

        let rx = super::follow(client, "s".into());
        let got = collect(&rx, 3);
        drop(rx);

        assert_eq!(seqs(&got), [1, 2, 1]);
        assert_eq!(resets(&got), 1);
        let requests = server.join().unwrap();
        assert!(requests[2].contains("after=2 "), "{requests:?}");
        assert!(requests[3].contains("after=0 "), "{requests:?}");
    }

    /// A session that never appears ends the follow, as missing, once the
    /// waits run out: one request before each wait and one after the last.
    #[test]
    fn a_session_never_found_is_given_up_on_after_the_waits() {
        const WAITS: [Duration; 2] = [Duration::from_millis(1); 2];
        let (client, server) = answer(vec![not_found(); WAITS.len() + 1]);

        let rx = super::follow_waiting(client, "s".into(), (), &WAITS);

        let Ok(Followed::Missing(why)) = rx.recv_blocking() else {
            panic!("the follow did not end as missing");
        };
        assert_eq!(why, "no such session (404)");
        assert!(rx.recv_blocking().is_err());
        wait_until("asked after each wait", || server.is_finished());
        assert_eq!(server.join().unwrap().len(), WAITS.len() + 1);
    }

    /// A follow blocked on a full queue ends with its view, which is what
    /// keeps the bound from pinning a thread and a connection.
    #[test]
    fn a_blocked_follow_ends_with_its_view() {
        let (client, _server) = serve(vec![overflowing(FOLLOW_QUEUE as u64 + 100)]);
        let seen = Seen::default();
        let rx = follow_folding(client, "s".into(), seen.clone());
        wait_until("filled the queue", || rx.is_full());
        drop(rx);
        // the follow's thread owns the other handle on the fold.
        wait_until("ended the follow", || {
            std::sync::Arc::strong_count(&seen.0) == 1
        });
    }
}
