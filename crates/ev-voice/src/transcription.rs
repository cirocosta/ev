//! Subscription websocket protocol. Audio is never replayed after failure.

use crate::Error;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    collections::HashMap,
    path::Path,
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};
use tokio::sync::mpsc;
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{
        client::IntoClientRequest,
        http::{HeaderValue, Uri},
        protocol::{Message, WebSocketConfig},
    },
};

pub const MAX_RECORDING_DURATION: Duration = Duration::from_secs(300);
const ENDPOINT: &str = "wss://chatgpt.com/backend-api/dictation/stream?dictation_surface=work";
const MAX_MESSAGE: usize = 1 << 20;

#[derive(Clone)]
pub struct Audio {
    pub pcm: Vec<u8>,
    pub sample_rate: u32,
}

#[derive(Clone)]
pub struct Credentials {
    pub token: String,
    pub account_id: String,
}

impl Credentials {
    pub fn from_codex_home(home: &Path) -> Result<Self, Error> {
        #[derive(Deserialize)]
        struct Login {
            tokens: Option<Tokens>,
        }
        #[derive(Deserialize)]
        struct Tokens {
            access_token: Option<String>,
            account_id: Option<String>,
        }
        let bytes = std::fs::read(home.join("auth.json"))
            .map_err(|_| "dictation requires Codex login; run codex login")?;
        let login: Login = serde_json::from_slice(&bytes)
            .map_err(|_| "dictation authentication failed; run codex login")?;
        let tokens = login
            .tokens
            .ok_or("dictation requires Codex login; run codex login")?;
        let credentials = Self {
            token: tokens.access_token.unwrap_or_default(),
            account_id: tokens.account_id.unwrap_or_default(),
        };
        credentials.validate()?;
        Ok(credentials)
    }
    fn validate(&self) -> Result<(), Error> {
        if self.token.is_empty() || self.account_id.is_empty() {
            return Err("dictation requires complete Codex credentials; run codex login".into());
        }
        Ok(())
    }
}

pub struct Client {
    pub credentials: Credentials,
    pub endpoint: Option<String>,
}

impl Client {
    pub fn address(&self) -> Result<&str, Error> {
        let Some(endpoint) = self.endpoint.as_deref() else {
            return Ok(ENDPOINT);
        };
        let uri: Uri = endpoint
            .parse()
            .map_err(|_| "invalid dictation test endpoint")?;
        let scheme = uri.scheme_str().unwrap_or_default();
        let host = uri.host().unwrap_or_default();
        if !matches!(scheme, "ws" | "wss")
            || !matches!(host, "127.0.0.1" | "::1" | "[::1]")
            || endpoint.contains('@')
        {
            return Err("invalid dictation test endpoint".into());
        }
        Ok(endpoint)
    }

    pub async fn stream(
        &self,
        mut audio: mpsc::Receiver<Audio>,
        cancel: &AtomicBool,
        preview: impl FnMut(String),
    ) -> Result<String, Error> {
        self.credentials.validate()?;
        let limit = Instant::now() + MAX_RECORDING_DURATION + Duration::from_secs(30);
        let Some(first) = cancellable(limit, cancel, async { Ok(audio.recv().await) }).await?
        else {
            return Ok(String::new());
        };
        validate_audio(&first, first.sample_rate)?;
        let began = Instant::now();
        let (socket, initial) = Box::pin(self.connect(first.sample_rate, limit, cancel)).await?;
        let mut states = Transcripts::default();
        states.apply(&initial)?;
        let (sender, receiver) = socket.split();
        let closing = AtomicBool::new(false);
        let sending = send_audio(sender, first, began, audio, &closing);
        tokio::pin!(sending);
        let mut sent = false;
        let mut close_deadline = limit;
        let receiving = receive_events(receiver, states, &closing, preview);
        tokio::pin!(receiving);
        let mut ticker = tokio::time::interval(Duration::from_millis(20));
        loop {
            tokio::select! {
                outcome = &mut sending, if !sent => { outcome?; sent = true; close_deadline = phase(limit, 15); }
                outcome = &mut receiving => {
                    let text = outcome?;
                    if !sent { cancellable(phase(limit, 15), cancel, &mut sending).await?; }
                    return Ok(text);
                }
                _ = ticker.tick() => {
                    if cancel.load(Ordering::Acquire) { return Err("dictation cancelled".into()); }
                    if Instant::now() >= close_deadline { return Err("dictation did not finish in time; try again".into()); }
                }
            }
        }
    }
    async fn connect(
        &self,
        rate: u32,
        limit: Instant,
        cancel: &AtomicBool,
    ) -> Result<(Socket, Event), Error> {
        let mut request = self
            .address()?
            .into_client_request()
            .map_err(|_| "invalid dictation endpoint")?;
        for (name, value) in [
            (
                "Authorization",
                format!("Bearer {}", self.credentials.token),
            ),
            ("ChatGPT-Account-ID", self.credentials.account_id.clone()),
            ("User-Agent", "cirocosta/ev/dictation".into()),
            ("originator", "ev".into()),
            ("Accept-Language", "en-US".into()),
            ("OAI-Product-Sku", "CODEX".into()),
            ("Origin", "https://chatgpt.com".into()),
            (
                "Sec-WebSocket-Protocol",
                "chatgpt-dictation, codex-desktop".into(),
            ),
        ] {
            request.headers_mut().insert(
                name,
                HeaderValue::from_str(&value)
                    .map_err(|_| "invalid dictation credentials; run codex login")?,
            );
        }
        let config = WebSocketConfig::default()
            .max_message_size(Some(MAX_MESSAGE))
            .max_frame_size(Some(MAX_MESSAGE));
        let (mut socket, _) = cancellable(phase(limit, 10), cancel, async {
            connect_async_with_config(request, Some(config), false)
                .await
                .map_err(|_| "dictation could not connect; check the network and try again".into())
        })
        .await?;
        let id = uuid::Uuid::new_v4().simple().to_string();
        let start = json!({"type":"session.start", "dictation_session_id":id,"attempt_id":id,"config":{
            "language":"en", "input_audio_format":"pcm16", "sample_rate_hz":rate,"num_channels":1,
            "max_buffer_size_bytes":4_194_304,"max_utterance_duration_ms":30_000,"session_ttl_ms":330_000,
            "provider_mode":"streaming_sse","transcript_delivery_mode":"segment", "vad":{
                "type":"server_vad","threshold":0.5,"prefix_padding_ms":300,"silence_duration_ms":500
            }
        }});
        cancellable(phase(limit, 10), cancel, async {
            socket
                .send(Message::Text(start.to_string().into()))
                .await
                .map_err(|_| "dictation startup send failed".into())
        })
        .await?;
        let initial = cancellable(phase(limit, 10), cancel, async {
            loop {
                match socket.next().await {
                    Some(Ok(Message::Text(text))) => {
                        return serde_json::from_str::<Event>(&text)
                            .map_err(|_| "invalid dictation event".into());
                    }
                    Some(Ok(Message::Ping(bytes))) => socket
                        .send(Message::Pong(bytes))
                        .await
                        .map_err(|_| "dictation startup failed")?,
                    Some(Ok(Message::Pong(_))) => {}
                    _ => return Err("dictation session did not start".into()),
                }
            }
        })
        .await?;
        if initial.kind != "session.started" {
            return Err("dictation session did not start".into());
        }
        Ok((socket, initial))
    }
}

type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
async fn send_audio(
    mut sender: futures_util::stream::SplitSink<Socket, Message>,
    first: Audio,
    began: Instant,
    mut audio: mpsc::Receiver<Audio>,
    closing: &AtomicBool,
) -> Result<(), Error> {
    let rate = first.sample_rate;
    let mut samples = 0_usize;
    let mut frame = first;
    loop {
        validate_audio(&frame, rate)?;
        if samples + frame.pcm.len() / 2 > rate as usize * 300 {
            return Err::<(), Error>("dictation recording exceeds 5 minutes".into());
        }
        for chunk in frame.pcm.chunks((rate / 10 * 2) as usize) {
            let send_at = began
                + Duration::from_secs_f64(
                    f64::from(
                        u32::try_from(samples).map_err(|_| "dictation recording is too long")?,
                    ) / f64::from(rate),
                );
            tokio::time::sleep_until(send_at.into()).await;
            sender
                .send(Message::Text(
                    json!({"type":"audio.append","audio":STANDARD.encode(chunk)})
                        .to_string()
                        .into(),
                ))
                .await
                .map_err(|_| "dictation audio send failed")?;
            samples += chunk.len() / 2;
        }
        match audio.recv().await {
            Some(next) => frame = next,
            None => break,
        }
    }
    tokio::time::sleep_until(
        (began
            + Duration::from_secs_f64(
                f64::from(u32::try_from(samples).map_err(|_| "dictation recording is too long")?)
                    / f64::from(rate),
            ))
        .into(),
    )
    .await;
    closing.store(true, Ordering::Release);
    sender
        .send(Message::Text(
            json!({"type":"session.close"}).to_string().into(),
        ))
        .await
        .map_err(|_| "dictation close send failed")?;
    Ok(())
}
async fn receive_events(
    mut receiver: futures_util::stream::SplitStream<Socket>,
    mut states: Transcripts,
    closing: &AtomicBool,
    mut preview: impl FnMut(String),
) -> Result<String, Error> {
    for _ in 0..10000 {
        let message = receiver
            .next()
            .await
            .ok_or("dictation ended before confirmed finalization")?
            .map_err(|_| "dictation ended before confirmed finalization")?;
        let Message::Text(text) = message else {
            if matches!(message, Message::Close(_)) {
                return Err::<String, Error>(
                    "dictation ended before confirmed finalization".into(),
                );
            }
            continue;
        };
        let event: Event = serde_json::from_str(&text).map_err(|_| "invalid dictation event")?;
        if states.apply(&event)? {
            preview(states.text());
        }
        if matches!(event.kind.as_str(), "session.error" | "transcript.failed") {
            return Err("dictation service rejected transcription".into());
        }
        if event.session.as_ref().is_some_and(|v| v.status == "closed") {
            if !closing.load(Ordering::Acquire) {
                return Err("dictation closed before audio completed".into());
            }
            if !states.complete() {
                return Err("dictation closed with incomplete transcript".into());
            }
            return Ok(states.text());
        }
    }
    Err("dictation event limit exceeded".into())
}

fn phase(limit: Instant, seconds: u64) -> Instant {
    limit.min(Instant::now() + Duration::from_secs(seconds))
}
async fn cancellable<T>(
    deadline: Instant,
    cancel: &AtomicBool,
    future: impl std::future::Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    tokio::pin!(future);
    let mut ticker = tokio::time::interval(Duration::from_millis(20));
    loop {
        tokio::select! {
            result = &mut future => return result,
            _ = ticker.tick() => {
                if cancel.load(Ordering::Acquire) { return Err("dictation cancelled".into()); }
                if Instant::now() >= deadline { return Err("dictation timed out; try again".into()); }
            }
        }
    }
}

pub fn validate_audio(frame: &Audio, rate: u32) -> Result<(), Error> {
    if !(8000..=48000).contains(&rate)
        || frame.sample_rate != rate
        || !frame.pcm.len().is_multiple_of(2)
        || frame.pcm.len() > rate as usize * 2
    {
        return Err(
            "invalid dictation audio frame (mono PCM16, 8-48 kHz, at most one second required)"
                .into(),
        );
    }
    Ok(())
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Event {
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub sequence_no: i64,
    #[serde(default)]
    pub utterance_id: String,
    #[serde(default)]
    pub revision: i64,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub session: Option<SessionStatus>,
}
#[derive(Debug, Deserialize, Serialize)]
pub struct SessionStatus {
    pub status: String,
}
#[derive(Default)]
struct Utterance {
    text: String,
    revision: i64,
    final_: bool,
}
#[derive(Default)]
pub struct Transcripts {
    order: Vec<String>,
    states: HashMap<String, Utterance>,
    sequence: i64,
    bytes: usize,
}
impl Transcripts {
    pub fn apply(&mut self, event: &Event) -> Result<bool, Error> {
        if event.sequence_no <= self.sequence {
            return Err("non-increasing dictation event sequence".into());
        }
        self.sequence = event.sequence_no;
        if !matches!(
            event.kind.as_str(),
            "speech.started" | "transcript.segment" | "transcript.final"
        ) {
            return Ok(false);
        }
        if event.utterance_id.is_empty() {
            return Err("dictation event lacks utterance ID".into());
        }
        if event.utterance_id.len() > 256 {
            return Err("dictation utterance ID exceeds 256 bytes".into());
        }
        if !self.states.contains_key(&event.utterance_id) {
            if self.order.len() >= 1000 {
                return Err("dictation utterance limit exceeded".into());
            }
            self.order.push(event.utterance_id.clone());
            self.states.insert(
                event.utterance_id.clone(),
                Utterance {
                    revision: -1,
                    ..Utterance::default()
                },
            );
        }
        let old = self
            .states
            .get_mut(&event.utterance_id)
            .expect("utterance inserted");
        if event.kind == "speech.started" {
            return Ok(false);
        }
        if event.revision < 0 {
            return Err("invalid dictation revision".into());
        }
        if event.revision < old.revision || old.final_ && event.kind != "transcript.final" {
            return Ok(false);
        }
        let bytes = self.bytes - old.text.len() + event.text.len();
        if bytes > MAX_MESSAGE {
            return Err("dictation transcript limit exceeded".into());
        }
        self.bytes = bytes;
        *old = Utterance {
            text: event.text.clone(),
            revision: event.revision,
            final_: event.kind == "transcript.final",
        };
        Ok(true)
    }
    pub fn text(&self) -> String {
        self.order
            .iter()
            .filter_map(|id| self.states.get(id))
            .map(|v| v.text.trim())
            .filter(|v| !v.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }
    /// Whether every utterance with a segment, even an empty one, has its
    /// final; one that only started speech is silence.
    pub fn complete(&self) -> bool {
        self.states.values().all(|v| v.final_ || v.revision < 0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn event(kind: &str, seq: i64, id: &str, revision: i64, text: &str) -> Event {
        Event {
            kind: kind.into(),
            sequence_no: seq,
            utterance_id: id.into(),
            revision,
            text: text.into(),
            session: None,
        }
    }
    #[test]
    fn revisions_preserve_final_and_speech_order() {
        let mut state = Transcripts::default();
        state
            .apply(&event("speech.started", 1, "first", 0, ""))
            .unwrap();
        state
            .apply(&event("transcript.final", 2, "second", 2, " world "))
            .unwrap();
        state
            .apply(&event("transcript.segment", 3, "first", 1, "hello"))
            .unwrap();
        assert_eq!(state.text(), "hello world");
        assert!(!state.complete());
        assert!(
            !state
                .apply(&event("transcript.segment", 4, "second", 3, "bad"))
                .unwrap()
        );
        state
            .apply(&event("transcript.final", 5, "first", 2, "Hello"))
            .unwrap();
        assert_eq!(state.text(), "Hello world");
        assert!(state.complete());
        assert!(state.apply(&event("session.closed", 5, "", 0, "")).is_err());
    }
    #[test]
    fn transcript_bounds_and_silence_completion() {
        let mut state = Transcripts::default();
        state
            .apply(&event("speech.started", 1, "silent", 0, ""))
            .unwrap();
        assert!(state.complete());
        assert!(
            state
                .apply(&event(
                    "transcript.segment",
                    2,
                    "silent",
                    0,
                    &"x".repeat(MAX_MESSAGE + 1)
                ))
                .is_err()
        );
        assert!(
            state
                .apply(&event("transcript.segment", 3, "", 0, "bad"))
                .is_err()
        );
    }
    #[test]
    fn segments_need_finals_and_silence_does_not() {
        let mut state = Transcripts::default();
        state
            .apply(&event("transcript.segment", 1, "empty", 0, ""))
            .unwrap();
        assert!(!state.complete(), "an empty segment awaits its final");
        state
            .apply(&event("transcript.final", 2, "empty", 1, ""))
            .unwrap();
        assert!(state.complete());
        state
            .apply(&event("transcript.final", 3, "speech", 0, "hello"))
            .unwrap();
        state
            .apply(&event("speech.started", 4, "silent", 0, ""))
            .unwrap();
        assert!(state.complete(), "silence beside finalized speech");
    }
    #[test]
    fn endpoint_and_audio_validation() {
        let credentials = Credentials {
            token: "secret".into(),
            account_id: "account".into(),
        };
        for endpoint in [
            "ws://example.com",
            "wss://127.0.0.1.evil/",
            "http://127.0.0.1",
            "ws://u@127.0.0.1",
        ] {
            assert!(
                Client {
                    credentials: credentials.clone(),
                    endpoint: Some(endpoint.into())
                }
                .address()
                .is_err()
            );
        }
        assert!(
            Client {
                credentials,
                endpoint: Some("ws://127.0.0.1:1234".into())
            }
            .address()
            .is_ok()
        );
        assert!(
            validate_audio(
                &Audio {
                    pcm: vec![0; 3],
                    sample_rate: 24000
                },
                24000
            )
            .is_err()
        );
        assert!(
            validate_audio(
                &Audio {
                    pcm: vec![0; 2],
                    sample_rate: 16000
                },
                24000
            )
            .is_err()
        );
    }
}

#[cfg(test)]
mod transport_tests {
    use super::*;
    use std::sync::Arc;
    use tokio::net::TcpListener;
    use tokio_tungstenite::{
        accept_hdr_async,
        tungstenite::handshake::server::{Request, Response},
    };
    #[allow(clippy::result_large_err)] // the websocket handshake callback fixes its error type.
    async fn socket(
        listener: TcpListener,
    ) -> tokio_tungstenite::WebSocketStream<tokio::net::TcpStream> {
        let (stream, _) = listener.accept().await.unwrap();
        accept_hdr_async(stream, |request: &Request, mut response: Response| {
            assert_eq!(request.headers()["Authorization"], "Bearer test-token");
            assert_eq!(request.headers()["ChatGPT-Account-ID"], "test-account");
            assert_eq!(
                request.headers()["Sec-WebSocket-Protocol"],
                "chatgpt-dictation, codex-desktop"
            );
            response.headers_mut().insert(
                "Sec-WebSocket-Protocol",
                HeaderValue::from_static("chatgpt-dictation"),
            );
            Ok(response)
        })
        .await
        .unwrap()
    }
    async fn read(
        socket: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
    ) -> serde_json::Value {
        let Message::Text(text) = socket.next().await.unwrap().unwrap() else {
            panic!("expected JSON text")
        };
        serde_json::from_str(&text).unwrap()
    }
    async fn send(
        socket: &mut tokio_tungstenite::WebSocketStream<tokio::net::TcpStream>,
        value: serde_json::Value,
    ) {
        socket
            .send(Message::Text(value.to_string().into()))
            .await
            .unwrap();
    }
    fn client(address: std::net::SocketAddr) -> Client {
        Client {
            credentials: Credentials {
                token: "test-token".into(),
                account_id: "test-account".into(),
            },
            endpoint: Some(format!("ws://{address}")),
        }
    }
    #[tokio::test]
    async fn full_exchange_confirms_finals_and_never_replays_audio() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = client(listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let mut socket = socket(listener).await;
            let start = read(&mut socket).await;
            assert_eq!(start["type"], "session.start");
            assert_eq!(start["config"]["sample_rate_hz"], 24000);
            send(
                &mut socket,
                json!({"type":"session.started","sequence_no":1}),
            )
            .await;
            let audio = read(&mut socket).await;
            assert_eq!(audio["type"], "audio.append");
            assert_eq!(
                STANDARD
                    .decode(audio["audio"].as_str().unwrap())
                    .unwrap()
                    .len(),
                960
            );
            send(&mut socket,json!({"type":"transcript.segment","sequence_no":2,"utterance_id":"one","revision":1,"text":"old"})).await;
            assert_eq!(read(&mut socket).await["type"], "session.close");
            send(&mut socket,json!({"type":"transcript.final","sequence_no":3,"utterance_id":"one","revision":2,"text":"confirmed"})).await;
            send(
                &mut socket,
                json!({"type":"session.updated","sequence_no":4,"session":{"status":"closed"}}),
            )
            .await;
        });
        let (tx, rx) = mpsc::channel(1);
        tx.send(Audio {
            pcm: vec![0; 960],
            sample_rate: 24000,
        })
        .await
        .unwrap();
        drop(tx);
        let mut previews = Vec::new();
        let text = client
            .stream(rx, &AtomicBool::new(false), |text| previews.push(text))
            .await
            .unwrap();
        assert_eq!(text, "confirmed");
        assert_eq!(previews, ["old", "confirmed"]);
        server.await.unwrap();
    }
    #[tokio::test]
    async fn early_server_closure_does_not_promote_partial_text() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = client(listener.local_addr().unwrap());
        let server = tokio::spawn(async move {
            let mut socket = socket(listener).await;
            read(&mut socket).await;
            send(
                &mut socket,
                json!({"type":"session.started","sequence_no":1}),
            )
            .await;
            read(&mut socket).await;
            send(&mut socket,json!({"type":"transcript.segment","sequence_no":2,"utterance_id":"one","revision":1,"text":"partial"})).await;
            send(
                &mut socket,
                json!({"type":"session.updated","sequence_no":3,"session":{"status":"closed"}}),
            )
            .await;
        });
        let (tx, rx) = mpsc::channel(1);
        tx.send(Audio {
            pcm: vec![0; 960],
            sample_rate: 24000,
        })
        .await
        .unwrap();
        let error = client
            .stream(rx, &AtomicBool::new(false), |_| {})
            .await
            .unwrap_err();
        assert!(error.to_string().contains("closed before audio completed"));
        drop(tx);
        server.await.unwrap();
    }
    #[tokio::test]
    async fn cancellation_interrupts_a_stalled_startup() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let client = client(listener.local_addr().unwrap());
        let cancel = Arc::new(AtomicBool::new(false));
        let trigger = cancel.clone();
        let server = tokio::spawn(async move {
            let mut socket = socket(listener).await;
            read(&mut socket).await;
            trigger.store(true, Ordering::Release);
            tokio::time::sleep(Duration::from_millis(100)).await;
        });
        let (tx, rx) = mpsc::channel(1);
        tx.send(Audio {
            pcm: vec![0; 960],
            sample_rate: 24000,
        })
        .await
        .unwrap();
        drop(tx);
        let began = Instant::now();
        let error = client.stream(rx, &cancel, |_| {}).await.unwrap_err();
        assert_eq!(error.to_string(), "dictation cancelled");
        assert!(began.elapsed() < Duration::from_secs(1));
        server.await.unwrap();
    }
}
