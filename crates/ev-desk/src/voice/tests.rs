//! The desktop coordinator owns admission and release while the view comes and goes.
use super::*;
use ev_client::{Client, Endpoint};
use ev_live::{Config, DirectoryRoute, Firehose, Params, Wakes};
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader},
    net::{TcpListener, TcpStream},
};
use tokio_tungstenite::{WebSocketStream, tungstenite::Message};

const BASE: &str = "/v1/sessions/s/voice/rooms";

struct Request {
    socket: TcpStream,
    attempt: String,
    body: Vec<u8>,
}
impl Request {
    async fn next(listener: &TcpListener, method: &str, path: &str) -> Self {
        loop {
            let (socket, _) = listener.accept().await.unwrap();
            let mut read = BufReader::new(socket);
            let mut line = String::new();
            if read.read_line(&mut line).await.unwrap() == 0 {
                continue;
            }
            // A scheduled poll can reach the listener just before a user action.
            if method != "GET" && line.starts_with("GET ") && line.contains("?since=") {
                let _ = read.get_mut().write_all(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: 18\r\n\r\n{\"unchanged\":true}").await;
                continue;
            }
            assert_eq!(line.trim_end(), format!("{method} {path} HTTP/1.1"));
            let mut length = 0;
            let mut attempt = String::new();
            loop {
                line.clear();
                assert!(read.read_line(&mut line).await.unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                let (key, value) = line.trim_end().split_once(':').unwrap();
                if key.eq_ignore_ascii_case("content-length") {
                    length = value.trim().parse().unwrap();
                }
                if key.eq_ignore_ascii_case("x-ev-voice-attempt") {
                    attempt = value.trim().to_owned();
                }
            }
            let mut body = vec![0; length];
            read.read_exact(&mut body).await.unwrap();
            return Self {
                socket: read.into_inner(),
                attempt,
                body,
            };
        }
    }

    async fn reply(self, status: &str, body: &str) {
        self.try_reply(status, body).await.unwrap();
    }

    async fn try_reply(mut self, status: &str, body: &str) -> std::io::Result<()> {
        let text = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        self.socket.write_all(text.as_bytes()).await
    }
}

async fn admission(listener: &TcpListener, base: &str) -> Request {
    Request::next(listener, "POST", base).await
}

async fn wait_for(voice: &Voice, wake: &Notify, wanted: impl Fn(&State) -> bool) {
    loop {
        let state = voice.state();
        if wanted(&state) {
            return;
        }
        wake.notified().await;
    }
}

fn exercise(case: impl AsyncFnOnce(&Hub)) {
    // these scenarios share the process-wide microphone reservation.
    static MIC: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _mic = MIC
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let hub = Hub::new(
        Arc::new(Firehose::new(Params {
            sessions: 1,
            ..Default::default()
        })),
        Wakes::new(|| {}),
        Config::default(),
    );
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        tokio::time::timeout(Duration::from_secs(12), Box::pin(case(&hub)))
            .await
            .expect("voice coordinator did not settle");
    });
    hub.shutdown();
}

#[test]
fn cancelled_or_lost_admission_owes_a_release_before_a_fresh_start() {
    exercise(async |hub| {
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = Client::new(
            Endpoint::Tcp(server.local_addr().unwrap().to_string()),
            "desk",
        );
        let (guard, _retire) = DirectoryRoute::staged();
        let wake = Arc::new(Notify::new());
        let start = |voice: &mut Voice| {
            let signal = wake.clone();
            voice.start_on(
                hub,
                SessionKey::new("mac", "s"),
                Some((client.clone(), guard.clone())),
                Sound::Fixture(device::Config {
                    discard_output: true,
                    ..Default::default()
                }),
                false,
                move || signal.notify_one(),
            );
        };
        let mut voice = Voice::default();
        start(&mut voice);
        let post = admission(&server, BASE).await;
        let body: Value = serde_json::from_slice(&post.body).unwrap();
        let id = body["attempt"].as_str().unwrap();
        let first = voice.state().attempt;
        assert_eq!(voice.state().phase, Phase::Joining);
        voice.end();
        // Ending already owns the room even though its POST has no reply.
        start(&mut voice);
        assert_eq!(voice.state().attempt, first);
        let release = Request::next(&server, "DELETE", BASE).await;
        assert_eq!(release.attempt, id);
        // Both responses disappear. A missing reply proves nothing about the lease.
        drop(post);
        drop(release);
        wait_for(&voice, &wake, |s| {
            s.phase == Phase::Ending && !s.message.is_empty()
        })
        .await;
        start(&mut voice);
        assert_eq!(voice.state().attempt, first);
        voice.end();
        let retried = Request::next(&server, "DELETE", BASE).await;
        assert_eq!(retried.attempt, id);
        retried.reply("204 No Content", "").await;
        wait_for(&voice, &wake, |s| s.phase == Phase::Off).await;
        start(&mut voice);
        assert_ne!(voice.state().attempt, first);
        // This time the POST's connection drops before any local cancellation.
        let next = admission(&server, BASE).await;
        let body: Value = serde_json::from_slice(&next.body).unwrap();
        let second = body["attempt"].as_str().unwrap();
        assert_ne!(second, id);
        drop(next);
        let release = Request::next(&server, "DELETE", BASE).await;
        assert_eq!(release.attempt, second);
        assert_eq!(voice.state().phase, Phase::Ending);
        release.reply("204 No Content", "").await;
        wait_for(&voice, &wake, |s| s.phase == Phase::Error).await;
        assert_ne!(voice.state().message, "");
        voice.end();
        assert_eq!(voice.state().phase, Phase::Off);
    });
}

struct Target {
    server: TcpListener,
    base: String,
    key: SessionKey,
    route: DirectoryRoute,
    _retain: Box<dyn Fn() + Send + Sync>,
}

impl Target {
    async fn new(machine: &str, id: &str) -> Self {
        let (route, retain) = DirectoryRoute::staged();
        Self {
            server: TcpListener::bind("127.0.0.1:0").await.unwrap(),
            base: format!("/v1/sessions/{id}/voice/rooms"),
            key: SessionKey::new(machine, id),
            route,
            _retain: Box::new(retain),
        }
    }

    async fn join(
        &self,
        hub: &Hub,
        voice: &mut Voice,
        wake: &Arc<Notify>,
        muted: bool,
        output: Option<std::path::PathBuf>,
    ) -> (Value, WebSocketStream<TcpStream>) {
        let client = Client::new(
            Endpoint::Tcp(self.server.local_addr().unwrap().to_string()),
            "desk",
        );
        let signal = wake.clone();
        voice.start_on(
            hub,
            self.key.clone(),
            Some((client, self.route.clone())),
            Sound::Fixture(device::Config {
                discard_output: output.is_none(),
                output,
                input: None,
            }),
            muted,
            move || signal.notify_one(),
        );
        let open = admission(&self.server, &self.base).await;
        let state = if muted { "connecting" } else { "speaking" };
        let mut snap = json!({"attempt":open.attempt,"room":"r","generation":5,"epoch":2,"capture_epoch":1,"state":state,"muted":false,"transcripts":[],"revision":1});
        open.reply("200 OK", &snap.to_string()).await;
        let (socket, _) = self.server.accept().await.unwrap();
        let mut media = tokio_tungstenite::accept_async(socket).await.unwrap();
        if muted {
            let ready =
                Request::next(&self.server, "GET", &format!("{}/r?since=1", self.base)).await;
            assert_eq!(voice.state().phase, Phase::Joining);
            assert_eq!(sync_media(&mut media).await, 0, "capture during connecting");
            snap["state"] = "ready".into();
            snap["revision"] = 2.into();
            ready.reply("200 OK", &snap.to_string()).await;
            let pending = self.control("mute").await;
            assert_eq!(
                sync_media(&mut media).await,
                0,
                "capture before mute receipt"
            );
            snap["muted"] = true.into();
            snap["state"] = "muted".into();
            snap["capture_epoch"] = 3.into();
            snap["revision"] = 3.into();
            pending.reply("200 OK", &snap.to_string()).await;
        }
        wait_for(voice, wake, |s| {
            s.phase == if muted { Phase::Muted } else { Phase::Speaking }
        })
        .await;
        (snap, media)
    }
    async fn control(&self, action: &str) -> Request {
        let req = Request::next(&self.server, "POST", &format!("{}/r/control", self.base)).await;
        let body: Value = serde_json::from_slice(&req.body).unwrap();
        assert_eq!(body, json!({"generation":5,"action":action}));
        req
    }
    async fn end(&self, voice: &mut Voice, wake: &Notify, snapshot: &Value) {
        voice.end();
        let end = Request::next(
            &self.server,
            "DELETE",
            &format!("{}/r?generation=5", self.base),
        )
        .await;
        assert_eq!(end.attempt, snapshot["attempt"].as_str().unwrap());
        end.reply("204 No Content", "").await;
        wait_for(voice, wake, |s| s.phase == Phase::Off).await;
    }
}

fn media_packet(sequence: u64, epoch: u64, marker: u8) -> Message {
    let frame = Packet {
        sequence,
        epoch,
        pcm: &[marker; ev_protocol::voice_room::PCM_BYTES],
    };
    Message::Binary(frame.encode().into())
}

#[test]
fn ending_a_held_control_keeps_old_audio_and_receipts_out_of_the_replacement() {
    exercise(async |hub| {
        let a = Target::new("machine-a", "a").await;
        let b = Target::new("machine-b", "b").await;
        let mut voice = Voice::default();
        let wake = Arc::new(Notify::new());
        let (mut old, mut old_media) = a.join(hub, &mut voice, &wake, false, None).await;
        voice.control(Control::Mute);
        let pending = a.control("mute").await;
        a.end(&mut voice, &wake, &old).await;
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("replacement.wav");
        let (new, mut media) = b
            .join(hub, &mut voice, &wake, true, Some(output.clone()))
            .await;
        // A delayed server write can still succeed in the kernel's send buffer.
        // Its receipt and marked PCM must be harmless in either case.
        old["state"] = "listening".into();
        let _ = pending.try_reply("200 OK", &old.to_string()).await;
        let _ = old_media.send(media_packet(1, 2, 0x11)).await;
        media.send(media_packet(1, 2, 0x42)).await.unwrap();
        let pcm = ev_protocol::voice_room::PCM_BYTES;
        wait_for_pcm(&output, 1).await;
        let current = voice.state();
        assert_eq!(current.phase, Phase::Muted);
        assert_eq!(current.key.as_ref(), Some(&b.key));
        b.end(&mut voice, &wake, &new).await;
        let recording = std::fs::read(output).unwrap();
        assert_eq!(
            ev_voice::audio::parse_wav(&recording).unwrap(),
            vec![0x42; pcm]
        );
    });
}

#[test]
fn normal_server_close_before_status_ends_the_call() {
    use tokio_tungstenite::tungstenite::protocol::{CloseFrame, frame::coding::CloseCode};
    exercise(async |hub| {
        let target = Target::new("machine", "s").await;
        let wake = Arc::new(Notify::new());
        let mut voice = Voice::default();
        let (snapshot, mut media) = target.join(hub, &mut voice, &wake, false, None).await;
        media
            .close(Some(CloseFrame {
                code: CloseCode::Normal,
                reason: "room ended".into(),
            }))
            .await
            .unwrap();
        let release = Request::next(
            &target.server,
            "DELETE",
            &format!("{}/r?generation=5", target.base),
        )
        .await;
        assert_eq!(release.attempt, snapshot["attempt"].as_str().unwrap());
        release.reply("204 No Content", "").await;
        wait_for(&voice, &wake, |s| s.phase == Phase::Off).await;
    });
}

#[test]
fn quit_returns_while_the_pinned_release_is_still_pending() {
    exercise(async |hub| {
        let target = Target::new("machine", "s").await;
        let mut voice = Voice::default();
        let client = Client::new(
            Endpoint::Tcp(target.server.local_addr().unwrap().to_string()),
            "desk",
        );
        let wake = Arc::new(Notify::new());
        let signal = wake.clone();
        voice.start_on(
            hub,
            target.key.clone(),
            Some((client, target.route.clone())),
            Sound::Fixture(device::Config {
                discard_output: true,
                ..Default::default()
            }),
            false,
            move || signal.notify_one(),
        );
        let open = admission(&target.server, &target.base).await;
        voice.shutdown();
        assert!(voice.releasing());
        let release = Request::next(&target.server, "DELETE", &target.base).await;
        assert_eq!(release.attempt, open.attempt);
        assert!(voice.releasing());
        assert!(!ev_voice::audio::room_owns_microphone());
        release.reply("204 No Content", "").await;
        wait_for(&voice, &wake, |s| s.phase == Phase::Off).await;
    });
}

#[test]
fn quit_finalizes_the_audio_worker_while_release_is_held() {
    exercise(async |hub| {
        let target = Target::new("machine", "s").await;
        let mut voice = Voice::default();
        let wake = Arc::new(Notify::new());
        let dir = tempfile::tempdir().unwrap();
        let wav = dir.path().join("quit.wav");
        let (_, mut media) = target
            .join(hub, &mut voice, &wake, false, Some(wav.clone()))
            .await;
        let pcm = [0x27; ev_protocol::voice_room::PCM_BYTES];
        media
            .send(Message::Binary(
                Packet {
                    sequence: 1,
                    epoch: 2,
                    pcm: &pcm,
                }
                .encode()
                .into(),
            ))
            .await
            .unwrap();
        wait_for_pcm(&wav, 1).await;
        voice.shutdown();
        let release = Request::next(
            &target.server,
            "DELETE",
            &format!("{}/r?generation=5", target.base),
        )
        .await;
        assert!(voice.releasing());
        assert!(!ev_voice::audio::room_owns_microphone());
        assert_eq!(
            ev_voice::audio::parse_wav(&std::fs::read(wav).unwrap()).unwrap(),
            pcm
        );
        release.reply("204 No Content", "").await;
        wait_for(&voice, &wake, |s| s.phase == Phase::Off).await;
    });
}

// a pong acknowledges that the duplex reader processed every earlier frame.
async fn sync_media(media: &mut WebSocketStream<TcpStream>) -> usize {
    let token = b"read barrier".as_slice();
    media.send(Message::Ping(token.into())).await.unwrap();
    let mut captured = 0;
    loop {
        match media.next().await.unwrap().unwrap() {
            Message::Binary(_) => captured += 1,
            Message::Pong(pong) if pong.as_ref() == token => return captured,
            frame => panic!("unexpected media frame {frame:?}"),
        }
    }
}

async fn wait_for_pcm(output: &std::path::Path, frames: u64) {
    let length = 44 + frames * ev_protocol::voice_room::PCM_BYTES as u64;
    while std::fs::metadata(output).unwrap().len() < length {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[test]
fn cut_in_drops_audio_until_its_receipt_and_rejects_the_interrupted_epoch() {
    exercise(async |hub| {
        let target = Target::new("machine", "s").await;
        let wake = Arc::new(Notify::new());
        let mut voice = Voice::default();
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("cut-in.wav");
        let (mut snapshot, mut media) = target
            .join(hub, &mut voice, &wake, false, Some(output.clone()))
            .await;

        media.send(media_packet(1, 2, 0x10)).await.unwrap();
        wait_for_pcm(&output, 1).await;
        voice.control(Control::Interrupt);
        let held = target.control("interrupt").await;
        media.send(media_packet(2, 2, 0x20)).await.unwrap();
        media.send(media_packet(3, 4, 0x30)).await.unwrap();
        sync_media(&mut media).await;

        // the WebSocket already advanced to epoch 4 while this epoch 3
        // receipt was in flight. applying it must not revive either old epoch.
        snapshot["epoch"] = 3.into();
        snapshot["state"] = "listening".into();
        snapshot["revision"] = 2.into();
        held.reply("200 OK", &snapshot.to_string()).await;
        wait_for(&voice, &wake, |s| s.phase == Phase::Listening).await;
        media.send(media_packet(4, 2, 0x40)).await.unwrap();
        media.send(media_packet(5, 3, 0x50)).await.unwrap();
        media.send(media_packet(6, 4, 0x60)).await.unwrap();
        wait_for_pcm(&output, 2).await;

        // this receipt arrives first. it alone must retire epoch 4.
        voice.control(Control::Interrupt);
        let held = target.control("interrupt").await;
        snapshot["epoch"] = 5.into();
        snapshot["state"] = "speaking".into();
        snapshot["revision"] = 3.into();
        held.reply("200 OK", &snapshot.to_string()).await;
        wait_for(&voice, &wake, |s| s.phase == Phase::Speaking).await;
        media.send(media_packet(7, 4, 0x70)).await.unwrap();
        media.send(media_packet(8, 5, 0x80)).await.unwrap();
        wait_for_pcm(&output, 3).await;
        target.end(&mut voice, &wake, &snapshot).await;
        let recording = std::fs::read(output).unwrap();
        let pcm = ev_voice::audio::parse_wav(&recording).unwrap();
        let expected = [0x10, 0x60, 0x80]
            .map(|marker| vec![marker; ev_protocol::voice_room::PCM_BYTES])
            .concat();
        assert_eq!(pcm, expected);
    });
}

#[test]
fn waveform_tracks_speech_between_packets_and_settles_in_silence() {
    let at = Instant::now();
    let ms = |t| at + Duration::from_millis(t);
    let mut level = None;
    let quiet = Level::loudness(&[0; 960]);
    let loud = Level::loudness(&i16::MAX.to_le_bytes());
    assert!(!Level::push(&mut level, quiet, at));
    assert!(level.unwrap().bars(at).is_none());
    assert!(Level::push(&mut level, loud, ms(20)));
    let rising = level.unwrap().bars(ms(28)).unwrap();
    let higher = level.unwrap().bars(ms(36)).unwrap();
    assert!(rising[2] > 0.0 && higher[2] > rising[2]);
    assert_eq!(higher[1], 0.0);
    assert!(!Level::push(&mut level, quiet, ms(40)));
    let trailing = level.unwrap().bars(ms(56)).unwrap();
    assert!(trailing[1] > 0.0 && trailing[2] > 0.0);
    assert!(level.unwrap().bars(ms(130)).unwrap()[2] < trailing[2]);
    assert!(level.unwrap().bars(ms(800)).is_none());
    assert!(Level::push(&mut level, loud, ms(810)));
}
