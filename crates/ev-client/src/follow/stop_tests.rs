//! A stop ends a blocking follow at once, wherever it waits.

use std::io::{BufRead, BufReader, Read, Write};
use std::ops::ControlFlow;
use std::os::unix::net::UnixListener;
use std::sync::mpsc;
use std::time::Duration;

use super::Signal;
use crate::{Client, Endpoint, Error, Stop};

/// How long a test waits for what it expects; reaching it fails the
/// test, where it would hang it. Every wait a stop must end is longer.
const WITHIN: Duration = Duration::from_secs(10);
const MESSAGE: &str = "{\"seq\":1,\"type\":\"message\",\"time\":\"2026-01-01T00:00:00Z\"}\n";

/// A connection a fixture accepted, after reading its request head.
fn accepted<S: Read + Write>(mut stream: S) -> S {
    let mut head = BufReader::new(&mut stream);
    let mut line = String::new();
    while line != "\r\n" {
        line.clear();
        assert_ne!(head.read_line(&mut line).unwrap(), 0, "a cut request");
    }
    stream
}

fn open(stream: &mut impl Write, lines: &str) {
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nX-Ev-Lineage: same\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{lines}\r\n",
        lines.len()
    )
    .unwrap();
}

/// Follows `session` on a thread of its own until `stop`, sending what
/// it is handed, and then how it ended, as text.
fn following(client: Client, stop: Stop) -> mpsc::Receiver<String> {
    let (seen, receive) = mpsc::channel();
    std::thread::spawn(move || {
        let result = client.follow_until("s", 0, &stop, |signal| {
            let shown = match signal {
                Signal::Event(e) => format!("{} {}", e.seq, e.kind),
                Signal::Lost(_) => "lost".into(),
                other => format!("{other:?}"),
            };
            let _ = seen.send(shown);
            ControlFlow::Continue(())
        });
        let _ = seen.send(format!("ended {result:?}"));
    });
    receive
}

fn next(seen: &mpsc::Receiver<String>) -> String {
    seen.recv_timeout(WITHIN).unwrap()
}

/// A stop ends a stream whose server stays quiet, and closes its
/// connection, over the local socket, TCP, and a remote URL.
#[test]
fn a_stop_ends_a_quiet_stream_at_once() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("ev.sock");
    let unix = UnixListener::bind(&socket).unwrap();
    let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = tcp.local_addr().unwrap().to_string();
    let remote = Endpoint::Remote {
        url: format!("http://{address}"),
        token: String::new(),
    };
    for endpoint in [Endpoint::Socket(socket), Endpoint::Tcp(address), remote] {
        let stop = Stop::new();
        let seen = following(Client::new(endpoint.clone(), "follower"), stop.clone());
        let mut quiet: Box<dyn ReadWrite> = if let Endpoint::Socket(_) = endpoint {
            let stream = unix.accept().unwrap().0;
            stream.set_read_timeout(Some(WITHIN)).unwrap();
            Box::new(accepted(stream))
        } else {
            let stream = tcp.accept().unwrap().0;
            stream.set_read_timeout(Some(WITHIN)).unwrap();
            Box::new(accepted(stream))
        };
        open(&mut quiet, MESSAGE);
        assert_eq!(next(&seen), "Connected", "{endpoint:?}");
        assert_eq!(next(&seen), "Lineage(\"same\")", "{endpoint:?}");
        assert_eq!(next(&seen), "1 message", "{endpoint:?}");
        stop.stop();
        assert_eq!(next(&seen), "ended Ok(())", "{endpoint:?}");
        let mut rest = Vec::new();
        quiet.read_to_end(&mut rest).unwrap();
        assert!(rest.is_empty(), "{endpoint:?}");
    }
}

trait ReadWrite: Read + Write {}
impl<T: Read + Write> ReadWrite for T {}

/// A stop ends the wait for an answer that does not come.
#[test]
fn a_stop_ends_the_wait_for_an_answer() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = Endpoint::Tcp(listener.local_addr().unwrap().to_string());
    let stop = Stop::new();
    let seen = following(Client::new(endpoint, "follower"), stop.clone());
    let mut silent = accepted(listener.accept().unwrap().0);
    silent.set_read_timeout(Some(WITHIN)).unwrap();
    stop.stop();
    assert_eq!(next(&seen), "ended Ok(())");
    assert_eq!(silent.read(&mut [0]).unwrap(), 0);
}

/// A stop during the wait to reconnect ends the follow with no attempt
/// more, and a stop before the follow ends it before it is handed
/// anything.
#[test]
fn a_stop_ends_the_wait_to_reconnect() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let client = Client::new(
        Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "follower",
    );
    let stop = Stop::new();
    let follower = std::thread::spawn({
        let (client, stop) = (client.clone(), stop.clone());
        move || {
            let mut seen = Vec::new();
            let result = client.follow_until("s", 0, &stop, |signal| {
                seen.push(format!("{signal:?}"));
                // the handler runs on the follow's thread, just before
                // its wait.
                if matches!(signal, Signal::Lost(_)) {
                    stop.stop();
                }
                ControlFlow::Continue(())
            });
            (seen, result)
        }
    });
    drop(listener.accept().unwrap());
    let (seen, result) = follower.join().unwrap();
    assert!(result.is_ok(), "{result:?}");
    assert!(
        matches!(seen.as_slice(), [lost] if lost.starts_with("Lost(")),
        "{seen:?}"
    );

    let result = client.follow_until("s", 0, &stop, |signal| panic!("handed {signal:?}"));
    assert!(result.is_ok(), "{result:?}");
}

/// A wait ends at a stop from another thread, and a wait after it does
/// not begin.
#[test]
fn a_stop_wakes_a_wait() {
    let stop = Stop::new();
    let waiter = std::thread::spawn({
        let stop = stop.clone();
        move || stop.sleep(Duration::from_secs(3600))
    });
    stop.stop();
    assert!(waiter.join().unwrap());
    assert!(stop.sleep(Duration::from_secs(3600)));
    assert!(!Stop::new().sleep(Duration::ZERO));
}

/// A follow that ends after its first block, at the session's close or
/// at a stream out of sequence, which ends it with the error where
/// [`Client::follow`] reconnects, closes its connection, over TCP and a
/// remote URL.
#[test]
fn a_follow_that_ends_closes_its_connection() {
    let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = tcp.local_addr().unwrap().to_string();
    let remote = Endpoint::Remote {
        url: format!("http://{address}"),
        token: String::new(),
    };
    let close = "{\"seq\":2,\"type\":\"close\",\"time\":\"2026-01-01T00:00:00Z\"}\n";
    let gap = "{\"seq\":3,\"type\":\"close\",\"time\":\"2026-01-01T00:00:00Z\"}\n";
    let skipped = format!(
        "ended {:?}",
        Err::<(), _>(Error::Decode("event 3 after 1".into()))
    );
    for endpoint in [Endpoint::Tcp(address), remote] {
        for (last, ends) in [(close, ["2 close", "ended Ok(())"]), (gap, [&skipped, ""])] {
            let seen = following(Client::new(endpoint.clone(), "follower"), Stop::new());
            let mut stream = accepted(tcp.accept().unwrap().0);
            stream.set_read_timeout(Some(WITHIN)).unwrap();
            open(&mut stream, MESSAGE);
            assert_eq!(next(&seen), "Connected", "{endpoint:?}");
            assert_eq!(next(&seen), "Lineage(\"same\")", "{endpoint:?}");
            assert_eq!(next(&seen), "1 message", "{endpoint:?}");
            // a chunk after the first block, which the reader thread reads.
            write!(stream, "{:x}\r\n{last}\r\n", last.len()).unwrap();
            for end in ends.into_iter().filter(|end| !end.is_empty()) {
                assert_eq!(next(&seen), end, "{endpoint:?}");
            }
            // the follow that ended closes its connection, which no
            // thread reads any more.
            let read = stream.read(&mut [0]);
            assert!(matches!(read, Ok(0)), "{endpoint:?} {last}: {read:?}");
        }
    }
}

/// A stop ends a remote stream that stopped inside a line, which the
/// follow reads on to its end.
#[test]
fn a_stop_ends_a_remote_stream_inside_a_line() {
    let tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = Endpoint::Remote {
        url: format!("http://{}", tcp.local_addr().unwrap()),
        token: String::new(),
    };
    let stop = Stop::new();
    let seen = following(Client::new(endpoint, "follower"), stop.clone());
    let mut cut = accepted(tcp.accept().unwrap().0);
    // the rest of the cut line stays buffered, so the next read of the
    // body is inside the read of that line, whenever the stop comes.
    open(&mut cut, &format!("{MESSAGE}{{\"seq\":2,"));
    assert_eq!(next(&seen), "Connected");
    assert_eq!(next(&seen), "Lineage(\"same\")");
    assert_eq!(next(&seen), "1 message");
    stop.stop();
    assert_eq!(next(&seen), "ended Ok(())");
}

/// A stop ends a connect that a listener with a full backlog holds, the
/// other attempts wait for the same connect, and a remaining waiter uses
/// it once the listener has room. Only Linux
/// holds a connect to a full listener; other systems refuse it at once.
#[cfg(target_os = "linux")]
#[test]
fn a_connect_to_a_full_listener_ends_at_a_stop_and_is_shared() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("ev.sock");
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .build()
        .unwrap();
    // a backlog of 0 queues one connection; the next connect waits.
    let listener = runtime.block_on(async {
        let listener = tokio::net::UnixSocket::new_stream().unwrap();
        listener.bind(&socket).unwrap();
        listener.listen(0).unwrap().into_std().unwrap()
    });
    let _queued = std::os::unix::net::UnixStream::connect(&socket).unwrap();
    let stop = Stop::new();
    let seen = following(
        Client::new(Endpoint::Socket(socket.clone()), "follower"),
        stop.clone(),
    );
    let remaining = Stop::new();
    let connecting = std::thread::spawn({
        let (socket, remaining) = (socket.clone(), remaining.clone());
        move || remaining.connect(&socket, WITHIN)
    });
    // observe that the follower is waiting and that both callers share
    // the held connect. An abandoned connect can take the slot and close
    // before a later caller has joined it.
    let until = std::time::Instant::now() + WITHIN;
    while !(stop.is_waiting_on_connect() && stop.joined_same_connect_as(&remaining)) {
        assert!(
            std::time::Instant::now() < until,
            "callers did not share a connect"
        );
        std::thread::sleep(Duration::from_millis(1));
    }
    stop.stop();
    // the follow also ends when its three-second connect timeout expires.
    assert_eq!(
        seen.recv_timeout(Duration::from_secs(1))
            .expect("stop did not wake the blocked follow"),
        "ended Ok(())"
    );

    for _ in 0..3 {
        let retry = Stop::new();
        let waited = retry.connect(&socket, Duration::from_millis(50));
        assert_eq!(waited.unwrap_err().kind(), std::io::ErrorKind::TimedOut);
        assert!(
            retry.joined_same_connect_as(&remaining),
            "the retry did not join the held connect"
        );
    }

    listener.set_nonblocking(false).unwrap();
    drop(listener.accept().unwrap());
    let connected = connecting.join().unwrap();
    assert!(connected.is_ok(), "{connected:?}");
}
