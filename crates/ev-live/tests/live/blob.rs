//! Blobs: `Hub::blob` loads an attachment's bytes through the source,
//! never blocking its caller. The production source asks the session's
//! machine (a fake ev server here), the firehose generates a picture,
//! and a source with no blobs refuses.

use crate::fake_server;

use std::sync::Arc;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ev_live::{
    Batch, BoxFuture, ClientConfig, ClientSource, Config, DirectoryUpdate, Firehose, Hub, Params,
    RequestError, SessionKey, Source, Wakes,
};
use fake_server::FakeServer;
use tokio_util::sync::CancellationToken;

const ID: &str = "0123456789abcdef0123456789abcdef";
const WAIT: Duration = Duration::from_secs(10);

fn hub(source: Arc<dyn Source>) -> Hub {
    Hub::new(
        source,
        Wakes::new(|| {}),
        Config {
            workers: 2,
            client: "blob-test".into(),
            shutdown_grace: Duration::from_millis(500),
            ..Config::default()
        },
    )
}

fn load(hub: &Hub, key: &SessionKey, reference: &str) -> Result<Arc<[u8]>, RequestError> {
    let (tx, rx) = mpsc::channel();
    hub.blob(key, reference, move |result| {
        let _ = tx.send(result);
    });
    rx.recv_timeout(WAIT).expect("the load answered")
}

fn client_hub(server: &FakeServer, id: &str) -> Hub {
    let mut config = ClientConfig::new(id).socket(server.path());
    config.list_interval = Duration::from_millis(40);
    config.discover_interval = Duration::from_millis(200);
    hub(Arc::new(ClientSource::new(config)))
}

#[test]
fn the_client_source_fetches_a_blob_from_the_sessions_machine() {
    let server = FakeServer::start("alpha");
    server.set_blob(ID, "abc123", b"the bytes");
    let hub = client_hub(&server, "viewer");
    let key = SessionKey::new("alpha", ID);
    let bytes = load(&hub, &key, "abc123").expect("the blob");
    assert_eq!(&*bytes, b"the bytes");
    // a blob the server does not hold is an error with its words
    let missing = load(&hub, &key, "ffff").expect_err("a missing blob");
    assert!(missing.to_string().contains("no such blob"), "{missing}");
    // a machine the source does not know is refused
    let other = load(&hub, &SessionKey::new("nowhere", ID), "abc123").expect_err("unknown");
    assert!(other.to_string().contains("not known"), "{other}");
    hub.shutdown();
}

#[test]
fn a_reference_that_is_not_a_hash_never_reaches_the_server() {
    let server = FakeServer::start("alpha");
    let hub = client_hub(&server, "viewer");
    let key = SessionKey::new("alpha", ID);
    for reference in ["../events", "a/b", "", "a b", "x?y"] {
        let error = load(&hub, &key, reference).expect_err(reference);
        assert!(
            error.to_string().contains("not a blob reference"),
            "{reference:?}: {error}"
        );
    }
    assert_eq!(
        server.seen_where("GET", "/v1/sessions/").len(),
        0,
        "nothing went out"
    );
    hub.shutdown();
}

#[test]
fn asking_for_a_blob_returns_at_once_and_the_answer_comes_from_the_runtime() {
    let server = FakeServer::start("alpha");
    server.set_blob(ID, "slow", b"later");
    let hub = client_hub(&server, "viewer");
    let key = SessionKey::new("alpha", ID);
    // discovery names the machine before the first request
    load(&hub, &key, "slow").expect("warm");
    server.set_delay(Duration::from_millis(300));
    let (tx, rx) = mpsc::channel();
    let asked = Instant::now();
    hub.blob(&key, "slow", move |result| {
        let _ = tx.send((result, std::thread::current().name().map(str::to_owned)));
    });
    assert!(
        asked.elapsed() < Duration::from_millis(100),
        "the call waited {:?}",
        asked.elapsed()
    );
    let (result, thread) = rx.recv_timeout(WAIT).expect("answered");
    assert_eq!(&*result.expect("bytes"), b"later");
    assert!(
        asked.elapsed() >= Duration::from_millis(300),
        "the server's delay was real"
    );
    assert_ne!(
        thread.as_deref(),
        std::thread::current().name(),
        "the answer did not come on the caller's thread"
    );
    server.set_delay(Duration::ZERO);
    hub.shutdown();
}

#[test]
fn the_firehose_gives_a_generated_picture_for_every_reference() {
    let hub = hub(Arc::new(Firehose::new(Params {
        sessions: 1,
        ..Params::default()
    })));
    let key = SessionKey::new("firehose", ID);
    let a = load(&hub, &key, "aaaa").expect("a picture");
    assert_eq!(&a[..8], b"\x89PNG\r\n\x1a\n");
    assert_eq!(load(&hub, &key, "aaaa").expect("again"), a, "stable");
    assert_ne!(load(&hub, &key, "bbbb").expect("another"), a);
    hub.shutdown();
}

/// A source that implements nothing optional.
struct Bare;

impl Source for Bare {
    fn follow(
        &self,
        _: SessionKey,
        _: u64,
        cancel: CancellationToken,
        _: tokio::sync::mpsc::Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }

    fn watch(
        &self,
        cancel: CancellationToken,
        _: tokio::sync::mpsc::Sender<DirectoryUpdate>,
    ) -> BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }
}

#[test]
fn a_source_with_no_blobs_refuses() {
    let hub = hub(Arc::new(Bare));
    let error = load(&hub, &SessionKey::new("m", ID), "abc").expect_err("refused");
    assert!(error.to_string().contains("no blobs"), "{error}");
    hub.shutdown();
}

#[test]
fn cancelling_a_held_blob_read_drops_its_callback() {
    let server = FakeServer::start("alpha");
    server.set_blob(ID, "abc", b"attachment");
    let mut held = server.hold_next_blob(ID, "abc");
    let hub = hub(Arc::new(ClientSource::new(
        ClientConfig::new("blob-test").socket(server.path()),
    )));
    let cancel = CancellationToken::new();
    let (tx, rx) = mpsc::channel();
    hub.blobs().load_until(
        &SessionKey::new("alpha", ID),
        "abc",
        cancel.clone(),
        move |answer| {
            let _ = tx.send(answer);
        },
    );
    let started = Instant::now();
    loop {
        match held.entered.try_recv() {
            Ok(()) => break,
            Err(tokio::sync::oneshot::error::TryRecvError::Closed) => panic!("blob gate closed"),
            Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {}
        }
        assert!(started.elapsed() < WAIT, "blob GET did not arrive");
        std::thread::sleep(Duration::from_millis(5));
    }
    cancel.cancel();
    assert!(matches!(
        rx.recv_timeout(WAIT),
        Err(mpsc::RecvTimeoutError::Disconnected)
    ));
    let _ = held.release.send(());
    hub.shutdown();
}

#[test]
fn a_blobs_handle_loads_from_another_thread_and_goes_quiet_after_shutdown() {
    let hub = hub(Arc::new(Firehose::new(Params {
        sessions: 1,
        ..Params::default()
    })));
    let blobs = hub.blobs();
    let key = SessionKey::new("firehose", ID);
    let (tx, rx) = mpsc::channel();
    let (loader, asked) = (blobs.clone(), key.clone());
    // a thread that owns the handle and borrows no hub
    std::thread::spawn(move || loader.load(&asked, "aaaa", move |r| tx.send(r).unwrap_or(())))
        .join()
        .expect("thread");
    let bytes = rx.recv_timeout(WAIT).expect("answered").expect("a picture");
    assert_eq!(&bytes[..4], b"\x89PNG");
    hub.shutdown();
    // after shutdown the load is dropped: the waiting side sees the
    // channel close instead of waiting for ever
    let (tx, rx) = mpsc::channel::<()>();
    blobs.load(&key, "aaaa", move |_| tx.send(()).unwrap_or(()));
    assert!(
        matches!(
            rx.recv_timeout(WAIT),
            Err(mpsc::RecvTimeoutError::Disconnected)
        ),
        "done is dropped, not called"
    );
}
