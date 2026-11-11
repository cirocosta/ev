//! A local port that reaches a shared server: the ev client speaks plain
//! HTTP to it and each connection becomes its own tunnel through the relay.
use std::{io, net::SocketAddr};

use tokio::net::{TcpListener, TcpStream};

use crate::{Link, Stream, TlsStream, dial, tls_connect};

async fn tunnel(link: &Link) -> io::Result<TlsStream<Stream>> {
    let stream = dial::connect(&link.relay, &link.key()).await?;
    tls_connect(stream, &link.fingerprint).await
}

/// Listens on a loopback port until the runtime ends. The first tunnel opens
/// now, so a link that cannot work fails here with the reason: `NotFound`
/// when no server is sharing, `InvalidData` when the certificate is not the
/// link's, another kind when the relay cannot be used.
pub async fn forward(link: Link) -> io::Result<SocketAddr> {
    let first = tunnel(&link).await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        let mut first = Some(first);
        while let Ok((local, _)) = listener.accept().await {
            let ready = first.take();
            let link = link.clone();
            tokio::spawn(async move {
                // a failed tunnel closes the local connection and the client retries.
                let Ok(tunnel) = (match ready {
                    Some(tunnel) => Ok(tunnel),
                    None => tunnel(&link).await,
                }) else {
                    return;
                };
                let _ = copy(local, tunnel).await;
            });
        }
    });
    Ok(addr)
}

async fn copy(mut local: TcpStream, mut tunnel: TlsStream<Stream>) -> io::Result<()> {
    local.set_nodelay(true)?;
    tokio::io::copy_bidirectional(&mut local, &mut tunnel).await?;
    Ok(())
}
