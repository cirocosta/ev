use std::time::{Duration, Instant};

use iroh::Watcher;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    time::{sleep, timeout},
};

use crate::{Identity, PIN, Peer, PeerConnection, RelayHandle, serve_relay};

const WAIT: Duration = Duration::from_secs(10);

/// A relay on a free port: address discovery needs its UDP port to equal
/// the HTTPS port, so the port cannot be 0. Returns its `HOST:PORT` and pin.
async fn relay() -> (RelayHandle, String, [u8; PIN]) {
    let identity = Identity::generate().unwrap();
    let handle = serve_relay(([127, 0, 0, 1], 0).into(), &identity)
        .await
        .unwrap();
    let addr = handle.addr().to_string();
    (handle, addr, identity.pin())
}

/// Serves `handler` on each stream; returns the server's id.
async fn serve<F, Fut>(url: &str, pin: [u8; PIN], handler: F) -> [u8; 32]
where
    F: Fn(crate::PeerStream) -> Fut + Send + Copy + 'static,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let mut server = Peer::bind(url, pin, None).await.unwrap();
    let id = server.id();
    tokio::spawn(async move {
        while let Ok(stream) = server.accept().await {
            tokio::spawn(handler(stream));
        }
    });
    id
}

/// Echoes until the writer ends, then ends its own side.
async fn echo(stream: crate::PeerStream) {
    let (mut r, mut w) = tokio::io::split(stream);
    let _ = tokio::io::copy(&mut r, &mut w).await;
    let _ = w.shutdown().await;
}

async fn dial(url: &str, pin: [u8; PIN], id: [u8; 32]) -> PeerConnection {
    let client = Peer::bind(url, pin, None).await.unwrap();
    let conn = client.connect(id).await.unwrap();
    drop(client);
    conn
}

#[tokio::test]
async fn streams_carry_bytes_both_ways() {
    let (_relay, url, pin) = relay().await;
    let id = serve(&url, pin, echo).await;
    let conn = dial(&url, pin, id).await;
    let mut stream = conn.open().await.unwrap();
    // the opener writes first, or the server never sees the stream.
    stream.write_all(b"hello").await.unwrap();
    let mut buf = [0; 5];
    timeout(WAIT, stream.read_exact(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&buf, b"hello");

    let data: Vec<u8> = (0..1u32 << 20)
        .map(|i| u8::try_from(i * 7 % 251).unwrap())
        .collect();
    let (mut r, mut w) = tokio::io::split(conn.open().await.unwrap());
    let send = data.clone();
    let writer = tokio::spawn(async move {
        w.write_all(&send).await.unwrap();
        w.shutdown().await.unwrap();
    });
    let mut got = Vec::new();
    timeout(WAIT, r.read_to_end(&mut got))
        .await
        .unwrap()
        .unwrap();
    writer.await.unwrap();
    assert_eq!(got.len(), data.len());
    assert!(got == data, "payload differs");
}

#[tokio::test]
async fn twenty_streams_share_one_connection() {
    let (_relay, url, pin) = relay().await;
    let id = serve(&url, pin, echo).await;
    let conn = dial(&url, pin, id).await;
    let tasks: Vec<_> = (0..20u8)
        .map(|n| {
            let conn = conn.clone();
            tokio::spawn(async move {
                let mut s = conn.open().await.unwrap();
                let msg = vec![n; 1000 + usize::from(n)];
                s.write_all(&msg).await.unwrap();
                let mut got = vec![0; msg.len()];
                s.read_exact(&mut got).await.unwrap();
                assert_eq!(got, msg);
            })
        })
        .collect();
    for task in tasks {
        timeout(WAIT, task).await.unwrap().unwrap();
    }
}

#[tokio::test]
async fn half_close_leaves_the_other_direction_open() {
    let (_relay, url, pin) = relay().await;
    // reads to EOF, then answers: the client's half-close must not stop it.
    let id = serve(&url, pin, |mut s| async move {
        let mut got = Vec::new();
        let _ = s.read_to_end(&mut got).await;
        got.reverse();
        let _ = s.write_all(&got).await;
        let _ = s.shutdown().await;
    })
    .await;
    let conn = dial(&url, pin, id).await;
    let mut s = conn.open().await.unwrap();
    s.write_all(b"abc").await.unwrap();
    s.shutdown().await.unwrap();
    let mut got = Vec::new();
    timeout(WAIT, s.read_to_end(&mut got))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got, b"cba");
}

#[tokio::test]
async fn the_server_can_half_close_first() {
    let (_relay, url, pin) = relay().await;
    let id = serve(&url, pin, |mut s| async move {
        let mut one = [0; 1];
        let _ = s.read_exact(&mut one).await;
        let _ = s.write_all(b"done").await;
        let _ = s.shutdown().await;
        // the client's side stays writable until it ends.
        let mut rest = Vec::new();
        let _ = s.read_to_end(&mut rest).await;
        assert_eq!(rest, b"yz");
    })
    .await;
    let conn = dial(&url, pin, id).await;
    let mut s = conn.open().await.unwrap();
    s.write_all(b"x").await.unwrap();
    let mut got = Vec::new();
    timeout(WAIT, async {
        let mut four = [0; 4];
        s.read_exact(&mut four).await.unwrap();
        got.extend(four);
        assert_eq!(s.read(&mut four).await.unwrap(), 0);
    })
    .await
    .unwrap();
    assert_eq!(got, b"done");
    s.write_all(b"yz").await.unwrap();
    s.shutdown().await.unwrap();
}

#[tokio::test]
async fn a_dropped_stream_ends_for_the_other_side() {
    let (_relay, url, pin) = relay().await;
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    let id = {
        let mut server = Peer::bind(&url, pin, None).await.unwrap();
        let id = server.id();
        tokio::spawn(async move {
            while let Ok(stream) = server.accept().await {
                let _ = tx.send(stream);
            }
        });
        id
    };
    let conn = dial(&url, pin, id).await;
    let mut s = conn.open().await.unwrap();
    s.write_all(b"x").await.unwrap();
    drop(s);
    let mut theirs = timeout(WAIT, rx.recv()).await.unwrap().unwrap();
    // the data sent before the drop arrives, then EOF.
    let mut got = Vec::new();
    timeout(WAIT, theirs.read_to_end(&mut got))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(got, b"x");
    // writing to a stream nobody reads fails once the peer's stop arrives.
    let failed = timeout(WAIT, async {
        loop {
            if theirs.write_all(&[0; 1024]).await.is_err() {
                return;
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(failed.is_ok());
}

#[tokio::test]
async fn closing_the_connection_ends_its_streams() {
    let (_relay, url, pin) = relay().await;
    let id = serve(&url, pin, echo).await;
    let conn = dial(&url, pin, id).await;
    let mut s = conn.open().await.unwrap();
    s.write_all(b"x").await.unwrap();
    let mut b = [0; 1];
    s.read_exact(&mut b).await.unwrap();
    conn.close();
    let read = timeout(WAIT, s.read(&mut b)).await.unwrap();
    assert!(read.is_err(), "{read:?}");
    assert!(conn.open().await.is_err());
}

#[tokio::test]
async fn two_clients_reach_one_server() {
    let (_relay, url, pin) = relay().await;
    let id = serve(&url, pin, echo).await;
    let (a, b) = (dial(&url, pin, id).await, dial(&url, pin, id).await);
    for (conn, word) in [(a, b"aa"), (b, b"bb")] {
        let mut s = conn.open().await.unwrap();
        s.write_all(word).await.unwrap();
        let mut got = [0; 2];
        timeout(WAIT, s.read_exact(&mut got))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&got, word);
    }
}

#[tokio::test]
async fn an_unknown_id_is_not_found() {
    let (_relay, url, pin) = relay().await;
    let client = Peer::bind(&url, pin, None).await.unwrap();
    let other = Peer::bind(&url, pin, None).await.unwrap().id();
    let started = Instant::now();
    let error = client
        .connect_within(other, Duration::from_secs(1))
        .await
        .err()
        .unwrap();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound, "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn only_our_relay_is_configured() {
    let (_relay, url, pin) = relay().await;
    let peer = Peer::bind(&url, pin, None).await.unwrap();
    assert!(peer.endpoint.address_lookup().unwrap().is_empty());
    let relays = peer.endpoint.home_relay_status().get();
    assert_eq!(relays.len(), 1);
    assert_eq!(
        relays[0].url().to_string().trim_end_matches('/'),
        format!("https://{url}")
    );
}

#[tokio::test]
async fn address_discovery_runs_against_the_tls_relay() {
    let (relay, url, pin) = relay().await;
    assert_eq!(relay.quic_addr().unwrap().port(), relay.addr().port());
    let peer = Peer::bind(&url, pin, None).await.unwrap();
    let mut report = peer.endpoint.net_report();
    let report = timeout(WAIT, report.initialized()).await.unwrap();
    // on loopback the "public" address is the local one; this shows only that
    // the QUIC round trip to the relay completed, which needs the pin to match.
    assert!(report.udp_v4, "{report:?}");
    assert!(report.global_v4.is_some());
}

#[tokio::test]
async fn a_wrong_pin_is_invalid_data() {
    let (_relay, url, _) = relay().await;
    let other = Identity::generate().unwrap();
    let started = Instant::now();
    let error = Peer::bind(&url, other.pin(), None).await.err().unwrap();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData, "{error}");
    assert!(started.elapsed() < Duration::from_secs(5));
}

#[tokio::test]
async fn the_secret_keeps_the_id() {
    let (_relay, url, pin) = relay().await;
    let a = Peer::bind(&url, pin, None).await.unwrap();
    let b = Peer::bind(&url, pin, Some(a.secret())).await.unwrap();
    assert_eq!(a.id(), b.id());
}

/// Measurements, not assertions: `cargo test -p ev-relay -- --ignored --nocapture`.
#[tokio::test]
#[ignore = "prints timings"]
async fn local_relay_timings() {
    let (_relay, url, pin) = relay().await;
    let id = serve(&url, pin, echo).await;
    let client = Peer::bind(&url, pin, None).await.unwrap();
    let started = Instant::now();
    let conn = client.connect(id).await.unwrap();
    let mut s = conn.open().await.unwrap();
    s.write_all(b"x").await.unwrap();
    let mut b = [0; 1];
    s.read_exact(&mut b).await.unwrap();
    eprintln!("connect and first echo: {:?}", started.elapsed());
    let started = Instant::now();
    while !conn.is_direct() && started.elapsed() < WAIT {
        sleep(Duration::from_millis(10)).await;
    }
    eprintln!("direct: {} after {:?}", conn.is_direct(), started.elapsed());
}
