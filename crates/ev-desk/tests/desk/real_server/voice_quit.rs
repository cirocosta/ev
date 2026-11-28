//! Hold the viewer-facing HTTP responses independently of the room owner's lease.
use super::{Client, Endpoint, Scratch, Server, SessionKey, blocking, create};
use crate::common::{Rig, calm};
use ev_client::room::Attempt;
use ev_host::{Command, Event};
use ev_live::DirectoryRoute;
use serde_json::Value;
use std::{path::Path, time::Duration};
use tokio::{
    io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader},
    net::{UnixListener, UnixStream},
};

mod recovery;

const CLIENT: &str = "voice-quit-fixture";
static MIC: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct Request {
    stream: UnixStream,
    attempt: String,
    body: Vec<u8>,
}

impl Request {
    async fn next(listener: &UnixListener, method: &str, path: &str) -> Self {
        let (stream, _) = listener.accept().await.unwrap();
        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        assert_eq!(line.trim_end(), format!("{method} {path} HTTP/1.1"));
        let mut length = 0;
        let mut attempt = String::new();
        loop {
            line.clear();
            assert!(reader.read_line(&mut line).await.unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            let (name, value) = line.trim().split_once(':').unwrap();
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse().unwrap();
            } else if name.eq_ignore_ascii_case("x-ev-voice-attempt") {
                attempt = value.trim().to_owned();
            } else if name.eq_ignore_ascii_case("x-ev-client") {
                assert_eq!(value.trim(), CLIENT);
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).await.unwrap();
        Self {
            stream: reader.into_inner(),
            attempt,
            body,
        }
    }
}

async fn owner(server: &Server, method: &str, path: &str, attempt: &str, body: &[u8]) -> String {
    let mut socket = UnixStream::connect(&server.socket).await.unwrap();
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nX-Ev-Client: {CLIENT}\r\nX-Ev-Voice-Attempt: {attempt}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
        body.len()
    );
    socket.write_all(head.as_bytes()).await.unwrap();
    socket.write_all(body).await.unwrap();
    let mut reply = String::new();
    socket.read_to_string(&mut reply).await.unwrap();
    reply
}

fn snapshot(reply: &str) -> Value {
    assert!(reply.starts_with("HTTP/1.1 200 "), "{reply}");
    serde_json::from_str(reply.split_once("\r\n\r\n").unwrap().1).unwrap()
}

async fn admitted(server: &Server, listener: &UnixListener, base: &str) -> (Request, Value) {
    let mut info = Request::next(listener, "GET", "/v1/info").await;
    let reply = owner(server, "GET", "/v1/info", "", &[]).await;
    info.stream.write_all(reply.as_bytes()).await.unwrap();
    let post = Request::next(listener, "POST", base).await;
    let result = snapshot(&owner(server, "POST", base, &post.attempt, &post.body).await);
    assert_eq!(result["attempt"], post.attempt);
    assert_eq!(result["state"], "connecting");
    (post, result)
}

fn start(rig: &mut Rig, key: &SessionKey, path: &Path, route: &DirectoryRoute, wav: &Path) -> u64 {
    rig.desk().start_voice_fixture(
        key.clone(),
        Client::new(Endpoint::Socket(path.into()), CLIENT),
        route.clone(),
        wav.into(),
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn held_voice_admission_survives_tab_close_and_expires_after_viewer_quit() {
    let _mic = MIC.lock().await;
    tokio::time::timeout(Duration::from_secs(40), Box::pin(lifecycle()))
        .await
        .expect("voice quit lifecycle");
}

async fn lifecycle() {
    let scratch = Scratch::new();
    let mut server = Server::start(&scratch, false).await;
    let client = server.client("create");
    let work = server.work();
    let id = blocking(move || create(&client, &work, 998)).await;
    let key = SessionKey::new("fixture", &id);
    let base = format!("/v1/sessions/{id}/voice/rooms");
    let proxy = scratch.path("voice.sock");
    let listener = UnixListener::bind(&proxy).unwrap();
    let wav = scratch.path("unattached.wav");
    let (route, _keep) = DirectoryRoute::staged();
    let mut first = Rig::new(calm(), 0);
    first.desk().open_session(&key);
    start(&mut first, &key, &proxy, &route, &wav);
    let (post, room) = admitted(&server, &listener, &base).await;
    assert!(ev_voice::audio::room_owns_microphone());
    first.script.send(first.window, Event::Visibility(false));
    let before = std::time::Instant::now();
    first.script.command(Command::QuitRequested);
    assert!(
        before.elapsed() < Duration::from_secs(1),
        "quit blocked the host"
    );
    while !first.desk().quit_requested() {
        first.script.wake_pending();
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let release = Request::next(&listener, "DELETE", &base).await;
    assert_eq!(release.attempt, post.attempt);
    assert!(!ev_voice::audio::room_owns_microphone());
    assert!(!wav.exists(), "an unattached room opened the device");
    first.script.advance(Duration::from_millis(1800));
    first.script.command(Command::QuitRequested);
    assert!(!first.script.host().quit_called);
    first.script.advance(Duration::from_millis(200));
    assert!(
        first.script.host().quit_called,
        "repeat quit extended the deadline"
    );
    drop(first);
    drop((post, release)); // the old DELETE never reached the owner

    let path = format!("{base}/{}", room["room"].as_str().unwrap());
    assert_eq!(
        snapshot(
            &owner(
                &server,
                "GET",
                &path,
                room["attempt"].as_str().unwrap(),
                &[]
            )
            .await
        )["state"],
        "connecting"
    );
    let contender = Attempt::new(server.client("fresh-viewer"), &id).unwrap();
    assert!(matches!(
        contender.open().await,
        Err(ev_client::Error::Refused { status: 409, .. })
    ));
    loop {
        let status = snapshot(
            &owner(
                &server,
                "GET",
                &path,
                room["attempt"].as_str().unwrap(),
                &[],
            )
            .await,
        );
        if status["state"] == "error" {
            assert_eq!(status["error"], "voice media attachment timed out");
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // A new viewer starts after the owner's actual expiry. Again keep the
    // admission reply from it, but this time close just its owning tab.
    let mut next = Rig::new(calm(), 0);
    next.desk().open_session(&key);
    let serial = start(&mut next, &key, &proxy, &route, &wav);
    let (post, fresh) = admitted(&server, &listener, &base).await;
    assert_ne!(fresh["room"], room["room"]);
    assert_ne!(fresh["attempt"], room["attempt"]);
    let tab = next.desk().tabs().find(&key).unwrap();
    next.desk().close_tab(tab);
    assert!(next.desk().tabs().find(&key).is_none());
    let mut release = Request::next(&listener, "DELETE", &base).await;
    assert_eq!(release.attempt, post.attempt);
    next.script.advance(Duration::from_secs(3));
    assert!(!next.script.host().quit_called);
    assert!(!ev_voice::audio::room_owns_microphone());
    next.desk().open_session(&key);
    assert_eq!(
        start(&mut next, &key, &proxy, &route, &wav),
        serial,
        "tab close abandoned release"
    );
    next.script.command(Command::QuitRequested);
    while !next.desk().quit_requested() {
        next.script.wake_pending();
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let sidebar = next.desk().sidebar_open();
    next.cmd('b', ev_host::code::B);
    assert_eq!(
        next.desk().sidebar_open(),
        sidebar,
        "input after the final save"
    );
    next.script.send(next.window, Event::Visibility(false));
    assert!(!next.script.host().quit_called);
    let reply = owner(&server, "DELETE", &base, &release.attempt, &[]).await;
    assert!(reply.starts_with("HTTP/1.1 204 "), "{reply}");
    release.stream.write_all(reply.as_bytes()).await.unwrap();
    // A receipt must finish quit even without a frame or a deadline tick.
    while !next.script.host().quit_called {
        next.script.wake_pending();
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    drop((post, next));
    server.stop().await;
}
