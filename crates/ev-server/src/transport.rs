//! Bounded HTTP header admission and owned connection shutdown.
use axum::{body::Body, extract::ConnectInfo, serve::Listener};
use hyper::{server::conn::http1, service::service_fn};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::{
    convert::Infallible,
    future::Future,
    io,
    net::SocketAddr,
    os::fd::AsFd,
    pin::Pin,
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    sync::watch,
    task::JoinSet,
    time::Sleep,
};
use tower::ServiceExt;

const HEADER_TIMEOUT: Duration = Duration::from_secs(10);
const CLOSE_TIMEOUT: Duration = Duration::from_secs(30);
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
const LOCAL_SEND_BUFFER: usize = 1 << 20;

fn configure_local(stream: &impl AsFd) {
    // macOS's small default serializes replay encoding and client decoding.
    let _ = socket2::SockRef::from(stream).set_send_buffer_size(LOCAL_SEND_BUFFER);
}

fn configure_network(stream: &impl AsFd) {
    // a stream's frames are small writes: held back by Nagle's algorithm,
    // each waits for the peer's delayed acknowledgement of the one before.
    let _ = socket2::SockRef::from(stream).set_tcp_nodelay(true);
}

/// A stalled socket has a write deadline; idle streams have no running timer.
struct WriteDeadline<T> {
    inner: T,
    timeout: Duration,
    blocked: Option<Pin<Box<Sleep>>>,
}
impl<T> WriteDeadline<T> {
    fn new(inner: T, timeout: Duration) -> Self {
        Self {
            inner,
            timeout,
            blocked: None,
        }
    }
    fn bound<U>(
        &mut self,
        result: Poll<io::Result<U>>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<U>> {
        if result.is_ready() {
            self.blocked = None;
            return result;
        }
        let timer = self
            .blocked
            .get_or_insert_with(|| Box::pin(tokio::time::sleep(self.timeout)));
        if timer.as_mut().poll(cx).is_ready() {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "HTTP socket write timed out",
            )));
        }
        Poll::Pending
    }
}
impl<T: AsyncRead + Unpin> AsyncRead for WriteDeadline<T> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().inner).poll_read(cx, buffer)
    }
}
impl<T: AsyncWrite + Unpin> AsyncWrite for WriteDeadline<T> {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let result = Pin::new(&mut this.inner).poll_write(cx, bytes);
        this.bound(result, cx)
    }
    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let result = Pin::new(&mut this.inner).poll_flush(cx);
        this.bound(result, cx)
    }
    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        let result = Pin::new(&mut this.inner).poll_shutdown(cx);
        this.bound(result, cx)
    }
    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }
    fn poll_write_vectored(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buffers: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        let this = self.get_mut();
        let result = Pin::new(&mut this.inner).poll_write_vectored(cx, buffers);
        this.bound(result, cx)
    }
}

/// What answers a connection's requests: the server's route table, or a
/// router in tests.
pub(crate) trait Handler:
    tower::Service<
        axum::http::Request<Body>,
        Response = axum::response::Response,
        Error = Infallible,
        Future: Send,
    > + Clone
    + Send
    + 'static
{
}
impl<S> Handler for S where
    S: tower::Service<
            axum::http::Request<Body>,
            Response = axum::response::Response,
            Error = Infallible,
            Future: Send,
        > + Clone
        + Send
        + 'static
{
}

pub(crate) async fn serve<L, A, S>(
    listener: L,
    router: S,
    stop: watch::Receiver<bool>,
    address: A,
) -> io::Result<()>
where
    L: Listener,
    L::Io: AsFd,
    A: Fn(L::Addr) -> Option<SocketAddr>,
    S: Handler,
{
    serve_with_deadline(listener, router, stop, address, HEADER_TIMEOUT).await
}

/// Serve the requests of one connection until it ends, or until `stop`, when
/// the request in progress may still finish.
async fn serve_connection<IO, S>(
    stream: IO,
    peer: Option<SocketAddr>,
    router: S,
    mut stop: watch::Receiver<bool>,
    header_timeout: Duration,
) where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    S: Handler,
{
    let service = service_fn(move |request: hyper::Request<hyper::body::Incoming>| {
        let mut request = request.map(Body::new);
        if let Some(peer) = peer {
            request.extensions_mut().insert(ConnectInfo(peer));
        }
        let router = router.clone();
        async move {
            let response = router.oneshot(request).await;
            Ok::<_, Infallible>(response.expect("Router is infallible"))
        }
    });
    let mut builder = http1::Builder::new();
    builder
        .timer(TokioTimer::new())
        .header_read_timeout(header_timeout);
    let stream = TokioIo::new(WriteDeadline::new(stream, WRITE_TIMEOUT));
    let connection = builder.serve_connection(stream, service).with_upgrades();
    tokio::pin!(connection);
    if *stop.borrow() {
        return;
    }
    tokio::select! {
        _ = &mut connection => {}
        _ = stop.changed() => {
            connection.as_mut().graceful_shutdown();
            let _ = tokio::time::timeout(CLOSE_TIMEOUT, &mut connection).await;
        }
    }
}

async fn serve_with_deadline<L, A, S>(
    mut listener: L,
    router: S,
    mut stop: watch::Receiver<bool>,
    address: A,
    header_timeout: Duration,
) -> io::Result<()>
where
    L: Listener,
    L::Io: AsFd,
    A: Fn(L::Addr) -> Option<SocketAddr>,
    S: Handler,
{
    let mut connections = JoinSet::new();
    loop {
        if *stop.borrow() {
            break;
        }
        tokio::select! {
            _=stop.changed()=>break,
            Some(_)=connections.join_next(), if !connections.is_empty()=>{},
            (stream,peer)=listener.accept()=>{
                let peer=address(peer);
                if peer.is_none() {configure_local(&stream);} else {configure_network(&stream);}
                connections.spawn(serve_connection(stream,peer,router.clone(),stop.clone(),header_timeout));
            }
        }
    }
    while connections.join_next().await.is_some() {}
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::Router;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::{TcpListener, TcpStream},
    };

    #[test]
    fn local_socket_replay_buffer_raises_kernel_send_capacity() {
        let (stream, _peer) = std::os::unix::net::UnixStream::pair().unwrap();
        let socket = socket2::SockRef::from(&stream);
        socket.set_send_buffer_size(4096).unwrap();
        let small = socket.send_buffer_size().unwrap();
        configure_local(&stream);
        assert!(socket.send_buffer_size().unwrap() > small);
    }

    #[tokio::test]
    async fn blocked_socket_write_expires_without_timing_out_idle_streams() {
        let (stream, mut peer) = tokio::io::duplex(64);
        let mut stream = WriteDeadline::new(stream, Duration::from_millis(40));
        tokio::time::sleep(Duration::from_millis(60)).await;
        assert!(stream.blocked.is_none());
        stream.write_all(b"first").await.unwrap();
        let mut first = [0; 5];
        peer.read_exact(&mut first).await.unwrap();
        assert_eq!(&first, b"first");
        let error = tokio::time::timeout(Duration::from_secs(1), stream.write_all(&[0; 8192]))
            .await
            .unwrap()
            .unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::TimedOut);
    }

    #[tokio::test]
    async fn admitted_stream_survives_longer_than_the_header_deadline() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, receiver) = watch::channel(false);
        let router = Router::new().route(
            "/",
            axum::routing::get(|| async {
                Body::from_stream(tokio_stream::StreamExt::then(
                    tokio_stream::iter(["first", "second"]),
                    |text| async move {
                        if text == "second" {
                            tokio::time::sleep(Duration::from_millis(160)).await;
                        }
                        Ok::<_, Infallible>(text)
                    },
                ))
            }),
        );
        let task = tokio::spawn(serve_with_deadline(
            listener,
            router,
            receiver,
            Some,
            Duration::from_millis(40),
        ));
        let mut client = TcpStream::connect(address).await.unwrap();
        client
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n\r\n")
            .await
            .unwrap();
        let mut body_bytes = Vec::new();
        tokio::time::timeout(Duration::from_secs(1), async {
            let mut chunk = [0; 1024];
            while !body_bytes.windows(6).any(|bytes| bytes == b"second") {
                let count = client.read(&mut chunk).await.unwrap();
                assert_ne!(count, 0, "header deadline must not expire an admitted body");
                body_bytes.extend_from_slice(&chunk[..count]);
            }
        })
        .await
        .unwrap();
        drop(client);
        stop.send_replace(true);
        task.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn stalled_headers_are_bounded_while_complete_requests_and_peers_still_work() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let (stop, receiver) = watch::channel(false);
        let router = Router::new().route(
            "/",
            axum::routing::get(
                |peer: ConnectInfo<SocketAddr>| async move { peer.0.ip().to_string() },
            ),
        );
        let task = tokio::spawn(serve_with_deadline(
            listener,
            router,
            receiver,
            Some,
            Duration::from_millis(80),
        ));
        let mut stalled = TcpStream::connect(address).await.unwrap();
        stalled.write_all(b"GET / HTTP/1.1\r\nHost:").await.unwrap();
        let mut healthy = TcpStream::connect(address).await.unwrap();
        healthy
            .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut response = String::new();
        healthy.read_to_string(&mut response).await.unwrap();
        assert!(response.starts_with("HTTP/1.1 200"));
        assert!(response.ends_with("127.0.0.1"));
        let mut bytes = Vec::new();
        tokio::time::timeout(Duration::from_secs(1), stalled.read_to_end(&mut bytes))
            .await
            .unwrap()
            .unwrap();
        assert!(bytes.is_empty() || bytes.starts_with(b"HTTP/1.1 408"));
        stop.send_replace(true);
        tokio::time::timeout(Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
    }
}
