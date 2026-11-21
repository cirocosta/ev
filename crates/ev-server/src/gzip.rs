//! Compress network replay once; idle followers retain no deflate state.
use axum::{
    body::{Body, Bytes},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use flate2::{Compress, Compression, FlushCompress};
use http_body::{Body as HttpBody, Frame};
use std::{
    io,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

const COMPRESS_ABOVE: u64 = 1400;
/// From this size, a buffered body is compressed on a blocking worker.
const COMPRESS_APART: u64 = 256 << 10;
/// The first empty data frame ends replay; live frames retain no compressor.
#[derive(Clone, Copy)]
pub(crate) struct ReplayStream;

/// Whether a request's `Accept-Encoding` takes gzip.
pub(crate) fn accepted(headers: &axum::http::HeaderMap) -> bool {
    let mut values = headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|value| value.to_str().ok());
    let Some(first) = values.next() else {
        return false;
    };
    match values.next() {
        None => accepts_gzip(first),
        // repeated fields form one list.
        Some(second) => accepts_gzip(
            &std::iter::once(first)
                .chain(std::iter::once(second))
                .chain(values)
                .collect::<Vec<_>>()
                .join(","),
        ),
    }
}

/// A network `response`, which varies by what its request `accepted`:
/// compressed for a caller that takes gzip, if it is worth it.
pub(crate) async fn compress(accepted: bool, mut response: Response) -> Response {
    response
        .headers_mut()
        .append(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    let streaming = response.extensions().get::<ReplayStream>().is_some();
    let prefix = response.body().size_hint().exact();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim();
    if !accepted
        || response.status() != StatusCode::OK
        || response.headers().contains_key(header::CONTENT_ENCODING)
        || !matches!(content_type, "application/json" | "application/x-ndjson")
        || !streaming && prefix.is_none_or(|prefix| prefix < COMPRESS_ABOVE)
    {
        return response;
    }
    let (mut parts, mut body) = response.into_parts();
    let first = if streaming {
        let frame = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await;
        if frame
            .as_ref()
            .and_then(|frame| frame.as_ref().ok())
            .and_then(Frame::data_ref)
            .is_none_or(|bytes| {
                bytes.len() < usize::try_from(COMPRESS_ABOVE).expect("constant threshold")
            })
        {
            return Response::from_parts(
                parts,
                Body::new(PrependBody {
                    first: frame,
                    inner: body,
                }),
            );
        }
        frame
            .and_then(Result::ok)
            .and_then(|frame| frame.into_data().ok())
    } else {
        None
    };
    parts
        .headers
        .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    // a large body, such as a long listing, takes tens of milliseconds to
    // compress: off the runtime, whose worker would run nothing else.
    if !streaming && prefix.is_some_and(|prefix| prefix >= COMPRESS_APART) {
        let memo = parts.extensions.remove::<Memo>().unwrap_or_default();
        let compressed = match axum::body::to_bytes(body, usize::MAX).await {
            Ok(bytes) => memo.gzip(bytes).await,
            Err(_) => None,
        };
        let Some(Ok(compressed)) = compressed else {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        };
        parts
            .headers
            .insert(header::CONTENT_LENGTH, HeaderValue::from(compressed.len()));
        return Response::from_parts(parts, Body::from(compressed));
    }
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(
        parts,
        Body::new(GzipBody::new(
            body,
            if streaming { None } else { prefix },
            first,
        )),
    )
}

/// A body many requests share, such as the session listing, and its
/// compression: megabytes that each poll would otherwise compress again.
/// A response carries the memo of the body it answers.
#[derive(Clone, Default)]
pub(crate) struct Memo {
    kept: Arc<tokio::sync::Mutex<Option<(Bytes, Bytes)>>>,
    listing_gate: Option<Arc<tokio::sync::Mutex<()>>>,
}

impl Memo {
    /// Each listing gets its own memo, but those listings share one worker.
    pub(crate) fn with_listing_gate(gate: &Arc<tokio::sync::Mutex<()>>) -> Self {
        Self {
            kept: Arc::default(),
            listing_gate: Some(Arc::clone(gate)),
        }
    }

    /// `bytes` compressed, reusing the last answer for the same buffer.
    async fn gzip(&self, bytes: Bytes) -> Option<io::Result<Bytes>> {
        self.gzip_with(bytes, whole).await
    }

    async fn gzip_with(
        &self,
        bytes: Bytes,
        encode: impl FnOnce(&[u8]) -> io::Result<Vec<u8>> + Send + 'static,
    ) -> Option<io::Result<Bytes>> {
        let mut kept = self.kept.clone().lock_owned().await;
        // the kept buffer is alive, so its address names only itself.
        if let Some((source, compressed)) = &*kept
            && source.as_ptr() == bytes.as_ptr()
            && source.len() == bytes.len()
        {
            return Some(Ok(compressed.clone()));
        }
        // a warm body needs no worker slot. wait before spawning, so a
        // canceled request does not leave queued work behind.
        let slot = match &self.listing_gate {
            Some(gate) => Some(gate.clone().lock_owned().await),
            None => None,
        };
        tokio::task::spawn_blocking(move || {
            let _slot = slot;
            let result = encode(&bytes).map(Bytes::from);
            if let Ok(compressed) = &result {
                *kept = Some((bytes, compressed.clone()));
            }
            result
        })
        .await
        .ok()
    }
}

/// The least a part of a body compressed in parts holds: a part starts
/// with no history, which costs ratio at each seam.
const PART: usize = 256 << 10;

/// `bytes` as one gzip member. A large body, such as a long listing that
/// every caller waits for after a change, is deflated in parts on several
/// threads: each part ends on a byte boundary, so the parts in order are
/// one deflate stream, as any decoder reads it.
fn whole(bytes: &[u8]) -> io::Result<Vec<u8>> {
    let threads = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    let parts = threads.min(8).min(bytes.len() / PART).max(1);
    let part = |part: &[u8]| {
        let mut output = Vec::with_capacity(part.len() / 4);
        let mut compressor = Compress::new(Compression::fast(), false);
        deflate(&mut compressor, part, FlushCompress::Sync, &mut output).map(|()| output)
    };
    let deflated = std::thread::scope(|scope| {
        let mut chunks = bytes.chunks(bytes.len().div_ceil(parts).max(1));
        // this thread takes the first part, so a small body starts none.
        let first = chunks.next().unwrap_or_default();
        // a part whose thread the system refuses is deflated here, after
        // the first: the body is answered either way.
        let others: Vec<_> = chunks
            .map(|chunk| {
                std::thread::Builder::new()
                    .spawn_scoped(scope, move || part(chunk))
                    .map_err(|_| chunk)
            })
            .collect();
        std::iter::once(part(first))
            .chain(others.into_iter().map(|other| match other {
                Ok(other) => other.join().expect("compressor"),
                Err(chunk) => part(chunk),
            }))
            .collect::<io::Result<Vec<_>>>()
    })?;
    let mut output = Vec::with_capacity(deflated.iter().map(Vec::len).sum::<usize>() + 23);
    output.extend_from_slice(&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 4, 255]);
    for part in &deflated {
        output.extend_from_slice(part);
    }
    // the final, empty block, then the checksum and length of the whole.
    output.extend_from_slice(&[1, 0, 0, 255, 255]);
    output.extend_from_slice(&crc32fast::hash(bytes).to_le_bytes());
    let length = u32::try_from(bytes.len() as u64 & u64::from(u32::MAX)).expect("masked length");
    output.extend_from_slice(&length.to_le_bytes());
    Ok(output)
}

struct PrependBody {
    first: Option<Result<Frame<Bytes>, axum::Error>>,
    inner: Body,
}
impl HttpBody for PrependBody {
    type Data = Bytes;
    type Error = axum::Error;
    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let this = self.get_mut();
        if let Some(first) = this.first.take() {
            return Poll::Ready(Some(first));
        }
        Pin::new(&mut this.inner).poll_frame(cx)
    }
}

fn accepts_gzip(value: &str) -> bool {
    let quality = |coding: &str| {
        value.split(',').find_map(|part| {
            let mut parameters = part.split(';');
            if !parameters.next()?.trim().eq_ignore_ascii_case(coding) {
                return None;
            }
            let quality = parameters.find_map(|parameter| {
                let (name, value) = parameter.split_once('=')?;
                name.trim().eq_ignore_ascii_case("q").then(|| {
                    value
                        .trim()
                        .parse::<f64>()
                        .is_ok_and(|quality| quality > 0.0)
                })
            });
            Some(quality.unwrap_or(true))
        })
    };
    // an explicit gzip entry wins over a wildcard, whatever their order.
    quality("gzip").or_else(|| quality("*")).unwrap_or(false)
}

struct GzipBody {
    inner: Body,
    compressor: Option<Compress>,
    remaining: Option<u64>,
    first: Option<Bytes>,
    crc: crc32fast::Hasher,
    size: u32,
    started: bool,
    ended: bool,
}
impl GzipBody {
    fn new(inner: Body, remaining: Option<u64>, first: Option<Bytes>) -> Self {
        Self {
            inner,
            compressor: Some(Compress::new(Compression::fast(), false)),
            remaining,
            first,
            crc: crc32fast::Hasher::new(),
            size: 0,
            started: false,
            ended: false,
        }
    }
    fn encode(&mut self, bytes: &[u8]) -> io::Result<Vec<u8>> {
        // a live frame is stored whole behind a few bytes of framing: one
        // allocation, not a vector grown to it.
        let mut output = match self.compressor {
            Some(_) => Vec::new(),
            None => Vec::with_capacity(bytes.len() + 16),
        };
        if !self.started {
            output.extend_from_slice(&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 4, 255]);
            self.started = true;
        }
        self.crc.update(bytes);
        self.size = self.size.wrapping_add(
            u32::try_from(bytes.len() as u64 & u64::from(u32::MAX)).expect("masked byte count"),
        );
        if bytes.is_empty() && self.remaining.is_none() {
            self.remaining = Some(0);
        }
        let prefix = usize::try_from(self.remaining.unwrap_or(u64::MAX))
            .unwrap_or(usize::MAX)
            .min(bytes.len());
        if let Some(compressor) = self.compressor.as_mut() {
            if let Some(remaining) = self.remaining.as_mut() {
                *remaining -= prefix as u64;
            }
            let flush = if self.remaining == Some(0) {
                FlushCompress::Sync
            } else {
                FlushCompress::None
            };
            deflate(compressor, &bytes[..prefix], flush, &mut output)?;
            if self.remaining == Some(0) {
                self.compressor = None;
            }
        }
        if prefix < bytes.len() {
            store(&bytes[prefix..], &mut output);
        }
        Ok(output)
    }
    fn finish(&mut self) -> io::Result<Vec<u8>> {
        let mut output = self.encode(&[])?;
        if let Some(compressor) = self.compressor.as_mut() {
            deflate(compressor, &[], FlushCompress::Sync, &mut output)?;
            self.compressor = None;
        }
        output.extend_from_slice(&[1, 0, 0, 255, 255]);
        output.extend_from_slice(&self.crc.clone().finalize().to_le_bytes());
        output.extend_from_slice(&self.size.to_le_bytes());
        Ok(output)
    }
}
pub(crate) fn deflate(
    compressor: &mut Compress,
    mut input: &[u8],
    flush: FlushCompress,
    output: &mut Vec<u8>,
) -> io::Result<()> {
    loop {
        let mut buffer = [0u8; 8192];
        let before_in = compressor.total_in();
        let before_out = compressor.total_out();
        compressor
            .compress(input, &mut buffer, flush)
            .map_err(io::Error::other)?;
        let consumed =
            usize::try_from(compressor.total_in() - before_in).expect("bounded compressor input");
        let written = usize::try_from(compressor.total_out() - before_out)
            .expect("bounded compressor output");
        output.extend_from_slice(&buffer[..written]);
        input = &input[consumed..];
        if input.is_empty() && written < buffer.len() {
            return Ok(());
        }
        if consumed == 0 && written == 0 {
            return Err(io::Error::other("gzip compressor made no progress"));
        }
    }
}
fn store(mut bytes: &[u8], output: &mut Vec<u8>) {
    while !bytes.is_empty() {
        let size =
            u16::try_from(bytes.len().min(usize::from(u16::MAX))).expect("bounded stored block");
        output.push(0);
        output.extend_from_slice(&size.to_le_bytes());
        output.extend_from_slice(&(!size).to_le_bytes());
        output.extend_from_slice(&bytes[..usize::from(size)]);
        bytes = &bytes[usize::from(size)..];
    }
}
impl HttpBody for GzipBody {
    type Data = Bytes;
    type Error = axum::Error;
    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        let this = self.get_mut();
        if this.ended {
            return Poll::Ready(None);
        }
        loop {
            let frame = if let Some(first) = this.first.take() {
                Poll::Ready(Some(Ok(Frame::data(first))))
            } else {
                Pin::new(&mut this.inner).poll_frame(cx)
            };
            match frame {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(Some(Err(error))) => {
                    this.ended = true;
                    return Poll::Ready(Some(Err(error)));
                }
                Poll::Ready(Some(Ok(frame))) => {
                    if let Ok(data) = frame.into_data() {
                        match this.encode(&data) {
                            Ok(bytes) if bytes.is_empty() => {}
                            Ok(bytes) => return Poll::Ready(Some(Ok(Frame::data(bytes.into())))),
                            Err(error) => {
                                this.ended = true;
                                return Poll::Ready(Some(Err(axum::Error::new(error))));
                            }
                        }
                    }
                }
                Poll::Ready(None) => {
                    this.ended = true;
                    return Poll::Ready(Some(
                        this.finish()
                            .map(|bytes| Frame::data(bytes.into()))
                            .map_err(axum::Error::new),
                    ));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, extract::Request, middleware::Next, routing::get};
    /// The two steps the server runs around a handler, as a router layer.
    async fn middleware(request: Request, next: Next) -> Response {
        let accepted = accepted(request.headers());
        compress(accepted, next.run(request).await).await
    }
    use http_body_util::BodyExt;
    use std::{convert::Infallible, io::Read, time::Duration};
    use tower::ServiceExt;
    #[test]
    fn whole_bodies_of_any_size_inflate_to_themselves() {
        // empty, within one part, and across several with an uneven end.
        for length in [0, 1, PART - 1, 2 * PART, 5 * PART + 12_345] {
            let body: Vec<u8> = (0..length)
                .map(|at| {
                    b"{\"id\":\"0123456789abcdef\",\"n\":"[at % 28] ^ [0, 1, 2, 3][at / 4096 % 4]
                })
                .collect();
            let compressed = whole(&body).unwrap();
            let mut decoded = Vec::new();
            flate2::read::GzDecoder::new(compressed.as_slice())
                .read_to_end(&mut decoded)
                .unwrap();
            assert!(decoded == body, "{length} bytes");
        }
    }
    fn inflate(bytes: &Bytes) -> Vec<u8> {
        let mut decoded = Vec::new();
        flate2::read::GzDecoder::new(bytes.as_ref())
            .read_to_end(&mut decoded)
            .unwrap();
        decoded
    }

    #[tokio::test]
    async fn a_memo_compresses_a_shared_body_once_and_another_body_afresh() {
        let memo = Memo::default();
        let first = Bytes::from("first ".repeat(1000));
        let compressed = memo.gzip(first.clone()).await.unwrap().unwrap();
        assert_eq!(inflate(&compressed), first);
        // the same buffer answers the kept bytes; another replaces them.
        let again = memo.gzip(first.clone()).await.unwrap().unwrap();
        assert_eq!(again.as_ptr(), compressed.as_ptr());
        let second = Bytes::from("other ".repeat(1000));
        let other = memo.gzip(second.clone()).await.unwrap().unwrap();
        assert_eq!(inflate(&other), second);
        let back = memo.gzip(first.clone()).await.unwrap().unwrap();
        assert_ne!(back.as_ptr(), compressed.as_ptr());
        assert_eq!(inflate(&back), first);
    }
    async fn hold_canceled_worker(memo: &Memo, body: &Bytes) -> std::sync::mpsc::Sender<()> {
        let (started, entered) = tokio::sync::oneshot::channel();
        let (release, held) = std::sync::mpsc::channel();
        let memo = memo.clone();
        let body = body.clone();
        let request = tokio::spawn(async move {
            memo.gzip_with(body, move |bytes| {
                started.send(()).unwrap();
                held.recv_timeout(Duration::from_secs(5))
                    .map_err(io::Error::other)?;
                whole(bytes)
            })
            .await
        });
        tokio::time::timeout(Duration::from_secs(3), entered)
            .await
            .unwrap()
            .unwrap();
        request.abort();
        assert!(request.await.unwrap_err().is_cancelled());
        release
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn delayed_old_listing_does_not_evict_warm_newer_bytes() {
        let root = tempfile::tempdir().unwrap();
        let config = crate::Config::new(
            root.path().join("state"),
            root.path().join("home"),
            root.path().to_path_buf(),
        );
        let app = crate::make_app(
            config,
            "scratch".into(),
            tokio::sync::watch::channel(false).0,
            crate::identity::synthetic(),
        )
        .unwrap();
        let (old, _, old_memo) = crate::listing::listing(&app).unwrap();
        app.sessions
            .create(
                "12345678901234567890123456789012",
                root.path().to_str().unwrap(),
                Vec::new(),
                ev_protocol::Settings {
                    permissions: "ask".into(),
                    ..ev_protocol::Settings::default()
                },
                None,
            )
            .unwrap();
        let (new, _, new_memo) = crate::listing::listing(&app).unwrap();
        assert_ne!(old, new);
        let warm = new_memo.gzip(new.clone()).await.unwrap().unwrap();

        let release = hold_canceled_worker(&old_memo, &old).await;
        let slot = old_memo.listing_gate.as_ref().unwrap();
        assert!(Arc::ptr_eq(slot, new_memo.listing_gate.as_ref().unwrap()));
        assert!(slot.try_lock().is_err());
        let during = tokio::time::timeout(
            Duration::from_secs(3),
            new_memo.gzip_with(new.clone(), |_| panic!("newer listing must stay warm")),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        assert_eq!(during.as_ptr(), warm.as_ptr());

        release.send(()).unwrap();
        let completed = tokio::time::timeout(
            Duration::from_secs(3),
            old_memo.gzip_with(old.clone(), |_| panic!("the canceled worker must publish")),
        )
        .await
        .unwrap()
        .unwrap()
        .unwrap();
        assert_eq!(inflate(&completed), old);
        assert_eq!(inflate(&during), new);
        let after = new_memo.gzip(new).await.unwrap().unwrap();
        assert_eq!(after.as_ptr(), warm.as_ptr());
        app.sessions.shutdown().unwrap();
    }

    #[tokio::test]
    async fn a_cold_listing_waits_for_a_canceled_older_worker() {
        use std::{
            future::{Future, poll_fn},
            task::Poll,
            time::Instant,
        };
        use tokio::sync::oneshot::{channel, error::TryRecvError};

        let slot = Arc::default();
        let old_memo = Memo::with_listing_gate(&slot);
        let new_memo = Memo::with_listing_gate(&slot);
        let old = Bytes::from_static(b"old listing");
        let new = Bytes::from_static(b"new listing");
        let release = hold_canceled_worker(&old_memo, &old).await;

        let (abandoned, mut abandoned_entered) = channel::<()>();
        let mut canceled = Box::pin(new_memo.gzip_with(new.clone(), move |bytes| {
            abandoned.send(()).unwrap();
            whole(bytes)
        }));
        assert!(poll_fn(|cx| Poll::Ready(canceled.as_mut().poll(cx).is_pending())).await);
        drop(canceled);
        assert_eq!(abandoned_entered.try_recv(), Err(TryRecvError::Closed));
        assert!(new_memo.kept.try_lock().unwrap().is_none());

        let (started, mut entered) = channel();
        let queued = Instant::now();
        let mut waiting = Box::pin(new_memo.gzip_with(new.clone(), move |bytes| {
            started.send(queued.elapsed()).unwrap();
            whole(bytes)
        }));
        assert!(poll_fn(|cx| Poll::Ready(waiting.as_mut().poll(cx).is_pending())).await);
        assert!(slot.try_lock().is_err());
        assert!(new_memo.kept.try_lock().is_err());
        assert_eq!(entered.try_recv(), Err(TryRecvError::Empty));
        release.send(()).unwrap();

        let compressed = tokio::time::timeout(Duration::from_secs(3), waiting)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        eprintln!("cold listing queued for {:?}", entered.await.unwrap());
        assert_eq!(inflate(&compressed), new);
        let warm = new_memo.gzip(new).await.unwrap().unwrap();
        assert_eq!(warm.as_ptr(), compressed.as_ptr());
        let old_warm = old_memo
            .gzip_with(old.clone(), |_| panic!("old worker must have published"))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(inflate(&old_warm), old);
    }

    #[tokio::test]
    async fn a_failed_listing_worker_releases_the_slot_for_retry() {
        let memo = Memo::with_listing_gate(&Arc::default());
        let body = Bytes::from_static(b"listing");
        let failed = memo
            .gzip_with(body.clone(), |_| {
                Err(io::Error::other("injected gzip failure"))
            })
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(failed.to_string(), "injected gzip failure");
        let retry = tokio::time::timeout(Duration::from_secs(3), memo.gzip(body.clone()))
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert_eq!(inflate(&retry), body);
    }

    #[tokio::test]
    async fn compression_negotiates_large_json_and_preserves_small_or_refused_responses() {
        let text = "large answer ".repeat(1000);
        let payload = text.clone();
        let router = Router::new()
            .route(
                "/",
                get(move || {
                    let payload = payload.clone();
                    async move { axum::Json(payload) }
                }),
            )
            .layer(axum::middleware::from_fn(middleware));
        for (accept, gzipped) in [
            ("gzip", true),
            ("br, gzip; q=0.5", true),
            ("gzip;q=0", false),
            ("gzip;q=bad", false),
            ("br", false),
            ("*", true),
            ("br, *;q=0.1", true),
            ("*, gzip;q=0", false),
            ("*;q=0, gzip", true),
            ("*;q=0", false),
        ] {
            let response = router
                .clone()
                .oneshot(
                    Request::builder()
                        .uri("/")
                        .header(header::ACCEPT_ENCODING, accept)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(
                response.headers().contains_key(header::CONTENT_ENCODING),
                gzipped
            );
            assert!(response.headers().contains_key(header::VARY));
            let body = response.into_body().collect().await.unwrap().to_bytes();
            let bytes = if gzipped {
                let mut decoded = Vec::new();
                flate2::read::GzDecoder::new(body.as_ref())
                    .read_to_end(&mut decoded)
                    .unwrap();
                decoded
            } else {
                body.to_vec()
            };
            assert_eq!(serde_json::from_slice::<String>(&bytes).unwrap(), text);
        }
        // a body large enough to compress apart arrives whole, with its length.
        let big = "large answer ".repeat(40_000);
        let payload = big.clone();
        let response = Router::new()
            .route("/", get(move || async move { axum::Json(payload) }))
            .layer(axum::middleware::from_fn(middleware))
            .oneshot(
                Request::builder()
                    .header(header::ACCEPT_ENCODING, "gzip")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let length = response.headers()[header::CONTENT_LENGTH].clone();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(length.to_str().unwrap(), body.len().to_string());
        let mut decoded = Vec::new();
        flate2::read::GzDecoder::new(body.as_ref())
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(serde_json::from_slice::<String>(&decoded).unwrap(), big);
        let response = Router::new()
            .route("/", get(|| async { axum::Json("small") }))
            .layer(axum::middleware::from_fn(middleware))
            .oneshot(
                Request::builder()
                    .header(header::ACCEPT_ENCODING, "gzip")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert!(!response.headers().contains_key(header::CONTENT_ENCODING));
    }
    #[tokio::test]
    async fn replay_is_decodable_before_idle_and_live_frames_hold_no_compressor() {
        let replay = b"{\"text\":\"replay\"}\n".repeat(500);
        let (sender, receiver) = tokio::sync::mpsc::channel::<Result<Bytes, Infallible>>(2);
        sender.send(Ok(replay.clone().into())).await.unwrap();
        sender.send(Ok(Bytes::new())).await.unwrap();
        let mut body = GzipBody::new(
            Body::from_stream(tokio_stream::wrappers::ReceiverStream::new(receiver)),
            None,
            None,
        );
        let mut compressed = Vec::new();
        while body.compressor.is_some() {
            let frame = tokio::time::timeout(Duration::from_millis(100), body.frame())
                .await
                .unwrap()
                .unwrap()
                .unwrap()
                .into_data()
                .unwrap();
            compressed.extend_from_slice(&frame);
        }
        assert!(
            body.compressor.is_none(),
            "idle stream must release the deflater"
        );
        let mut decoded = Vec::new();
        let _ = flate2::read::GzDecoder::new(compressed.as_slice()).read_to_end(&mut decoded);
        assert_eq!(decoded, replay, "replay must flush before any live frame");
        let live = b"{\"type\":\"live\"}\n";
        sender.send(Ok(Bytes::from_static(live))).await.unwrap();
        let frame = body.frame().await.unwrap().unwrap().into_data().unwrap();
        assert!(body.compressor.is_none());
        drop(sender);
        let ending = body.frame().await.unwrap().unwrap().into_data().unwrap();
        let mut stream = compressed.clone();
        stream.extend_from_slice(&frame);
        stream.extend_from_slice(&ending);
        let mut decoded = Vec::new();
        flate2::read::GzDecoder::new(stream.as_slice())
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(decoded, [replay.as_slice(), live].concat());
    }

    #[test]
    fn compressed_prefix_and_multiblock_live_payload_share_a_valid_crc_trailer() {
        let mut state = 0x1234_5678_u32;
        let payload: Vec<u8> = (0..200_000)
            .map(|_| {
                state ^= state << 13;
                state ^= state >> 17;
                state ^= state << 5;
                state.to_le_bytes()[0]
            })
            .collect();
        let mut body = GzipBody::new(Body::empty(), Some(100_000), None);
        let mut encoded = Vec::new();
        for chunk in payload.chunks(7333) {
            encoded.extend_from_slice(&body.encode(chunk).unwrap());
        }
        encoded.extend_from_slice(&body.finish().unwrap());
        let mut decoded = Vec::new();
        flate2::read::GzDecoder::new(encoded.as_slice())
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(decoded, payload);
    }

    #[tokio::test]
    async fn only_network_listener_encodes_replay_and_empty_marker_never_ends_http_body() {
        use axum::response::IntoResponse;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let replay = b"{\"text\":\"replay\"}\n".repeat(500);
        let expected = [replay.as_slice(), b"{\"type\":\"live\"}\n"].concat();
        let route = Router::new().route(
            "/",
            get(move || {
                let replay = replay.clone();
                async move {
                    let frames = [
                        Ok::<_, Infallible>(Bytes::from(replay)),
                        Ok(Bytes::new()),
                        Ok(Bytes::from_static(b"{\"type\":\"live\"}\n")),
                    ];
                    let mut response = (
                        [("Content-Type", "application/x-ndjson")],
                        Body::from_stream(tokio_stream::iter(frames)),
                    )
                        .into_response();
                    response.extensions_mut().insert(ReplayStream);
                    response
                }
            }),
        );
        let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = tcp.local_addr().unwrap();
        let root = tempfile::tempdir().unwrap();
        let socket = root.path().join("server.sock");
        let unix = tokio::net::UnixListener::bind(&socket).unwrap();
        let (stop, receiver) = tokio::sync::watch::channel(false);
        let tcp_task = tokio::spawn(crate::transport::serve(
            tcp,
            route.clone().layer(axum::middleware::from_fn(middleware)),
            receiver.clone(),
            Some,
        ));
        let unix_task = tokio::spawn(crate::transport::serve(unix, route, receiver, |_| None));
        let request=b"GET / HTTP/1.1\r\nHost: localhost\r\nAccept-Encoding: gzip\r\nConnection: close\r\n\r\n";
        let mut network = tokio::net::TcpStream::connect(address).await.unwrap();
        network.write_all(request).await.unwrap();
        let mut network_bytes = Vec::new();
        network.read_to_end(&mut network_bytes).await.unwrap();
        let mut local = tokio::net::UnixStream::connect(socket).await.unwrap();
        local.write_all(request).await.unwrap();
        let mut local_bytes = Vec::new();
        local.read_to_end(&mut local_bytes).await.unwrap();
        let split = |bytes: &[u8]| {
            bytes
                .windows(4)
                .position(|bytes| bytes == b"\r\n\r\n")
                .unwrap()
                + 4
        };
        let network_head = split(&network_bytes);
        let local_head = split(&local_bytes);
        assert!(
            String::from_utf8_lossy(&network_bytes[..network_head])
                .to_lowercase()
                .contains("content-encoding: gzip")
        );
        assert!(
            !String::from_utf8_lossy(&local_bytes[..local_head])
                .to_lowercase()
                .contains("content-encoding:")
        );
        let encoded = unchunk(&network_bytes[network_head..]);
        let mut decoded = Vec::new();
        flate2::read::GzDecoder::new(encoded.as_slice())
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(decoded, expected);
        assert_eq!(unchunk(&local_bytes[local_head..]), expected);
        stop.send_replace(true);
        tcp_task.await.unwrap().unwrap();
        unix_task.await.unwrap().unwrap();
    }
    fn unchunk(mut bytes: &[u8]) -> Vec<u8> {
        let mut body = Vec::new();
        loop {
            let newline = bytes.windows(2).position(|bytes| bytes == b"\r\n").unwrap();
            let size =
                usize::from_str_radix(std::str::from_utf8(&bytes[..newline]).unwrap(), 16).unwrap();
            bytes = &bytes[newline + 2..];
            if size == 0 {
                return body;
            }
            body.extend_from_slice(&bytes[..size]);
            bytes = &bytes[size + 2..];
        }
    }
}
