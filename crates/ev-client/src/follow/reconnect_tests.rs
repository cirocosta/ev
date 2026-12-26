//! Followers that lose their server in the same instant come back apart.

use std::cell::RefCell;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::time::Duration;

use ev_protocol::Jitter;

use super::{Backoff, FIRST_DELAY, MAX_DELAY, Signal};
use crate::{Client, Endpoint};

const FOLLOWERS: u64 = 100;
/// Reconnects each follower tries: enough for its wait to reach the most
/// it grows to.
const ATTEMPTS: usize = 6;
/// How long a server waits to hear that a follower connected. A follower
/// that failed first then fails the test, where it would hang it.
const CONNECTS_WITHIN: Duration = Duration::from_secs(30);

/// Accepts a follower and opens its event stream, which stays open
/// until the returned connection drops.
fn open_stream(listener: &TcpListener) -> TcpStream {
    let (mut stream, _) = listener.accept().unwrap();
    let mut head = BufReader::new(stream.try_clone().unwrap());
    let mut line = String::new();
    while line != "\r\n" {
        line.clear();
        assert_ne!(head.read_line(&mut line).unwrap(), 0, "a cut request");
    }
    stream
        .write_all(b"HTTP/1.1 200 OK\r\nX-Ev-Lineage: same\r\nTransfer-Encoding: chunked\r\n\r\n")
        .unwrap();
    stream
}

/// Accepts a follower and cuts it before any answer.
fn refuse(listener: &TcpListener) {
    drop(listener.accept().unwrap());
}

/// Opens every follower's stream, then restarts: it cuts all of them
/// once each says it is connected, and cuts whoever comes back, until
/// `done`. It keeps its port meanwhile, which another test could
/// otherwise be given while the followers still return to it.
fn restarting_server(listener: &TcpListener, connected: &mpsc::Receiver<()>, done: &AtomicBool) {
    let streams: Vec<TcpStream> = (0..FOLLOWERS).map(|_| open_stream(listener)).collect();
    for _ in 0..FOLLOWERS {
        connected.recv_timeout(CONNECTS_WITHIN).unwrap();
    }
    drop(streams);
    while !done.load(Ordering::Acquire) {
        refuse(listener);
    }
}

/// What one follower waits before each of `attempts` reconnects. Nothing
/// sleeps: the waits only move a clock of the follower's own.
fn waits(
    endpoint: Endpoint,
    seed: u64,
    attempts: usize,
    connected: &mpsc::Sender<()>,
) -> Vec<Duration> {
    let client = Client::new(endpoint, "follower");
    let waits = RefCell::new(Vec::new());
    let mut lost = 0;
    client
        .follow_paced(
            "s",
            0,
            |signal| {
                match signal {
                    Signal::Connected => connected.send(()).unwrap(),
                    Signal::Lost(_) => lost += 1,
                    _ => {}
                }
                if lost > attempts {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            },
            (
                Backoff::new(FIRST_DELAY, MAX_DELAY, Jitter::seeded(seed)),
                |wait| {
                    waits.borrow_mut().push(wait);
                    false
                },
            ),
            None,
        )
        .unwrap();
    waits.into_inner()
}

/// The most of `instants` that fall within any one span of `width`.
fn most_within(instants: &[Duration], width: Duration) -> usize {
    let mut sorted = instants.to_vec();
    sorted.sort_unstable();
    (0..sorted.len())
        .map(|from| {
            sorted[from..]
                .iter()
                .take_while(|at| **at < sorted[from] + width)
                .count()
        })
        .max()
        .unwrap_or_default()
}

/// A hundred followers of a server that restarts do not return in the
/// same instant: each attempt is spread across the window its wait is
/// drawn from, within the bounds a follow keeps.
#[test]
fn followers_of_a_restarted_server_reconnect_apart() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let endpoint = Endpoint::Tcp(address.to_string());
    let (connected, connects) = mpsc::channel();
    let done = AtomicBool::new(false);
    let followers: Vec<Vec<Duration>> = std::thread::scope(|scope| {
        // the server owns the listener, so one that fails stops listening
        // and its followers end at once.
        let (server, done) = (listener, &done);
        scope.spawn(move || restarting_server(&server, &connects, done));
        let followers: Vec<_> = (0..FOLLOWERS)
            .map(|seed| {
                let (endpoint, connected) = (endpoint.clone(), connected.clone());
                scope.spawn(move || waits(endpoint, seed, ATTEMPTS, &connected))
            })
            .collect();
        let followers: Vec<_> = followers
            .into_iter()
            .map(std::thread::ScopedJoinHandle::join)
            .collect();
        // the server leaves its accept for one more connection.
        done.store(true, Ordering::Release);
        drop(TcpStream::connect(address));
        followers.into_iter().map(Result::unwrap).collect()
    });

    // when each follower's clock reads at its last attempt.
    let mut at = vec![Duration::ZERO; followers.len()];
    let mut floor = FIRST_DELAY;
    for attempt in 0..ATTEMPTS {
        let waits: Vec<Duration> = followers.iter().map(|waits| waits[attempt]).collect();
        // no wait is under its floor, which a server that is still
        // starting needs, or over the most a follow waits.
        let ceiling = (2 * floor).min(MAX_DELAY);
        assert!(
            waits.iter().all(|wait| (floor..ceiling).contains(wait)),
            "attempt {attempt}: waits outside {floor:?}..{ceiling:?}: {waits:?}"
        );
        for (at, wait) in at.iter_mut().zip(&waits) {
            *at += *wait;
        }
        // the attempts fill the window: no millisecond holds a tenth of
        // the followers, and no tenth of the window holds a third of them.
        let together = most_within(&at, Duration::from_millis(1));
        assert!(
            together <= 10,
            "attempt {attempt}: {together} of {FOLLOWERS} followers reconnect within 1ms"
        );
        let tenth = ceiling.saturating_sub(floor) / 10;
        let crowded = most_within(&at, tenth);
        assert!(
            crowded <= 33,
            "attempt {attempt}: {crowded} of {FOLLOWERS} followers reconnect within {tenth:?}"
        );
        floor = (2 * floor).min(MAX_DELAY / 2);
    }
}

/// The first connection waits for nothing, the waits grow while the
/// attempts fail, and a stream that opens starts them again.
#[test]
fn the_waits_grow_until_a_stream_opens() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = Endpoint::Tcp(listener.local_addr().unwrap().to_string());
    let (connected, connects) = mpsc::channel();
    let waits = std::thread::scope(|scope| {
        scope.spawn(move || {
            for refusals in [2, 1] {
                let stream = open_stream(&listener);
                connects.recv_timeout(CONNECTS_WITHIN).unwrap();
                drop(stream);
                for _ in 0..refusals {
                    refuse(&listener);
                }
            }
        });
        scope
            .spawn(move || waits(endpoint, 1, 4, &connected))
            .join()
            .unwrap()
    });
    let floors = [1, 2, 4, 1].map(|times| times * FIRST_DELAY);
    assert_eq!(waits.len(), floors.len(), "{waits:?}");
    for (wait, floor) in waits.iter().zip(floors) {
        assert!((floor..2 * floor).contains(wait), "{waits:?}");
    }
}

#[test]
fn the_waits_stop_growing_at_half_the_longest() {
    let mut backoff = Backoff::new(FIRST_DELAY, MAX_DELAY, Jitter::seeded(1));
    for _ in 0..8 {
        backoff.wait();
    }
    assert!((MAX_DELAY / 2..MAX_DELAY).contains(&backoff.wait()));
    backoff.reset();
    assert!((FIRST_DELAY..2 * FIRST_DELAY).contains(&backoff.wait()));
}

#[test]
fn replaced_lineage_resets_before_replay() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let endpoint = Endpoint::Tcp(listener.local_addr().unwrap().to_string());
    let server = std::thread::spawn(move || {
        let first = r#"{"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{"id":"s","cwd":"/w"}}"#;
        let close = r#"{"seq":2,"time":"2026-10-18T10:00:00Z","type":"close"}"#;
        for (lineage, body, after) in [
            ("old", format!("{first}\n"), 0),
            ("new", format!("{close}\n"), 1),
            ("new", format!("{first}\n{close}\n"), 0),
        ] {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            assert!(line.contains(&format!("after={after} ")));
            loop {
                line.clear();
                assert_ne!(reader.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
            }
            write!(stream, "HTTP/1.1 200 OK\r\nX-Ev-Lineage: {lineage}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        }
    });
    let mut signals = Vec::new();
    Client::new(endpoint, "test")
        .follow_paced(
            "s",
            0,
            |signal| {
                signals.push(match signal {
                    Signal::Connected => "connected",
                    Signal::Lineage(_) => "lineage",
                    Signal::Lost(_) => "lost",
                    Signal::Reset => "reset",
                    Signal::Event(_) => "event",
                    _ => "other",
                });
                ControlFlow::Continue(())
            },
            (
                Backoff::new(FIRST_DELAY, MAX_DELAY, Jitter::seeded(1)),
                |_| false,
            ),
            None,
        )
        .unwrap();
    assert_eq!(
        signals,
        [
            "connected",
            "lineage",
            "event",
            "lost",
            "reset",
            "connected",
            "lineage",
            "event",
            "event"
        ]
    );
    server.join().unwrap();
}

#[test]
fn complete_corrupt_records_end_both_followers() {
    for body in [
        "not json\n",
        "{\"seq\":2,\"time\":\"2026-10-18T10:00:00Z\",\"type\":\"message\"}\n",
    ] {
        for stoppable in [false, true] {
            let (client, server) = crate::tests::server(vec![body.into()]);
            let mut lost = false;
            let mut handle = |signal| {
                if matches!(signal, Signal::Lost(_)) {
                    lost = true;
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            };
            let result = if stoppable {
                client.follow_until("s", 0, &crate::Stop::new(), &mut handle)
            } else {
                client.follow("s", 0, &mut handle)
            };
            server.join().unwrap();
            assert!(
                matches!(result, Err(crate::Error::Decode(_))),
                "{body:?}, stoppable={stoppable}, result={result:?}"
            );
            assert!(!lost);
        }
    }
}

#[test]
fn cut_records_reconnect_from_the_last_complete_sequence() {
    let first = r#"{"seq":1,"time":"2026-10-18T10:00:00Z","type":"message"}"#;
    let second = r#"{"seq":2,"time":"2026-10-18T10:00:00Z","type":"message"}"#;
    let close =
        |seq| format!("{{\"seq\":{seq},\"time\":\"2026-10-18T10:00:00Z\",\"type\":\"close\"}}\n");
    // A JSON object without a newline is still part of the cut record.
    for (suffix, replay, expected) in [
        (r#"{"seq":2,"#, close(2), &[1, 2][..]),
        (second, format!("{second}\n{}", close(3)), &[1, 2, 3]),
    ] {
        let (client, requests) = crate::tests::server(vec![format!("{first}\n{suffix}"), replay]);
        let mut seqs = Vec::new();
        let mut reconnects = 0;
        client
            .follow_paced(
                "s",
                0,
                |signal| {
                    if let Signal::Event(event) = signal {
                        seqs.push(event.seq);
                    }
                    ControlFlow::Continue(())
                },
                (
                    Backoff::new(FIRST_DELAY, MAX_DELAY, Jitter::seeded(1)),
                    |_| {
                        reconnects += 1;
                        reconnects > 1
                    },
                ),
                None,
            )
            .unwrap();
        assert_eq!(seqs, expected, "cut at {suffix:?}");
        assert_eq!(reconnects, 1, "cut at {suffix:?}");
        let requests = requests.join().unwrap();
        assert_eq!(requests.len(), 2, "cut at {suffix:?}");
        assert!(requests[0].0.contains("after=0 "), "cut at {suffix:?}");
        assert!(requests[1].0.contains("after=1 "), "cut at {suffix:?}");
    }
}

#[test]
fn missing_lineage_refuses_before_blocking_follow_delivery() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let client = Client::new(
        Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
        "test",
    );
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        while line != "\r\n" {
            line.clear();
            assert_ne!(reader.read_line(&mut line).unwrap(), 0);
        }
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .unwrap();
    });
    let result = client.follow("s", 0, |_| panic!("unexpected stream delivery"));
    assert!(matches!(result, Err(crate::Error::Invalid(_))));
    server.join().unwrap();
}
