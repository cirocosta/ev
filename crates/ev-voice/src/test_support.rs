//! A real loopback subscription call, without devices or production credentials.
use crate::realtime::{Config, Credentials};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};
use tokio::{net::TcpListener, sync::mpsc};
use tokio_tungstenite::tungstenite::Message;
use webrtc::{
    api::{
        APIBuilder, interceptor_registry::register_default_interceptors, media_engine::MediaEngine,
    },
    interceptor::registry::Registry,
    peer_connection::{
        RTCPeerConnection, configuration::RTCConfiguration,
        sdp::session_description::RTCSessionDescription,
    },
    rtp_transceiver::rtp_codec::RTCRtpCodecCapability,
    track::track_local::{TrackLocal, track_local_static_sample::TrackLocalStaticSample},
};

pub struct Transport {
    pub config: Config,
    pub auth: Arc<Credentials>,
    pub events: mpsc::Sender<Value>,
    pub writes: mpsc::Receiver<Value>,
    pub captured: mpsc::Receiver<Vec<u8>>,
    pub negotiations: Arc<AtomicUsize>,
    pub closed: Arc<tokio::sync::Notify>,
    track: Arc<TrackLocalStaticSample>,
    peer: Arc<RTCPeerConnection>,
    http: tokio::task::JoinHandle<()>,
    sideband: tokio::task::JoinHandle<()>,
}
impl Transport {
    pub async fn start() -> Self {
        Self::with_final_events(Vec::new()).await
    }
    #[allow(clippy::too_many_lines)] // the loopback HTTP, RTP and sideband share one fixture lifetime.
    pub async fn with_final_events(final_events: Vec<Value>) -> Self {
        use axum::{
            Router,
            http::{StatusCode, header},
            response::IntoResponse,
            routing::post,
        };
        let mut media = MediaEngine::default();
        media.register_default_codecs().unwrap();
        let registry = register_default_interceptors(Registry::new(), &mut media).unwrap();
        let peer = Arc::new(
            APIBuilder::new()
                .with_media_engine(media)
                .with_interceptor_registry(registry)
                .build()
                .new_peer_connection(RTCConfiguration::default())
                .await
                .unwrap(),
        );
        let track = Arc::new(TrackLocalStaticSample::new(
            RTCRtpCodecCapability {
                mime_type: "audio/opus".into(),
                clock_rate: 48000,
                channels: 2,
                sdp_fmtp_line: "minptime=10;useinbandfec=1".into(),
                ..Default::default()
            },
            "reply".into(),
            "fixture".into(),
        ));
        peer.add_track(track.clone() as Arc<dyn TrackLocal + Send + Sync>)
            .await
            .unwrap();
        let (capture, captured) = mpsc::channel(8);
        peer.on_track(Box::new(move |track, _, _| {
            let capture = capture.clone();
            Box::pin(async move {
                while let Ok((packet, _)) = track.read_rtp().await {
                    if matches!(
                        capture.try_send(packet.payload.to_vec()),
                        Err(mpsc::error::TrySendError::Closed(_))
                    ) {
                        break;
                    }
                }
            })
        }));
        let negotiations = Arc::new(AtomicUsize::new(0));
        let attempts = negotiations.clone();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base_url = format!("http://{}", listener.local_addr().unwrap());
        let answer_peer = peer.clone();
        let router = Router::new().route(
            "/realtime/calls",
            post(move |axum::Json(body): axum::Json<Value>| {
                attempts.fetch_add(1, Ordering::Relaxed);
                let peer = answer_peer.clone();
                async move {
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
                        [(header::LOCATION, "/v1/live/rtc_fixture")],
                        peer.local_description().await.unwrap().sdp,
                    )
                        .into_response()
                }
            }),
        );
        let http = tokio::spawn(async move {
            axum::serve(listener, router).await.unwrap();
        });
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let sideband_url = format!("ws://{}", listener.local_addr().unwrap());
        let (events, mut event_rx) = mpsc::channel::<Value>(128);
        let (writes_tx, writes) = mpsc::channel::<Value>(128);
        let closed = Arc::new(tokio::sync::Notify::new());
        let closing = closed.clone();
        let sideband = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let mut socket = tokio_tungstenite::accept_async(stream).await.unwrap();
            socket
                .send(Message::Text(
                    json!({"type":"session.started"}).to_string().into(),
                ))
                .await
                .unwrap();
            loop {
                tokio::select! {
                    event=event_rx.recv()=>{let Some(event)=event else{return;};if socket.send(Message::Text(event.to_string().into())).await.is_err(){return;}},
                    message=socket.next()=>{let Some(Ok(Message::Text(text)))=message else{return;};let value:Value=serde_json::from_str(&text).unwrap();if value["type"]=="session.close"{closing.notify_one();for event in &final_events {socket.send(Message::Text(event.to_string().into())).await.unwrap();}let _=socket.send(Message::Text(json!({"type":"session.closed","reason":"fixture done"}).to_string().into())).await;return;}else if writes_tx.send(value).await.is_err(){return;}}
                }
            }
        });
        Self {
            config: Config {
                base_url,
                sideband_url: Some(sideband_url),
                ..Config::default()
            },
            auth: Arc::new(Credentials {
                token: "fixture-token".into(),
                account_id: "fixture-account".into(),
            }),
            events,
            writes,
            captured,
            negotiations,
            closed,
            track,
            peer,
            http,
            sideband,
        }
    }
    /// Feed known Opus packets as the provider. The bridge must decode them.
    pub async fn play(&self, payload: &[u8]) {
        self.track
            .write_sample(&webrtc::media::Sample {
                data: bytes::Bytes::copy_from_slice(payload),
                duration: Duration::from_millis(20),
                ..Default::default()
            })
            .await
            .unwrap();
    }
    pub async fn close(self) {
        let _ = self.peer.close().await;
        self.http.abort();
        self.sideband.abort();
        let _ = self.http.await;
        let _ = self.sideband.await;
    }
}
