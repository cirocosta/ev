//! DNS-SD for the explicit, token-authenticated TCP listener.

use std::io;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use mdns_sd::{IfKind, IfPredicate, ServiceDaemon, ServiceInfo};
use tokio::net::TcpListener;

const SERVICE_TYPE: &str = "_ev._tcp.local.";
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(1);

pub(crate) fn eligible(address: Option<SocketAddr>) -> bool {
    address.is_some_and(|address| !address.ip().to_canonical().is_loopback())
}

fn txt_records(hostname: &str) -> [(&'static str, String); 3] {
    [
        ("v", ev_protocol::API.to_string()),
        (
            "name",
            hostname.split('.').next().unwrap_or_default().into(),
        ),
        ("token", "required".into()),
    ]
}

fn srv_target(name: &str, port: u16) -> String {
    // leave room for mdns-sd's conflict suffix without truncating the TXT name.
    let short = &name[..name.floor_char_boundary(45)];
    let label: String = short
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() { ch } else { '-' })
        .collect();
    // use our own SRV target so goodbye records don't withdraw the system hostname.
    format!("ev-{label}-{port}.local.")
}

fn interface_matches(
    address: SocketAddr,
    dual_stack: bool,
    ip: IpAddr,
    index: Option<u32>,
) -> bool {
    let bound_ip = address.ip().to_canonical();
    if ip.is_loopback() {
        return false;
    }
    if bound_ip.is_unspecified() {
        return dual_stack || bound_ip.is_ipv4() == ip.is_ipv4();
    }
    ip == bound_ip
        && match address {
            SocketAddr::V6(address) if address.scope_id() != 0 => index == Some(address.scope_id()),
            _ => true,
        }
}

pub(crate) struct Advertisement(Option<ServiceDaemon>);

impl Advertisement {
    pub(crate) fn start(listener: &TcpListener) -> io::Result<Self> {
        let address = listener.local_addr()?;
        let ip = address.ip().to_canonical();
        let hostname = rustix::system::uname();
        let txt = txt_records(&hostname.nodename().to_string_lossy());
        let name = &txt[1].1;
        let port = address.port();
        let mut service = ServiceInfo::new(
            SERVICE_TYPE,
            name,
            &srv_target(name, port),
            if ip.is_unspecified() {
                String::new()
            } else {
                ip.to_string()
            },
            port,
            &txt[..],
        )
        .map_err(io::Error::other)?;
        if ip.is_unspecified() {
            service = service.enable_addr_auto();
        }
        let dual_stack = ip.is_ipv6()
            && ip.is_unspecified()
            && !socket2::SockRef::from(listener).only_v6().unwrap_or(true);
        let daemon = ServiceDaemon::new().map_err(io::Error::other)?;
        let advertisement = Self(Some(daemon.clone()));
        // filter the daemon, not just its address records: two links can share a subnet.
        daemon
            .disable_interface(IfKind::Predicate(IfPredicate::new(move |interface| {
                interface.is_loopback()
                    || !interface_matches(address, dual_stack, interface.ip(), interface.index)
            })))
            .map_err(io::Error::other)?;
        daemon.register(service).map_err(io::Error::other)?;
        Ok(advertisement)
    }

    pub(crate) async fn stop(mut self) {
        if let Some(daemon) = self.0.take()
            && let Ok(status) = daemon.shutdown()
        {
            // shutdown sends goodbye records for every service on this daemon.
            let _ = tokio::time::timeout(SHUTDOWN_TIMEOUT, status.recv_async()).await;
        }
    }
}

impl Drop for Advertisement {
    fn drop(&mut self) {
        // also stop if startup fails or the server future is dropped.
        if let Some(daemon) = &self.0 {
            let _ = daemon.shutdown();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use mdns_sd::ServiceEvent;

    use super::*;

    #[test]
    fn txt_uses_api_and_first_hostname_label_without_secrets() {
        assert_eq!(
            txt_records("workstation.example.net"),
            [
                ("v", ev_protocol::API.to_string()),
                ("name", "workstation".into()),
                ("token", "required".into()),
            ]
        );
    }

    #[test]
    fn socket_only_and_loopback_listeners_are_not_eligible() {
        assert!(!eligible(None));
        for address in ["127.0.0.1:7448", "[::1]:7448", "[::ffff:127.0.0.1]:7448"] {
            assert!(!eligible(Some(address.parse().unwrap())), "{address}");
        }
        for address in ["0.0.0.0:7448", "[::]:7448", "192.0.2.1:7448"] {
            assert!(eligible(Some(address.parse().unwrap())), "{address}");
        }
    }

    #[test]
    fn srv_target_fits_without_shortening_txt_hostname() {
        let name = "é".repeat(31);
        let target = srv_target(&name, u16::MAX);
        assert!(target.split('.').next().unwrap().len() <= 56);
        assert_eq!(txt_records(&name)[1].1, name);
    }

    #[test]
    fn specific_bind_excludes_other_addresses_and_ipv6_scopes() {
        let address = "192.0.2.1:7448".parse().unwrap();
        assert!(interface_matches(
            address,
            false,
            "192.0.2.1".parse().unwrap(),
            Some(2)
        ));
        assert!(!interface_matches(
            address,
            false,
            "192.0.2.2".parse().unwrap(),
            Some(3)
        ));
        let address = "[fe80::abcd%2]:7448".parse().unwrap();
        let ip = "fe80::abcd".parse().unwrap();
        assert!(interface_matches(address, false, ip, Some(2)));
        assert!(!interface_matches(address, false, ip, Some(3)));
    }

    #[tokio::test]
    #[ignore = "requires a non-loopback interface that supports multicast"]
    async fn mdns_serve_advertises_bound_port_and_sends_goodbye() {
        let root = tempfile::tempdir().unwrap();
        let mut config = crate::Config::new(
            root.path().join("state"),
            root.path().join("home"),
            root.path().into(),
        );
        config.tailscale = Some(false);
        config.listen = Some("0.0.0.0:0".parse().unwrap());
        let socket = config.state_dir.join("ev.sock");
        let browser = Advertisement(Some(ServiceDaemon::new().unwrap()));
        let events = browser.0.as_ref().unwrap().browse(SERVICE_TYPE).unwrap();
        let server = tokio::spawn(crate::run_until(config, std::future::pending()));
        let (client, port) = tokio::task::spawn_blocking(move || {
            let client = ev_client::Client::new(ev_client::Endpoint::Socket(socket), "mdns-test");
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                if let Ok(Some(target)) = client.local_pairing_for_override() {
                    let (_, port) = target.address.rsplit_once(':').unwrap();
                    break (client, port.parse::<u16>().unwrap());
                }
                assert!(
                    Instant::now() < deadline,
                    "ev did not expose its bound port"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        })
        .await
        .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        let fullname = loop {
            let event = events.recv_deadline(deadline).expect("resolve ev service");
            if let ServiceEvent::ServiceResolved(info) = event
                && info.get_port() == port
            {
                let host = rustix::system::uname();
                let txt = txt_records(&host.nodename().to_string_lossy());
                assert_eq!(info.get_properties().len(), txt.len());
                assert_eq!(info.get_fullname(), format!("{}.{SERVICE_TYPE}", txt[1].1));
                for (key, value) in txt {
                    assert_eq!(info.get_property_val_str(key), Some(value.as_str()));
                }
                assert!(!info.get_addresses().is_empty());
                assert!(
                    info.get_addresses()
                        .iter()
                        .all(|ip| ip.is_ipv4() && !ip.is_loopback())
                );
                break info.get_fullname().to_owned();
            }
        };
        tokio::task::spawn_blocking(move || client.shutdown())
            .await
            .unwrap()
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let event = events.recv_deadline(deadline).expect("remove ev service");
            if let ServiceEvent::ServiceRemoved(_, name) = event
                && name == fullname
            {
                break;
            }
        }
        browser.stop().await;
    }
}
