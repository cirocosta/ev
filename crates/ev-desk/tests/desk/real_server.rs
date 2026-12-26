//! The follow path against the real server: `Transport::follow_batches_resuming`
//! through `ClientSource` to the `Hub`, with the real router on a socket
//! of a temp directory this test made, and no fake in between.
//!
//! The server runs in this process (`ev_server::run`) with its state in a
//! scratch directory, and no test reaches a server outside it. Sessions
//! are made and changed through the server's own HTTP API with the
//! blocking client. No model runs, since a turn needs provider
//! credentials: the persisted records are the ones the API writes
//! without one (`session`, `meta`), and the frames are `control` and
//! `live`. Streamed answer text (`text` frames) therefore never flows
//! here; the fake server's tests and the firehose cover its replacement.
//! The shell-routing scenario advertises the real worker beside a decoy
//! with the same session ID and checks which workspace gets the command.
//!
//! What the process shares with other tests of this binary: the signal
//! handlers `ev_server::run` installs, and the file-descriptor limit it
//! raises. Each test has its own scratch directory and server.

#![allow(clippy::too_many_lines)] // a scenario reads top to bottom

use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ev_client::{Client, Endpoint};
use ev_live::row::{NoteKind, RowBody, SetupState};
use ev_live::{
    Batch, ClientConfig, ClientSource, Config, Folder, Hub, SessionKey, SessionSnap, Signal,
    Source, Status, Wakes,
};
use ev_protocol::command::Meta;
use std::sync::Mutex;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

mod save_attachment;
mod voice_quit;

/// A short scratch root: the server's socket must fit `sun_path`.
struct Scratch(tempfile::TempDir);

impl Scratch {
    fn new() -> Arc<Self> {
        let real = std::fs::canonicalize("/tmp").expect("/tmp");
        Arc::new(Self(
            tempfile::Builder::new()
                .prefix("evr")
                .tempdir_in(real)
                .expect("temp dir"),
        ))
    }

    fn path(&self, name: &str) -> PathBuf {
        self.0.path().join(name)
    }
}

/// The real server, in this process, with state in the scratch directory.
struct Server {
    scratch: Arc<Scratch>,
    socket: PathBuf,
    task: Option<tokio::task::JoinHandle<Result<(), ev_server::ServerError>>>,
    /// The URL and token of its network listener, when it has one.
    tcp: Option<(String, String)>,
}

impl Server {
    async fn start(scratch: &Arc<Scratch>, tcp: bool) -> Self {
        let state = scratch.path("state");
        let home = scratch.path("home");
        let work = scratch.path("work");
        std::fs::create_dir_all(&home).expect("home");
        std::fs::create_dir_all(&work).expect("work");
        let mut config = ev_server::Config::new(state.clone(), home, work);
        config.tailscale = Some(false);
        let mut address = None;
        if tcp {
            // a port the OS has just given and no one holds.
            let probe = std::net::TcpListener::bind("127.0.0.1:0").expect("a free port");
            let local = probe.local_addr().expect("address");
            drop(probe);
            config.listen = Some(local);
            config.token = Some("scratch-token".into());
            address = Some((format!("http://{local}"), "scratch-token".to_owned()));
        }
        let task = tokio::spawn(ev_server::run(config));
        let socket = state.join("ev.sock");
        let started = Instant::now();
        loop {
            let probe = Client::new(Endpoint::Socket(socket.clone()), "probe");
            if blocking(move || probe.info().is_ok()).await {
                break;
            }
            assert!(
                started.elapsed() < Duration::from_secs(30),
                "the server did not start"
            );
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Self {
            scratch: Arc::clone(scratch),
            socket,
            task: Some(task),
            tcp: address,
        }
    }

    fn client(&self, id: &str) -> Client {
        Client::new(Endpoint::Socket(self.socket.clone()), id)
    }

    /// Stops the server through its API and waits for it to end; the
    /// state stays, so a new server starts with every session unloaded.
    async fn stop(&mut self) {
        let Some(task) = self.task.take() else { return };
        let client = self.client("stopper");
        blocking(move || {
            let _ = client.shutdown();
        })
        .await;
        let ended = tokio::time::timeout(Duration::from_secs(30), task)
            .await
            .expect("the server did not stop")
            .expect("the server task");
        assert!(ended.is_ok(), "the server ended with an error: {ended:?}");
    }

    /// How many sessions the server holds loaded.
    async fn loaded(&self) -> u32 {
        let client = self.client("probe");
        blocking(move || {
            let host = client.info().expect("info").host.expect("a host");
            host.sessions.running + host.sessions.approval + host.sessions.idle
        })
        .await
    }

    /// The session's subscriptions the server holds, with their fanout.
    async fn subscribers(&self, id: &str) -> Vec<ev_protocol::timing::SubscriberTiming> {
        let client = self.client("probe");
        let id = id.to_owned();
        blocking(move || {
            let timing = client.timing().expect("timing");
            timing
                .sessions
                .into_iter()
                .find(|session| session.id == id)
                .map(|session| session.subscribers)
                .unwrap_or_default()
        })
        .await
    }

    async fn fanout(&self, id: &str) -> ev_protocol::timing::Fanout {
        let client = self.client("probe");
        let id = id.to_owned();
        blocking(move || {
            let timing = client.timing().expect("timing");
            timing
                .sessions
                .into_iter()
                .find(|session| session.id == id)
                .map(|session| session.fanout)
                .unwrap_or_default()
        })
        .await
    }

    fn work(&self) -> PathBuf {
        self.scratch.path("work")
    }
}

/// Runs a blocking call off the runtime's workers.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    tokio::task::spawn_blocking(f).await.expect("blocking call")
}

fn session_id(n: u64) -> String {
    format!("{n:032x}")
}

/// Creates a session with no model run.
fn create(client: &Client, work: &Path, n: u64) -> String {
    let id = session_id(n);
    client
        .create(&ev_client::Create {
            id: id.clone(),
            cwd: work.display().to_string(),
            provider: "codex".into(),
            model: "gpt-5.5".into(),
            permissions: "full-access".into(),
            ..ev_client::Create::default()
        })
        .expect("a session");
    id
}

/// Takes control as `client` and writes one `meta` record.
fn retitle(client: &Client, id: &str, title: &str) {
    client.claim(id).expect("claim");
    client
        .set_meta(
            id,
            &Meta {
                title: Some(title.into()),
                ..Meta::default()
            },
        )
        .expect("a title");
}

/// Takes control and writes one `meta` record with a long description,
/// which a title (at most 200 characters) cannot be.
fn describe(client: &Client, id: &str, text: &str) {
    client.claim(id).expect("claim");
    client
        .set_meta(
            id,
            &Meta {
                description: Some(text.into()),
                ..Meta::default()
            },
        )
        .expect("a description");
}

/// The name the server gives its own machine.
async fn machine(server: &Server) -> String {
    let client = server.client("probe");
    blocking(move || {
        client
            .machines()
            .expect("machines")
            .into_iter()
            .find(|machine| machine.this)
            .expect("this machine")
            .name
    })
    .await
}

fn config_for(endpoint: Endpoint, id: &str) -> ClientConfig {
    let mut config = ClientConfig::new(id);
    config.local = endpoint;
    config.list_interval = Duration::from_millis(100);
    config.discover_interval = Duration::from_millis(300);
    config
}

/// A follow of `key` from `after`, with its own source and a channel of
/// `capacity` batches that the test reads (or does not).
struct Follow {
    rx: mpsc::Receiver<Batch>,
    cancel: CancellationToken,
    task: tokio::task::JoinHandle<()>,
    signals: Vec<Signal>,
}

impl Follow {
    fn start(config: ClientConfig, key: &SessionKey, after: u64, capacity: usize) -> Self {
        let source = Arc::new(ClientSource::new(config));
        let (tx, rx) = mpsc::channel(capacity);
        let cancel = CancellationToken::new();
        let task = tokio::spawn(source.follow(key.clone(), after, cancel.clone(), tx));
        Self {
            rx,
            cancel,
            task,
            signals: Vec::new(),
        }
    }

    /// Reads batches until `done` says what was read is enough.
    async fn read_until(&mut self, what: &str, mut done: impl FnMut(&[Signal]) -> bool) {
        let started = Instant::now();
        while !done(&self.signals) {
            let left = Duration::from_secs(30).saturating_sub(started.elapsed());
            let batch = tokio::time::timeout(left, self.rx.recv())
                .await
                .unwrap_or_else(|_| {
                    panic!(
                        "timed out: {what}; read records {:?}, {} live frames, {} signals",
                        persisted(&self.signals),
                        lives(&self.signals),
                        self.signals.len()
                    )
                })
                .unwrap_or_else(|| panic!("the follow ended: {what}"));
            self.signals.extend(batch.signals);
        }
    }

    async fn stop(self) {
        self.cancel.cancel();
        let _ = tokio::time::timeout(Duration::from_secs(10), self.task).await;
    }
}

fn persisted(signals: &[Signal]) -> Vec<u64> {
    signals
        .iter()
        .filter_map(|signal| match signal {
            Signal::Event(event) if event.persisted() => Some(event.seq),
            _ => None,
        })
        .collect()
}

fn lives(signals: &[Signal]) -> usize {
    signals
        .iter()
        .filter(|signal| matches!(signal, Signal::Event(e) if e.kind == "live"))
        .count()
}

fn count(signals: &[Signal], pick: fn(&Signal) -> bool) -> usize {
    signals.iter().filter(|signal| pick(signal)).count()
}

/// The controller named by the last `live` frame.
fn last_controller(signals: &[Signal]) -> Option<String> {
    signals.iter().rev().find_map(|signal| match signal {
        Signal::Event(e) if e.kind == "live" => e.live.as_ref().map(|l| l.controller.clone()),
        _ => None,
    })
}

/// Each seq once, from 1: no record twice, none missing.
fn assert_each_record_once(seqs: &[u64]) {
    let expected: Vec<u64> = (1..=seqs.len() as u64).collect();
    assert_eq!(seqs, expected, "each durable record appears once, in order");
}

fn snapshot_of(key: &SessionKey, signals: Vec<Signal>) -> SessionSnap {
    let mut folder = Folder::for_session(key, "viewer".into());
    folder.apply(signals);
    folder.snapshot(Duration::ZERO)
}

fn no_error_rows(snap: &SessionSnap) {
    for row in &snap.rows {
        if let RowBody::Note(note) = &*row.body {
            assert_ne!(note.kind, NoteKind::Error, "an error row: {}", note.text);
        }
    }
}

/// Makes `n` control frames, from eight threads at once since each
/// request takes the server a while. The last claim, made alone after the
/// rest, is `writer`'s.
fn control_storm(server: &Path, id: &str, n: usize) {
    std::thread::scope(|scope| {
        for thread in 0..8 {
            // a long name makes each `control` frame a few hundred bytes,
            // so the frames outgrow the socket's buffers sooner.
            let name = format!("{}-{}", ["writer", "rival"][thread % 2], "x".repeat(240));
            let client = Client::new(Endpoint::Socket(server.to_path_buf()), name);
            scope.spawn(move || {
                for _ in 0..n / 8 {
                    client.claim(id).expect("claim");
                }
            });
        }
    });
    Client::new(Endpoint::Socket(server.to_path_buf()), "writer")
        .claim(id)
        .expect("claim");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_queue_is_caught_up_on_the_same_response() {
    let scratch = Scratch::new();
    let mut server = Server::start(&scratch, false).await;
    let writer = server.client("writer");
    let work = server.work();
    let id = {
        let writer = writer.clone();
        blocking(move || {
            let id = create(&writer, &work, 1);
            retitle(&writer, &id, "first");
            retitle(&writer, &id, "second");
            id
        })
        .await
    };
    let key = SessionKey::new(&machine(&server).await, &id);
    let config = config_for(Endpoint::Socket(server.socket.clone()), "viewer");
    // a channel of one batch: while the test does not read, the follow
    // waits to send, reads no more, and the server's writes back up.
    let mut follow = Follow::start(config.clone(), &key, 0, 1);
    follow
        .read_until("the first replay", |s| lives(s) >= 1)
        .await;
    let before = persisted(&follow.signals);
    assert!(before.len() >= 3, "{before:?}");
    assert_eq!(server.subscribers(&id).await.len(), 1);

    // the viewer reads nothing while the session makes far more frames
    // than a subscription's queue holds, then three records.
    let (w, socket, id2) = (writer.clone(), server.socket.clone(), id.clone());
    blocking(move || {
        control_storm(&socket, &id2, 9600);
        retitle(&w, &id2, "after the queue filled");
        retitle(&w, &id2, "and once more");
    })
    .await;

    // reading again: the queued frames, a ping that says why, and the
    // replay from the cursor, on the response that never closed.
    let last = before.len() as u64 + 2;
    follow
        .read_until("the catch-up", |s| {
            persisted(s).last() == Some(&last) && lives(s) >= 2
        })
        .await;
    let seqs = persisted(&follow.signals);
    assert_each_record_once(&seqs);
    assert_eq!(
        count(&follow.signals, |s| matches!(s, Signal::Connected)),
        1,
        "one response, not a reconnect"
    );
    assert_eq!(
        count(&follow.signals, |s| matches!(
            s,
            Signal::Lost(_) | Signal::Reset
        )),
        0
    );
    // the server says what it did: frames dropped, the subscription
    // removed once, the stream attached again once.
    let fanout = server.fanout(&id).await;
    assert!(fanout.dropped >= 1, "{fanout:?}");
    assert_eq!((fanout.removed, fanout.reattached), (1, 1), "{fanout:?}");

    // controller and activity are those of the new `live` frame.
    assert_eq!(last_controller(&follow.signals).as_deref(), Some("writer"));
    let snap = snapshot_of(&key, follow.signals.clone());
    assert_eq!(&*snap.controller.client, "writer");
    assert!(!snap.controller.ours, "this viewer is not the controller");
    assert_eq!((snap.seq, snap.events), (last, last));
    assert_eq!(snap.status, Status::Live);
    no_error_rows(&snap);

    // a hub that was never behind shows the same session.
    let hub = new_hub(Endpoint::Socket(server.socket.clone())).await;
    let slot = hub.open(key.clone());
    wait_for("the hub is live at the last record", || {
        let seen = slot.load();
        seen.status == Status::Live && seen.seq == last
    })
    .await;
    let seen = slot.load();
    assert_eq!(
        (seen.events, seen.rows.len(), &*seen.controller.client),
        (snap.events, snap.rows.len(), "writer")
    );
    blocking(move || hub.shutdown()).await;
    follow.stop().await;
    server.stop().await;
}

/// A hub over the production source. A hub owns a runtime of its own, so
/// it is made and shut down off the test's runtime.
async fn new_hub(endpoint: Endpoint) -> Hub {
    blocking(move || {
        Hub::new(
            Arc::new(ClientSource::new(config_for(endpoint, "viewer"))),
            Wakes::new(|| {}),
            Config {
                workers: 2,
                client: "viewer".into(),
                ..Config::default()
            },
        )
    })
    .await
}

async fn wait_for(what: &str, mut check: impl FnMut() -> bool) {
    let started = Instant::now();
    while !check() {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "timed out: {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn cancelling_a_follow_with_a_full_channel_releases_the_subscription() {
    let scratch = Scratch::new();
    let mut server = Server::start(&scratch, false).await;
    let writer = server.client("writer");
    let work = server.work();
    let id = {
        let writer = writer.clone();
        blocking(move || create(&writer, &work, 2)).await
    };
    let key = SessionKey::new(&machine(&server).await, &id);
    let mut follow = Follow::start(
        config_for(Endpoint::Socket(server.socket.clone()), "viewer"),
        &key,
        0,
        1,
    );
    follow.read_until("the replay", |s| lives(s) >= 1).await;
    assert_eq!(server.subscribers(&id).await.len(), 1);

    // nobody reads: the channel of one fills and the follow waits on it
    // while the server keeps making frames.
    let (socket, id2) = (server.socket.clone(), id.clone());
    blocking(move || control_storm(&socket, &id2, 9600)).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(
        !follow.task.is_finished(),
        "the follow waits for room, it does not end"
    );

    // cancelling frees it though its channel is full.
    follow.cancel.cancel();
    let ended = tokio::time::timeout(Duration::from_secs(10), &mut follow.task).await;
    assert!(ended.is_ok(), "the cancelled follow did not end");
    let started = Instant::now();
    while !server.subscribers(&id).await.is_empty() {
        assert!(
            started.elapsed() < Duration::from_secs(20),
            "the server still holds the subscription"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    server.stop().await;
}

#[test]
fn a_settled_session_is_followed_without_loading_it_and_across_loads() {
    // Re-exec so this restart owns its process. The server's flock on its
    // state directory belongs to the open file, and a child another test
    // forks shares that file until exec; the new server then sees "another
    // ev server owns this state directory".
    const CHILD: &str = "EV_DESK_RESTART_FIXTURE";
    if std::env::var_os(CHILD).is_none() {
        let status = std::process::Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "real_server::a_settled_session_is_followed_without_loading_it_and_across_loads",
                "--nocapture",
            ])
            .env(CHILD, "1")
            .status()
            .expect("isolated restart test");
        assert!(status.success(), "isolated restart test failed");
        return;
    }
    tokio::runtime::Runtime::new()
        .expect("runtime")
        .block_on(followed_across_loads());
}

async fn followed_across_loads() {
    let scratch = Scratch::new();
    let mut server = Server::start(&scratch, false).await;
    let work = server.work();
    let id = {
        let writer = server.client("writer");
        blocking(move || {
            let id = create(&writer, &work, 3);
            retitle(&writer, &id, "first");
            id
        })
        .await
    };
    // a restart leaves the session unloaded.
    server.stop().await;
    let mut server = Server::start(&scratch, false).await;
    assert_eq!(server.loaded().await, 0, "dormant after the restart");

    let key = SessionKey::new(&machine(&server).await, &id);
    let hub = new_hub(Endpoint::Socket(server.socket.clone())).await;
    let slot = hub.open(key.clone());
    wait_for("the dormant session is live", || {
        slot.load().status == Status::Live
    })
    .await;
    let dormant = slot.load();
    assert_eq!(dormant.events, dormant.seq);
    assert_eq!(server.loaded().await, 0, "viewing does not load it");
    no_error_rows(&dormant);

    // a change loads it: the same follow goes on.
    let writer = server.client("writer");
    let id2 = id.clone();
    blocking(move || retitle(&writer, &id2, "second")).await;
    let loaded_seq = dormant.seq + 1;
    wait_for("the follow shows the change", || {
        let seen = slot.load();
        seen.seq == loaded_seq && seen.status == Status::Live
    })
    .await;
    assert_eq!(server.loaded().await, 1, "the change loaded it");
    let loaded = slot.load();
    assert_eq!(loaded.events, loaded.seq, "no record twice or missing");
    assert!(loaded.rows.len() >= dormant.rows.len());
    no_error_rows(&loaded);

    // a restart unloads it again: the follow reconnects from its cursor.
    server.stop().await;
    let mut server = Server::start(&scratch, false).await;
    assert_eq!(server.loaded().await, 0);
    let writer = server.client("writer");
    let id3 = id.clone();
    wait_for("the follow is live again", || {
        slot.load().status == Status::Live
    })
    .await;
    let again = slot.load();
    assert_eq!((again.events, again.seq), (loaded.events, loaded.seq));
    assert_eq!(
        server.loaded().await,
        0,
        "the reconnected follow loads nothing"
    );
    // and it still sees what comes next, once.
    blocking(move || retitle(&writer, &id3, "third")).await;
    wait_for("the third record", || slot.load().seq == loaded_seq + 1).await;
    let last = slot.load();
    assert_eq!(last.events, last.seq);
    no_error_rows(&last);
    blocking(move || hub.shutdown()).await;
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn large_native_files_round_trip_with_json_escaping_and_git_head() {
    use ev_protocol::MAX_FILE_BYTES;

    let scratch = Scratch::new();
    let mut server = Server::start(&scratch, true).await;
    let work = server.work();
    let local = server.client("writer");
    let (url, token) = server.tcp.clone().unwrap();
    let remote = Client::new(Endpoint::Remote { url, token }, "writer");
    let transport = remote.transport().unwrap();
    let head = "\u{1}".repeat(MAX_FILE_BYTES);
    let working = "\u{2}".repeat(MAX_FILE_BYTES);
    let path = "large.txt";
    let id = blocking({
        let head = head.clone();
        let local = local.clone();
        let work = work.clone();
        move || {
            let git = |args: &[&str]| {
                let out = std::process::Command::new("git")
                    .args(args)
                    .current_dir(&work)
                    .output()
                    .expect("git");
                assert!(out.status.success(), "{out:?}");
            };
            git(&["init"]);
            std::fs::write(work.join(path), head).unwrap();
            git(&["add", path]);
            git(&[
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.com",
                "-c",
                "commit.gpgSign=false",
                "commit",
                "-m",
                "baseline",
            ]);
            let id = create(&local, &work, 1);
            local.claim(&id).expect("claim");
            id
        }
    })
    .await;

    let loaded = transport
        .file_working(&id, path)
        .await
        .expect("working read");
    // avoid dumping multi-megabyte fixture strings if an assertion fails.
    assert!(
        loaded.file.content == head,
        "working text matches HEAD before save"
    );
    assert!(loaded.file.git_head.is_none());
    assert!(
        transport.file_head(&id, &loaded).await.unwrap().as_deref() == Some(head.as_str()),
        "deferred HEAD matches"
    );
    let mut draft = loaded.file;
    draft.content.clone_from(&working);
    let mut saved = transport
        .save_file(&id, &draft)
        .await
        .expect("save at the limit");
    assert!(
        saved.content == working,
        "save returns the exact submitted text"
    );
    assert_ne!(saved.version, draft.version);

    let combined = transport
        .file(&id, path)
        .await
        .expect("combined network read");
    assert!(
        combined.content == working,
        "network read returns saved text"
    );
    assert!(
        combined.git_head.as_deref() == Some(head.as_str()),
        "network read includes full HEAD"
    );
    let local_file = blocking({
        let id = id.clone();
        move || local.file(&id, path).expect("combined socket read")
    })
    .await;
    assert!(local_file == combined, "socket and network reads agree");

    saved.content.push('x');
    let error = transport
        .save_file(&id, &saved)
        .await
        .expect_err("one decoded byte too many");
    assert_eq!(error.code(), Some("invalid"));
    assert!(error.to_string().contains("2.5 MiB"), "{error}");
    let after = transport.file_working(&id, path).await.unwrap();
    assert!(
        after.file.content == working,
        "refused save leaves the file unchanged"
    );
    assert_eq!(after.file.version, saved.version);
    server.stop().await;
}

#[test]
fn a_visible_preview_follows_saved_writes_before_the_writer_exits() {
    use crate::{
        common::{Rig, calm},
        md_preview::preview_text,
    };
    use ev_desk::{
        app::Setup,
        keys::{Action, PaneAction},
        panes::Resource,
    };
    use ev_live::Firehose;
    use std::process::{Command, Stdio};

    let scratch = Scratch::new();
    let background = Background(Some(tokio::runtime::Runtime::new().expect("runtime")));
    let runtime = background.0.as_ref().unwrap();
    let mut server = runtime.block_on(Server::start(&scratch, false));
    let work = server.work();
    let path = work.join("notes.md");
    std::fs::write(&path, "# Original heading\n").unwrap();
    let viewer = "preview-follow";
    let client = server.client(viewer);
    let id = create(&client, &work, 1);
    let key = SessionKey::new(&runtime.block_on(machine(&server)), &id);
    let mut setup = Setup::new(Arc::new(ClientSource::new(config_for(
        Endpoint::Socket(server.socket.clone()),
        viewer,
    ))));
    setup.config.client = viewer.into();
    setup.open = vec![key.clone()];
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(calm())));
    rig.resize(1440.0, 900.0);
    rig.settle("conversation ready", |desk| {
        desk.active_key() == Some(&key)
            && desk
                .feed()
                .is_some_and(|f| f.snapshot().status == Status::Live)
    });
    let index = rig.desk().tabs().find(&key).unwrap();
    let session = Resource::Session(rig.desk().tabs().get(index).unwrap().serial);
    rig.desk().open_file_as("notes.md", 0, true);
    let preview = rig.desk().views().shown.unwrap();
    let editor = rig.desk().preview_source(preview).unwrap();
    rig.settle("editor loaded", |desk| {
        desk.file_tabs()
            .get(editor)
            .is_some_and(|tab| tab.host.editor().files.version.is_some())
    });
    rig.desk().show_file(editor);
    super::md_preview::type_in_editor(&mut rig, "Unsaved draft\n\n");
    let editor_text = |desk: &ev_desk::app::Desk| {
        let files = desk.file_tabs();
        let tab = files.get(editor).unwrap();
        (
            tab.host.editor().text(),
            tab.host.editor().files.version.clone(),
            tab.dirty(),
        )
    };
    let draft = editor_text(rig.desk());
    assert!(draft.0.contains("Unsaved draft") && draft.1.is_some() && draft.2);
    rig.desk().show_view(preview);
    let shows = |desk: &ev_desk::app::Desk, heading: &str| {
        desk.views()
            .preview(preview)
            .is_some_and(|p| p.drawn() && preview_text(p).iter().any(|s| s == heading))
    };
    rig.settle(
        "the preview shows the unsaved draft before any disk change",
        |desk| shows(desk, "Unsaved draft"),
    );
    rig.desk().run(Action::Pane(PaneAction::Beside));
    rig.nudge();
    rig.desk().activate_tab(index);
    rig.nudge();
    let right = rig
        .desk()
        .panes()
        .placement(Resource::View(preview))
        .unwrap();
    let left = rig.desk().panes().placement(session).unwrap();
    assert_ne!(left, right);
    assert_eq!(
        rig.desk().panes().pane(right).unwrap().selected(),
        Some(Resource::View(preview))
    );

    // Wait for the preview's own poll to observe an atomic rewrite of the
    // confirmed bytes; the unsaved editor remains the preview source.
    let same = work.join("identical");
    std::fs::write(&same, "# Original heading\n").unwrap();
    std::fs::rename(&same, &path).unwrap();
    let version = client.file_working(&id, "notes.md").unwrap().file.version;
    rig.settle("the identical replacement was checked", |desk| {
        desk.preview_file_checked_version(preview).as_deref() == Some(&version)
    });
    rig.nudge();
    assert!(shows(rig.desk(), "Unsaved draft"));
    assert_eq!(editor_text(rig.desk()), draft);

    // No tool or journal event announces this write. The writer cannot exit
    // normally until stdin is closed, so turn completion cannot drive refresh.
    let mut writer = Command::new("sh")
        .args([
            "-c",
            "printf '# In-place heading\\n' > notes.md; printf .; read -r unused || :",
        ])
        .current_dir(&work)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut marker = [0];
    writer
        .stdout
        .take()
        .unwrap()
        .read_exact(&mut marker)
        .unwrap();
    assert_eq!(marker, [b'.']);
    let written = Instant::now();
    let mut updated = false;
    while written.elapsed() < Duration::from_secs(2) {
        rig.pump();
        if shows(rig.desk(), "In-place heading") {
            updated = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let held = writer.try_wait().unwrap().is_none();
    let latency = written.elapsed();
    drop(writer.stdin.take());
    assert!(writer.wait().unwrap().success());
    assert!(held);
    assert!(
        updated,
        "the visible preview did not paint the written heading before the writer exited"
    );
    eprintln!(
        "write-to-paint (in-place, from shell acknowledgment): {:.1} ms",
        latency.as_secs_f64() * 1e3
    );
    assert_eq!(rig.desk().panes().command(), left);
    assert_eq!(
        editor_text(rig.desk()),
        draft,
        "refresh is not an editor reload"
    );
    // A second identical replacement after the real change must not queue
    // another Markdown build. A subsequent revert is a real change.
    let revision = rig.desk().views().preview(preview).unwrap().shown();
    let consumed = rig.desk().md_previews_consumed();
    let same = work.join("identical-b");
    std::fs::write(&same, "# In-place heading\n").unwrap();
    std::fs::rename(&same, &path).unwrap();
    let version = client.file_working(&id, "notes.md").unwrap().file.version;
    rig.settle("the identical changed text was checked", |desk| {
        desk.preview_file_checked_version(preview).as_deref() == Some(&version)
    });
    rig.nudge();
    assert_eq!(
        rig.desk().views().preview(preview).unwrap().shown(),
        revision
    );
    assert!(!rig.desk().views().preview(preview).unwrap().asking());
    assert_eq!(rig.desk().md_previews_consumed(), consumed);
    std::fs::write(&path, "# Original heading\n").unwrap();
    rig.settle("the external revert is painted", |desk| {
        shows(desk, "Original heading")
    });
    assert_eq!(editor_text(rig.desk()), draft);
    std::fs::write(&path, "# In-place heading\n").unwrap();
    rig.settle("the changed text is painted again", |desk| {
        shows(desk, "In-place heading")
    });

    rig.type_text("Keep focus here");
    assert_eq!(
        rig.desk().feed().unwrap().composer.field.text(),
        "Keep focus here"
    );

    rig.desk().close_view(editor);
    rig.nudge();
    rig.click_label("Discard draft");
    rig.desk().activate_tab(index);
    rig.nudge();
    assert_eq!(rig.desk().preview_source(preview), None);
    assert!(
        shows(rig.desk(), "In-place heading"),
        "closing the editor must not roll back the preview"
    );
    let staged = work.join("replacement");
    std::fs::write(&staged, "# Atomic heading\n").unwrap();
    let written = Instant::now();
    std::fs::rename(staged, &path).unwrap();
    rig.settle("atomic replacement while detached", |desk| {
        shows(desk, "Atomic heading")
    });
    eprintln!(
        "write-to-paint (atomic replace): {:.1} ms",
        written.elapsed().as_secs_f64() * 1e3
    );
    std::fs::remove_file(&path).unwrap();
    rig.settle("missing notice while keeping atomic heading", |desk| {
        shows(desk, "Atomic heading")
            && desk.views().preview(preview).is_some()
            && desk.preview_file_is_stale(preview)
    });
    std::fs::write(&path, "# Recreated heading\n").unwrap();
    rig.settle("replacement of the missing file", |desk| {
        shows(desk, "Recreated heading") && !desk.preview_file_is_stale(preview)
    });
    assert_eq!(rig.desk().panes().command(), left);
    drop(rig);
    runtime.block_on(server.stop());
}

#[test]
fn working_text_is_editable_before_git_head_returns() {
    use crate::common::{Rig, calm, views};
    use ev_desk::app::Setup;
    use ev_host::{Event, Key, KeyEvent, KeyState, code};
    use ev_live::Firehose;

    let scratch = Scratch::new();
    let background = Background(Some(tokio::runtime::Runtime::new().expect("runtime")));
    let runtime = background.0.as_ref().unwrap();
    let mut server = runtime.block_on(Server::start(&scratch, false));
    let work = server.work();
    let git = |args: &[&str]| {
        let output = std::process::Command::new("git")
            .args(args)
            .current_dir(&work)
            .output()
            .expect("git");
        assert!(output.status.success(), "{output:?}");
    };
    git(&["init"]);
    std::fs::write(work.join("notes.txt"), "from Git\n").unwrap();
    git(&["add", "notes.txt"]);
    git(&[
        "-c",
        "user.name=Test",
        "-c",
        "user.email=test@example.com",
        "-c",
        "commit.gpgSign=false",
        "commit",
        "-m",
        "baseline",
    ]);
    let path = work.join("notes.txt");
    std::fs::write(&path, "working text\n").unwrap();
    let client = server.client("viewer");
    let id = create(&client, &work, 1);
    client.claim(&id).expect("the viewer controls the session");
    let key = SessionKey::new(&runtime.block_on(machine(&server)), &id);
    let proxy =
        runtime.block_on(async { Proxy::start(scratch.path("files.sock"), server.socket.clone()) });
    let (at_head, release) = proxy.hold_request(format!("GET /v1/sessions/{id}/file/head?"));

    let mut setup = Setup::new(Arc::new(ClientSource::new(config_for(
        Endpoint::Socket(proxy.path.clone()),
        "viewer",
    ))));
    setup.config.client = "viewer".into();
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(calm())));
    rig.settle("the machine is known", |desk| !desk.sidebar().is_empty());
    rig.desk().open_session(&key);
    rig.desk().show_files(&[]);
    rig.settle("the listing is shown", |desk| desk.listings_consumed() > 0);
    let node = views::tree_node(&rig, "notes.txt").expect("the file in Files");
    let clicked = Instant::now();
    rig.click(node.x + node.w / 2., node.y + node.h / 2.);
    let benchmark = std::env::var_os("EV_TEST_OPEN_TIMING").is_some();
    let (release, timer) = if benchmark {
        let timer = std::thread::spawn(move || {
            at_head.recv_timeout(Duration::from_secs(5)).unwrap();
            std::thread::sleep(Duration::from_millis(250));
            release.send(true).unwrap();
        });
        (None, Some(timer))
    } else {
        rig.settle("Git baseline request reached the gate", |_| {
            at_head.try_recv().is_ok()
        });
        (Some(release), None)
    };
    let deadline = Instant::now() + Duration::from_secs(2);
    let (version, editable) = loop {
        rig.pump();
        if let Some(tab) = rig.desk().file_tabs().shown_tab() {
            let editor = tab.host.editor();
            if editor.stats().chunks_drawn >= 2 && editor.visible_lines().contains(&0) {
                assert_eq!(editor.text(), "working text\n");
                break (editor.files.version.clone().unwrap(), clicked.elapsed());
            }
        }
        assert!(
            Instant::now() < deadline,
            "no editable frame while HEAD was held"
        );
        std::thread::sleep(Duration::from_millis(1));
    };
    rig.send(Event::Key(
        KeyEvent::new(KeyState::Down, Key::char('i')).with_text("i"),
    ));
    rig.type_text("X");
    rig.pump();
    let editor = rig.desk().file_tabs().shown_tab().unwrap().host.editor();
    assert_eq!(editor.text(), "Xworking text\n");
    let cursor = editor.document().cursor();
    let before = rig.desk().documents_consumed();
    if let Some(release) = release {
        release.send(true).unwrap();
        rig.settle("the baseline reply is applied", |desk| {
            desk.documents_consumed() > before
        });
    }
    let editor = rig.desk().file_tabs().shown_tab().unwrap().host.editor();
    assert_eq!(editor.text(), "Xworking text\n");
    assert_eq!(editor.document().cursor(), cursor);
    assert_eq!(editor.files.version.as_deref(), Some(version.as_str()));
    assert!(editor.dirty());
    eprintln!("click-to-editable: {:.3} ms", editable.as_secs_f64() * 1e3);
    if let Some(timer) = timer {
        timer.join().unwrap();
    }

    let (at_save, release) = proxy.hold_request(format!("PUT /v1/sessions/{id}/file "));
    rig.cmd('s', code::S);
    rig.settle("the viewer's PUT reached the owning server route", |_| {
        at_save.try_recv().is_ok()
    });
    assert_eq!(std::fs::read(&path).unwrap(), b"working text\n");
    release.send(true).unwrap();
    rig.settle("the server confirmed the save", |desk| {
        desk.file_tabs().shown_tab().is_some_and(|tab| !tab.dirty())
    });
    assert_eq!(std::fs::read(&path).unwrap(), b"Xworking text\n");
    let saved = client.file_working(&id, "notes.txt").unwrap().file;
    assert_eq!(saved.content.as_bytes(), b"Xworking text\n");
    let editor = rig.desk().file_tabs().shown_tab().unwrap().host.editor();
    assert_eq!(
        editor.files.version.as_deref(),
        Some(saved.version.as_str())
    );
    assert_ne!(saved.version, version);
    drop(rig);
    runtime.block_on(server.stop());
}

struct RequestGate {
    request_prefix: String,
    entered: std::sync::mpsc::Sender<()>,
    release: tokio::sync::watch::Receiver<bool>,
}

/// A relay between the viewer and the server's socket that can cut one
/// event stream after a given number of bytes, and keeps the bytes of
/// the streams it relays.
struct Proxy {
    path: PathBuf,
    cut: Arc<Mutex<Option<usize>>>,
    streams: Arc<Mutex<Vec<Vec<u8>>>>,
    cuts: Arc<AtomicUsize>,
    drop_volume_result: Arc<std::sync::atomic::AtomicBool>,
    request_gate: Arc<Mutex<Option<RequestGate>>>,
}

impl Proxy {
    fn start(path: PathBuf, upstream: PathBuf) -> Self {
        let listener = UnixListener::bind(&path).expect("proxy socket");
        let cut = Arc::new(Mutex::new(None::<usize>));
        let streams = Arc::new(Mutex::new(Vec::new()));
        let cuts = Arc::new(AtomicUsize::new(0));
        let drop_volume_result = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let lost_result = Arc::clone(&drop_volume_result);
        let request_gate = Arc::new(Mutex::new(None));
        let gated = Arc::clone(&request_gate);
        let shared = (Arc::clone(&cut), Arc::clone(&streams), Arc::clone(&cuts));
        tokio::spawn(async move {
            loop {
                let Ok((client, _)) = listener.accept().await else {
                    return;
                };
                let (upstream, (cut, streams, cuts)) = (upstream.clone(), shared.clone());
                let lost_result = Arc::clone(&lost_result);
                let gated = Arc::clone(&gated);
                tokio::spawn(async move {
                    let _ =
                        relay(client, &upstream, cut, streams, cuts, &lost_result, &gated).await;
                });
            }
        });
        Self {
            path,
            cut,
            streams,
            cuts,
            drop_volume_result,
            request_gate,
        }
    }

    fn hold_request(
        &self,
        request_prefix: String,
    ) -> (
        std::sync::mpsc::Receiver<()>,
        tokio::sync::watch::Sender<bool>,
    ) {
        let (entered, arrived) = std::sync::mpsc::channel();
        let (release, wait) = tokio::sync::watch::channel(false);
        let mut gate = self.request_gate.lock().unwrap();
        assert!(
            gate.as_ref().is_none_or(|gate| *gate.release.borrow()),
            "the previous request is still held"
        );
        *gate = Some(RequestGate {
            request_prefix,
            entered,
            release: wait,
        });
        (arrived, release)
    }
}

async fn relay(
    mut client: UnixStream,
    upstream: &Path,
    cut: Arc<Mutex<Option<usize>>>,
    streams: Arc<Mutex<Vec<Vec<u8>>>>,
    cuts: Arc<AtomicUsize>,
    drop_volume_result: &std::sync::atomic::AtomicBool,
    request_gate: &Mutex<Option<RequestGate>>,
) -> std::io::Result<()> {
    let mut server = UnixStream::connect(upstream).await?;
    // the first request tells whether this connection is an event stream.
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if client.read(&mut byte).await? == 0 {
            return Ok(());
        }
        head.push(byte[0]);
    }
    let events = head.starts_with(b"GET ") && head.windows(8).any(|w| w == b"/events?");
    let discard = [
        &b"POST /v1/volume-sessions "[..],
        b"POST /v1/volume-sessions?",
    ]
    .iter()
    .any(|route| head.starts_with(route))
        && drop_volume_result.swap(false, Ordering::SeqCst);
    let gate = {
        let waiting = request_gate.lock().unwrap();
        waiting
            .as_ref()
            .filter(|gate| head.starts_with(gate.request_prefix.as_bytes()))
            .map(|gate| (gate.entered.clone(), gate.release.clone()))
    };
    if let Some((entered, mut release)) = gate {
        let _ = entered.send(());
        if release.wait_for(|released| *released).await.is_err() {
            return Ok(());
        }
    }
    server.write_all(&head).await?;
    let limit = if events {
        cut.lock().expect("cut").take()
    } else {
        None
    };
    let (mut cr, mut cw) = client.into_split();
    let (mut sr, mut sw) = server.into_split();
    let up = tokio::spawn(async move {
        let _ = tokio::io::copy(&mut cr, &mut sw).await;
    });
    let mut kept = Vec::new();
    let mut buffer = vec![0u8; 16 * 1024];
    loop {
        let n = sr.read(&mut buffer).await?;
        if n == 0 {
            break;
        }
        let mut chunk = &buffer[..n];
        if let Some(limit) = limit {
            let room = limit.saturating_sub(kept.len());
            if room < chunk.len() {
                chunk = &chunk[..room];
            }
        }
        kept.extend_from_slice(chunk);
        if discard {
            // Wait for the terminal readiness result before dropping the connection.
            if kept
                .windows(b"\"type\":\"result\"".len())
                .any(|w| w == b"\"type\":\"result\"")
            {
                break;
            }
        } else {
            cw.write_all(chunk).await?;
        }
        if limit.is_some_and(|limit| kept.len() >= limit) {
            cuts.fetch_add(1, Ordering::SeqCst);
            break;
        }
    }
    if events {
        streams.lock().expect("streams").push(kept);
    }
    up.abort();
    Ok(())
}

/// The data bytes of a chunked response, each with its offset in `raw`.
fn chunked(raw: &[u8]) -> (Vec<u8>, Vec<usize>) {
    let start = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("a head")
        + 4;
    let (mut data, mut at, mut offsets) = (Vec::new(), start, Vec::new());
    while at < raw.len() {
        let Some(line) = raw[at..].windows(2).position(|w| w == b"\r\n") else {
            break;
        };
        let size = usize::from_str_radix(
            std::str::from_utf8(&raw[at..at + line]).expect("a size"),
            16,
        )
        .expect("a chunk size");
        at += line + 2;
        if size == 0 {
            break;
        }
        let end = (at + size).min(raw.len());
        for (i, byte) in raw[at..end].iter().enumerate() {
            data.push(*byte);
            offsets.push(at + i);
        }
        at = end + 2;
    }
    (data, offsets)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replay_cut_inside_a_line_resumes_from_the_cursor() {
    let scratch = Scratch::new();
    let mut server = Server::start(&scratch, false).await;
    let work = server.work();
    let id = {
        let writer = server.client("writer");
        blocking(move || {
            let id = create(&writer, &work, 4);
            for n in 0..8 {
                retitle(&writer, &id, &format!("title {n} {}", "x".repeat(150)));
            }
            id
        })
        .await
    };
    let key = SessionKey::new(&machine(&server).await, &id);
    let proxy = Proxy::start(scratch.path("proxy.sock"), server.socket.clone());
    let config = config_for(Endpoint::Socket(proxy.path.clone()), "viewer");

    // a whole replay through the relay: the bytes the server sends.
    let mut whole = Follow::start(config.clone(), &key, 0, 16);
    whole
        .read_until("the whole replay", |s| lives(s) >= 1)
        .await;
    let expected = persisted(&whole.signals);
    assert_each_record_once(&expected);
    whole.stop().await;
    let raw = loop {
        if let Some(raw) = proxy
            .streams
            .lock()
            .expect("streams")
            .iter()
            .find(|s| s.len() > 1000)
            .cloned()
        {
            break raw;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    let (data, offsets) = chunked(&raw);
    // the middle of the fifth line of the stream.
    let mut starts = vec![0usize];
    starts.extend(
        data.iter()
            .enumerate()
            .filter(|(_, b)| **b == b'\n')
            .map(|(i, _)| i + 1),
    );
    let inside = usize::midpoint(starts[4], starts[5]);
    assert!(data[..inside].last() != Some(&b'\n'), "inside a line");
    *proxy.cut.lock().expect("cut") = Some(offsets[inside]);

    // the cut replay: a viewer that read up to a split line asks again
    // from the last whole record, and every record arrives once.
    let mut cut = Follow::start(config, &key, 0, 16);
    cut.read_until("the replay after the cut", |s| {
        lives(s) >= 1 && persisted(s).len() >= expected.len()
    })
    .await;
    assert_eq!(proxy.cuts.load(Ordering::SeqCst), 1, "the stream was cut");
    assert!(
        count(&cut.signals, |s| matches!(s, Signal::Connected)) >= 2,
        "it connected again"
    );
    assert_each_record_once(&persisted(&cut.signals));
    let snap = snapshot_of(&key, cut.signals.clone());
    assert_eq!(
        (snap.seq, snap.events),
        (expected.len() as u64, expected.len() as u64)
    );
    no_error_rows(&snap);
    cut.stop().await;
    server.stop().await;
}

/// The head of the event stream `id` as a raw HTTP request over TCP says.
fn raw_head(address: &str, token: &str, id: &str, accept: &str) -> String {
    let mut stream = std::net::TcpStream::connect(address.trim_start_matches("http://"))
        .expect("the scratch server");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("timeout");
    write!(
        stream,
        "GET /v1/sessions/{id}/events?after=0 HTTP/1.1\r\nHost: scratch\r\nAuthorization: Bearer {token}\r\nX-Ev-Client: probe\r\n{accept}Connection: close\r\n\r\n"
    )
    .expect("a request");
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).expect("a head") == 0 {
            break;
        }
        head.push(byte[0]);
    }
    String::from_utf8_lossy(&head).to_ascii_lowercase()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_replay_is_the_same_with_gzip_and_without() {
    let scratch = Scratch::new();
    let mut server = Server::start(&scratch, true).await;
    let (url, token) = server.tcp.clone().expect("a network listener");
    let work = server.work();
    let id = {
        let writer = server.client("writer");
        blocking(move || {
            let id = create(&writer, &work, 5);
            // a replay well over what the server bothers to compress.
            for n in 0..12 {
                describe(&writer, &id, &format!("note {n} {}", "y".repeat(600)));
            }
            id
        })
        .await
    };
    // the server answers a caller that takes gzip with gzip, and one that
    // does not with the plain bytes.
    let (address, token2, id2) = (url.clone(), token.clone(), id.clone());
    let (gzipped, plain) = blocking(move || {
        (
            raw_head(&address, &token2, &id2, "Accept-Encoding: gzip\r\n"),
            raw_head(&address, &token2, &id2, ""),
        )
    })
    .await;
    assert!(gzipped.contains("content-encoding: gzip"), "{gzipped}");
    assert!(!plain.contains("content-encoding"), "{plain}");

    // the same follow over each: the local socket asks for no gzip and
    // the network listener gets it.
    let key = SessionKey::new(&machine(&server).await, &id);
    let mut results = Vec::new();
    for endpoint in [
        Endpoint::Socket(server.socket.clone()),
        Endpoint::Remote {
            url: url.clone(),
            token: token.clone(),
        },
    ] {
        let mut follow = Follow::start(config_for(endpoint, "viewer"), &key, 0, 16);
        follow.read_until("the replay", |s| lives(s) >= 1).await;
        let seqs = persisted(&follow.signals);
        assert_each_record_once(&seqs);
        let titles: Vec<String> = follow
            .signals
            .iter()
            .filter_map(|signal| match signal {
                Signal::Event(e) if e.persisted() => Some(serde_json::to_string(e).expect("json")),
                _ => None,
            })
            .collect();
        results.push(titles);
        follow.stop().await;
    }
    assert_eq!(results[0], results[1], "the same records either way");
    assert!(results[0].len() >= 13);
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn composer_shell_reaches_the_selected_worker_with_a_duplicate_local_id() {
    use crate::{
        common::{Rig, calm, journal_titled},
        fake_server::{FakeServer, machine, session},
    };
    use ev_desk::app::Setup;
    use ev_host::code;
    use ev_live::{Firehose, row::model::OutputKind};
    use serde_json::Value;

    const VIEWER: &str = "composer-shell-route";
    const SCRIPT: &str = "printf x >> shell-route-marker; printf %s REMOTE_SHELL_OK";

    let scratch = Scratch::new();
    let mut server = Server::start(&scratch, false).await;
    let work = server.work();
    let writer = server.client(VIEWER);
    let id = blocking(move || {
        let id = create(&writer, &work, 43);
        writer.claim(&id).expect("own the worker session");
        id
    })
    .await;
    let socket = server.socket.clone();
    let marker = server.work().join("shell-route-marker");
    let journal = scratch.path(&format!("state/sessions/{id}.jsonl"));
    let check = tokio::task::spawn_blocking(move || {
        let alpha = FakeServer::start("alpha");
        alpha.set_machines(vec![
            machine("alpha", true, None),
            machine("ssh:beta", false, Some(&socket)),
        ]);
        alpha.set_sessions(&[session(
            &id,
            "Local decoy with the same ID",
            "idle",
            "2026-10-18T10:00:03Z",
        )]);
        let decoy = journal_titled(
            "Local decoy with the same ID",
            &[("Local request", "LOCAL_DECOY_RESULT")],
        )
        .replace("0123456789abcdef0123456789abcdef", &id);
        alpha.set_journal(&id, decoy.lines().map(str::to_owned).collect());
        let local = SessionKey::new("alpha", &id);
        let remote = SessionKey::new("ssh:beta", &id);
        let mut setup = Setup::new(Arc::new(ClientSource::new(config_for(
            Endpoint::Socket(alpha.path().to_path_buf()),
            VIEWER,
        ))));
        setup.config.client = VIEWER.into();
        setup.open = vec![local.clone()];
        let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(calm())));
        rig.settle("local decoy replay arrived", |desk| {
            desk.active_key() == Some(&local)
                && desk.feed().is_some_and(|feed| {
                    let snap = feed.snapshot();
                    snap.status == Status::Live && snap.events >= 6
                })
        });
        assert!(
            !alpha
                .seen_where("GET", &format!("/v1/sessions/{id}/events"))
                .is_empty()
        );

        rig.desk().open_session(&remote);
        rig.settle("the selected worker session is live and owned", |desk| {
            desk.active_key() == Some(&remote)
                && desk.feed().is_some_and(|feed| {
                    let snap = feed.snapshot();
                    snap.status == Status::Live && &*snap.controller.client == VIEWER
                })
        });
        assert!(rig.desk().tabs().find(&local).is_some());
        rig.cmd('l', code::L);
        rig.type_text(&format!("!{SCRIPT}"));
        assert_eq!(
            rig.desk().feed().unwrap().composer.field.text(),
            format!("!{SCRIPT}")
        );
        assert!(!marker.exists(), "a typed draft has no effect");
        rig.enter(false);

        let has_result = |snap: &SessionSnap| {
            snap.rows.iter().any(|row| {
                matches!(&*row.body, RowBody::Output(output)
                if matches!(output.kind, OutputKind::Result | OutputKind::Terminal)
                    && output.text().contains("REMOTE_SHELL_OK"))
            })
        };
        rig.settle("the worker's shell result arrived in Desk", |desk| {
            desk.feed()
                .is_some_and(|feed| feed.composer.field.is_empty() && has_result(feed.snapshot()))
                && std::fs::read_to_string(&journal).is_ok_and(|text| {
                    text.lines().any(|line| {
                        serde_json::from_str::<Value>(line)
                            .is_ok_and(|event| event["type"] == "turn.end")
                    })
                })
        });
        assert_eq!(rig.desk().active_key(), Some(&remote));
        assert_eq!(
            std::fs::read(&marker).expect("remote workspace marker"),
            b"x"
        );
        let records: Vec<Value> = std::fs::read_to_string(&journal)
            .expect("worker journal")
            .lines()
            .map(|line| serde_json::from_str(line).expect("complete record"))
            .collect();
        let inputs: Vec<_> = records
            .iter()
            .filter(|event| event["type"] == "input")
            .collect();
        assert_eq!(inputs.len(), 1);
        assert_eq!(inputs[0]["input"]["from"], "human_shell");
        assert_eq!(inputs[0]["input"]["text"], SCRIPT);
        assert_eq!(
            records.iter().filter(|e| e["type"] == "turn.start").count(),
            1
        );
        assert!(records.iter().any(|event| {
            let message = &event["message"];
            message["role"] == "tool"
                && message["human_shell"] == true
                && message["facts"]["shell"]["exit_code"] == 0
                && message["text"]
                    .as_str()
                    .is_some_and(|text| text.contains("REMOTE_SHELL_OK"))
        }));
        assert!(!records.iter().any(|event| event["type"] == "prompt"));
        rig.desk().open_session(&local);
        rig.settle("the decoy is selected again", |desk| {
            desk.active_key() == Some(&local)
                && desk.feed().is_some_and(|feed| feed.snapshot().events >= 6)
        });
        assert!(!has_result(rig.desk().feed().unwrap().snapshot()));
        assert!(
            alpha
                .seen_where("POST", &format!("/v1/sessions/{id}/commands"))
                .iter()
                .all(|seen| seen.body["type"] != "shell.run")
        );
    })
    .await;
    server.stop().await;
    check.expect("completed composer and worker assertions");
}

/// Both of the server's native readers are held while the last path is
/// typed. Releasing one settles that path with no further input, and the
/// window never shows an older one's rows.
// a failed assertion must not wait for the server's threads
struct Background(Option<tokio::runtime::Runtime>);
impl Drop for Background {
    fn drop(&mut self) {
        if let Some(runtime) = self.0.take() {
            runtime.shutdown_background();
        }
    }
}

#[test]
fn github_repository_mentions_prepare_writable_branch_checkouts() {
    use std::process::Command;

    // Re-exec so Git's HOME and URL rewrites don't affect other tests.
    const CHILD: &str = "EV_DESK_REPOSITORY_FIXTURE";
    if std::env::var_os(CHILD).is_none() {
        let scratch = Scratch::new();
        let home = scratch.path("git-home");
        let repo = scratch.path("remotes/acme/widget.git");
        std::fs::create_dir_all(&home).expect("Git home");
        std::fs::create_dir_all(&repo).expect("fixture repository");
        std::fs::write(
            home.join(".gitconfig"),
            format!(
                "[url \"{}/\"]\n\tinsteadOf = https://github.com/\n",
                scratch.path("remotes").display()
            ),
        )
        .expect("Git URL rewrite");
        let git = |args: &[&str]| {
            let output = Command::new("git")
                .args(args)
                .current_dir(&repo)
                .env_clear()
                .env("PATH", std::env::var_os("PATH").expect("PATH"))
                .env("HOME", &home)
                .output()
                .expect("Git fixture command");
            assert!(
                output.status.success(),
                "{args:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
        };
        git(&["init", "--initial-branch=trunk"]);
        for (content, branch) in [("trunk", None), ("release", Some("release"))] {
            if let Some(branch) = branch {
                git(&["switch", "-c", branch]);
            }
            std::fs::write(repo.join("version.txt"), content).unwrap();
            git(&["add", "version.txt"]);
            git(&[
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.test",
                "commit",
                "-m",
                content,
            ]);
        }
        git(&["switch", "trunk"]);
        let status = Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "real_server::github_repository_mentions_prepare_writable_branch_checkouts",
                "--nocapture",
            ])
            .env(CHILD, &repo)
            .env("HOME", &home)
            .env("XDG_CONFIG_HOME", &home)
            .status()
            .expect("isolated fixture test");
        assert!(status.success(), "isolated fixture test failed");
        return;
    }
    let scratch = Scratch::new();
    let background = Background(Some(tokio::runtime::Runtime::new().expect("runtime")));
    let runtime = background.0.as_ref().expect("runtime");
    let mut server = runtime.block_on(Server::start(&scratch, false));
    let viewer = server.client("repo-viewer");
    for (spec, branch) in [
        ("acme/missing", None),
        ("acme/widget#missing", None),
        ("acme/widget", Some("trunk")),
        ("acme/widget#release", Some("release")),
    ] {
        check_repository_mention(&server.socket, &viewer, spec, branch);
    }
    let repo = PathBuf::from(std::env::var_os(CHILD).expect("fixture repository"));
    let proxy =
        runtime.block_on(async { Proxy::start(scratch.path("retry.sock"), server.socket.clone()) });
    check_repository_retry(&proxy, &viewer, &repo, &scratch);
    runtime.block_on(server.stop());
    assert_eq!(
        std::fs::read_to_string(repo.join("version.txt")).unwrap(),
        "trunk"
    );
}

fn check_repository_mention(socket: &Path, client: &Client, spec: &str, branch: Option<&str>) {
    use crate::common::{Rig, calm};
    use ev_desk::app::Setup;
    use ev_host::{Key, Modifiers, code};
    use ev_live::Firehose;

    let mut setup = Setup::new(Arc::new(ClientSource::new(config_for(
        Endpoint::Socket(socket.to_path_buf()),
        "repo-viewer",
    ))));
    setup.config.client = "repo-viewer".into();
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(calm())));
    rig.settle("the machine is known", |desk| {
        desk.sidebar().snapshot().machines.len() == 1
    });
    let before = client.list().expect("sessions before submitting");
    rig.type_text(&format!("@repo:{spec}"));
    rig.key(Key::Tab, Modifiers::default(), code::TAB);
    assert_eq!(rig.desk().start_mentions(), [spec]);
    rig.pump();
    assert!(
        rig.center_of(spec).is_some(),
        "repository selection is drawn"
    );
    assert_eq!(rig.desk().start_message(), Some(""));
    assert_eq!(client.list().unwrap().len(), before.len());
    let draft = if branch.is_some() {
        "!cat widget/version.txt; printf edited > widget/version.txt"
    } else {
        "Fix the failing test."
    };
    rig.type_text(draft);
    rig.enter(false);
    let Some(branch) = branch else {
        let expected = if spec.contains('#') {
            "project fetch failed"
        } else {
            "Git operation failed"
        };
        // the session is recorded before its sources: the failure is its own
        let failure = |desk: &mut ev_desk::app::Desk| {
            let rows = &desk.feed()?.snapshot().rows;
            rows.iter().find_map(|row| match &*row.body {
                RowBody::Setup(line) => line.error.as_deref().map(str::to_owned),
                _ => None,
            })
        };
        rig.settle("Desk shows the Git preparation error", |desk| {
            failure(desk).is_some()
        });
        let error = failure(rig.desk()).unwrap();
        assert!(error.contains(expected), "{error}");
        assert_eq!(rig.desk().start_failure(), None);
        assert_eq!(client.list().unwrap().len(), before.len() + 1);
        let snap = rig.desk().feed().unwrap().snapshot().clone();
        assert_eq!(snap.totals.turns, 0, "the message waits for its sources");
        rig.settle("the message shows with the failure", |desk| {
            let rows = &desk.feed().unwrap().snapshot().rows;
            rows.iter()
                .any(|row| matches!(&*row.body, RowBody::Text(block) if block.text.contains(draft)))
        });
        return;
    };
    rig.settle("the prepared session is open", |desk| {
        assert_eq!(desk.start_failure(), None, "could not prepare {spec}");
        desk.active_key().is_some()
            && desk
                .feed()
                .is_some_and(|feed| feed.snapshot().status == Status::Live)
    });
    let key = rig.desk().active_key().unwrap().clone();
    rig.settle("the sources are the workspace", |desk| {
        let rows = &desk.feed().unwrap().snapshot().rows;
        rows.iter().any(
            |row| matches!(&*row.body, RowBody::Setup(line) if line.state == SetupState::Ready),
        )
    });
    let session = client.session(&key.id).expect("prepared session");
    let checkout = Path::new(&session.cwd).join("widget");
    assert_eq!(session.volume.unwrap().inputs[0].branch, branch);
    assert_eq!(
        std::fs::read_to_string(checkout.join("version.txt")).unwrap(),
        branch
    );
    // Desk intentionally requires an explicit Enter in the session for shell drafts.
    // The workspace is ready a moment before the server takes a command: a
    // refused one stays in the box for another Enter.
    let taken = (0..50).any(|_| {
        rig.enter(false);
        rig.settle("the command has its answer", |desk| {
            !desk.feed().unwrap().composer.sending()
        });
        let Some(error) = rig.desk().feed().unwrap().composer.error() else {
            return true;
        };
        assert!(error.contains("wait for the session to be idle"), "{error}");
        std::thread::sleep(Duration::from_millis(20));
        false
    });
    assert!(taken, "the session stays busy");
    rig.settle("the session reads and edits its checkout", |desk| {
        std::fs::read_to_string(checkout.join("version.txt")).is_ok_and(|text| text == "edited")
            && desk.feed().is_some_and(|feed| {
                feed.snapshot().rows.iter().any(|row| {
                matches!(&*row.body, RowBody::Output(output) if output.text().contains(branch))
            })
            })
    });
}

fn check_repository_retry(proxy: &Proxy, client: &Client, repo: &Path, scratch: &Scratch) {
    use crate::common::{Rig, calm};
    use ev_desk::app::Setup;
    use ev_host::{Key, Modifiers, code};
    use ev_live::Firehose;

    let before = client.list().unwrap();
    let mut setup = Setup::new(Arc::new(ClientSource::new(config_for(
        Endpoint::Socket(proxy.path.clone()),
        "repo-viewer",
    ))));
    setup.config.client = "repo-viewer".into();
    let mut rig = Rig::with_setup(setup, Arc::new(Firehose::new(calm())));
    rig.settle("the proxy machine is known", |desk| {
        desk.sidebar().snapshot().machines.len() == 1
    });
    rig.type_text("@repo:acme/widget");
    rig.key(Key::Tab, Modifiers::default(), code::TAB);
    let prompt = "Read version.txt from the prepared checkout.";
    rig.type_text(prompt);
    proxy.drop_volume_result.store(true, Ordering::SeqCst);
    rig.enter(false);
    rig.settle("Desk lost the ready response", |desk| {
        desk.start_failure().is_some()
    });
    assert_eq!(rig.desk().start_message(), Some(prompt));
    assert!(rig.desk().active_key().is_none());
    rig.settle("the lost result is shown in the pending feed", |desk| {
        desk.pending_setup_shown("Workspace failed")
    });
    let prepared = client.list().unwrap();
    assert_eq!(prepared.len(), before.len() + 1);
    let original = prepared
        .iter()
        .find(|s| before.iter().all(|old| old.id != s.id))
        .unwrap();
    let pinned = &original.volume.as_ref().unwrap().inputs[0];
    assert_eq!(pinned.branch, "trunk");
    let git = std::process::Command::new("git")
        .current_dir(repo)
        .args(["update-ref", "refs/heads/trunk", "refs/heads/release"])
        .status()
        .expect("advance the fixture's default branch");
    assert!(git.success());

    let journal = scratch.path(&format!("state/sessions/{}.jsonl", original.id));
    let inputs = || {
        std::fs::read_to_string(&journal)
            .unwrap()
            .split_inclusive('\n')
            .filter(|line| line.ends_with('\n'))
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|event| event["type"] == "input")
            .collect::<Vec<_>>()
    };
    assert_eq!(
        inputs().len(),
        0,
        "no input while the create result is unknown"
    );
    assert_eq!(rig.desk().hub().input_request_count(), 0);
    let (at_replay, release) =
        proxy.hold_request(format!("GET /v1/sessions/{}/events?", original.id));
    rig.click_label("Retry");
    rig.settle(
        "the lost result leaves the first draft for review",
        |desk| {
            desk.active_key()
                .is_some_and(|key| key.id.as_ref() == original.id)
                && desk.feed().is_some_and(|feed| {
                    feed.composer.field.text() == prompt
                        && feed
                            .composer
                            .notice()
                            .is_some_and(|text| text.contains("Review the draft"))
                })
        },
    );
    assert_eq!(
        inputs().len(),
        0,
        "the retry alone cannot confirm the original session"
    );
    at_replay
        .recv_timeout(Duration::from_secs(5))
        .expect("the recovered session attempts to follow its journal");
    rig.cmd('l', code::L);
    rig.enter(false);
    assert_eq!(
        inputs().len(),
        0,
        "Enter cannot send before the live journal"
    );
    let feed = rig.desk().feed().unwrap();
    assert_ne!(feed.snapshot().status, Status::Live);
    assert_ne!(feed.slot().load().status, Status::Live);
    assert_eq!(feed.composer.field.text(), prompt);
    assert!(!feed.composer.sending());
    assert!(
        feed.composer
            .notice()
            .is_some_and(|notice| notice.contains("your draft is kept")),
        "the early Enter explains why the draft remains"
    );
    assert_eq!(rig.desk().hub().input_request_count(), 0);
    release.send(true).expect("release journal replay");
    rig.settle("the prepared session is live", |desk| {
        desk.feed().is_some_and(|feed| {
            let snap = feed.snapshot();
            snap.status == Status::Live
                && feed.presented_snapshot().is_some_and(|painted| Arc::ptr_eq(painted, snap))
                && Arc::ptr_eq(&feed.slot().load(), snap)
                && snap.lineage.as_deref().is_some_and(|id| !id.is_empty())
                && snap.rows.iter().any(|row| {
                    matches!(&*row.body, RowBody::Setup(line) if line.state == SetupState::Ready)
                })
        })
    });
    assert_eq!(inputs().len(), 0, "replay cannot send the restored draft");
    assert_eq!(rig.desk().hub().input_request_count(), 0);
    rig.enter(false);
    assert_eq!(rig.desk().hub().input_request_count(), 1);
    rig.settle("the reviewed draft is sent", |_| inputs().len() == 1);
    let input_seq = inputs()[0]["seq"].as_u64().expect("input sequence");
    rig.settle("the input reaches the journal-backed follow", |desk| {
        desk.feed()
            .is_some_and(|feed| feed.snapshot().seq >= input_seq && !feed.composer.sending())
    });
    rig.settle("one journal-backed setup replaces pending progress", |desk| {
        let Some(feed) = desk.feed() else { return false; };
        let setup: Vec<_> = feed.snapshot().rows.iter()
            .filter(|row| matches!(&*row.body, ev_live::RowBody::Setup(_))).collect();
        matches!(setup.as_slice(), [row] if matches!(&*row.body,
            ev_live::RowBody::Setup(setup) if setup.state == ev_live::row::model::SetupState::Ready))
    });
    assert!(!rig.desk().pending_setup_shown("Workspace failed"));
    let records = inputs();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["input"]["text"], prompt);
    assert_eq!(rig.desk().hub().input_request_count(), 1);
    assert_eq!(client.list().unwrap().len(), prepared.len());
    let reopened = client.session(&original.id).unwrap();
    assert_eq!(&reopened.volume.unwrap().inputs[0], pinned);
    assert_eq!(
        std::fs::read_to_string(Path::new(&reopened.cwd).join("widget/version.txt")).unwrap(),
        "trunk"
    );
}

#[test]
fn the_last_typed_folder_settles_when_the_server_frees_a_reader() {
    use crate::common::{Rig, calm};
    use ev_desk::app::Setup;
    use ev_live::{Firehose, Params};

    let scratch = Scratch::new();
    let (state, home, work) = (
        scratch.path("state"),
        scratch.path("home"),
        scratch.path("work"),
    );
    std::fs::create_dir_all(&home).expect("home");
    for folder in ["one/older", "two/older", "last/newest"] {
        std::fs::create_dir_all(work.join(folder)).expect("folder");
    }
    let mut config = ev_server::Config::new(state.clone(), home, work.clone());
    config.tailscale = Some(false);
    let readers = Arc::clone(&config.directory_readers);
    let background = Background(Some(tokio::runtime::Runtime::new().expect("runtime")));
    let runtime = background.0.as_ref().expect("runtime");
    let server = runtime.spawn(ev_server::run(config));
    let socket = state.join("ev.sock");
    let client = Client::new(Endpoint::Socket(socket.clone()), "probe");
    let started = Instant::now();
    while client.info().is_err() {
        assert!(started.elapsed() < Duration::from_secs(30), "the server");
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut source = ClientConfig::new("folders");
    source.local = Endpoint::Socket(socket);
    let setup = Setup::new(Arc::new(ClientSource::new(source)));
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("the machine is known", |desk| {
        desk.sidebar().snapshot().machines.len() == 1
    });
    assert_eq!(rig.desk().start_page(), Some("home"));

    let held = runtime
        .block_on(Arc::clone(&readers).acquire_many_owned(2))
        .expect("both readers");
    let work = work.display();
    rig.type_text(&format!("@dir:{work}/one/"));
    rig.type_text(" ");
    rig.type_text(&format!("@dir:{work}/two/"));
    rig.type_text(" ");
    rig.type_text(&format!("@dir:{work}/last/"));
    let rows = |rig: &mut Rig| rig.desk().start_picker().map(|(rows, _)| rows);
    let typed = vec![format!("{work}/last/")];
    // longer than the first refusals: each is a refusal, not a result
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(400) {
        rig.pump();
        assert_eq!(rows(&mut rig), Some(typed.clone()));
        std::thread::sleep(Duration::from_millis(5));
    }
    drop(held);
    rig.settle("the last path, with no further input", |desk| {
        desk.start_picker()
            .is_some_and(|(rows, _)| rows.first().is_some_and(|r| r == "newest"))
    });
    assert_eq!(readers.available_permits(), 2, "no reader is left held");
    client.shutdown().expect("shutdown");
    runtime
        .block_on(server)
        .expect("the server task")
        .expect("the server ended well");
}
