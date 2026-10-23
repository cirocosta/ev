//! Cached discovery of compatible ev peers over a same-owner Tailscale network.

use crate::Error;
use crate::http::{self, Endpoint};
use crate::tailnet::{Daemon, Machine};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr, TcpListener};
use std::sync::{Arc, Mutex};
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
    at: Option<Instant>,
    servers: Vec<Server>,
    last: HashMap<String, String>,
}

pub struct Discovery {
    daemon: Arc<Daemon>,
    cache: Mutex<Cache>,
}

impl Discovery {
    pub fn new(daemon: Arc<Daemon>) -> Self {
        Self {
            daemon,
            cache: Mutex::new(Cache::default()),
        }
    }

    pub fn list(&self, refresh: bool) -> Result<Vec<Server>, Error> {
        // one owner covers a refresh so simultaneous clients share its probes.
        let mut cache = self
            .cache
            .lock()
            .map_err(|_| Error("discovery lock poisoned".into()))?;
        if !refresh
            && cache
                .at
                .is_some_and(|at| at.elapsed() < Duration::from_secs(5))
        {
            return Ok(cache.servers.clone());
        }
        let machines = self.daemon.machines()?;
        let servers = std::thread::scope(|scope| {
            let tasks: Vec<_> = machines
                .into_iter()
                .map(|machine| {
                    let last = cache.last.get(&machine.name).cloned();
                    scope.spawn(move || discover_machine(&machine, last.as_deref()))
                })
                .collect();
            tasks
                .into_iter()
                .map(|task| {
                    task.join()
                        .map_err(|_| Error("discovery worker panicked".into()))
                })
                .collect::<Result<Vec<_>, _>>()
        })?;
        let mut servers = servers;
        servers.sort_by(|a, b| b.self_.cmp(&a.self_).then_with(|| a.name.cmp(&b.name)));
        for server in &servers {
            if !server.url.is_empty() {
                cache.last.insert(server.name.clone(), server.url.clone());
            }
        }
        cache.at = Some(Instant::now());
        cache.servers.clone_from(&servers);
        Ok(servers)
    }
}

fn discover_machine(machine: &Machine, last: Option<&str>) -> Server {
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
    if let Some(last) = last
        && let Some(address) = last.strip_prefix("http://")
        && let Ok(info) = probe_tcp(address, Duration::from_millis(800))
    {
        server.url = last.into();
        server.answered(&info);
        return server;
    }
    let remaining = Duration::from_millis(800).saturating_sub(started.elapsed());
    if remaining.is_zero() {
        return server;
    }
    let answers = std::thread::scope(|scope| {
        let tasks: Vec<_> = PORTS
            .iter()
            .map(|port| {
                scope.spawn(move || {
                    let address = SocketAddr::new(ip, *port).to_string();
                    let url = format!("http://{address}");
                    if Some(url.as_str()) == last {
                        return None;
                    }
                    probe_tcp(&address, remaining).ok().map(|info| (url, info))
                })
            })
            .collect();
        tasks
            .into_iter()
            .filter_map(|task| task.join().ok().flatten())
            .collect::<Vec<_>>()
    });
    if let Some((url, info)) = answers.into_iter().next() {
        server.url = url;
        server.answered(&info);
    }
    server
}

fn probe_tcp(address: &str, timeout: Duration) -> Result<Value, Error> {
    let (status, bytes) = http::get(
        &Endpoint::Tcp(address.into()),
        "/v1/info",
        None,
        1 << 20,
        timeout,
    )?;
    if status != 200 {
        return Err(Error("peer did not admit this machine".into()));
    }
    let info: Value = serde_json::from_slice(&bytes)?;
    if info.get("api").and_then(Value::as_u64) != Some(7) {
        return Err(Error("peer uses incompatible API".into()));
    }
    Ok(info)
}

/// An owner-bound listener. Explicit TCP listeners must use bearer admission;
/// only this listener may admit peers based on the Tailscale owner check.
pub struct Listener {
    pub listener: TcpListener,
    pub name: String,
    pub admission: Admission,
}

impl Listener {
    pub fn bind(daemon: Arc<Daemon>) -> Result<Self, Error> {
        let machine = daemon
            .machines()?
            .into_iter()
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
                        name: machine.name,
                        admission: Admission {
                            daemon,
                            owner: machine.user,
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

pub struct Admission {
    daemon: Arc<Daemon>,
    owner: i64,
    seen: Mutex<HashMap<IpAddr, Instant>>,
}

impl Admission {
    pub fn check(&self, remote: SocketAddr) -> Result<(), Error> {
        {
            let seen = self
                .seen
                .lock()
                .map_err(|_| Error("owner cache lock poisoned".into()))?;
            if seen
                .get(&remote.ip())
                .is_some_and(|at| at.elapsed() < Duration::from_secs(60))
            {
                return Ok(());
            }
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

#[cfg(test)]
mod tests {
    use super::*;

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
