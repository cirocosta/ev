//! Guest-side workspace admission. The host connects over vsock; there is no guest EV API.
use crate::{Error, Result};
use ev_vm::pool::{Generation, wire};
use ev_vm::proxy::GuestListener;
use std::fs;
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::DirBuilderExt as _;
use std::path::Path;
use std::time::{Duration, Instant};

const HOST_CID: u32 = 2;
const IMPORT: u8 = 1;
const ACCEPTED: u8 = 1;
const MAX_ARCHIVE: u64 = 64 << 30;
const TRANSFER: Duration = Duration::from_secs(120);

pub(super) fn run() -> Result<()> {
    let cmdline = fs::read_to_string("/proc/cmdline")?;
    let generation = Generation::from_guest_cmdline(&cmdline).map_err(message)?;
    let root = Path::new("/data/ev-microvm");
    // A fresh guest must own this directory. Never adopt a base image's workspace.
    fs::DirBuilder::new().mode(0o700).create(root)?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let listener = GuestListener::bind(wire::PORT).map_err(message)?;
            loop {
                let (mut stream, peer) = listener.accept().await?;
                if peer != HOST_CID || wire::hello(&mut stream, &generation).await.is_err() {
                    continue;
                }
                let stream = stream.into_std()?;
                let result = tokio::task::spawn_blocking(move || serve_import(root, stream))
                    .await
                    .map_err(message)?;
                if let Err(error) = result {
                    eprintln!("microVM guest import: {error}");
                }
            }
        })
}

fn message(error: impl std::fmt::Display) -> Error {
    Error::Message(error.to_string())
}

fn serve_import(root: &Path, mut socket: std::os::unix::net::UnixStream) -> Result<()> {
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    socket.set_write_timeout(Some(Duration::from_secs(5)))?;
    let deadline = Instant::now() + TRANSFER;
    let mut input = Timed {
        source: &mut socket,
        deadline,
    };
    let mut header = [0; 9];
    input.read_exact(&mut header)?;
    if header[0] != IMPORT {
        return Err(Error::Message("unsupported microVM guest operation".into()));
    }
    let count = u64::from_be_bytes(header[1..].try_into().expect("8 length bytes"));
    import(root, input, count)?;
    socket.write_all(&[ACCEPTED])?;
    Ok(())
}

struct Timed<R> {
    source: R,
    deadline: Instant,
}

impl<R: io::Read> io::Read for Timed<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if Instant::now() >= self.deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.source.read(buf)
    }
}

fn import(root: &Path, input: impl io::Read, count: u64) -> Result<()> {
    if count == 0 || count > MAX_ARCHIVE {
        return Err(Error::Message(
            "invalid microVM workspace archive size".into(),
        ));
    }
    let workspace = root.join("workspace");
    if workspace.try_exists()? {
        return Err(Error::Message("microVM workspace already admitted".into()));
    }
    let staged = root.join("incoming");
    fs::create_dir(&staged)?;
    let result = (|| {
        let mut bounded = input.take(count);
        ev_store::volume::import_dir(&mut bounded, &staged, true).map_err(message)?;
        if bounded.limit() != 0 {
            return Err(Error::Message(
                "incomplete microVM workspace archive".into(),
            ));
        }
        fs::rename(&staged, &workspace)?;
        Ok(())
    })();
    if result.is_err() {
        fs::remove_dir_all(&staged)?;
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "requires real KVM and EV_MICROVM_WORKER_CONFIG for an offline supervisor image"]
    async fn live_admits_a_workspace_over_vsock() {
        use std::num::NonZeroUsize;
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

        let config =
            std::env::var_os("EV_MICROVM_WORKER_CONFIG").expect("set EV_MICROVM_WORKER_CONFIG");
        let config: ev_vm::Config =
            serde_json::from_reader(fs::File::open(config).unwrap()).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let pool = ev_vm::pool::Pool::open(&temp.path().join("pool"), NonZeroUsize::MIN).unwrap();
        let then = Instant::now();
        let deadline = then + Duration::from_secs(90);
        let launch = pool.launch_vm(&config, 2 << 30, &|| Instant::now() >= deadline);
        let result = async {
            let generation = launch?;
            let mut link = loop {
                match pool.connect_supervisor(&generation).await {
                    Ok(link) => break link,
                    Err(e) if Instant::now() >= deadline => return Err(e.into()),
                    Err(_) => tokio::time::sleep(Duration::from_millis(25)).await,
                }
            };
            println!("generation handshake in {:?}", then.elapsed());
            let source = tempfile::tempdir()?;
            fs::write(source.path().join("sentinel"), b"guest input")?;
            let mut archive = Vec::new();
            ev_store::volume::export_dir(source.path(), &BTreeSet::new(), &mut archive)?;
            let started = Instant::now();
            tokio::time::timeout(Duration::from_secs(10), async {
                link.write_u8(IMPORT).await?;
                link.write_u64(archive.len() as u64).await?;
                link.write_all(&archive).await?;
                assert_eq!(link.read_u8().await?, ACCEPTED);
                Ok::<(), io::Error>(())
            })
            .await??;
            println!(
                "admitted {} bytes in {:?}",
                archive.len(),
                started.elapsed()
            );
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        }
        .await;
        for generation in pool.generations().unwrap() {
            pool.reap(&generation).unwrap();
        }
        result.unwrap();
        assert_eq!(pool.generations().unwrap(), []);
    }

    #[test]
    fn only_one_complete_archive_is_admitted() {
        let source = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        fs::write(source.path().join("sentinel"), b"guest input").unwrap();
        let mut archive = Vec::new();
        ev_store::volume::export_dir(source.path(), &BTreeSet::new(), &mut archive).unwrap();
        let len = archive.len() as u64;
        assert!(import(root.path(), &archive[..archive.len() - 1], len).is_err());
        assert!(!root.path().join("workspace").exists());
        assert!(import(root.path(), archive.as_slice(), len + 1).is_err());
        assert!(!root.path().join("workspace").exists());
        import(root.path(), archive.as_slice(), len).unwrap();
        assert_eq!(
            fs::read(root.path().join("workspace/sentinel")).unwrap(),
            b"guest input"
        );
        assert!(import(root.path(), archive.as_slice(), len).is_err());
    }
}
