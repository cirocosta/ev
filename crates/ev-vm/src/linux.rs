mod image;
pub use image::{check_kvm, doctor};
#[cfg(target_arch = "x86_64")]
pub mod pool;

use rustix::process::{Pid, PidfdFlags, Signal, pidfd_open, pidfd_send_signal};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;
use std::time::Duration;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Assets must be supplied explicitly; nothing downloads or inherits credentials.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    pub path: PathBuf,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub firecracker: Asset,
    pub kernel: Asset,
    pub rootfs: Asset,
    pub cpus: u8,
    pub memory_mib: u32,
    /// Guest init must mount the root disk and start any guest services.
    pub boot_args: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Preparing,
    Starting,
    Running,
    Exited,
    Recovered,
}

/// Process identity is not guest health, session identity, or a clean-stop proof.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub generation: u64,
    pub phase: Phase,
    pub boot_id: String,
    pub pid: Option<u32>,
    pub start_ticks: Option<u64>,
    pub exit_code: Option<i32>,
    /// None is legacy history; never assume it proves an unprepared disk.
    #[serde(default)]
    pub disk_prepared: Option<bool>,
    pub config: Config,
}

impl Record {
    fn requires_disk(&self) -> bool {
        self.disk_prepared.unwrap_or(true)
            || self.pid.is_some()
            || matches!(self.phase, Phase::Starting | Phase::Running)
    }
}

/// A cooperative single-writer owner. Never unlink or explicitly unlock its lock.
pub struct Manager {
    root: PathBuf,
    _lock: File,
    operation: std::sync::Mutex<()>,
}

fn private_file(path: &Path, create: bool) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(create)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed())
        .open(path)
}

fn check_private(path: &Path, directory: bool) -> Result<()> {
    // the system's text names no path; callers still match on the kind.
    let metadata = fs::symlink_metadata(path)
        .map_err(|error| io::Error::new(error.kind(), format!("{}: {error}", path.display())))?;
    if metadata.uid() != rustix::process::getuid().as_raw()
        || metadata.permissions().mode() & 0o077 != 0
        || (directory && !metadata.is_dir())
        || (!directory && (!metadata.is_file() || metadata.nlink() != 1))
    {
        return Err(format!("{} must be private, owned, and not linked", path.display()).into());
    }
    Ok(())
}

fn boot_id() -> io::Result<String> {
    Ok(fs::read_to_string("/proc/sys/kernel/random/boot_id")?
        .trim()
        .to_owned())
}

fn ticks(pid: u32) -> Result<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat"))?;
    // comm may contain spaces and parentheses; fields after its last ')' start at 3.
    Ok(stat
        .rsplit_once(')')
        .ok_or("invalid process stat")?
        .1
        .split_whitespace()
        .nth(19)
        .ok_or("missing process start time")?
        .parse()?)
}

fn terminal(phase: Phase) -> bool {
    matches!(phase, Phase::Exited | Phase::Recovered)
}

impl Manager {
    pub fn next_generation(&self) -> Result<u64> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "VM lifecycle operation already active")?;
        match self.previous()? {
            Some(record) if !terminal(record.phase) => {
                Err("unresolved VM launch; inspect status and recover before reuse".into())
            }
            Some(record) => Ok(record
                .generation
                .checked_add(1)
                .ok_or("VM generation exhausted")?),
            None => Ok(1),
        }
    }

    pub fn open(root: &Path) -> Result<Self> {
        match fs::DirBuilder::new().mode(0o700).create(root) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            // the system's text names no path; callers still match on the kind.
            Err(error) => {
                return Err(
                    io::Error::new(error.kind(), format!("{}: {error}", root.display())).into(),
                );
            }
        }
        check_private(root, true)?;
        let root = fs::canonicalize(root)?;
        File::open(&root)?.sync_all()?;
        File::open(root.parent().ok_or("VM state needs a parent directory")?)?.sync_all()?;
        // Leave room for Firecracker's vsock port suffix and Unix socket limit.
        if root.as_os_str().as_encoded_bytes().len() > 80 {
            return Err(
                "VM state path is too long; use an absolute path of at most 80 bytes".into(),
            );
        }
        let lock = private_file(&root.join("lock"), true)?;
        check_private(&root.join("lock"), false)?;
        rustix::fs::flock(&lock, rustix::fs::FlockOperation::NonBlockingLockExclusive)
            .map_err(|error| format!("VM state is already owned: {error}"))?;
        Ok(Self {
            root,
            _lock: lock,
            operation: std::sync::Mutex::new(()),
        })
    }

    pub fn read(root: &Path) -> Result<Record> {
        check_private(root, true)?;
        let path = root.join("state.json");
        check_private(&path, false)?;
        Ok(serde_json::from_reader(File::open(path)?)?)
    }

    fn previous(&self) -> Result<Option<Record>> {
        match Self::read(&self.root) {
            Ok(record) => Ok(Some(record)),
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

    fn save(&self, record: &Record) -> Result<()> {
        let path = self.root.join("state.next");
        let mut file = private_file(&path, true)?;
        check_private(&path, false)?;
        file.set_len(0)?;
        serde_json::to_writer(&mut file, record)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        fs::rename(path, self.root.join("state.json"))?;
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }

    /// Resolve an interrupted supervisor only when no old VMM can still own its disk.
    pub fn recover(&self) -> Result<Record> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "VM lifecycle operation already active")?;
        let mut record = Self::read(&self.root)?;
        if terminal(record.phase) {
            return Ok(record);
        }
        if record.boot_id == boot_id()?
            && record.phase != Phase::Preparing
            && process(&record)?.is_some()
        {
            return Err("recorded VMM is still alive; stop it before recovery".into());
        }
        record.disk_prepared = Some(record.requires_disk());
        record.phase = Phase::Recovered;
        record.exit_code = None;
        self.save(&record)?;
        Ok(record)
    }

    /// Supervise until exit. Cancellation requests an unclean VMM termination.
    /// A successful return means the process was reaped, not that guest data is clean.
    pub fn run(&self, config: &Config, cancelled: &dyn Fn() -> bool) -> Result<Record> {
        self.run_checked(config, cancelled, true)
    }

    fn run_checked(
        &self,
        config: &Config,
        cancelled: &dyn Fn() -> bool,
        kvm: bool,
    ) -> Result<Record> {
        let _operation = self
            .operation
            .try_lock()
            .map_err(|_| "VM lifecycle operation already active")?;
        let previous = self.previous()?;
        if previous.as_ref().is_some_and(|r| !terminal(r.phase)) {
            return Err(
                "unresolved VM launch; inspect status and explicitly recover before reuse".into(),
            );
        }
        if let Some(record) = &previous
            && &record.config != config
        {
            return Err(
                "VM configuration differs from its retained disk; use a new state directory".into(),
            );
        }
        if kvm {
            check_kvm()?;
        }
        let disk_exists = self.root.join("rootfs.ext4").try_exists()?;
        if !disk_exists && previous.as_ref().is_some_and(Record::requires_disk) {
            return Err("private VM disk is missing; refusing to replace persistent state with a fresh base image".into());
        }
        let source_required = previous.is_none() || !disk_exists;
        if !source_required {
            check_private(&self.root.join("rootfs.ext4"), false)?;
        }
        validate(config, cancelled, source_required)?;
        let mut record = Record {
            generation: previous.map_or(Ok(1), |r| {
                r.generation.checked_add(1).ok_or("VM generation exhausted")
            })?,
            phase: Phase::Preparing,
            boot_id: boot_id()?,
            pid: None,
            start_ticks: None,
            exit_code: None,
            disk_prepared: Some(disk_exists),
            config: config.clone(),
        };
        self.save(&record)?;
        self.disk(&config.rootfs.path, cancelled, source_required)?;
        record.disk_prepared = Some(true);
        if cancelled() {
            record.phase = Phase::Exited;
            self.save(&record)?;
            return Ok(record);
        }
        let manifest = self.prepare_manifest(config, record.generation)?;
        let log_path = self.root.join(format!("vmm-{}.log", record.generation));
        let log = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(log_path)?;
        record.phase = Phase::Starting;
        self.save(&record)?;
        if cancelled() {
            record.phase = Phase::Exited;
            self.save(&record)?;
            return Ok(record);
        }
        let spawned = Command::new(&config.firecracker.path)
            .args(["--api-sock"])
            .arg(api_socket(&self.root, record.generation))
            .arg("--config-file")
            .arg(&manifest)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log)
            .env_clear()
            .spawn();
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                record.phase = Phase::Exited;
                self.save(&record)?;
                return Err(error.into());
            }
        };
        record.pid = Some(child.id());
        let observed = ticks(child.id()).and_then(|start| {
            record.start_ticks = Some(start);
            record.phase = Phase::Running;
            self.save(&record)
        });
        if let Err(error) = observed {
            // Do not release ownership while a successfully spawned child can live.
            let _ = child.kill();
            child.wait()?;
            return Err(error);
        }
        let exit = wait_child(&mut child, cancelled)?;
        record.phase = Phase::Exited;
        record.exit_code = exit.code();
        self.save(&record)?;
        Ok(record)
    }

    fn prepare_manifest(&self, config: &Config, generation: u64) -> Result<PathBuf> {
        let path = self.root.join("firecracker.json");
        let mut file = private_file(&path, true)?;
        check_private(&path, false)?;
        file.set_len(0)?;
        serde_json::to_writer(
            &mut file,
            &manifest(
                config,
                &config.kernel.path,
                &self.root.join("rootfs.ext4"),
                &vsock_socket(&self.root, generation),
            ),
        )?;
        file.sync_all()?;
        Ok(path)
    }

    fn disk(&self, source: &Path, cancelled: &dyn Fn() -> bool, allow_create: bool) -> Result<()> {
        check_cancelled(cancelled)?;
        let destination = self.root.join("rootfs.ext4");
        match fs::symlink_metadata(&destination) {
            Ok(_) => {
                check_private(&destination, false)?;
                return Ok(());
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        if !allow_create {
            return Err("private VM disk is missing; refusing to recreate it during launch".into());
        }
        let pending = self.root.join("rootfs.partial");
        let mut output = private_file(&pending, true)?;
        check_private(&pending, false)?;
        output.set_len(0)?;
        let mut input = File::open(source)?;
        if rustix::fs::ioctl_ficlone(&output, &input).is_err() {
            copy_chunks(&mut input, &mut output, cancelled)?;
        }
        check_cancelled(cancelled)?;
        output.sync_all()?;
        check_cancelled(cancelled)?;
        fs::rename(pending, destination)?;
        File::open(&self.root)?.sync_all()?;
        Ok(())
    }
}

fn manifest(config: &Config, kernel: &Path, rootfs: &Path, vsock: &Path) -> serde_json::Value {
    serde_json::json!({
        "boot-source": {"kernel_image_path": kernel, "boot_args": config.boot_args},
        "drives": [{"drive_id": "root", "path_on_host": rootfs, "is_root_device": true, "is_read_only": false}],
        "machine-config": {"vcpu_count": config.cpus, "mem_size_mib": config.memory_mib},
        "vsock": {"guest_cid": 3, "uds_path": vsock}
    })
}

fn wait_child(
    child: &mut std::process::Child,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<std::process::ExitStatus> {
    let result = (|| {
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(status);
            }
            if cancelled() {
                child.kill()?;
                return child.wait();
            }
            thread::sleep(Duration::from_millis(50));
        }
    })();
    if result.is_err() {
        let _ = child.kill();
        child.wait()?;
    }
    result
}

fn check_cancelled(cancelled: &dyn Fn() -> bool) -> io::Result<()> {
    if cancelled() {
        return Err(io::Error::new(
            io::ErrorKind::Interrupted,
            "VM preparation cancelled",
        ));
    }
    Ok(())
}

fn copy_chunks(
    input: &mut impl Read,
    output: &mut impl Write,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<()> {
    let mut buffer = vec![0; 256 * 1024];
    loop {
        check_cancelled(cancelled)?;
        let count = input.read(&mut buffer)?;
        if count == 0 {
            return Ok(());
        }
        check_cancelled(cancelled)?;
        output.write_all(&buffer[..count])?;
    }
}

fn validate_geometry(config: &Config) -> Result<()> {
    if config.cpus == 0 || config.cpus > 32 || !(128..=65_536).contains(&config.memory_mib) {
        return Err("VM limits require 1..32 CPUs and 128..65536 MiB".into());
    }
    Ok(())
}

fn validate(config: &Config, cancelled: &dyn Fn() -> bool, source_required: bool) -> Result<()> {
    check_cancelled(cancelled)?;
    validate_geometry(config)?;
    for asset in [&config.firecracker, &config.kernel]
        .into_iter()
        .chain(source_required.then_some(&config.rootfs))
    {
        check_cancelled(cancelled)?;
        if !asset.path.is_absolute() || !fs::metadata(&asset.path)?.is_file() {
            return Err("VM assets must be absolute paths to regular files".into());
        }
        let mut hasher = Sha256::new();
        copy_chunks(&mut File::open(&asset.path)?, &mut hasher, cancelled)?;
        if format!("{:x}", hasher.finalize()) != asset.sha256 {
            return Err(format!("asset SHA-256 mismatch: {}", asset.path.display()).into());
        }
    }
    Ok(())
}

/// Open a pidfd before checking /proc so subsequent signaling cannot hit a reused PID.
fn process(record: &Record) -> Result<Option<std::os::fd::OwnedFd>> {
    if record.boot_id != boot_id()? {
        return Ok(None);
    }
    let pid = record
        .pid
        .ok_or("launch has no recorded process identity; ownership is uncertain")?;
    let start = record
        .start_ticks
        .ok_or("launch has no recorded start time; ownership is uncertain")?;
    let pid = Pid::from_raw(i32::try_from(pid)?).ok_or("invalid VMM PID")?;
    let fd = match pidfd_open(pid, PidfdFlags::empty()) {
        Ok(fd) => fd,
        Err(rustix::io::Errno::SRCH) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    match ticks(pid.as_raw_pid().cast_unsigned()) {
        Ok(actual) if actual == start => Ok(Some(fd)),
        Ok(_) => Ok(None),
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

pub fn api_socket(root: &Path, generation: u64) -> PathBuf {
    root.join(format!("api-{generation}.sock"))
}

pub fn vsock_socket(root: &Path, generation: u64) -> PathBuf {
    root.join(format!("vsock-{generation}.sock"))
}

/// Request guest shutdown, not proof of completion. Generation-specific sockets
/// prevent a delayed request from reaching a replacement VM.
pub fn shutdown(root: &Path) -> Result<()> {
    let record = Manager::read(root)?;
    if terminal(record.phase) || process(&record)?.is_none() {
        return Err("no recorded live VM to shut down".into());
    }
    let mut stream = std::os::unix::net::UnixStream::connect(api_socket(root, record.generation))?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream.set_write_timeout(Some(Duration::from_secs(3)))?;
    let body = br#"{"action_type":"SendCtrlAltDel"}"#;
    write!(
        stream,
        "PUT /actions HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)?;
    let deadline = std::time::Instant::now() + Duration::from_secs(3);
    let mut reply = Vec::new();
    let mut chunk = [0; 512];
    while reply.len() <= 8192 {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "shutdown acknowledgement timed out",
            )
            .into());
        }
        stream.set_read_timeout(Some(remaining))?;
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            return Err("incomplete Firecracker shutdown acknowledgement".into());
        }
        reply.extend_from_slice(&chunk[..n]);
        if reply.windows(4).any(|part| part == b"\r\n\r\n") {
            if reply.len() <= 8192 && reply.starts_with(b"HTTP/1.1 204 ") {
                return Ok(());
            }
            return Err("Firecracker did not acknowledge guest shutdown".into());
        }
    }
    Err("oversized Firecracker shutdown acknowledgement".into())
}

/// Request forced termination only. The supervisor records the reaped outcome.
pub fn stop(root: &Path) -> Result<()> {
    let record = Manager::read(root)?;
    if terminal(record.phase) {
        return Ok(());
    }
    if let Some(fd) = process(&record)? {
        match pidfd_send_signal(fd, Signal::KILL) {
            Ok(()) | Err(rustix::io::Errno::SRCH) => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
