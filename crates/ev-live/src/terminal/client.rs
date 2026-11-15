//! The production terminal source: real ev servers through `ev-client`.
//!
//! The viewer opens no SSH connection and starts no shell of its own: it
//! asks the server that owns the session (the local one, or a machine of
//! the tailnet that the local server names) through the terminal routes
//! of `ev-client`. The blocking calls (`create`, `info`, `delete`) run on
//! the blocking pool, never on a runtime worker; the attachment is an
//! async WebSocket task of the client that costs the caller nothing.
//!
//! Machines: a fixed client reaches one server whatever the machine
//! name; otherwise the machine is looked up among the servers the local
//! server names, and the answer is kept for [`DISCOVERY_AGE`].

use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_client::{Client, Error};
use ev_protocol::terminal as wire;
use parking_lot::Mutex;

use super::source::{
    Appearance, Attachment, Info, InputSink, TerminalError, TerminalSource, WireInput,
};
use crate::directory::SessionKey;
use crate::source::{BoxFuture, ClientConfig};

/// How long the servers a discovery found are trusted.
const DISCOVERY_AGE: Duration = Duration::from_secs(30);

/// Machine name, whether it is the local server, and its client.
type Found = Vec<(String, bool, Client)>;

enum Route {
    /// One server, whatever the machine is called.
    Fixed(Client),
    /// The local server, which names the machines.
    Discover {
        local: Client,
        found: Mutex<Option<(Instant, Found)>>,
    },
}

/// Terminals on real ev servers.
pub struct ClientTerminals {
    route: Arc<Route>,
}

impl ClientTerminals {
    /// Terminals on the servers `config` reaches: the local server and
    /// the machines it names.
    pub fn new(config: &ClientConfig) -> Self {
        let local = Client::new(config.local.clone(), config.client_id.clone());
        Self {
            route: Arc::new(Route::Discover {
                local,
                found: Mutex::new(None),
            }),
        }
    }

    /// Terminals on the one server `client` reaches.
    pub fn fixed(client: Client) -> Self {
        Self {
            route: Arc::new(Route::Fixed(client)),
        }
    }
}

fn failure(error: &Error) -> TerminalError {
    // the server's own words, without the status the client appends
    let message = match error {
        Error::Refused { text, .. } if !text.is_empty() => text.clone(),
        other => other.to_string(),
    };
    if error.transient() {
        TerminalError::transient(&message)
    } else {
        TerminalError::new(&message)
    }
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Error> + Send + 'static,
) -> Result<T, TerminalError> {
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => result.map_err(|e| failure(&e)),
        Err(_) => Err(TerminalError::new("the terminal request was cancelled")),
    }
}

impl Route {
    async fn client(&self, machine: &str) -> Result<Client, TerminalError> {
        match self {
            Route::Fixed(client) => Ok(client.clone()),
            Route::Discover { local, found } => {
                let pick = |servers: &[(String, bool, Client)]| {
                    servers
                        .iter()
                        .find(|(name, is_local, _)| {
                            name == machine || (*is_local && machine == "local")
                        })
                        .map(|(_, _, client)| client.clone())
                };
                if let Some((at, servers)) = &*found.lock()
                    && at.elapsed() < DISCOVERY_AGE
                    && let Some(client) = pick(servers)
                {
                    return Ok(client);
                }
                let local = local.clone();
                let servers = blocking(move || ev_client::discover(&local)).await?;
                let servers: Vec<_> = servers
                    .into_iter()
                    .map(|s| (s.machine, s.local, s.client))
                    .collect();
                let client = pick(&servers);
                *found.lock() = Some((Instant::now(), servers));
                client.ok_or_else(|| TerminalError::new(&format!("machine {machine} is not known")))
            }
        }
    }
}

struct Sink(ev_client::TerminalInput);

impl InputSink for Sink {
    fn send(&self, input: WireInput) -> Result<(), String> {
        self.0.send(input).map_err(|e| e.to_string())
    }
}

impl TerminalSource for ClientTerminals {
    fn start(
        &self,
        session: &SessionKey,
        id: &str,
        size: wire::Size,
        appearance: Appearance,
    ) -> BoxFuture<'static, Result<Info, TerminalError>> {
        let (route, session, id) = (Arc::clone(&self.route), session.clone(), id.to_owned());
        Box::pin(async move {
            let client = route.client(&session.machine).await?;
            let request = wire::Create {
                id,
                session: session.id.to_string(),
                size,
            };
            blocking(move || client.create_terminal(&request, appearance))
                .await
                .map(Info::from)
        })
    }

    fn info(
        &self,
        session: &SessionKey,
        id: &str,
    ) -> BoxFuture<'static, Result<Info, TerminalError>> {
        let (route, session, id) = (Arc::clone(&self.route), session.clone(), id.to_owned());
        Box::pin(async move {
            let client = route.client(&session.machine).await?;
            blocking(move || client.terminal_info(&id))
                .await
                .map(Info::from)
        })
    }

    fn attach(
        &self,
        session: &SessionKey,
        id: &str,
        appearance: Appearance,
    ) -> BoxFuture<'static, Result<Attachment, TerminalError>> {
        let (route, session, id) = (Arc::clone(&self.route), session.clone(), id.to_owned());
        Box::pin(async move {
            let client = route.client(&session.machine).await?;
            let connection = blocking(move || client.attach_terminal(&id, appearance)).await?;
            Ok(Attachment {
                input: Arc::new(Sink(connection.input.clone())),
                frames: connection.frames.clone(),
                guard: Box::new(connection),
            })
        })
    }

    fn close(
        &self,
        session: &SessionKey,
        id: &str,
    ) -> BoxFuture<'static, Result<(), TerminalError>> {
        let (route, session, id) = (Arc::clone(&self.route), session.clone(), id.to_owned());
        Box::pin(async move {
            let client = route.client(&session.machine).await?;
            blocking(move || client.close_terminal(&id)).await
        })
    }
}
