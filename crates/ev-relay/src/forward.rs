//! A local port that reaches a shared server: the ev client speaks plain
//! HTTP to it and each connection becomes its own tunnel through the relay,
//! or its own stream on one peer connection.
use std::{io, net::SocketAddr, sync::Arc};

use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, TcpStream},
    sync::Mutex,
};

use crate::{Link, Peer, PeerConnection, PeerStream, Stream, TlsStream, dial, tls_connect};

async fn tunnel(link: &Link) -> io::Result<TlsStream<Stream>> {
    let stream = dial::connect(&link.relay, &link.key()).await?;
    tls_connect(stream, &link.fingerprint).await
}

/// Listens on a loopback port until the runtime ends. The first tunnel opens
/// now, so a link that cannot work fails here with the reason: `NotFound`
/// when no server is sharing, `InvalidData` when the certificate is not the
/// link's, another kind when the relay cannot be used.
pub async fn forward(link: Link) -> io::Result<SocketAddr> {
    if link.peer.is_some() {
        let pin = (!link.fingerprint.is_empty()).then_some(link.fingerprint.as_str());
        let peer = Peer::bind(&link.relay, pin, None).await?;
        return forward_peer(link, peer).await;
    }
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

/// One connection to the peer; a local connection that finds it lost
/// reconnects, and the lock makes the others wait for that one attempt.
async fn forward_peer(link: Link, peer: Peer) -> io::Result<SocketAddr> {
    let id = link.peer.expect("a peer link");
    let peer = Arc::new(peer);
    let conn = Arc::new(Mutex::new(peer.connect(id).await?));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        while let Ok((local, _)) = listener.accept().await {
            let conn = conn.clone();
            let peer = peer.clone();
            tokio::spawn(async move {
                if let Ok(stream) = open(&peer, id, &conn).await {
                    let _ = copy(local, stream).await;
                }
            });
        }
    });
    Ok(addr)
}

async fn open(peer: &Peer, id: [u8; 32], conn: &Mutex<PeerConnection>) -> io::Result<PeerStream> {
    let mut conn = conn.lock().await;
    if let Ok(stream) = conn.open().await {
        return Ok(stream);
    }
    *conn = peer.connect(id).await?;
    conn.open().await
}

async fn copy<T>(mut local: TcpStream, mut tunnel: T) -> io::Result<()>
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    local.set_nodelay(true)?;
    tokio::io::copy_bidirectional(&mut local, &mut tunnel).await?;
    Ok(())
}
