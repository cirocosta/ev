//! Each followed session has a thread of its own, which a switch stops.
use super::{Completion, Envelope, Failure, Update};
use ev_client::{Client, Stop};
use std::{ops::ControlFlow, sync::mpsc};

pub(super) struct Stream {
    updates: mpsc::SyncSender<Envelope>,
    /// Stops the follow of the selected session.
    current: Option<Stop>,
}
impl Stream {
    pub fn new(updates: mpsc::SyncSender<Envelope>) -> Self {
        Self {
            updates,
            current: None,
        }
    }
    /// Follows `session` in place of the session before, whose follow
    /// ends at once: a switch waits for neither its next frame nor its
    /// thread.
    pub fn set(&mut self, client: Client, session: String, generation: u64) {
        let stop = Stop::new();
        if let Some(previous) = self.current.replace(stop.clone()) {
            previous.stop();
        }
        let updates = self.updates.clone();
        let spawned = std::thread::Builder::new()
            .name("ev-follow".into())
            .spawn(move || {
                if let Err(error) = follow(&client, &session, generation, &stop, &updates) {
                    let _ = send(&updates, failed(generation, error.into()), &stop);
                }
            });
        if let Err(error) = spawned {
            // the loop calls this, so it cannot wait for its own queue.
            let _ = self.updates.try_send(failed(generation, error.into()));
        }
    }
}

fn failed(generation: u64, error: crate::Error) -> Envelope {
    Envelope {
        generation,
        update: Update::Finished(Completion {
            result: Err(error),
            failure: Failure::Report,
        }),
    }
}
impl Drop for Stream {
    fn drop(&mut self) {
        if let Some(stop) = &self.current {
            stop.stop();
        }
    }
}

/// Follows `session` until it closes, the server refuses it, or `stop`
/// is set; a cursor past the log arrives as [`ev_client::Signal::Reset`]
/// before the replay from the start.
fn follow(
    client: &Client,
    session: &str,
    generation: u64,
    stop: &Stop,
    updates: &mpsc::SyncSender<Envelope>,
) -> Result<(), ev_client::Error> {
    client.follow_until(session, 0, stop, |signal| {
        send(
            updates,
            Envelope {
                generation,
                update: Update::Follow(signal),
            },
            stop,
        )
    })
}

/// Hand `envelope` to the terminal loop, or stop once `stop` is set.
/// A full queue blocks this thread until the loop reads from it, which
/// wakes the send, or exits, which ends it. The thread follows only this
/// session and has nothing else to do until the loop catches up; a stop
/// is seen once the send returns, and the loop drops the stale update by
/// its generation.
fn send(sender: &mpsc::SyncSender<Envelope>, envelope: Envelope, stop: &Stop) -> ControlFlow<()> {
    if sender.send(envelope).is_err() || stop.is_stopped() {
        ControlFlow::Break(())
    } else {
        ControlFlow::Continue(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_client::Signal;
    use std::io::{Read, Write};

    #[test]
    fn unreadable_durable_event_is_reported_and_followed_past() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                stream.read_exact(&mut byte).unwrap();
                head.push(byte[0]);
            }
            let body = concat!(
                "{\"type\":\"ping\"}\n",
                "{\"seq\":1,\"type\":\"message\",\"time\":\"not a time\"}\n",
                "{\"seq\":2,\"type\":\"close\",\"time\":\"2026-01-01T00:00:00Z\"}\n",
            );
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nX-Ev-Lineage: same\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
        });
        let (updates, received) = mpsc::sync_channel(16);
        let client = Client::new(ev_client::Endpoint::Tcp(address.to_string()), "fixture");
        follow(&client, "s", 7, &Stop::new(), &updates).unwrap();
        server.join().unwrap();
        let signals: Vec<_> = received
            .try_iter()
            .map(|envelope| {
                assert_eq!(envelope.generation, 7);
                match envelope.update {
                    Update::Follow(signal) => signal,
                    _ => panic!("not a follow update"),
                }
            })
            .collect();
        assert!(
            matches!(
                signals.as_slice(),
                [
                    Signal::Connected,
                    Signal::Lineage(_),
                    Signal::KeepAlive,
                    Signal::Unreadable(1, _),
                    Signal::Event(close),
                ] if close.seq == 2 && close.kind == "close"
            ),
            "{signals:?}"
        );
    }

    /// How long a fixture waits for what it expects; reaching it fails
    /// the test, where it would hang it.
    const WITHIN: std::time::Duration = std::time::Duration::from_secs(10);
    const MESSAGE: &str = "{\"seq\":1,\"type\":\"message\",\"time\":\"2026-01-01T00:00:00Z\"}\n";
    const CLOSE: &str = "{\"seq\":2,\"type\":\"close\",\"time\":\"2026-01-01T00:00:00Z\"}\n";

    /// Accepts a request and answers its path and its connection.
    fn accept(listener: &std::net::TcpListener) -> (String, std::net::TcpStream) {
        use std::io::BufRead;
        let (stream, _) = listener.accept().unwrap();
        let mut head = std::io::BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        head.read_line(&mut line).unwrap();
        let path = line.split(' ').nth(1).unwrap().to_owned();
        while line != "\r\n" {
            line.clear();
            assert_ne!(head.read_line(&mut line).unwrap(), 0, "a cut request");
        }
        (path, stream)
    }

    /// Opens an event stream with `lines`, which stays open as long as
    /// `stream` does.
    fn open(stream: &mut std::net::TcpStream, lines: &str) {
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nX-Ev-Lineage: same\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{lines}\r\n",
            lines.len()
        )
        .unwrap();
    }

    fn refuse(mut stream: std::net::TcpStream, status: &str, code: &str) {
        let body = format!("{{\"error\":\"refused with {code}\",\"code\":\"{code}\"}}");
        write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
    }

    /// The next update, as its generation and what it says.
    fn next(received: &mpsc::Receiver<Envelope>) -> String {
        let envelope = received.recv_timeout(WITHIN).unwrap();
        let update = match envelope.update {
            Update::Follow(Signal::Event(event)) => format!("event {} {}", event.seq, event.kind),
            Update::Follow(Signal::Lost(_)) => "lost".into(),
            Update::Follow(signal) => format!("{signal:?}"),
            Update::Finished(Completion {
                result: Err(error),
                failure: Failure::Report,
            }) => format!("failed: {error}"),
            _ => "another update".into(),
        };
        format!("{} {update}", envelope.generation)
    }

    fn fixture() -> (std::net::TcpListener, Client) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let endpoint = ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string());
        (listener, Client::new(endpoint, "fixture"))
    }

    /// A switch closes the old session's stream at once, though its
    /// server sends nothing more, and follows the new one.
    #[test]
    fn a_switch_ends_the_old_follow_before_its_next_frame() {
        let (listener, client) = fixture();
        let (updates, received) = mpsc::sync_channel(16);
        let mut stream = Stream::new(updates);
        stream.set(client.clone(), "a".into(), 1);
        let (path, mut old) = accept(&listener);
        assert_eq!(path, "/v1/sessions/a/events?after=0");
        open(&mut old, MESSAGE);
        assert_eq!(next(&received), "1 Connected");
        assert_eq!(next(&received), "1 Lineage(\"same\")");
        assert_eq!(next(&received), "1 event 1 message");

        stream.set(client, "b".into(), 2);
        old.set_read_timeout(Some(WITHIN)).unwrap();
        let read = old.read(&mut [0; 1]);
        assert!(
            matches!(read, Ok(0)),
            "the old stream stayed open: {read:?}"
        );
        let (path, mut new) = accept(&listener);
        assert_eq!(path, "/v1/sessions/b/events?after=0");
        open(&mut new, MESSAGE);
        assert_eq!(next(&received), "2 Connected");
        assert_eq!(next(&received), "2 Lineage(\"same\")");
        assert_eq!(next(&received), "2 event 1 message");
    }

    /// A reconnect whose replay starts at or before the last event skips
    /// what was followed, so each event arrives once; a replay past it
    /// still fails.
    #[test]
    fn a_replay_after_a_reconnect_delivers_each_event_once() {
        let (listener, client) = fixture();
        let (updates, received) = mpsc::sync_channel(16);
        let mut stream = Stream::new(updates);
        stream.set(client.clone(), "a".into(), 1);
        let (_, mut dropped) = accept(&listener);
        open(&mut dropped, MESSAGE);
        assert_eq!(next(&received), "1 Connected");
        assert_eq!(next(&received), "1 Lineage(\"same\")");
        assert_eq!(next(&received), "1 event 1 message");
        drop(dropped);
        assert_eq!(next(&received), "1 lost");
        let (path, mut again) = accept(&listener);
        assert_eq!(path, "/v1/sessions/a/events?after=1");
        open(&mut again, &format!("{MESSAGE}{CLOSE}"));
        assert_eq!(next(&received), "1 Connected");
        assert_eq!(next(&received), "1 Lineage(\"same\")");
        assert_eq!(next(&received), "1 event 2 close");

        stream.set(client, "b".into(), 2);
        let (_, mut dropped) = accept(&listener);
        open(&mut dropped, MESSAGE);
        assert_eq!(next(&received), "2 Connected");
        assert_eq!(next(&received), "2 Lineage(\"same\")");
        assert_eq!(next(&received), "2 event 1 message");
        drop(dropped);
        assert_eq!(next(&received), "2 lost");
        let (_, mut past) = accept(&listener);
        let gap = "{\"seq\":3,\"type\":\"close\",\"time\":\"2026-01-01T00:00:00Z\"}\n";
        open(&mut past, gap);
        assert_eq!(next(&received), "2 Connected");
        assert_eq!(next(&received), "2 Lineage(\"same\")");
        assert_eq!(
            next(&received),
            "2 failed: unexpected response: event 3 after 1"
        );
    }

    /// A stream that ends inside an event is asked for again after the
    /// last whole one, which the replay then follows.
    #[test]
    fn a_stream_cut_inside_an_event_reconnects_after_the_last_whole_one() {
        let (listener, client) = fixture();
        let (updates, received) = mpsc::sync_channel(16);
        let mut stream = Stream::new(updates);
        stream.set(client, "a".into(), 1);
        let (_, mut cut) = accept(&listener);
        let body = format!("{MESSAGE}{{\"seq\":2,\"type\":");
        write!(
            cut,
            "HTTP/1.1 200 OK\r\nX-Ev-Lineage: same\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{body}\r\n0\r\n\r\n",
            body.len()
        )
        .unwrap();
        assert_eq!(next(&received), "1 Connected");
        assert_eq!(next(&received), "1 Lineage(\"same\")");
        assert_eq!(next(&received), "1 event 1 message");
        assert_eq!(next(&received), "1 lost");
        let (path, mut again) = accept(&listener);
        assert_eq!(path, "/v1/sessions/a/events?after=1");
        open(&mut again, CLOSE);
        assert_eq!(next(&received), "1 Connected");
        assert_eq!(next(&received), "1 Lineage(\"same\")");
        assert_eq!(next(&received), "1 event 2 close");
    }

    /// A stream its server drops is asked for again after its last
    /// event, with the connection's loss and return reported, until the
    /// session closes; the next session is the next one followed.
    #[test]
    fn a_dropped_stream_reconnects_after_its_last_event() {
        let (listener, client) = fixture();
        let (updates, received) = mpsc::sync_channel(16);
        let mut stream = Stream::new(updates);
        stream.set(client.clone(), "a".into(), 1);
        let (path, mut dropped) = accept(&listener);
        assert_eq!(path, "/v1/sessions/a/events?after=0");
        open(&mut dropped, MESSAGE);
        assert_eq!(next(&received), "1 Connected");
        assert_eq!(next(&received), "1 Lineage(\"same\")");
        assert_eq!(next(&received), "1 event 1 message");
        drop(dropped);
        assert_eq!(next(&received), "1 lost");

        let (path, mut again) = accept(&listener);
        assert_eq!(path, "/v1/sessions/a/events?after=1");
        open(&mut again, CLOSE);
        assert_eq!(next(&received), "1 Connected");
        assert_eq!(next(&received), "1 Lineage(\"same\")");
        assert_eq!(next(&received), "1 event 2 close");

        stream.set(client, "b".into(), 2);
        let (path, mut following) = accept(&listener);
        assert_eq!(path, "/v1/sessions/b/events?after=0");
        open(&mut following, MESSAGE);
        assert_eq!(next(&received), "2 Connected");
        assert_eq!(next(&received), "2 Lineage(\"same\")");
    }

    /// A cursor past the end of the log resets what was followed and
    /// replays the session from its start.
    #[test]
    fn a_cursor_past_the_log_replays_from_the_start() {
        let (listener, client) = fixture();
        let (updates, received) = mpsc::sync_channel(16);
        let mut stream = Stream::new(updates);
        stream.set(client, "a".into(), 1);
        let (_, mut dropped) = accept(&listener);
        open(&mut dropped, MESSAGE);
        assert_eq!(next(&received), "1 Connected");
        assert_eq!(next(&received), "1 Lineage(\"same\")");
        assert_eq!(next(&received), "1 event 1 message");
        drop(dropped);
        assert_eq!(next(&received), "1 lost");

        let (path, behind) = accept(&listener);
        assert_eq!(path, "/v1/sessions/a/events?after=1");
        refuse(behind, "409 Conflict", "cursor");
        assert_eq!(next(&received), "1 Reset");
        let (path, mut replay) = accept(&listener);
        assert_eq!(path, "/v1/sessions/a/events?after=0");
        open(&mut replay, &format!("{MESSAGE}{CLOSE}"));
        assert_eq!(next(&received), "1 Connected");
        assert_eq!(next(&received), "1 Lineage(\"same\")");
        assert_eq!(next(&received), "1 event 1 message");
        assert_eq!(next(&received), "1 event 2 close");
    }

    /// A refused stream and one out of sequence end their follow with a
    /// reported failure.
    #[test]
    fn a_refused_or_unreadable_stream_is_reported() {
        let (listener, client) = fixture();
        let (updates, received) = mpsc::sync_channel(16);
        let mut stream = Stream::new(updates);
        stream.set(client.clone(), "a".into(), 1);
        let (_, missing) = accept(&listener);
        refuse(missing, "404 Not Found", "not_found");
        assert_eq!(next(&received), "1 failed: refused with not_found");

        stream.set(client, "b".into(), 2);
        let (_, mut skipped) = accept(&listener);
        open(&mut skipped, CLOSE);
        assert_eq!(next(&received), "2 Connected");
        assert_eq!(next(&received), "2 Lineage(\"same\")");
        assert_eq!(
            next(&received),
            "2 failed: unexpected response: event 2 after 0"
        );
    }

    fn keep_alive(generation: u64) -> Envelope {
        Envelope {
            generation,
            update: Update::Follow(Signal::KeepAlive),
        }
    }
    /// `send` of `envelope` on a thread of its own, which reports its
    /// `/proc` status file and then the outcome.
    fn sending(
        updates: mpsc::SyncSender<Envelope>,
        envelope: Envelope,
    ) -> (std::path::PathBuf, std::thread::JoinHandle<ControlFlow<()>>) {
        let (task, named) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            // only linux has the link; elsewhere no test reads the status.
            task.send(std::fs::read_link("/proc/thread-self").unwrap_or_default())
                .unwrap();
            send(&updates, envelope, &Stop::new())
        });
        let status = std::path::Path::new("/proc")
            .join(named.recv().unwrap())
            .join("status");
        (status, thread)
    }
    #[cfg(target_os = "linux")]
    fn voluntary_switches(status: &std::path::Path) -> u64 {
        std::fs::read_to_string(status)
            .unwrap()
            .lines()
            .find_map(|line| line.strip_prefix("voluntary_ctxt_switches:"))
            .unwrap()
            .trim()
            .parse()
            .unwrap()
    }
    #[cfg(target_os = "linux")]
    #[test]
    fn a_send_to_a_full_queue_sleeps_until_it_drains() {
        let (updates, received) = mpsc::sync_channel(1);
        updates.try_send(keep_alive(1)).unwrap();
        let (status, sender) = sending(updates, keep_alive(2));
        let before = voluntary_switches(&status);
        // a measurement window, not a wait for an event: it spans many of
        // the old 5 ms retries. one switch is the send blocking.
        std::thread::sleep(std::time::Duration::from_millis(350));
        let woke = voluntary_switches(&status) - before;
        let order: Vec<_> = [received.recv(), received.recv()]
            .map(|envelope| envelope.unwrap().generation)
            .into();
        assert_eq!(order, [1, 2]);
        assert_eq!(sender.join().unwrap(), ControlFlow::Continue(()));
        assert!(woke <= 1, "a send to a full queue woke {woke} times");
    }
    #[test]
    fn a_closed_loop_ends_a_send_to_a_full_queue() {
        let (updates, received) = mpsc::sync_channel(1);
        updates.try_send(keep_alive(1)).unwrap();
        let (_, sender) = sending(updates, keep_alive(2));
        drop(received);
        assert_eq!(sender.join().unwrap(), ControlFlow::Break(()));
    }
    #[test]
    fn a_cancelled_follow_stops_after_its_send() {
        let (updates, received) = mpsc::sync_channel(2);
        let stop = Stop::new();
        assert_eq!(
            send(&updates, keep_alive(1), &stop),
            ControlFlow::Continue(())
        );
        stop.stop();
        assert_eq!(send(&updates, keep_alive(2), &stop), ControlFlow::Break(()));
        drop(received);
    }
}
