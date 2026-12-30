//! TLS and bearer HTTP transport. Socket and unauthenticated tailnet traffic
//! retain the small synchronous transport in the parent module.
use std::io::{self, BufReader, Read};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use bytes::Bytes;
use tokio::runtime::Runtime;
use tokio_util::sync::CancellationToken;

use super::{Body, Head, Response};
use crate::raw_follow::builder;

pub(crate) fn runtime() -> io::Result<&'static Runtime> {
    static RUNTIME: OnceLock<Result<Runtime, String>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(1)
                .thread_name("ev-client-http")
                .enable_all()
                .build()
                .map_err(|error| error.to_string())
        })
        .as_ref()
        .map_err(|error| io::Error::other(error.clone()))
}

// reqwest pools per host, so every origin shares one client.
fn client() -> io::Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<reqwest::Client> = OnceLock::new();
    if let Some(client) = CLIENT.get() {
        return Ok(client);
    }
    let _entered = runtime()?.enter();
    let client = builder().build().map_err(http_error)?;
    Ok(CLIENT.get_or_init(|| client))
}

/// Sends a request; once `stop` is cancelled, its waits for the answer
/// and for each read of the body end at once.
pub(super) fn send(
    origin: &str,
    token: &str,
    head: &Head<'_>,
    body: Option<Body<'_>>,
    waits: (Duration, Duration),
    total: Option<Duration>,
    stop: Option<&CancellationToken>,
) -> io::Result<Response> {
    send_with(client()?, origin, token, head, body, waits, total, stop)
}

#[allow(clippy::too_many_arguments)] // the request, its waits, and its stop.
fn send_with(
    client: &reqwest::Client,
    origin: &str,
    token: &str,
    head: &Head<'_>,
    body: Option<Body<'_>>,
    (head_wait, idle): (Duration, Duration),
    total: Option<Duration>,
    stop: Option<&CancellationToken>,
) -> io::Result<Response> {
    let runtime = runtime()?;
    let method = reqwest::Method::from_bytes(head.method.as_bytes()).map_err(io::Error::other)?;
    let mut request = client
        .request(
            method,
            format!("{}{}", origin.trim_end_matches('/'), head.path),
        )
        .header("X-Ev-Client", head.client)
        .header("Accept", "application/json");
    if !token.is_empty() {
        request = request.bearer_auth(token);
    }
    if let Some(tag) = head.unless {
        request = request.header("If-None-Match", tag);
    }
    let mut progress = None;
    if let Some(body) = body {
        let length = body.source.len();
        let content = match body.source {
            super::Source::Bytes(bytes) => reqwest::Body::from(bytes.to_vec()),
            // streamed from the file, never held in memory.
            super::Source::File(file, _) => {
                reqwest::Body::from(tokio::fs::File::from_std(file.try_clone()?))
            }
        };
        request = request
            .header("Content-Type", body.content_type)
            .header("Content-Length", length)
            .body(content);
        progress = Some((body.progress, usize::try_from(length).unwrap_or(usize::MAX)));
    }
    // header, read-idle, and total timeouts are distinct. A healthy event
    // stream has no total deadline and remains open across keep-alives.
    let until = total.map(|total| Instant::now() + total);
    let response = runtime.block_on(until_stopped(stop, async {
        tokio::time::timeout(
            total.map_or(head_wait, |total| total.min(head_wait)),
            request.send(),
        )
        .await
        .map_err(|_| timed_out())?
        .map_err(http_error)
    }))?;
    if let Some((report, bytes)) = progress {
        report(bytes);
    }
    let status = response.status().as_u16();
    let etag = response
        .headers()
        .get("ETag")
        .and_then(|tag| tag.to_str().ok())
        .map(str::to_owned);
    let lineage = super::response_lineage(response.headers())?;
    Ok(Response {
        status,
        etag,
        lineage,
        body: Box::new(BufReader::new(RemoteBody {
            runtime,
            response,
            buffered: Bytes::new(),
            idle,
            until,
            stop: stop.cloned(),
        })),
    })
}

struct RemoteBody {
    runtime: &'static Runtime,
    response: reqwest::Response,
    buffered: Bytes,
    idle: Duration,
    until: Option<Instant>,
    stop: Option<CancellationToken>,
}

impl Read for RemoteBody {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        while self.buffered.is_empty() {
            let wait = match self.until {
                Some(until) => self.idle.min(
                    until
                        .checked_duration_since(Instant::now())
                        .ok_or_else(timed_out)?,
                ),
                None => self.idle,
            };
            let chunk = self
                .runtime
                .block_on(until_stopped(self.stop.as_ref(), async {
                    tokio::time::timeout(wait, self.response.chunk())
                        .await
                        .map_err(|_| timed_out())?
                        .map_err(http_error)
                }))?;
            let Some(chunk) = chunk else {
                return Ok(0);
            };
            self.buffered = chunk;
        }
        let count = out.len().min(self.buffered.len());
        out[..count].copy_from_slice(&self.buffered.split_to(count));
        Ok(count)
    }
}

/// `work`, unless `stop` is cancelled first.
async fn until_stopped<T>(
    stop: Option<&CancellationToken>,
    work: impl Future<Output = io::Result<T>>,
) -> io::Result<T> {
    match stop {
        Some(stop) => tokio::select! {
            () = stop.cancelled() => Err(crate::stop::stopped()),
            result = work => result,
        },
        None => work.await,
    }
}

fn timed_out() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "the request took too long")
}
fn http_error(error: reqwest::Error) -> io::Error {
    let kind = if error.is_timeout() {
        io::ErrorKind::TimedOut
    } else {
        io::ErrorKind::Other
    };
    // reqwest's own message omits why, such as a refused connection.
    let Some(mut cause) = std::error::Error::source(&error) else {
        return io::Error::new(kind, error);
    };
    while let Some(source) = cause.source() {
        cause = source;
    }
    io::Error::new(kind, format!("{error}: {cause}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::Arc;

    fn request(reader: &mut impl BufRead) -> String {
        let mut head = String::new();
        loop {
            let mut line = String::new();
            assert_ne!(reader.read_line(&mut line).unwrap(), 0);
            head.push_str(&line);
            if line == "\r\n" {
                return head;
            }
        }
    }

    #[test]
    fn remote_file_bodies_stream_with_their_length() {
        let mut file = tempfile::tempfile().unwrap();
        let data = vec![7u8; 200_000];
        file.write_all(&data).unwrap();
        std::io::Seek::rewind(&mut file).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = super::super::echo_body_once(listener);
        let head = Head {
            method: "PUT",
            path: "/v1/volumes/h",
            client: "test",
            unless: None,
        };
        let body = Body {
            content_type: "application/x-tar",
            source: super::super::Source::File(&file, data.len() as u64),
            progress: &mut |_| {},
        };
        let wait = (Duration::from_secs(5), Duration::from_secs(5));
        send(&origin, "token", &head, Some(body), wait, None, None).unwrap();
        assert_eq!(server.join().unwrap(), data);
    }

    const WATCHDOG: Duration = Duration::from_secs(30);

    fn stall_upload(listener: &TcpListener, start: Instant) -> TcpStream {
        let socket = loop {
            match listener.accept() {
                Ok((socket, _)) => break socket,
                Err(error) => assert_eq!(error.kind(), io::ErrorKind::WouldBlock),
            }
            assert!(start.elapsed() < WATCHDOG, "no connection");
            std::thread::sleep(Duration::from_millis(5));
        };
        socket.set_nonblocking(false).unwrap();
        socket.set_read_timeout(Some(WATCHDOG)).unwrap();
        // read the head and leave the body stalled.
        let head = request(&mut BufReader::new(&socket));
        assert!(head.starts_with("POST /v1/sessions/s/incarnations/i/blobs "));
        socket
    }

    #[test]
    fn stop_reaches_a_guarded_upload_during_a_remote_write() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let endpoint = crate::Endpoint::Remote {
            url: format!("http://{}", listener.local_addr().unwrap()),
            token: "test".into(),
        };
        let client = crate::Client::new(endpoint, "test");
        let stop = crate::Stop::new();
        let (done, result) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let start = Instant::now();
            scope.spawn(|| {
                let bytes = vec![7u8; 16 << 20];
                let reply =
                    client.upload_guarded_until("s", "i", "image/png", &bytes, &mut |_| {}, &stop);
                let _ = done.send(reply);
            });
            let _peer = stall_upload(&listener, start);
            stop.stop();
            let error = result
                .recv_timeout(Duration::from_secs(3))
                .unwrap()
                .unwrap_err();
            assert!(
                matches!(error, crate::Error::Io(e) if e.kind() == io::ErrorKind::ConnectionAborted)
            );
        });
    }

    #[test]
    fn a_stalled_body_ends_at_the_wait_the_total_or_the_stop() {
        let short = Duration::from_millis(500);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let data = vec![7u8; 16 << 20];
        let upload = |wait, total, stop: &CancellationToken| {
            let head = Head {
                method: "POST",
                path: "/v1/sessions/s/incarnations/i/blobs",
                client: "test",
                unless: None,
            };
            let body = Body {
                content_type: "image/png",
                source: super::super::Source::Bytes(&data),
                progress: &mut |_| {},
            };
            let waits = (wait, Duration::from_secs(5));
            send(
                &origin,
                "token",
                &head,
                Some(body),
                waits,
                total,
                Some(stop),
            )
            .err()
            .expect("the server never answers")
        };
        for (case, wait, total, cancel) in [
            // a body adds nothing to the wait the caller gave.
            ("wait", short, None, false),
            ("total", WATCHDOG, Some(short), false),
            ("stop", WATCHDOG, None, true),
        ] {
            let stop = CancellationToken::new();
            let start = Instant::now();
            let error = std::thread::scope(|scope| {
                // a failure below ends the upload too, before the scope waits for it.
                let _stop = stop.clone().drop_guard();
                let uploading = scope.spawn(|| upload(wait, total, &stop));
                let _peer = stall_upload(&listener, start);
                if cancel {
                    stop.cancel();
                }
                uploading.join().unwrap()
            });
            let expected = if cancel {
                crate::stop::stopped()
            } else {
                timed_out()
            };
            assert_eq!(error.to_string(), expected.to_string(), "{case}");
            assert!(start.elapsed() < WATCHDOG, "{case}");
        }
    }

    #[test]
    fn successive_bearer_requests_reuse_the_connection_without_reusing_credentials() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(3)))
                .unwrap();
            let mut reader = BufReader::new(socket.try_clone().unwrap());
            for token in ["first-secret", "second-secret"] {
                let head = request(&mut reader).to_ascii_lowercase();
                assert!(head.contains(&format!("authorization: bearer {token}\r\n")));
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}")
                    .unwrap();
            }
        });
        let head = Head {
            method: "GET",
            path: "/v1/info",
            client: "test",
            unless: None,
        };
        for token in ["first-secret", "second-secret"] {
            let mut response = send(
                &origin,
                token,
                &head,
                None,
                (Duration::from_secs(2), Duration::from_secs(2)),
                None,
                None,
            )
            .unwrap();
            let mut body = String::new();
            response.body.read_to_string(&mut body).unwrap();
            assert_eq!(body, "{}");
        }
        server.join().unwrap();
    }

    #[test]
    fn an_unreachable_origin_names_the_cause() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let head = Head {
            method: "GET",
            path: "/v1/info",
            client: "test",
            unless: None,
        };
        let wait = (Duration::from_secs(2), Duration::from_secs(2));
        let error = send(&origin, "", &head, None, wait, None, None)
            .err()
            .expect("nothing listens");
        let refused = io::Error::from(io::ErrorKind::ConnectionRefused).to_string();
        let message = error.to_string();
        assert!(
            message.contains(&origin) && message.to_lowercase().contains(&refused.to_lowercase()),
            "{message}"
        );
    }

    #[test]
    fn bearer_redirects_are_not_followed() {
        let destination = TcpListener::bind("127.0.0.1:0").unwrap();
        destination.set_nonblocking(true).unwrap();
        let redirected = format!("http://{}", destination.local_addr().unwrap());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let _ = request(&mut BufReader::new(socket.try_clone().unwrap()));
            write!(socket, "HTTP/1.1 302 Found\r\nLocation: {redirected}/v1/info\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
        });
        let head = Head {
            method: "GET",
            path: "/v1/info",
            client: "test",
            unless: None,
        };
        let response = send(
            &origin,
            "secret",
            &head,
            None,
            (Duration::from_secs(2), Duration::from_secs(2)),
            None,
            None,
        )
        .unwrap();
        assert_eq!(response.status, 302);
        server.join().unwrap();
        assert_eq!(
            destination.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }

    fn tls() -> (Arc<rustls::ServerConfig>, reqwest::Certificate) {
        let rcgen::CertifiedKey { cert, signing_key } =
            rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let certificate = reqwest::Certificate::from_der(cert.der()).unwrap();
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(
            rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            rustls::pki_types::PrivatePkcs8KeyDer::from(signing_key.serialize_der()).into(),
        )
        .unwrap();
        (Arc::new(config), certificate)
    }

    fn tls_stream(
        config: Arc<rustls::ServerConfig>,
        socket: TcpStream,
    ) -> rustls::StreamOwned<rustls::ServerConnection, TcpStream> {
        socket
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        rustls::StreamOwned::new(rustls::ServerConnection::new(config).unwrap(), socket)
    }

    #[test]
    fn trusted_tls_bearer_stream_uses_idle_timeout_rather_than_total_timeout() {
        let (tls, certificate) = tls();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!(
            "https://localhost:{}",
            listener.local_addr().unwrap().port()
        );
        let runtime = runtime().unwrap();
        let client = {
            let _entered = runtime.enter();
            builder().add_root_certificate(certificate).build().unwrap()
        };
        let server = std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            let mut stream = BufReader::new(tls_stream(tls, socket));
            let head = request(&mut stream).to_ascii_lowercase();
            assert!(head.contains("authorization: bearer tls-secret\r\n"));
            stream.get_mut().write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n").unwrap();
            stream.get_mut().flush().unwrap();
            for letter in b"abcdef" {
                std::thread::sleep(Duration::from_millis(70));
                stream
                    .get_mut()
                    .write_all(&[b'1', b'\r', b'\n', *letter, b'\r', b'\n'])
                    .unwrap();
                stream.get_mut().flush().unwrap();
            }
            stream.get_mut().write_all(b"0\r\n\r\n").unwrap();
            stream.get_mut().flush().unwrap();
        });
        let head = Head {
            method: "GET",
            path: "/v1/sessions/test/events",
            client: "test",
            unless: None,
        };
        let started = Instant::now();
        let mut response = send_with(
            &client,
            &origin,
            "tls-secret",
            &head,
            None,
            (Duration::from_secs(2), Duration::from_millis(300)),
            None,
            None,
        )
        .unwrap();
        let mut body = String::new();
        response.body.read_to_string(&mut body).unwrap();
        assert_eq!(body, "abcdef");
        assert!(started.elapsed() > Duration::from_millis(300));
        server.join().unwrap();
    }

    #[test]
    fn untrusted_tls_certificate_is_rejected_before_sending_bearer() {
        let (tls, _) = tls();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!(
            "https://localhost:{}",
            listener.local_addr().unwrap().port()
        );
        let server = std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            let mut stream = tls_stream(tls, socket);
            let mut request = [0; 512];
            assert!(stream.read(&mut request).is_err());
        });
        let head = Head {
            method: "GET",
            path: "/v1/info",
            client: "test",
            unless: None,
        };
        assert!(
            send(
                &origin,
                "tls-secret",
                &head,
                None,
                (Duration::from_secs(2), Duration::from_secs(2)),
                None,
                None,
            )
            .is_err()
        );
        server.join().unwrap();
    }

    #[test]
    fn a_lost_mutation_response_is_not_retried() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let origin = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (socket, _) = listener.accept().unwrap();
            let _ = request(&mut BufReader::new(socket.try_clone().unwrap()));
            drop(socket);
            listener.set_nonblocking(true).unwrap();
            let until = Instant::now() + Duration::from_millis(200);
            while Instant::now() < until {
                assert_eq!(
                    listener.accept().unwrap_err().kind(),
                    io::ErrorKind::WouldBlock
                );
                std::thread::sleep(Duration::from_millis(10));
            }
        });
        let head = Head {
            method: "POST",
            path: "/v1/shutdown",
            client: "test",
            unless: None,
        };
        assert!(
            send(
                &origin,
                "secret",
                &head,
                None,
                (Duration::from_secs(2), Duration::from_secs(2)),
                None,
                None,
            )
            .is_err()
        );
        server.join().unwrap();
    }
}
