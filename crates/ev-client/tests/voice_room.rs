//! Native room traffic through the public client, against independent loopback origins.
use std::time::Duration;

use ev_client::{
    Client,
    room::{Attempt, Control, Status},
};
use ev_protocol::voice_room::{self as wire, Packet};
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio::{
    io::{
        AsyncBufReadExt as _, AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _,
        BufReader,
    },
    net::{TcpListener, TcpStream},
    time::timeout,
};
use tokio_tungstenite::{
    accept_hdr_async,
    tungstenite::{
        Message,
        handshake::server::{Request, Response},
    },
};

const BASE: &str = "/v1/sessions/session/voice/rooms";
const ATTEMPT_HEADER: &str = "x-ev-voice-attempt";
const CLIENT: &str = "desk-fixture";
const TOKEN: &str = "Bearer voice-test-token";

async fn origin() -> TcpListener {
    TcpListener::bind("127.0.0.1:0").await.unwrap()
}

fn attempt(listener: &TcpListener) -> Attempt {
    let url = format!("http://{}", listener.local_addr().unwrap());
    let client = Client::remote(&url, "voice-test-token", CLIENT).unwrap();
    Attempt::new(client, "session").unwrap()
}

struct Exchange<S = TcpStream> {
    socket: S,
    attempt: String,
    body: Value,
}

impl Exchange {
    async fn accept(listener: &TcpListener, method: &str, path: &str) -> Self {
        let (socket, _) = listener.accept().await.unwrap();
        Self::read(socket, method, path, Some(TOKEN)).await
    }
}

impl<S: AsyncRead + AsyncWrite + Unpin> Exchange<S> {
    async fn read(socket: S, method: &str, path: &str, bearer: Option<&str>) -> Self {
        let mut reader = BufReader::new(socket);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        assert_eq!(line.trim_end(), format!("{method} {path} HTTP/1.1"));
        let mut headers = std::collections::HashMap::new();
        loop {
            line.clear();
            assert!(reader.read_line(&mut line).await.unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            let (name, value) = line.split_once(':').unwrap();
            headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
        }
        assert_eq!(headers.get("authorization").map(String::as_str), bearer);
        assert_eq!(headers["x-ev-client"], CLIENT);
        let len = headers
            .get("content-length")
            .map_or(0, |len| len.parse().unwrap());
        let mut bytes = vec![0; len];
        reader.read_exact(&mut bytes).await.unwrap();
        Self {
            socket: reader.into_inner(),
            attempt: headers.remove(ATTEMPT_HEADER).unwrap_or_default(),
            body: if len == 0 {
                Value::Null
            } else {
                serde_json::from_slice(&bytes).unwrap()
            },
        }
    }

    async fn reply(mut self, status: &str, body: &str) {
        let response = format!(
            "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        );
        self.socket.write_all(response.as_bytes()).await.unwrap();
    }

    async fn ok(self, body: &Value) {
        self.reply("200 OK", &body.to_string()).await;
    }
}

async fn admit(listener: &TcpListener) -> Value {
    let open = Exchange::accept(listener, "POST", BASE).await;
    answer_open(open).await
}

async fn answer_open<S: AsyncRead + AsyncWrite + Unpin>(open: Exchange<S>) -> Value {
    let id = open.body["attempt"].as_str().unwrap();
    assert_eq!(uuid::Uuid::parse_str(id).unwrap().get_version_num(), 4);
    assert_eq!(id, id.to_ascii_lowercase());
    assert_eq!(open.body["version"], wire::VERSION);
    assert_eq!(open.body["format"], wire::FORMAT);
    let snap = json!({
        "attempt":id,"room":"r1","generation":3,"state":"ready","muted":false,
        "epoch":7,"capture_epoch":2,"revision":10,"transcripts":[]
    });
    open.ok(&snap).await;
    snap
}

#[allow(clippy::result_large_err)] // tungstenite defines the handshake callback error.
async fn answer_media(listener: &TcpListener, id: &str) {
    let (socket, _) = listener.accept().await.unwrap();
    let mut ws = accept_hdr_async(socket, |req: &Request, response: Response| {
        assert_eq!(
            req.uri().to_string(),
            format!("{BASE}/r1/media?generation=3")
        );
        assert_eq!(req.headers()["authorization"], TOKEN);
        assert_eq!(req.headers()["x-ev-client"], CLIENT);
        assert_eq!(req.headers()[ATTEMPT_HEADER], id);
        Ok(response)
    })
    .await
    .unwrap();
    let capture = ws.next().await.unwrap().unwrap().into_data();
    let packet = Packet::decode(&capture).unwrap();
    assert_eq!((packet.sequence, packet.epoch), (1, 2));
    assert_eq!(packet.pcm, &[0x17; wire::PCM_BYTES]);
    ws.send(Message::Ping(vec![1].into())).await.unwrap();
    assert_eq!(
        ws.next().await.unwrap().unwrap(),
        Message::Pong(vec![1].into())
    );
    let reply = Packet {
        sequence: 3,
        epoch: 7,
        pcm: &[0xae; wire::PCM_BYTES],
    }
    .encode();
    ws.send(Message::Binary(reply.into())).await.unwrap();
    ws.send(Message::Binary(vec![0; wire::PACKET_BYTES - 1].into()))
        .await
        .unwrap();
}

#[tokio::test]
async fn selected_origin_exchanges_duplex_media_and_keyed_controls() {
    let host = origin().await;
    let room = attempt(&host);
    let serve = async {
        let mut snap = admit(&host).await;
        let id = snap["attempt"].as_str().unwrap().to_owned();
        answer_media(&host, &id).await;
        let poll = Exchange::accept(&host, "GET", &format!("{BASE}/r1?since=10")).await;
        assert_eq!(poll.attempt, id);
        poll.ok(&json!({"unchanged":true})).await;
        let mute = Exchange::accept(&host, "POST", &format!("{BASE}/r1/control")).await;
        assert_eq!(mute.attempt, id);
        assert_eq!(mute.body, json!({"generation":3,"action":"mute"}));
        snap["muted"] = json!(true);
        snap["state"] = json!("muted");
        mute.ok(&snap).await;
        let end = Exchange::accept(&host, "DELETE", &format!("{BASE}/r1?generation=3")).await;
        assert_eq!(end.attempt, id);
        end.reply("204 No Content", "").await;
    };
    let run = async {
        let ready = room.open().await.unwrap();
        let mut socket = room.media(&ready).await.unwrap();
        socket
            .capture(Packet {
                sequence: 1,
                epoch: ready.capture_epoch,
                pcm: &[0x17; wire::PCM_BYTES],
            })
            .await
            .unwrap();
        let reply = socket.receive().await.unwrap().unwrap();
        let packet = Packet::decode(&reply).unwrap();
        assert_eq!((packet.sequence, packet.epoch), (3, 7));
        assert_eq!(packet.pcm, &[0xae; wire::PCM_BYTES]);
        assert!(socket.receive().await.is_err(), "truncated reply");
        assert!(room.status(&ready).await.unwrap().is_none());
        let muted = room.control(&ready, Control::Mute).await.unwrap();
        assert_eq!(muted.state, Status::Muted);
        room.release(Some(&muted)).await.unwrap();
    };
    timeout(Duration::from_secs(5), async {
        tokio::join!(Box::pin(serve), Box::pin(run))
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn admission_and_media_redirects_never_reach_the_other_origin() {
    let selected = origin().await;
    let other = origin().await;
    let room = attempt(&selected);
    let redirect = format!(
        "307 Temporary Redirect\r\nLocation: http://{}/wrong",
        other.local_addr().unwrap()
    );
    let serve = async {
        Exchange::accept(&selected, "POST", BASE)
            .await
            .reply(&redirect, "")
            .await;
        let _ = admit(&selected).await;
        Exchange::accept(&selected, "GET", &format!("{BASE}/r1/media?generation=3"))
            .await
            .reply(&redirect, "")
            .await;
    };
    let run = async {
        assert!(room.open().await.is_err());
        let retry = attempt(&selected);
        let admitted = retry.open().await.unwrap();
        assert!(retry.media(&admitted).await.is_err());
    };
    Box::pin(timeout(Duration::from_secs(5), async {
        tokio::select! {
            biased;
            _ = other.accept() => panic!("redirected voice credentials to another origin"),
            () = async { tokio::join!(Box::pin(serve), Box::pin(run)); } => {}
        }
    }))
    .await
    .unwrap();
}

#[tokio::test]
async fn status_rejects_another_generation_and_release_requires_the_owning_attempt() {
    let a = origin().await;
    let b = origin().await;
    let owner = attempt(&a);
    let other = attempt(&b);
    let serve = async {
        let mut wrong = admit(&a).await;
        wrong["generation"] = json!(4);
        Exchange::accept(&a, "GET", &format!("{BASE}/r1?since=10"))
            .await
            .ok(&wrong)
            .await;
    };
    let run = async {
        let first = owner.open().await.unwrap();
        assert!(matches!(
            owner.status(&first).await,
            Err(ev_client::Error::Decode(_))
        ));
        assert!(other.release(Some(&first)).await.is_err());
    };
    timeout(Duration::from_secs(5), async {
        tokio::select! {
            biased;
            _ = b.accept() => panic!("issued a release for a different attempt"),
            () = async { tokio::join!(Box::pin(serve), Box::pin(run)); } => {}
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
#[allow(clippy::result_large_err)] // tungstenite defines the handshake callback error.
async fn private_socket_serves_both_admission_and_media_upgrade() {
    use tokio::net::UnixListener;
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let path = dir.path().join("ev.sock");
    let listener = UnixListener::bind(&path).unwrap();
    let client = Client::new(ev_client::Endpoint::Socket(path), CLIENT);
    let room = Attempt::new(client, "session").unwrap();
    let serve = async {
        let (socket, _) = listener.accept().await.unwrap();
        let snap = answer_open(Exchange::read(socket, "POST", BASE, None).await).await;
        let (socket, _) = listener.accept().await.unwrap();
        let mut media = accept_hdr_async(socket, |request: &Request, response: Response| {
            assert_eq!(
                request.uri().to_string(),
                format!("{BASE}/r1/media?generation=3")
            );
            assert!(!request.headers().contains_key("authorization"));
            assert_eq!(
                request.headers()[ATTEMPT_HEADER],
                snap["attempt"].as_str().unwrap()
            );
            Ok(response)
        })
        .await
        .unwrap();
        media.close(None).await.unwrap();
    };
    let run = async {
        let ready = room.open().await.unwrap();
        let mut media = room.media(&ready).await.unwrap();
        assert!(
            media.receive().await.is_err(),
            "terminal close ends this attachment"
        );
    };
    timeout(Duration::from_secs(5), async {
        tokio::join!(Box::pin(serve), Box::pin(run))
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn voice_input_reconciles_a_lost_reply_without_a_second_post() {
    let listener = origin().await;
    let url = format!("http://{}", listener.local_addr().unwrap());
    let client = Client::remote(&url, "voice-test-token", CLIENT).unwrap();
    let session = "a".repeat(32);
    let id = "b".repeat(32);
    let incarnation = "c".repeat(32);
    let submitting = {
        let (session, id, incarnation) = (session.clone(), id.clone(), incarnation.clone());
        tokio::task::spawn_blocking(move || {
            client.submit_voice_with_receipt(
                &session,
                &ev_protocol::Input {
                    id,
                    mode: "steer".into(),
                    text: "Check the build".into(),
                    voice: Some(ev_protocol::VoiceInput {
                        request: "handoff".into(),
                        human: "Check the build".into(),
                        correction: false,
                        revision: 1,
                    }),
                    ..ev_protocol::Input::default()
                },
                Some(&incarnation),
                Duration::from_millis(500),
            )
        })
    };
    let post = timeout(
        Duration::from_secs(2),
        Exchange::accept(
            &listener,
            "POST",
            &format!("/v1/sessions/{session}/commands"),
        ),
    )
    .await
    .unwrap();
    assert_eq!(post.body["id"], id);
    assert_eq!(post.body["expected_incarnation"], incarnation);
    assert_eq!(post.body["voice"]["request"], "handoff");
    // Keep the original reply held until the same-ID read has succeeded.
    let get = timeout(
        Duration::from_secs(3),
        Exchange::accept(
            &listener,
            "GET",
            &format!("/v1/sessions/{session}/inputs/{id}"),
        ),
    )
    .await
    .unwrap();
    get.ok(&json!({
        "id":id,"seq":2,"lineage":"journal","incarnation":incarnation,"status":"queued"
    }))
    .await;
    assert!(submitting.await.unwrap().is_ok());
    drop(post);
    assert!(
        timeout(Duration::from_millis(50), listener.accept())
            .await
            .is_err()
    );
}
