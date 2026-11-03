//! Finding servers: the local socket, its machines, and the ids a client
//! presents to them.

use std::io::Read;
use std::path::PathBuf;

use crate::{Client, Endpoint, Error, Host, Machine};

/// The local socket: `$EV_STATE/ev.sock`, by default
/// `~/.local/state/ev/ev.sock`.
pub fn default_socket() -> PathBuf {
    if let Some(state) = std::env::var_os("EV_STATE").filter(|s| !s.is_empty()) {
        return PathBuf::from(state).join("ev.sock");
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    home.join(".local/state/ev/ev.sock")
}

const HEX: &[u8; 16] = b"0123456789abcdef";

/// A new input id: 32 lowercase hex characters, as the server requires.
pub fn new_input_id() -> String {
    let mut bytes = [0u8; 16];
    let read = std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut bytes));
    if read.is_err() {
        // no randomness: time and process still make a collision unlikely.
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        bytes = (nanos ^ u128::from(std::process::id()) << 96).to_le_bytes();
    }
    bytes
        .iter()
        .flat_map(|b| [HEX[usize::from(b >> 4)], HEX[usize::from(b & 15)]])
        .map(char::from)
        .collect()
}

/// A client id for this process, so the server can tell viewers apart.
pub fn new_client_id() -> String {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!("ev-view-{:x}-{nanos:x}", std::process::id())
}

/// An ev server on a machine of the tailnet, or the local one.
#[derive(Debug, Clone)]
pub struct Server {
    pub machine: String,
    pub client: Client,
    /// Whether this is the local server, reached through the socket.
    pub local: bool,
    pub host: Option<Host>,
    /// The build of its ev server; empty when unknown.
    pub build: String,
}

/// A client of a listed machine's server: its URL, or the absolute
/// socket of an `ssh:` worker, which has no URL.
pub fn machine_client(machine: &Machine, id: impl Into<String>) -> Result<Client, Error> {
    if machine.unix.is_empty() {
        return Client::from_url(&machine.url, id);
    }
    if !machine.name.starts_with("ssh:")
        || !machine.url.is_empty()
        || !std::path::Path::new(&machine.unix).is_absolute()
    {
        return Err(Error::Invalid("invalid SSH worker endpoint".into()));
    }
    Ok(Client::new(
        Endpoint::Socket(PathBuf::from(&machine.unix)),
        id,
    ))
}

/// The local server and every tailnet machine that runs one. The local
/// server answers for the tailnet; without one, or when the tailnet
/// cannot be listed, it is the only server. The viewer never starts a
/// server.
pub fn discover(local: &Client) -> Result<Vec<Server>, Error> {
    discover_with(local, false)
}

/// Discover servers without reusing the local server's discovery cache.
/// Unlike periodic discovery, report discovery failures to the caller.
/// A local server without a tailnet still returns only itself.
pub fn discover_fresh(local: &Client) -> Result<Vec<Server>, Error> {
    discover_with(local, true)
}

fn discover_with(local: &Client, fresh: bool) -> Result<Vec<Server>, Error> {
    let info = local.info()?;
    if info.api != ev_protocol::API {
        return Err(Error::Invalid(format!(
            "the local ev server speaks API {}, and this client speaks API {}; update one of them",
            info.api,
            ev_protocol::API
        )));
    }
    let only_local = || Server {
        machine: if info.name.is_empty() {
            "local".into()
        } else {
            info.name.clone()
        },
        client: local.clone(),
        local: true,
        host: info.host.clone(),
        build: info.build.clone(),
    };
    // a tailnet that fails to list must not hide the local sessions.
    let machines = discovery_machines(local, fresh)?;
    let mut servers = Vec::new();
    for m in machines {
        if m.this {
            servers.insert(
                0,
                Server {
                    machine: m.name,
                    client: local.clone(),
                    local: true,
                    host: m.host,
                    build: m.build,
                },
            );
        } else if let Ok(client) = machine_client(&m, local.id.clone()) {
            // a machine without a server, or with an address this client
            // cannot use, is left out.
            servers.push(Server {
                machine: m.name,
                client,
                local: false,
                host: m.host,
                build: m.build,
            });
        }
    }
    if !servers.iter().any(|s| s.local) {
        servers.insert(0, only_local());
    }
    Ok(servers)
}

// periodic discovery keeps local sessions visible when the tailnet fails.
fn discovery_machines(local: &Client, fresh: bool) -> Result<Vec<Machine>, Error> {
    if !fresh {
        return Ok(local.machines().unwrap_or_default());
    }
    match local.refresh_machines() {
        Err(error) if error.code() == Some("not_found") => Ok(Vec::new()),
        result => result,
    }
}
