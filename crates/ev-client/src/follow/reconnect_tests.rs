//! Followers that lose their server in the same instant come back apart.

use std::cell::RefCell;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::ops::ControlFlow;
use std::sync::mpsc;
use std::time::Duration;

use ev_protocol::Jitter;

use super::{Backoff, FIRST_DELAY, MAX_DELAY, Signal};
use crate::{Client, Endpoint};

const FOLLOWERS: u64 = 100;
/// Reconnects each follower tries: enough for its wait to reach the most
/// it grows to.
const ATTEMPTS: usize = 6;

/// Accepts every follower's stream, then restarts: it stops listening
/// and cuts all of them once `cut` says each is connected, and refuses
/// whoever comes back.
fn restarting_server(listener: TcpListener, cut: &mpsc::Receiver<()>) {
    let mut streams: Vec<TcpStream> = Vec::new();
    for _ in 0..FOLLOWERS {
        let (mut stream, _) = listener.accept().unwrap();
        let mut head = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        while line != "\r\n" {
            line.clear();
            head.read_line(&mut line).unwrap();
        }
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
            .unwrap();
        streams.push(stream);
    }
    for _ in 0..FOLLOWERS {
        cut.recv().unwrap();
    }
    // a follower that came back before the listener closed would wait in
    // its queue.
    drop(listener);
    drop(streams);
}

/// What one follower waits before each reconnect, from when its stream
/// is cut. Nothing sleeps: the waits move a clock of the follower's own.
fn waits(endpoint: Endpoint, seed: u64, connected: &mpsc::Sender<()>) -> Vec<Duration> {
    let client = Client::new(endpoint, "follower");
    let waits = RefCell::new(Vec::new());
    let mut lost = 0;
    client
        .follow_paced(
            "s",
            0,
            |signal| {
                match signal {
                    Signal::Connected => {
                        // the first connection waits for nothing.
                        assert!(waits.borrow().is_empty());
                        connected.send(()).unwrap();
                    }
                    Signal::Lost(_) => lost += 1,
                    _ => {}
                }
                if lost > ATTEMPTS {
                    ControlFlow::Break(())
                } else {
                    ControlFlow::Continue(())
                }
            },
            Backoff::new(FIRST_DELAY, MAX_DELAY, Jitter::seeded(seed)),
            |wait| waits.borrow_mut().push(wait),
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
    let endpoint = Endpoint::Tcp(listener.local_addr().unwrap().to_string());
    let (connected, cut) = mpsc::channel();
    let followers: Vec<Vec<Duration>> = std::thread::scope(move |scope| {
        scope.spawn(move || restarting_server(listener, &cut));
        let followers: Vec<_> = (0..FOLLOWERS)
            .map(|seed| {
                let (endpoint, connected) = (endpoint.clone(), connected.clone());
                scope.spawn(move || waits(endpoint, seed, &connected))
            })
            .collect();
        // a follower that fails ends the server's wait for it.
        drop(connected);
        followers
            .into_iter()
            .map(|follower| follower.join().unwrap())
            .collect()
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

#[test]
fn the_waits_start_again_once_a_connection_comes_up() {
    let mut backoff = Backoff::new(FIRST_DELAY, MAX_DELAY, Jitter::seeded(1));
    for _ in 0..8 {
        backoff.wait();
    }
    assert!((MAX_DELAY / 2..MAX_DELAY).contains(&backoff.wait()));
    backoff.reset();
    assert!((FIRST_DELAY..2 * FIRST_DELAY).contains(&backoff.wait()));
}
