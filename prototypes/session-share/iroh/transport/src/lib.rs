//! Synthetic loopback-only guest transport prototype. This crate knows
//! neither EV owner routes nor real sessions, and performs no discovery.
use iroh::{
    Endpoint, EndpointAddr, RelayMode,
    endpoint::{Connection, QuicTransportConfig, RecvStream, SendStream, presets},
};
use std::{error::Error, future::Future, io, sync::Arc, time::Duration};
use subtle::ConstantTimeEq;
use tokio::{
    sync::Semaphore,
    task::{JoinHandle, JoinSet},
    time::timeout,
};

pub type Result<T> = std::result::Result<T, Box<dyn Error + Send + Sync>>;
pub const ALPN: &[u8] = b"ev/guest-snapshot/1";
pub const MAX_FRAME_BYTES: usize = 256 * 1024;
const MAX_GENERATION: usize = 96;
const MAX_PAGE_TOKEN: usize = 256;
const TOKEN_BYTES: usize = 32;
const MAX_REQUEST: usize = TOKEN_BYTES + 1 + 8 + 2 + MAX_GENERATION + 2 + MAX_PAGE_TOKEN;
const MAX_CONNECTIONS: usize = 8;
const IO_WAIT: Duration = Duration::from_secs(5);
const MAX_CONNECTION_AGE: Duration = Duration::from_secs(120);

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Request {
    Snapshot,
    Events {
        generation: String,
        after: u64,
    },
    History {
        generation: String,
        at: u64,
        before: String,
    },
}

fn field(text: &str, generation: bool) -> bool {
    !text.is_empty()
        && text.len()
            <= if generation {
                MAX_GENERATION
            } else {
                MAX_PAGE_TOKEN
            }
        && (!generation || text.as_bytes()[0].is_ascii_alphanumeric())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
}

impl Request {
    fn encode(&self, token: &[u8; TOKEN_BYTES]) -> Result<Vec<u8>> {
        fn push(dst: &mut Vec<u8>, value: &str, generation: bool) -> Result<()> {
            if !field(value, generation) {
                return Err(invalid("invalid guest identifier").into());
            }
            dst.extend_from_slice(&(value.len() as u16).to_be_bytes());
            dst.extend_from_slice(value.as_bytes());
            Ok(())
        }
        let mut bytes = Vec::with_capacity(MAX_REQUEST);
        bytes.extend_from_slice(token);
        match self {
            Self::Snapshot => bytes.push(0),
            Self::Events { generation, after } => {
                bytes.push(1);
                bytes.extend_from_slice(&after.to_be_bytes());
                push(&mut bytes, generation, true)?;
            }
            Self::History {
                generation,
                at,
                before,
            } => {
                bytes.push(2);
                bytes.extend_from_slice(&at.to_be_bytes());
                push(&mut bytes, generation, true)?;
                push(&mut bytes, before, false)?;
            }
        }
        Ok(bytes)
    }

    fn decode(bytes: &[u8], token: &[u8; TOKEN_BYTES]) -> Result<Self> {
        let (presented, rest) = bytes
            .split_at_checked(TOKEN_BYTES)
            .ok_or(invalid("invalid invite"))?;
        if !bool::from(presented.ct_eq(token)) {
            return Err(invalid("invalid invite").into());
        }
        let (&op, mut data) = rest.split_first().ok_or(invalid("missing request"))?;
        fn take_field(src: &mut &[u8], generation: bool) -> Result<String> {
            let (len, data) = src
                .split_at_checked(2)
                .ok_or(invalid("missing identifier"))?;
            let len = u16::from_be_bytes(len.try_into()?);
            let (text, rest) = data
                .split_at_checked(usize::from(len))
                .ok_or(invalid("short identifier"))?;
            *src = rest;
            let text = std::str::from_utf8(text)?;
            if !field(text, generation) {
                return Err(invalid("invalid guest identifier").into());
            }
            Ok(text.to_owned())
        }
        let request = if op == 0 {
            Self::Snapshot
        } else if matches!(op, 1 | 2) {
            let (position, tail) = data.split_at_checked(8).ok_or(invalid("missing cursor"))?;
            let position = u64::from_be_bytes(position.try_into()?);
            data = tail;
            let generation = take_field(&mut data, true)?;
            if op == 1 {
                Self::Events {
                    generation,
                    after: position,
                }
            } else {
                Self::History {
                    generation,
                    at: position,
                    before: take_field(&mut data, false)?,
                }
            }
        } else {
            return Err(invalid("unknown guest request").into());
        };
        if !data.is_empty() {
            return Err(invalid("trailing guest request bytes").into());
        }
        Ok(request)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum ReplyStatus {
    Ok = 0,
    Resnapshot = 1,
    Ended = 2,
}

#[derive(Clone)]
pub struct Invite {
    addr: EndpointAddr,
    token: [u8; TOKEN_BYTES],
}
impl Invite {
    /// Accepts explicit loopback endpoints only. No relay or ID-only action.
    pub fn new(addr: EndpointAddr, token: [u8; TOKEN_BYTES]) -> Result<Self> {
        if addr.relay_urls().next().is_some()
            || addr.ip_addrs().count() != 1
            || addr.addrs.len() != 1
            || !addr
                .ip_addrs()
                .all(|addr| addr.ip().is_loopback() && addr.port() != 0)
        {
            return Err(invalid("guest transport requires one explicit loopback address").into());
        }
        Ok(Self { addr, token })
    }
    pub fn endpoint_addr(&self) -> &EndpointAddr {
        &self.addr
    }
}

async fn bind(accept: bool) -> Result<Endpoint> {
    Ok(Endpoint::builder(presets::Minimal)
        .clear_ip_transports()
        .bind_addr("127.0.0.1:0")?
        .relay_mode(RelayMode::Disabled)
        .transport_config(
            QuicTransportConfig::builder()
                .max_concurrent_bidi_streams(u32::from(accept).into())
                .max_concurrent_uni_streams(0u32.into())
                .build(),
        )
        .alpns(if accept { vec![ALPN.to_vec()] } else { vec![] })
        .bind()
        .await?)
}

pub struct Host {
    endpoint: Endpoint,
    invite: Invite,
    task: JoinHandle<()>,
}
impl Host {
    pub async fn bind<F, Fut>(token: [u8; TOKEN_BYTES], handle: F) -> Result<Self>
    where
        F: Fn(Request, Responder) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<()>> + Send + 'static,
    {
        let endpoint = bind(true).await?;
        let socket = *endpoint
            .bound_sockets()
            .first()
            .ok_or(invalid("missing loopback bind"))?;
        let invite = Invite::new(EndpointAddr::new(endpoint.id()).with_ip_addr(socket), token)?;
        let runner = endpoint.clone();
        let handle = Arc::new(handle);
        let task = tokio::spawn(async move {
            let permits = Arc::new(Semaphore::new(MAX_CONNECTIONS));
            let mut tasks = JoinSet::new();
            loop {
                tokio::select! {
                    biased;
                    _ = tasks.join_next(), if !tasks.is_empty() => {}
                    incoming = runner.accept() => {
                        let Some(incoming) = incoming else { break };
                        let Ok(permit) = permits.clone().try_acquire_owned() else { incoming.refuse(); continue };
                        let handle = handle.clone();
                        tasks.spawn(async move {
                            let _permit = permit;
                            let _ = timeout(MAX_CONNECTION_AGE, async {
                                let conn = timeout(IO_WAIT, async { incoming.await }).await??;
                                let (send, mut recv) = timeout(IO_WAIT, conn.accept_bi()).await??;
                                let bytes = timeout(IO_WAIT, recv.read_to_end(MAX_REQUEST)).await??;
                                let request = Request::decode(&bytes, &token)?;
                                tokio::select! {
                                    _ = conn.closed() => {}
                                    status = handle(request, Responder { send, started: false }) => {
                                        status?;
                                        // SendStream drop schedules FIN. Retain the connection so
                                        // that final data can arrive before the last local handle drops.
                                        let _ = timeout(IO_WAIT, conn.closed()).await;
                                    }
                                }
                                Ok::<_, Box<dyn Error + Send + Sync>>(())
                            }).await;
                        });
                    }
                }
            }
        });
        Ok(Self {
            endpoint,
            invite,
            task,
        })
    }

    pub fn invite(&self) -> Invite {
        self.invite.clone()
    }
    pub async fn close(mut self) {
        self.endpoint.close().await;
        self.task.abort();
        let _ = (&mut self.task).await;
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub struct Responder {
    send: SendStream,
    started: bool,
}
impl Responder {
    pub async fn start(&mut self, status: ReplyStatus) -> Result<()> {
        if self.started {
            return Err(invalid("guest reply already started").into());
        }
        timeout(IO_WAIT, self.send.write_all(&[status as u8])).await??;
        self.started = true;
        Ok(())
    }
    pub async fn frame(&mut self, bytes: &[u8]) -> Result<()> {
        if !self.started || bytes.is_empty() || bytes.len() > MAX_FRAME_BYTES {
            return Err(invalid("invalid guest frame").into());
        }
        let size = (bytes.len() as u32).to_be_bytes();
        // Coalesce small frames in QUIC's send buffer, without copying payloads.
        timeout(IO_WAIT, async {
            self.send.write_all(&size).await?;
            self.send.write_all(bytes).await
        })
        .await??;
        Ok(())
    }
}

pub struct Guest {
    endpoint: Endpoint,
}
impl Guest {
    pub async fn bind() -> Result<Self> {
        Ok(Self {
            endpoint: bind(false).await?,
        })
    }

    pub async fn request(&self, invite: &Invite, request: Request) -> Result<GuestStream> {
        let bytes = request.encode(&invite.token)?;
        timeout(IO_WAIT, async {
            let conn = self.endpoint.connect(invite.addr.clone(), ALPN).await?;
            let (mut send, mut recv) = conn.open_bi().await?;
            send.write_all(&bytes).await?;
            send.finish()?;
            let mut status = [0];
            recv.read_exact(&mut status).await?;
            let status = match status[0] {
                0 => ReplyStatus::Ok,
                1 => ReplyStatus::Resnapshot,
                2 => ReplyStatus::Ended,
                _ => return Err(invalid("unknown guest reply status").into()),
            };
            Ok(GuestStream {
                conn,
                recv,
                status,
                finished: false,
            })
        })
        .await?
    }

    pub async fn close(self) {
        self.endpoint.close().await;
    }
}

pub struct GuestStream {
    conn: Connection,
    recv: RecvStream,
    pub status: ReplyStatus,
    finished: bool,
}
impl GuestStream {
    /// Dropping the stream abandons the request. A cancelled frame read must
    /// also discard the stream (a partial frame might already have been read).
    pub async fn next_frame(&mut self) -> Result<Option<Vec<u8>>> {
        if self.finished {
            return Ok(None);
        }
        let mut length = [0; 4];
        if self.recv.read(&mut length[..1]).await?.is_none() {
            self.finished = true;
            self.conn.close(0u32.into(), b"done");
            return Ok(None);
        }
        self.recv.read_exact(&mut length[1..]).await?;
        let length = u32::from_be_bytes(length) as usize;
        if length == 0 || length > MAX_FRAME_BYTES {
            return Err(invalid("invalid guest frame size").into());
        }
        let mut frame = vec![0; length];
        self.recv.read_exact(&mut frame).await?;
        Ok(Some(frame))
    }
}
impl Drop for GuestStream {
    fn drop(&mut self) {
        self.conn.close(0u32.into(), b"done");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wire_roundtrip_supports_exact_contract_boundaries() {
        let token = [2; TOKEN_BYTES];
        let request = Request::History {
            generation: "a".repeat(MAX_GENERATION),
            at: u64::MAX,
            before: "_".repeat(MAX_PAGE_TOKEN),
        };
        let mut encoded = request.encode(&token).unwrap();
        assert_eq!(encoded.len(), MAX_REQUEST);
        assert_eq!(Request::decode(&encoded, &token).unwrap(), request);
        encoded.push(0);
        assert!(Request::decode(&encoded, &token).is_err());
        assert!(
            Request::Events {
                generation: "_".into(),
                after: 0
            }
            .encode(&token)
            .is_err()
        );
    }

    #[tokio::test]
    async fn endpoint_rejects_wrong_alpn_and_never_dispatches_trailing_bytes() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let count = Arc::new(AtomicUsize::new(0));
        let hits = count.clone();
        let token = [1; TOKEN_BYTES];
        let host = Host::bind(token, move |_, _| {
            hits.fetch_add(1, Ordering::Relaxed);
            async { Ok(()) }
        })
        .await
        .unwrap();
        let endpoint = bind(false).await.unwrap();
        let invite = host.invite();
        let incorrect_protocol = timeout(
            IO_WAIT,
            endpoint.connect(invite.addr.clone(), b"ev/other/1"),
        )
        .await
        .unwrap();
        assert!(incorrect_protocol.is_err());
        let conn = endpoint.connect(invite.addr, ALPN).await.unwrap();
        let (mut send, mut recv) = conn.open_bi().await.unwrap();
        let mut bad = Request::Snapshot.encode(&token).unwrap();
        bad.extend_from_slice(&[0]);
        send.write_all(&bad).await.unwrap();
        send.finish().unwrap();
        let result = timeout(IO_WAIT, recv.read_exact(&mut [0])).await.unwrap();
        assert!(result.is_err());
        assert_eq!(count.load(Ordering::Relaxed), 0);
        endpoint.close().await;
        host.close().await;
    }
}

#[cfg(all(test, feature = "relay-witness"))]
mod relay_witness;
