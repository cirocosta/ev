//! Images on a submitted input: `Hub::upload` makes each attachment as
//! its chip is added, and one `Command::Submit` carries them. The upload
//! request and the input that names the images, on the wire; and a
//! failed upload that leaves no input to send.

use crate::fake_server;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};

use ev_live::{
    Attachment, ClientConfig, ClientSource, Command, Config, Hub, Image, Outcome, RequestId,
    SessionKey, Source, Status, SubmitMode, UploadError, Wakes,
};
use fake_server::{FakeServer, Fault};
use serde_json::json;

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

fn rig() -> (
    FakeServer,
    Hub,
    SessionKey,
    ev_live::Slot<ev_live::SessionSnap>,
) {
    let server = FakeServer::start("local");
    server.set_capabilities(&[ev_protocol::SESSION_INPUTS_CAPABILITY]);
    server.set_journal(
        "s1",
        vec![
            json!({"seq": 1, "time": "2026-10-18T10:00:00Z", "type": "session",
                "session": {"id": "s1", "cwd": "/w", "incarnation": "first"}})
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
            retain_closed: 0,
            client: "test-client".into(),
            shutdown_grace: Duration::from_millis(500),
            ..Config::default()
        },
    );
    let key = SessionKey::new("local", "s1");
    let slot = hub.open(key.clone());
    wait_for("the session is live", || slot.load().status == Status::Live);
    (server, hub, key, slot)
}

fn image(name: &str, size: usize) -> Image {
    Image {
        name: name.into(),
        mime: "image/png".into(),
        bytes: (0..size)
            .map(|n| u8::try_from(n % 251).unwrap())
            .collect::<Vec<u8>>()
            .into(),
    }
}

fn outcome(hub: &Hub, key: &SessionKey, id: RequestId) -> Outcome {
    let requests = hub.requests();
    wait_for("an outcome", || {
        requests
            .load()
            .outcome(key, id)
            .is_some_and(|o| *o != Outcome::Pending)
    });
    requests.load().outcome(key, id).cloned().unwrap()
}

fn uploaded(hub: &Hub, key: &SessionKey, image: Image) -> (Result<Attachment, UploadError>, usize) {
    let (tx, rx) = mpsc::channel();
    let sent = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&sent);
    let caller = std::thread::current().id();
    hub.upload(
        key,
        image,
        move |n| seen.store(n, Ordering::SeqCst),
        move |answer| {
            assert_ne!(std::thread::current().id(), caller, "never the caller's");
            let _ = tx.send(answer);
        },
    );
    let answer = rx.recv_timeout(Duration::from_secs(10)).expect("an answer");
    (answer, sent.load(Ordering::SeqCst))
}

/// Uploads each image in turn, as the composer does when a chip is added.
fn chips(hub: &Hub, key: &SessionKey, images: Vec<Image>) -> Vec<Attachment> {
    images
        .into_iter()
        .map(|image| uploaded(hub, key, image).0.expect("uploaded"))
        .collect()
}

fn submit(id: &str, text: &str, attachments: Vec<Attachment>) -> Command {
    Command::Submit {
        text: text.into(),
        id: id.into(),
        mode: SubmitMode::Queue,
        attachments,
    }
}

#[test]
fn an_image_is_posted_raw_with_its_type_and_comes_back_named() {
    let (server, hub, key, _slot) = rig();
    let image = image("shot.png", 150_000);
    let bytes = Arc::clone(&image.bytes);
    let (answer, sent) = uploaded(&hub, &key, image);
    let attachment = answer.expect("uploaded");
    assert_eq!(attachment.name, "shot.png", "named as the image is");
    assert_eq!(attachment.reference, "blob150000");
    assert_eq!(attachment.mime, "image/png");
    assert_eq!(sent, 150_000, "progress reached the end");
    let seen = server.seen_where("POST", "/v1/sessions/s1/incarnations/first/blobs");
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].path, "/v1/sessions/s1/incarnations/first/blobs");
    assert_eq!(seen[0].content_type, "image/png");
    assert_eq!(seen[0].client, "test-client");
    assert_eq!(seen[0].raw, &*bytes, "the raw bytes");
    assert!(!seen[0].chunked, "with a length");
    hub.shutdown();
}

#[test]
fn attachments_ride_on_the_input_and_the_pending_row_counts_them() {
    let (server, hub, key, slot) = rig();
    let (first, _) = uploaded(&hub, &key, image("a.png", 10));
    let (second, _) = uploaded(&hub, &key, image("b.png", 20));
    let id = hub.request(
        &key,
        Command::Submit {
            text: String::new(),
            id: "input-1".into(),
            mode: SubmitMode::Steer,
            attachments: vec![first.unwrap(), second.unwrap()],
        },
    );
    assert_eq!(outcome(&hub, &key, id), Outcome::Accepted);
    assert_eq!(
        server.commands("s1"),
        [
            json!({"type": "input.submit", "id": "input-1", "expected_incarnation": "first", "text": "", "mode": "steer",
            "attachments": [
                {"ref": "blob10", "name": "a.png", "mime": "image/png", "size": 10,
                 "width": 8, "height": 6},
                {"ref": "blob20", "name": "b.png", "mime": "image/png", "size": 20,
                 "width": 8, "height": 6},
            ]})
        ]
    );
    // the server does not record it here, so the row stays "Sending".
    wait_for("the sending row", || !slot.load().pending.is_empty());
    let pending = slot.load().pending.clone();
    assert_eq!(&*pending[0].text, "2 images");
    assert!(pending[0].mine && !pending[0].recorded);
    hub.shutdown();
}

#[test]
fn an_input_of_text_alone_shows_its_text_and_carries_no_attachments() {
    let (server, hub, key, slot) = rig();
    let id = hub.request(&key, submit("input-0", "", Vec::new()));
    assert_eq!(outcome(&hub, &key, id), Outcome::Accepted);
    wait_for("the sending row", || !slot.load().pending.is_empty());
    assert_eq!(&*slot.load().pending[0].text, "", "no images to count");
    assert!(
        server
            .seen_where("POST", "/v1/sessions/s1/incarnations/first/blobs")
            .is_empty()
    );
    let id = hub.request(&key, submit("input-0b", "just words", Vec::new()));
    assert_eq!(outcome(&hub, &key, id), Outcome::Accepted);
    let bodies = server.commands("s1");
    assert_eq!(bodies[1]["text"], "just words");
    assert!(
        bodies[1]["attachments"]
            .as_array()
            .is_none_or(Vec::is_empty),
        "{}",
        bodies[1]
    );
    hub.shutdown();
}

#[test]
fn chips_upload_in_order_and_one_submit_names_them() {
    let (server, hub, key, _slot) = rig();
    let attachments = chips(&hub, &key, vec![image("one.png", 5), image("two.png", 7)]);
    let id = hub.request(&key, submit("input-2", "look", attachments));
    assert_eq!(outcome(&hub, &key, id), Outcome::Accepted);
    let order: Vec<String> = server
        .seen()
        .into_iter()
        .filter(|s| s.method == "POST")
        .map(|s| s.path)
        .collect();
    assert_eq!(
        order,
        [
            "/v1/sessions/s1/incarnations/first/blobs",
            "/v1/sessions/s1/incarnations/first/blobs",
            "/v1/sessions/s1/commands"
        ]
    );
    let bodies = server.commands("s1");
    assert_eq!(bodies[0]["text"], "look");
    let names: Vec<&str> = bodies[0]["attachments"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["one.png", "two.png"], "in the order given");
    hub.shutdown();
}

#[test]
fn a_failed_upload_leaves_nothing_to_send_and_a_retry_goes_through() {
    let (server, hub, key, slot) = rig();
    server.fault([Fault::Refuse(413, "too_large")]);
    let (answer, _) = uploaded(&hub, &key, image("big.png", 7));
    let error = answer.unwrap_err();
    let UploadError::Failed { name, reason } = &error else {
        panic!("a refusal is a failure: {error:?}");
    };
    assert_eq!(&**name, "big.png");
    assert!(reason.contains("scripted refusal"), "{reason}");
    assert_eq!(error.name(), "big.png");
    assert_eq!(
        error.to_string(),
        format!("Could not upload big.png: {reason}")
    );
    // no input was sent: the session sees nothing.
    assert_eq!(server.commands("s1"), Vec::<serde_json::Value>::new());
    assert!(slot.load().pending.is_empty(), "no sending row");
    assert_eq!(hub.requests().load().pending(&key), 0);
    // the chip uploads again, and the input goes out with it.
    let attachments = chips(&hub, &key, vec![image("big.png", 7)]);
    let id = hub.request(&key, submit("input-3", "look", attachments));
    assert_eq!(outcome(&hub, &key, id), Outcome::Accepted);
    assert_eq!(server.commands("s1")[0]["id"], "input-3");
    hub.shutdown();
}

#[test]
fn a_server_without_the_route_says_to_update_it() {
    let (server, hub, key, _slot) = rig();
    // a refusal with no code, as a server that has no such route sends.
    server.fault([Fault::Refuse(404, "")]);
    let (answer, _) = uploaded(&hub, &key, image("old.png", 3));
    let error = answer.unwrap_err();
    assert_eq!(
        error,
        UploadError::Unsupported {
            name: "old.png".into()
        }
    );
    assert_eq!(
        error.to_string(),
        "Could not upload old.png: this server takes no images; update ev there"
    );
    // an unknown session is a refusal with a code: not the same thing.
    let missing = SessionKey::new("local", "nope");
    let (answer, _) = uploaded(&hub, &missing, image("x.png", 3));
    assert!(
        matches!(answer, Err(UploadError::Failed { .. })),
        "{answer:?}"
    );
    // an unknown machine fails with words.
    let (answer, _) = uploaded(&hub, &SessionKey::new("nowhere", "s1"), image("y.png", 3));
    assert!(matches!(answer, Err(UploadError::Failed { .. })));
    hub.shutdown();
}

#[test]
fn guarded_upload_refuses_a_replacement_and_never_uses_legacy_route() {
    let (server, hub, key, _slot) = rig();
    let binding = hub.submit_binding(&key);
    server.set_journal("s1", vec![json!({"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{"id":"s1","cwd":"/w","incarnation":"replacement"}}).to_string()]);
    let (tx, rx) = mpsc::channel();
    hub.upload_bound(
        &key,
        image("old.png", 3),
        binding,
        |_| {},
        move |answer| {
            tx.send(answer).unwrap();
        },
    );
    assert!(rx.recv_timeout(Duration::from_secs(10)).unwrap().is_err());
    assert_eq!(
        server
            .seen_where("POST", "/v1/sessions/s1/incarnations/first/blobs")
            .len(),
        1
    );
    assert!(
        server
            .seen_where("POST", "/v1/sessions/s1/blobs")
            .is_empty()
    );
    hub.shutdown();
}

#[test]
fn completed_upload_is_not_published_after_the_session_is_replaced() {
    let (server, hub, key, _slot) = rig();
    let path = "/v1/sessions/s1/incarnations/first/blobs";
    server.set_route(
        "POST",
        path,
        200,
        json!({"ref":"blob3", "name":"", "mime":"image/png", "size":3}),
    );
    let held = server.hold_next_route(path);
    let original = hub.submit_binding(&key);
    let (tx, rx) = mpsc::channel();
    hub.upload_bound(
        &key,
        image("old.png", 3),
        original.clone(),
        |_| {},
        move |answer| {
            tx.send(answer).unwrap();
        },
    );
    server.block_on(async {
        tokio::time::timeout(Duration::from_secs(5), held.entered)
            .await
            .unwrap()
            .unwrap();
    });
    server.set_journal("s1", vec![json!({"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{"id":"s1","cwd":"/w","incarnation":"replacement"}}).to_string()]);
    hub.close(&key);
    let slot = hub.open(key.clone());
    wait_for("replacement snapshot", || {
        slot.load().status == Status::Live && !original.same_owner(&hub.submit_binding(&key))
    });
    held.release.send(()).unwrap();
    assert!(rx.recv_timeout(Duration::from_secs(5)).unwrap().is_err());
    hub.shutdown();
}

#[test]
fn missing_input_capability_refuses_upload_without_posting() {
    let (server, hub, key, _slot) = rig();
    server.set_capabilities(&[]);
    assert!(uploaded(&hub, &key, image("old.png", 3)).0.is_err());
    assert!(server.seen_where("POST", "/v1/sessions/s1/").is_empty());
    hub.shutdown();
}

#[test]
fn a_session_that_is_not_open_fails_the_command_after_the_uploads() {
    let (_server, hub, key, _slot) = rig();
    let attachments = chips(&hub, &key, vec![image("big.png", 7), image("three.png", 9)]);
    hub.close(&key);
    let id = hub.request(&key, submit("input-5", "look", attachments));
    let Outcome::Failed(error) = outcome(&hub, &key, id) else {
        panic!("a closed session fails the command");
    };
    assert_eq!(error.to_string(), "the session is not open");
    hub.shutdown();
}

/// A source whose uploads wait at a gate, counting how many do.
struct Gated {
    running: Arc<AtomicUsize>,
    most: Arc<AtomicUsize>,
    open: Arc<tokio::sync::Semaphore>,
}

impl Source for Gated {
    fn follow(
        &self,
        _: SessionKey,
        _: u64,
        cancel: tokio_util::sync::CancellationToken,
        _out: tokio::sync::mpsc::Sender<ev_live::Batch>,
    ) -> ev_live::BoxFuture<'static, ()> {
        Box::pin(async move { cancel.cancelled().await })
    }

    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<ev_live::DirectoryUpdate>,
    ) -> ev_live::BoxFuture<'static, ()> {
        Box::pin(async move {
            let _out = out;
            cancel.cancelled().await;
        })
    }

    fn upload(
        &self,
        _: SessionKey,
        image: Image,
        _: Arc<dyn Fn(usize) + Send + Sync>,
        _: ev_live::SubmitBinding,
    ) -> ev_live::BoxFuture<'static, Result<Attachment, UploadError>> {
        let (running, most, open) = (
            Arc::clone(&self.running),
            Arc::clone(&self.most),
            Arc::clone(&self.open),
        );
        Box::pin(async move {
            let now = running.fetch_add(1, Ordering::SeqCst) + 1;
            most.fetch_max(now, Ordering::SeqCst);
            drop(open.acquire().await);
            running.fetch_sub(1, Ordering::SeqCst);
            Ok(Attachment {
                name: image.name,
                ..Attachment::default()
            })
        })
    }
}

#[test]
fn only_a_few_uploads_run_at_once() {
    let source = Gated {
        running: Arc::default(),
        most: Arc::default(),
        open: Arc::new(tokio::sync::Semaphore::new(0)),
    };
    let (running, most, open) = (
        Arc::clone(&source.running),
        Arc::clone(&source.most),
        Arc::clone(&source.open),
    );
    let hub = Hub::new(Arc::new(source), Wakes::new(|| {}), Config::default());
    let key = SessionKey::new("m", "s");
    let (tx, rx) = mpsc::channel();
    let total = ev_live::UPLOADS * 3;
    for n in 0..total {
        let tx = tx.clone();
        hub.upload(
            &key,
            image(&format!("i{n}"), 1),
            |_| {},
            move |answer| {
                let _ = tx.send(answer);
            },
        );
    }
    wait_for("the first ones to run", || {
        running.load(Ordering::SeqCst) == ev_live::UPLOADS
    });
    open.add_permits(total);
    for _ in 0..total {
        // This synthetic source has no session owner, so publication fails closed.
        assert!(
            rx.recv_timeout(Duration::from_secs(10))
                .expect("an answer")
                .is_err()
        );
    }
    assert_eq!(most.load(Ordering::SeqCst), ev_live::UPLOADS);
    hub.shutdown();
}
