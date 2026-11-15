//! Reading and saving a file of a session's workspace, on the wire: the
//! text and its version, the save's version check, the typed refusals,
//! and a lost connection.

#[path = "support/fake_server.rs"]
mod fake_server;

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
fn a_file_is_read_with_its_version_and_saved_against_it() {
    let (server, hub, key) = rig();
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
