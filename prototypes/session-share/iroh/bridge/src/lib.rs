//! Local proof of the guest Iroh → same-origin HTTP boundary.
//! It takes an opt-in invitation at startup and never accepts an EV owner token.
//! No public listener, general proxy, invite persistence, or hosted TLS here.
use std::convert::Infallible;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, RawQuery, Request as HttpRequest, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::{Router, routing::get};
use ev_iroh_spike::{Guest, GuestStream, Invite, ReplyStatus, Request as ShareRequest};
use futures_util::stream;
use tokio::net::TcpListener;

const PREFIX: &str = "/share/v1/sessions/demo";
const WAIT: Duration = Duration::from_secs(4);
const CSP: &str = "default-src 'self'; object-src 'none'; base-uri 'none'; frame-ancestors 'none'";

struct Bridge {
    guest: Guest,
    invite: Invite,
    authority: String,
    dist: Option<PathBuf>,
}

pub struct LocalGateway {
    pub addr: SocketAddr,
    shutdown: tokio::sync::oneshot::Sender<()>,
}

impl LocalGateway {
    pub async fn spawn(
        guest: Guest,
        invite: Invite,
        dist: Option<PathBuf>,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let state = Arc::new(Bridge {
            guest,
            invite,
            authority: addr.to_string(),
            dist,
        });
        let app = Router::new()
            .route("/", get(index))
            .route("/assets/{name}", get(asset))
            .route(&format!("{PREFIX}/snapshot"), get(snapshot))
            .route(&format!("{PREFIX}/events"), get(events))
            .route(&format!("{PREFIX}/history"), get(history))
            .layer(middleware::from_fn_with_state(state.clone(), local_only))
            .with_state(state);
        let (shutdown, done) = tokio::sync::oneshot::channel();
        tokio::spawn(async move {
            // Running stream tasks normally close when the host closes.
            // Dropping this handle also shuts down admission.
            let _ = axum::serve(listener, app)
                .with_graceful_shutdown(async {
                    let _ = done.await;
                })
                .await;
        });
        Ok(Self { addr, shutdown })
    }

    pub fn stop(self) {
        let _ = self.shutdown.send(());
    }
}

async fn local_only(State(bridge): State<Arc<Bridge>>, req: HttpRequest, next: Next) -> Response {
    if req
        .headers()
        .get(header::HOST)
        .and_then(|x| x.to_str().ok())
        != Some(bridge.authority.as_str())
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let mut response = next.run(req).await;
    let h = response.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        header::HeaderValue::from_static(CSP),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        header::HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        header::HeaderValue::from_static("no-referrer"),
    );
    h.entry(header::CACHE_CONTROL)
        .or_insert(header::HeaderValue::from_static("no-store"));
    response
}

async fn index(State(bridge): State<Arc<Bridge>>) -> Response {
    static_asset(&bridge, "index.html", "text/html; charset=utf-8").await
}

async fn asset(State(bridge): State<Arc<Bridge>>, Path(name): Path<String>) -> Response {
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let mime = match ext {
        "js" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "ttf" => "font/ttf",
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    if stem.is_empty() || stem.len() > 120 || !stem.bytes().all(safe_byte) {
        return StatusCode::NOT_FOUND.into_response();
    }
    static_asset(&bridge, &format!("assets/{name}"), mime).await
}

async fn static_asset(bridge: &Bridge, path: &str, mime: &'static str) -> Response {
    let Some(dist) = &bridge.dist else {
        return StatusCode::NOT_FOUND.into_response();
    };
    match tokio::fs::read(dist.join(path)).await {
        Ok(bytes) => ([(header::CONTENT_TYPE, mime)], bytes).into_response(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

fn safe_byte(v: u8) -> bool {
    v.is_ascii_alphanumeric() || matches!(v, b'_' | b'-')
}

fn safe_token(s: &str, generation: bool) -> bool {
    !s.is_empty()
        && s.len() <= if generation { 96 } else { 256 }
        && (!generation || s.as_bytes()[0].is_ascii_alphanumeric())
        && s.bytes().all(safe_byte)
}

fn sequence(s: &str) -> Option<u64> {
    if s.is_empty()
        || s.len() > 20
        || (s.len() > 1 && s.starts_with('0'))
        || !s.bytes().all(|x| x.is_ascii_digit())
    {
        return None;
    }
    s.parse().ok()
}

fn fields<'a, const N: usize>(query: &'a str, names: [&str; N]) -> Option<[&'a str; N]> {
    // All three field types use URL-safe ASCII; no percent-decoding or
    //  interpretation is needed for the canonical Fetch adapter.
    if query.len() > 512 {
        return None;
    }
    let mut values = [""; N];
    for pair in query.split('&') {
        let (key, value) = pair.split_once('=')?;
        let i = names.iter().position(|&name| name == key)?;
        if value.is_empty() || !values[i].is_empty() {
            return None;
        }
        values[i] = value;
    }
    values.iter().all(|v| !v.is_empty()).then_some(values)
}

async fn connect(bridge: &Bridge, request: ShareRequest) -> Result<GuestStream, StatusCode> {
    let stream = tokio::time::timeout(WAIT, bridge.guest.request(&bridge.invite, request))
        .await
        .map_err(|_| StatusCode::GATEWAY_TIMEOUT)?
        .map_err(|_| StatusCode::BAD_GATEWAY)?;
    if matches!(stream.status, ReplyStatus::Resnapshot) {
        return Err(StatusCode::CONFLICT);
    }
    if !matches!(stream.status, ReplyStatus::Ok) {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(stream)
}

fn error(status: StatusCode) -> Response {
    match status {
        StatusCode::CONFLICT => (
            status,
            [(header::CONTENT_TYPE, "application/json")],
            r#"{"error":"resnapshot"}"#,
        )
            .into_response(),
        _ => status.into_response(),
    }
}

async fn one(bridge: &Bridge, request: ShareRequest) -> Response {
    let mut stream = match connect(bridge, request).await {
        Ok(stream) => stream,
        Err(status) => return error(status),
    };
    match tokio::time::timeout(WAIT, stream.next_frame()).await {
        Ok(Ok(Some(frame))) => (
            [(header::CONTENT_TYPE, "application/json; charset=utf-8")],
            frame,
        )
            .into_response(),
        Err(_) => StatusCode::GATEWAY_TIMEOUT.into_response(),
        _ => StatusCode::BAD_GATEWAY.into_response(),
    }
}

async fn snapshot(State(bridge): State<Arc<Bridge>>) -> Response {
    one(&bridge, ShareRequest::Snapshot).await
}

async fn history(State(bridge): State<Arc<Bridge>>, RawQuery(q): RawQuery) -> Response {
    let Some([generation, at, before]) = q
        .as_deref()
        .and_then(|q| fields(q, ["generation", "at", "before"]))
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(at) = sequence(at) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if !safe_token(generation, true) || !safe_token(before, false) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    one(
        &bridge,
        ShareRequest::History {
            generation: generation.into(),
            at,
            before: before.into(),
        },
    )
    .await
}

async fn events(State(bridge): State<Arc<Bridge>>, RawQuery(q): RawQuery) -> Response {
    let Some([generation, after]) = q
        .as_deref()
        .and_then(|q| fields(q, ["generation", "after"]))
    else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let Some(after) = sequence(after) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    if !safe_token(generation, true) {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let stream = match connect(
        &bridge,
        ShareRequest::Events {
            generation: generation.into(),
            after,
        },
    )
    .await
    {
        Ok(stream) => stream,
        Err(status) => return error(status),
    };
    // Polling directly follows HTTP backpressure. No per-tab channel, extra
    // replay buffer or background reading task. Axum's keepalive wrapper polls
    // the same stream, rather than canceling an in-progress QUIC frame read.
    let messages = stream::unfold(stream, |mut stream| async move {
        let bytes = stream.next_frame().await.ok()??;
        // This one-line JSON dialect rejects malformed producer output
        // rather than allowing embedded SSE syntax. The browser uses its
        // reducer-applied cursor and does not rely on SSE id.
        if bytes.iter().any(|byte| matches!(byte, b'\n' | b'\r')) {
            return None;
        }
        let text = String::from_utf8(bytes).ok()?;
        Some((Ok::<_, Infallible>(Event::default().data(text)), stream))
    });
    let mut response = Sse::new(messages)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response();
    response
        .headers_mut()
        .insert("x-accel-buffering", header::HeaderValue::from_static("no"));
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("no-store, no-transform"),
    );
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn guest_queries_preserve_full_width_unsigned_cursors() {
        assert_eq!(sequence("9007199254740992"), Some(9007199254740992));
        assert_eq!(sequence("18446744073709551615"), Some(u64::MAX));
        for invalid in ["", "00", " 1", "+1", "-1", "18446744073709551616"] {
            assert_eq!(sequence(invalid), None);
        }
        assert!(safe_token("history_9007199254740991_16", false));
        assert!(!safe_token("not/a/path", true));
        assert_eq!(
            fields("after=8&generation=g", ["generation", "after"]),
            Some(["g", "8"])
        );
        assert_eq!(fields("after=8&after=9", ["generation", "after"]), None);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn browser_bridge_and_native_view_read_the_same_iroh_host() {
        use ev_iroh_spike::Host;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        const BASE: u64 = 9_007_199_254_740_992;
        const GEN: &str = "fixture_share";
        let host = Host::bind([0xf2; 32], |request, mut out| async move {
            let frame = |kind: &str, props: serde_json::Value| {
                let mut obj = props.as_object().unwrap().clone();
                obj.insert("v".into(), serde_json::json!(1));
                obj.insert("type".into(), serde_json::json!(kind));
                obj.insert("generation".into(), serde_json::json!(GEN));
                serde_json::to_vec(&obj).unwrap()
            };
            match request {
                ShareRequest::Snapshot => {
                    out.start(ReplyStatus::Ok).await?;
                    out.frame(&frame(
                        "snapshot",
                        serde_json::json!({
                            "cursor":BASE.to_string(), "rows": [], "before":"older"
                        }),
                    ))
                    .await
                }
                ShareRequest::Events { generation, after }
                    if generation == GEN && after == BASE =>
                {
                    out.start(ReplyStatus::Ok).await?;
                    let cursor = (BASE + 1).to_string();
                    out.frame(&frame(
                        "delta",
                        serde_json::json!({
                            "after":BASE.to_string(), "cursor":cursor,
                            "changes":[{"op":"upsert","row":{
                                "id":"witness","order":"1","rev":"1","turn":"demo",
                                "kind":"message","role":"assistant","text":"Actual Iroh transport, synthetic feed"
                            }}]
                        }),
                    ))
                    .await?;
                    out.frame(&frame(
                        "active",
                        serde_json::json!({
                            "at":cursor, "serial":"0", "value":null
                        }),
                    ))
                    .await?;
                    out.frame(&frame("caught_up", serde_json::json!({"cursor":cursor})))
                        .await?;
                    out.frame(&frame(
                        "ended",
                        serde_json::json!({"reason":"sharing_ended"}),
                    ))
                    .await
                }
                ShareRequest::History {generation,at,before} if generation==GEN && at==BASE && before=="older" => {
                    out.start(ReplyStatus::Ok).await?;
                    out.frame(&frame("page", serde_json::json!({
                       "at":BASE.to_string(),"for_before":"older","before":null,"rows":[]
                    }))).await
                }
                _ => out.start(ReplyStatus::Resnapshot).await,
            }
        })
        .await
        .unwrap();
        let invitation = host.invite();
        let browser = LocalGateway::spawn(Guest::bind().await.unwrap(), invitation.clone(), None)
            .await
            .unwrap();
        let native = Guest::bind().await.unwrap();
        let mut native_snapshot = native
            .request(&invitation, ShareRequest::Snapshot)
            .await
            .unwrap();
        assert_eq!(native_snapshot.status, ReplyStatus::Ok);
        let expected = native_snapshot.next_frame().await.unwrap().unwrap();
        drop(native_snapshot);

        async fn http(addr: SocketAddr, path: &str) -> String {
            tokio::time::timeout(Duration::from_secs(6), async {
                let mut io = tokio::net::TcpStream::connect(addr).await.unwrap();
                io.write_all(
                    format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n")
                        .as_bytes(),
                )
                .await
                .unwrap();
                let mut result = Vec::new();
                io.read_to_end(&mut result).await.unwrap();
                String::from_utf8(result).unwrap()
            })
            .await
            .unwrap()
        }

        let actual = http(browser.addr, &format!("{PREFIX}/snapshot")).await;
        assert!(actual.starts_with("HTTP/1.1 200"), "{actual}");
        assert!(
            actual.ends_with(std::str::from_utf8(&expected).unwrap()),
            "{actual}"
        );
        let older = http(
            browser.addr,
            &format!("{PREFIX}/history?generation={GEN}&at={BASE}&before=older"),
        )
        .await;
        assert!(older.starts_with("HTTP/1.1 200"), "{older}");
        assert!(older.contains("\"for_before\":\"older\""));
        let events_path = format!("{PREFIX}/events?generation={GEN}&after={BASE}");
        let (a, b, c) = tokio::join!(
            http(browser.addr, &events_path),
            http(browser.addr, &events_path),
            http(browser.addr, &events_path),
        );
        for reply in [a, b, c] {
            assert!(reply.starts_with("HTTP/1.1 200"), "{reply}");
            let step = |kind: &str| reply.find(&format!("\"type\":\"{kind}\"")).unwrap();
            assert!(
                step("delta") < step("active")
                    && step("active") < step("caught_up")
                    && step("caught_up") < step("ended")
            );
            assert!(reply.contains("\"after\":\"9007199254740992\""));
        }
        let rejected = http(
            browser.addr,
            &format!("{PREFIX}/events?generation=old&after={BASE}"),
        )
        .await;
        assert!(rejected.starts_with("HTTP/1.1 409"), "{rejected}");
        browser.stop();
        native.close().await;
        host.close().await;
    }
}
