//! Generation handshake for the guest supervisor, not the legacy VM API.
use super::{Generation, Pool};
use std::io;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::UnixStream;

pub const PORT: u32 = 8001;
pub const VERSION: u16 = 1;
const ID_BYTES: usize = 43;
const MAGIC: &[u8; 4] = b"EVVM";
const DEADLINE: Duration = Duration::from_secs(3);
pub(super) const BOOT_KEY: &str = "ev_microvm_generation=";

impl Generation {
    /// Read the host-selected generation from the guest's kernel command line.
    pub fn from_guest_cmdline(cmdline: &str) -> super::Result<Self> {
        let mut values = cmdline
            .split_ascii_whitespace()
            .filter_map(|arg| arg.strip_prefix(BOOT_KEY));
        let value = values
            .next()
            .ok_or("missing microVM generation in guest boot arguments")?;
        if values.next().is_some() {
            return Err("duplicate microVM generation in guest boot arguments".into());
        }
        Self::parse(value)
    }
}

impl Pool {
    /// Connect to a compatible supervisor for the expected generation. This
    /// is not a worker link; workspace admission must follow the handshake.
    pub async fn connect_supervisor(&self, generation: &Generation) -> io::Result<UnixStream> {
        let mut stream = crate::proxy::connect(&self.vsock_path(generation), PORT).await?;
        expect_hello(&mut stream, generation).await?;
        Ok(stream)
    }
}

/// A guest writes its actual boot identity before reading any request.
pub async fn hello(
    stream: &mut (impl AsyncWrite + Unpin),
    generation: &Generation,
) -> io::Result<()> {
    tokio::time::timeout(DEADLINE, async {
        stream.write_all(MAGIC).await?;
        stream.write_u16(VERSION).await?;
        stream.write_all(generation.name().as_bytes()).await?;
        stream.flush().await
    })
    .await
    .map_err(|_| io::ErrorKind::TimedOut)?
}

async fn expect_hello(
    stream: &mut (impl AsyncRead + Unpin),
    generation: &Generation,
) -> io::Result<()> {
    tokio::time::timeout(DEADLINE, async {
        let mut magic = [0; 4];
        stream.read_exact(&mut magic).await?;
        if &magic != MAGIC {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "not a microVM supervisor",
            ));
        }
        let version = stream.read_u16().await?;
        if version != VERSION {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("microVM protocol version {version}, expected {VERSION}"),
            ));
        }
        let mut actual = [0; ID_BYTES];
        stream.read_exact(&mut actual).await?;
        if actual != generation.name().as_bytes() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "microVM supervisor generation mismatch",
            ));
        }
        Ok(())
    })
    .await
    .map_err(|_| io::ErrorKind::TimedOut)?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn generation() -> Generation {
        Generation::parse("ev-microvm-18cad40a40504ac2a80f879c2ecaaf03").unwrap()
    }

    #[tokio::test]
    async fn exact_hello_leaves_following_bytes_unread() {
        let (mut host, mut guest) = tokio::io::duplex(128);
        hello(&mut guest, &generation()).await.unwrap();
        guest.write_all(b"next").await.unwrap();
        expect_hello(&mut host, &generation()).await.unwrap();
        let mut next = [0; 4];
        host.read_exact(&mut next).await.unwrap();
        assert_eq!(&next, b"next");
    }

    #[tokio::test]
    async fn rejects_wrong_version_wrong_generation_and_truncation() {
        for (version, id, expected) in [
            (
                VERSION + 1,
                generation().name().to_owned(),
                io::ErrorKind::InvalidData,
            ),
            (
                VERSION,
                "ev-microvm-28cad40a40504ac2a80f879c2ecaaf03".to_owned(),
                io::ErrorKind::InvalidData,
            ),
            (
                VERSION,
                "ev-microvm-".to_owned(),
                io::ErrorKind::UnexpectedEof,
            ),
        ] {
            let (mut host, mut guest) = tokio::io::duplex(128);
            guest.write_all(MAGIC).await.unwrap();
            guest.write_u16(version).await.unwrap();
            guest.write_all(id.as_bytes()).await.unwrap();
            drop(guest);
            assert_eq!(
                expect_hello(&mut host, &generation())
                    .await
                    .unwrap_err()
                    .kind(),
                expected
            );
        }
    }

    #[test]
    fn boot_identity_must_be_unique_and_canonical() {
        let id = generation();
        let key = format!("{BOOT_KEY}{}", id.name());
        assert_eq!(
            Generation::from_guest_cmdline(&format!("console=ttyS0 {key}")).unwrap(),
            id
        );
        assert!(Generation::from_guest_cmdline(&format!("{key} {key}")).is_err());
        assert!(Generation::from_guest_cmdline("quiet").is_err());
    }
}
