//! Threads that talk to ev servers and send what they learn to the
//! window. The client blocks, so each feed runs on a thread of its own and
//! stops when the window drops the receiving end.

use std::collections::HashMap;
use std::ops::ControlFlow;
use std::thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use ev_client::{
    Activity, Client, Endpoint, Error, Host, Listed, MachineReport, NotifySignal, Server,
    SessionInfo, Signal,
};
use ev_protocol::Version;
use gpui::{Context, Task};

const LIST_EVERY: Duration = Duration::from_secs(5);
const HEALTH_EVERY: Duration = Duration::from_secs(3);
const DISCOVER_EVERY: Duration = Duration::from_secs(60);
/// How far back a machine's activity goes.
const ACTIVITY_WINDOW: &str = "1h";

/// The sessions of one server, or why they could not be listed.
#[derive(Debug, Clone)]
pub struct MachineSessions {
    pub server: Server,
    pub sessions: Result<Vec<SessionInfo>, String>,
    pub projects: Result<Vec<ev_client::ConfiguredProject>, String>,
    pub project_error: Option<String>,
    /// The user's routines it keeps; empty from a server without them.
    pub routines: Vec<ev_client::Routine>,
    /// Why the machine missed the last listing, while `sessions` holds
    /// what it listed before, so its rows neither vanish nor move.
    pub stale: Option<String>,
    /// When the machine last answered a listing.
    pub heard: Option<Instant>,
}

/// Lists the sessions of every server every few seconds, finding the
/// servers again every minute.
pub fn machines() -> Receiver<Result<Vec<MachineSessions>, String>> {
    let (tx, rx) = async_channel::bounded(1);
    thread::spawn(move || {
        let local = Client::new(
            Endpoint::Socket(ev_client::default_socket()),
            ev_client::new_client_id(),
        );
        let mut servers: Option<(Instant, Vec<Server>)> = None;
        let mut known: Vec<MachineSessions> = Vec::new();
        let mut listed: HashMap<String, Listed> = HashMap::new();
        loop {
            let stale = servers
                .as_ref()
                .is_none_or(|(at, _)| at.elapsed() > DISCOVER_EVERY);
            let mut failure = None;
            if stale {
                match ev_client::discover(&local) {
                    Ok(found) => servers = Some((Instant::now(), found)),
                    // the servers found before keep their place; discovery
                    // tries again on the next listing.
                    Err(_) if servers.is_some() => {}
                    Err(err) => failure = Some(err.to_string()),
                }
            }
            let update = match (&servers, failure) {
                (Some((_, list)), _) => Ok(remember(&mut known, list_all(list, &mut listed))),
                (None, Some(why)) => Err(format!(
                    "local ev server: {why}; run ev or ev serve to start one"
                )),
                (None, None) => Err("no local ev server; run ev or ev serve to start one".into()),
            };
            if tx.send_blocking(update).is_err() {
                return;
            }
            thread::sleep(LIST_EVERY);
        }
    });
    rx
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
                    projects: Err("listing panicked".into()),
                    project_error: Some("listing panicked".into()),
                    routines: Vec::new(),
                    stale: None,
                    heard: None,
                })
            })
            .collect()
    });
    listed.extend(servers.iter().map(|s| s.machine.clone()).zip(lasts));
    out
}

/// Lists one server, asking for its sessions, routines and projects at
/// once.
fn list_one(server: &Server, last: &mut Listed) -> MachineSessions {
    let client = &server.client;
    let (sessions, routines, projects) = thread::scope(|scope| {
        let routines = scope.spawn(|| client.routines());
        let projects = scope.spawn(|| client.projects().map_err(|e| e.to_string()));
        let sessions = client.list_again(last).map_err(|err| err.to_string());
        let projects = projects
            .join()
            .unwrap_or_else(|_| Err("listing panicked".into()));
        (sessions, routines.join().ok(), projects)
    });
    let heard = sessions.is_ok().then(Instant::now);
    let routines = match &sessions {
        Ok(_) => routines.and_then(|r| r.ok().flatten()).unwrap_or_default(),
        Err(_) => Vec::new(),
    };
    MachineSessions {
        server: server.clone(),
        sessions,
        projects,
        project_error: None,
        routines,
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
        if let Err(why) = &m.projects {
            m.project_error = Some(why.clone());
            if let Some(i) = last {
                m.projects.clone_from(&known[i].projects);
            }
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
    pub host: Result<Host, String>,
    /// `Ok(None)` from a server without the machine report.
    pub report: Result<Option<MachineReport>, String>,
    /// What its sessions did in the last hour; `None` from a server
    /// that does not say, or that failed to.
    pub activity: Option<Activity>,
}

/// Asks one server about its machine every few seconds, until the window
/// stops listening: only the machine's page asks, since the activity of
/// a busy server runs to hundreds of kilobytes. A server without the
/// machine report is not asked for it again.
pub fn health(client: Client) -> Receiver<Health> {
    let (tx, rx) = async_channel::bounded(1);
    thread::spawn(move || {
        let mut reports = true;
        loop {
            let info = client.info();
            // a machine that cannot answer cannot say what it did either.
            let activity = match &info {
                Ok(_) => client.activity(ACTIVITY_WINDOW).ok().flatten(),
                Err(_) => None,
            };
            let host = match info {
                Ok(info) => info
                    .host
                    .ok_or_else(|| "this server does not report its machine".to_string()),
                Err(err) => Err(err.to_string()),
            };
            let report = if reports {
                client.machine().map_err(|err| err.to_string())
            } else {
                Ok(None)
            };
            reports = !matches!(report, Ok(None));
            let update = Health {
                host,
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
}

/// Follows a session from the start of its log.
pub fn follow(client: Client, session: String) -> Receiver<Followed> {
    let (tx, rx) = async_channel::unbounded();
    thread::spawn(move || {
        // a subagent's call shows before its server creates the child
        // session, so a session not found yet is asked for again a few
        // times before the follow gives up.
        let mut waits = NOT_FOUND_WAITS.iter();
        let result = loop {
            let result = client.follow(&session, 0, |signal| match signal {
                // a quiet session's stream ends once its view is gone,
                // not at its next event, which may never come.
                Signal::KeepAlive if tx.is_closed() => ControlFlow::Break(()),
                Signal::KeepAlive => ControlFlow::Continue(()),
                signal => send(&tx, Followed::Signal(signal)),
            });
            match (&result, waits.next()) {
                (Err(err), Some(wait)) if not_found(err) && !tx.is_closed() => {
                    thread::sleep(*wait);
                }
                _ => break result,
            }
        };
        let reason = result.err().map(|err: Error| err.to_string());
        let _ = tx.send_blocking(Followed::Ended(reason));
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

/// Follows one machine's notifications, until the window stops
/// listening or the server says it keeps none.
pub fn notifications(client: Client) -> Receiver<NotifySignal> {
    let (tx, rx) = async_channel::unbounded();
    thread::spawn(move || {
        let _ = client.follow_notifications(|signal| send(&tx, signal));
    });
    rx
}

/// Follows the voice of the local server. A server without voice, or
/// one that runs it only for other clients, ends the follow with why;
/// any other refusal, such as while the server restarts, is followed
/// again after a wait.
pub fn voice(client: Client) -> Receiver<Result<ev_client::VoiceSignal, String>> {
    let (tx, rx) = async_channel::unbounded();
    thread::spawn(move || {
        let mut delay = Duration::from_secs(1);
        loop {
            let refused = match client.follow_voice(|signal| send(&tx, Ok(signal))) {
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
                .map(|ids| ids.iter().map(info).collect())
                .map_err(String::from),
            projects: Ok(Vec::new()),
            project_error: None,
            routines: Vec::new(),
            stale: None,
            heard: sessions.is_ok().then(Instant::now),
        }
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
    fn only_a_missing_session_is_asked_for_again() {
        let refused = |status| Error::Refused {
            status,
            code: String::new(),
            text: String::new(),
        };
        assert!(not_found(&refused(404)));
        assert!(!not_found(&refused(409)));
        assert!(!not_found(&Error::Decode("x".into())));
        let total: Duration = NOT_FOUND_WAITS.iter().sum();
        assert!(total <= Duration::from_secs(25), "{total:?}");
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
        assert_eq!(out[0].sessions.as_ref().unwrap_err(), "refused");
        assert!(known.is_empty());
    }
}
