//! Generation handshake for the guest supervisor, not the legacy VM API.
use super::{Generation, Pool};
use std::io::Write as _;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use std::{fs, io};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWrite, AsyncWriteExt as _};
use tokio::net::UnixStream;

pub const PORT: u32 = 8001;
pub const VERSION: u16 = 2;
pub const IMPORT: u8 = 1;
pub const TOOLS: u8 = 2;
pub const CHECKPOINT: u8 = 3;
pub const FINAL_EXPORT: u8 = 4;
pub const EXPORT_LIMIT: usize = 8 << 20;
pub const EXPORT_TOO_LARGE: u32 = u32::MAX;
pub const ACCEPTED: u8 = 1;
pub const RECEIPT_BYTES: usize = 36;
pub const MAX_ARCHIVE: u64 = 64 << 30;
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

/// Proof that this generation acknowledged a complete import. It is not
/// transferable to another generation and does not itself open a tool link.
pub struct Admission {
    generation: Generation,
    receipt: [u8; RECEIPT_BYTES],
}

impl Pool {
    /// Import once. On timeout, cancellation, or lost receipt, stop the
    /// exact generation before allowing the caller to try a fresh launch.
    /// The caller must await this method through cleanup, using `cancel`
    /// rather than dropping the future when the operation is interrupted.
    pub async fn admit_workspace(
        self: &Arc<Self>,
        generation: &Generation,
        source: &mut (impl AsyncRead + Unpin),
        size: u64,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> super::Result<Admission> {
        let result = tokio::select! {
            biased;
            () = cancel.cancelled() => Err(io::Error::from(io::ErrorKind::Interrupted)),
            result = tokio::time::timeout(Duration::from_secs(120), async {
                let mut link = self.connect_supervisor(generation).await?;
                send_archive(&mut link, source, size).await
            }) => result.unwrap_or_else(|_| Err(io::Error::from(io::ErrorKind::TimedOut))),
        };
        match result {
            Ok(receipt) => Ok(Admission {
                generation: generation.clone(),
                receipt,
            }),
            Err(error) => {
                let pool = self.clone();
                let generation = generation.clone();
                let name = generation.name().to_owned();
                match tokio::task::spawn_blocking(move || pool.reap(&generation)).await? {
                    Ok(()) => Err(format!("microVM import did not complete ({error}); reaped {name}").into()),
                    Err(cleanup) => Err(format!("microVM import did not complete ({error}); {name} still requires reap: {cleanup}").into()),
                }
            }
        }
    }

    /// Fetch a bounded, completed archive from the admitted generation.
    pub async fn export_workspace(
        &self,
        admission: &Admission,
        final_copy: bool,
        limit: usize,
    ) -> io::Result<Vec<u8>> {
        let mut link = self.connect_supervisor(&admission.generation).await?;
        tokio::time::timeout(Duration::from_secs(30), async {
            link.write_u8(if final_copy { FINAL_EXPORT } else { CHECKPOINT })
                .await?;
            link.write_all(&admission.receipt).await?;
            receive_archive(&mut link, limit).await
        })
        .await
        .map_err(|_| io::ErrorKind::TimedOut)?
    }

    pub async fn connect_tools(&self, admission: &Admission) -> io::Result<UnixStream> {
        let mut link = self.connect_supervisor(&admission.generation).await?;
        tokio::time::timeout(DEADLINE, async {
            link.write_u8(TOOLS).await?;
            link.write_all(&admission.receipt).await?;
            if link.read_u8().await? != ACCEPTED {
                return Err(io::Error::other("microVM worker admission refused"));
            }
            Ok(link)
        })
        .await
        .map_err(|_| io::ErrorKind::TimedOut)?
    }
}

async fn receive_archive(link: &mut (impl AsyncRead + Unpin), limit: usize) -> io::Result<Vec<u8>> {
    let size = link.read_u32().await?;
    if size == EXPORT_TOO_LARGE {
        return Err(io::Error::other(
            "microVM workspace exceeds export size limit; the last committed checkpoint is intact; discard the guest to release its slot",
        ));
    }
    let size = size as usize;
    if size == 0 || size > limit.min(EXPORT_LIMIT) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid microVM export size",
        ));
    }
    let mut bytes = vec![0; size];
    link.read_exact(&mut bytes).await?;
    if link.read_u8().await? != ACCEPTED {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "microVM export did not complete",
        ));
    }
    Ok(bytes)
}

async fn send_archive(
    link: &mut (impl AsyncRead + AsyncWrite + Unpin),
    source: &mut (impl AsyncRead + Unpin),
    size: u64,
) -> io::Result<[u8; RECEIPT_BYTES]> {
    if size == 0 || size > MAX_ARCHIVE {
        return Err(io::Error::other("invalid microVM archive size"));
    }
    link.write_u8(IMPORT).await?;
    link.write_u64(size).await?;
    if tokio::io::copy(&mut source.take(size), link).await? != size {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
    }
    let mut receipt = [0; RECEIPT_BYTES];
    link.read_exact(&mut receipt).await?;
    Ok(receipt)
}

pub(super) fn check_session_name(name: &str) -> super::Result<()> {
    if !name.strip_prefix("ev-").is_some_and(|id| {
        id.len() == 32
            && id
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    }) {
        return Err("invalid microVM session name".into());
    }
    Ok(())
}

pub(super) fn durable_file(dir: &Path, name: &str, bytes: &[u8]) -> super::Result<()> {
    let mut pending = tempfile::NamedTempFile::new_in(dir)?;
    pending.write_all(bytes)?;
    pending.as_file().sync_all()?;
    pending.persist(dir.join(name))?;
    super::sync_dir(dir)?;
    Ok(())
}

impl Pool {
    /// Recover a slot's session name and tool admission. Without a receipt,
    /// the adapter could not have admitted any tools before it stopped.
    pub fn session_binding(
        &self,
        generation: &Generation,
    ) -> super::Result<Option<(String, Option<Admission>)>> {
        let root = self.root.join(generation.name());
        let Some(name) = optional_file(&root.join("session"), 35)? else {
            return Ok(None);
        };
        let name = String::from_utf8(name)?;
        check_session_name(&name)?;
        let admission = optional_file(&root.join("receipt"), RECEIPT_BYTES)?
            .map(|bytes| {
                let receipt = bytes
                    .try_into()
                    .map_err(|_| "invalid durable microVM receipt")?;
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(Admission {
                    generation: generation.clone(),
                    receipt,
                })
            })
            .transpose()?;
        Ok(Some((name, admission)))
    }

    pub fn remember_admission(&self, admission: &Admission) -> super::Result<()> {
        durable_file(
            &self.root.join(admission.generation.name()),
            "receipt",
            &admission.receipt,
        )
    }

    /// Persist final-export loss before releasing the generation's slot.
    pub fn record_lost_final(&self, generation: &Generation) -> super::Result<()> {
        durable_file(
            &self.root,
            &format!("lost-final-{}", generation.name()),
            b"1",
        )
    }

    pub fn lost_final(&self, uid: &str) -> super::Result<bool> {
        let generation = Generation::parse(uid)?;
        Ok(optional_file(
            &self.root.join(format!("lost-final-{}", generation.name())),
            1,
        )?
        .is_some())
    }

    pub fn final_pending(&self, generation: &Generation) -> super::Result<bool> {
        Ok(optional_file(&self.root.join(generation.name()).join("final-pending"), 1)?.is_some())
    }

    pub fn mark_final_pending(&self, generation: &Generation) -> super::Result<()> {
        durable_file(&self.root.join(generation.name()), "final-pending", b"1")
    }

    pub fn final_committed(&self, uid: &str) -> super::Result<bool> {
        let generation = Generation::parse(uid)?;
        Ok(optional_file(
            &self.root.join(format!("saved-final-{}", generation.name())),
            1,
        )?
        .is_some())
    }

    /// Keep the saved outcome after reaping (including idle hibernation).
    pub fn mark_final_committed(&self, generation: &Generation) -> super::Result<()> {
        durable_file(
            &self.root,
            &format!("saved-final-{}", generation.name()),
            b"1",
        )
    }

    /// Check the bounded staged archive without reading it.
    pub fn has_final_archive(&self, generation: &Generation) -> super::Result<bool> {
        staged_archive_present(&self.root.join(generation.name()).join("final-archive"))
    }

    pub fn final_archive(&self, generation: &Generation) -> super::Result<Option<Vec<u8>>> {
        optional_file(
            &self.root.join(generation.name()).join("final-archive"),
            EXPORT_LIMIT,
        )
    }

    pub fn stage_final_archive(&self, generation: &Generation, bytes: &[u8]) -> super::Result<()> {
        if bytes.is_empty() || bytes.len() > EXPORT_LIMIT {
            return Err("invalid staged final export".into());
        }
        durable_file(&self.root.join(generation.name()), "final-archive", bytes)
    }

    /// Check the owned unit's cgroup. Missing is conclusive only while the
    /// same manager is reachable; callers still revoke the permit on reap.
    pub fn populated(&self, generation: &Generation) -> super::Result<bool> {
        let manager = super::Systemd::probe()?;
        if manager.slice != self.supervisor.slice {
            return Err("microVM manager changed".into());
        }
        let group = manager.slice.join(generation.unit());
        match fs::read_to_string(group.join("cgroup.events")) {
            Ok(events) if events.lines().any(|line| line == "populated 1") => Ok(true),
            Ok(events) if events.lines().any(|line| line == "populated 0") => Ok(false),
            Err(error) if error.kind() == io::ErrorKind::NotFound && !group.try_exists()? => {
                Ok(false)
            }
            Err(error) => Err(error.into()),
            Ok(_) => Err("microVM cgroup population is unknown".into()),
        }
    }
}

fn staged_archive_present(path: &Path) -> super::Result<bool> {
    match super::check_private(path, false) {
        Ok(()) => {
            let size = fs::symlink_metadata(path)?.len();
            if size == 0 || size > EXPORT_LIMIT as u64 {
                return Err("invalid staged final export size".into());
            }
            Ok(true)
        }
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            Ok(false)
        }
        Err(error) => Err(error),
    }
}

#[cfg(test)]
#[test]
fn staged_archive_probe_checks_metadata() {
    use std::os::unix::fs::OpenOptionsExt as _;

    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("archive");
    assert!(!staged_archive_present(&path).unwrap());
    let file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    assert!(staged_archive_present(&path).is_err());
    file.set_len(1).unwrap();
    assert!(staged_archive_present(&path).unwrap());
    file.set_len(EXPORT_LIMIT as u64 + 1).unwrap();
    assert!(staged_archive_present(&path).is_err());
    let link = root.path().join("link");
    std::os::unix::fs::symlink(&path, &link).unwrap();
    assert!(staged_archive_present(&link).is_err());
}

fn optional_file(path: &Path, limit: usize) -> super::Result<Option<Vec<u8>>> {
    match super::check_private(path, false) {
        Ok(()) => {
            use std::io::Read as _;
            let mut bytes = Vec::new();
            fs::File::open(path)?
                .take(limit as u64 + 1)
                .read_to_end(&mut bytes)?;
            if bytes.len() > limit {
                return Err("microVM recovery file exceeds size limit".into());
            }
            Ok(Some(bytes))
        }
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(error) => Err(error),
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
    async fn export_requires_both_whole_payload_and_completion() {
        for reply in [
            b"\0\0\0\x03ab".as_slice(),
            b"\0\0\0\x03abc",
            b"\0\0\0\x03abc\0",
            b"\xff\xff\xff\xff",
        ] {
            assert!(
                receive_archive(&mut &reply[..], EXPORT_LIMIT)
                    .await
                    .is_err()
            );
        }
        assert_eq!(
            receive_archive(&mut &b"\0\0\0\x03abc\x01"[..], EXPORT_LIMIT)
                .await
                .unwrap(),
            b"abc"
        );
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

    #[tokio::test]
    #[ignore = "requires local systemd user manager and cgroup v2"]
    async fn lost_import_receipt_releases_the_exact_slot() {
        use std::num::NonZeroUsize;
        let root = tempfile::tempdir().unwrap();
        let pool = Arc::new(Pool::open(&root.path().join("pool"), NonZeroUsize::MIN).unwrap());
        let prepare = |_: &Generation, _: &std::path::Path| {
            Ok(super::super::Launch {
                program: "/usr/bin/sleep".into(),
                args: vec!["12".into()],
            })
        };
        let generation = pool.launch(prepare).unwrap();
        let socket = pool.vsock_path(&generation);
        std::fs::create_dir(socket.parent().unwrap()).unwrap();
        let listener = tokio::net::UnixListener::bind(socket).unwrap();
        let fake = async {
            let (mut guest, _) = listener.accept().await.unwrap();
            let mut connect = [0; 13];
            guest.read_exact(&mut connect).await.unwrap();
            assert_eq!(&connect, b"CONNECT 8001\n");
            guest.write_all(b"OK 1234\n").await.unwrap();
            hello(&mut guest, &generation).await.unwrap();
            assert_eq!(guest.read_u8().await.unwrap(), IMPORT);
            assert_eq!(guest.read_u64().await.unwrap(), 3);
            let mut staged = [0; 3];
            guest.read_exact(&mut staged).await.unwrap();
            assert_eq!(&staged, b"tar");
            assert_eq!(
                pool.generations().unwrap(),
                std::slice::from_ref(&generation)
            );
            // Simulate publication followed by a broken channel before ACK.
            drop(guest);
        };
        let cancel = tokio_util::sync::CancellationToken::new();
        let mut archive = b"tar".as_slice();
        let (result, ()) = tokio::join!(
            pool.admit_workspace(&generation, &mut archive, 3, &cancel),
            fake
        );
        assert!(result.err().unwrap().to_string().contains("reaped"));
        assert_eq!(pool.generations().unwrap(), []);
        let replacement = pool.launch(prepare).unwrap();
        pool.reap(&generation).unwrap();
        assert_eq!(
            pool.generations().unwrap(),
            std::slice::from_ref(&replacement)
        );
        pool.reap(&replacement).unwrap();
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
