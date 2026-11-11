use std::{
    io,
    pin::Pin,
    sync::{Arc, Mutex},
    task::{Context, Poll},
    time::Duration,
};

use tokio::{
    io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf},
    net::TcpListener,
    sync::oneshot,
    time::timeout,
};

use crate::{Identity, Link, dial, tls_connect, valid_key};

const WAIT: Duration = Duration::from_secs(10);

async fn relay() -> (String, oneshot::Sender<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (stop, stopped) = oneshot::channel();
    tokio::spawn(crate::serve(listener, async {
        let _ = stopped.await;
    }));
    (url, stop)
}

#[tokio::test]
async fn round_trip_through_a_relay() {
    let (url, _stop) = relay().await;
    let identity = Identity::generate().unwrap();
    let link = Link::new(&url, identity.fingerprint(), None).unwrap();
    let mut registration = dial::Registration::open(&url, &link.key()).await.unwrap();
    let server = tokio::spawn(async move {
        let stream = registration.next().await.unwrap();
        let mut tls = identity.accept(stream).await.unwrap();
        let mut seen = Vec::new();
        let mut buf = vec![0; 70_000];
        // echoes until the client shuts down; the relay then closes both
        // directions, so the final shutdown may find the socket gone.
        loop {
            let n = tls.read(&mut buf).await.unwrap();
            if n == 0 {
                break;
            }
            tls.write_all(&buf[..n]).await.unwrap();
            tls.flush().await.unwrap();
            seen.extend_from_slice(&buf[..n]);
        }
        let _ = tls.shutdown().await;
        seen.len()
    });

    let stream = dial::connect(&link.relay, &link.key()).await.unwrap();
    let mut tls = timeout(WAIT, tls_connect(stream, &link.fingerprint))
        .await
        .unwrap()
        .unwrap();
    tls.write_all(b"hello").await.unwrap();
    tls.flush().await.unwrap();
    let mut small = [0; 5];
    tls.read_exact(&mut small).await.unwrap();
    assert_eq!(&small, b"hello");

    let big: Vec<u8> = (0..1 << 20)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect();
    let (mut r, mut w) = tokio::io::split(tls);
    let send = big.clone();
    let writer = tokio::spawn(async move {
        w.write_all(&send).await.unwrap();
        w.flush().await.unwrap();
        w
    });
    let mut back = vec![0; big.len()];
    timeout(WAIT, r.read_exact(&mut back))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(back, big);
    // the relay closes both directions at once, so shut down only after
    // reading everything.
    writer.await.unwrap().shutdown().await.unwrap();
    assert_eq!(server.await.unwrap(), 5 + big.len());
}

/// Records what the wrapped stream writes.
struct Tap<S>(S, Arc<Mutex<Vec<u8>>>);

impl<S: AsyncRead + Unpin> AsyncRead for Tap<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_read(cx, buf)
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Tap<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        let n = std::task::ready!(Pin::new(&mut self.0).poll_write(cx, buf))?;
        self.1.lock().unwrap().extend_from_slice(&buf[..n]);
        Poll::Ready(Ok(n))
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.0).poll_shutdown(cx)
    }
}

#[tokio::test]
async fn nothing_in_the_clear_reaches_the_relay() {
    let (url, _stop) = relay().await;
    let identity = Identity::generate().unwrap();
    let link = Link::new(&url, identity.fingerprint(), None).unwrap();
    let mut registration = dial::Registration::open(&url, &link.key()).await.unwrap();
    let server = tokio::spawn(async move {
        let mut tls = identity
            .accept(registration.next().await.unwrap())
            .await
            .unwrap();
        let mut got = Vec::new();
        tls.read_to_end(&mut got).await.unwrap();
        got
    });
    let wire = Arc::new(Mutex::new(Vec::new()));
    let stream = dial::connect(&url, &link.key()).await.unwrap();
    let mut tls = tls_connect(Tap(stream, wire.clone()), &link.fingerprint)
        .await
        .unwrap();
    tls.write_all(b"plaintext-marker").await.unwrap();
    tls.shutdown().await.unwrap();
    assert_eq!(server.await.unwrap(), b"plaintext-marker");
    let wire = wire.lock().unwrap();
    assert!(!wire.is_empty());
    assert!(!wire.windows(16).any(|w| w == b"plaintext-marker"));
}

#[tokio::test]
async fn a_wrong_certificate_is_refused_before_any_data() {
    let (url, _stop) = relay().await;
    let identity = Identity::generate().unwrap();
    let other = Identity::generate().unwrap();
    let link = Link::new(&url, identity.fingerprint(), None).unwrap();
    let mut registration = dial::Registration::open(&url, &link.key()).await.unwrap();
    let server = tokio::spawn(async move {
        // presents `other` where the link names `identity`.
        let mut got = Vec::new();
        if let Ok(mut tls) = other.accept(registration.next().await.unwrap()).await {
            let _ = tls.read_to_end(&mut got).await;
        }
        got
    });
    let stream = dial::connect(&url, &link.key()).await.unwrap();
    assert!(tls_connect(stream, &link.fingerprint).await.is_err());
    assert_eq!(server.await.unwrap().len(), 0);
}

#[tokio::test]
async fn connect_without_a_server_says_so() {
    let (url, _stop) = relay().await;
    let e = dial::connect(&url, &"a".repeat(32)).await.err().unwrap();
    assert_eq!(e.kind(), io::ErrorKind::NotFound);
    assert!(e.to_string().contains("no server is sharing"));
    let e = dial::connect("https://x", &"a".repeat(32))
        .await
        .err()
        .unwrap();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
}

#[tokio::test]
async fn a_registration_yields_clients_in_turn_and_ends_with_the_relay() {
    // dropping the runtime kills the relay and its sockets; a graceful
    // stop would wait for the control socket.
    let rt = tokio::runtime::Runtime::new().unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    rt.spawn(async move {
        let listener = TcpListener::from_std(listener).unwrap();
        crate::serve(listener, std::future::pending()).await
    });
    let key = "b".repeat(32);
    let mut registration = dial::Registration::open(&url, &key).await.unwrap();
    for n in 0..2u8 {
        let client = tokio::spawn({
            let (url, key) = (url.clone(), key.clone());
            async move {
                let mut s = dial::connect(&url, &key).await.unwrap();
                s.write_all(&[n]).await.unwrap();
                s.flush().await.unwrap();
            }
        });
        let mut stream = timeout(WAIT, registration.next()).await.unwrap().unwrap();
        assert_eq!(stream.read_u8().await.unwrap(), n);
        client.await.unwrap();
    }
    // a client that left before its accept costs the registration
    // nothing: the next one still comes through it.
    drop(dial::connect(&url, &key).await.unwrap());
    let client = tokio::spawn({
        let (url, key) = (url.clone(), key.clone());
        async move {
            let mut s = dial::connect(&url, &key).await.unwrap();
            s.write_all(&[9]).await.unwrap();
            s.flush().await.unwrap();
        }
    });
    let seen = loop {
        let mut stream = timeout(WAIT, registration.next()).await.unwrap().unwrap();
        // the one that left may still be accepted, and then reads as ended.
        if let Ok(byte) = stream.read_u8().await {
            break byte;
        }
    };
    assert_eq!(seen, 9);
    client.await.unwrap();
    rt.shutdown_background();
    assert!(timeout(WAIT, registration.next()).await.unwrap().is_err());
}

#[test]
fn identity_round_trips_through_pem() {
    let a = Identity::generate().unwrap();
    let b = Identity::from_pem(a.to_pem()).unwrap();
    assert_eq!(a.fingerprint(), b.fingerprint());
    assert_eq!(a.fingerprint().len(), 32);
    assert_ne!(a.fingerprint(), Identity::generate().unwrap().fingerprint());
}

const FP: &str = "0123456789abcdef0123456789abcdef";
const SESSION: &str = "fedcba9876543210fedcba9876543210";

#[test]
fn link_round_trips_and_rejects() {
    for session in [None, Some(SESSION)] {
        let link = Link::new("http://relay.example:7460", FP, session).unwrap();
        let text = link.to_string();
        assert_eq!(Link::parse(&text).unwrap(), link);
        assert_eq!(
            Link::parse(&text.to_uppercase().replacen("EVR1", "evr1", 1)).unwrap(),
            link
        );
        println!("link length {}", text.len());
    }
    let text = Link::new("https://r.example", FP, None)
        .unwrap()
        .to_string();
    assert!(Link::parse(&text.replacen("evr1:", "evr2:", 1)).is_err());
    assert!(Link::parse("evr1:!!!").is_err());
    assert!(Link::parse("evr1:aaaa").is_err());
    assert!(Link::new("ftp://r", FP, None).is_err());
    assert!(Link::new("http://r", "abc", None).is_err());
    assert!(Link::new("http://r", &FP.to_uppercase(), None).is_err());
    assert!(Link::new("http://r", FP, Some("abc")).is_err());
    assert!(Link::new("http://r", FP, Some(&SESSION.to_uppercase())).is_err());
    // a parsed link with a bad relay is refused, as `new` refuses it.
    let mut bad = Link::new("http://r", FP, None).unwrap();
    bad.relay = "ws://r".into();
    assert!(Link::parse(&bad.to_string()).is_err());
}

#[test]
fn link_derivations_are_stable_and_the_secret_stays_out_of_debug() {
    let link = Link::new("http://r", FP, None).unwrap();
    assert!(valid_key(&link.key()));
    assert_eq!(link.key().len(), 32);
    assert_eq!(link.token().len(), 64);
    assert_ne!(link.key(), link.token()[..32]);
    assert_eq!(link.key(), Link::parse(&link.to_string()).unwrap().key());
    assert_eq!(
        link.token(),
        Link::parse(&link.to_string()).unwrap().token()
    );
    let body = link.to_string();
    let debug = format!("{link:?}");
    assert!(debug.contains("redacted"));
    assert!(!debug.contains(&body[5..45]));
    assert!(!debug.contains(&format!("{:?}", link.secret)));
}
