//! Reading and saving a file of a session's workspace, on the wire: the
//! text and its version, the save's version check, the typed refusals,
//! and a lost connection.

use crate::fake_server;

use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use ev_live::{
    ClientConfig, ClientSource, Config, FileContent, FileReadError, Hub, SaveError, SessionKey,
    Source, Unsupported, Wakes,
};
use fake_server::FakeServer;
use serde_json::json;

fn rig() -> (FakeServer, Hub, SessionKey) {
    let server = FakeServer::start("local");
    server.set_journal(
        "s1",
        vec![
            json!({"seq": 1, "time": "2026-10-18T10:00:00Z", "type": "session",
                "session": {"id": "s1", "cwd": "/w"}})
            .to_string(),
        ],
    );
    let mut config = ClientConfig::new("test-client").socket(server.path());
    config.list_interval = Duration::from_millis(40);
    config.discover_interval = Duration::from_millis(200);
    let hub = Hub::new(
        Arc::new(ClientSource::new(config)) as Arc<dyn Source>,
        Wakes::new(|| {}),
        Config {
            workers: 2,
            client: "test-client".into(),
            shutdown_grace: Duration::from_millis(500),
            ..Config::default()
        },
    );
    (server, hub, SessionKey::new("local", "s1"))
}

fn read(hub: &Hub, key: &SessionKey, path: &str) -> Result<Arc<FileContent>, FileReadError> {
    let (tx, rx) = mpsc::channel();
    let caller = std::thread::current().id();
    hub.read_file(key, path, move |answer| {
        assert_ne!(std::thread::current().id(), caller, "never the caller's");
        let _ = tx.send(answer);
    });
    rx.recv_timeout(Duration::from_secs(10)).expect("an answer")
}

fn save(
    hub: &Hub,
    key: &SessionKey,
    path: &str,
    content: &str,
    version: &str,
) -> Result<Arc<FileContent>, SaveError> {
    let (tx, rx) = mpsc::channel();
    let file = FileContent {
        path: path.into(),
        content: content.into(),
        version: version.into(),
        git_head: None,
    };
    hub.save_file(key, file, move |answer| {
        let _ = tx.send(answer);
    });
    rx.recv_timeout(Duration::from_secs(10)).expect("an answer")
}

#[test]
fn a_file_watch_keeps_unchanged_checks_quiet_and_stops_on_drop() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Checks(mpsc::Sender<tokio::sync::oneshot::Sender<()>>);
    impl Source for Checks {
        fn watch(
            &self,
            cancel: tokio_util::sync::CancellationToken,
            _: tokio::sync::mpsc::Sender<ev_live::DirectoryUpdate>,
        ) -> ev_live::BoxFuture<'static, ()> {
            Box::pin(async move { cancel.cancelled().await })
        }

        fn follow(
            &self,
            _: SessionKey,
            _: u64,
            cancel: tokio_util::sync::CancellationToken,
            _: tokio::sync::mpsc::Sender<ev_live::Batch>,
        ) -> ev_live::BoxFuture<'static, ()> {
            Box::pin(async move { cancel.cancelled().await })
        }

        fn check_file(
            &self,
            _session: SessionKey,
            _path: String,
            version: String,
            _route: Option<ev_live::FolderRoute>,
        ) -> Option<ev_live::BoxFuture<'static, Result<ev_live::file::FileCheck, FileReadError>>>
        {
            assert_eq!(version, "initial");
            let observer = self.0.clone();
            Some(Box::pin(async move {
                let (sent, received) = tokio::sync::oneshot::channel();
                // the next dispatch proves this check completed
                let _ = observer.send(sent);
                let _ = received.await;
                Ok(ev_live::file::FileCheck::new(None))
            }))
        }
    }

    let (sent, checks) = mpsc::channel();
    let wakes = Arc::new(AtomicUsize::new(0));
    let target = Wakes::new({
        let wakes = Arc::clone(&wakes);
        move || {
            wakes.fetch_add(1, Ordering::AcqRel);
        }
    });
    let hub = Hub::new(Arc::new(Checks(sent)), target.clone(), Config::default());
    let watch = hub.file_requests().watch_file(
        SessionKey::new("machine", "session"),
        "notes.md".into(),
        "initial".into(),
        None,
        None,
    );
    let mut releases = checks.recv_timeout(Duration::from_secs(5)).unwrap();
    target.take();
    let baseline = wakes.load(Ordering::Acquire);
    for _ in 0..3 {
        releases.send(()).unwrap();
        releases = checks.recv_timeout(Duration::from_secs(5)).unwrap();
    }
    assert_eq!(watch.slot().generation(), 0);
    assert_eq!(wakes.load(Ordering::Acquire), baseline);
    drop(watch);
    releases.send(()).unwrap();
    assert!(
        checks.recv_timeout(Duration::from_millis(600)).is_err(),
        "a retired watch started another request"
    );
    assert_eq!(wakes.load(Ordering::Acquire), baseline);
    hub.shutdown();
}

#[test]
fn an_unchanged_large_file_slows_its_checks_and_drop_stops_them() {
    struct Checks(mpsc::Sender<String>);
    impl Source for Checks {
        fn watch(
            &self,
            cancel: tokio_util::sync::CancellationToken,
            _: tokio::sync::mpsc::Sender<ev_live::DirectoryUpdate>,
        ) -> ev_live::BoxFuture<'static, ()> {
            Box::pin(async move { cancel.cancelled().await })
        }
        fn follow(
            &self,
            _: SessionKey,
            _: u64,
            cancel: tokio_util::sync::CancellationToken,
            _: tokio::sync::mpsc::Sender<ev_live::Batch>,
        ) -> ev_live::BoxFuture<'static, ()> {
            Box::pin(async move { cancel.cancelled().await })
        }
        fn check_file(
            &self,
            _: SessionKey,
            _: String,
            version: String,
            _: Option<ev_live::FolderRoute>,
        ) -> Option<ev_live::BoxFuture<'static, Result<ev_live::file::FileCheck, FileReadError>>>
        {
            let sent = self.0.clone();
            Some(Box::pin(async move {
                sent.send(version.clone()).unwrap();
                let file = (version == "initial").then(|| FileContent {
                    path: "large.md".into(),
                    content: "x".repeat(1024 * 1024),
                    version: "large".into(),
                    git_head: None,
                });
                Ok(ev_live::file::FileCheck::new(file))
            }))
        }
    }
    let (sent, checks) = mpsc::channel();
    let hub = Hub::new(Arc::new(Checks(sent)), Wakes::new(|| {}), Config::default());
    let watch = hub.file_requests().watch_file(
        SessionKey::new("machine", "session"),
        "large.md".into(),
        "initial".into(),
        None,
        None,
    );
    assert_eq!(
        checks.recv_timeout(Duration::from_secs(5)).unwrap(),
        "initial"
    );
    for _ in 0..4 {
        assert_eq!(
            checks.recv_timeout(Duration::from_secs(2)).unwrap(),
            "large"
        );
    }
    assert!(
        checks.recv_timeout(Duration::from_millis(500)).is_err(),
        "the idle large file was checked too soon"
    );
    assert_eq!(
        checks.recv_timeout(Duration::from_secs(2)).unwrap(),
        "large"
    );
    drop(watch);
    assert!(checks.recv_timeout(Duration::from_millis(1200)).is_err());

    // A known saved baseline can enter the idle cadence without a full reply.
    let watch = hub.file_requests().watch_file(
        SessionKey::new("machine", "session"),
        "large.md".into(),
        "large".into(),
        None,
        Some(ev_live::FileBaseline {
            bytes: Some(1024 * 1024),
            matches: Arc::new(|_| false),
        }),
    );
    for _ in 0..4 {
        assert_eq!(
            checks.recv_timeout(Duration::from_secs(2)).unwrap(),
            "large"
        );
    }
    assert!(checks.recv_timeout(Duration::from_millis(500)).is_err());
    drop(watch);
    assert!(checks.recv_timeout(Duration::from_millis(1200)).is_err());
    hub.shutdown();
}

#[test]
fn a_file_is_read_with_its_version_and_saved_against_it() {
    let (server, hub, key) = rig();
    // Ordinary reads and saves remain available on a peer without watch support.
    server.set_route(
        "GET",
        "/v1/info",
        200,
        json!({"api": ev_protocol::API, "name": "local"}),
    );
    server.set_file("s1", "src/a b.rs", "one\n", "v1");
    let file = read(&hub, &key, "src/a b.rs").expect("the file");
    assert_eq!(
        (file.content.as_str(), file.version.as_str()),
        ("one\n", "v1")
    );
    let saved = save(&hub, &key, "src/a b.rs", "two\n", &file.version).expect("saved");
    assert_eq!(saved.version, "v1+");
    assert_eq!(server.file("s1", "src/a b.rs").unwrap().0, "two\n");
    let puts = server.seen_where("PUT", "/v1/sessions/s1/file");
    assert_eq!(puts.len(), 1);
    assert_eq!(
        puts[0].body,
        json!({"path": "src/a b.rs", "content": "two\n", "version": "v1"})
    );
    let gets = server.seen_where("GET", "/v1/sessions/s1/file");
    assert_eq!(gets[0].path, "/v1/sessions/s1/file?path=src%2Fa%20b.rs");
    hub.shutdown();
}

#[test]
fn a_save_of_a_stale_version_writes_nothing_and_carries_the_servers_file() {
    let (server, hub, key) = rig();
    server.set_file("s1", "a.txt", "agent's text\n", "v2");
    let error = save(&hub, &key, "a.txt", "mine\n", "v1").unwrap_err();
    match error {
        SaveError::Conflict { server: Some(now) } => {
            assert_eq!(
                (now.content.as_str(), now.version.as_str()),
                ("agent's text\n", "v2")
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(server.file("s1", "a.txt").unwrap().0, "agent's text\n");
    hub.shutdown();
}

#[test]
fn a_file_the_server_does_not_serve_as_text_is_typed() {
    let (server, hub, key) = rig();
    for (path, text, kind) in [
        ("b.bin", "file must contain UTF-8 text", Unsupported::Binary),
        (
            "big",
            "file must be a regular text file of at most 1 MB",
            Unsupported::Oversized,
        ),
        (
            "either",
            "file must be UTF-8 text of at most 1 MB",
            Unsupported::BinaryOrOversized,
        ),
    ] {
        server.refuse_file("s1", path, 400, "invalid", text);
        match read(&hub, &key, path).unwrap_err() {
            FileReadError::Unsupported { kind: got, message } => {
                assert_eq!((got, &*message), (kind, text));
            }
            other => panic!("{other:?}"),
        }
    }
    assert!(matches!(
        read(&hub, &key, "gone").unwrap_err(),
        FileReadError::Missing(_)
    ));
    let error = read(&hub, &SessionKey::new("nowhere", "s1"), "a").unwrap_err();
    assert!(error.to_string().contains("nowhere"), "{error}");
    let error = save(&hub, &SessionKey::new("nowhere", "s1"), "a", "", "v").unwrap_err();
    assert!(matches!(error, SaveError::Failed(_)), "{error:?}");
    hub.shutdown();
}

#[test]
fn a_lost_connection_is_uncertain() {
    let (server, hub, key) = rig();
    server.set_file("s1", "a.txt", "one\n", "v1");
    read(&hub, &key, "a.txt").expect("known machine");
    server.set_down(true);
    let error = save(&hub, &key, "a.txt", "two\n", "v1").unwrap_err();
    assert!(matches!(error, SaveError::Uncertain(_)), "{error:?}");
    assert!(server.seen_where("PUT", "/v1/sessions/s1/file").is_empty());
    server.set_down(false);
    assert_eq!(server.file("s1", "a.txt").unwrap().0, "one\n");
    hub.shutdown();
}

#[test]
fn a_put_that_is_read_and_then_cut_is_uncertain_and_never_sent_again() {
    let (server, hub, key) = rig();
    server.set_file("s1", "a.txt", "one\n", "v1");
    read(&hub, &key, "a.txt").expect("known machine");
    // the server reads the PUT and closes the connection: unlike a server
    // that is down, a retry would be seen
    server.set_drop_puts(true);
    let error = save(&hub, &key, "a.txt", "two\n", "v1").unwrap_err();
    assert!(matches!(error, SaveError::Uncertain(_)), "{error:?}");
    assert_eq!(
        server.seen_where("PUT", "/v1/sessions/s1/file").len(),
        1,
        "the client sent the save once"
    );
    hub.shutdown();
}

#[test]
fn an_answer_that_cannot_be_read_after_the_save_was_accepted_is_uncertain() {
    let (server, hub, key) = rig();
    server.set_file("s1", "a.txt", "one\n", "v1");
    // the server accepted the PUT and answered 200 with a body that is no file
    server.set_route("PUT", "/v1/sessions/s1/file", 200, json!({"saved": true}));
    let error = save(&hub, &key, "a.txt", "two\n", "v1").unwrap_err();
    assert!(matches!(error, SaveError::Uncertain(_)), "{error:?}");
    assert_eq!(
        server.seen_where("PUT", "/v1/sessions/s1/file").len(),
        1,
        "never sent again"
    );
    hub.shutdown();
}

#[test]
fn a_kept_handle_makes_the_same_requests_as_the_hub() {
    let (server, hub, key) = rig();
    server.set_file("s1", "a.txt", "one\n", "v1");
    let handle = hub.file_requests().clone();
    let (read_tx, read_rx) = mpsc::channel();
    handle.read_file(&key, "a.txt", move |answer| {
        let _ = read_tx.send(answer);
    });
    let read = read_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(read.unwrap().version, "v1");
    let (save_tx, save_rx) = mpsc::channel();
    let file = FileContent {
        path: "a.txt".into(),
        content: "two\n".into(),
        version: "v1".into(),
        git_head: None,
    };
    handle.save_file(&key, file, move |answer| {
        let _ = save_tx.send(answer);
    });
    let saved = save_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(saved.unwrap().version, "v1+");
    assert_eq!(server.file("s1", "a.txt").unwrap().0, "two\n");
    hub.shutdown();
}
