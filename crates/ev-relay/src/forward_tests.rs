use std::{io, sync::Arc, time::Duration};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::oneshot,
    time::timeout,
};

use crate::{Identity, Link, dial, forward};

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

/// A sharing server that answers each connection with its number.
async fn serve(url: &str, identity: Identity, link: &Link) {
    let mut registration = dial::Registration::open(url, &link.key()).await.unwrap();
    let identity = Arc::new(identity);
    tokio::spawn(async move {
        let mut count = 0;
        while let Ok(stream) = registration.next().await {
            count += 1;
            let identity = identity.clone();
            tokio::spawn(async move {
                let Ok(mut tls) = identity.accept(stream).await else {
                    return;
                };
                let mut buf = [0; 16];
                let n = tls.read(&mut buf).await.unwrap_or(0);
                let _ = tls.write_all(&buf[..n]).await;
                let _ = tls.write_all(format!(" #{count}").as_bytes()).await;
                let _ = tls.shutdown().await;
            });
        }
    });
}

async fn ask(addr: std::net::SocketAddr, word: &str) -> String {
    let mut local = TcpStream::connect(addr).await.unwrap();
    local.write_all(word.as_bytes()).await.unwrap();
    let mut text = String::new();
    timeout(WAIT, local.read_to_string(&mut text))
        .await
        .unwrap()
        .unwrap();
    text
}

#[tokio::test]
async fn local_connections_each_get_a_tunnel() {
    let (url, _stop) = relay().await;
    let identity = Identity::generate().unwrap();
    let link = Link::new(&url, identity.fingerprint(), None).unwrap();
    serve(&url, identity, &link).await;
    let addr = forward(link).await.unwrap();
    let (a, b) = tokio::join!(ask(addr, "one"), ask(addr, "two"));
    assert!(a.starts_with("one #") && b.starts_with("two #"), "{a} {b}");
    // the first tunnel is the one opened while checking the link.
    assert_ne!(a.split('#').nth(1), b.split('#').nth(1));
}

#[tokio::test]
async fn a_link_with_no_server_is_not_found() {
    let (url, _stop) = relay().await;
    let identity = Identity::generate().unwrap();
    let link = Link::new(&url, identity.fingerprint(), None).unwrap();
    let error = forward(link).await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NotFound);
}

#[tokio::test]
async fn a_wrong_pin_is_invalid_data() {
    let (url, _stop) = relay().await;
    let identity = Identity::generate().unwrap();
    let other = Identity::generate().unwrap();
    let link = Link::new(&url, other.fingerprint(), None).unwrap();
    serve(&url, identity, &link).await;
    let error = forward(link).await.unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::InvalidData, "{error}");
}
