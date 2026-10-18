//! Threads that talk to ev servers and send what they learn to the
//! window. The client blocks, so each feed runs on a thread of its own and
//! stops when the window drops the receiving end.

use std::ops::ControlFlow;
use std::thread;
use std::time::{Duration, Instant};

use async_channel::{Receiver, Sender};
use ev_client::{Client, Endpoint, Error, Server, SessionInfo, Signal};

const LIST_EVERY: Duration = Duration::from_secs(5);
const DISCOVER_EVERY: Duration = Duration::from_secs(60);

/// The sessions of one server, or why they could not be listed.
#[derive(Debug, Clone)]
pub struct MachineSessions {
    pub server: Server,
    pub sessions: Result<Vec<SessionInfo>, String>,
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
            if stale {
                servers = ev_client::discover(&local)
                    .ok()
                    .map(|s| (Instant::now(), s));
            }
            let update = match &servers {
                Some((_, list)) => Ok(list_all(list)),
                None => Err(no_server(&local)),
            };
            if tx.send_blocking(update).is_err() {
                return;
            }
            thread::sleep(LIST_EVERY);
        }
    });
    rx
}

fn no_server(local: &Client) -> String {
    match local.info() {
        Ok(info) => format!(
            "the local ev server speaks API {}, which ev-view does not",
            info.api
        ),
        Err(err) => format!("no local ev server ({err}); run ev or ev serve to start one"),
    }
}

/// Lists every server at once, so that a slow machine delays none of the
/// others.
fn list_all(servers: &[Server]) -> Vec<MachineSessions> {
    thread::scope(|scope| {
        let handles: Vec<_> = servers
            .iter()
            .map(|server| scope.spawn(move || server.client.list().map_err(|err| err.to_string())))
            .collect();
        servers
            .iter()
            .zip(handles)
            .map(|(server, handle)| MachineSessions {
                server: server.clone(),
                sessions: handle
                    .join()
                    .unwrap_or_else(|_| Err("listing panicked".into())),
            })
            .collect()
    })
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
