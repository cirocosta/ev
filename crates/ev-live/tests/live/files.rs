//! The Files tab's requests: a directory of the session's workspace and
//! its git status, on the wire, and the bound on how many run at once.

use crate::fake_server;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ev_live::{
    Batch, BoxFuture, ClientConfig, ClientSource, Config, DirectoryListing, DirectoryStatus,
    DirectoryUpdate, FILE_REQUESTS, FILE_WAITING, FileContent, FileReadError, Hub, RequestError,
    SaveError, SessionKey, Source, Wakes,
};
use fake_server::FakeServer;
use serde_json::json;
use tokio::sync::mpsc::Sender;
use tokio_util::sync::CancellationToken;

fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out: {what}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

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

type Listing = Result<Arc<DirectoryListing>, RequestError>;

fn list(hub: &Hub, key: &SessionKey, path: &str) -> Listing {
    let (tx, rx) = mpsc::channel();
    let caller = std::thread::current().id();
    hub.list_dir(key, path, move |answer| {
        assert_ne!(std::thread::current().id(), caller, "never the caller's");
        let _ = tx.send(answer);
    });
    rx.recv_timeout(Duration::from_secs(10)).expect("an answer")
}

fn status(hub: &Hub, key: &SessionKey, path: &str) -> Result<Arc<DirectoryStatus>, RequestError> {
    let (tx, rx) = mpsc::channel();
    hub.file_status(key, path, move |answer| {
        let _ = tx.send(answer);
    });
    rx.recv_timeout(Duration::from_secs(10)).expect("an answer")
}

#[test]
fn a_directory_is_asked_for_by_its_path_and_comes_back_whole() {
    let (server, hub, key) = rig();
    server.set_dir(
        "s1",
        "",
        json!({"path": "", "entries": [{"name": "src", "directory": true},
            {"name": "a.rs", "directory": false, "git_status": "M"}],
            "truncated": false, "git_deferred": false}),
    );
    server.set_dir(
        "s1",
        "src/a b",
        json!({"path": "src/a b", "entries": [{"name": "x", "directory": false}],
            "truncated": true, "git_deferred": true}),
    );
    let root = list(&hub, &key, "").expect("the root");
    assert_eq!(root.entries.len(), 2);
    assert_eq!(root.entries[1].git_status, "M");
    let deferred = list(&hub, &key, "src/a b").expect("a folder");
    assert!(deferred.truncated && deferred.git_deferred);
    let seen = server.seen_where("GET", "/v1/sessions/s1/files");
    let paths: Vec<_> = seen.iter().map(|s| s.path.as_str()).collect();
    assert_eq!(
        paths,
        [
            "/v1/sessions/s1/files?path=",
            "/v1/sessions/s1/files?path=src%2Fa%20b"
        ]
    );
    assert!(seen.iter().all(|s| s.client == "test-client"));
    hub.shutdown();
}

#[test]
fn the_git_status_of_a_directory_is_a_request_of_its_own() {
    let (server, hub, key) = rig();
    server.set_dir_status(
        "s1",
        "src",
        json!({"path": "src", "entries": {"a.rs": "M", "n": "?"}}),
    );
    let answer = status(&hub, &key, "src").expect("the status");
    assert_eq!(answer.entries["a.rs"], "M");
    assert_eq!(answer.entries.len(), 2, "clean names are absent");
    let seen = server.seen_where("GET", "/v1/sessions/s1/files/status");
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, "/v1/sessions/s1/files/status?path=src");
    hub.shutdown();
}

#[test]
fn a_refusal_and_an_unknown_machine_fail_with_words() {
    let (_server, hub, key) = rig();
    let error = list(&hub, &key, "nope").unwrap_err();
    assert!(error.to_string().contains("no such directory"), "{error}");
    let error = status(&hub, &SessionKey::new("nowhere", "s1"), "").unwrap_err();
    assert!(error.to_string().contains("nowhere"), "{error}");
    hub.shutdown();
}

/// A source whose file requests wait at a gate, counting how many do.
struct Gated {
    running: Arc<AtomicUsize>,
    most: Arc<AtomicUsize>,
    open: Arc<tokio::sync::Semaphore>,
    asked: Arc<Mutex<Vec<String>>>,
    foreground: Arc<tokio::sync::Semaphore>,
    entered: Arc<AtomicUsize>,
}

impl Gated {
    fn new() -> Self {
        Self {
            running: Arc::default(),
            most: Arc::default(),
            open: Arc::new(tokio::sync::Semaphore::new(0)),
            asked: Arc::default(),
            foreground: Arc::new(tokio::sync::Semaphore::new(0)),
            entered: Arc::default(),
        }
    }
}

impl Source for Gated {
    fn follow(
        &self,
        _: SessionKey,
        _: u64,
        cancel: CancellationToken,
        _out: Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        out: Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move {
            let _out = out;
            cancel.cancelled().await;
        })
    }

    fn list_dir(
        &self,
        _: SessionKey,
        path: String,
    ) -> BoxFuture<'static, Result<DirectoryListing, RequestError>> {
        let (running, most) = (Arc::clone(&self.running), Arc::clone(&self.most));
        let (open, asked) = (Arc::clone(&self.open), Arc::clone(&self.asked));
        Box::pin(async move {
            asked.lock().unwrap().push(path.clone());
            let now = running.fetch_add(1, Ordering::SeqCst) + 1;
            most.fetch_max(now, Ordering::SeqCst);
            let permit = open.acquire().await;
            drop(permit);
            running.fetch_sub(1, Ordering::SeqCst);
            Ok(DirectoryListing {
                path,
                entries: Vec::new(),
                truncated: false,
                git_deferred: false,
            })
        })
    }

    fn read_file(
        &self,
        _: SessionKey,
        path: String,
    ) -> BoxFuture<'static, Result<FileContent, FileReadError>> {
        let gate = Arc::clone(&self.foreground);
        let entered = Arc::clone(&self.entered);
        Box::pin(async move {
            entered.fetch_or(1, Ordering::SeqCst);
            let _permit = gate.acquire().await.unwrap();
            Ok(file(&path, "working text"))
        })
    }

    fn save_file(
        &self,
        _: SessionKey,
        mut file: FileContent,
    ) -> BoxFuture<'static, Result<FileContent, SaveError>> {
        let gate = Arc::clone(&self.foreground);
        let entered = Arc::clone(&self.entered);
        Box::pin(async move {
            entered.fetch_or(2, Ordering::SeqCst);
            let _permit = gate.acquire().await.unwrap();
            file.version = "saved".into();
            Ok(file)
        })
    }
}

fn file(path: &str, content: &str) -> FileContent {
    FileContent {
        path: path.into(),
        content: content.into(),
        version: "opened".into(),
        git_head: None,
    }
}

#[test]
fn interactive_requests_progress_while_background_is_full() {
    let source = Gated::new();
    let open = Arc::clone(&source.open);
    let foreground = Arc::clone(&source.foreground);
    let entered = Arc::clone(&source.entered);
    let hub = Hub::new(Arc::new(source), Wakes::new(|| {}), Config::default());
    let key = SessionKey::new("m", "s");
    let files = hub.file_requests();
    let (started, admitted) = mpsc::channel();
    for _ in 0..FILE_REQUESTS - 2 {
        let started = started.clone();
        let open = Arc::clone(&open);
        files.file_head(
            Box::pin(async move {
                started.send(()).unwrap();
                open.acquire().await.unwrap().forget();
                Some("HEAD".into())
            }),
            CancellationToken::new(),
            |_| {},
        );
    }
    for _ in 0..FILE_REQUESTS - 2 {
        admitted.recv_timeout(Duration::from_secs(10)).unwrap();
    }
    let (rejected, full) = mpsc::channel();
    for n in 0..=FILE_WAITING {
        let rejected = rejected.clone();
        hub.list_dir(&key, &format!("d{n}"), move |answer| {
            if let Err(error) = answer {
                rejected.send(error).unwrap();
            }
        });
    }
    assert_eq!(
        full.recv_timeout(Duration::from_secs(10))
            .unwrap()
            .to_string(),
        "too many file requests"
    );
    let (read, opened) = mpsc::channel();
    let (save, saved) = mpsc::channel();
    files.open_file(&key, "read", move |answer| {
        read.send(answer.map(|(file, _)| file)).unwrap();
    });
    hub.file_requests()
        .save_file(&key, file("save", "draft"), move |answer| {
            save.send(answer).unwrap();
        });
    wait_for(
        "the read and save both enter before either completes",
        || entered.load(Ordering::SeqCst) == 3,
    );
    assert!(matches!(opened.try_recv(), Err(mpsc::TryRecvError::Empty)));
    assert!(matches!(saved.try_recv(), Err(mpsc::TryRecvError::Empty)));
    let (extra, refused) = mpsc::channel();
    hub.read_file(&key, "overflow", move |answer| extra.send(answer).unwrap());
    assert_eq!(
        refused
            .recv_timeout(Duration::from_secs(10))
            .unwrap()
            .unwrap_err()
            .to_string(),
        "too many file requests"
    );
    foreground.add_permits(2);
    let read = opened.recv_timeout(Duration::from_secs(10));
    let save = saved.recv_timeout(Duration::from_secs(10));
    open.add_permits(FILE_REQUESTS + FILE_WAITING);
    assert_eq!(read.unwrap().unwrap().content, "working text");
    let save = save.unwrap().unwrap();
    assert_eq!(save.content, "draft");
    assert_eq!(save.version, "saved");
    hub.shutdown();
}

#[test]
fn file_requests_run_a_few_at_a_time_and_wait_in_a_bounded_line() {
    let source = Gated::new();
    let (running, most, open, asked) = (
        Arc::clone(&source.running),
        Arc::clone(&source.most),
        Arc::clone(&source.open),
        Arc::clone(&source.asked),
    );
    let hub = Hub::new(Arc::new(source), Wakes::new(|| {}), Config::default());
    let key = SessionKey::new("m", "s");
    let (tx, rx) = mpsc::channel();
    let total = FILE_REQUESTS + FILE_WAITING + 10;
    for n in 0..total {
        let tx = tx.clone();
        hub.list_dir(&key, &format!("d{n}"), move |answer| {
            let _ = tx.send((n, answer));
        });
    }
    // Directory work leaves two execution and admission slots for reads/saves.
    let background = FILE_REQUESTS - 2;
    let accepted = background + FILE_WAITING;
    let mut refused = Vec::new();
    for _ in accepted..total {
        let (n, answer) = rx.recv_timeout(Duration::from_secs(10)).expect("a refusal");
        let error = answer.unwrap_err();
        assert_eq!(error.to_string(), "too many file requests");
        refused.push(n);
    }
    assert!(refused.iter().all(|n| *n >= accepted));
    wait_for("the first ones to run", || {
        running.load(Ordering::SeqCst) == background
    });
    // the rest wait their turn.
    assert_eq!(asked.lock().unwrap().len(), background);
    open.add_permits(total);
    let mut answered = 0;
    while answered < accepted {
        let (_, answer) = rx.recv_timeout(Duration::from_secs(10)).expect("an answer");
        answer.expect("a listing");
        answered += 1;
    }
    assert_eq!(
        most.load(Ordering::SeqCst),
        background,
        "never more at once"
    );
    // the line is empty again: a new request runs.
    let (tx, rx) = mpsc::channel();
    hub.list_dir(&key, "again", move |answer| {
        let _ = tx.send(answer);
    });
    rx.recv_timeout(Duration::from_secs(10))
        .expect("an answer")
        .expect("a listing");
    hub.shutdown();
}
