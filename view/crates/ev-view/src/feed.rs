//! Threads that talk to ev servers and send what they learn to the
//! window. The client blocks, so each feed runs on a thread of its own and
//! stops when the window drops the receiving end.

use std::ops::ControlFlow;
use std::thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use ev_client::{
    Activity, Client, Endpoint, Error, Host, MachineReport, Server, SessionInfo, Signal,
};

const LIST_EVERY: Duration = Duration::from_secs(5);
const HEALTH_EVERY: Duration = Duration::from_secs(3);
const DISCOVER_EVERY: Duration = Duration::from_secs(60);
/// How far back a machine's activity goes.
pub const ACTIVITY_WINDOW: &str = "1h";

/// The sessions of one server, or why they could not be listed.
#[derive(Debug, Clone)]
pub struct MachineSessions {
    pub server: Server,
    pub sessions: Result<Vec<SessionInfo>, String>,
    /// What its sessions did in the last hour; `None` from a server
    /// that does not say, or that failed to.
    pub activity: Option<Activity>,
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
        loop {
            let stale = servers
                .as_ref()
                .is_none_or(|(at, _)| at.elapsed() > DISCOVER_EVERY);
            let mut failure = None;
            if stale {
                match ev_client::discover(&local) {
                    Ok(found) => servers = Some((Instant::now(), found)),
                    Err(err) => {
                        servers = None;
                        failure = Some(err.to_string());
                    }
                }
            }
            let update = match (&servers, failure) {
                (Some((_, list)), _) => Ok(list_all(list)),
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
/// slowest request, not the sum of all of them.
fn list_all(servers: &[Server]) -> Vec<MachineSessions> {
    thread::scope(|scope| {
        let handles: Vec<_> = servers
            .iter()
            .map(|server| scope.spawn(move || list_one(server)))
            .collect();
        servers
            .iter()
            .zip(handles)
            .map(|(server, handle)| {
                handle.join().unwrap_or_else(|_| MachineSessions {
                    server: server.clone(),
                    sessions: Err("listing panicked".into()),
                    activity: None,
                })
            })
            .collect()
    })
}

fn list_one(server: &Server) -> MachineSessions {
    let sessions = server.client.list().map_err(|err| err.to_string());
    // a machine that cannot list cannot say what it did either.
    let activity = match &sessions {
        Ok(_) => server.client.activity(ACTIVITY_WINDOW).ok().flatten(),
        Err(_) => None,
    };
    MachineSessions {
        server: server.clone(),
        sessions,
        activity,
    }
}

/// One poll of a machine: its host facts, and what runs on it.
#[derive(Debug)]
pub struct Health {
    pub host: Result<Host, String>,
    /// `Ok(None)` from a server without the machine report.
    pub report: Result<Option<MachineReport>, String>,
}

/// Asks one server about its machine every few seconds, until the window
/// stops listening. A server without the machine report is not asked for
/// it again.
pub fn health(client: Client) -> Receiver<Health> {
    let (tx, rx) = async_channel::bounded(1);
    thread::spawn(move || {
        let mut reports = true;
        loop {
            let host = match client.info() {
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
            if tx.send_blocking(Health { host, report }).is_err() {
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
        let result = client.follow(&session, 0, |signal| send(&tx, Followed::Signal(signal)));
        let reason = result.err().map(|err: Error| err.to_string());
        let _ = tx.send_blocking(Followed::Ended(reason));
    });
    rx
}

fn send(tx: &Sender<Followed>, message: Followed) -> ControlFlow<()> {
    match tx.send_blocking(message) {
        Ok(()) => ControlFlow::Continue(()),
        Err(_) => ControlFlow::Break(()),
    }
}
