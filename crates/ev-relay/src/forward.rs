//! A local port that reaches a shared server: the ev client speaks plain
//! HTTP to it and each connection becomes its own stream on one peer
//! connection.
use std::{io, net::SocketAddr, sync::Arc};

use tokio::{
    io::{AsyncRead, AsyncWrite},
    net::{TcpListener, TcpStream},
    sync::Mutex,
};

use crate::{Link, Peer, PeerConnection, PeerStream};

/// Listens on a loopback port until the runtime ends. The connection opens
/// now, so a link that cannot work fails here with the reason: `NotFound`
/// when no server is sharing, `InvalidData` when the relay's certificate is
/// not the link's, another kind when the relay cannot be used.
///
/// The peer is returned for the caller to close before it exits: a process
/// that just ends leaves the server to find out by silence, seconds later,
/// that the person left.
pub async fn forward(link: Link) -> io::Result<(SocketAddr, Arc<Peer>)> {
    let peer = Arc::new(Peer::bind(&link.relay, link.pin, None).await?);
    let id = link.id;
    // a local connection that finds the connection lost reconnects, and the
    // lock makes the others wait for that one attempt.
    let conn = Arc::new(Mutex::new(peer.connect(id).await?));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let closer = peer.clone();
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
    Ok((addr, closer))
}

async fn open(peer: &Peer, id: [u8; 32], conn: &Mutex<PeerConnection>) -> io::Result<PeerStream> {
    let mut conn = conn.lock().await;
    if let Ok(stream) = conn.open().await {
        return Ok(stream);
    }
    *conn = peer.connect(id).await?;
    conn.open().await
}

async fn copy<T>(mut local: TcpStream, mut stream: T) -> io::Result<()>
where
    T: AsyncRead + AsyncWrite + Unpin,
{
    local.set_nodelay(true)?;
    tokio::io::copy_bidirectional(&mut local, &mut stream).await?;
    Ok(())
}
