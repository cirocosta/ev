use std::io::{BufRead, BufReader, Write};
use std::process::{Child, Command, Stdio};

use super::*;

/// A short directory: the socket must fit `sun_path` on macOS.
fn scratch() -> tempfile::TempDir {
    // /tmp is a symlink on macOS; the identity resolves it, so tests do too.
    let real = fs::canonicalize("/tmp").expect("/tmp");
    tempfile::Builder::new()
        .prefix("evd")
        .tempdir_in(real)
        .expect("temp dir")
}

fn identity(dir: &Path, home: &str) -> Identity {
    Identity::new(
        &dir.join("ev.sock"),
        &dir.join("home/settings.json"),
        &dir.join("codex"),
        &dir.join(home),
    )
    .expect("identity")
}

// a test that forks (the crashed-owner child) can hold a copy of another
// test's lock descriptor for the instant before exec, so a just-released
// lock is retried for a moment.
fn owner(identity: &Identity) -> Owner {
    let until = Instant::now() + Duration::from_secs(2);
    loop {
        match Instance::acquire(identity).expect("acquire") {
            Role::Owner(owner) => return owner,
            Role::Other(_) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(10));
            }
            Role::Other(_) => panic!("expected to own the instance"),
        }
    }
}

fn other(identity: &Identity) -> Other {
    match Instance::acquire(identity).expect("acquire") {
        Role::Other(other) => other,
        Role::Owner(_) => panic!("expected another owner"),
    }
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).expect("metadata").permissions().mode() & 0o777
}

fn session(id: &str) -> String {
    id.to_owned()
}

fn recv(requests: &Receiver<Request>) -> Request {
    requests
        .recv_timeout(Duration::from_secs(5))
        .expect("a request")
}

#[test]
fn two_owners_cannot_coexist() {
    let dir = scratch();
    let id = identity(dir.path(), "home");
    let first = owner(&id);
    let second = other(&id);
    assert_eq!(second.socket(), first.socket());
    drop(first);
    // the lock went with it: the next launch owns the instance.
    let _again = owner(&id);
}

#[test]
fn local_editor_has_an_independent_owner() {
    let dir = scratch();
    let workbench = identity(dir.path(), "home");
    let local = workbench.clone().local();
    assert_ne!(workbench.key(), local.key());
    let _workbench = owner(&workbench);
    let _local = owner(&local);
    assert!(matches!(Instance::acquire(&local).unwrap(), Role::Other(_)));
}

#[test]
fn every_request_kind_is_delivered_in_order() {
    let dir = scratch();
    let id = identity(dir.path(), "home");
    let mut first = owner(&id);
    let requests = first.requests().expect("requests");
    assert!(first.requests().is_none());
    let second = other(&id);
    let sent = [
        Request::Activate,
        Request::Open {
            session: session("abc"),
        },
        Request::OpenLocal {
            session: "0123456789abcdef0123456789abcdef".into(),
        },
        Request::Settings,
    ];
    for request in &sent {
        second.send(request.clone()).expect("send");
        assert_eq!(&recv(&requests), request);
    }
}

#[test]
fn forward_calls_back_for_each_request() {
    let dir = scratch();
    let id = identity(dir.path(), "home");
    let mut first = owner(&id);
    let (seen, results) = mpsc::channel();
    let handle = first
        .forward(move |request| seen.send(request).expect("receiver lives"))
        .expect("forward");
    other(&id).send(Request::Settings).expect("send");
    assert_eq!(
        results
            .recv_timeout(Duration::from_secs(5))
            .expect("callback"),
        Request::Settings
    );
    // dropping the owner closes the queue and ends the forwarder.
    drop(first);
    handle.join().expect("forwarder ends");
}

#[test]
fn dropping_the_owner_removes_its_socket() {
    let dir = scratch();
    let id = identity(dir.path(), "home");
    let first = owner(&id);
    let socket = first.socket().to_owned();
    assert!(socket.exists());
    drop(first);
    assert!(!socket.exists());
}

#[test]
fn a_stale_socket_file_is_replaced() {
    let dir = scratch();
    let id = identity(dir.path(), "home");
    let socket = owner(&id).socket().to_owned();
    // a crashed owner leaves its socket file behind and no listener.
    drop(UnixListener::bind(&socket).expect("bind a stale socket"));
    assert!(socket.exists());
    let mut next = owner(&id);
    let requests = next.requests().expect("requests");
    other(&id).send(Request::Activate).expect("send");
    assert_eq!(recv(&requests), Request::Activate);
}

#[test]
fn a_file_that_is_not_a_socket_is_not_removed() {
    let dir = scratch();
    let id = identity(dir.path(), "home");
    drop(owner(&id));
    let socket = dir.path().join(format!("viewer-{}.sock", id.key()));
    fs::write(&socket, "precious").expect("write");
    // a forking test can hold a copy of the lock for an instant, which
    // makes this launch an `Other`; retry until the lock is free.
    let until = Instant::now() + Duration::from_secs(2);
    let result = loop {
        match Instance::acquire(&id) {
            Ok(Role::Other(_)) if Instant::now() < until => {
                std::thread::sleep(Duration::from_millis(10));
            }
            done => break done,
        }
    };
    match result {
        Err(Error::Unsafe { path, .. }) => assert_eq!(path, socket),
        Err(other) => panic!("unexpected error {other}"),
        Ok(_) => panic!("must not replace a regular file"),
    }
    assert_eq!(fs::read_to_string(&socket).expect("read"), "precious");
}

const CHILD_STATE: &str = "EV_DESK_TEST_INSTANCE_STATE";

/// The child process of `a_crashed_owner_is_replaced`: it owns the
/// instance until the parent kills it, so nothing cleans up after it.
#[test]
fn child_owner() {
    let Some(dir) = std::env::var_os(CHILD_STATE) else {
        return;
    };
    let _owner = owner(&identity(Path::new(&dir), "home"));
    // separate the marker from the single-threaded test runner's prefix.
    println!("\nready");
    std::io::stdout().flush().expect("flush");
    std::thread::sleep(Duration::from_secs(60));
}

struct Killed(Child);

impl Drop for Killed {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn a_crashed_owner_is_replaced() {
    let dir = scratch();
    let id = identity(dir.path(), "home");
    let mut child = Killed(
        Command::new(std::env::current_exe().expect("test executable"))
            .args(["--exact", "instance::tests::child_owner", "--nocapture"])
            .env(CHILD_STATE, dir.path())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn"),
    );
    let stdout = child.0.stdout.take().expect("stdout");
    let mut lines = BufReader::new(stdout).lines();
    assert!(lines.any(|line| line.is_ok_and(|line| line == "ready")));
    // while it lives, it is the owner.
    let live = other(&id);
    live.send(Request::Activate).expect("the child answers");
    let socket = live.socket().to_owned();
    // killed, as by a crash: no drop runs and the socket file stays.
    child.0.kill().expect("kill");
    child.0.wait().expect("wait");
    assert!(socket.exists(), "a crash leaves the socket file");
    let mut next = owner(&id);
    let requests = next.requests().expect("requests");
    other(&id).send(Request::Settings).expect("send");
    assert_eq!(recv(&requests), Request::Settings);
}

#[test]
fn a_hung_owner_times_out() {
    let dir = scratch();
    let socket = dir.path().join("hung.sock");
    // it accepts connections in the kernel and never reads or answers.
    let _listener = UnixListener::bind(&socket).expect("bind");
    let start = Instant::now();
    let result = Other { socket }.send(Request::Activate);
    let took = start.elapsed();
    assert!(matches!(result, Err(SendError::Timeout(_))), "{result:?}");
    assert!(took >= Duration::from_millis(1900), "{took:?}");
    assert!(took < Duration::from_secs(4), "{took:?}");
    assert!(result.unwrap_err().to_string().contains("hung.sock"));
}

#[test]
fn an_owner_that_has_not_bound_yet_is_waited_for() {
    let dir = scratch();
    let socket = dir.path().join("late.sock");
    let late = socket.clone();
    let binder = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        let listener = UnixListener::bind(&late).expect("bind");
        let (stream, _) = listener.accept().expect("accept");
        let mut stream = stream;
        wire::read_line(&stream).expect("line");
        wire::write_line(&mut stream, &wire::Reply::ok()).expect("reply");
    });
    Other { socket }.send(Request::Activate).expect("send");
    binder.join().expect("binder");
}

#[test]
fn a_monitor_is_its_own_instance_per_target() {
    let dir = scratch();
    let workbench = identity(dir.path(), "home");
    let target = |machine: &str, number: u64| {
        crate::monitor::Monitor::new(machine, "/src/ev", "example/ev", number).expect("target")
    };
    let first = workbench.monitor(&target("", 42));
    // the workbench keeps the instance key it always had.
    assert_eq!(workbench.key().len(), 16);
    assert_eq!(first.key().len(), 18);
    assert_eq!(first.key(), workbench.monitor(&target("", 42)).key());
    assert_ne!(first.key(), workbench.key(), "not the workbench's instance");
    assert_ne!(
        first.key(),
        workbench.monitor(&target("", 43)).key(),
        "another pull request is another window"
    );
    assert_ne!(
        first.key(),
        workbench.monitor(&target("ssh:beta", 42)).key(),
        "another machine is another window"
    );
    let mut own = owner(&first);
    let requests = own.requests().expect("requests");
    // a repeat launch for the same target hands off to the window that has it.
    other(&first)
        .send(Request::Monitor {
            machine: String::new(),
            root: "/src/ev".into(),
            owner: "example".into(),
            name: "ev".into(),
            number: 42,
        })
        .expect("send");
    assert!(matches!(
        recv(&requests),
        Request::Monitor { number: 42, .. }
    ));
    // the other target and the workbench are owned at the same time.
    let _second = owner(&workbench.monitor(&target("", 43)));
    let _workbench = owner(&workbench);
}

#[test]
fn identities_that_differ_are_independent() {
    let dir = scratch();
    let a = identity(dir.path(), "home-a");
    let b = identity(dir.path(), "home-b");
    assert_ne!(a.key(), b.key());
    let _first = owner(&a);
    let _second = owner(&b);
    // each of the four values counts.
    let base = |s: &str, st: &str, c: &str, h: &str| {
        Identity::new(Path::new(s), Path::new(st), Path::new(c), Path::new(h)).expect("identity")
    };
    let keys = [
        base("/a/ev.sock", "/s", "/c", "/h"),
        base("/b/ev.sock", "/s", "/c", "/h"),
        base("/a/ev.sock", "/s2", "/c", "/h"),
        base("/a/ev.sock", "/s", "/c2", "/h"),
        base("/a/ev.sock", "/s", "/c", "/h2"),
        // the boundary between values matters.
        base("/a/ev.sock", "/sc", "/", "/h"),
    ]
    .map(|identity| identity.key());
    let unique: std::collections::HashSet<_> = keys.iter().collect();
    assert_eq!(unique.len(), keys.len());
    assert_eq!(a.key(), identity(dir.path(), "home-a").key());
}

#[test]
fn files_are_private() {
    let dir = scratch();
    let state = dir.path().join("fresh/state");
    let id = Identity::new(
        &state.join("ev.sock"),
        &dir.path().join("settings.json"),
        &dir.path().join("codex"),
        &dir.path().join("home"),
    )
    .expect("identity");
    let first = owner(&id);
    assert_eq!(mode(&state), 0o700);
    assert_eq!(mode(first.socket()), 0o600);
    assert_eq!(first.socket().parent(), Some(state.as_path()));
    let lock = state.join(format!("viewer-{}.lock", id.key()));
    assert_eq!(mode(&lock), 0o600);
}

#[test]
fn a_long_state_path_falls_back_to_a_private_tmp_directory() {
    let dir = scratch();
    let long = dir.path().join("x".repeat(100));
    let id = Identity::new(
        &long.join("ev.sock"),
        &dir.path().join("settings.json"),
        &dir.path().join("codex"),
        &dir.path().join("home"),
    )
    .expect("identity");
    let mut first = owner(&id);
    let socket = first.socket().to_owned();
    assert!(
        socket
            .to_str()
            .is_some_and(|s| s.starts_with("/tmp/ev-desk-")),
        "{socket:?}"
    );
    assert!(socket.as_os_str().len() < SOCKET_PATH_LIMIT);
    assert_eq!(mode(socket.parent().expect("parent")), 0o700);
    assert_eq!(mode(&socket), 0o600);
    let requests = first.requests().expect("requests");
    other(&id).send(Request::Settings).expect("send");
    assert_eq!(recv(&requests), Request::Settings);
}

#[test]
fn a_fallback_directory_of_another_user_is_refused() {
    let dir = scratch();
    // a uid that is not ours names a directory we own: not acceptable. one
    // of its own for each process: another run may be removing its
    let uid = 4_000_000_000 + std::process::id();
    let tmp = PathBuf::from(format!("/tmp/ev-desk-{uid}"));
    let result = socket_path(&dir.path().join("x".repeat(100)), "key", uid);
    let _ = fs::remove_dir(&tmp);
    match result {
        Err(Error::Unsafe { why, .. }) => assert_eq!(why, "owned by another user"),
        other => panic!("{other:?}", other = other.map(|_| ())),
    }
}

#[test]
fn bad_clients_get_errors_and_do_not_wedge_the_owner() {
    let dir = scratch();
    let id = identity(dir.path(), "home");
    let mut first = owner(&id);
    let requests = first.requests().expect("requests");
    let ask = |bytes: &[u8]| -> String {
        let mut stream = UnixStream::connect(first.socket()).expect("connect");
        stream.write_all(bytes).expect("write");
        wire::read_line(&stream).expect("reply")
    };
    assert!(ask(b"nonsense\n").contains(r#""ok":false"#));
    assert!(ask(b"{\"v\":9,\"kind\":\"activate\"}\n").contains("version 9"));
    assert!(ask(&[b'x'; 5000]).contains("too long"));
    // a client that connects and says nothing costs at most one deadline.
    let silent = UnixStream::connect(first.socket()).expect("connect");
    let start = Instant::now();
    other(&id).send(Request::Activate).expect("send");
    assert!(start.elapsed() < Duration::from_secs(2));
    drop(silent);
    assert_eq!(recv(&requests), Request::Activate);
    assert!(requests.try_recv().is_err(), "bad requests were not queued");
}

/// Short limits so the trickle tests run in well under two seconds.
const FAST: Limits = Limits {
    client: Duration::from_millis(400),
    stop: Duration::from_millis(150),
};

fn owner_with(identity: &Identity, limits: Limits) -> Owner {
    match Instance::acquire_with(identity, limits).expect("acquire") {
        Role::Owner(owner) => owner,
        Role::Other(_) => panic!("expected to own the instance"),
    }
}

/// A client that sends one byte every 100 ms, never a newline, until the
/// owner closes on it or it has sent for ten seconds.
fn trickle(socket: &Path) -> (UnixStream, std::thread::JoinHandle<()>) {
    let stream = UnixStream::connect(socket).expect("connect");
    let mut writer = stream.try_clone().expect("clone");
    let thread = std::thread::spawn(move || {
        for _ in 0..100 {
            if writer.write_all(b"x").is_err() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    });
    (stream, thread)
}

#[test]
fn a_trickling_client_is_cut_off_at_the_deadline() {
    let dir = scratch();
    let id = identity(dir.path(), "home");
    let mut first = owner_with(&id, FAST);
    let requests = first.requests().expect("requests");
    let start = Instant::now();
    let (trickler, sender) = trickle(first.socket());
    // the next launch waits behind the trickler, for at most one deadline.
    other(&id).send(Request::Activate).expect("send");
    let served = start.elapsed();
    assert!(served < Duration::from_millis(1200), "{served:?}");
    assert_eq!(recv(&requests), Request::Activate);
    // the trickler got an error reply at its deadline, not after 4096 bytes.
    let reply = wire::read_line(&trickler).expect("an error reply");
    assert!(reply.contains(r#""ok":false"#), "{reply}");
    assert!(start.elapsed() < Duration::from_millis(1200));
    assert!(requests.try_recv().is_err(), "the trickler queued nothing");
    drop(trickler);
    sender.join().expect("sender");
}

#[test]
fn dropping_the_owner_is_bounded_while_a_client_trickles() {
    let dir = scratch();
    let id = identity(dir.path(), "home");
    // a client deadline far past the test: only the stop bound can end it.
    let first = owner_with(
        &id,
        Limits {
            client: Duration::from_secs(30),
            stop: FAST.stop,
        },
    );
    let (trickler, sender) = trickle(first.socket());
    std::thread::sleep(Duration::from_millis(250));
    let socket = first.socket().to_owned();
    let start = Instant::now();
    drop(first);
    let took = start.elapsed();
    assert!(took < Duration::from_millis(600), "{took:?}");
    assert!(!socket.exists(), "the socket is removed");
    drop(trickler);
    sender.join().expect("sender");
}

#[test]
fn a_full_queue_is_a_busy_reply_not_a_hang() {
    let dir = scratch();
    let id = identity(dir.path(), "home");
    let _first = owner(&id);
    let second = other(&id);
    for _ in 0..QUEUE {
        second.send(Request::Activate).expect("room");
    }
    match second.send(Request::Activate) {
        Err(SendError::Rejected(why)) => assert!(why.contains("busy"), "{why}"),
        other => panic!("{other:?}"),
    }
}
