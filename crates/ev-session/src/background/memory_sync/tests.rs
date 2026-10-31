use super::super::{BackgroundConfig, Store as Results};
use super::*;
use crate::{Config, Manager, new_id};
use ev_protocol::FactSource;
use ev_store::memory::Draft;
use std::{
    io::{Read, Write},
    net::TcpListener,
    path::PathBuf,
    sync::{Arc, Mutex},
    thread::{self, JoinHandle},
    time::Instant,
};

type Handler = Arc<dyn Fn(&str) -> (u16, String) + Send + Sync>;
struct Peer {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}
impl Peer {
    fn start(handler: Handler) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let stop = Arc::new(AtomicBool::new(false));
        let requests = Arc::new(Mutex::new(Vec::new()));
        let done = stop.clone();
        let calls = requests.clone();
        let worker = thread::spawn(move || {
            while !done.load(Ordering::Acquire) {
                let (mut socket, _) = match listener.accept() {
                    Ok(value) => value,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    Err(error) => panic!("accept fixture: {error}"),
                };
                // accepted sockets inherit nonblocking mode on macOS.
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_millis(200)))
                    .unwrap();
                let mut bytes = Vec::new();
                let mut buffer = [0; 1024];
                let deadline = Instant::now() + Duration::from_secs(2);
                let complete = loop {
                    if Instant::now() >= deadline || bytes.len() > 16 << 10 {
                        break false;
                    }
                    match socket.read(&mut buffer) {
                        Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                        Ok(0) | Err(_) => break false,
                        Ok(n) => {
                            bytes.extend_from_slice(&buffer[..n]);
                            if bytes.windows(4).any(|s| s == b"\r\n\r\n") {
                                break true;
                            }
                        }
                    }
                };
                // canceled/preheader connections are not HTTP requests.
                if !complete {
                    continue;
                }
                let request = String::from_utf8(bytes).unwrap();
                let first = request.lines().next().unwrap_or_default().to_owned();
                calls.lock().unwrap().push(first.clone());
                let path = first.split_whitespace().nth(1).unwrap_or("/");
                let (status, body) = handler(path);
                let headers = format!(
                    "HTTP/1.1 {status} fixture\r\nConnection: close\r\nContent-Length: {}\r\nContent-Type: application/json\r\n\r\n",
                    body.len()
                );
                let _ = socket.write_all(headers.as_bytes());
                let _ = socket.write_all(body.as_bytes());
            }
        });
        Self {
            url,
            requests,
            stop,
            worker: Some(worker),
        }
    }
}
impl Drop for Peer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.worker.take().unwrap().join().unwrap();
    }
}
#[test]
fn peer_fixture_does_not_dispatch_preheader_disconnect() {
    let peer = Peer::start(Arc::new(|_| (200, "{}".into())));
    let address = peer.url.strip_prefix("http://").unwrap();
    drop(std::net::TcpStream::connect(address).unwrap());
    let mut valid = std::net::TcpStream::connect(address).unwrap();
    valid
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    valid
        .write_all(b"GET /test HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut response = Vec::new();
    valid.read_to_end(&mut response).unwrap();
    assert_eq!(*peer.requests.lock().unwrap(), vec!["GET /test HTTP/1.1"]);
}

fn fixture(urls: Vec<String>) -> (PathBuf, Arc<Manager>, Arc<Background>, Arc<Store>) {
    let root = std::env::temp_dir().join(format!("ev-sync-test-{}", new_id()));
    std::fs::create_dir(&root).unwrap();
    let memory = Arc::new(Store::open(root.join("memory"), "mac").unwrap());
    let mut config = Config::new(root.join("sessions"));
    config.memory = Some(memory.clone());
    config.user_home = root.clone();
    config.config_directory = root.join("home");
    let manager = Arc::new(Manager::open(config).unwrap());
    let peers = Arc::new(move |_cancel: &AtomicBool| {
        Ok(urls
            .iter()
            .enumerate()
            .map(|(i, url)| MemoryPeer {
                name: format!("peer{i}"),
                url: url.clone(),
            })
            .collect::<Vec<_>>())
    });
    let background = Background::with_config(
        manager.clone(),
        Arc::new(Results::new(root.join("results"))),
        BackgroundConfig {
            memory_peers: Some(peers),
            memory_sync_start: Duration::ZERO,
            memory_sync_every: Duration::ZERO,
            policy: Some(Arc::new(|_| Ok((false, 0)))),
            ..Default::default()
        },
    );
    (root, manager, background, memory)
}
fn finish(root: PathBuf, manager: Arc<Manager>, background: Arc<Background>) {
    background.shutdown().unwrap();
    manager.shutdown().unwrap();
    drop(background);
    drop(manager);
    std::fs::remove_dir_all(root).unwrap();
}
fn version() -> Version {
    ev_store::memory::new_fact(
        Draft {
            level: "project".into(),
            scope: "github.com/o/r".into(),
            text: "The project builds with Cargo.".into(),
            ..Default::default()
        },
        FactSource {
            machine: "peer".into(),
            ..Default::default()
        },
        chrono::Utc::now().fixed_offset(),
    )
    .unwrap()
}
#[test]
fn project_sync_is_read_only_filters_scope_and_does_not_refetch_unchanged_digest() {
    let valid = version();
    let mut machine = valid.clone();
    machine.fact.level = "machine".into();
    machine.fact.scope.clear();
    let mut unrelated = valid.clone();
    unrelated.fact.scope = "different-project".into();
    let versions = json!({"versions":[valid,machine,unrelated]}).to_string();
    let peer = Peer::start(Arc::new(move |path| {
        if path.starts_with("/v1/memory/digest") {
            (
                200,
                json!({"projects":{"github.com/o/r":{"count":1,"sum":"a".repeat(32)}}}).to_string(),
            )
        } else {
            assert!(path.contains("project=github.com%2Fo%2Fr"));
            (200, versions.clone())
        }
    }));
    let (root, manager, background, memory) = fixture(vec![peer.url.clone()]);
    background.tick(&AtomicBool::new(false)).unwrap();
    assert_eq!(
        memory
            .facts("project", "github.com/o/r", false)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(memory.facts("machine", "", false).unwrap().len(), 0);
    assert_eq!(
        memory
            .facts("project", "different-project", false)
            .unwrap()
            .len(),
        0
    );
    background.tick(&AtomicBool::new(false)).unwrap();
    let calls = peer.requests.lock().unwrap();
    assert_eq!(
        calls
            .iter()
            .filter(|path| path.contains("/versions"))
            .count(),
        1
    );
    assert!(calls.iter().all(|request| request.starts_with("GET ")));
    drop(calls);
    finish(root, manager, background);
}
#[test]
fn rejected_peer_versions_are_not_fetched_repeatedly_until_digest_changes() {
    let mut invalid = version();
    invalid.fact.text = "password=secret123".into();
    let peer = Peer::start(Arc::new(move |path| {
        if path.contains("/digest") {
            (
                200,
                json!({"projects":{"github.com/o/r":{"count":1,"sum":"b".repeat(32)}}}).to_string(),
            )
        } else {
            (200, json!({"versions":[invalid]}).to_string())
        }
    }));
    let (root, manager, background, memory) = fixture(vec![peer.url.clone()]);
    for _ in 0..2 {
        background.tick(&AtomicBool::new(false)).unwrap();
    }
    assert_eq!(
        memory
            .facts("project", "github.com/o/r", false)
            .unwrap()
            .len(),
        0
    );
    assert_eq!(
        peer.requests
            .lock()
            .unwrap()
            .iter()
            .filter(|path| path.contains("/versions"))
            .count(),
        1
    );
    finish(root, manager, background);
}
#[test]
fn peer_failure_does_not_block_other_peers_and_conflicting_versions_choose_newest() {
    let bad = Peer::start(Arc::new(|_| (503, "unavailable".into())));
    let incoming = Arc::new(Mutex::new(version()));
    let response = incoming.clone();
    let good = Peer::start(Arc::new(move |path| {
        if path.contains("/digest") {
            (
                200,
                json!({"projects":{"github.com/o/r":{"count":1,"sum":"c".repeat(32)}}}).to_string(),
            )
        } else {
            (
                200,
                json!({"versions":[response.lock().unwrap().clone()]}).to_string(),
            )
        }
    }));
    let (root, manager, background, memory) = fixture(vec![bad.url.clone(), good.url.clone()]);
    let mut initial = incoming.lock().unwrap().clone();
    initial.by.machine = "air".into();
    initial.fact.text = "The old project used Make.".into();
    memory.put(initial).unwrap();
    incoming.lock().unwrap().fact.updated =
        Some(chrono::Utc::now().fixed_offset() + ChronoDuration::seconds(1));
    background.tick(&AtomicBool::new(false)).unwrap();
    let fact = memory
        .get(&incoming.lock().unwrap().fact.id)
        .unwrap()
        .unwrap();
    assert_eq!(fact.text, "The project builds with Cargo.");
    let bad_id = format!("{:x}", Sha256::digest(bad.url.as_bytes()));
    assert!(
        background
            .results
            .get("memory-sync", &bad_id)
            .unwrap()
            .unwrap()
            .error
            .contains("503")
    );
    finish(root, manager, background);
}
#[test]
fn cancellation_drops_a_blocked_peer_request_without_storing_failed_retry_state() {
    let peer = Peer::start(Arc::new(|_| {
        thread::sleep(Duration::from_millis(500));
        (200, "{}".into())
    }));
    let (root, manager, background, _memory) = fixture(vec![peer.url.clone()]);
    let cancel = AtomicBool::new(false);
    let start = Instant::now();
    thread::scope(|scope| {
        scope.spawn(|| {
            thread::sleep(Duration::from_millis(30));
            cancel.store(true, Ordering::Release);
        });
        assert!(background.tick(&cancel).is_err());
    });
    assert!(start.elapsed() < Duration::from_millis(300));
    let id = format!("{:x}", Sha256::digest(peer.url.as_bytes()));
    assert!(
        background
            .results
            .get("memory-sync", &id)
            .unwrap()
            .is_none()
    );
    finish(root, manager, background);
}
#[test]
fn oversized_peer_body_is_bounded_before_decoding_and_cannot_mutate_store() {
    let peer = Peer::start(Arc::new(|_| (200, " ".repeat((16 << 20) + 1))));
    let (root, manager, background, memory) = fixture(vec![peer.url.clone()]);
    background.tick(&AtomicBool::new(false)).unwrap();
    assert_eq!(memory.seq().unwrap(), 0);
    let id = format!("{:x}", Sha256::digest(peer.url.as_bytes()));
    assert!(
        background
            .results
            .get("memory-sync", &id)
            .unwrap()
            .unwrap()
            .error
            .contains("exceeds")
    );
    finish(root, manager, background);
}

#[test]
fn slow_memory_peer_does_not_hold_the_model_scheduler_slot() {
    let peer = Peer::start(Arc::new(|_| {
        thread::sleep(Duration::from_millis(400));
        (404, "{}".into())
    }));
    let (root, manager, background, _memory) = fixture(vec![peer.url.clone()]);
    thread::scope(|scope| {
        let pending = scope.spawn(|| background.tick(&AtomicBool::new(false)));
        let until = Instant::now() + Duration::from_secs(1);
        while peer.requests.lock().unwrap().is_empty() {
            assert!(Instant::now() < until);
            thread::sleep(Duration::from_millis(2));
        }
        let start = Instant::now();
        let permit = background
            .acquire(&background.slot, &AtomicBool::new(false))
            .unwrap();
        assert!(start.elapsed() < Duration::from_millis(100));
        drop(permit);
        background
            .tick_memory_sync(&AtomicBool::new(false))
            .unwrap();
        assert!(start.elapsed() < Duration::from_millis(100));
        assert_eq!(peer.requests.lock().unwrap().len(), 1);
        pending.join().unwrap().unwrap();
    });
    finish(root, manager, background);
}
