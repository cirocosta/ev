//! Process-wide effects of the production source: threads, descriptors,
//! and tasks. These run in a test binary of their own, one test at a
//! time, because another test's sockets and threads would count too.
//!
//! This is its own test target, not a module of the combined binary: it
//! counts the threads and descriptors of the process, which other tests
//! would change.

#[path = "support/fake_server.rs"]
mod fake_server;

use std::sync::Arc;
use std::time::{Duration, Instant};

use ev_live::{ClientConfig, ClientSource, Config, Hub, SessionKey, Source, Status, Wakes};
use fake_server::{FakeServer, fixture};
use parking_lot::Mutex;

/// One test at a time: the counts belong to the process.
static ALONE: Mutex<()> = Mutex::new(());

const WAIT: Duration = Duration::from_secs(20);

fn wait_for(what: &str, limit: Duration, mut check: impl FnMut() -> bool) {
    let start = Instant::now();
    while !check() {
        assert!(start.elapsed() < limit, "timed out after {limit:?}: {what}");
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn hub(server: &FakeServer) -> Hub {
    let mut config = ClientConfig::new("test-client").socket(server.path());
    config.list_interval = Duration::from_millis(40);
    config.discover_interval = Duration::from_millis(200);
    let source = Arc::new(ClientSource::new(config)) as Arc<dyn Source>;
    Hub::new(
        source,
        Wakes::new(|| {}),
        Config {
            workers: 2,
            client: "test-client".into(),
            shutdown_grace: Duration::from_millis(500),
            retain_closed: 0,
            ..Config::default()
        },
    )
}

fn id(n: usize) -> String {
    format!("{n:032x}")
}

fn threads() -> usize {
    #[cfg(target_os = "linux")]
    {
        let status = std::fs::read_to_string("/proc/self/status").unwrap();
        status
            .lines()
            .find_map(|l| l.strip_prefix("Threads:"))
            .and_then(|v| v.trim().parse().ok())
            .unwrap()
    }
    #[cfg(not(target_os = "linux"))]
    {
        // one line for each thread after the header.
        let out = std::process::Command::new("ps")
            .args(["-M", "-p", &std::process::id().to_string()])
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).lines().count() - 1
    }
}

fn descriptors() -> usize {
    std::fs::read_dir("/dev/fd").unwrap().count()
}

#[test]
fn two_hundred_follows_share_the_runtime_and_release_their_descriptors() {
    let _alone = ALONE.lock();
    let server = FakeServer::start("alpha");
    let lines = fixture("idle");
    for n in 0..200 {
        server.set_journal(&id(n), lines.clone());
    }
    let hub = hub(&server);
    // let the hub's own tasks start before counting.
    std::thread::sleep(Duration::from_millis(500));
    let (threads_before, fds_before) = (threads(), descriptors());
    let slots: Vec<_> = (0..200)
        .map(|n| hub.open(SessionKey::new("alpha", &id(n))))
        .collect();
    for slot in &slots {
        wait_for("a follow reaches live", WAIT, || {
            slot.load().status == Status::Live
        });
        assert_eq!(slot.load().seq, 17);
    }
    let threads_during = threads();
    println!("threads: {threads_before} before, {threads_during} with 200 follows");
    assert!(
        threads_during < threads_before + 16,
        "{threads_before} threads before, {threads_during} with 200 follows"
    );
    assert!(
        server.most_streams() >= 100,
        "the streams really overlapped"
    );
    // each open follow is a socket on either side: the server's and ours.
    let fds_during = descriptors();
    println!("descriptors: {fds_before} before, {fds_during} with 200 follows");
    assert!(fds_during >= fds_before + 200);
    for n in 0..200 {
        hub.close(&SessionKey::new("alpha", &id(n)));
    }
    wait_for("the descriptors come back", WAIT, || {
        descriptors() <= fds_before + 8
    });
    wait_for("the server sees every stream end", WAIT, || {
        server.open_streams() == 0
    });
    hub.shutdown();
}

#[test]
fn shutdown_with_open_follows_and_a_hung_server_leaves_no_task() {
    let _alone = ALONE.lock();
    let server = FakeServer::start("alpha");
    server.set_journal(&id(1), fixture("idle"));
    let hub = hub(&server);
    let first = hub.open(SessionKey::new("alpha", &id(1)));
    wait_for("the first follow is live", WAIT, || {
        first.load().status == Status::Live
    });
    // from now on the server accepts and never answers.
    server.set_hang(true);
    server.drop_streams();
    let _others: Vec<_> = (2..8)
        .map(|n| {
            server.set_journal(&id(n), fixture("idle"));
            hub.open(SessionKey::new("alpha", &id(n)))
        })
        .collect();
    wait_for("requests hang", WAIT, || server.hung() >= 3);
    assert!(hub.tasks() > 4);
    let started = Instant::now();
    hub.shutdown();
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "shutdown took {:?}",
        started.elapsed()
    );
    // the tasks are gone: their connections closed.
    wait_for("the hung requests end", Duration::from_secs(2), || {
        server.hung() == 0
    });
}
