//! Lazy access to Tailscale's local API and same-owner caller admission.

use crate::Error;
use crate::http::{self, Endpoint};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::net::IpAddr;
use std::os::unix::fs::FileTypeExt as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Machine {
    pub name: String,
    pub dns: String,
    pub os: String,
    pub addrs: Vec<IpAddr>,
    pub online: bool,
    /// The user ID Tailscale reports, which a tagged device has too.
    pub user: i64,
    pub tagged: bool,
    #[serde(rename = "self")]
    pub self_: bool,
}

impl Machine {
    /// The user who owns the device, or 0 if none does. A tagged device
    /// belongs to its tags, not to a user, whatever ID it has: Headscale
    /// gives every tagged device the same one.
    pub fn owner(&self) -> i64 {
        if self.tagged { 0 } else { self.user }
    }

    pub fn addr(&self) -> Option<IpAddr> {
        self.addrs
            .iter()
            .find(|address| address.is_ipv4())
            .or_else(|| self.addrs.first())
            .copied()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    /// The device's owner, or 0 if no user owns it.
    pub user: i64,
    pub machine: String,
}

#[derive(Clone)]
struct Connection {
    endpoint: Endpoint,
    authorization: Option<String>,
}

/// The daemon endpoint is discovered at first use, never on construction.
#[derive(Default)]
pub struct Daemon {
    connection: Option<Connection>,
}

impl Daemon {
    pub fn new() -> Self {
        Self::default()
    }

    /// An explicit socket is useful for an embedded daemon or a fixture.
    pub fn at_socket(path: PathBuf) -> Self {
        Self {
            connection: Some(Connection {
                endpoint: Endpoint::Unix(path),
                authorization: None,
            }),
        }
    }

    fn connection(&self) -> Result<Connection, Error> {
        self.resolve_connection(discover)
    }

    fn resolve_connection(
        &self,
        discover: impl FnOnce() -> Result<Connection, Error>,
    ) -> Result<Connection, Error> {
        // endpoint discovery is lazy but not permanent: the daemon may start
        // later or rotate its macOS LocalAPI port and token after a restart.
        self.connection.clone().map_or_else(discover, Ok)
    }

    fn get<T: serde::de::DeserializeOwned>(&self, path: &str) -> Result<T, Error> {
        let connection = self.connection()?;
        let (status, bytes) = http::get(
            &connection.endpoint,
            path,
            connection.authorization.as_deref(),
            8 << 20,
            Duration::from_secs(5),
        )
        .map_err(|e| Error(format!("tailscale is not running here: {e}")))?;
        if status != 200 {
            return Err(Error(format!(
                "tailscale {path}: {}",
                String::from_utf8_lossy(&bytes).trim()
            )));
        }
        Ok(serde_json::from_slice(&bytes)?)
    }

    pub fn machines(&self) -> Result<Vec<Machine>, Error> {
        #[derive(Deserialize)]
        struct Status {
            #[serde(rename = "Self")]
            self_: Option<Node>,
            #[serde(rename = "Peer", default)]
            peers: BTreeMap<String, Node>,
        }
        let status: Status = self.get("/localapi/v0/status")?;
        let mut self_ = status
            .self_
            .ok_or_else(|| Error("tailscale reported no status for this machine".into()))?
            .machine();
        self_.self_ = true;
        self_.online = true;
        let mut machines = vec![self_];
        machines.extend(status.peers.into_values().map(Node::machine));
        Ok(machines)
    }

    pub fn who_is(&self, remote: &str) -> Result<Caller, Error> {
        #[derive(Deserialize)]
        struct Profile {
            #[serde(rename = "ID")]
            id: i64,
        }
        #[derive(Deserialize)]
        struct Who {
            #[serde(rename = "Node")]
            node: Option<Node>,
            #[serde(rename = "UserProfile")]
            profile: Option<Profile>,
        }
        let who: Who = self.get(&format!("/localapi/v0/whois?addr={}", escape_query(remote)))?;
        let machine = who
            .node
            .ok_or_else(|| Error(format!("tailscale does not know {remote}")))?
            .machine();
        let user = who.profile.map_or(0, |profile| profile.id);
        Ok(Caller {
            user: if machine.tagged { 0 } else { user },
            machine: machine.name,
        })
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Node {
    #[serde(rename = "DNSName")]
    dns_name: String,
    #[serde(rename = "Name")]
    name: String,
    #[serde(rename = "OS")]
    os: String,
    #[serde(rename = "TailscaleIPs")]
    ips: Vec<IpAddr>,
    #[serde(rename = "Addresses")]
    addresses: Vec<String>,
    #[serde(rename = "Online")]
    online: Option<bool>,
    #[serde(rename = "UserID")]
    user_id: i64,
    #[serde(rename = "User")]
    user: i64,
    #[serde(rename = "Tags")]
    tags: Option<Vec<String>>,
}

impl Node {
    fn machine(self) -> Machine {
        let dns = format!("{}{}", self.dns_name, self.name)
            .trim_end_matches('.')
            .to_owned();
        let mut addrs = self.ips;
        addrs.extend(self.addresses.iter().filter_map(|prefix| {
            prefix
                .split('/')
                .next()
                .and_then(|address| address.parse::<IpAddr>().ok())
        }));
        Machine {
            name: dns.split('.').next().unwrap_or("").to_owned(),
            dns,
            os: self.os,
            addrs,
            online: self.online.unwrap_or(false),
            user: self.user_id + self.user,
            tagged: self.tags.is_some_and(|tags| !tags.is_empty()),
            self_: false,
        }
    }
}

fn escape_query(input: &str) -> String {
    let mut output = String::new();
    for byte in input.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            output.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            let _ = write!(output, "%{byte:02X}");
        }
    }
    output
}

fn discover() -> Result<Connection, Error> {
    if let Some((port, token)) = mac_credentials() {
        return Ok(Connection {
            endpoint: Endpoint::Tcp(format!("127.0.0.1:{port}")),
            authorization: Some(format!(
                "Basic {}",
                base64::engine::general_purpose::STANDARD.encode(format!(":{token}"))
            )),
        });
    }
    for path in [
        "/var/run/tailscale/tailscaled.sock",
        "/run/tailscale/tailscaled.sock",
        "/var/run/tailscaled.socket",
    ] {
        if std::fs::metadata(path).is_ok_and(|metadata| metadata.file_type().is_socket()) {
            return Ok(Connection {
                endpoint: Endpoint::Unix(path.into()),
                authorization: None,
            });
        }
    }
    Err(Error("tailscale is not running here".into()))
}

fn mac_credentials() -> Option<(u16, String)> {
    if !cfg!(target_os = "macos") {
        return None;
    }
    let home = std::env::var_os("HOME")?;
    let base = Path::new(&home).join("Library/Group Containers");
    if let Ok(entries) = std::fs::read_dir(base) {
        for entry in entries.flatten().take(1024) {
            if !entry
                .file_name()
                .to_string_lossy()
                .ends_with(".group.io.tailscale.ipn.macos")
            {
                continue;
            }
            let Ok(files) = std::fs::read_dir(entry.path()) else {
                continue;
            };
            for file in files.flatten().take(1024) {
                let name = file.file_name();
                let name = name.to_string_lossy();
                let Some(rest) = name.strip_prefix("sameuserproof-") else {
                    continue;
                };
                let Some((port, token)) = rest.split_once('-') else {
                    continue;
                };
                if let Ok(port) = port.parse::<u16>()
                    && port != 0
                    && !token.is_empty()
                {
                    return Some((port, token.into()));
                }
            }
        }
    }
    let port = std::fs::read_link("/Library/Tailscale/ipnport").ok()?;
    let port: u16 = port.to_str()?.parse().ok()?;
    let token = std::fs::read_to_string(format!("/Library/Tailscale/sameuserproof-{port}"))
        .ok()?
        .trim()
        .to_owned();
    (!token.is_empty()).then_some((port, token))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daemon_discovery_retries_failures_and_refreshes_rotated_credentials() {
        let daemon = Daemon::new();
        assert!(
            daemon
                .resolve_connection(|| Err(Error("daemon stopped".into())))
                .is_err()
        );
        for token in ["first-port-token", "rotated-port-token"] {
            let connection = daemon
                .resolve_connection(|| {
                    Ok(Connection {
                        endpoint: Endpoint::Tcp("127.0.0.1:12345".into()),
                        authorization: Some(token.into()),
                    })
                })
                .unwrap();
            assert_eq!(connection.authorization.as_deref(), Some(token));
        }
        let fixed = Daemon::at_socket(PathBuf::from("/fixture/socket"));
        assert!(
            fixed
                .resolve_connection(|| panic!(
                    "explicit socket must not discover a personal daemon"
                ))
                .is_ok()
        );
    }

    #[test]
    fn status_and_whois_node_fields_have_same_identity() {
        let status: Node = serde_json::from_str(
            r#"{"DNSName":"mac.tail1.ts.net.","OS":"macOS","TailscaleIPs":["fd7a::1","100.1.2.3"],"Online":true,"UserID":7}"#,
        )
        .unwrap();
        let machine = status.machine();
        assert_eq!(machine.name, "mac");
        assert_eq!(machine.dns, "mac.tail1.ts.net");
        assert_eq!(machine.user, 7);
        assert_eq!(machine.addr().unwrap().to_string(), "100.1.2.3");
        let who: Node = serde_json::from_str(
            r#"{"Name":"xps.tail1.ts.net.","User":7,"Addresses":["100.4.5.6/32"],"Online":null}"#,
        )
        .unwrap();
        assert_eq!(who.machine().addr().unwrap().to_string(), "100.4.5.6");
    }
}
