//! Just enough HTTP/1.1 for the ev API: a response body framed by
//! `Content-Length`, chunked encoding, or the end of the connection. Over
//! TCP a connection whose response was read to its end serves the next
//! request to the same server, and asks for gzipped answers; the local
//! socket uses one connection per request and plain answers.

use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use flate2::bufread::MultiGzDecoder;

use crate::Stop;

mod remote;
pub(crate) use remote::runtime;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);

/// Where a server listens.
#[derive(Clone, PartialEq, Eq)]
pub enum Endpoint {
    Socket(PathBuf),
    /// `host:port` of a server reached over TCP.
    Tcp(String),
    /// An HTTP or HTTPS server with an optional bearer credential.
    Remote {
        url: String,
        token: String,
    },
}

impl std::fmt::Debug for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Socket(path) => f.debug_tuple("Socket").field(path).finish(),
            Self::Tcp(address) => f.debug_tuple("Tcp").field(address).finish(),
            Self::Remote { url, .. } => f
                .debug_struct("Remote")
                .field("url", url)
                .finish_non_exhaustive(),
        }
    }
}

/// A connection that the response body reads from.
pub enum Conn {
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl Conn {
    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Self::Unix(s) => s.set_read_timeout(timeout),
            Self::Tcp(s) => s.set_read_timeout(timeout),
        }
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        match self {
            Self::Unix(s) => s.set_write_timeout(timeout),
            Self::Tcp(s) => s.set_write_timeout(timeout),
        }
    }

    pub(crate) fn try_clone(&self) -> io::Result<Self> {
        Ok(match self {
            Self::Unix(s) => Self::Unix(s.try_clone()?),
            Self::Tcp(s) => Self::Tcp(s.try_clone()?),
        })
    }

    /// Ends the connection for every clone of it, which wakes a read
    /// blocked on another thread.
    pub(crate) fn shutdown(&self) {
        // a connection the peer already closed may refuse; it is over.
        let _ = match self {
            Self::Unix(s) => s.shutdown(std::net::Shutdown::Both),
            Self::Tcp(s) => s.shutdown(std::net::Shutdown::Both),
        };
    }
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Unix(s) => s.read(buf),
            Self::Tcp(s) => s.read(buf),
        }
        .map_err(expired)
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Unix(s) => s.write(buf),
            Self::Tcp(s) => s.write(buf),
        }
        .map_err(expired)
    }

    fn write_vectored(&mut self, bufs: &[io::IoSlice<'_>]) -> io::Result<usize> {
        match self {
            Self::Unix(s) => s.write_vectored(bufs),
            Self::Tcp(s) => s.write_vectored(bufs),
        }
        .map_err(expired)
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Unix(s) => s.flush(),
            Self::Tcp(s) => s.flush(),
        }
    }
}

pub struct Response {
    pub status: u16,
    /// The `ETag` header, from a server that tags its answer.
    pub etag: Option<String>,
    /// The journal named before the first byte of replay.
    pub lineage: Option<String>,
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

/// [`get`] for a stream that `stop` ends from another thread, while it
/// waits for the answer or reads the body.
pub(crate) fn get_until(
    endpoint: &Endpoint,
    path: &str,
    client: &str,
    waits: (Duration, Duration),
    stop: &Stop,
) -> io::Result<Response> {
    let head = Head {
        method: "GET",
        path,
        client,
        unless: None,
    };
    send(endpoint, &head, None, waits, None, Some(stop))
}

/// Sends a GET on a connection the caller opened, for a server with its
/// own `Host` rule, and reads the whole answer by `until`. The connection
/// is closed afterwards: it never enters the pool.
pub fn get_on(
    mut conn: Conn,
    path: &str,
    host: &str,
    authorization: Option<&str>,
    limit: usize,
    until: Instant,
) -> io::Result<(u16, Vec<u8>)> {
    let fields = [path, host, authorization.unwrap_or_default()];
    if fields.iter().any(|field| field.contains(['\r', '\n'])) {
        return Err(invalid("a line break in a request header"));
    }
    let extra = authorization.map_or_else(String::new, |a| format!("Authorization: {a}\r\n"));
    let wait = until.saturating_duration_since(Instant::now());
    if wait.is_zero() {
        return Err(too_long());
    }
    conn.set_read_timeout(Some(wait))?;
    conn.set_write_timeout(Some(wait))?;
    write!(
        conn,
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n{extra}\r\n"
    )?;
    let exchange = Exchange::new(conn, None, Some(until), (wait, wait));
    let response = exchange.answer().map_err(Failure::into_inner)?;
    let mut body = Vec::new();
    response
        .body
        .take(limit as u64 + 1)
        .read_to_end(&mut body)?;
    if body.len() > limit {
        return Err(invalid("the response is too large"));
    }
    Ok((response.status, body))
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
    send(endpoint, &head, None, (timeout, timeout), None, None)
}

/// A request body: its type, its bytes, and what learns how many of
/// them were written.
pub struct Body<'a> {
    pub content_type: &'a str,
    pub source: Source<'a>,
    pub progress: &'a mut dyn FnMut(usize),
}

/// Where a request body comes from: bytes in memory, or the first `u64`
/// bytes of a file, as an archive too large to hold in memory.
pub enum Source<'a> {
    Bytes(&'a [u8]),
    File(&'a std::fs::File, u64),
}

impl Source<'_> {
    pub fn len(&self) -> u64 {
        match self {
            Source::Bytes(bytes) => bytes.len() as u64,
            Source::File(_, length) => *length,
        }
    }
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
        source: Source::Bytes(body),
        progress: &mut |_| {},
    };
    upload(endpoint, path, client, body, (timeout, timeout), None)
}

/// Sends a POST with any body, reporting how much of it was written,
/// and reads the response head.
pub fn upload(
    endpoint: &Endpoint,
    path: &str,
    client: &str,
    body: Body,
    waits: (Duration, Duration),
    stop: Option<&Stop>,
) -> io::Result<Response> {
    let head = Head {
        method: "POST",
        path,
        client,
        unless: None,
    };
    send(endpoint, &head, Some(body), waits, None, stop)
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
    send(endpoint, &head, body, timeouts, total, None)
}

/// The request line and headers of a request.
struct Head<'a> {
    method: &'a str,
    path: &'a str,
    client: &'a str,
    /// An `ETag` for `If-None-Match`.
    unless: Option<&'a str>,
}

/// How long a GET on a reused connection waits for the answer to begin
/// before it tries a new connection: the server's machine may have gone
/// away while the connection sat idle, which a new connection learns
/// within `CONNECT_TIMEOUT`.
const REUSED_WAIT: Duration = CONNECT_TIMEOUT;

/// The OS rejects a socket path longer than `sun_path` without naming it,
/// which leaves the user guessing which directory to move.
pub(crate) fn connect_socket(path: &Path) -> io::Result<UnixStream> {
    UnixStream::connect(path).map_err(|error| {
        if error.kind() != io::ErrorKind::InvalidInput {
            return error;
        }
        io::Error::new(
            error.kind(),
            format!(
                "{}: too long for a Unix socket; set EV_STATE to a shorter directory",
                path.display()
            ),
        )
    })
}

fn send(
    endpoint: &Endpoint,
    head: &Head,
    mut body: Option<Body>,
    (wait, idle): (Duration, Duration),
    total: Option<Duration>,
    stop: Option<&Stop>,
) -> io::Result<Response> {
    let until = total.map(|d| Instant::now() + d);
    let addr = match endpoint {
        Endpoint::Socket(path) => {
            let conn = Conn::Unix(match stop {
                Some(stop) => stop.connect(path, CONNECT_TIMEOUT)?,
                None => connect_socket(path)?,
            });
            if let Some(stop) = stop {
                stop.hold(&conn)?;
            }
            let exchange = Exchange::new(conn, None, until, (wait, idle));
            return exchange
                .run(head, body.as_mut())
                .map_err(Failure::into_inner);
        }
        Endpoint::Tcp(addr) => addr,
        Endpoint::Remote { url, token } => {
            let stop = stop.map(Stop::hold_remote).transpose()?;
            return remote::send(url, token, head, body, (wait, idle), total, stop.as_ref());
        }
    };
    // a stop may shut its connection down at any time, so it neither
    // takes one from the pool nor hands one back.
    if stop.is_none()
        && let Some(stream) = pool::take(addr)
    {
        // a file body is read through the file's shared offset, so a
        // retry must return to where the first attempt began.
        let start = match body.as_ref().map(|body| &body.source) {
            Some(&Source::File(mut file, _)) => Some((file, file.stream_position()?)),
            _ => None,
        };
        // a request goes again on a new connection when it never fully
        // left, and a GET when nothing of its answer came; anything else
        // may have reached the server, so its failure is the caller's.
        // only a GET may go again: a POST or DELETE without a body may have
        // reached the server before its answer was lost.
        let get = head.method == "GET";
        let first = if get { wait.min(REUSED_WAIT) } else { wait };
        let exchange = Exchange::new(Conn::Tcp(stream), Some(addr), until, (first, idle));
        match exchange.run(head, body.as_mut()) {
            Ok(response) => return Ok(response),
            Err(failure) => {
                pool::forget(addr);
                match failure {
                    Failure::Unsent(_) => {}
                    Failure::Unanswered(_) if get => {}
                    failure => return Err(failure.into_inner()),
                }
            }
        }
        if until.is_some_and(|until| Instant::now() >= until) {
            return Err(too_long());
        }
        if let Some((mut file, position)) = start {
            file.seek(SeekFrom::Start(position))?;
        }
    }
    let stream = connect(addr)?;
    stream.set_nodelay(true)?;
    let mut exchange = Exchange::new(Conn::Tcp(stream), Some(addr), until, (wait, idle));
    if let Some(stop) = stop {
        stop.hold(&exchange.conn)?;
        exchange.pooled = false;
    }
    exchange
        .run(head, body.as_mut())
        .map_err(Failure::into_inner)
}

/// Why a request failed.
enum Failure {
    /// The request did not fully reach the connection.
    Unsent(io::Error),
    /// Nothing of the answer arrived.
    Unanswered(io::Error),
    /// The answer began and then failed.
    Answered(io::Error),
}

impl Failure {
    fn into_inner(self) -> io::Error {
        match self {
            Self::Unsent(err) | Self::Unanswered(err) | Self::Answered(err) => err,
        }
    }
}

/// One request on one connection.
struct Exchange<'a> {
    conn: Conn,
    /// The server a TCP connection goes back to the pool for.
    addr: Option<&'a str>,
    /// Whether the connection goes back to the pool once its answer was read.
    pooled: bool,
    until: Option<Instant>,
    /// How long to wait for the answer to begin, then for each read of
    /// the body.
    waits: (Duration, Duration),
}

impl<'a> Exchange<'a> {
    fn new(
        conn: Conn,
        addr: Option<&'a str>,
        until: Option<Instant>,
        waits: (Duration, Duration),
    ) -> Self {
        Self {
            conn,
            addr,
            pooled: true,
            until,
            waits,
        }
    }

    fn run(mut self, head: &Head, body: Option<&mut Body>) -> Result<Response, Failure> {
        self.write(head, body).map_err(Failure::Unsent)?;
        self.answer()
    }

    fn answer(self) -> Result<Response, Failure> {
        let (wait, idle) = self.waits;
        let mut reader = BufReader::new(DeadlineConn {
            conn: self.conn,
            until: self.until,
            idle: wait,
        });
        let mut status = read_status(&mut reader).map_err(Failure::Unanswered)?;
        let mut headers = read_headers(&mut reader).map_err(Failure::Answered)?;
        // informational answers precede the final one; 101 ends the exchange.
        while matches!(status, 100 | 102..=199) {
            status = read_status(&mut reader).map_err(Failure::Answered)?;
            headers = read_headers(&mut reader).map_err(Failure::Answered)?;
        }
        // these statuses never carry a body.
        let bodyless = matches!(status, 100..=199 | 204 | 304);
        let framing = if bodyless {
            Framing::Length(0)
        } else {
            headers.framing
        };
        // macos refuses the change with EINVAL once the peer has closed, which
        // a short response with Connection: close often has; the rest of the
        // body is then already buffered by the kernel.
        reader.get_mut().idle = idle;
        let _ = reader.get_ref().conn.set_read_timeout(Some(idle));
        let keep = self
            .addr
            .filter(|_| self.pooled && !headers.close)
            .map(str::to_string);
        let raw: Box<dyn BufRead + Send> = match framing {
            Framing::Chunked => Box::new(BufReader::with_capacity(
                CHUNK,
                Framed::new(Frame::Chunked(Chunked::new(reader)), keep),
            )),
            Framing::Length(n) => Box::new(BufReader::new(Framed::new(
                Frame::Length(reader.take(n)),
                keep,
            ))),
            Framing::Close => Box::new(reader),
        };
        let body: Box<dyn BufRead + Send> = if headers.gzip && !bodyless {
            // multi-member decoding reads on to the end of the body,
            // which hands the connection back.
            Box::new(BufReader::with_capacity(CHUNK, MultiGzDecoder::new(raw)))
        } else {
            raw
        };
        Ok(Response {
            status,
            etag: headers.etag,
            lineage: headers.lineage,
            body,
        })
    }

    fn write(&mut self, head: &Head, body: Option<&mut Body>) -> io::Result<()> {
        let conn = &mut self.conn;
        conn.set_read_timeout(Some(self.waits.0))?;
        // a peer that stops reading fails a request instead of holding it,
        // as an upload to a machine that went away would.
        conn.set_write_timeout(Some(self.waits.0))?;
        let Head {
            method,
            path,
            client,
            unless,
        } = head;
        // over TCP, large answers are worth gzip's CPU; on the local
        // socket they are not.
        let (host, extra) = match self.addr {
            Some(addr) => (addr, "Accept-Encoding: gzip\r\n"),
            None => ("ev", "Connection: close\r\n"),
        };
        // the head goes out in one write, with a small body behind it:
        // written piece by piece, each piece was a system call, and over
        // TCP without Nagle's algorithm a packet of its own.
        let mut first = Vec::with_capacity(512);
        write!(
            first,
            "{method} {path} HTTP/1.1\r\nHost: {host}\r\nX-Ev-Client: {client}\r\nAccept: application/json\r\n{extra}"
        )?;
        if let Some(tag) = unless {
            write!(first, "If-None-Match: {tag}\r\n")?;
        }
        if let Some(body) = &body {
            write!(
                first,
                "Content-Type: {}\r\nContent-Length: {}\r\n",
                body.content_type,
                body.source.len()
            )?;
        }
        first.extend_from_slice(b"\r\n");
        let mut sent = 0;
        if let Some(Body {
            source: Source::Bytes(bytes),
            ..
        }) = &body
            && bytes.len() <= CHUNK
        {
            if bytes.len() <= first.capacity() - first.len() {
                first.extend_from_slice(bytes);
                conn.write_all(&first)?;
            } else {
                write_pair(conn, &first, bytes)?;
            }
            sent = bytes.len();
        } else {
            conn.write_all(&first)?;
        }
        if let Some(body) = body {
            let mut written = sent;
            if sent > 0 {
                (body.progress)(written);
            }
            match body.source {
                Source::Bytes(bytes) => {
                    for chunk in bytes[sent..].chunks(CHUNK) {
                        conn.write_all(chunk)?;
                        written += chunk.len();
                        (body.progress)(written);
                    }
                }
                Source::File(file, length) => {
                    let mut file = file.take(length);
                    let mut chunk = vec![0; CHUNK];
                    loop {
                        let read = file.read(&mut chunk)?;
                        if read == 0 {
                            break;
                        }
                        conn.write_all(&chunk[..read])?;
                        written += read;
                        (body.progress)(written);
                    }
                    if written as u64 != length {
                        return Err(io::Error::other("the body's file ended early"));
                    }
                }
            }
        }
        conn.flush()
    }
}

/// send the head and body together without growing the head to hold both.
fn write_pair(conn: &mut impl Write, head: &[u8], body: &[u8]) -> io::Result<()> {
    let mut slices = &mut [io::IoSlice::new(head), io::IoSlice::new(body)][..];
    while !slices.is_empty() {
        match conn.write_vectored(slices) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "failed to write whole buffer",
                ));
            }
            Ok(n) => io::IoSlice::advance_slices(&mut slices, n),
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// How a pooled body is framed on its connection.
enum Frame {
    Chunked(Chunked<BufReader<DeadlineConn>>),
    Length(io::Take<BufReader<DeadlineConn>>),
}

/// A body that, once its last byte came off the connection, hands the
/// connection back to the pool for the next request to its server.
/// Dropped earlier, it closes the connection, which also tells the
/// server that the client went away.
struct Framed {
    frame: Option<Frame>,
    keep: Option<String>,
}

impl Framed {
    fn new(frame: Frame, keep: Option<String>) -> Self {
        Self {
            frame: Some(frame),
            keep,
        }
    }
}

impl Read for Framed {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match &mut self.frame {
            Some(Frame::Chunked(c)) => c.read(buf),
            Some(Frame::Length(t)) => {
                let n = t.read(buf)?;
                if n == 0 && !buf.is_empty() && t.limit() > 0 {
                    return Err(incomplete("connection closed inside a content-length body"));
                }
                Ok(n)
            }
            None => Ok(0),
        }
    }
}

impl Drop for Framed {
    fn drop(&mut self) {
        let (Some(addr), Some(frame)) = (self.keep.take(), self.frame.take()) else {
            return;
        };
        let reader = match frame {
            Frame::Chunked(c) if c.done => c.inner,
            Frame::Length(t) if t.limit() == 0 => t.into_inner(),
            _ => return,
        };
        // bytes past the response mean the connection lost its framing.
        if reader.buffer().is_empty()
            && let Conn::Tcp(stream) = reader.into_inner().conn
        {
            pool::keep(addr, stream);
        }
    }
}

/// Idle TCP connections, by server. Over a tailnet a new connection
/// costs a round trip to the other machine, as much as the request.
mod pool {
    use super::{Duration, Mutex, PoisonError, TcpStream};
    use std::time::SystemTime;

    /// How long a connection waits idle for its next request: less than
    /// the 10 s after which the server closes one that sends no request,
    /// so that a kept connection is one the server still holds.
    const IDLE_FOR: Duration = Duration::from_secs(8);
    /// The most idle connections kept for one server.
    const PER_SERVER: usize = 4;

    struct Idle {
        addr: String,
        stream: TcpStream,
        /// Wall-clock time, which unlike `Instant` on macOS goes on
        /// while the machine sleeps.
        since: SystemTime,
    }

    static IDLE: Mutex<Vec<Idle>> = Mutex::new(Vec::new());

    /// The connection to `addr` used last, if one still waits open.
    pub(super) fn take(addr: &str) -> Option<TcpStream> {
        let mut idle = IDLE.lock().unwrap_or_else(PoisonError::into_inner);
        idle.retain(fresh);
        while let Some(i) = idle.iter().rposition(|c| c.addr == addr) {
            let conn = idle.remove(i);
            if quiet(&conn.stream) {
                return Some(conn.stream);
            }
        }
        None
    }

    pub(super) fn keep(addr: String, stream: TcpStream) {
        let mut idle = IDLE.lock().unwrap_or_else(PoisonError::into_inner);
        idle.retain(fresh);
        if idle.iter().filter(|c| c.addr == addr).count() < PER_SERVER {
            idle.push(Idle {
                addr,
                stream,
                since: SystemTime::now(),
            });
        }
    }

    fn fresh(conn: &Idle) -> bool {
        conn.since.elapsed().is_ok_and(|age| age < IDLE_FOR)
    }

    /// Drops the idle connections to `addr` after one failed: they
    /// likely share its fate, as when the server restarted.
    pub(super) fn forget(addr: &str) {
        let mut idle = IDLE.lock().unwrap_or_else(PoisonError::into_inner);
        idle.retain(|c| c.addr != addr);
    }

    /// Whether the server has neither closed the connection nor sent
    /// anything unasked.
    fn quiet(stream: &TcpStream) -> bool {
        use rustix::net::{RecvFlags, recv};

        // probe without changing the blocking mode of the socket.
        matches!(
            recv(stream, &mut [0_u8], RecvFlags::PEEK | RecvFlags::DONTWAIT),
            Err(rustix::io::Errno::AGAIN)
        )
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::io::Write;
        use std::net::{Shutdown, TcpListener};

        #[test]
        fn probe_accepts_only_an_idle_connection() {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let mut stream = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            let (mut peer, _) = listener.accept().unwrap();
            let timeout = Some(Duration::from_secs(2));
            stream.set_read_timeout(timeout).unwrap();
            stream.set_write_timeout(timeout).unwrap();
            assert!(quiet(&stream));
            assert_eq!(stream.read_timeout().unwrap(), timeout);
            assert_eq!(stream.write_timeout().unwrap(), timeout);

            peer.write_all(b"x").unwrap();
            let mut byte = [0];
            assert_eq!(stream.peek(&mut byte).unwrap(), 1);
            assert!(!quiet(&stream));
            std::io::Read::read_exact(&mut stream, &mut byte).unwrap();
            assert_eq!(&byte, b"x");
            peer.shutdown(Shutdown::Write).unwrap();
            assert_eq!(stream.peek(&mut byte).unwrap(), 0);
            assert!(!quiet(&stream));
        }

        #[test]
        fn checkout_evicts_an_expired_connection() {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap().to_string();
            let stream = TcpStream::connect(&addr).unwrap();
            let (_peer, _) = listener.accept().unwrap();
            IDLE.lock().unwrap().push(Idle {
                addr: addr.clone(),
                stream,
                since: SystemTime::now() - IDLE_FOR,
            });
            assert!(take(&addr).is_none());
        }
    }
}

// enforce the absolute bound before every socket read, below chunk decoding.
struct DeadlineConn {
    conn: Conn,
    until: Option<Instant>,
    idle: Duration,
}

impl Read for DeadlineConn {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if let Some(until) = self.until {
            let remaining = until
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
                .ok_or_else(too_long)?;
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
    read_line_into(reader, &mut line)?;
    Ok(line)
}

fn read_line_into(reader: &mut impl BufRead, line: &mut String) -> io::Result<()> {
    line.clear();
    let n = reader.take((16 << 10) + 1).read_line(line)?;
    if line.len() > 16 << 10 {
        return Err(invalid("HTTP metadata line exceeds 16 KiB"));
    }
    if n == 0 || !line.ends_with('\n') {
        return Err(incomplete("connection closed before the response ended"));
    }
    line.truncate(line.trim_end_matches(['\r', '\n']).len());
    Ok(())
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

/// What the client needs of a response's headers.
struct Headers {
    framing: Framing,
    etag: Option<String>,
    lineage: Option<String>,
    /// Whether the server closes the connection after this response.
    close: bool,
    /// Whether the body is gzipped, which only a TCP request asks for.
    gzip: bool,
}

pub(crate) fn response_lineage(headers: &reqwest::header::HeaderMap) -> io::Result<Option<String>> {
    let mut values = headers.get_all("x-ev-lineage").iter();
    let Some(value) = values.next() else {
        return Ok(None);
    };
    if values.next().is_some() {
        return Err(invalid("duplicate X-Ev-Lineage header"));
    }
    lineage(value.as_bytes()).map(Some)
}

pub(crate) fn lineage(bytes: &[u8]) -> io::Result<String> {
    if bytes.is_empty() || !bytes.iter().all(|b| b.is_ascii_graphic() && *b != b',') {
        return Err(invalid("invalid X-Ev-Lineage header"));
    }
    Ok(String::from_utf8(bytes.to_vec()).expect("visible ASCII"))
}

/// Reads the headers up to the body.
fn read_headers(reader: &mut impl BufRead) -> io::Result<Headers> {
    let mut headers = Headers {
        framing: Framing::Close,
        etag: None,
        lineage: None,
        close: false,
        gzip: false,
    };
    let mut line = String::new();
    loop {
        read_line_into(reader, &mut line)?;
        if line.is_empty() {
            return Ok(headers);
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(invalid(&format!("bad header {line:?}")));
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("x-ev-lineage") {
            if headers.lineage.is_some() {
                return Err(invalid("duplicate X-Ev-Lineage header"));
            }
            headers.lineage = Some(lineage(value.as_bytes())?);
        } else if name.eq_ignore_ascii_case("etag") {
            headers.etag = Some(value.to_string());
        } else if name.eq_ignore_ascii_case("connection") {
            // a token list, which may also repeat across fields.
            headers.close |= value
                .split(',')
                .any(|token| token.trim().eq_ignore_ascii_case("close"));
        } else if name.eq_ignore_ascii_case("content-encoding") {
            headers.gzip = value.eq_ignore_ascii_case("gzip");
        } else if name.eq_ignore_ascii_case("transfer-encoding")
            && value.eq_ignore_ascii_case("chunked")
        {
            headers.framing = Framing::Chunked;
        } else if name.eq_ignore_ascii_case("content-length")
            && !matches!(headers.framing, Framing::Chunked)
        {
            let n = value.parse().map_err(|_| invalid("bad content length"))?;
            headers.framing = Framing::Length(n);
        }
    }
}

/// Decodes a chunked body.
struct Chunked<R> {
    inner: R,
    left: u64,
    done: bool,
    metadata: String,
}

impl<R: BufRead> Chunked<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            left: 0,
            done: false,
            metadata: String::new(),
        }
    }

    fn next_chunk(&mut self) -> io::Result<()> {
        read_line_into(&mut self.inner, &mut self.metadata)?;
        let size = self.metadata.split(';').next().unwrap_or_default().trim();
        self.left = u64::from_str_radix(size, 16).map_err(|_| invalid("bad chunk size"))?;
        if self.left == 0 {
            // a trailer section ends with an empty line.
            loop {
                read_line_into(&mut self.inner, &mut self.metadata)?;
                if self.metadata.is_empty() {
                    break;
                }
            }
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
            return Err(incomplete("connection closed inside a chunk"));
        }
        self.left -= n as u64;
        if self.left == 0 {
            // each chunk ends with CRLF.
            read_line_into(&mut self.inner, &mut self.metadata)?;
            if !self.metadata.is_empty() {
                return Err(invalid("bad chunk delimiter"));
            }
        }
        Ok(n)
    }
}

fn too_long() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "the request took too long")
}

/// A socket timeout surfaces as EAGAIN, whose text means nothing to a reader.
fn expired(error: io::Error) -> io::Error {
    if error.kind() == io::ErrorKind::WouldBlock {
        too_long()
    } else {
        error
    }
}

fn incomplete(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::UnexpectedEof, message.to_owned())
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_string())
}

/// Serves one request and returns its body as the server read it.
#[cfg(test)]
pub(crate) fn echo_body_once(listener: std::net::TcpListener) -> std::thread::JoinHandle<Vec<u8>> {
    std::thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(socket.try_clone().unwrap());
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line == "\r\n" {
                break;
            }
            if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        (&socket)
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}")
            .unwrap();
        body
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_short_gather_write_resumes_at_the_first_unsent_byte() {
        struct Script<'a> {
            steps: &'a [Result<usize, io::ErrorKind>],
            wire: Vec<u8>,
        }
        impl Write for Script<'_> {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                unreachable!()
            }
            fn flush(&mut self) -> io::Result<()> {
                unreachable!()
            }
            fn write_vectored(&mut self, slices: &[io::IoSlice<'_>]) -> io::Result<usize> {
                let (step, rest) = self.steps.split_first().unwrap();
                self.steps = rest;
                let n = (*step)?;
                let bytes = slices.iter().flat_map(|s| s.iter()).take(n);
                self.wire.extend(bytes);
                Ok(n)
            }
        }
        for last in [Ok(2), Ok(0), Err(io::ErrorKind::BrokenPipe)] {
            let steps = [Ok(2), Err(io::ErrorKind::Interrupted), Ok(3), last];
            let mut writer = Script {
                steps: &steps,
                wire: Vec::new(),
            };
            let result = write_pair(&mut writer, b"head", b"123");
            let expected = match last {
                Ok(0) => Err(io::ErrorKind::WriteZero),
                Ok(_) => Ok(()),
                Err(e) => Err(e),
            };
            assert_eq!(result.map_err(|e| e.kind()), expected);
            assert_eq!(
                writer.wire,
                if expected.is_ok() {
                    &b"head123"[..]
                } else {
                    b"head1"
                }
            );
            assert_eq!(writer.steps, []);
        }
    }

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
    fn a_too_long_socket_path_names_the_path() {
        let path = PathBuf::from(format!("/tmp/{}/ev.sock", "x".repeat(200)));
        let error = connect_socket(&path).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidInput);
        let message = error.to_string();
        assert!(message.contains(&*path.to_string_lossy()), "{message}");
        assert!(message.contains("EV_STATE"), "{message}");
    }

    #[test]
    fn refuses_a_truncated_chunk() {
        assert!(chunked("5\r\nhel").is_err());
        assert!(chunked("zz\r\n").is_err());
    }

    #[test]
    fn incomplete_response_metadata_and_chunk_payloads_report_unexpected_eof() {
        for raw in ["", "HTTP/1.1 200", "HTTP/1.1 200 OK\r"] {
            assert_eq!(
                read_status(&mut raw.as_bytes()).unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof,
                "status {raw:?}"
            );
        }
        for raw in ["", "Content-Length: 0\r\n", "X: value", "X: value\r\n\r"] {
            assert_eq!(
                read_headers(&mut raw.as_bytes()).err().unwrap().kind(),
                io::ErrorKind::UnexpectedEof,
                "header {raw:?}"
            );
        }
        for raw in [
            "",
            "1",
            "1\r\n",
            "2\r\nx",
            "1\r\nx",
            "1\r\nx\r",
            "1\r\nx\r\n",
            "0\r\n",
            "0\r\nTrailer: x",
            "0\r\nTrailer: x\r\n",
        ] {
            assert_eq!(
                chunked(raw).unwrap_err().kind(),
                io::ErrorKind::UnexpectedEof,
                "chunk {raw:?}"
            );
        }
    }

    #[test]
    fn complete_malformed_metadata_remains_invalid_data() {
        for raw in ["garbage\r\n", "HTTP/1.1 bad\r\n"] {
            assert_eq!(
                read_status(&mut raw.as_bytes()).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
        }
        for raw in ["bad header\r\n", "Content-Length: nope\r\n"] {
            assert_eq!(
                read_headers(&mut raw.as_bytes()).err().unwrap().kind(),
                io::ErrorKind::InvalidData
            );
        }
        for raw in ["zz\r\n", "1\r\nxmissing-delimiter\r\n0\r\n\r\n"] {
            assert_eq!(chunked(raw).unwrap_err().kind(), io::ErrorKind::InvalidData);
        }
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
        let headers = read_headers(&mut head).unwrap();
        assert!(matches!(headers.framing, Framing::Length(12)));
        assert!(headers.etag.is_none() && !headers.close);
        let mut head =
            "Transfer-Encoding: chunked\r\nContent-Length: 3\r\nEtag: \"ab\"\r\nConnection: close\r\n\r\n".as_bytes();
        let headers = read_headers(&mut head).unwrap();
        assert!(matches!(headers.framing, Framing::Chunked));
        assert_eq!(headers.etag.as_deref(), Some("\"ab\""));
        assert!(headers.close);
    }
}

#[cfg(test)]
mod deadline_tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn a_stalled_server_reads_as_a_timeout_both_ways() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("s");
        // connections wait in the backlog: accepted, in effect, and never served.
        let _listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        let endpoint = Endpoint::Socket(socket);
        let wait = Duration::from_millis(50);
        let reading = get(&endpoint, "/", "test", wait, wait).err().unwrap();
        let writing = post(&endpoint, "/", "test", &vec![0; 16 << 20], wait)
            .err()
            .unwrap();
        for error in [reading, writing] {
            assert_eq!(error.kind(), io::ErrorKind::TimedOut, "{error}");
            assert_eq!(error.to_string(), "the request took too long");
        }
    }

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
            assert_eq!(error.kind(), io::ErrorKind::TimedOut);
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

#[cfg(test)]
mod pool_tests {
    use super::*;
    use std::net::TcpListener;

    /// Reads one request head and answers it with `body`, keeping the
    /// connection open.
    fn answer(input: &mut BufReader<TcpStream>, body: &str) -> io::Result<()> {
        let length = body.len();
        reply(
            input,
            &format!("HTTP/1.1 200 OK\r\nContent-Length: {length}\r\n\r\n{body}"),
        )
    }

    /// Reads one request head and answers it with `raw`.
    fn reply(input: &mut BufReader<TcpStream>, raw: &str) -> io::Result<()> {
        loop {
            let mut line = String::new();
            if input.read_line(&mut line)? == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if line == "\r\n" {
                break;
            }
        }
        input.get_mut().write_all(raw.as_bytes())
    }

    fn accept(listener: &TcpListener) -> BufReader<TcpStream> {
        BufReader::new(listener.accept().unwrap().0)
    }

    fn fetch(endpoint: &Endpoint) -> String {
        let wait = (Duration::from_secs(10), Duration::from_secs(10));
        let mut response = request(endpoint, "GET", "/", "test", None, wait).unwrap();
        let mut body = String::new();
        response.body.read_to_string(&mut body).unwrap();
        body
    }

    fn server() -> (TcpListener, Endpoint) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = Endpoint::Tcp(listener.local_addr().unwrap().to_string());
        (listener, endpoint)
    }

    #[test]
    fn byte_upload_progress_matches_the_chunks_on_the_wire() {
        for size in [0, 64, 4096, CHUNK, CHUNK + 1] {
            let (listener, endpoint) = server();
            let task = echo_body_once(listener);
            let bytes: Vec<_> = (0..=255u8).cycle().take(size).collect();
            let mut reports = Vec::new();
            let body = Body {
                content_type: "application/octet-stream",
                source: Source::Bytes(&bytes),
                progress: &mut |n| reports.push(n),
            };
            let wait = Duration::from_secs(3);
            assert_eq!(
                upload(&endpoint, "/fixture", "test", body, (wait, wait), None)
                    .unwrap()
                    .status,
                200
            );
            assert_eq!(task.join().unwrap(), bytes);
            let expected: Vec<_> = (0..size)
                .step_by(CHUNK)
                .map(|n| size.min(n + CHUNK))
                .collect();
            assert_eq!(reports, expected);
        }
    }

    #[test]
    fn file_bodies_are_sent_whole_without_loading_them() {
        let mut file = tempfile::tempfile().unwrap();
        let data: Vec<u8> = (0..=255u8).cycle().take(300_000).collect();
        file.write_all(&data).unwrap();
        file.write_all(b"not sent").unwrap();
        std::io::Seek::rewind(&mut file).unwrap();
        let (listener, endpoint) = server();
        let server = super::echo_body_once(listener);
        let mut sent = 0;
        let body = Body {
            content_type: "application/x-tar",
            source: Source::File(&file, data.len() as u64),
            progress: &mut |written| sent = written,
        };
        let wait = (Duration::from_secs(10), Duration::from_secs(10));
        request(&endpoint, "PUT", "/", "test", Some(body), wait).unwrap();
        assert_eq!(server.join().unwrap(), data);
        assert_eq!(sent, data.len());
    }

    #[test]
    fn a_file_body_retried_on_a_new_connection_is_sent_whole() {
        let mut file = tempfile::tempfile().unwrap();
        // more than loopback buffers hold, so the reset meets the body.
        let data: Vec<u8> = (0..=255u8).cycle().take(32 << 20).collect();
        file.write_all(&data).unwrap();
        std::io::Seek::rewind(&mut file).unwrap();
        let (listener, endpoint) = server();
        let task = std::thread::spawn(move || {
            let mut conn = accept(&listener);
            answer(&mut conn, "warm").unwrap();
            // take the head and part of the body, then reset the connection.
            let mut line = String::new();
            while line != "\r\n" {
                line.clear();
                conn.read_line(&mut line).unwrap();
            }
            conn.read_exact(&mut vec![0; CHUNK]).unwrap();
            drop(conn);
            super::echo_body_once(listener).join().unwrap()
        });
        assert_eq!(fetch(&endpoint), "warm");
        let body = Body {
            content_type: "application/x-tar",
            source: Source::File(&file, data.len() as u64),
            progress: &mut |_| {},
        };
        let wait = (Duration::from_secs(10), Duration::from_secs(10));
        request(&endpoint, "PUT", "/", "test", Some(body), wait).unwrap();
        let received = task.join().unwrap();
        assert!(received == data, "received {} bytes", received.len());
    }

    #[test]
    fn connection_close_is_recognized_in_token_lists() {
        for raw in [
            "Connection: keep-alive, close\r\n\r\n",
            "Connection: Close, upgrade\r\n\r\n",
            "Connection: keep-alive,\tCLOSE \r\n\r\n",
            "Connection: close\r\nConnection: upgrade\r\n\r\n",
        ] {
            let headers = read_headers(&mut raw.as_bytes()).unwrap();
            assert!(headers.close, "{raw:?}");
        }
        let headers = read_headers(&mut "Connection: x-close, upgrade\r\n\r\n".as_bytes()).unwrap();
        assert!(!headers.close);
    }

    #[test]
    fn informational_responses_precede_the_final_response() {
        let (listener, endpoint) = server();
        let task = std::thread::spawn(move || {
            let mut conn = accept(&listener);
            reply(
                &mut conn,
                "HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 103 Early Hints\r\nLink: </a.css>; rel=preload\r\n\r\nHTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello",
            )
            .unwrap();
        });
        assert_eq!(fetch(&endpoint), "hello");
        task.join().unwrap();
    }

    #[test]
    fn bodyless_gzip_responses_read_as_empty() {
        for status in ["204 No Content", "304 Not Modified"] {
            let (listener, endpoint) = server();
            let raw = format!("HTTP/1.1 {status}\r\nContent-Encoding: gzip\r\n\r\n");
            let task = std::thread::spawn(move || {
                let mut conn = accept(&listener);
                reply(&mut conn, &raw).unwrap();
            });
            assert_eq!(fetch(&endpoint), "", "{status}");
            task.join().unwrap();
        }
    }

    #[test]
    fn bodyless_mutations_are_not_replayed_after_a_lost_response() {
        for method in ["POST", "DELETE"] {
            let (listener, endpoint) = server();
            let task = std::thread::spawn(move || {
                let mut conn = accept(&listener);
                answer(&mut conn, "warm").unwrap();
                // accept the mutation, then drop the connection unanswered.
                let mut line = String::new();
                while conn.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
                    line.clear();
                }
                drop(conn);
                listener.set_nonblocking(true).unwrap();
                std::thread::sleep(Duration::from_millis(300));
                // a replay would arrive on a new connection.
                listener.accept().is_ok()
            });
            assert_eq!(fetch(&endpoint), "warm");
            let wait = (Duration::from_secs(2), Duration::from_secs(2));
            assert!(request(&endpoint, method, "/", "test", None, wait).is_err());
            assert!(
                !task.join().unwrap(),
                "{method} was replayed after acceptance"
            );
        }
    }

    #[test]
    fn requests_share_a_connection_read_to_its_end() {
        let (listener, endpoint) = server();
        let task = std::thread::spawn(move || {
            let mut conn = accept(&listener);
            answer(&mut conn, "one").unwrap();
            answer(&mut conn, "two").unwrap();
        });
        assert_eq!(fetch(&endpoint), "one");
        assert_eq!(fetch(&endpoint), "two");
        task.join().unwrap();
    }

    #[test]
    fn bodies_framed_every_way_hand_back_their_connection() {
        let (listener, endpoint) = server();
        let task = std::thread::spawn(move || {
            let mut conn = accept(&listener);
            reply(
                &mut conn,
                "HTTP/1.1 304 Not Modified\r\nETag: \"a\"\r\n\r\n",
            )
            .unwrap();
            let chunked = "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n";
            reply(
                &mut conn,
                &format!("{chunked}3\r\none\r\n0\r\nX: y\r\n\r\n"),
            )
            .unwrap();
            answer(&mut conn, "two").unwrap();
        });
        let wait = Duration::from_secs(10);
        let response = get_unless(&endpoint, "/", "test", Some("\"a\""), wait).unwrap();
        assert_eq!(response.status, 304);
        drop(response);
        assert_eq!(fetch(&endpoint), "one");
        assert_eq!(fetch(&endpoint), "two");
        task.join().unwrap();
    }

    #[test]
    fn a_connection_the_server_closes_is_not_reused() {
        let (listener, endpoint) = server();
        let task = std::thread::spawn(move || {
            let mut first = accept(&listener);
            let close = "HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\none";
            reply(&mut first, close).unwrap();
            answer(&mut accept(&listener), "two").unwrap();
            assert_eq!(first.read(&mut [0]).unwrap(), 0);
        });
        assert_eq!(fetch(&endpoint), "one");
        assert_eq!(fetch(&endpoint), "two");
        task.join().unwrap();
    }

    #[test]
    fn a_body_dropped_early_closes_its_connection() {
        let (listener, endpoint) = server();
        let task = std::thread::spawn(move || {
            // a body of which only part has come.
            let mut first = accept(&listener);
            let mut line = String::new();
            while line != "\r\n" {
                line.clear();
                first.read_line(&mut line).unwrap();
            }
            write!(
                first.get_mut(),
                "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\n01234"
            )
            .unwrap();
            let mut second = accept(&listener);
            answer(&mut second, "two").unwrap();
            // the first connection closed without another request.
            assert_eq!(first.read(&mut [0]).unwrap(), 0);
        });
        let wait = (Duration::from_secs(10), Duration::from_secs(10));
        let mut response = request(&endpoint, "GET", "/", "test", None, wait).unwrap();
        response.body.read_exact(&mut [0; 4]).unwrap();
        drop(response);
        assert_eq!(fetch(&endpoint), "two");
        task.join().unwrap();
    }

    #[test]
    fn a_get_moves_on_from_a_connection_the_server_closed() {
        let (listener, endpoint) = server();
        let task = std::thread::spawn(move || {
            answer(&mut accept(&listener), "one").unwrap();
            answer(&mut accept(&listener), "two").unwrap();
        });
        assert_eq!(fetch(&endpoint), "one");
        assert_eq!(fetch(&endpoint), "two");
        task.join().unwrap();
    }

    #[test]
    fn truncated_content_length_is_not_success_or_a_reusable_connection() {
        let (listener, endpoint) = server();
        let task = std::thread::spawn(move || {
            reply(
                &mut accept(&listener),
                "HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\n{}",
            )
            .unwrap();
            answer(&mut accept(&listener), "next").unwrap();
        });
        let mut response = get(
            &endpoint,
            "/",
            "test",
            Duration::from_secs(2),
            Duration::from_secs(2),
        )
        .unwrap();
        assert_eq!(response.body.read(&mut []).unwrap(), 0);
        assert_eq!(
            response
                .body
                .read_to_end(&mut Vec::new())
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof
        );
        drop(response);
        assert_eq!(fetch(&endpoint), "next");
        task.join().unwrap();
    }

    #[test]
    fn eof_does_not_replay_an_accepted_mutation_on_a_pooled_connection() {
        for response in ["", "HTTP/1.1 200 OK\r\nContent-Length:"] {
            let (listener, endpoint) = server();
            let (returned, wait_returned) = std::sync::mpsc::channel();
            let task = std::thread::spawn(move || {
                let mut conn = accept(&listener);
                answer(&mut conn, "warm").unwrap();
                reply(&mut conn, "").unwrap();
                let mut body = [0; 2];
                conn.read_exact(&mut body).unwrap();
                assert_eq!(&body, b"{}");
                conn.get_mut().write_all(response.as_bytes()).unwrap();
                drop(conn);
                wait_returned.recv_timeout(Duration::from_secs(2)).unwrap();
                listener.set_nonblocking(true).unwrap();
                assert!(
                    matches!(listener.accept(),Err(error) if error.kind()==io::ErrorKind::WouldBlock),
                    "a fully sent mutation must not be replayed after EOF"
                );
            });
            assert_eq!(fetch(&endpoint), "warm");
            let error = post(
                &endpoint,
                "/mutate",
                "test",
                b"{}",
                Duration::from_millis(500),
            )
            .err()
            .expect("truncated response must fail");
            returned.send(()).unwrap();
            assert_eq!(error.kind(), io::ErrorKind::UnexpectedEof);
            task.join().unwrap();
        }
    }

    #[test]
    fn a_get_moves_on_from_a_connection_that_stopped_answering() {
        let (listener, endpoint) = server();
        let task = std::thread::spawn(move || {
            let mut first = accept(&listener);
            answer(&mut first, "one").unwrap();
            // the first connection stays open and silent, as one to a
            // machine that went away would.
            answer(&mut accept(&listener), "two").unwrap();
            drop(first);
        });
        assert_eq!(fetch(&endpoint), "one");
        let start = Instant::now();
        assert_eq!(fetch(&endpoint), "two");
        assert!(start.elapsed() < REUSED_WAIT + Duration::from_secs(2));
        task.join().unwrap();
    }
}

#[cfg(test)]
mod gzip_tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::net::TcpListener;
    use std::os::unix::net::UnixListener;

    /// Reads a request head and answers whether it asked for gzip.
    fn asks_gzip(input: &mut impl BufRead) -> bool {
        let mut gzip = false;
        loop {
            let mut line = String::new();
            input.read_line(&mut line).unwrap();
            if line == "\r\n" {
                return gzip;
            }
            gzip |= line.eq_ignore_ascii_case("accept-encoding: gzip\r\n");
        }
    }

    fn gzipped(text: &str) -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(text.as_bytes()).unwrap();
        encoder.finish().unwrap()
    }

    fn get(endpoint: &Endpoint) -> Response {
        let wait = (Duration::from_secs(10), Duration::from_secs(10));
        request(endpoint, "GET", "/", "test", None, wait).unwrap()
    }

    #[test]
    fn tcp_answers_arrive_gzipped_and_keep_their_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = Endpoint::Tcp(listener.local_addr().unwrap().to_string());
        let task = std::thread::spawn(move || {
            let mut conn = BufReader::new(listener.accept().unwrap().0);
            for text in ["one", "two"] {
                assert!(asks_gzip(&mut conn));
                let body = gzipped(text);
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                conn.get_mut().write_all(head.as_bytes()).unwrap();
                conn.get_mut().write_all(&body).unwrap();
            }
        });
        for want in ["one", "two"] {
            let mut text = String::new();
            get(&endpoint).body.read_to_string(&mut text).unwrap();
            assert_eq!(text, want);
        }
        task.join().unwrap();
    }

    #[test]
    fn gzipped_streams_deliver_each_flushed_frame() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = Endpoint::Tcp(listener.local_addr().unwrap().to_string());
        let (next, wait) = std::sync::mpsc::channel::<()>();
        let task = std::thread::spawn(move || {
            let mut conn = BufReader::new(listener.accept().unwrap().0);
            asks_gzip(&mut conn);
            let head =
                "HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nTransfer-Encoding: chunked\r\n\r\n";
            conn.get_mut().write_all(head.as_bytes()).unwrap();
            let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
            for frame in ["{\"seq\":1}\n", "{\"seq\":2}\n"] {
                encoder.write_all(frame.as_bytes()).unwrap();
                encoder.flush().unwrap();
                let bytes = std::mem::take(encoder.get_mut());
                write!(conn.get_mut(), "{:x}\r\n", bytes.len()).unwrap();
                conn.get_mut().write_all(&bytes).unwrap();
                conn.get_mut().write_all(b"\r\n").unwrap();
                // the client must see this frame before the next comes.
                wait.recv().unwrap();
            }
        });
        let mut body = get(&endpoint).body;
        for want in ["{\"seq\":1}\n", "{\"seq\":2}\n"] {
            let mut line = String::new();
            body.read_line(&mut line).unwrap();
            assert_eq!(line, want);
            next.send(()).unwrap();
        }
        task.join().unwrap();
    }

    #[test]
    fn the_local_socket_asks_for_plain_answers() {
        let path = std::env::temp_dir().join(format!("ev-gzip-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let task = std::thread::spawn(move || {
            let mut conn = BufReader::new(listener.accept().unwrap().0);
            let gzip = asks_gzip(&mut conn);
            conn.get_mut()
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                .unwrap();
            gzip
        });
        let mut text = String::new();
        get(&Endpoint::Socket(path.clone()))
            .body
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "ok");
        assert!(!task.join().unwrap());
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod get_on_tests {
    use super::*;
    use std::net::TcpListener;

    fn read_head(input: &mut impl BufRead) -> String {
        let mut head = String::new();
        while !head.ends_with("\r\n\r\n") {
            assert_ne!(input.read_line(&mut head).unwrap(), 0);
        }
        head
    }

    #[test]
    fn sends_exactly_its_head_and_never_keeps_the_connection() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let conn = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
        let task = std::thread::spawn(move || {
            let mut input = BufReader::new(listener.accept().unwrap().0);
            let head = read_head(&mut input);
            let answer = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok";
            input.get_mut().write_all(answer).unwrap();
            // a keep-alive answer still ends in a close.
            assert_eq!(input.read(&mut [0]).unwrap(), 0);
            head
        });
        let until = Instant::now() + Duration::from_secs(5);
        let answer = get_on(Conn::Tcp(conn), "/x", "h.sock", Some("Basic a"), 2, until).unwrap();
        assert_eq!(answer, (200, b"ok".to_vec()));
        assert_eq!(
            task.join().unwrap(),
            "GET /x HTTP/1.1\r\nHost: h.sock\r\nConnection: close\r\nAuthorization: Basic a\r\n\r\n"
        );
        let (conn, _peer) = UnixStream::pair().unwrap();
        assert!(get_on(Conn::Unix(conn), "/x", "h", Some("a\r\nb: c"), 2, until).is_err());
    }

    #[test]
    fn limits_the_body_however_it_is_framed() {
        let answer = |raw: &'static [u8], limit| {
            let (conn, peer) = UnixStream::pair().unwrap();
            let task = std::thread::spawn(move || {
                let mut input = BufReader::new(peer);
                read_head(&mut input);
                input.get_mut().write_all(raw).unwrap();
            });
            let until = Instant::now() + Duration::from_secs(5);
            let answer = get_on(Conn::Unix(conn), "/", "h", None, limit, until);
            task.join().unwrap();
            answer
        };
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n3\r\nabc\r\n0\r\n\r\n";
        assert_eq!(answer(chunked, 3).unwrap(), (200, b"abc".to_vec()));
        assert!(answer(chunked, 2).is_err());
        assert!(answer(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n1234", 3).is_err());
        assert!(answer(b"HTTP/1.1 200 OK\r\n\r\n1234", 3).is_err());
        assert!(answer(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\n12", 4).is_err());
    }

    #[test]
    fn trickled_bytes_do_not_extend_the_deadline() {
        let (conn, mut peer) = UnixStream::pair().unwrap();
        let task = std::thread::spawn(move || {
            for byte in b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\n\r\nabc" {
                if peer.write_all(&[*byte]).is_err() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(15));
            }
        });
        let start = Instant::now();
        let until = start + Duration::from_millis(100);
        assert!(get_on(Conn::Unix(conn), "/", "h", None, 3, until).is_err());
        assert!(start.elapsed() < Duration::from_millis(500));
        task.join().unwrap();
    }
}

#[cfg(test)]
mod workload_perf;

#[cfg(test)]
mod line_tests;
