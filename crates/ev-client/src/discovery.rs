//! Finding servers: the local socket and its machines.

use std::path::PathBuf;

use crate::{Client, Endpoint, Error, Host, Info, Machine};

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
        if machine.url.is_empty() && !machine.diagnostic.is_empty() {
            return Err(Error::Invalid(format!(
                "{}: {}",
                machine.name, machine.diagnostic
            )));
        }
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
    check_api(&info)?;
    let machines = discovery_machines(local, fresh)?;
    Ok(servers_from(local, info, machines))
}

/// Fails when the local server speaks another API than this client.
pub(crate) fn check_api(info: &Info) -> Result<(), Error> {
    if info.api != ev_protocol::API {
        return Err(crate::api_mismatch(info.api.into(), &info.build));
    }
    Ok(())
}

/// The servers that `info` and `machines`, both from `local`, describe:
/// the local one first.
pub(crate) fn servers_from(local: &Client, info: Info, machines: Vec<Machine>) -> Vec<Server> {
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
        servers.insert(
            0,
            Server {
                machine: if info.name.is_empty() {
                    "local".into()
                } else {
                    info.name
                },
                client: local.clone(),
                local: true,
                host: info.host,
                build: info.build,
            },
        );
    }
    servers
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
