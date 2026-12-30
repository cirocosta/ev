//! Opt-in local sshd fixture: no personal host keys, services or SSH config.
use ev_remote::ssh::{Worker, WorkerPool};
use std::io::{BufRead as _, BufReader, Write as _};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::UnixListener;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::time::{Duration, Instant};

fn wait(mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(15);
    while !ready() {
        assert!(Instant::now() < deadline, "local SSH fixture timed out");
        std::thread::sleep(Duration::from_millis(20));
    }
}

struct Server {
    api: Arc<AtomicU32>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl Server {
    fn start(path: &Path) -> Self {
        let listener = UnixListener::bind(path).unwrap();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let api = Arc::new(AtomicU32::new(ev_protocol::API - 1));
        let version = api.clone();
        let stopping = stop.clone();
        let thread = std::thread::spawn(move || {
            while !stopping.load(Ordering::Acquire) {
                let Ok((mut connection, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(10));
                    continue;
                };
                connection
                    .set_read_timeout(Some(Duration::from_secs(1)))
                    .unwrap();
                let mut reader = BufReader::new(connection.try_clone().unwrap());
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or_default() == 0 || line == "\r\n" {
                        break;
                    }
                }
                let body =
                    serde_json::json!({"api": version.load(Ordering::Acquire), "build": "local-ssh-fixture"})
                        .to_string();
                let _ = write!(
                    connection,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                let _ = connection.write_all(body.as_bytes());
            }
        });
        Self {
            api,
            stop,
            thread: Some(thread),
        }
    }
}
impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        self.thread.take().unwrap().join().unwrap();
    }
}

#[test]
#[ignore = "requires EV_SSH_TEST_CONFIG for a private local sshd with alias mini"]
fn private_worker_reconnect_retains_endpoint_and_shutdown_removes_owned_directory() {
    let config = std::env::var("EV_SSH_TEST_CONFIG").expect("private local SSH fixture config");
    let temporary = tempfile::tempdir().unwrap();
    let remote = temporary.path().join("remote.sock");
    let server = Server::start(&remote);
    let settings = temporary.path().join("settings.json");
    let worker = Worker {
        name: "mini".into(),
        host: "mini".into(),
        config,
        socket: remote.to_string_lossy().into_owned(),
    };
    std::fs::write(
        &settings,
        serde_json::to_vec(&serde_json::json!({"ssh_workers":[worker]})).unwrap(),
    )
    .unwrap();
    let pool = WorkerPool::start(settings);
    let mismatch = |api: u32, side: &str| {
        wait(|| {
            pool.snapshot()
                .first()
                .is_some_and(|peer| peer.diagnostic.contains(&format!("speaks API {api};")))
        });
        let peer = pool.snapshot().remove(0);
        assert!(!peer.online && peer.unix.is_empty() && peer.build.is_empty());
        assert!(peer.diagnostic.ends_with(side), "{}", peer.diagnostic);
        assert!(!peer.diagnostic.contains("local-ssh-fixture"));
    };
    mismatch(ev_protocol::API - 1, "Update ev on the remote machine.");
    server.api.store(ev_protocol::API, Ordering::Release);
    wait(|| pool.snapshot().first().is_some_and(|server| server.online));
    let first = pool.snapshot().remove(0);
    assert_eq!(first.build, "local-ssh-fixture");
    let directory = Path::new(&first.unix).parent().unwrap().to_owned();
    assert_eq!(
        std::fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
        0o700
    );
    let status = std::process::Command::new("ssh")
        .args(["-F", "/dev/null", "-S"])
        .arg(directory.join("c"))
        .args(["-O", "exit", "mini"])
        .status()
        .unwrap();
    assert!(status.success());
    wait(|| pool.snapshot().first().is_some_and(|server| !server.online));
    wait(|| pool.snapshot().first().is_some_and(|server| server.online));
    let resumed = pool.snapshot().remove(0);
    assert_eq!(resumed.unix, first.unix);
    assert_eq!(resumed.build, "local-ssh-fixture");
    // a server can also change behind an already connected tunnel.
    server.api.store(ev_protocol::API + 1, Ordering::Release);
    mismatch(ev_protocol::API + 1, "Update ev on this machine.");
    server.api.store(ev_protocol::API, Ordering::Release);
    wait(|| pool.snapshot().first().is_some_and(|peer| peer.online));
    assert_eq!(pool.snapshot()[0].unix, first.unix);
    pool.close();
    assert!(!directory.exists());
}
