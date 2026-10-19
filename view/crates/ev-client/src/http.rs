//! Just enough HTTP/1.1 for the ev API: one request per connection, a
//! response body framed by `Content-Length`, chunked encoding, or the end
//! of the connection.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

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
    request(
        endpoint,
        "POST",
        path,
        client,
        Some(body),
        (timeout, timeout),
    )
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

fn request(
    endpoint: &Endpoint,
    method: &str,
    path: &str,
    client: &str,
    body: Option<Body>,
    (head, idle): (Duration, Duration),
) -> io::Result<Response> {
    let mut conn: Box<dyn Conn> = match endpoint {
        Endpoint::Socket(path) => Box::new(UnixStream::connect(path)?),
        Endpoint::Tcp(addr) => {
            let stream = connect(addr)?;
            stream.set_nodelay(true)?;
            Box::new(stream)
        }
    };
    let host = match endpoint {
        Endpoint::Socket(_) => "ev",
        Endpoint::Tcp(addr) => addr.as_str(),
    };
    conn.set_read_timeout(Some(head))?;
    // a peer that stops reading fails a request instead of holding it,
    // as an upload to a machine that went away would.
    conn.set_write_timeout(Some(head))?;
    write!(
        conn,
        "{method} {path} HTTP/1.1\r\nHost: {host}\r\nX-Ev-Client: {client}\r\nAccept: application/json\r\nConnection: close\r\n"
    )?;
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

    let mut reader = BufReader::new(TimeoutSwitch {
        conn,
        idle: Some(idle),
        switched: false,
    });
    let status = read_status(&mut reader)?;
    let framing = read_headers(&mut reader)?;
    reader.get_mut().switch();
    let body: Box<dyn BufRead + Send> = match framing {
        Framing::Chunked => Box::new(BufReader::new(Chunked::new(reader))),
        Framing::Length(n) => Box::new(BufReader::new(reader.take(n))),
        Framing::Close => Box::new(reader),
    };
    Ok(Response { status, body })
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

/// Moves the connection from the head timeout to the idle timeout once
/// the head is read.
struct TimeoutSwitch {
    conn: Box<dyn Conn>,
    idle: Option<Duration>,
    switched: bool,
}

impl TimeoutSwitch {
    fn switch(&mut self) {
        if !self.switched {
            self.switched = true;
            // macos refuses the change with EINVAL once the peer has closed,
            // which a short response with Connection: close often has; the
            // rest of the body is then already buffered by the kernel.
            let _ = self.conn.set_read_timeout(self.idle);
        }
    }
}

impl Read for TimeoutSwitch {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.conn.read(buf)
    }
}

enum Framing {
    Chunked,
    Length(u64),
    Close,
}

fn read_line(reader: &mut impl BufRead) -> io::Result<String> {
    let mut line = String::new();
    if reader.read_line(&mut line)? == 0 {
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

fn read_headers(reader: &mut impl BufRead) -> io::Result<Framing> {
    let mut framing = Framing::Close;
    loop {
        let line = read_line(reader)?;
        if line.is_empty() {
            return Ok(framing);
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(invalid(&format!("bad header {line:?}")));
        };
        let value = value.trim();
        if name.eq_ignore_ascii_case("transfer-encoding") && value.eq_ignore_ascii_case("chunked") {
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
    fn reads_status_and_framing() {
        let mut head = "HTTP/1.1 409 Conflict\r\nContent-Length: 12\r\nX: y\r\n\r\n".as_bytes();
        assert_eq!(read_status(&mut head).unwrap(), 409);
        assert!(matches!(
            read_headers(&mut head).unwrap(),
            Framing::Length(12)
        ));
        let mut head = "Transfer-Encoding: chunked\r\nContent-Length: 3\r\n\r\n".as_bytes();
        assert!(matches!(read_headers(&mut head).unwrap(), Framing::Chunked));
    }
}
