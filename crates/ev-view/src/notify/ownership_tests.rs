use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::{Shutdown, TcpListener};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use ev_client::{Client, Endpoint, NotifySignal};

use super::Inbox;

const DEADLINE: Duration = Duration::from_secs(5);

struct Stream {
    client: Client,
    ready: mpsc::Receiver<()>,
    ping: mpsc::Sender<()>,
    worker: thread::JoinHandle<bool>,
}

impl Stream {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let (ready, connected) = mpsc::channel();
        let (ping, requested) = mpsc::channel();
        let worker = thread::spawn(move || {
            let (mut peer, _) = listener.accept().unwrap();
            peer.set_read_timeout(Some(DEADLINE)).unwrap();
            peer.set_write_timeout(Some(DEADLINE)).unwrap();
            let mut request = BufReader::new(peer.try_clone().unwrap());
            let mut line = String::new();
            loop {
                line.clear();
                assert_ne!(request.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
            }
            peer.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nTransfer-Encoding: chunked\r\n\r\n").unwrap();
            let snapshot = "{\"type\":\"snapshot\",\"notifications\":[]}\n";
            write!(peer, "{:x}\r\n{snapshot}\r\n", snapshot.len()).unwrap();
            peer.flush().unwrap();
            ready.send(()).unwrap();
            if requested.recv_timeout(DEADLINE).is_err() {
                return false;
            }
            let ping = "{\"type\":\"ping\"}\n";
            let _ = write!(peer, "{:x}\r\n{ping}\r\n", ping.len());
            let _ = peer.flush();
            // no semantic notification or end-of-body can release the client.
            let closed = match peer.read(&mut [0]) {
                Ok(read) => read == 0,
                Err(error) => error.kind() == std::io::ErrorKind::ConnectionReset,
            };
            // also release a broken implementation before failing the assertion.
            let _ = peer.shutdown(Shutdown::Both);
            closed
        });
        Self {
            client,
            ready: connected,
            ping,
            worker,
        }
    }

    fn connected(&self) {
        self.ready.recv_timeout(DEADLINE).unwrap();
    }

    fn assert_closed_on_ping(self) {
        self.ping.send(()).unwrap();
        assert!(
            self.worker.join().unwrap(),
            "notification stream outlived its feed on ping-only traffic"
        );
    }
}

#[test]
fn dropped_notification_feed_closes_on_ping() {
    let stream = Stream::new();
    let (updates, follow) = crate::feed::notifications(stream.client.clone());
    stream.connected();
    assert!(matches!(
        updates.recv_blocking().unwrap(),
        NotifySignal::Snapshot(_)
    ));
    drop((updates, follow));
    stream.assert_closed_on_ping();
}

#[test]
fn owner_drop_closes_stream_even_with_receiver_retained() {
    let stream = Stream::new();
    let (updates, follow) = crate::feed::notifications(stream.client.clone());
    stream.connected();
    assert!(matches!(
        updates.recv_blocking().unwrap(),
        NotifySignal::Snapshot(_)
    ));
    drop(follow);
    stream.assert_closed_on_ping();
    assert!(updates.recv_blocking().is_err());
}

#[ev_gui::test]
fn replacing_notification_endpoint_retires_old_stream(cx: &mut ev_gui::TestAppContext) {
    use ev_gui::AppContext as _;

    let old = Stream::new();
    let replacement = Stream::new();
    let inbox = cx.new(|_| Inbox::new());
    inbox.update(cx, |inbox, cx| {
        inbox.follow(&[("machine".into(), old.client.clone())], cx);
    });
    old.connected();
    inbox.update(cx, |inbox, cx| {
        inbox.follow(&[("machine".into(), replacement.client.clone())], cx);
    });
    replacement.connected();
    old.assert_closed_on_ping();
    inbox.update(cx, |inbox, cx| inbox.follow(&[], cx));
    replacement.assert_closed_on_ping();
}
