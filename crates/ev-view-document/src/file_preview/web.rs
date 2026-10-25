//! Public-only, address-pinned automatic image downloads.
use std::{
    io::Read,
    net::{IpAddr, SocketAddr, ToSocketAddrs},
    sync::{OnceLock, mpsc},
    time::{Duration, Instant},
};

const LIMIT: usize = 8 << 20;
const DEADLINE: Duration = Duration::from_secs(15);
type Job = (
    String,
    u16,
    mpsc::SyncSender<Result<Vec<SocketAddr>, String>>,
);

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            let [a, b, c, _] = ip.octets();
            !(matches!(a, 0 | 10 | 127 | 224..=255)
                || (a == 100 && (64..=127).contains(&b))
                || (a == 169 && b == 254)
                || (a == 172 && (16..=31).contains(&b))
                || (a == 192 && (b == 0 || b == 168 || (b == 88 && c == 99) || b == 2))
                || (a == 198 && (b == 18 || b == 19 || (b == 51 && c == 100)))
                || (a == 203 && b == 0 && c == 113))
        }
        IpAddr::V6(ip) => {
            let s = ip.segments();
            // only ordinary global unicast; exclude transition and special-purpose ranges.
            (s[0] & 0xe000) == 0x2000
                && s[0] != 0x2002
                && !(s[0] == 0x2001 && (s[1] < 0x200 || s[1] == 0xdb8))
                && !(s[0] == 0x3fff && s[1] < 0x1000)
        }
    }
}

fn validate(url: &reqwest::Url) -> Result<(), String> {
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || url.host_str().is_none()
    {
        return Err("Only public HTTP(S) images without credentials are supported".into());
    }
    Ok(())
}

fn checked(addresses: Vec<SocketAddr>) -> Result<Vec<SocketAddr>, String> {
    if addresses.is_empty() || addresses.iter().any(|a| !public(a.ip())) {
        return Err("Image destination must contain only public addresses".into());
    }
    Ok(addresses)
}

static WORKER: OnceLock<mpsc::SyncSender<Job>> = OnceLock::new();

fn resolve(url: &reqwest::Url, remaining: Duration) -> Result<Vec<SocketAddr>, String> {
    let host = url
        .host_str()
        .ok_or("Missing image host")?
        .trim_matches(['[', ']']);
    let port = url.port_or_known_default().ok_or("Missing image port")?;
    if let Ok(ip) = host.parse::<IpAddr>() {
        return checked(vec![SocketAddr::new(ip, port)]);
    }
    // one permanent resolver worker, no queue: a stuck system resolver cannot leak threads.
    let worker = WORKER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<Job>(0);
        std::thread::spawn(move || {
            for (host, port, reply) in rx {
                let result = (host.as_str(), port)
                    .to_socket_addrs()
                    .map(Iterator::collect)
                    .map_err(|e| e.to_string());
                let _ = reply.send(result);
            }
        });
        tx
    });
    let (tx, rx) = mpsc::sync_channel(1);
    let mut job = (host.to_owned(), port, tx);
    let end = Instant::now() + remaining.min(Duration::from_secs(10));
    loop {
        match worker.try_send(job) {
            Ok(()) => break,
            Err(mpsc::TrySendError::Full(returned)) => job = returned,
            Err(mpsc::TrySendError::Disconnected(_)) => {
                return Err("Image resolver unavailable".into());
            }
        }
        if Instant::now() >= end {
            return Err("Image DNS deadline exceeded".into());
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let addresses = rx
        .recv_timeout(end.saturating_duration_since(Instant::now()))
        .map_err(|_| "Image DNS deadline exceeded")??;
    checked(addresses)
}

fn request(
    url: &reqwest::Url,
    addresses: &[SocketAddr],
    timeout: Duration,
) -> Result<reqwest::blocking::Response, String> {
    // disable ambient proxies and pin the exact validated answers, including TLS connections.
    reqwest::blocking::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout)
        .connect_timeout(timeout.min(Duration::from_secs(5)))
        .resolve_to_addrs(url.host_str().ok_or("Missing image host")?, addresses)
        .build()
        .map_err(|e| e.to_string())?
        .get(url.clone())
        .send()
        .map_err(|e| e.to_string())
}

pub(super) fn fetch(source: &str) -> Result<Vec<u8>, String> {
    let start = Instant::now();
    let mut url = reqwest::Url::parse(source).map_err(|e| e.to_string())?;
    for hop in 0..=5 {
        validate(&url)?;
        let remaining = DEADLINE
            .checked_sub(start.elapsed())
            .ok_or("Image request deadline exceeded")?;
        let addresses = resolve(&url, remaining)?;
        let remaining = DEADLINE
            .checked_sub(start.elapsed())
            .ok_or("Image request deadline exceeded")?;
        let response = request(&url, &addresses, remaining)?;
        if response.status().is_redirection() {
            if hop == 5 {
                return Err("Too many image redirects".into());
            }
            let location = response
                .headers()
                .get(reqwest::header::LOCATION)
                .ok_or("Missing image redirect")?
                .to_str()
                .map_err(|e| e.to_string())?;
            url = url.join(location).map_err(|e| e.to_string())?;
            continue;
        }
        return body(response);
    }
    Err("Too many image redirects".into())
}

fn body(response: reqwest::blocking::Response) -> Result<Vec<u8>, String> {
    if !response.status().is_success() {
        return Err(format!("Image request returned {}", response.status()));
    }
    if response.content_length().is_some_and(|n| n > LIMIT as u64) {
        return Err("Image exceeds 8 MiB".into());
    }
    let mut bytes = Vec::new();
    response
        .take((LIMIT + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > LIMIT {
        return Err("Image exceeds 8 MiB".into());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_special_addresses_and_mixed_dns() {
        for ip in [
            "0.0.0.0",
            "10.0.0.1",
            "100.64.0.1",
            "127.0.0.1",
            "169.254.1.1",
            "172.16.0.1",
            "192.168.1.1",
            "192.0.2.1",
            "198.18.0.1",
            "198.51.100.1",
            "203.0.113.1",
            "224.1.1.1",
            "::1",
            "::ffff:8.8.8.8",
            "fc00::1",
            "fe80::1",
            "2001:db8::1",
            "2002::1",
        ] {
            assert!(!public(ip.parse().unwrap()), "{ip}");
        }
        assert!(
            checked(vec![
                "8.8.8.8:80".parse().unwrap(),
                "127.0.0.1:80".parse().unwrap()
            ])
            .is_err()
        );
        assert!(public("2606:4700:4700::1111".parse().unwrap()));
    }
    #[test]
    fn pinned_transport_has_no_credentials_and_bounds_responses() {
        use std::{io::Write, net::TcpListener};
        for (status, declared, payload) in [
            ("200 OK", 2, b"ok".as_slice()),
            ("404 Not Found", 0, b"".as_slice()),
            ("200 OK", LIMIT + 1, b"".as_slice()),
        ] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            listener.set_nonblocking(true).unwrap();
            let server = std::thread::spawn(move || {
                let end = Instant::now() + Duration::from_secs(3);
                let mut socket = loop {
                    match listener.accept() {
                        Ok((socket, _)) => break socket,
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            assert!(Instant::now() < end, "fixture accept timed out");
                            std::thread::sleep(Duration::from_millis(2));
                        }
                        Err(error) => panic!("fixture accept: {error}"),
                    }
                };
                // macOS hands the accepted socket the listener's
                // non-blocking mode: reads then fail with WouldBlock
                // whenever the request is not there yet.
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let mut bytes = Vec::new();
                while !bytes.ends_with(b"\r\n\r\n") {
                    let mut b = [0];
                    socket.read_exact(&mut b).unwrap();
                    bytes.push(b[0]);
                }
                write!(
                    socket,
                    "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {declared}\r\n\r\n"
                )
                .unwrap();
                socket.write_all(payload).unwrap();
                String::from_utf8(bytes).unwrap().to_ascii_lowercase()
            });
            // only this low-level transport test injects loopback; production always validates first.
            let url = reqwest::Url::parse("http://public-image.invalid/picture").unwrap();
            let response = request(&url, &[address], Duration::from_secs(3)).unwrap();
            assert_eq!(body(response).is_ok(), status == "200 OK" && declared == 2);
            let request = server.join().unwrap();
            assert!(request.contains("host: public-image.invalid"));
            assert!(!request.contains("authorization:"));
            assert!(!request.contains("x-ev-"));
        }
    }
    #[test]
    fn rejects_private_redirect_targets_and_credentials() {
        let base = reqwest::Url::parse("https://example.com/a").unwrap();
        for target in [
            "http://127.0.0.1/a",
            "http://[::1]/",
            "http://169.254.169.254/",
        ] {
            assert!(resolve(&base.join(target).unwrap(), Duration::from_secs(1)).is_err());
        }
        for target in ["http://user:pass@example.com/", "file:///tmp/a"] {
            assert!(validate(&base.join(target).unwrap()).is_err());
        }
    }
}
