use super::tunnel::ConnectError;
use super::{Tunnel, Worker, read_workers};
use crate::Error;
use crate::discovery::Server;
use std::collections::HashMap;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Default)]
struct Published {
    servers: HashMap<String, Server>,
    diagnostic: Option<String>,
}

struct Job {
    worker: Worker,
    cancel: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

/// Watches worker settings, retaining the last valid configuration on bad edits.
/// A worker's local socket path remains stable across connection retries.
pub struct WorkerPool {
    cancel: Arc<AtomicBool>,
    published: Arc<Mutex<Published>>,
    monitor: Mutex<Option<JoinHandle<()>>>,
}

impl WorkerPool {
    pub fn start(settings: PathBuf) -> Self {
        let cancel = Arc::new(AtomicBool::new(false));
        let published = Arc::new(Mutex::new(Published::default()));
        let worker_cancel = Arc::clone(&cancel);
        let worker_published = Arc::clone(&published);
        let monitor = thread::spawn(move || monitor(&settings, &worker_cancel, &worker_published));
        Self {
            cancel,
            published,
            monitor: Mutex::new(Some(monitor)),
        }
    }

    pub fn snapshot(&self) -> Vec<Server> {
        let Ok(published) = self.published.lock() else {
            return Vec::new();
        };
        let mut servers: Vec<_> = published.servers.values().cloned().collect();
        servers.sort_by(|a, b| a.name.cmp(&b.name));
        servers
    }

    pub fn diagnostic(&self) -> Option<String> {
        self.published.lock().ok()?.diagnostic.clone()
    }

    pub fn close(&self) {
        self.cancel.store(true, Ordering::Release);
        if let Ok(mut monitor) = self.monitor.lock()
            && let Some(monitor) = monitor.take()
        {
            let _ = monitor.join();
        }
    }
}

impl Drop for WorkerPool {
    fn drop(&mut self) {
        self.close();
    }
}

fn monitor(settings: &std::path::Path, cancel: &AtomicBool, published: &Arc<Mutex<Published>>) {
    let mut jobs: HashMap<String, Job> = HashMap::new();
    while !cancel.load(Ordering::Acquire) {
        match read_workers(settings) {
            Ok(workers) => {
                let desired: HashMap<_, _> = workers
                    .into_iter()
                    .map(|worker| (worker.name.clone(), worker))
                    .collect();
                let removed: Vec<_> = jobs
                    .iter()
                    .filter(|(name, job)| desired.get(*name) != Some(&job.worker))
                    .map(|(name, _)| name.clone())
                    .collect();
                for name in removed {
                    if let Some(job) = jobs.remove(&name) {
                        job.cancel.store(true, Ordering::Release);
                        let _ = job.thread.join();
                    }
                    if let Ok(mut published) = published.lock() {
                        published.servers.remove(&format!("ssh:{name}"));
                    }
                }
                for (name, worker) in desired {
                    if jobs.contains_key(&name) {
                        continue;
                    }
                    let job_cancel = Arc::new(AtomicBool::new(false));
                    let thread_cancel = Arc::clone(&job_cancel);
                    let thread_worker = worker.clone();
                    let thread_published = Arc::clone(published);
                    publish(
                        published,
                        Server {
                            name: format!("ssh:{name}"),
                            diagnostic: "connecting".into(),
                            ..Server::default()
                        },
                    );
                    let thread = thread::spawn(move || {
                        worker_loop(&thread_worker, &thread_cancel, &thread_published);
                    });
                    jobs.insert(
                        name,
                        Job {
                            worker,
                            cancel: job_cancel,
                            thread,
                        },
                    );
                }
                if let Ok(mut published) = published.lock() {
                    published.diagnostic = None;
                }
            }
            Err(error) => {
                if let Ok(mut published) = published.lock() {
                    published.diagnostic =
                        Some(format!("SSH workers: fix {}: {error}", settings.display()));
                }
            }
        }
        pause(cancel, Duration::from_secs(1));
    }
    for job in jobs.values() {
        job.cancel.store(true, Ordering::Release);
    }
    for (_, job) in jobs {
        let _ = job.thread.join();
    }
}

fn publish(published: &Mutex<Published>, server: Server) {
    if let Ok(mut published) = published.lock() {
        published.servers.insert(server.name.clone(), server);
    }
}

fn worker_loop(worker: &Worker, cancel: &AtomicBool, published: &Mutex<Published>) {
    let directory = match tempfile::Builder::new()
        .prefix("ev-ssh-")
        .tempdir_in("/tmp")
    {
        Ok(directory) => Arc::new(directory),
        Err(error) => {
            publish_failure(worker, published, error.into());
            return;
        }
    };
    if let Err(error) = fs::set_permissions(directory.path(), fs::Permissions::from_mode(0o700)) {
        publish_failure(worker, published, error.into());
        return;
    }
    let mut delay = None;
    while !cancel.load(Ordering::Acquire) {
        let connected = match Tunnel::connect_in(
            worker,
            Arc::clone(&directory),
            cancel,
            Duration::from_secs(12),
        ) {
            Ok(mut tunnel) => {
                let mut server = Server {
                    name: format!("ssh:{}", worker.name),
                    unix: tunnel.socket().to_string_lossy().into_owned(),
                    online: true,
                    ..Server::default()
                };
                server.answered(tunnel.info());
                publish(published, server);
                let socket = tunnel.socket().to_owned();
                let mismatch = watch(&worker.name, &socket, cancel, published, || {
                    tunnel.running()
                });
                drop(tunnel);
                if !cancel.load(Ordering::Acquire) {
                    publish_failure(
                        worker,
                        published,
                        mismatch.unwrap_or_else(|| Error("SSH exited".into()).into()),
                    );
                }
                true
            }
            Err(error) if !cancel.load(Ordering::Acquire) => {
                publish_failure(worker, published, error);
                false
            }
            Err(_) => false,
        };
        let wait = next_delay(connected, delay);
        pause(cancel, wait);
        delay = Some(wait);
    }
}

/// Republish a connected worker's state until its tunnel ends. The SSH
/// process is checked often since that is cheap and notices most drops;
/// the remote server only every few seconds, sooner while it is failing.
fn watch(
    name: &str,
    socket: &std::path::Path,
    cancel: &AtomicBool,
    published: &Mutex<Published>,
    mut running: impl FnMut() -> bool,
) -> Option<ConnectError> {
    // connecting just probed the remote.
    let mut next = Instant::now() + Duration::from_secs(5);
    while !cancel.load(Ordering::Acquire) && running() {
        if Instant::now() < next {
            pause(cancel, Duration::from_millis(300));
            continue;
        }
        match super::tunnel::probe(socket) {
            Ok(info) => {
                let mut server = Server {
                    name: format!("ssh:{name}"),
                    unix: socket.to_string_lossy().into_owned(),
                    online: true,
                    ..Server::default()
                };
                server.answered(&info);
                publish(published, server);
                next = Instant::now() + Duration::from_secs(5);
            }
            Err(error @ ConnectError::Mismatch(_)) => return Some(error),
            Err(ConnectError::Retry(_)) => {
                publish(
                    published,
                    Server {
                        name: format!("ssh:{name}"),
                        diagnostic:
                            "waiting for compatible remote ev; check its socket and version".into(),
                        ..Server::default()
                    },
                );
                next = Instant::now() + Duration::from_secs(1);
            }
        }
    }
    None
}

/// The pause before reconnecting, given whether the last attempt connected
/// and the pause before it: failures in a row double it up to 30 s, and a
/// tunnel that came up starts over.
fn next_delay(connected: bool, previous: Option<Duration>) -> Duration {
    match previous {
        Some(previous) if !connected => (previous * 2).min(Duration::from_secs(30)),
        _ => Duration::from_secs(1),
    }
}

fn publish_failure(worker: &Worker, published: &Mutex<Published>, error: ConnectError) {
    if let Ok(mut published) = published.lock() {
        // only a version mismatch is written for other machines to read.
        // keep local connection details out of the server list.
        let diagnostic = match &error {
            ConnectError::Mismatch(message) => message.to_string(),
            ConnectError::Retry(_) => {
                "check SSH authentication, host key and remote ev socket".into()
            }
        };
        published.servers.insert(
            format!("ssh:{}", worker.name),
            Server {
                name: format!("ssh:{}", worker.name),
                diagnostic,
                ..Server::default()
            },
        );
        published.diagnostic = Some(format!(
            "SSH worker {}: {}",
            worker.name,
            error.into_error()
        ));
    }
}

fn pause(cancel: &AtomicBool, duration: Duration) {
    let end = Instant::now() + duration;
    while !cancel.load(Ordering::Acquire) && Instant::now() < end {
        thread::sleep(
            end.saturating_duration_since(Instant::now())
                .min(Duration::from_millis(20)),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    #[test]
    fn malformed_reload_retains_existing_workers_and_shutdown_reaps_jobs() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("settings.json");
        let config = temp.path().join("ssh_config");
        fs::write(&config, "Host fixture\n HostName 127.0.0.1\n Port 1\n").unwrap();
        let worker = Worker {
            name: "fixture".into(),
            host: "fixture".into(),
            config: config.to_string_lossy().into_owned(),
            socket: "/missing".into(),
        };
        fs::write(
            &path,
            serde_json::to_vec(&serde_json::json!({"ssh_workers":[worker]})).unwrap(),
        )
        .unwrap();
        let pool = WorkerPool::start(path.clone());
        let deadline = Instant::now() + Duration::from_secs(3);
        while pool.snapshot().is_empty() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(pool.snapshot().len(), 1);
        let mut file = FileForTest::create(&path).unwrap();
        file.write_all(b"{\"ssh_workers\":null}").unwrap();
        drop(file);
        thread::sleep(Duration::from_millis(1100));
        assert_eq!(pool.snapshot().len(), 1);
        assert!(pool.diagnostic().is_some());
        let start = Instant::now();
        pool.close();
        assert!(start.elapsed() < Duration::from_secs(3));
    }

    #[test]
    fn backoff_doubles_on_failures_and_restarts_after_a_connection() {
        let mut delay = None;
        let mut waits = Vec::new();
        for connected in [
            false, false, false, true, false, false, false, false, false, false,
        ] {
            let wait = next_delay(connected, delay);
            waits.push(wait.as_secs());
            delay = Some(wait);
        }
        assert_eq!(waits, [1, 2, 4, 1, 2, 4, 8, 16, 30, 30]);
    }

    #[test]
    fn a_healthy_tunnel_is_probed_every_few_seconds() {
        use std::io::{BufRead as _, BufReader};
        use std::os::unix::fs::PermissionsExt as _;
        let temp = tempfile::tempdir().unwrap();
        let socket = temp.path().join("s");
        let listener = std::os::unix::net::UnixListener::bind(&socket).unwrap();
        fs::set_permissions(&socket, fs::Permissions::from_mode(0o600)).unwrap();
        let probes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = Arc::clone(&probes);
        thread::spawn(move || {
            for connection in listener.incoming() {
                let mut connection = connection.unwrap();
                let mut reader = BufReader::new(connection.try_clone().unwrap());
                let mut line = String::new();
                while reader.read_line(&mut line).is_ok_and(|n| n > 0) && line != "\r\n" {
                    line.clear();
                }
                count.fetch_add(1, Ordering::Relaxed);
                let body = serde_json::json!({"api": ev_protocol::API}).to_string();
                let _ = write!(
                    connection,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = Arc::clone(&cancel);
        let stopper = thread::spawn(move || {
            thread::sleep(Duration::from_secs(3));
            stop.store(true, Ordering::Release);
        });
        let published = Mutex::new(Published::default());
        let mut checks = 0;
        watch("fixture", &socket, &cancel, &published, || {
            checks += 1;
            true
        });
        stopper.join().unwrap();
        // the tunnel process is still checked often; the remote is not.
        assert!(checks >= 5, "{checks} tunnel checks");
        let probes = probes.load(Ordering::Relaxed);
        assert!(probes <= 1, "{probes} probes in 3 s");
    }

    type FileForTest = std::fs::File;
}
