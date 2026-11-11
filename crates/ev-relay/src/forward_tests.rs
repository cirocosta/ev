use std::{io, time::Duration};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpStream,
    time::timeout,
};

use crate::{Identity, Link, Peer, PeerStream, forward, relay_url, serve_relay};

const WAIT: Duration = Duration::from_secs(10);

async fn echo(stream: PeerStream) {
    let (mut r, mut w) = tokio::io::split(stream);
    let _ = tokio::io::copy(&mut r, &mut w).await;
    let _ = w.shutdown().await;
}

/// A relay and a server echoing on it; returns the relay url and the id.
async fn fixture() -> (crate::RelayHandle, String, [u8; 32], Identity) {
    let identity = Identity::generate().unwrap();
    let relay = serve_relay(([127, 0, 0, 1], 0).into(), &identity)
        .await
        .unwrap();
    let host = relay.addr().to_string();
    let url = relay_url(&host, &identity.pin());
    let mut server = Peer::bind(&host, identity.pin(), None).await.unwrap();
    let id = server.id();
    tokio::spawn(async move {
        while let Ok(stream) = server.accept().await {
            tokio::spawn(echo(stream));
        }
    });
    (relay, url, id, identity)
}

#[tokio::test]
async fn local_connections_each_get_a_stream() {
    let (_relay, url, id, _) = fixture().await;
    let (addr, _peer) = forward(Link::new(&url, id, None).unwrap()).await.unwrap();
    let ask = |word: &'static str| async move {
        let mut local = TcpStream::connect(addr).await.unwrap();
        local.write_all(word.as_bytes()).await.unwrap();
        local.shutdown().await.unwrap();
        let mut text = String::new();
        timeout(WAIT, local.read_to_string(&mut text))
            .await
            .unwrap()
            .unwrap();
        text
    };
    let (a, b) = tokio::join!(ask("one"), ask("two"));
    assert_eq!((a.as_str(), b.as_str()), ("one", "two"));
}

#[tokio::test]
async fn a_link_with_no_server_is_not_found() {
    let (_relay, url, _, _) = fixture().await;
    let link = Link::new(&url, crate::key_id(&crate::new_key()), None).unwrap();
    let error = forward(link).await.map(|(addr, _)| addr).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound, "{error}");
}

#[tokio::test]
async fn a_wrong_pin_is_invalid_data() {
    let (_relay, url, id, _) = fixture().await;
    let mut link = Link::new(&url, id, None).unwrap();
    link.pin = Identity::generate().unwrap().pin();
    let error = forward(link).await.map(|(addr, _)| addr).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{error}");
}
