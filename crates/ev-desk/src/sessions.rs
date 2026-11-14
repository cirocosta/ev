//! The `sessions` command: list the sessions of every machine, no window.
//!
//! The [`Directory`] and [`Machine`] traits are the seam between this
//! module and the network: [`LocalDirectory`] implements them over
//! `ev-client` (blocking is fine on a CLI path), and tests implement them
//! with a fixed listing.
//!
//! Output, one line per session, as the old viewer printed it:
//!
//! ```text
//! mac                0123456789ab  idle      11-13 21:26  /work/ev  Fix the parser  child of 89abcdef012
//! lab                unreachable: connection refused
//! ```
//!
//! The columns are the machine (padded to 18), the first 12 characters of
//! the id, the status (padded to 8), the update time in the local zone
//! (`%m-%d %H:%M`), the working directory, the title, and for a subagent
//! `  child of ` and its parent's short id. A machine whose list fails
//! prints `unreachable: WHY` instead of sessions.

use std::fmt::Write as _;
use std::ops::ControlFlow;
use std::time::Duration;

use chrono::{DateTime, FixedOffset, Local};
use ev_client::{Client, Endpoint, Signal};

/// One session, as a listing line needs it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Summary {
    /// The full session id.
    pub id: String,
    /// The server's status word.
    pub status: String,
    /// When the session last changed.
    pub updated: DateTime<FixedOffset>,
    /// The working directory.
    pub cwd: String,
    /// The title to show, possibly empty.
    pub title: String,
    /// The id of the session that started this one, for a subagent.
    pub parent: Option<String>,
}

/// One ev server.
pub trait Machine {
    /// The machine's name.
    fn name(&self) -> &str;

    /// Its sessions.
    fn list(&self) -> Result<Vec<Summary>, String>;

    /// Delivers the signals of a session from its start until `handle`
    /// breaks, the connection is lost for good, or `within` has passed.
    fn follow(
        &self,
        session: &str,
        within: Duration,
        handle: &mut dyn FnMut(Signal) -> ControlFlow<()>,
    ) -> Result<(), String>;
}

/// The servers there are.
pub trait Directory {
    /// Every machine, the local one first.
    fn machines(&self) -> Result<Vec<Box<dyn Machine>>, String>;
}

/// The first 12 characters of an id, as `ev` shows them.
pub fn short(id: &str) -> &str {
    id.char_indices().nth(12).map_or(id, |(at, _)| &id[..at])
}

/// The listing of every machine as text; `time` formats an update time.
pub fn render(
    directory: &dyn Directory,
    time: &dyn Fn(DateTime<FixedOffset>) -> String,
) -> Result<String, String> {
    let mut out = String::new();
    for machine in directory.machines()? {
        match machine.list() {
            Ok(sessions) => {
                for session in sessions {
                    let parent = session
                        .parent
                        .as_deref()
                        .map(|parent| format!("  child of {}", short(parent)));
                    let _ = writeln!(
                        out,
                        "{:<18} {}  {:<8} {}  {}  {}{}",
                        machine.name(),
                        short(&session.id),
                        session.status,
                        time(session.updated),
                        session.cwd,
                        session.title,
                        parent.unwrap_or_default(),
                    );
                }
            }
            Err(error) => {
                let _ = writeln!(out, "{:<18} unreachable: {error}", machine.name());
            }
        }
    }
    Ok(out)
}

/// The local zone's `%m-%d %H:%M`.
pub fn local_time(time: DateTime<FixedOffset>) -> String {
    time.with_timezone(&Local).format("%m-%d %H:%M").to_string()
}

/// The machine and id of the one session whose id starts with `prefix`,
/// looking at every machine that answers.
pub fn find<'a>(
    machines: &'a [Box<dyn Machine>],
    prefix: &str,
) -> Result<(&'a dyn Machine, String), String> {
    let mut found = Vec::new();
    for machine in machines {
        // a machine that does not list is not where the session is.
        let Ok(sessions) = machine.list() else {
            continue;
        };
        for session in sessions.into_iter().filter(|s| s.id.starts_with(prefix)) {
            found.push((machine.as_ref(), session.id));
        }
    }
    match found.len() {
        0 => Err(format!("no session {prefix:?} on any machine")),
        1 => Ok(found.swap_remove(0)),
        count => Err(format!(
            "{prefix:?} matches {count} sessions; give more of the id"
        )),
    }
}

/// The servers `ev-client` finds from the local server's socket.
pub struct LocalDirectory {
    client: Client,
    socket: std::path::PathBuf,
}

impl LocalDirectory {
    /// The directory reached through the server socket at `socket`.
    pub fn new(socket: std::path::PathBuf) -> Self {
        Self {
            client: Client::new(
                Endpoint::Socket(socket.clone()),
                ev_client::new_client_id("ev-desk"),
            ),
            socket,
        }
    }
}

struct Server(ev_client::Server);

impl Directory for LocalDirectory {
    fn machines(&self) -> Result<Vec<Box<dyn Machine>>, String> {
        let servers = ev_client::discover(&self.client).map_err(|error| {
            format!(
                "local ev server: cannot reach {}: {error}; start it with `ev serve`",
                self.socket.display()
            )
        })?;
        Ok(servers
            .into_iter()
            .map(|server| Box::new(Server(server)) as Box<dyn Machine>)
            .collect())
    }
}

impl Machine for Server {
    fn name(&self) -> &str {
        &self.0.machine
    }

    fn list(&self) -> Result<Vec<Summary>, String> {
        let infos = self.0.client.list().map_err(|error| error.to_string())?;
        Ok(infos
            .iter()
            .map(|info| Summary {
                id: info.id.clone(),
                status: info.status.clone(),
                updated: info.updated,
                cwd: info.cwd.clone(),
                title: info.display_title().to_owned(),
                parent: info.parent.as_ref().map(|parent| parent.session.clone()),
            })
            .collect())
    }

    fn follow(
        &self,
        session: &str,
        within: Duration,
        handle: &mut dyn FnMut(Signal) -> ControlFlow<()>,
    ) -> Result<(), String> {
        // a watchdog ends a follow that the server leaves hanging.
        let stop = ev_client::Stop::new();
        let (done, waiting) = std::sync::mpsc::channel::<()>();
        let watchdog = {
            let stop = stop.clone();
            std::thread::spawn(move || {
                if waiting.recv_timeout(within).is_err() {
                    stop.stop();
                }
            })
        };
        let result = self.0.client.follow_until(session, 0, &stop, handle);
        drop(done);
        let _ = watchdog.join();
        result.map_err(|error| error.to_string())
    }
}

#[cfg(test)]
mod tests;
