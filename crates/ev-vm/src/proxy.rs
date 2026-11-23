//! bounded local guest-admin transport; not a remote-peer authorization proxy.
use crate::Result;
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{UnixListener, UnixStream};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

const PORT: u32 = 8000;
const CONNECTIONS: usize = 32;
const SETUP: Duration = Duration::from_secs(3);

/// Connect to a guest service through Firecracker's host-side Unix socket.
/// This handshake only opens a byte stream; it does not establish application readiness.
pub async fn connect(vsock: &Path, port: u32) -> io::Result<UnixStream> {
    tokio::time::timeout(SETUP, async {
        let mut stream = UnixStream::connect(vsock).await?;
        handshake(&mut stream, port).await?;
        Ok(stream)
    })
    .await
    .map_err(|_| io::Error::new(io::ErrorKind::TimedOut, "Firecracker vsock setup timed out"))?
}

async fn handshake(stream: &mut UnixStream, port: u32) -> io::Result<()> {
    stream
        .write_all(format!("CONNECT {port}\n").as_bytes())
        .await?;
    let mut line = Vec::new();
    // Read only through newline: HTTP bytes may already follow in the same packet.
    for _ in 0..64 {
        let byte = stream.read_u8().await?;
        if byte == b'\n' {
            let text = std::str::from_utf8(&line).map_err(io::Error::other)?;
            if text
                .strip_prefix("OK ")
                .is_some_and(|port| port.parse::<u32>().is_ok())
            {
                return Ok(());
            }
            return Err(io::Error::other(
                "Firecracker refused guest vsock connection",
            ));
        }
        line.push(byte);
    }
    Err(io::Error::other("oversized Firecracker vsock reply"))
}

async fn relay(mut incoming: UnixStream, mut outgoing: UnixStream, stop: CancellationToken) {
    tokio::select! {
        () = stop.cancelled() => {},
        _ = tokio::io::copy_bidirectional(&mut incoming, &mut outgoing) => {},
    }
}

/// The caller owns the private directory and keeps its Manager lease until return.
/// Bind before launch so readiness and both client transports share one endpoint.
pub async fn host(listener: UnixListener, vsock: &Path, stop: CancellationToken) -> Result<()> {
    let mut tasks = JoinSet::new();
    let result = loop {
        tokio::select! {
            () = stop.cancelled() => break Ok(()),
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {},
            accepted = listener.accept() => {
                let (incoming, _) = match accepted { Ok(pair) => pair, Err(error) => break Err(error.into()) };
                if tasks.len() >= CONNECTIONS { continue; }
                let vsock = vsock.to_owned();
                let stopped = stop.clone();
                tasks.spawn(async move {
                    tokio::select! {
                        () = stopped.cancelled() => {},
                        result = connect(&vsock, PORT) => {
                            if let Ok(outgoing) = result { relay(incoming, outgoing, stopped).await; }
                        }
                    }
                });
            }
        }
    };
    tasks.abort_all();
    while tasks.join_next().await.is_some() {}
    result
}

/// A listener in the guest. The peer CID is supplied by the guest kernel.
pub struct GuestListener(tokio::io::unix::AsyncFd<std::os::fd::OwnedFd>);

impl GuestListener {
    pub fn bind(port: u32) -> Result<Self> {
        use nix::sys::socket::{
            AddressFamily, Backlog, SockFlag, SockType, VsockAddr, bind, listen, socket,
        };
        let fd = socket(
            AddressFamily::Vsock,
            SockType::Stream,
            SockFlag::SOCK_CLOEXEC | SockFlag::SOCK_NONBLOCK,
            None,
        )?;
        bind(fd.as_raw_fd(), &VsockAddr::new(u32::MAX, port))?;
        listen(&fd, Backlog::new(i32::try_from(CONNECTIONS)?)?)?;
        #[expect(deprecated, reason = "the AsyncFd owns an immutable OwnedFd")]
        let listener = tokio::io::unix::AsyncFd::new(fd)?;
        Ok(Self(listener))
    }

    pub async fn accept(&self) -> io::Result<(UnixStream, u32)> {
        use nix::sys::socket::{VsockAddr, getpeername};
        loop {
            let mut ready = self.0.readable().await?;
            let accepted = ready.try_io(|fd| {
                rustix::net::accept_with(
                    fd.get_ref(),
                    rustix::net::SocketFlags::NONBLOCK | rustix::net::SocketFlags::CLOEXEC,
                )
                .map_err(io::Error::from)
            });
            let Ok(fd) = accepted else { continue };
            let fd = fd?;
            let peer = getpeername::<VsockAddr>(fd.as_raw_fd())
                .map_err(|e| io::Error::from_raw_os_error(e as i32))?;
            // Read/write and shutdown are stream operations independent of address family.
            let stream = UnixStream::from_std(std::os::unix::net::UnixStream::from(fd))?;
            return Ok((stream, peer.cid()));
        }
    }
}

/// Run only inside a guest. The host socket intentionally grants guest-local trust.
pub async fn guest(socket: &Path) -> Result<()> {
    let listener = GuestListener::bind(PORT)?;
    let mut tasks = JoinSet::new();
    loop {
        tokio::select! {
            Some(_) = tasks.join_next(), if !tasks.is_empty() => {},
            accepted = listener.accept() => {
                let (incoming, _) = accepted?;
                if tasks.len() >= CONNECTIONS { continue; }
                let path = socket.to_owned();
                tasks.spawn(async move {
                    if let Ok(Ok(outgoing)) = tokio::time::timeout(SETUP, UnixStream::connect(path)).await {
                        relay(incoming, outgoing, CancellationToken::new()).await;
                    }
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn fragmented_handshake_preserves_following_http_bytes() {
        let (mut client, mut server) = UnixStream::pair().unwrap();
        let peer = tokio::spawn(async move {
            let mut request = [0; 13];
            server.read_exact(&mut request).await.unwrap();
            assert_eq!(&request, b"CONNECT 8000\n");
            server.write_all(b"O").await.unwrap();
            server.write_all(b"K 1234\nHTTP/1.1").await.unwrap();
        });
        handshake(&mut client, PORT).await.unwrap();
        let mut http = [0; 8];
        client.read_exact(&mut http).await.unwrap();
        assert_eq!(&http, b"HTTP/1.1");
        peer.await.unwrap();
    }

    #[tokio::test]
    async fn handshake_rejects_error_oversize_and_eof() {
        for reply in [b"ERR 5\n".to_vec(), vec![b'x'; 65], b"OK ".to_vec()] {
            let (mut client, mut server) = UnixStream::pair().unwrap();
            let peer = tokio::spawn(async move {
                let mut request = [0; 13];
                server.read_exact(&mut request).await.unwrap();
                server.write_all(&reply).await.unwrap();
            });
            assert!(handshake(&mut client, PORT).await.is_err());
            peer.await.unwrap();
        }
    }

    #[tokio::test]
    async fn cancellation_drains_idle_proxy_connections() {
        let temp = tempfile::tempdir().unwrap();
        let listener = UnixListener::bind(temp.path().join("client.sock")).unwrap();
        let mut client = UnixStream::connect(temp.path().join("client.sock"))
            .await
            .unwrap();
        let stop = CancellationToken::new();
        stop.cancel();
        host(listener, &temp.path().join("absent"), stop)
            .await
            .unwrap();
        let mut byte = [0];
        assert!(matches!(client.read(&mut byte).await, Ok(0) | Err(_)));
    }
}
