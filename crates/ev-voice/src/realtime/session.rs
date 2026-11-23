use super::{
    Config, Event, TokenSource, call_request, parse_event, protocol::call_id, validate_message,
};
use crate::Error;
use bytes::Bytes;
use futures_util::{SinkExt, StreamExt};
use serde_json::json;
use std::{
    sync::{
        Arc, Mutex as StdMutex, Weak,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::{
    sync::{Mutex, Notify, mpsc, watch},
    task::JoinHandle,
};
use tokio_tungstenite::{
    connect_async_with_config,
    tungstenite::{
        Message, client::IntoClientRequest, http::HeaderValue, protocol::WebSocketConfig,
    },
};
use tokio_util::sync::CancellationToken;
use webrtc::{
    api::{
        APIBuilder,
        interceptor_registry::register_default_interceptors,
        media_engine::{MIME_TYPE_OPUS, MediaEngine},
    },
    interceptor::registry::Registry,
    peer_connection::{
        RTCPeerConnection, configuration::RTCConfiguration,
        peer_connection_state::RTCPeerConnectionState,
        sdp::session_description::RTCSessionDescription,
    },
    rtp_transceiver::rtp_codec::{RTCRtpCodecCapability, RTPCodecType},
    track::track_local::{TrackLocal, track_local_static_sample::TrackLocalStaticSample},
};
type Socket =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;
type Writer = futures_util::stream::SplitSink<Socket, Message>;

/// Owns peer, codecs and all transport workers. Clients own their event receivers.
pub struct Session {
    peer: Arc<RTCPeerConnection>,
    track: Arc<TrackLocalStaticSample>,
    encoder: Mutex<opus::Encoder>,
    writer: Mutex<Option<Writer>>,
    events: StdMutex<Option<mpsc::Sender<Event>>>,
    audio: StdMutex<Option<mpsc::Sender<Event>>>,
    pub(crate) epoch: AtomicU64,
    cancel: CancellationToken,
    workers: StdMutex<Vec<JoinHandle<()>>>,
    closing: AtomicBool,
    joined: AtomicBool,
    joined_notify: Notify,
    finalized: Notify,
    finalized_seen: AtomicBool,
    ready: watch::Sender<(bool, bool, Option<String>)>,
}
impl Session {
    pub async fn connect(
        auth: Arc<dyn TokenSource>,
        config: Config,
    ) -> Result<(Arc<Self>, mpsc::Receiver<Event>, mpsc::Receiver<Event>), Error> {
        Self::connect_cancellable(auth, config, &CancellationToken::new()).await
    }
    pub(crate) async fn connect_cancellable(
        auth: Arc<dyn TokenSource>,
        config: Config,
        cancel: &CancellationToken,
    ) -> Result<(Arc<Self>, mpsc::Receiver<Event>, mpsc::Receiver<Event>), Error> {
        config.validate()?;
        let (session, events, audio) = Self::create().await?;
        let result = tokio::select! {
            () = cancel.cancelled() => Ok(Err("realtime startup cancelled".into())),
            result = tokio::time::timeout(Duration::from_secs(30), session.negotiate(auth, config)) => result,
        };
        match result {
            Ok(Ok(())) => Ok((session, events, audio)),
            other => {
                let _ = session.close().await;
                match other {
                    Ok(Err(error)) => Err(error),
                    _ => Err("realtime startup timed out; try again".into()),
                }
            }
        }
    }
    async fn create() -> Result<(Arc<Self>, mpsc::Receiver<Event>, mpsc::Receiver<Event>), Error> {
        let mut media = MediaEngine::default();
        media.register_default_codecs()?;
        let registry = register_default_interceptors(Registry::new(), &mut media)?;
        let api = APIBuilder::new()
            .with_media_engine(media)
            .with_interceptor_registry(registry)
            .build();
        let peer = Arc::new(api.new_peer_connection(RTCConfiguration::default()).await?);
        let track = Arc::new(TrackLocalStaticSample::new(
            RTCRtpCodecCapability {
                mime_type: MIME_TYPE_OPUS.into(),
                clock_rate: 48000,
                channels: 2,
                sdp_fmtp_line: "minptime=10;useinbandfec=1".into(),
                ..RTCRtpCodecCapability::default()
            },
            "audio".into(),
            "ev".into(),
        ));
        let sender = peer
            .add_track(track.clone() as Arc<dyn TrackLocal + Send + Sync>)
            .await?;
        let mut encoder = opus::Encoder::new(24000, opus::Channels::Mono, opus::Application::Voip)?;
        encoder.set_inband_fec(true)?;
        encoder.set_packet_loss_perc(5)?;
        let (events, event_rx) = mpsc::channel(128);
        let (audio, audio_rx) = mpsc::channel(16);
        let (ready, _) = watch::channel((false, false, None));
        let session = Arc::new(Self {
            peer,
            track,
            encoder: Mutex::new(encoder),
            writer: Mutex::new(None),
            events: StdMutex::new(Some(events)),
            audio: StdMutex::new(Some(audio)),
            epoch: AtomicU64::new(0),
            cancel: CancellationToken::new(),
            workers: StdMutex::new(Vec::new()),
            closing: AtomicBool::new(false),
            joined: AtomicBool::new(false),
            joined_notify: Notify::new(),
            finalized: Notify::new(),
            finalized_seen: AtomicBool::new(false),
            ready,
        });
        let cancel = session.cancel.clone();
        session.worker(async move{let mut buffer=[0;1500];loop{tokio::select!{()=cancel.cancelled()=>break,result=sender.read(&mut buffer)=>if result.is_err(){break;}}}});
        let weak = Arc::downgrade(&session);
        session
            .peer
            .on_peer_connection_state_change(Box::new(move |state| {
                let weak = weak.clone();
                Box::pin(async move {
                    if let Some(session) = weak.upgrade() {
                        match state {
                            RTCPeerConnectionState::Connected => {
                                session.ready.send_modify(|state| state.0 = true);
                            }
                            RTCPeerConnectionState::Failed => {
                                session.fail("realtime WebRTC connection failed").await;
                            }
                            _ => {}
                        }
                    }
                })
            }));
        let weak = Arc::downgrade(&session);
        session.peer.on_track(Box::new(move |track, _, _| {
            let weak = weak.clone();
            Box::pin(async move {
                if track.kind() == RTPCodecType::Audio
                    && let Some(session) = weak.upgrade()
                {
                    let weak = Arc::downgrade(&session);
                    session.worker(async move {
                        super::media::decode_track(weak, track).await;
                    });
                }
            })
        }));
        session.peer.create_data_channel("oai-events", None).await?;
        Ok((session, event_rx, audio_rx))
    }
    fn worker(&self, future: impl std::future::Future<Output = ()> + Send + 'static) {
        let mut workers = self.workers.lock().expect("voice workers mutex");
        if !self.closing.load(Ordering::Acquire) && !self.cancel.is_cancelled() {
            workers.push(tokio::spawn(future));
        }
    }
    async fn negotiate(
        self: &Arc<Self>,
        auth: Arc<dyn TokenSource>,
        config: Config,
    ) -> Result<(), Error> {
        let offer = self.peer.create_offer(None).await?;
        let mut gathered = self.peer.gathering_complete_promise().await;
        self.peer.set_local_description(offer).await?;
        gathered.recv().await;
        let offer = self
            .peer
            .local_description()
            .await
            .ok_or("realtime local offer is unavailable")?
            .sdp;
        let (answer, id) = create_call(auth.clone(), &offer, &config).await?;
        self.peer
            .set_remote_description(RTCSessionDescription::answer(answer)?)
            .await?;
        let credentials = credentials(auth, false).await?;
        let endpoint = match &config.sideband_url {
            Some(base) => format!("{}/{id}", base.trim_end_matches('/')),
            None => format!("wss://api.openai.com/v1/live/{id}"),
        };
        let mut request = endpoint.into_client_request()?;
        for (name, value) in headers(&credentials, &config.user_agent) {
            request.headers_mut().insert(
                name,
                HeaderValue::from_str(&value).map_err(|_| "invalid realtime credentials")?,
            );
        }
        let ws_config = WebSocketConfig::default()
            .max_message_size(Some(1 << 20))
            .max_frame_size(Some(1 << 20));
        let socket = dial_sideband(request, ws_config).await?;
        let (writer, reader) = socket.split();
        *self.writer.lock().await = Some(writer);
        let weak = Arc::downgrade(self);
        self.worker(async move {
            read_sideband(weak, reader).await;
        });
        let mut ready = self.ready.subscribe();
        loop {
            let state = ready.borrow().clone();
            if let Some(error) = state.2 {
                return Err(error.into());
            }
            if state.0 && state.1 {
                return Ok(());
            }
            ready
                .changed()
                .await
                .map_err(|_| "realtime closed during startup")?;
        }
    }
    pub fn audio_epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }
    pub(crate) fn advance_audio_epoch(&self) -> u64 {
        self.epoch.fetch_add(1, Ordering::AcqRel) + 1
    }
    pub(crate) fn cancellation(&self) -> CancellationToken {
        self.cancel.clone()
    }
    pub(crate) async fn emit_audio(&self, audio: Vec<u8>, epoch: u64) {
        if epoch != self.audio_epoch() || self.cancel.is_cancelled() {
            return;
        }
        let sender = self
            .audio
            .lock()
            .expect("voice audio channel mutex")
            .clone();
        if let Some(sender) = sender {
            tokio::select! {()=self.cancel.cancelled()=>{},_=sender.send(Event{kind:"output_audio".into(),audio,audio_epoch:epoch,..Event::default()})=>{}}
        }
    }
    pub(crate) async fn fail(&self, message: &str) {
        self.ready
            .send_modify(|state| state.2 = Some(message.into()));
        self.emit(Event {
            kind: "transport.closed".into(),
            text: message.into(),
            ..Event::default()
        })
        .await;
    }
    async fn emit(&self, event: Event) {
        if self.cancel.is_cancelled() {
            return;
        }
        let sender = self
            .events
            .lock()
            .expect("voice event channel mutex")
            .clone();
        if let Some(sender) = sender {
            tokio::select! {()=self.cancel.cancelled()=>{},_=sender.send(event)=>{}}
        }
    }
    pub async fn send_audio(&self, pcm: &[u8]) -> Result<(), Error> {
        if pcm.len() != 960 {
            return Err("realtime audio requires 960 bytes of PCM16 mono at 24 kHz".into());
        }
        if self.closing.load(Ordering::Acquire) {
            return Err("realtime session is closed".into());
        }
        let samples = pcm
            .as_chunks::<2>()
            .0
            .iter()
            .map(|v| i16::from_le_bytes(*v))
            .collect::<Vec<_>>();
        let mut encoder = self.encoder.lock().await;
        let packet = encoder.encode_vec(&samples, 4000)?;
        let sample = webrtc::media::Sample {
            data: Bytes::from(packet),
            duration: Duration::from_millis(20),
            ..webrtc::media::Sample::default()
        };
        tokio::select! { ()=self.cancel.cancelled()=>Err("realtime session is closed".into()), result=self.track.write_sample(&sample)=>result.map_err(Into::into) }
    }
    pub async fn append_guidance(&self, text: &str, prompt: bool) -> Result<(), Error> {
        self.append(text, if prompt { "speakable" } else { "commentary" }, None)
            .await
    }
    pub async fn append_delegation(&self, id: &str, text: &str) -> Result<(), Error> {
        if id.is_empty() {
            return Err("realtime delegation ID is required".into());
        }
        self.append(text, "speakable", Some(id)).await
    }
    async fn append(&self, text: &str, channel: &str, id: Option<&str>) -> Result<(), Error> {
        validate_message(text)?;
        if self.closing.load(Ordering::Acquire) {
            return Err("realtime session is closed".into());
        }
        let operation = async {
            let mut writer = self.writer.lock().await;
            let writer = writer.as_mut().ok_or("realtime session is closed")?;
            for chunk in chunks(text, 500) {
                let mut value = json!({"type":if id.is_some(){"delegation.context.append"}else{"session.context.append"},"channel":channel,"content":[{"type":"input_text","text":chunk}]});
                if let Some(id) = id {
                    value["delegation_item_id"] = id.into();
                }
                writer
                    .send(Message::Text(value.to_string().into()))
                    .await
                    .map_err(|_| "realtime sideband write failed")?;
            }
            Ok::<(), Error>(())
        };
        self.bound_write(operation, Duration::from_secs(2)).await
    }
    pub async fn append_advisory(&self, text: &str) -> Result<(), Error> {
        validate_message(text)?;
        if text.len() > 500 {
            return Err("realtime advisory exceeds 500 bytes".into());
        }
        if self.closing.load(Ordering::Acquire) {
            return Err("realtime session is closed".into());
        }
        let mut guard = self
            .writer
            .try_lock()
            .map_err(|_| "realtime advisory writer is busy")?;
        let writer = guard.as_mut().ok_or("realtime session is closed")?;
        self.bound_write(async{writer.send(Message::Text(json!({"type":"session.context.append","channel":"commentary","content":[{"type":"input_text","text":text}]}).to_string().into())).await.map_err(|_|"realtime sideband write failed".into())},Duration::from_millis(250)).await
    }
    async fn bound_write(
        &self,
        future: impl std::future::Future<Output = Result<(), Error>>,
        limit: Duration,
    ) -> Result<(), Error> {
        tokio::select! {()=self.cancel.cancelled()=>Err("realtime session is closed".into()),result=tokio::time::timeout(limit,future)=>if let Ok(result) = result { result } else {self.cancel.cancel();Err("realtime sideband write timed out; voice closed".into())}}
    }
    pub async fn close(self: &Arc<Self>) -> Result<(), Error> {
        if !self.closing.swap(true, Ordering::AcqRel) {
            let session = self.clone();
            tokio::spawn(async move {
                session.cleanup().await;
            });
        }
        let waiting = async {
            loop {
                let changed = self.joined_notify.notified();
                if self.joined.load(Ordering::Acquire) {
                    return;
                }
                changed.await;
            }
        };
        tokio::time::timeout(Duration::from_secs(2), waiting)
            .await
            .map_err(|_| "realtime cleanup is still joining workers")?;
        Ok(())
    }
    async fn cleanup(&self) {
        if let Ok(mut guard) = self.writer.try_lock()
            && let Some(writer) = guard.as_mut()
        {
            let _ = tokio::time::timeout(Duration::from_secs(1), async {
                writer
                    .send(Message::Text(
                        json!({"type":"session.close"}).to_string().into(),
                    ))
                    .await?;
                if !self.finalized_seen.load(Ordering::Acquire) {
                    self.finalized.notified().await;
                }
                Ok::<(), tokio_tungstenite::tungstenite::Error>(())
            })
            .await;
        }
        self.cancel.cancel();
        let _ = self.peer.close().await;
        self.writer.lock().await.take();
        let workers = std::mem::take(&mut *self.workers.lock().expect("voice workers mutex"));
        for mut worker in workers {
            if tokio::time::timeout(Duration::from_secs(1), &mut worker)
                .await
                .is_err()
            {
                worker.abort();
                let _ = worker.await;
            }
        }
        self.events
            .lock()
            .expect("voice event channel mutex")
            .take();
        self.audio.lock().expect("voice audio channel mutex").take();
        self.joined.store(true, Ordering::Release);
        self.joined_notify.notify_waiters();
    }
}
impl Drop for Session {
    fn drop(&mut self) {
        self.cancel.cancel();
        let peer = self.peer.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let _ = peer.close().await;
            });
        }
    }
}
fn chunks(mut text: &str, size: usize) -> Vec<&str> {
    let mut values = Vec::new();
    while !text.is_empty() {
        let end = text.floor_char_boundary(size);
        values.push(&text[..end]);
        text = &text[end..];
    }
    values
}
pub(crate) async fn credentials(
    auth: Arc<dyn TokenSource>,
    force: bool,
) -> Result<super::Credentials, Error> {
    struct Cancel(std::sync::Arc<AtomicBool>);
    impl Drop for Cancel {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }
    let cancel = std::sync::Arc::new(AtomicBool::new(false));
    let _guard = Cancel(cancel.clone());
    tokio::task::spawn_blocking(move || auth.credentials_cancellable(force, &cancel))
        .await
        .map_err(|_| "realtime credential worker failed")?
}
fn headers(credentials: &super::Credentials, agent: &str) -> Vec<(&'static str, String)> {
    vec![
        ("Authorization", format!("Bearer {}", credentials.token)),
        ("ChatGPT-Account-ID", credentials.account_id.clone()),
        ("openai-alpha", "quicksilver=v2".into()),
        ("originator", "ev".into()),
        ("User-Agent", agent.into()),
        ("x-oai-attestation", r#"{"v":1,"s":1}"#.into()),
    ]
}
async fn create_call(
    auth: Arc<dyn TokenSource>,
    offer: &str,
    config: &Config,
) -> Result<(String, String), Error> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?;
    let body = call_request(offer, config)?;
    for attempt in 0..2 {
        let credentials = credentials(auth.clone(), attempt > 0).await?;
        let mut request = client
            .post(format!(
                "{}/realtime/calls?intent=quicksilver&architecture=avas",
                config.base_url.trim_end_matches('/')
            ))
            .json(&body);
        for (name, value) in headers(&credentials, &config.user_agent) {
            request = request.header(name, value);
        }
        let mut response = request
            .send()
            .await
            .map_err(|_| "realtime call could not connect; check the network and try again")?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED && attempt == 0 {
            continue;
        }
        if !response.status().is_success() {
            return Err(
                format!("realtime call failed: HTTP {}", response.status().as_u16()).into(),
            );
        }
        let id = call_id(
            response
                .headers()
                .get("Location")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default(),
        )?;
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await? {
            if bytes.len() + chunk.len() > 1 << 20 {
                return Err("realtime answer exceeds size limit".into());
            }
            bytes.extend_from_slice(&chunk);
        }
        return Ok((String::from_utf8(bytes)?, id));
    }
    Err("realtime unauthorized after credential refresh".into())
}
async fn dial_sideband(
    request: tokio_tungstenite::tungstenite::http::Request<()>,
    config: WebSocketConfig,
) -> Result<Socket, Error> {
    for attempt in 0..4 {
        match connect_async_with_config(request.clone(), Some(config), false).await {
            Ok((socket, _)) => return Ok(socket),
            Err(tokio_tungstenite::tungstenite::Error::Http(response))
                if (300..500).contains(&response.status().as_u16()) =>
            {
                return Err(format!(
                    "realtime sideband rejected: HTTP {}",
                    response.status().as_u16()
                )
                .into());
            }
            Err(_) if attempt < 3 => {
                tokio::time::sleep(Duration::from_millis(100 << attempt)).await;
            }
            Err(_) => {
                return Err(
                    "realtime sideband could not connect; check the network and try again".into(),
                );
            }
        }
    }
    unreachable!("bounded sideband attempts return or fail")
}
async fn read_sideband(weak: Weak<Session>, mut reader: futures_util::stream::SplitStream<Socket>) {
    let Some(session) = weak.upgrade() else {
        return;
    };
    let cancel = session.cancel.clone();
    drop(session);
    loop {
        let message = tokio::select! {()=cancel.cancelled()=>return,message=reader.next()=>message};
        let Some(session) = weak.upgrade() else {
            return;
        };
        let raw = match message {
            Some(Ok(Message::Text(text))) => text,
            Some(Ok(Message::Ping(_) | Message::Pong(_))) => continue,
            _ => {
                session.fail("realtime sideband closed").await;
                return;
            }
        };
        let Ok(mut event) = parse_event(raw.as_bytes()) else {
            continue;
        };
        match event.kind.as_str() {
            "session.started" | "session.updated" => {
                session.ready.send_modify(|state| state.1 = true);
            }
            "session.closed" => {
                session.finalized_seen.store(true, Ordering::Release);
                session.finalized.notify_waiters();
                session.fail(&event.text).await;
                return;
            }
            "input_audio_buffer.speech_started" => {
                event.audio_epoch = session.advance_audio_epoch();
            }
            "error" => session
                .ready
                .send_modify(|state| state.2 = Some(event.text.clone())),
            _ => {}
        }
        if !event.role.is_empty()
            || matches!(
                event.kind.as_str(),
                "delegation.created"
                    | "error"
                    | "input_audio_buffer.speech_started"
                    | "input_audio_buffer.speech_stopped"
                    | "response.created"
            )
        {
            session.emit(event).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        Router,
        http::{StatusCode, header},
        response::IntoResponse,
        routing::post,
    };
    use tokio::net::TcpListener;
    async fn fixture_peer() -> Arc<RTCPeerConnection> {
        let mut media = MediaEngine::default();
        media.register_default_codecs().unwrap();
        let registry = register_default_interceptors(Registry::new(), &mut media).unwrap();
        Arc::new(
            APIBuilder::new()
                .with_media_engine(media)
                .with_interceptor_registry(registry)
                .build()
                .new_peer_connection(RTCConfiguration::default())
                .await
                .unwrap(),
        )
    }
    #[tokio::test]
    #[allow(clippy::too_many_lines)] // one real peer fixture checks media and sideband shutdown together.
    async fn real_loopback_peer_exchanges_opus_and_sideband_and_joins() {
        let peer = fixture_peer().await;
        let track = Arc::new(TrackLocalStaticSample::new(
            RTCRtpCodecCapability {
                mime_type: MIME_TYPE_OPUS.into(),
                clock_rate: 48000,
                channels: 2,
                sdp_fmtp_line: "minptime=10;useinbandfec=1".into(),
                ..RTCRtpCodecCapability::default()
            },
            "reply".into(),
            "fixture".into(),
        ));
        peer.add_track(track.clone() as Arc<dyn TrackLocal + Send + Sync>)
            .await
            .unwrap();
        let (received_tx, mut received_rx) = mpsc::channel(1);
        peer.on_track(Box::new(move |track, _, _| {
            let received = received_tx.clone();
            Box::pin(async move {
                if let Ok((packet, _)) = track.read_rtp().await {
                    let mut decoder = opus::Decoder::new(24000, opus::Channels::Mono).unwrap();
                    let mut pcm = [0_i16; 2880];
                    let samples = decoder.decode(&packet.payload, &mut pcm, false).unwrap();
                    let _ = received.send(samples).await;
                }
            })
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let server_peer = peer.clone();
        let router = Router::new().route(
            "/realtime/calls",
            post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                let peer = server_peer.clone();
                async move {
                    assert_eq!(body["session"]["model"], "gpt-live-1.1-codex");
                    assert_eq!(body["session"]["audio"]["output"]["voice"], "cove");
                    assert_eq!(
                        body["session"]["delegation"],
                        json!({"type":"client","ack_filler":false})
                    );
                    peer.set_remote_description(
                        RTCSessionDescription::offer(body["sdp"].as_str().unwrap().into()).unwrap(),
                    )
                    .await
                    .unwrap();
                    let answer = peer.create_answer(None).await.unwrap();
                    let mut gathered = peer.gathering_complete_promise().await;
                    peer.set_local_description(answer).await.unwrap();
                    gathered.recv().await;
                    (
                        StatusCode::OK,
                        [(header::LOCATION, "/v1/live/rtc_test")],
                        peer.local_description().await.unwrap().sdp,
                    )
                        .into_response()
                }
            }),
        );
        let http = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let sideband = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let sideband_url = format!("ws://{}", sideband.local_addr().unwrap());
        let (appended_tx, mut appended_rx) = mpsc::channel(8);
        let control = tokio::spawn(async move {
            let (stream, _) = sideband.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            socket
                .send(Message::Text(
                    json!({"type":"session.started"}).to_string().into(),
                ))
                .await
                .unwrap();
            while let Some(Ok(Message::Text(text))) = socket.next().await {
                let value: serde_json::Value = serde_json::from_str(&text).unwrap();
                if value["type"] == "session.close" {
                    socket
                        .send(Message::Text(
                            json!({"type":"session.closed","reason":"done"})
                                .to_string()
                                .into(),
                        ))
                        .await
                        .unwrap();
                    return;
                }
                appended_tx.send(value).await.unwrap();
            }
        });
        let auth = Arc::new(super::super::Credentials {
            token: "fixture-token".into(),
            account_id: "fixture-account".into(),
        });
        let config = Config {
            base_url,
            sideband_url: Some(sideband_url),
            voice: "cove".into(),
            ..Config::default()
        };
        let (session, mut events, mut audio) =
            tokio::time::timeout(Duration::from_secs(10), Session::connect(auth, config))
                .await
                .expect("loopback connection timeout")
                .unwrap();
        session.send_audio(&vec![0; 960]).await.unwrap();
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(2), received_rx.recv())
                .await
                .unwrap(),
            Some(480)
        );
        let mut encoder =
            opus::Encoder::new(24000, opus::Channels::Mono, opus::Application::Voip).unwrap();
        for _ in 0..4 {
            let packet = encoder.encode_vec(&[100; 480], 4000).unwrap();
            track
                .write_sample(&webrtc::media::Sample {
                    data: Bytes::from(packet),
                    duration: Duration::from_millis(20),
                    ..webrtc::media::Sample::default()
                })
                .await
                .unwrap();
        }
        let frame = tokio::time::timeout(Duration::from_secs(2), audio.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(frame.audio.len(), 960);
        session
            .append_delegation("d", &"世界".repeat(100))
            .await
            .unwrap();
        let first = appended_rx.recv().await.unwrap();
        let second = appended_rx.recv().await.unwrap();
        assert_eq!(first["type"], "delegation.context.append");
        assert_eq!(second["delegation_item_id"], "d");
        session.close().await.unwrap();
        tokio::time::timeout(Duration::from_millis(100), async {
            while audio.recv().await.is_some() {}
            while events.recv().await.is_some() {}
        })
        .await
        .expect("owned receivers must close after workers join");
        assert!(session.joined.load(Ordering::Acquire));
        control.await.unwrap();
        peer.close().await.unwrap();
        http.abort();
        let _ = http.await;
    }
    #[test]
    fn chunks_keep_unicode_boundaries() {
        let text = "世界".repeat(500);
        let chunks = chunks(&text, 500);
        assert!(chunks.iter().all(|chunk| chunk.len() <= 500));
        assert_eq!(chunks.concat(), text);
    }
}

#[cfg(test)]
mod startup_fault_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    struct Auth(StdMutex<Vec<bool>>);
    impl TokenSource for Auth {
        fn credentials(&self, force: bool) -> Result<super::super::Credentials, Error> {
            self.0.lock().unwrap().push(force);
            Ok(super::super::Credentials {
                token: "fixture-token".into(),
                account_id: "fixture-account".into(),
            })
        }
    }
    #[tokio::test]
    async fn call_refreshes_exactly_once_on_unauthorized_and_never_follows_redirects() {
        use axum::{
            Router,
            http::{StatusCode, header},
            response::IntoResponse,
            routing::post,
        };
        for statuses in [vec![401, 200], vec![401, 401], vec![302]] {
            let count = Arc::new(AtomicUsize::new(0));
            let calls = count.clone();
            let expected = statuses.clone();
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base_url = format!("http://{}", listener.local_addr().unwrap());
            let router = Router::new().route(
                "/realtime/calls",
                post(move || {
                    let status = statuses[calls.fetch_add(1, Ordering::AcqRel)];
                    async move {
                        (
                            StatusCode::from_u16(status).unwrap(),
                            [(header::LOCATION, "/v1/live/rtc_test")],
                            "fixture answer",
                        )
                            .into_response()
                    }
                }),
            );
            let server = tokio::spawn(async move {
                axum::serve(listener, router).await.unwrap();
            });
            let auth = Arc::new(Auth(StdMutex::new(Vec::new())));
            let result = create_call(
                auth.clone(),
                "offer",
                &Config {
                    base_url,
                    ..Config::default()
                },
            )
            .await;
            assert_eq!(count.load(Ordering::Acquire), expected.len());
            assert_eq!(
                *auth.0.lock().unwrap(),
                if expected[0] == 401 {
                    vec![false, true]
                } else {
                    vec![false]
                }
            );
            if expected.last() == Some(&200) {
                assert_eq!(
                    result.unwrap(),
                    ("fixture answer".into(), "rtc_test".into())
                );
            } else {
                assert!(
                    result
                        .err()
                        .unwrap()
                        .to_string()
                        .contains(&format!("HTTP {}", expected.last().unwrap()))
                );
            }
            server.abort();
            let _ = server.await;
        }
    }
    #[tokio::test]
    async fn sideband_retries_temporary_startup_failure_but_not_auth_rejection() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        for first in [503, 401] {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let endpoint = format!("ws://{}/rtc_test", listener.local_addr().unwrap());
            let server = tokio::spawn(async move {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut head = Vec::new();
                while !head.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    stream.read_exact(&mut byte).await.unwrap();
                    head.push(byte[0]);
                }
                stream.write_all(format!("HTTP/1.1 {first} Rejected\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes()).await.unwrap();
                drop(stream);
                if first == 503 {
                    let (stream, _) = listener.accept().await.unwrap();
                    let _socket = tokio_tungstenite::accept_async(stream).await.unwrap();
                }
            });
            let result = dial_sideband(
                endpoint.into_client_request().unwrap(),
                WebSocketConfig::default(),
            )
            .await;
            if first == 503 {
                assert!(result.is_ok());
            } else {
                assert!(result.err().unwrap().to_string().contains("HTTP 401"));
            }
            server.await.unwrap();
        }
    }
}
