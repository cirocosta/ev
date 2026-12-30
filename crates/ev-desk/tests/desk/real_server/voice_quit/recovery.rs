//! Two pinned room owners and a journal stream that resets without restarting audio.
use super::{CLIENT, MIC, Request, Rig, Scratch, SessionKey, calm};
use ev_client::{Client, Endpoint};
use ev_desk::{VoicePhase, showcase};
use ev_live::row::{Role, RowBody};
use ev_live::{Batch, BoxFuture, DirectoryRoute, SessionSnap, Signal, Source, Status};
use ev_protocol::voice_room::{PCM_BYTES, Packet};
use futures_util::{SinkExt as _, StreamExt as _, stream::SplitSink};
use serde_json::{Value, json};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    io::AsyncWriteExt as _,
    net::{UnixListener, UnixStream},
    sync::mpsc,
};
use tokio_tungstenite::{WebSocketStream, tungstenite::Message};
use tokio_util::sync::CancellationToken;

const BASE: &str = "/v1/sessions/shared/voice/rooms";
const TICK: Duration = Duration::from_millis(5);

struct Owner {
    socket: PathBuf,
    route: DirectoryRoute,
    journal: mpsc::Sender<mpsc::Sender<Batch>>,
}
struct World([Owner; 2]);
impl World {
    fn owner(&self, machine: &str) -> &Owner {
        &self.0[usize::from(machine == "owner-b")]
    }
}
impl Source for World {
    fn follow(
        &self,
        key: SessionKey,
        _: u64,
        cancel: CancellationToken,
        out: mpsc::Sender<Batch>,
    ) -> BoxFuture<'static, ()> {
        let journal = self.owner(&key.machine).journal.clone();
        Box::pin(async move {
            if journal.send(out).await.is_ok() {
                cancel.cancelled().await;
            }
        })
    }
    fn voice_route(
        &self,
        machine: &str,
        origin: &DirectoryRoute,
    ) -> Option<(Client, DirectoryRoute)> {
        let owner = self.owner(machine);
        (origin.is_current() && origin == &owner.route).then(|| {
            (
                Client::new(Endpoint::Socket(owner.socket.clone()), CLIENT),
                owner.route.clone(),
            )
        })
    }
}

async fn signals(journal: &mpsc::Sender<Batch>, signals: Vec<Signal>) {
    journal.send(Batch::now(signals)).await.unwrap();
}
fn event(value: Value) -> Signal {
    Signal::Event(Box::new(serde_json::from_value(value).unwrap()))
}
fn live() -> Signal {
    event(
        json!({"type":"live","seq":0,"time":"2026-11-01T12:00:00Z","live":{"status":{},"controller":""}}),
    )
}
fn start_event() -> Signal {
    event(
        json!({"type":"session","seq":1,"time":"2026-11-01T12:00:00Z","session":{"id":"shared","cwd":"/w"}}),
    )
}
fn state(rig: &mut Rig, key: &SessionKey) -> Arc<SessionSnap> {
    let tabs = rig.desk().tabs();
    tabs.get(tabs.find(key).unwrap())
        .unwrap()
        .data
        .slot()
        .load()
}
fn words(rig: &mut Rig, key: &SessionKey) -> Vec<String> {
    voice_words(&state(rig, key))
}
fn voice_words(snapshot: &SessionSnap) -> Vec<String> {
    snapshot
        .rows
        .iter()
        .filter_map(|row| match row.body.as_ref() {
            RowBody::Text(block) if matches!(block.role, Role::Said | Role::Voice) => {
                Some(block.text.to_string())
            }
            _ => None,
        })
        .collect()
}
async fn wait(rig: &mut Rig, what: &str, mut predicate: impl FnMut(&mut Rig) -> bool) {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            rig.script.wake_pending();
            rig.script.frame(rig.window);
            if predicate(rig) {
                break;
            }
            tokio::time::sleep(TICK).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
}
async fn reply(mut request: Request, status: &str, body: &str) {
    request
        .stream
        .write_all(
            format!(
                "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
        .unwrap();
}
async fn preflight(owner: &UnixListener) -> Request {
    Request::next(owner, "GET", BASE).await
}
async fn post(owner: &UnixListener, checked: &str, text: &str) -> (Value, Uplink) {
    let request = Request::next(owner, "POST", BASE).await;
    assert_eq!(
        request.attempt, checked,
        "admission must use the checked attempt"
    );
    let lines = if text.is_empty() {
        json!([])
    } else {
        json!([{"id":"line","role":"user","text":text,"done":false}])
    };
    let snapshot = json!({"attempt":checked,"room":"r","generation":5,"epoch":2,"capture_epoch":1,"state":"speaking","muted":false,"transcripts":lines,"revision":1});
    reply(request, "200 OK", &snapshot.to_string()).await;
    let (socket, _) = owner.accept().await.unwrap();
    let (uplink, mut capture) = tokio_tungstenite::accept_async(socket)
        .await
        .unwrap()
        .split();
    // Drain capture frames as a real owner does; a full socket stalls the call.
    tokio::spawn(async move { while capture.next().await.is_some() {} });
    (snapshot, uplink)
}
type Uplink = SplitSink<WebSocketStream<UnixStream>, Message>;
async fn pcm(media: &mut Uplink, sequence: u64, marker: u8) {
    let frame = Packet {
        sequence,
        epoch: 2,
        pcm: &[marker; PCM_BYTES],
    };
    media
        .send(Message::Binary(frame.encode().into()))
        .await
        .unwrap();
}
async fn no_request(owner: &UnixListener) {
    assert!(
        tokio::time::timeout(Duration::from_millis(40), owner.accept())
            .await
            .is_err()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn voice_preflight_and_replay_keep_the_attached_room_current() {
    let _mic = MIC.lock().await;
    tokio::time::timeout(Duration::from_secs(20), Box::pin(scenario()))
        .await
        .unwrap();
}

async fn show(rig: &mut Rig, tab: usize) {
    rig.desk().activate_tab(tab);
    wait(rig, "live session displayed", |r| {
        r.desk()
            .feed()
            .is_some_and(|feed| feed.snapshot().status == Status::Live)
    })
    .await;
}

async fn scenario() {
    let scratch = Scratch::new();
    let key_a = SessionKey::new("owner-a", "shared");
    let key_b = SessionKey::new("owner-b", "shared");
    let (route_a, retire_a) = DirectoryRoute::staged();
    let (route_b, _retire_b) = DirectoryRoute::staged();
    let a = UnixListener::bind(scratch.path("a.sock")).unwrap();
    let b = UnixListener::bind(scratch.path("b.sock")).unwrap();
    let (send_a, mut receive_a) = mpsc::channel(1);
    let (send_b, mut receive_b) = mpsc::channel(1);
    let (mut setup, firehose) = showcase::setup(calm(), 0);
    setup.source = Arc::new(World([
        Owner {
            socket: scratch.path("a.sock"),
            route: route_a.clone(),
            journal: send_a,
        },
        Owner {
            socket: scratch.path("b.sock"),
            route: route_b.clone(),
            journal: send_b,
        },
    ]));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.desk().open_session(&key_a);
    rig.desk().open_session(&key_b);
    let journal_a = receive_a.recv().await.unwrap();
    let journal_b = receive_b.recv().await.unwrap();
    signals(
        &journal_a,
        vec![
            Signal::Connected,
            Signal::FollowOrigin(Arc::new(route_a.clone())),
            start_event(),
            live(),
        ],
    )
    .await;
    signals(
        &journal_b,
        vec![
            Signal::Connected,
            Signal::FollowOrigin(Arc::new(route_b)),
            start_event(),
            live(),
        ],
    )
    .await;
    wait(&mut rig, "both sessions to be live", |r| {
        [&key_a, &key_b]
            .into_iter()
            .all(|key| state(r, key).status == Status::Live)
    })
    .await;
    let tab_a = rig.desk().tabs().find(&key_a).unwrap();
    let tab_b = rig.desk().tabs().find(&key_b).unwrap();
    show(&mut rig, tab_a).await;
    let wav_a = scratch.path("a.wav");
    let wav_b = scratch.path("b.wav");

    rig.desk().fixture_voice_output(&wav_a);
    rig.cmd('l', ev_host::code::L);
    rig.type_text("/voice");
    rig.enter(false);
    let disabled = preflight(&a).await;
    rig.until_shown("Cancel Live Voice");
    assert!(rig.rect_of("Continue").is_none());
    rig.enter(false); // a repeated submission keeps the same pending check
    no_request(&a).await;
    assert!(!ev_voice::audio::room_owns_microphone());
    reply(disabled, "200 OK", "\"disabled\"").await;
    wait(&mut rig, "initial disabled result", |r| {
        let tabs = r.desk().tabs();
        tabs.get(tabs.find(&key_a).unwrap())
            .unwrap()
            .data
            .composer
            .notice()
            .is_some_and(|s| s.contains("Settings → Defaults → Realtime"))
    })
    .await;
    assert!(!ev_voice::audio::room_owns_microphone());
    no_request(&a).await;

    // Lose B's admission reply before requesting A. The pinned
    // release succeeds, but B still finishes in Error.
    show(&mut rig, tab_b).await;
    rig.desk()
        .fixture_voice_action(&key_b, "start", &scratch.path("lost.wav"));
    let lost = preflight(&b).await;
    let attempt = lost.attempt.clone();
    reply(lost, "200 OK", "\"ready\"").await;
    wait(&mut rig, "lost admission", |r| {
        r.desk().fixture_voice_state().phase == VoicePhase::Joining
    })
    .await;
    drop(Request::next(&b, "POST", BASE).await);
    let release = Request::next(&b, "DELETE", BASE).await;
    assert_eq!(release.attempt, attempt);
    reply(release, "500 Internal Server Error", "{}").await;
    wait(&mut rig, "unconfirmed lost admission", |r| {
        r.desk()
            .fixture_voice_state()
            .message
            .contains("Release unconfirmed")
    })
    .await;

    show(&mut rig, tab_a).await;
    rig.desk().fixture_voice_action(&key_a, "start", &wav_a);
    let ready = preflight(&a).await;
    let checked = ready.attempt.clone();
    reply(ready, "200 OK", "\"ready\"").await;
    wait(&mut rig, "checked move from failed admission", |r| {
        r.rect_of("Retry release").is_some()
    })
    .await;
    let retry = Request::next(&b, "DELETE", BASE).await;
    assert_eq!(retry.attempt, attempt);
    no_request(&a).await;
    reply(retry, "204 No Content", "").await;
    wait(&mut rig, "A admission", |r| {
        r.desk().fixture_voice_state().phase == VoicePhase::Joining
    })
    .await;
    let (mut snap, mut media) = post(&a, &checked, "original").await;
    wait(&mut rig, "original preview", |r| {
        words(r, &key_a) == ["original"]
    })
    .await;
    let old = Request::next(&a, "GET", &format!("{BASE}/r?since=1")).await;

    // A remains audible while B is checked; no release or B admission on Disabled.
    show(&mut rig, tab_b).await;
    rig.desk().fixture_voice_action(&key_b, "start", &wav_b);
    let blocked = preflight(&b).await;
    pcm(&mut media, 1, 0x42).await;
    assert_eq!(rig.desk().fixture_voice_state().phase, VoicePhase::Speaking);
    reply(blocked, "200 OK", "\"disabled\"").await;
    wait(&mut rig, "destination feedback", |r| {
        r.desk()
            .feed()
            .unwrap()
            .composer
            .notice()
            .is_some_and(|s| s.contains("owner-b") && s.contains("Settings → Defaults → Realtime"))
    })
    .await;
    assert_eq!(rig.desk().fixture_voice_state().key.as_ref(), Some(&key_a));
    no_request(&a).await;
    no_request(&b).await;
    assert!(!wav_b.exists());

    // A held move check is discoverable and cancellable from the picker, and
    // a late ready reply cannot join while A continues.
    rig.cmd('l', ev_host::code::L);
    rig.type_text("/voice");
    rig.enter(false);
    let stale = preflight(&b).await;
    rig.until_shown("Cancel Live Voice");
    rig.type_text(" ");
    let offered = |r: &mut Rig| -> Vec<String> {
        r.desk()
            .feed()
            .unwrap()
            .composer
            .slash_items()
            .map(|items| items.iter().map(|s| s.label.clone()).collect())
            .unwrap_or_default()
    };
    wait(&mut rig, "the held check offers only /voice off", |r| {
        offered(r) == ["/voice off"]
    })
    .await;
    rig.enter(false);
    wait(&mut rig, "the cancelled draft", |r| {
        r.desk().feed().unwrap().composer.field.text().is_empty()
    })
    .await;
    let _ = reply_if_open(stale, "\"ready\"").await;
    no_request(&a).await;
    no_request(&b).await;
    assert!(!wav_b.exists());
    let room = rig.desk().fixture_voice_state();
    assert_eq!(room.key.as_ref(), Some(&key_a));
    assert_eq!(room.phase, VoicePhase::Speaking);

    // Journal-only reset, with the old conditional room read still outstanding.
    signals(&journal_a, vec![Signal::Reset]).await;
    wait(&mut rig, "old preview to clear", |r| {
        state(r, &key_a).reset_epoch == 1 && words(r, &key_a).is_empty()
    })
    .await;
    signals(&journal_a, vec![start_event(), live()]).await;
    wait(&mut rig, "first replay to catch up", |r| {
        state(r, &key_a).status == Status::Live
    })
    .await;
    snap["transcripts"][0]["text"] = "stale reply".into();
    snap["revision"] = 2.into();
    reply(old, "200 OK", &snap.to_string()).await;
    let recovery = Request::next(&a, "GET", &format!("{BASE}/r")).await;
    assert_eq!(words(&mut rig, &key_a), Vec::<String>::new());
    // Equal to the preceding transcript, so a diff-only monitor never seeds it.
    reply(recovery, "200 OK", &snap.to_string()).await;
    wait(
        &mut rig,
        "unconditional snapshot to seed the new epoch",
        |r| words(r, &key_a) == ["stale reply"],
    )
    .await;
    let next = Request::next(&a, "GET", &format!("{BASE}/r?since=2")).await;
    snap["transcripts"][0]["text"] = "fresh partial".into();
    snap["revision"] = 3.into();
    reply(next, "200 OK", &snap.to_string()).await;
    wait(&mut rig, "next partial", |r| {
        words(r, &key_a) == ["fresh partial"]
    })
    .await;
    signals(&journal_a, vec![event(json!({"type":"voice","seq":2,"time":"2026-11-01T12:00:01Z","voice":{"action":"utterance","room":"r","generation":5,"utterance_id":"line","role":"user","text":"journal final"}}))]).await;
    wait(&mut rig, "one journal final and no preview", |r| {
        words(r, &key_a) == ["journal final"]
    })
    .await;

    // A second reset fences an already in-flight read even after that owner retires.
    let pending = Request::next(&a, "GET", &format!("{BASE}/r?since=3")).await;
    signals(&journal_a, vec![Signal::Reset]).await;
    wait(&mut rig, "second reset", |r| {
        state(r, &key_a).reset_epoch == 2
    })
    .await;
    let (replacement, _retire_replacement) = DirectoryRoute::staged();
    signals(
        &journal_a,
        vec![
            Signal::Connected,
            Signal::FollowOrigin(Arc::new(replacement)),
            start_event(),
            live(),
        ],
    )
    .await;
    wait(&mut rig, "replacement follow", |r| {
        state(r, &key_a)
            .voice_origin()
            .is_some_and(|route| route != &route_a)
    })
    .await;
    let _ = reply_if_open(pending, &snap.to_string()).await;
    assert_eq!(words(&mut rig, &key_a), Vec::<String>::new());

    // The explicit successful check still waits for exactly the pinned A release.
    rig.desk().fixture_voice_action(&key_b, "start", &wav_b);
    let ready = preflight(&b).await;
    let checked_b = ready.attempt.clone();
    reply(ready, "200 OK", "\"ready\"").await;
    wait(&mut rig, "A ending", |r| {
        r.desk().fixture_voice_state().phase == VoicePhase::Ending
    })
    .await;
    let release = Request::next(&a, "DELETE", &format!("{BASE}/r?generation=5")).await;
    assert_eq!(release.attempt, checked);
    no_request(&b).await;
    assert!(
        std::fs::read(&wav_a)
            .unwrap()
            .windows(2)
            .any(|pair| pair == [0x42, 0x42])
    );
    reply(release, "500 Internal Server Error", "{}").await;
    wait(&mut rig, "unconfirmed A release", |r| {
        r.desk()
            .fixture_voice_state()
            .message
            .contains("Release unconfirmed")
    })
    .await;
    no_request(&b).await;
    rig.desk().fixture_voice_action(&key_a, "end", &wav_a);
    let retry = Request::next(&a, "DELETE", &format!("{BASE}/r?generation=5")).await;
    assert_eq!(retry.attempt, checked);

    // Closing A asks once more for release. If that fails too, B must
    // offer a retry without reopening A or admitting B prematurely.
    let history = rig.desk().tabs().get(tab_a).unwrap().data.slot().clone();
    rig.desk().close_tab(tab_a);
    assert!(rig.desk().tabs().find(&key_a).is_none());
    reply(retry, "500 Internal Server Error", "{}").await;
    let closing = Request::next(&a, "DELETE", &format!("{BASE}/r?generation=5")).await;
    assert_eq!(closing.attempt, checked);
    reply(closing, "500 Internal Server Error", "{}").await;
    wait(&mut rig, "retry release in B", |r| {
        r.rect_of("Retry release").is_some()
    })
    .await;
    assert!(rig.rect_of("Cancel Live Voice").is_some());
    assert!(!ev_voice::audio::room_owns_microphone());
    no_request(&b).await;
    rig.click_control("Retry release");
    let retry = Request::next(&a, "DELETE", &format!("{BASE}/r?generation=5")).await;
    assert_eq!(retry.attempt, checked);
    reply(retry, "204 No Content", "").await;
    wait(&mut rig, "B admission after release", |r| {
        r.desk().fixture_voice_state().key.as_ref() == Some(&key_b)
    })
    .await;
    let (_b_snap, _b_media) = post(&b, &checked_b, "").await;
    retire_a();
    assert_eq!(voice_words(&history.load()), Vec::<String>::new());
    rig.desk().fixture_voice_action(&key_b, "end", &wav_b);
    let release = Request::next(&b, "DELETE", &format!("{BASE}/r?generation=5")).await;
    reply(release, "204 No Content", "").await;
    wait(&mut rig, "B off", |r| {
        r.desk().fixture_voice_state().phase == VoicePhase::Off
    })
    .await;
}

async fn reply_if_open(mut request: Request, body: &str) -> std::io::Result<()> {
    request
        .stream
        .write_all(
            format!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await
}
