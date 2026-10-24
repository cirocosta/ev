use super::{Config, Error, Exit};
use crate::fsutil::{self, Directory};
use command_fds::{CommandFdExt, FdMapping};
use ev_protocol::machine::FileIdentity;
use rustix::fs::{FlockOperation, OFlags, flock};
use std::fs::File;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::{Arc, mpsc};
use std::time::Duration;
use tokio::sync::{oneshot, watch};
use tokio_util::sync::CancellationToken;

mod api;
mod identity;
pub use identity::{RuntimeEvidence, observe_process, terminate_orphan};

/// Verified handles, crate-private so embedding callers cannot fabricate cache
/// verification. The runtime rechecks actual locked disk identities at spawn.
pub(crate) struct Prepared {
    pub executable: File,
    pub kernel: File,
    pub executable_size: u64,
    pub kernel_size: u64,
    pub root: FileIdentity,
    pub data: FileIdentity,
}
#[derive(Clone, Default)]
struct Observation {
    exit: Option<Result<Exit, String>>,
    closed: Option<Result<(), String>>,
}

pub struct Runtime {
    pid: u32,
    directory: std::path::PathBuf,
    control: mpsc::SyncSender<()>,
    observation: watch::Receiver<Observation>,
}
impl Runtime {
    /// `lifetime` owns the process, including after successful boot. Caller wait
    /// cancellation is separate; dropping this future cannot leak a child.
    pub async fn start(config: Config, lifetime: CancellationToken) -> Result<Self, Error> {
        Self::start_owned(config, None, lifetime).await
    }
    pub(crate) async fn start_prepared(
        config: Config,
        prepared: Prepared,
        lifetime: CancellationToken,
    ) -> Result<Self, Error> {
        Self::start_owned(config, Some(prepared), lifetime).await
    }
    async fn start_owned(
        config: Config,
        prepared: Option<Prepared>,
        lifetime: CancellationToken,
    ) -> Result<Self, Error> {
        tokio::spawn(async move {
            check(&config)?;
            if lifetime.is_cancelled() {
                return Err(Error::Canceled);
            }
            let files = open_files(&config, prepared)?;
            let boot = api::Api::new(&config.directory.join("api"))?;
            let command = command(&config, files)?;
            let directory = Arc::new(create_directory(&config.directory)?);
            let reaper_directory = directory.clone();
            let (control, receive) = mpsc::sync_channel(1);
            let (observe, observation) = watch::channel(Observation::default());
            let (started, ready) = oneshot::channel();
            let thread_lifetime = lifetime.clone();
            // create the owner before spawning a child: failed thread creation
            // can only drop an unstarted Command, never an unowned Child.
            std::thread::Builder::new()
                .name("ev-vmm-reaper".into())
                .spawn(move || {
                    reap(
                        command,
                        &reaper_directory,
                        &receive,
                        &observe,
                        started,
                        &thread_lifetime,
                    );
                })
                .map_err(|error| {
                    let _ = cleanup(&directory);
                    Error::Io(error)
                })?;
            let pid = ready
                .await
                .map_err(|_| Error::Worker("reaper failed during spawn".into()))??;
            let runtime = Self {
                pid,
                directory: config.directory.clone(),
                control,
                observation,
            };
            if let Err(error) = boot.boot(&config, &runtime, &lifetime).await {
                let cleanup = runtime.close().await;
                return Err(match cleanup {
                    Ok(()) => error,
                    Err(cleanup) => Error::Worker(format!("{error}; cleanup: {cleanup}")),
                });
            }
            Ok(runtime)
        })
        .await
        .map_err(|e| Error::Worker(e.to_string()))?
    }
    pub fn pid(&self) -> u32 {
        self.pid
    }
    pub fn directory(&self) -> &Path {
        &self.directory
    }
    pub fn has_exited(&self) -> bool {
        self.observation.borrow().exit.is_some()
    }
    pub async fn wait(&self) -> Result<Exit, Error> {
        let mut observation = self.observation.clone();
        loop {
            if let Some(result) = observation.borrow().exit.clone() {
                return result.map_err(Error::Worker);
            }
            observation
                .changed()
                .await
                .map_err(|_| Error::Worker("reaper disconnected".into()))?;
        }
    }
    /// Idempotent, concurrent forced close. The reaper continues if this wait is
    /// canceled, and disk locks remain with the child until it actually exits.
    pub async fn close(&self) -> Result<(), Error> {
        let _ = self.control.try_send(());
        let mut observation = self.observation.clone();
        loop {
            if let Some(result) = observation.borrow().closed.clone() {
                return result.map_err(Error::Worker);
            }
            observation
                .changed()
                .await
                .map_err(|_| Error::Worker("reaper disconnected".into()))?;
        }
    }
    pub async fn dial(
        &self,
        port: u32,
        cancel: &CancellationToken,
    ) -> Result<tokio::net::UnixStream, Error> {
        if self.has_exited() {
            return Err(Error::Invalid("runtime exited; inspect recorded state"));
        }
        super::dial_vsock(&self.directory.join("vsock"), port, cancel).await
    }
}
impl Drop for Runtime {
    fn drop(&mut self) {
        let _ = self.control.try_send(());
    }
}

fn check(c: &Config) -> Result<(), Error> {
    if !fsutil::hex(&c.id, 32)
        || !(1..=32).contains(&c.cpus)
        || !(128..=65536).contains(&c.memory_mib)
    {
        return Err(Error::Invalid(
            "require lowercase incarnation and bounded CPU/memory",
        ));
    }
    for path in [
        &c.executable,
        &c.kernel,
        &c.root_disk,
        &c.data_disk,
        &c.directory,
    ] {
        if !fsutil::clean_absolute(path) {
            return Err(Error::Invalid("paths must be absolute and clean"));
        }
    }
    if c.directory.join("vsock_4294967295").as_os_str().len() >= 108 {
        return Err(Error::Invalid("runtime socket path exceeds Linux budget"));
    }
    if let Some(log) = &c.log
        && !log.metadata()?.is_file()
    {
        return Err(Error::Invalid("log must be a regular file"));
    }
    Ok(())
}
pub(crate) fn lock_disk(file: &File, expected: Option<&FileIdentity>) -> Result<(), Error> {
    flock(file, FlockOperation::NonBlockingLockExclusive).map_err(|e| {
        if e == rustix::io::Errno::WOULDBLOCK {
            Error::DiskBusy
        } else {
            Error::Io(e.into())
        }
    })?;
    let identity = fsutil::identity(file)?;
    if expected.is_some_and(|e| e != &identity) {
        return Err(Error::Invalid(
            "retained disk identity changed; restore the original disk",
        ));
    }
    // never LOCK_UN: inherited duplicates share the same open description.
    Ok(())
}
fn open_files(c: &Config, prepared: Option<Prepared>) -> Result<Vec<File>, Error> {
    let root = fsutil::open(&c.root_disk, OFlags::RDWR)?;
    let data = fsutil::open(&c.data_disk, OFlags::RDWR)?;
    lock_disk(&root, prepared.as_ref().map(|p| &p.root))?;
    lock_disk(&data, prepared.as_ref().map(|p| &p.data))?;
    let (kernel, executable) = if let Some(p) = prepared {
        if fsutil::identity(&p.kernel)?.size != p.kernel_size
            || fsutil::identity(&p.executable)?.size != p.executable_size
        {
            return Err(Error::Invalid("verified asset size changed"));
        }
        (p.kernel, p.executable)
    } else {
        (
            fsutil::open(&c.kernel, OFlags::RDONLY)?,
            fsutil::open(&c.executable, OFlags::RDONLY)?,
        )
    };
    fsutil::identity(&kernel)?;
    fsutil::identity(&executable)?;
    Ok(vec![root, data, kernel, executable])
}
fn create_directory(path: &Path) -> Result<Directory, Error> {
    use std::os::unix::fs::DirBuilderExt;
    let parent = Directory::open(
        path.parent()
            .ok_or(Error::Invalid("missing runtime parent"))?,
    )?;
    std::fs::DirBuilder::new().mode(0o700).create(path)?;
    let directory = Directory::open(path)?;
    parent.check_path()?;
    Ok(directory)
}
fn command(c: &Config, files: Vec<File>) -> Result<Command, Error> {
    let mut command = Command::new("/proc/self/fd/6");
    command
        .arg0(&c.executable)
        .args(["--id", &c.id, "--api-sock"])
        .arg(c.directory.join("api"))
        .current_dir(&c.directory)
        .env_clear()
        .env("LANG", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(log) = &c.log {
        command.stdout(log.try_clone()?).stderr(log.try_clone()?);
    }
    command
        .fd_mappings(
            files
                .into_iter()
                .zip(3..=6)
                .map(|(file, child_fd)| {
                    // std installs child stdio before command-fds' pre_exec.
                    // sources on 0..=2 would be overwritten before the mapping.
                    let parent_fd = rustix::io::fcntl_dupfd_cloexec(&file, 3)?;
                    Ok(FdMapping {
                        parent_fd,
                        child_fd,
                    })
                })
                .collect::<std::io::Result<Vec<_>>>()?,
        )
        .map_err(|_| Error::Invalid("descriptor collision"))?;
    Ok(command)
}
fn reap(
    mut command: Command,
    directory: &Directory,
    control: &mpsc::Receiver<()>,
    observe: &watch::Sender<Observation>,
    started: oneshot::Sender<Result<u32, Error>>,
    lifetime: &CancellationToken,
) {
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(e) => {
            let _ = cleanup(directory);
            let _ = started.send(Err(e.into()));
            return;
        }
    };
    drop(command); // release parent's duplicates; the child keeps its own locks.
    let abandoned = started.send(Ok(child.id())).is_err();
    let mut forced = false;
    let mut closing = abandoned;
    let exit = loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                break Ok(Exit {
                    code: status.code(),
                    signal: status.signal(),
                    forced,
                });
            }
            Err(e) => {
                // keep ownership even when polling fails; kill and wait the
                // directly owned child, never a numeric PID read from disk.
                let _ = child.kill();
                let _ = child.wait();
                break Err(e.to_string());
            }
            Ok(None) => {}
        }
        if lifetime.is_cancelled() {
            closing = true;
        }
        if !closing {
            match control.recv_timeout(Duration::from_millis(10)) {
                Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected) => closing = true,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
        }
        if closing {
            forced = child.kill().is_ok();
            break child
                .wait()
                .map(|s| Exit {
                    code: s.code(),
                    signal: s.signal(),
                    forced,
                })
                .map_err(|e| e.to_string());
        }
    };
    observe.send_replace(Observation {
        exit: Some(exit.clone()),
        closed: None,
    });
    if !closing && !lifetime.is_cancelled() {
        // no Tokio task is required to keep or reap the child. After a natural
        // exit only endpoint cleanup remains, until explicit close/drop.
        while !lifetime.is_cancelled() {
            if !matches!(
                control.recv_timeout(Duration::from_millis(25)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ) {
                break;
            }
        }
    }
    let mut result = cleanup(directory).map_err(|e| e.to_string());
    if let Ok(e) = &exit
        && !e.forced
        && (e.code != Some(0) || e.signal.is_some())
    {
        result = Err(format!("runtime exited: {e:?}"));
    }
    if let Err(e) = &exit {
        result = Err(e.clone());
    }
    observe.send_replace(Observation {
        exit: Some(exit),
        closed: Some(result),
    });
}
fn cleanup(directory: &Directory) -> std::io::Result<()> {
    directory.check_path()?;
    for name in ["api", "vsock"] {
        match rustix::fs::statat(&directory.file, name, rustix::fs::AtFlags::SYMLINK_NOFOLLOW) {
            Ok(stat)
                if rustix::fs::FileType::from_raw_mode(stat.st_mode)
                    == rustix::fs::FileType::Socket =>
            {
                rustix::fs::unlinkat(&directory.file, name, rustix::fs::AtFlags::empty())?;
            }
            Ok(_) => return Err(fsutil::invalid("unknown runtime endpoint type; retained")),
            Err(rustix::io::Errno::NOENT) => {}
            Err(e) => return Err(e.into()),
        }
    }
    // rmdir deliberately refuses unknown entries. No recursive cleanup.
    std::fs::remove_dir(&directory.path)
}

pub(crate) use Prepared as LaunchPrepared;
pub(crate) use lock_disk as check_disk;
