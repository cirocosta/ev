//! Bounded HTTP requests for host-local daemons and compatibility probes.

use crate::Error;
use ev_client::{Conn, get_on};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

// tailscaled's LocalAPI expects this host; ev peers get the same one.
pub(crate) const HOST: &str = "local-tailscaled.sock";

#[derive(Debug, Clone)]
pub(crate) enum Endpoint {
    Unix(PathBuf),
    Tcp(String),
}

impl Endpoint {
    fn connect(&self, timeout: Duration) -> Result<Conn, Error> {
        match self {
            Self::Unix(path) => {
                let socket =
                    socket2::Socket::new(socket2::Domain::UNIX, socket2::Type::STREAM, None)?;
                socket.connect_timeout(&socket2::SockAddr::unix(path)?, timeout)?;
                let descriptor: std::os::fd::OwnedFd = socket.into();
                Ok(Conn::Unix(UnixStream::from(descriptor)))
            }
            Self::Tcp(address) => {
                let addresses: Vec<SocketAddr> = address.to_socket_addrs()?.collect();
                let mut last = None;
                for address in addresses {
                    match TcpStream::connect_timeout(&address, timeout) {
                        Ok(connection) => return Ok(Conn::Tcp(connection)),
                        Err(error) => last = Some(error),
                    }
                }
                Err(Error(last.map_or_else(
                    || "no destination addresses".into(),
                    |e| e.to_string(),
                )))
            }
        }
    }
}

pub(crate) fn get(
    endpoint: &Endpoint,
    path: &str,
    authorization: Option<&str>,
    limit: usize,
    timeout: Duration,
) -> Result<(u16, Vec<u8>), Error> {
    let until = Instant::now() + timeout;
    let connection = endpoint.connect(timeout)?;
    Ok(get_on(connection, path, HOST, authorization, limit, until)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;

    #[test]
    fn unix_requests_name_the_host_tailscaled_expects() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("socket");
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let mut input = BufReader::new(listener.accept().unwrap().0);
            let mut head = String::new();
            while !head.ends_with("\r\n\r\n") {
                input.read_line(&mut head).unwrap();
            }
            let answer = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
            input.get_mut().write_all(answer).unwrap();
            head
        });
        let answer = get(
            &Endpoint::Unix(path),
            "/fixture",
            Some("Basic token"),
            2,
            Duration::from_secs(2),
        );
        assert_eq!(answer.unwrap(), (200, b"ok".to_vec()));
        assert_eq!(
            server.join().unwrap(),
            "GET /fixture HTTP/1.1\r\nHost: local-tailscaled.sock\r\nConnection: close\r\nAuthorization: Basic token\r\n\r\n"
        );
    }
}
