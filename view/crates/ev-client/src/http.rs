//! Just enough HTTP/1.1 for the ev API: one request per connection, a
//! response body framed by `Content-Length`, chunked encoding, or the end
//! of the connection.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// Where a server listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Endpoint {
    Socket(PathBuf),
    /// `host:port` of a server reached over TCP.
    Tcp(String),
}

/// A connection that the response body reads from.
trait Conn: Read + Write + Send {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()>;
}

impl Conn for UnixStream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        UnixStream::set_read_timeout(self, timeout)
    }
    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        UnixStream::set_write_timeout(self, timeout)
    }
}

impl Conn for TcpStream {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        TcpStream::set_read_timeout(self, timeout)
    }
    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        TcpStream::set_write_timeout(self, timeout)
    }
}

pub struct Response {
    pub status: u16,
    /// The `ETag` header, from a server that tags its answer.
    pub etag: Option<String>,
    pub body: Box<dyn BufRead + Send>,
}

/// Sends a GET and reads the response head. `head` limits the wait for
/// the head; `idle` then limits each wait for more of the body.
pub fn get(
    endpoint: &Endpoint,
    path: &str,
    client: &str,
    head: Duration,
    idle: Duration,
) -> io::Result<Response> {
    request(endpoint, "GET", path, client, None, (head, idle))
}

/// Sends a GET that asks the server to answer 304 with no body when its
/// answer still has the `ETag` `tag`.
pub fn get_unless(
    endpoint: &Endpoint,
    path: &str,
    client: &str,
    tag: Option<&str>,
    timeout: Duration,
) -> io::Result<Response> {
    let head = Head {
        method: "GET",
        path,
        client,
        unless: tag,
    };
    send(endpoint, head, None, (timeout, timeout), None)
}

/// A request body: its type, its bytes, and what learns how many of
/// them were written.
pub struct Body<'a> {
    pub content_type: &'a str,
    pub bytes: &'a [u8],
    pub progress: &'a mut dyn FnMut(usize),
}

/// The most written between two progress reports.
const CHUNK: usize = 64 << 10;

/// Sends a POST with a JSON body, which may be empty, and reads the
/// response head.
pub fn post(
    endpoint: &Endpoint,
    path: &str,
    client: &str,
    body: &[u8],
    timeout: Duration,
) -> io::Result<Response> {
    let body = Body {
        content_type: "application/json",
        bytes: body,
        progress: &mut |_| {},
    };
    upload(endpoint, path, client, body, timeout)
}

/// Sends a POST with any body, reporting how much of it was written,
/// and reads the response head.
pub fn upload(
    endpoint: &Endpoint,
    path: &str,
    client: &str,
    body: Body,
    timeout: Duration,
) -> io::Result<Response> {
    request(
        endpoint,
        "POST",
        path,
        client,
        Some(body),
        (timeout, timeout),
    )
}

pub(crate) fn request(
    endpoint: &Endpoint,
    method: &str,
    path: &str,
    client: &str,
    body: Option<Body>,
    (head, idle): (Duration, Duration),
) -> io::Result<Response> {
    request_with_deadline(endpoint, method, path, client, body, (head, idle), None)
}

pub(crate) fn request_with_deadline(
    endpoint: &Endpoint,
    method: &str,
    path: &str,
    client: &str,
    body: Option<Body>,
    timeouts: (Duration, Duration),
    total: Option<Duration>,
) -> io::Result<Response> {
    let head = Head {
        method,
        path,
        client,
        unless: None,
    };
    send(endpoint, head, body, timeouts, total)
}

/// The request line and headers of a request.
struct Head<'a> {
    method: &'a str,
    path: &'a str,
    client: &'a str,
    /// An `ETag` for `If-None-Match`.
    unless: Option<&'a str>,
}

fn send(
    endpoint: &Endpoint,
    Head {
        method,
        path,
        client,
        unless,
    }: Head,
    body: Option<Body>,
    (head, idle): (Duration, Duration),
    total: Option<Duration>,
) -> io::Result<Response> {
    let until = total.map(|d| Instant::now() + d);
    let (mut conn, host): (Box<dyn Conn>, &str) = match endpoint {
        Endpoint::Socket(path) => (Box::new(UnixStream::connect(path)?), "ev"),
        Endpoint::Tcp(addr) => {
            let stream = connect(addr)?;
            stream.set_nodelay(true)?;
            (Box::new(stream), addr)
        }
    };
    conn.set_read_timeout(Some(head))?;
    // a peer that stops reading fails a request instead of holding it,
    // as an upload to a machine that went away would.
    conn.set_write_timeout(Some(head))?;
    write!(
        conn,
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nX-Ev-Client: {client}\r\nAccept: application/json\r\nConnection: close\r\n"
    )?;
    if let Some(tag) = unless {
        write!(conn, "If-None-Match: {tag}\r\n")?;
    }
    if let Some(body) = &body {
        write!(
            conn,
            "Content-Type: {}\r\nContent-Length: {}\r\n",
            body.content_type,
            body.bytes.len()
        )?;
    }
    conn.write_all(b"\r\n")?;
    if let Some(body) = body {
        let mut written = 0;
        for chunk in body.bytes.chunks(CHUNK) {
            conn.write_all(chunk)?;
            written += chunk.len();
            (body.progress)(written);
        }
    }
    conn.flush()?;

    let mut reader = BufReader::new(DeadlineConn {
        conn,
        until,
        idle: head,
    });
    let status = read_status(&mut reader)?;
    let (mut framing, etag) = read_headers(&mut reader)?;
    if status == 304 {
        framing = Framing::Length(0);
    }
    // macos refuses the change with EINVAL once the peer has closed, which
    // a short response with Connection: close often has; the rest of the
    // body is then already buffered by the kernel.
    reader.get_mut().idle = idle;
    let _ = reader.get_ref().conn.set_read_timeout(Some(idle));
    let body: Box<dyn BufRead + Send> = match framing {
        Framing::Chunked => Box::new(BufReader::with_capacity(CHUNK, Chunked::new(reader))),
        Framing::Length(n) => Box::new(BufReader::new(reader.take(n))),
        Framing::Close => Box::new(reader),
    };
    Ok(Response { status, etag, body })
}

// enforce the absolute bound before every socket read, below chunk decoding.
struct DeadlineConn {
    conn: Box<dyn Conn>,
    until: Option<Instant>,
    idle: Duration,
}

impl Read for DeadlineConn {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if let Some(until) = self.until {
            let remaining = until
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::TimedOut, "the request took too long")
                })?;
            if let Err(error) = self.conn.set_read_timeout(Some(self.idle.min(remaining)))
                && error.kind() != io::ErrorKind::InvalidInput
            {
                return Err(error);
            }
            // macos can report EINVAL on a closed peer; read its buffered bytes or EOF.
        }
        self.conn.read(bytes)
    }
}

/// Connects without waiting long for a machine that went away.
fn connect(addr: &str) -> io::Result<TcpStream> {
    let mut last = None;
    for resolved in addr.to_socket_addrs()? {
        match TcpStream::connect_timeout(&resolved, CONNECT_TIMEOUT) {
            Ok(stream) => return Ok(stream),
            Err(err) => last = Some(err),
        }
    }
    Err(last.unwrap_or_else(|| invalid(&format!("no address for {addr}"))))
}

enum Framing {
    Chunked,
    Length(u64),
    Close,
}

fn read_line(reader: &mut impl BufRead) -> io::Result<String> {
    let mut line = String::new();
    let n = reader.take((16 << 10) + 1).read_line(&mut line)?;
    if line.len() > 16 << 10 {
        return Err(invalid("HTTP metadata line exceeds 16 KiB"));
    }
    if n == 0 {
        return Err(invalid("connection closed before the response ended"));
    }
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

fn read_status(reader: &mut impl BufRead) -> io::Result<u16> {
    let line = read_line(reader)?;
    let mut parts = line.splitn(3, ' ');
    match (parts.next(), parts.next()) {
        (Some(version), Some(code)) if version.starts_with("HTTP/1.") => code
            .parse()
            .map_err(|_| invalid(&format!("bad status line {line:?}"))),
        _ => Err(invalid(&format!("bad status line {line:?}"))),
    }
}

/// Reads the headers up to the body: how the body is framed, and the
/// `ETag`.
fn read_headers(reader: &mut impl BufRead) -> io::Result<(Framing, Option<String>)> {
    let mut framing = Framing::Close;
    let mut etag = None;
    loop {
        let line = read_line(reader)?;
        if line.is_empty() {
            return Ok((framing, etag));
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(invalid(&format!("bad header {line:?}")));
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("etag") {
            etag = Some(value.to_string());
        } else if name.eq_ignore_ascii_case("transfer-encoding")
            && value.eq_ignore_ascii_case("chunked")
        {
            framing = Framing::Chunked;
        } else if name.eq_ignore_ascii_case("content-length")
            && !matches!(framing, Framing::Chunked)
        {
            let n = value.parse().map_err(|_| invalid("bad content length"))?;
            framing = Framing::Length(n);
        }
    }
}

/// Decodes a chunked body.
struct Chunked<R> {
    inner: R,
    left: u64,
    done: bool,
}

impl<R: BufRead> Chunked<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            left: 0,
            done: false,
        }
    }

    fn next_chunk(&mut self) -> io::Result<()> {
        let line = read_line(&mut self.inner)?;
        let size = line.split(';').next().unwrap_or_default().trim();
        self.left = u64::from_str_radix(size, 16).map_err(|_| invalid("bad chunk size"))?;
        if self.left == 0 {
            // a trailer section ends with an empty line.
            while !read_line(&mut self.inner)?.is_empty() {}
            self.done = true;
        }
        Ok(())
    }
}

impl<R: BufRead> Read for Chunked<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.done || buf.is_empty() {
            return Ok(0);
        }
        if self.left == 0 {
            self.next_chunk()?;
            if self.done {
                return Ok(0);
            }
        }
        let want = usize::try_from(self.left)
            .unwrap_or(usize::MAX)
            .min(buf.len());
        let n = self.inner.read(&mut buf[..want])?;
        if n == 0 {
            return Err(invalid("connection closed inside a chunk"));
        }
        self.left -= n as u64;
        if self.left == 0 {
            // each chunk ends with CRLF.
            read_line(&mut self.inner)?;
        }
        Ok(n)
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunked(raw: &str) -> io::Result<String> {
        let mut out = String::new();
        Chunked::new(raw.as_bytes()).read_to_string(&mut out)?;
        Ok(out)
    }

    #[test]
    fn decodes_chunks_and_trailers() {
        let body = chunked("5\r\nhello\r\n7;ext=1\r\n world\n\r\n0\r\nTrailer: x\r\n\r\n").unwrap();
        assert_eq!(body, "hello world\n");
    }

    #[test]
    fn refuses_a_truncated_chunk() {
        assert!(chunked("5\r\nhel").is_err());
        assert!(chunked("zz\r\n").is_err());
    }

    #[test]
    fn bounds_chunk_metadata() {
        assert!(chunked(&format!("1;{}\r\nx\r\n0\r\n\r\n", "a".repeat(16 << 10))).is_err());
        assert!(chunked(&format!("0\r\nTrailer: {}\r\n\r\n", "a".repeat(16 << 10))).is_err());
    }

    #[test]
    fn reads_status_and_framing() {
        let mut head = "HTTP/1.1 409 Conflict\r\nContent-Length: 12\r\nX: y\r\n\r\n".as_bytes();
        assert_eq!(read_status(&mut head).unwrap(), 409);
        assert!(matches!(
            read_headers(&mut head).unwrap(),
            (Framing::Length(12), None)
        ));
        let mut head =
            "Transfer-Encoding: chunked\r\nContent-Length: 3\r\nEtag: \"ab\"\r\n\r\n".as_bytes();
        let (framing, etag) = read_headers(&mut head).unwrap();
        assert!(matches!(framing, Framing::Chunked));
        assert_eq!(etag.as_deref(), Some("\"ab\""));
    }
}

#[cfg(test)]
mod deadline_tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn total_deadline_interrupts_trickling_chunk_framing() {
        for prefix in ["1;ext=", "1\r\nx", "0\r\nTrailer: ", "100\r\n"] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let endpoint = Endpoint::Tcp(listener.local_addr().unwrap().to_string());
            let task = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                let mut input = BufReader::new(socket.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    input.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                }
                write!(
                    socket,
                    "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{prefix}"
                )
                .unwrap();
                for _ in 0..30 {
                    std::thread::sleep(Duration::from_millis(10));
                    if socket.write_all(b"a").is_err() {
                        break;
                    }
                }
            });
            let start = Instant::now();
            let mut response = request_with_deadline(
                &endpoint,
                "GET",
                "/",
                "test",
                None,
                (Duration::from_secs(1), Duration::from_secs(1)),
                Some(Duration::from_millis(70)),
            )
            .unwrap();
            let error = response.body.read_to_end(&mut Vec::new()).unwrap_err();
            assert!(matches!(
                error.kind(),
                io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
            ));
            assert!(
                start.elapsed() < Duration::from_millis(220),
                "{prefix:?}: {:?}",
                start.elapsed()
            );
            drop(response);
            task.join().unwrap();
        }
    }
}
