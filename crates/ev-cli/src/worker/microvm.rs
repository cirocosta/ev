//! Guest-side workspace admission. The host connects over vsock; there is no guest EV API.
use crate::{Error, Result};
use ev_vm::pool::{Generation, wire};
use ev_vm::proxy::GuestListener;
use std::fs;
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::DirBuilderExt as _;
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};

const HOST_CID: u32 = 2;
const IMPORT: u8 = 1;
const TOOLS: u8 = 2;
const WORKER_ID: u32 = 1000;
const ACCEPTED: u8 = 1;
const RECEIPT_BYTES: usize = 36;
const MAX_ARCHIVE: u64 = 64 << 30;
const TRANSFER: Duration = Duration::from_secs(120);

pub(super) fn run() -> Result<()> {
    let cmdline = fs::read_to_string("/proc/cmdline")?;
    let generation = Generation::from_guest_cmdline(&cmdline).map_err(message)?;
    let root = Path::new("/data/ev-microvm");
    // A fresh guest must own this directory. Never adopt a base image's workspace.
    fs::DirBuilder::new().mode(0o711).create(root)?;
    let socket_dir = root.join("tools");
    fs::DirBuilder::new().mode(0o700).create(&socket_dir)?;
    grant(&socket_dir)?;
    let worker_socket = socket_dir.join("worker.sock");
    let group = Path::new("/sys/fs/cgroup/ev-workload");
    fs::create_dir(group)?;
    // Refuse to admit a workload unless this guest supports process fencing.
    fs::OpenOptions::new()
        .write(true)
        .open(group.join("cgroup.kill"))?;
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(async {
            let listener = GuestListener::bind(wire::PORT).map_err(message)?;
            let mut worker = None;
            let mut receipt = None;
            let mut sealed = false;
            let mut relay = None;
            let mut final_bytes = None;
            loop {
                let (mut stream, peer) = listener.accept().await?;
                if peer != HOST_CID || wire::hello(&mut stream, &generation).await.is_err() {
                    continue;
                }
                let request = tokio::time::timeout(Duration::from_secs(5), stream.read_u8()).await;
                let result = match request {
                    Ok(Ok(IMPORT)) => {
                        let stream = stream.into_std()?;
                        match tokio::task::spawn_blocking(move || serve_import(root, stream, grant))
                            .await
                            .map_err(message)?
                        {
                            Ok((mut stream, imported)) => {
                                receipt = Some(imported);
                                // A path alone cannot authorize tools. Only the caller that
                                // received this generation's full receipt may attach.
                                stream.write_all(&imported).map_err(Into::into)
                            }
                            Err(error) => Err(error),
                        }
                    }
                    Ok(Ok(TOOLS)) => {
                        if sealed
                            || relay
                                .as_ref()
                                .is_some_and(|task: &tokio::task::JoinHandle<()>| {
                                    !task.is_finished()
                                })
                            || !confirm_receipt(&mut stream, receipt.as_ref()).await
                        {
                            continue;
                        }
                        serve_tools(root, group, &worker_socket, &mut worker, stream)
                            .await
                            .map(|task| relay = Some(task))
                    }
                    Ok(Ok(operation @ (wire::CHECKPOINT | wire::FINAL_EXPORT))) => {
                        if !confirm_receipt(&mut stream, receipt.as_ref()).await {
                            continue;
                        }
                        if operation == wire::FINAL_EXPORT {
                            sealed = true;
                            if let Some(task) = relay.take() {
                                task.abort();
                            }
                            final_export(root, group, &mut worker, &mut final_bytes, stream).await
                        } else if sealed {
                            continue;
                        } else {
                            export(root, false, stream).await
                        }
                    }
                    _ => continue,
                };
                if let Err(error) = result {
                    eprintln!("microVM guest operation: {error}");
                }
            }
        })
}

fn grant(path: &Path) -> io::Result<()> {
    use rustix::fs::{AtFlags, CWD, chownat};
    use rustix::process::{Gid, Uid};
    if fs::symlink_metadata(path)?.is_dir() {
        for entry in fs::read_dir(path)? {
            grant(&entry?.path())?;
        }
    }
    chownat(
        CWD,
        path,
        Some(Uid::from_raw(WORKER_ID)),
        Some(Gid::from_raw(WORKER_ID)),
        AtFlags::SYMLINK_NOFOLLOW,
    )?;
    Ok(())
}

async fn serve_tools(
    root: &Path,
    group: &Path,
    worker_socket: &Path,
    worker: &mut Option<Child>,
    mut stream: tokio::net::UnixStream,
) -> Result<tokio::task::JoinHandle<()>> {
    let workspace = root.join("workspace");
    if !workspace.is_dir() {
        return Err(Error::Message(
            "microVM tools require a completed import".into(),
        ));
    }
    if worker.is_none() {
        let procs = fs::OpenOptions::new()
            .write(true)
            .open(group.join("cgroup.procs"))?;
        let mut command = Command::new(std::env::current_exe()?);
        // SAFETY: the child writes to a preopened descriptor before exec;
        // only async-signal-safe syscalls run in the pre-exec callback.
        #[allow(unsafe_code)]
        unsafe {
            command.pre_exec(move || {
                if rustix::io::write(&procs, b"0")? != 1 {
                    return Err(io::ErrorKind::WriteZero.into());
                }
                Ok(())
            });
        }
        *worker = Some(
            command
                .args(["worker", "serve", "--socket"])
                .arg(worker_socket)
                .arg(&workspace)
                .env_clear()
                .env(super::SUPERVISED, "1")
                .env("HOME", &workspace)
                .env("PATH", "/usr/bin:/bin")
                .env("SHELL", "/bin/bash")
                .uid(WORKER_ID)
                .gid(WORKER_ID)
                .stdin(Stdio::null())
                .spawn()?,
        );
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut tools = loop {
        match tokio::net::UnixStream::connect(worker_socket).await {
            Ok(tools) => break tools,
            Err(error) if Instant::now() >= deadline => return Err(error.into()),
            Err(_) => {
                if let Some(exit) = worker.as_mut().expect("spawned worker").try_wait()? {
                    return Err(Error::Message(format!("microVM worker exited: {exit}")));
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(5), stream.write_u8(ACCEPTED))
        .await
        .map_err(message)??;
    Ok(tokio::spawn(async move {
        let _ = tokio::io::copy_bidirectional(&mut stream, &mut tools).await;
    }))
}

async fn final_export(
    root: &Path,
    group: &Path,
    worker: &mut Option<Child>,
    cached: &mut Option<StagedExport>,
    stream: tokio::net::UnixStream,
) -> Result<()> {
    if cached.is_none() {
        fs::write(group.join("cgroup.kill"), b"1")?;
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if fs::read_to_string(group.join("cgroup.events"))?
                .lines()
                .any(|line| line == "populated 0")
            {
                break;
            }
            if Instant::now() >= deadline {
                return Err(io::Error::from(io::ErrorKind::TimedOut).into());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        if let Some(mut child) = worker.take() {
            child.wait()?;
        }
        *cached = Some(stage_export(root, true).await?);
    }
    send_export(stream, cached.as_ref().expect("staged final export")).await
}

async fn export(root: &Path, final_copy: bool, stream: tokio::net::UnixStream) -> Result<()> {
    let bytes = stage_export(root, final_copy).await?;
    send_export(stream, &bytes).await
}

enum StagedExport {
    Complete(Vec<u8>),
    TooLarge,
}

async fn stage_export(root: &Path, final_copy: bool) -> Result<StagedExport> {
    let workspace = root.join("workspace");
    tokio::task::spawn_blocking(move || {
        let mut output = Archive::default();
        let ignored = ev_store::volume::git_ignored(&workspace);
        let result = if final_copy {
            ev_store::volume::export_dir(&workspace, &ignored, &mut output)
        } else {
            ev_store::volume::snapshot_dir(&workspace, &ignored, &mut output)
        };
        if output.overflow {
            return Ok(StagedExport::TooLarge);
        }
        result.map_err(message)?;
        Ok(StagedExport::Complete(output.bytes))
    })
    .await
    .map_err(message)?
}

#[derive(Default)]
struct Archive {
    bytes: Vec<u8>,
    overflow: bool,
}
impl io::Write for Archive {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > wire::EXPORT_LIMIT - self.bytes.len() {
            self.overflow = true;
            return Err(io::Error::other("microVM export exceeds size limit"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

async fn send_export(mut stream: tokio::net::UnixStream, staged: &StagedExport) -> Result<()> {
    tokio::time::timeout(Duration::from_secs(25), async {
        let StagedExport::Complete(bytes) = staged else {
            return stream.write_u32(wire::EXPORT_TOO_LARGE).await;
        };
        stream
            .write_u32(u32::try_from(bytes.len()).map_err(io::Error::other)?)
            .await?;
        stream.write_all(bytes).await?;
        stream.write_u8(ACCEPTED).await
    })
    .await
    .map_err(message)??;
    Ok(())
}

fn message(error: impl std::fmt::Display) -> Error {
    Error::Message(error.to_string())
}

type Receipt = [u8; RECEIPT_BYTES];

async fn confirm_receipt(
    stream: &mut (impl tokio::io::AsyncRead + Unpin),
    receipt: Option<&Receipt>,
) -> bool {
    let Some(receipt) = receipt else { return false };
    let mut received = [0; RECEIPT_BYTES];
    matches!(
        tokio::time::timeout(Duration::from_secs(5), stream.read_exact(&mut received)).await,
        Ok(Ok(_))
    ) && &received == receipt
}

fn serve_import(
    root: &Path,
    mut socket: std::os::unix::net::UnixStream,
    authorize: impl FnOnce(&Path) -> io::Result<()>,
) -> Result<(std::os::unix::net::UnixStream, Receipt)> {
    socket.set_nonblocking(false)?;
    socket.set_read_timeout(Some(Duration::from_secs(5)))?;
    socket.set_write_timeout(Some(Duration::from_secs(5)))?;
    let deadline = Instant::now() + TRANSFER;
    let mut input = Timed {
        source: &mut socket,
        deadline,
    };
    let mut header = [0; 8];
    input.read_exact(&mut header)?;
    let uuid = fs::read_to_string("/proc/sys/kernel/random/uuid")?;
    let receipt = uuid.trim().as_bytes().try_into().map_err(message)?;
    import(root, input, u64::from_be_bytes(header), authorize)?;
    Ok((socket, receipt))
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

fn import(
    root: &Path,
    input: impl io::Read,
    count: u64,
    authorize: impl FnOnce(&Path) -> io::Result<()>,
) -> Result<()> {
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
        authorize(&staged)?;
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

    #[tokio::test]
    async fn oversized_workspace_stages_no_archive() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        fs::create_dir(&workspace).unwrap();
        fs::File::create(workspace.join("oversized"))
            .unwrap()
            .set_len(wire::EXPORT_LIMIT as u64 + 1)
            .unwrap();
        assert!(matches!(
            stage_export(root.path(), true).await.unwrap(),
            StagedExport::TooLarge
        ));
    }

    #[tokio::test(flavor = "current_thread")]
    #[ignore = "requires real KVM and EV_MICROVM_WORKER_CONFIG for an offline supervisor image"]
    async fn live_admits_a_workspace_over_vsock() {
        use std::num::NonZeroUsize;
        use tokio::io::AsyncBufReadExt as _;

        let config =
            std::env::var_os("EV_MICROVM_WORKER_CONFIG").expect("set EV_MICROVM_WORKER_CONFIG");
        let config: ev_vm::Config =
            serde_json::from_reader(fs::File::open(config).unwrap()).unwrap();
        let temp = tempfile::tempdir().unwrap();
        let pool = std::sync::Arc::new(
            ev_vm::pool::Pool::open(&temp.path().join("pool"), NonZeroUsize::MIN).unwrap(),
        );
        let then = Instant::now();
        let deadline = then + Duration::from_secs(90);
        let launch = pool.launch_vm(&config, 2 << 30, &|| Instant::now() >= deadline);
        let result = async {
            let generation = launch?;
            loop {
                match pool.connect_supervisor(&generation).await {
                    Ok(_) => break,
                    Err(e) if Instant::now() >= deadline => return Err(e.into()),
                    Err(_) => tokio::time::sleep(Duration::from_millis(25)).await,
                }
            }
            println!("generation handshake in {:?}", then.elapsed());
            let source = tempfile::tempdir()?;
            fs::write(source.path().join("sentinel"), b"guest input")?;
            let mut archive = Vec::new();
            ev_store::volume::export_dir(source.path(), &BTreeSet::new(), &mut archive)?;
            let started = Instant::now();
            let admission = pool.admit_workspace(&generation, &mut archive.as_slice(), archive.len() as u64, &tokio_util::sync::CancellationToken::new()).await?;
            println!(
                "admitted {} bytes in {:?}",
                archive.len(),
                started.elapsed()
            );
            let first = Instant::now();
            let mut tools = pool.connect_tools(&admission).await?;
            let reply = tokio::time::timeout(Duration::from_secs(10), async {
                tools.write_all(b"{\"type\":\"call\",\"id\":1,\"call\":{\"name\":\"shell\",\"arguments\":{\"command\":\"id -u; cat sentinel; echo guest-write > written; cat written\"}}}\n").await?;
                let mut reply = String::new();
                tokio::io::BufReader::new(&mut tools).read_line(&mut reply).await?;
                Ok::<_, io::Error>(reply)
            }).await??;
            let reply: serde_json::Value = serde_json::from_str(&reply)?;
            let text = reply["text"].as_str().ok_or("missing worker text")?;
            let shell: serde_json::Value = serde_json::from_str(text)?;
            if shell["output"] != "1000\nguest inputguest-write\n" || reply["failed"] != false {
                return Err(format!("unexpected worker result: {reply}").into());
            }
            println!("first guest tool result in {:?}", first.elapsed());
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        }
        .await;
        for generation in pool.generations().unwrap() {
            pool.reap(&generation).unwrap();
        }
        result.unwrap();
        assert_eq!(pool.generations().unwrap(), []);
    }

    #[tokio::test]
    async fn losing_receipt_after_publish_never_authorizes_tools() {
        let source = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        fs::write(source.path().join("sentinel"), b"before ack").unwrap();
        let mut archive = Vec::new();
        ev_store::volume::export_dir(source.path(), &BTreeSet::new(), &mut archive).unwrap();
        let (peer, guest) = std::os::unix::net::UnixStream::pair().unwrap();
        let len = archive.len() as u64;
        (&peer).write_all(&len.to_be_bytes()).unwrap();
        (&peer).write_all(&archive).unwrap();
        // serve_import returns at the publication barrier, before sending anything.
        let (mut guest, receipt) = serve_import(root.path(), guest, |_| Ok(())).unwrap();
        assert_eq!(
            fs::read(root.path().join("workspace/sentinel")).unwrap(),
            b"before ack"
        );
        drop(peer);
        assert!(guest.write_all(&receipt).is_err());
        let (mut caller, mut guest) = tokio::io::duplex(128);
        caller.write_all(&[0; RECEIPT_BYTES]).await.unwrap();
        assert!(!confirm_receipt(&mut guest, Some(&receipt)).await);
        assert!(import(root.path(), archive.as_slice(), len, |_| Ok(())).is_err());
    }

    #[test]
    fn only_one_complete_archive_is_admitted() {
        let source = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        fs::write(source.path().join("sentinel"), b"guest input").unwrap();
        let mut archive = Vec::new();
        ev_store::volume::export_dir(source.path(), &BTreeSet::new(), &mut archive).unwrap();
        let len = archive.len() as u64;
        let authorize = |_: &Path| Ok(());
        assert!(import(root.path(), &archive[..archive.len() - 1], len, authorize).is_err());
        assert!(!root.path().join("workspace").exists());
        assert!(import(root.path(), archive.as_slice(), len + 1, authorize).is_err());
        assert!(!root.path().join("workspace").exists());
        import(root.path(), archive.as_slice(), len, authorize).unwrap();
        assert_eq!(
            fs::read(root.path().join("workspace/sentinel")).unwrap(),
            b"guest input"
        );
        assert!(import(root.path(), archive.as_slice(), len, authorize).is_err());
    }
}
