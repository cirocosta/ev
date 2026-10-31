//! Bounded HTTP requests for host-local daemons and compatibility probes.

use crate::Error;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub(crate) enum Endpoint {
    Unix(PathBuf),
    Tcp(String),
}

trait Connection: Read + Write {
    fn timeout(&self, timeout: Duration) -> std::io::Result<()>;
}
impl Connection for UnixStream {
    fn timeout(&self, timeout: Duration) -> std::io::Result<()> {
        let result = self
            .set_read_timeout(Some(timeout))
            .and_then(|()| self.set_write_timeout(Some(timeout)));
        // Darwin rejects timeout changes after peer close, but buffered bytes and EOF remain readable.
        #[cfg(target_os = "macos")]
        if result
            .as_ref()
            .is_err_and(|error| error.raw_os_error() == Some(nix::libc::EINVAL))
            && self
                .peer_addr()
                .is_err_and(|error| error.raw_os_error() == Some(nix::libc::EINVAL))
        {
            return Ok(());
        }
        result
    }
}
impl Connection for TcpStream {
    fn timeout(&self, timeout: Duration) -> std::io::Result<()> {
        self.set_read_timeout(Some(timeout))?;
        self.set_write_timeout(Some(timeout))
    }
}
struct Timed {
    inner: Box<dyn Connection>,
    deadline: Instant,
}
impl Timed {
    fn remaining(&self) -> std::io::Result<Duration> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "daemon request timed out",
            ))
        } else {
            Ok(remaining)
        }
    }
}
impl Read for Timed {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        self.inner.timeout(self.remaining()?)?;
        self.inner.read(bytes)
    }
}
impl Write for Timed {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.inner.timeout(self.remaining()?)?;
        self.inner.write(bytes)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.timeout(self.remaining()?)?;
        self.inner.flush()
    }
}

impl Endpoint {
    fn connect(&self, timeout: Duration) -> Result<Box<dyn Connection>, Error> {
        match self {
            Self::Unix(path) => {
                let socket =
                    socket2::Socket::new(socket2::Domain::UNIX, socket2::Type::STREAM, None)?;
                socket.connect_timeout(&socket2::SockAddr::unix(path)?, timeout)?;
                let descriptor: std::os::fd::OwnedFd = socket.into();
                let connection = UnixStream::from(descriptor);
                Ok(Box::new(connection))
            }
            Self::Tcp(address) => {
                let addresses: Vec<SocketAddr> = address.to_socket_addrs()?.collect();
                let mut last = None;
                for address in addresses {
                    match TcpStream::connect_timeout(&address, timeout) {
                        Ok(connection) => {
                            connection.set_read_timeout(Some(timeout))?;
                            connection.set_write_timeout(Some(timeout))?;
                            return Ok(Box::new(connection));
                        }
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
    if path.contains(['\r', '\n']) || authorization.is_some_and(|a| a.contains(['\r', '\n'])) {
        return Err(Error("invalid daemon request".into()));
    }
    let deadline = Instant::now() + timeout;
    let mut connection = Timed {
        inner: endpoint.connect(timeout)?,
        deadline,
    };
    write!(
        connection,
        "GET {path} HTTP/1.1\r\nHost: local-tailscaled.sock\r\nConnection: close\r\n"
    )?;
    if let Some(authorization) = authorization {
        write!(connection, "Authorization: {authorization}\r\n")?;
    }
    connection.write_all(b"\r\n")?;
    connection.flush()?;
    let mut reader = BufReader::new(connection);
    let status = line(&mut reader, 8192)?;
    let mut status = status.split_whitespace();
    if !matches!(status.next(), Some("HTTP/1.0" | "HTTP/1.1")) {
        return Err(Error("invalid daemon HTTP response".into()));
    }
    let status: u16 = status
        .next()
        .and_then(|s| s.parse().ok())
        .ok_or_else(|| Error("invalid daemon response status".into()))?;
    let mut length = None;
    let mut chunked = false;
    let mut header_bytes = 0;
    loop {
        let header = line(&mut reader, 8192)?;
        header_bytes += header.len() + 2;
        if header_bytes > 32_768 {
            return Err(Error("daemon response headers too large".into()));
        }
        if header.is_empty() {
            break;
        }
        let (name, value) = header
            .split_once(':')
            .ok_or_else(|| Error("malformed daemon HTTP header".into()))?;
        if name.eq_ignore_ascii_case("content-length") {
            let next = value
                .trim()
                .parse::<usize>()
                .map_err(|_| Error("invalid daemon content length".into()))?;
            if length.is_some_and(|previous| previous != next) {
                return Err(Error("conflicting daemon content lengths".into()));
            }
            length = Some(next);
        }
        if name.eq_ignore_ascii_case("transfer-encoding") {
            if !value.trim().eq_ignore_ascii_case("chunked") {
                return Err(Error("unsupported daemon transfer encoding".into()));
            }
            chunked = true;
        }
    }
    if chunked && length.is_some() {
        return Err(Error("ambiguous daemon response framing".into()));
    }
    let mut body = Vec::new();
    if chunked {
        loop {
            let size = line(&mut reader, 128)?;
            let size = usize::from_str_radix(size.split(';').next().unwrap_or("").trim(), 16)
                .map_err(|_| Error("invalid daemon HTTP chunk".into()))?;
            if size == 0 {
                trailers(&mut reader)?;
                break;
            }
            if body.len().saturating_add(size) > limit {
                return Err(Error("daemon response too large".into()));
            }
            let offset = body.len();
            body.resize(offset + size, 0);
            reader.read_exact(&mut body[offset..])?;
            let mut end = [0; 2];
            reader.read_exact(&mut end)?;
            if end != *b"\r\n" {
                return Err(Error("invalid daemon HTTP chunk terminator".into()));
            }
        }
    } else if let Some(size) = length {
        if size > limit {
            return Err(Error("daemon response too large".into()));
        }
        body.resize(size, 0);
        reader.read_exact(&mut body)?;
    } else {
        reader.take(limit as u64 + 1).read_to_end(&mut body)?;
        if body.len() > limit {
            return Err(Error("daemon response too large".into()));
        }
    }
    Ok((status, body))
}

/// The body ends with the trailer section's blank line; a stream cut
/// before it is truncated.
fn trailers(reader: &mut impl BufRead) -> Result<(), Error> {
    for _ in 0..64 {
        if line(reader, 8192)?.is_empty() {
            return Ok(());
        }
    }
    Err(Error("too many daemon HTTP trailers".into()))
}

fn line(reader: &mut impl BufRead, limit: usize) -> Result<String, Error> {
    let mut bytes = Vec::new();
    reader
        .take(limit as u64 + 1)
        .read_until(b'\n', &mut bytes)?;
    if bytes.len() > limit || !bytes.ends_with(b"\r\n") {
        return Err(Error("invalid or oversized daemon HTTP line".into()));
    }
    bytes.truncate(bytes.len() - 2);
    String::from_utf8(bytes).map_err(|_| Error("non-UTF-8 daemon HTTP header".into()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::net::UnixListener;

    fn response(raw: &[u8], limit: usize) -> Result<(u16, Vec<u8>), Error> {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("socket");
        let listener = UnixListener::bind(&path).unwrap();
        let raw = raw.to_vec();
        let server = std::thread::spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            connection
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut reader = BufReader::new(connection.try_clone().unwrap());
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
            }
            connection.write_all(&raw).unwrap();
        });
        let result = get(
            &Endpoint::Unix(path),
            "/fixture",
            None,
            limit,
            Duration::from_secs(2),
        );
        server.join().unwrap();
        result
    }

    #[test]
    fn unix_closed_peer_response_remains_readable_with_deadline() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("socket");
        let listener = UnixListener::bind(&path).unwrap();
        let client = Endpoint::Unix(path)
            .connect(Duration::from_secs(5))
            .unwrap();
        let (mut server, _) = listener.accept().unwrap();
        server.write_all(b"buffered response").unwrap();
        drop(server);
        let mut timed = Timed {
            inner: client,
            deadline: Instant::now() + Duration::from_secs(1),
        };
        let mut bytes = Vec::new();
        timed.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"buffered response");
        timed.deadline = Instant::now();
        assert_eq!(
            timed.read(&mut [0]).unwrap_err().kind(),
            std::io::ErrorKind::TimedOut
        );
    }

    #[test]
    fn trickled_bytes_do_not_extend_the_total_request_deadline() {
        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("socket");
        let listener = UnixListener::bind(&path).unwrap();
        let server = std::thread::spawn(move || {
            let (mut connection, _) = listener.accept().unwrap();
            let mut request = [0_u8; 1024];
            let _ = connection.read(&mut request);
            for byte in b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc" {
                if connection.write_all(&[*byte]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        });
        let started = Instant::now();
        assert!(
            get(
                &Endpoint::Unix(path),
                "/fixture",
                None,
                3,
                Duration::from_millis(100)
            )
            .is_err()
        );
        assert!(started.elapsed() < Duration::from_millis(500));
        server.join().unwrap();
    }

    #[test]
    fn bounded_http_reads_chunked_and_rejects_ambiguous_framing() {
        assert_eq!(
            response(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n",
                3
            )
            .unwrap(),
            (200, b"abc".to_vec())
        );
        assert!(response(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n1234", 3).is_err());
        assert!(
            response(
                b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nTransfer-Encoding: chunked\r\n\r\n",
                3
            )
            .is_err()
        );
        assert!(response(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n12", 4).is_err());
    }

    #[test]
    fn chunked_bodies_must_end_with_their_trailer_section() {
        let head = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n".to_vec();
        for cut in [&b"0\r\n"[..], b"0\r\nX-Trailer: 1\r\n"] {
            let mut truncated = head.clone();
            truncated.extend_from_slice(cut);
            assert!(response(&truncated, 3).is_err(), "{cut:?}");
        }
        let mut trailed = head;
        trailed.extend_from_slice(b"0\r\nX-Trailer: 1\r\n\r\n");
        assert_eq!(response(&trailed, 3).unwrap(), (200, b"abc".to_vec()));
    }
}
