//! Best-effort discovery for phones that cannot enumerate tailnet devices.

use ev_remote::discovery::Admission;
use futures_util::{StreamExt, stream};
use std::future::Future;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Once};
use std::time::Duration;

use socket2::{Domain, Socket, Type};
use tokio::io::AsyncWriteExt as _;
use tokio::net::TcpSocket;
use tokio::sync::watch;
use tokio::time::{self, Instant};

pub(crate) const PORT: u16 = 7447;
const PERIOD: Duration = Duration::from_secs(5);
const REFRESH: Duration = Duration::from_secs(60);
const TIMEOUT: Duration = Duration::from_millis(300);

pub(crate) async fn while_serving(
    serve: impl Future<Output = io::Result<()>>,
    stop: Option<watch::Receiver<bool>>,
    admission: Arc<Admission>,
    name: &str,
    local: SocketAddr,
    port: u16,
    phones: Vec<IpAddr>,
) -> io::Result<()> {
    let Some(stop) = stop else {
        return serve.await;
    };
    tokio::pin!(serve);
    tokio::select! {
        biased;
        () = crate::wait_shutdown(stop) => serve.await,
        result = &mut serve => result,
        never = run(admission, line(name, local), local.ip(), port, phones) => match never {},
    }
}

fn line(name: &str, local: SocketAddr) -> String {
    #[derive(serde::Serialize)]
    struct Announcement<'a> {
        ev: u8,
        name: &'a str,
        address: String,
        version: String,
    }
    let mut line = serde_json::to_string(&Announcement {
        ev: 1,
        name,
        address: format!("http://{local}"),
        version: ev_protocol::API.to_string(),
    })
    .expect("announcement contains only strings and an integer");
    line.push('\n');
    line
}

async fn run(
    admission: Arc<Admission>,
    line: String,
    local: IpAddr,
    port: u16,
    mut phones: Vec<IpAddr>,
) -> ! {
    let mut next_round = Instant::now();
    let mut refresh_at = next_round + REFRESH;
    loop {
        time::sleep_until(next_round).await;
        if Instant::now() >= refresh_at {
            let admission = admission.clone();
            // discard stale addresses if the daemon cannot confirm ownership.
            phones = tokio::task::spawn_blocking(move || admission.online_phones(local))
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default();
            refresh_at = Instant::now() + REFRESH;
        }
        next_round = Instant::now() + PERIOD;
        if phones.is_empty() {
            continue;
        }
        let Some(interface) = interface_for(local) else {
            static MISSING_INTERFACE: Once = Once::new();
            debug_once(
                &MISSING_INTERFACE,
                format_args!("no interface found for {local}"),
            );
            continue;
        };
        stream::iter(phones.iter().copied())
            .for_each_concurrent(32, |ip| {
                knock(SocketAddr::new(ip, port), local, &interface, &line)
            })
            .await;
    }
}

fn interface_for(ip: IpAddr) -> Option<String> {
    nix::ifaddrs::getifaddrs().ok()?.find_map(|entry| {
        let address = entry.address?;
        let matches = match ip {
            IpAddr::V4(ip) => address.as_sockaddr_in().is_some_and(|addr| addr.ip() == ip),
            IpAddr::V6(ip) => address
                .as_sockaddr_in6()
                .is_some_and(|addr| addr.ip() == ip),
        };
        matches.then_some(entry.interface_name)
    })
}

fn debug_once(once: &Once, message: std::fmt::Arguments<'_>) {
    once.call_once(|| {
        if std::env::var("EV_TAILSCALE_DEBUG").is_ok_and(|value| value == "1") {
            eprintln!("ev: debug: tailnet announcements: {message}");
        }
    });
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn bound_socket(local: IpAddr, interface: &str) -> io::Result<TcpSocket> {
    let source = SocketAddr::new(local, 0);
    let socket = Socket::new(Domain::for_address(source), Type::STREAM, None)?;
    // do not let a vanished tailnet route fall back to the default interface.
    bind_interface(&socket, interface, local).inspect_err(|error| {
        static BIND_FAILED: Once = Once::new();
        debug_once(
            &BIND_FAILED,
            format_args!("could not bind to {interface}: {error}"),
        );
    })?;
    // the phone checks that the announcement URL matches the TCP caller.
    socket.bind(&source.into())?;
    socket.set_nonblocking(true)?;
    Ok(TcpSocket::from_std_stream(socket.into()))
}

#[cfg(target_os = "linux")]
fn bind_interface(socket: &Socket, interface: &str, _: IpAddr) -> io::Result<()> {
    socket.bind_device(Some(interface.as_bytes()))
}

#[cfg(target_os = "macos")]
fn bind_interface(socket: &Socket, interface: &str, local: IpAddr) -> io::Result<()> {
    let index = nix::net::if_::if_nametoindex(interface)?;
    let index = std::num::NonZeroU32::new(index)
        .ok_or_else(|| io::Error::other("missing interface index"))?;
    if local.is_ipv4() {
        socket.bind_device_by_index_v4(Some(index))
    } else {
        socket.bind_device_by_index_v6(Some(index))
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn bound_socket(_: IpAddr, _: &str) -> io::Result<TcpSocket> {
    Err(io::ErrorKind::Unsupported.into())
}

async fn knock(phone: SocketAddr, local: IpAddr, interface: &str, line: &str) {
    if let Ok(socket) = bound_socket(local, interface)
        && let Ok(Ok(mut stream)) = time::timeout(TIMEOUT, socket.connect(phone)).await
    {
        let _ = time::timeout(TIMEOUT, stream.write_all(line.as_bytes())).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_remote::{discovery::Listener, tailnet::Daemon};
    use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, BufReader};
    use tokio::net::{TcpListener, UnixListener};

    #[test]
    fn announcement_is_exactly_one_json_line() {
        let local = "[fd7a::1]:7451".parse().unwrap();
        assert_eq!(
            line("study", local),
            format!(
                "{{\"ev\":1,\"name\":\"study\",\"address\":\"http://[fd7a::1]:7451\",\"version\":\"{}\"}}\n",
                ev_protocol::API
            )
        );
    }

    async fn bind_fixture(root: &std::path::Path) -> Listener {
        let path = root.join("tailscale.sock");
        let daemon = UnixListener::bind(&path).unwrap();
        let bind = tokio::task::spawn_blocking(move || {
            Listener::bind(Arc::new(Daemon::at_socket(path))).unwrap()
        });
        let (request, _) = daemon.accept().await.unwrap();
        let mut request = BufReader::new(request);
        let mut header = String::new();
        request.read_line(&mut header).await.unwrap();
        assert!(header.starts_with("GET /localapi/v0/status "));
        while header != "\r\n" {
            header.clear();
            assert_ne!(request.read_line(&mut header).await.unwrap(), 0);
        }
        let body = r#"{"Self":{"DNSName":"study.example.","UserID":42,"TailscaleIPs":["127.0.0.1"]},"Peer":{"phone":{"OS":"iOS","Online":true,"UserID":42,"TailscaleIPs":["127.0.0.1"]}}}"#;
        request
            .get_mut()
            .write_all(
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
                .as_bytes(),
            )
            .await
            .unwrap();
        drop(request);
        bind.await.unwrap()
    }

    #[tokio::test]
    async fn a_phone_listener_receives_the_line_and_eof() {
        let root = tempfile::tempdir().unwrap();
        let tailnet = bind_fixture(root.path()).await;
        let local = tailnet.listener.local_addr().unwrap();
        let phone = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = phone.local_addr().unwrap().port();
        let (_stop, stopped) = watch::channel(false);
        let worker = while_serving(
            std::future::pending(),
            Some(stopped),
            Arc::new(tailnet.admission),
            &tailnet.name,
            local,
            port,
            tailnet.online_phones,
        );
        let received = async {
            let first = receive(&phone).await;
            let first_at = Instant::now();
            let second = receive(&phone).await;
            // measure the loopback cadence; allow for the first connect and delivery.
            assert!(first_at.elapsed() >= Duration::from_millis(4700));
            assert_eq!(first, second);
            second
        };
        tokio::select! {
            _ = worker => panic!("announcements stopped before delivery"),
            body = time::timeout(Duration::from_secs(8), received) => {
                assert_eq!(body.unwrap(), line("study", local));
            }
        }
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn knock_uses_the_advertised_ip_as_its_source() {
        let phone = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let target = phone.local_addr().unwrap();
        let source = "127.0.0.2".parse().unwrap();
        let interface = interface_for(target.ip()).unwrap();
        let sent = line("study", SocketAddr::new(source, 7448));
        knock(target, source, &interface, &sent).await;
        let (mut socket, caller) = time::timeout(Duration::from_secs(2), phone.accept())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(caller.ip(), source);
        let mut received = String::new();
        socket.read_to_string(&mut received).await.unwrap();
        assert_eq!(received, sent);
    }

    async fn receive(phone: &TcpListener) -> String {
        let (mut stream, _) = phone.accept().await.unwrap();
        let mut body = String::new();
        stream.read_to_string(&mut body).await.unwrap();
        body
    }

    /// A server without a TCP listener, which mDNS needs.
    fn network(tailnet: bool, announce: bool) -> crate::Network {
        crate::Network {
            tailnet,
            announce,
            mdns: false,
        }
    }

    #[tokio::test]
    async fn disabled_setting_sends_nothing() {
        let root = tempfile::tempdir().unwrap();
        let tailnet = bind_fixture(root.path()).await;
        let local = tailnet.listener.local_addr().unwrap();
        let phone = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = phone.local_addr().unwrap().port();
        let mut config = crate::Config::new(
            root.path().join("state"),
            root.path().into(),
            root.path().into(),
        );
        assert_eq!(crate::network_settings(&config), network(true, true));
        std::fs::write(
            root.path().join("settings.json"),
            r#"{"tailscale_announce":false}"#,
        )
        .unwrap();
        let disabled = crate::network_settings(&config);
        assert_eq!(disabled, network(true, false));
        config.tailscale_announce = Some(true);
        assert_eq!(crate::network_settings(&config), network(true, true));
        config.tailscale = Some(false);
        assert_eq!(crate::network_settings(&config), network(false, false));
        let (_stop, stopped) = watch::channel(false);
        while_serving(
            async {
                assert!(
                    time::timeout(Duration::from_millis(50), phone.accept())
                        .await
                        .is_err()
                );
                Ok(())
            },
            disabled.announce.then_some(stopped),
            Arc::new(tailnet.admission),
            &tailnet.name,
            local,
            port,
            tailnet.online_phones,
        )
        .await
        .unwrap();
    }
}
