use super::*;
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpStream},
    sync::mpsc,
    time::Instant,
};

const DEADLINE: Duration = Duration::from_secs(3);

fn connect(addr: SocketAddr) -> TcpStream {
    let socket = TcpStream::connect_timeout(&addr, DEADLINE).unwrap();
    socket.set_read_timeout(Some(DEADLINE)).unwrap();
    socket.set_write_timeout(Some(DEADLINE)).unwrap();
    socket
}

fn reader(addr: SocketAddr, id: &str, after: u64) -> BufReader<TcpStream> {
    let mut socket = connect(addr);
    write!(
        socket,
        "GET /v1/sessions/{id}/events?after={after} HTTP/1.1\r\nHost: localhost\r\nX-Ev-Client: disconnect-test\r\nAuthorization: Bearer secret\r\n\r\n"
    )
    .unwrap();
    let mut reader = BufReader::new(socket);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    assert!(line.starts_with("HTTP/1.1 200"), "{line}");
    while !line.contains("\"type\":\"live\"") {
        line.clear();
        assert_ne!(reader.read_line(&mut line).unwrap(), 0);
    }
    reader
}

fn diagnostics(app: &App, id: &str) -> usize {
    app.sessions
        .timing()
        .sessions
        .iter()
        .find(|row| row.id == id)
        .map_or(0, |row| row.subscribers.len())
}

fn wait_for_diagnostics(app: &App, id: &str, expected: usize) -> bool {
    let until = Instant::now() + DEADLINE;
    while diagnostics(app, id) != expected {
        if Instant::now() >= until {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    true
}

#[derive(Clone, Copy, Debug)]
enum Control {
    Retain,
    DisconnectOther,
    DisconnectSyncing,
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn disconnect_does_not_park_workers_during_journal_sync() {
    for control in [
        Control::Retain,
        Control::DisconnectOther,
        Control::DisconnectSyncing,
    ] {
        check_disconnect(control).await;
    }
}

async fn check_disconnect(control: Control) {
    let (root, app, syncing) = fixture();
    let syncing_id = session_id();
    let other_id = "abcdef0123456789abcdef0123456789";
    let other = app
        .sessions
        .create(
            other_id,
            root.path().to_str().unwrap(),
            Vec::new(),
            Settings {
                provider: "codex".into(),
                model: "gpt-5.5".into(),
                permissions: "full-access".into(),
                ..Settings::default()
            },
            None,
        )
        .unwrap();
    let (streamed, id) = if matches!(control, Control::DisconnectOther) {
        (&other, other_id)
    } else {
        (&syncing, syncing_id.as_str())
    };
    let baseline = diagnostics(&app, id);
    let watchers = streamed.info()["watchers"].clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = tokio::sync::watch::channel(false);
    let server = tokio::spawn(crate::transport::serve(
        listener,
        crate::router(app.clone()),
        stopped,
        |_| None,
    ));
    // Blocking client deadlines run on the test thread, not on the workers
    // under test. Preconnect Info before holding the sync gate.
    let mut info = connect(addr);
    let after = streamed.last_seq();
    let readers = [reader(addr, id, after), reader(addr, id, after)];
    assert_eq!(diagnostics(&app, id), baseline + 2);
    assert_eq!(streamed.info()["watchers"], json!(baseline + 2));

    let (entered, at_sync) = mpsc::channel();
    let (release, gate) = mpsc::channel::<()>();
    syncing.before_next_journal_sync(move || {
        entered.send(()).unwrap();
        // Dropping the sender opens the gate even if the test unwinds.
        let _ = gate.recv();
    });
    let writer_session = syncing.clone();
    let writer = tokio::task::spawn_blocking(move || title(&writer_session, "writer"));
    at_sync.recv_timeout(DEADLINE).unwrap();
    let retained = if matches!(control, Control::Retain) {
        Some(readers)
    } else {
        drop(readers);
        None
    };
    let expected = baseline + 2 * usize::from(retained.is_some());
    // The probe must not keep the test thread from releasing sync if a
    // regression makes diagnostics or the summary wait for the writer.
    let (send_probe, probe) = mpsc::channel();
    let probe_app = app.clone();
    let probe_session = streamed.clone();
    let probe_id = id.to_owned();
    let probe_task = tokio::task::spawn_blocking(move || {
        let cleaned = wait_for_diagnostics(&probe_app, &probe_id, expected);
        let _ = send_probe.send(cleaned.then(|| probe_session.info()["watchers"].clone()));
    });
    let membership = probe.recv_timeout(DEADLINE);
    let response = (|| -> std::io::Result<String> {
        info.write_all(b"GET /v1/info HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
        let mut response = String::new();
        info.read_to_string(&mut response)?;
        Ok(response)
    })();
    drop(release);
    writer.await.unwrap();
    probe_task.await.unwrap();
    assert!(
        response
            .as_ref()
            .is_ok_and(|r| r.starts_with("HTTP/1.1 200")),
        "{control:?}: Info did not finish before releasing sync: {response:?}"
    );
    assert_eq!(
        membership,
        Ok(Some(json!(expected))),
        "{control:?}: subscriber membership or diagnostics did not reach {expected} while sync was held"
    );
    assert_eq!(diagnostics(&app, id), expected);
    assert_eq!(streamed.info()["watchers"], json!(expected));
    drop(retained);
    assert!(wait_for_diagnostics(&app, id, baseline));
    assert_eq!(streamed.info()["watchers"], watchers);
    stop.send(true).unwrap();
    server.await.unwrap().unwrap();
}
