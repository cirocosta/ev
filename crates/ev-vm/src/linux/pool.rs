//! Durable launch reservations for a Linux systemd user manager.
//!
//! One private ledger per pool on a local filesystem. Only this ledger creates
//! its generation-named units. Do not remove or restore ledger files separately
//! from the user manager, or share a ledger across machines.

use crate::linux::{Config, Result, check_private, private_file};
use std::fs::{self, File};
use std::io::{self, Read as _, Write as _};
use std::num::NonZeroUsize;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

const PREFIX: &str = "ev-microvm-";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Generation(String);

impl Generation {
    fn parse(name: &str) -> Result<Self> {
        let id = name
            .strip_prefix(PREFIX)
            .ok_or("invalid generation prefix")?;
        if id.len() != 32
            || !id
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        {
            return Err("invalid generation identifier".into());
        }
        Ok(Self(name.to_owned()))
    }

    pub fn name(&self) -> &str {
        &self.0
    }

    fn unit(&self) -> String {
        format!("{}.service", self.0)
    }
}

/// Immutable startup definition owned by one private pool ledger.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Definition {
    pub version: u16,
    pub worker_version: u16,
    pub vm: Config,
    pub disk_bytes: u64,
    pub slots: NonZeroUsize,
}

impl Definition {
    /// Validate configuration shape without probing or opening KVM or assets.
    pub fn validate(&self) -> Result<()> {
        if self.version != 1 || self.worker_version == 0 {
            return Err("microVM pool definition or worker protocol version is invalid".into());
        }
        crate::linux::validate_geometry(&self.vm)?;
        for asset in [&self.vm.firecracker, &self.vm.kernel, &self.vm.rootfs] {
            if !asset.path.is_absolute()
                || asset.sha256.len() != 64
                || !asset
                    .sha256
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
            {
                return Err("microVM pins require absolute paths and lowercase SHA-256".into());
            }
        }
        if self.disk_bytes == 0 || self.slots.get() > 128 {
            return Err("microVM pools require positive disk bytes and at most 128 slots".into());
        }
        if self
            .vm
            .boot_args
            .split_ascii_whitespace()
            .any(|arg| arg.starts_with(wire::BOOT_KEY))
        {
            return Err("microVM boot arguments must not supply a generation".into());
        }
        Ok(())
    }
}

/// Read only an owned, bounded manifest from an owned ledger directory.
pub fn definition(root: &Path) -> Result<Option<Definition>> {
    check_private(root, true)?;
    let path = root.join("definition.json");
    match check_private(&path, false) {
        Ok(()) => (),
        Err(error)
            if error
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    }
    let mut bytes = Vec::new();
    private_file(&path, false)?
        .take(65_537)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 65_536 {
        return Err("microVM pool definition exceeds 64 KiB".into());
    }
    let definition: Definition = serde_json::from_slice(&bytes)?;
    definition.validate()?;
    Ok(Some(definition))
}

fn bind_definition(root: &Path, requested: &Definition) -> Result<()> {
    let _lock = lock(root)?;
    if let Some(recorded) = definition(root)? {
        if &recorded != requested {
            return Err("microVM pool definition changed; use a new pool name".into());
        }
        return Ok(());
    }
    // Never attach pins to a ledger already used with unrecorded settings.
    if !generations(root)?.is_empty() {
        return Err("microVM ledger has generations but no durable definition".into());
    }
    let bytes = serde_json::to_vec(requested)?;
    if bytes.len() > 65_536 {
        return Err("microVM pool definition exceeds 64 KiB".into());
    }
    let mut pending = tempfile::NamedTempFile::new_in(root)?;
    pending.write_all(&bytes)?;
    pending.as_file().sync_all()?;
    pending.persist_noclobber(root.join("definition.json"))?;
    sync_dir(root)?;
    Ok(())
}

pub struct Pool {
    root: PathBuf,
    capacity: NonZeroUsize,
    supervisor: Systemd,
}

impl Pool {
    pub fn open(root: &Path, capacity: NonZeroUsize) -> Result<Self> {
        let supervisor = Systemd::probe()?;
        let root = open_ledger(root)?;
        let _lock = lock(&root)?;
        // Refuse to infer absence from a different manager's cgroup tree.
        let binding = root.join("manager");
        if !binding.try_exists()? {
            let pending = tempfile::NamedTempFile::new_in(&root)?;
            writeln!(pending.as_file(), "{}", supervisor.slice.display())?;
            pending.as_file().sync_all()?;
            pending.persist_noclobber(&binding)?;
            sync_dir(&root)?;
        }
        check_private(&binding, false)?;
        if fs::read_to_string(&binding)? != format!("{}\n", supervisor.slice.display()) {
            return Err("microVM ledger belongs to a different systemd user manager".into());
        }
        Ok(Self {
            root,
            capacity,
            supervisor,
        })
    }

    /// Open the named ledger with its durable definition. Settings changes
    /// cannot silently replace a definition that owns live generations.
    pub fn open_configured(root: &Path, requested: &Definition) -> Result<Self> {
        requested.validate()?;
        let pool = Self::open(root, requested.slots)?;
        bind_definition(&pool.root, requested)?;
        Ok(pool)
    }

    /// Hold one session adapter's ownership of this ledger across reconciliation.
    pub fn claim_recovery(&self) -> Result<File> {
        claim_recovery(&self.root)
    }

    pub fn generations(&self) -> Result<Vec<Generation>> {
        let _lock = lock(&self.root)?;
        generations(&self.root)
    }

    /// Reserve durably before preparing the generation's private launch files.
    /// Preparation and submission are serialized with reap of this generation.
    /// A preparation error releases the slot; an uncertain submission retains it.
    pub fn launch(
        &self,
        prepare: impl FnOnce(&Generation, &Path) -> Result<Launch>,
    ) -> Result<Generation> {
        launch(&self.root, self.capacity, &self.supervisor, prepare)
    }

    /// Revoke launch, stop the exact generation, and release only when empty.
    /// Reaping a previously released generation is harmless.
    pub fn reap(&self, generation: &Generation) -> Result<()> {
        reap(&self.root, &self.supervisor, generation)
    }
}

/// A trusted host launch command, not a guest or session-supplied command.
/// Callers must supply the required VMM sandbox before exposing a pool.
#[derive(Debug)]
pub struct Launch {
    pub program: PathBuf,
    pub args: Vec<std::ffi::OsString>,
}

trait Supervisor {
    fn start(&self, generation: &Generation, permit: &Path, launch: Launch) -> Result<()>;
    fn stop_and_confirm_empty(&self, generation: &Generation) -> Result<()>;
}

fn claim_recovery(root: &Path) -> Result<File> {
    let path = root.join("session-owner");
    let file = private_file(&path, true)?;
    check_private(&path, false)?;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        match rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => return Ok(file),
            Err(rustix::io::Errno::WOULDBLOCK) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(error) => return Err(error.into()),
        }
    }
}

#[test]
fn recovery_owner_is_exclusive_until_released() {
    let parent = tempfile::tempdir().unwrap();
    let root = open_ledger(&parent.path().join("ledger")).unwrap();
    let first = claim_recovery(&root).unwrap();
    assert!(claim_recovery(&root).is_err());
    drop(first);
    assert!(claim_recovery(&root).is_ok());
}

fn open_ledger(root: &Path) -> Result<PathBuf> {
    match fs::DirBuilder::new().mode(0o700).create(root) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
        Err(e) => return Err(e.into()),
    }
    check_private(root, true)?;
    let root = fs::canonicalize(root)?;
    // ConditionPathExists is interpreted by systemd, not passed as an argv path.
    if !root
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .all(|c| c.is_ascii_alphanumeric() || b"/._-".contains(c))
    {
        return Err("microVM ledger path must use only ASCII letters, digits, / . _ -".into());
    }
    sync_dir(
        root.parent()
            .ok_or("microVM ledger needs a parent directory")?,
    )?;
    Ok(root)
}

fn sync_dir(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

fn lock(root: &Path) -> Result<File> {
    let file = open_lock(root)?;
    acquire(&file)?;
    Ok(file)
}

fn open_lock(root: &Path) -> Result<File> {
    let path = root.join("lock");
    let file = private_file(&path, true)?;
    check_private(&path, false)?;
    Ok(file)
}

fn acquire(file: &File) -> Result<()> {
    rustix::fs::flock(file, rustix::fs::FlockOperation::LockExclusive)?;
    Ok(())
}

fn generations(root: &Path) -> Result<Vec<Generation>> {
    let mut entries = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry
            .file_name()
            .as_encoded_bytes()
            .starts_with(PREFIX.as_bytes())
        {
            check_private(&entry.path(), true)?;
            entries.push(Generation::parse(
                entry
                    .file_name()
                    .to_str()
                    .ok_or("invalid generation name")?,
            )?);
        }
    }
    Ok(entries)
}

/// Every slot is still owned by a generation in the pool ledger.
#[derive(Debug)]
pub struct AtCapacity;

impl std::fmt::Display for AtCapacity {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("microVM pool is at capacity; wait for an owned generation to be reaped")
    }
}

impl std::error::Error for AtCapacity {}

fn launch(
    root: &Path,
    capacity: NonZeroUsize,
    supervisor: &impl Supervisor,
    prepare: impl FnOnce(&Generation, &Path) -> Result<Launch>,
) -> Result<Generation> {
    let ledger = lock(root)?;
    if generations(root)?.len() >= capacity.get() {
        return Err(AtCapacity.into());
    }
    let id = fs::read_to_string("/proc/sys/kernel/random/uuid")?
        .trim()
        .replace('-', "");
    let generation = Generation::parse(&format!("{PREFIX}{id}"))?;
    let state = root.join(generation.name());
    fs::DirBuilder::new().mode(0o700).create(&state)?;
    let _operation = lock(&state)?;
    sync_dir(root)?;
    drop(ledger);
    let permit = state.join("permit");
    let prepared = (|| {
        private_file(&permit, true)?.sync_all()?;
        sync_dir(&state)?;
        prepare(&generation, &state)
    })();
    let launch = match prepared {
        Ok(launch) => launch,
        Err(error) => {
            // No request could have reached systemd. Keep the original reason
            // even if an I/O error also prevents releasing the reservation.
            if let Err(cleanup) = release(root, &state) {
                return Err(
                    format!("{error}; cannot release {}: {cleanup}", generation.name()).into(),
                );
            }
            return Err(error);
        }
    };
    supervisor.start(&generation, &permit, launch)?;
    Ok(generation)
}

fn reap(root: &Path, supervisor: &impl Supervisor, generation: &Generation) -> Result<()> {
    let state = root.join(generation.name());
    let operation = {
        let _ledger = lock(root)?;
        match fs::symlink_metadata(&state) {
            Ok(_) => check_private(&state, true)?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e.into()),
        }
        open_lock(&state)?
    };
    acquire(&operation)?;
    if !state.try_exists()? {
        // Another reaper removed this never-reused generation while we waited.
        return Ok(());
    }
    match fs::remove_file(state.join("permit")) {
        Ok(()) => (),
        Err(e) if e.kind() == io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    sync_dir(&state)?;
    supervisor.stop_and_confirm_empty(generation)?;
    release(root, &state)
}

fn release(root: &Path, state: &Path) -> Result<()> {
    let _ledger = lock(root)?;
    fs::remove_dir_all(state)?;
    sync_dir(root)?;
    Ok(())
}

mod firecracker;
#[cfg(test)]
mod tests;
pub mod wire;

struct Systemd {
    slice: PathBuf,
}

impl Systemd {
    fn probe() -> Result<Self> {
        let output = checked(
            control()
                .args(["show", "-p", "ControlGroup", "--value"])
                .output()?,
        )?;
        let group = output
            .trim()
            .strip_prefix('/')
            .filter(|s| !s.is_empty())
            .ok_or("systemd user manager has no cgroup")?;
        let slice = Path::new("/sys/fs/cgroup").join(group).join("app.slice");
        if !Path::new("/sys/fs/cgroup/cgroup.controllers").is_file()
            || !slice.parent().is_some_and(Path::is_dir)
        {
            return Err("microVM pool requires a visible systemd user manager on cgroup v2".into());
        }
        Ok(Self { slice })
    }
}

fn control() -> Command {
    let mut command = manager_command("/usr/bin/systemctl");
    command
        .args(["--user", "--no-ask-password"])
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
    command
}

fn manager_command(program: &str) -> Command {
    let mut command = Command::new("/usr/bin/timeout");
    command.args(["--kill-after=1s", "10s", program]);
    command
}

fn checked(out: Output) -> Result<String> {
    if !out.status.success() {
        return Err(format!(
            "microVM systemd command failed: {}: {}",
            out.status,
            String::from_utf8_lossy(&out.stderr).trim()
        )
        .into());
    }
    Ok(String::from_utf8(out.stdout)?)
}

impl Supervisor for Systemd {
    fn start(&self, generation: &Generation, permit: &Path, launch: Launch) -> Result<()> {
        if !launch.program.is_absolute() {
            return Err("microVM launch program must be absolute".into());
        }
        checked(
            manager_command("/usr/bin/systemd-run")
                .args([
                    "--user",
                    "--quiet",
                    "--no-ask-password",
                    "--expand-environment=no",
                    "--unit",
                ])
                .arg(generation.unit())
                .args([
                    "--slice=app.slice",
                    "-p",
                    "Type=exec",
                    "-p",
                    "ExitType=cgroup",
                    "-p",
                    "KillMode=control-group",
                    "-p",
                    "TimeoutStopSec=5s",
                    "-p",
                    "Restart=no",
                    "-p",
                    "StandardOutput=null",
                    "-p",
                    "StandardError=null",
                    "-p",
                ])
                .arg(format!("ConditionPathExists={}", permit.display()))
                .arg("--")
                .arg(launch.program)
                .args(launch.args)
                .env("LC_ALL", "C")
                .stdin(Stdio::null())
                .output()?,
        )?;
        Ok(())
    }

    fn stop_and_confirm_empty(&self, generation: &Generation) -> Result<()> {
        let unit = generation.unit();
        let stopped = control().args(["stop", &unit]).output()?;
        if !stopped.status.success() {
            let shown = control()
                .args(["show", "-p", "LoadState", "-p", "ActiveState", &unit])
                .output()?;
            // An absent unit can still have a late start request in flight. The
            // durable permit revocation makes that start skip its workload.
            if shown.stdout != b"LoadState=not-found\nActiveState=inactive\n"
                || !shown.stderr.is_empty()
            {
                checked(stopped)?;
            }
        }
        let manager = self.slice.parent().ok_or("microVM cgroup has no manager")?;
        if !manager.join("cgroup.events").is_file() {
            return Err("microVM user manager cgroup is not visible".into());
        }
        let cgroup = self.slice.join(unit);
        match fs::read_to_string(cgroup.join("cgroup.events")) {
            Ok(status) if status.lines().any(|line| line == "populated 0") => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound && !cgroup.try_exists()? => Ok(()),
            Ok(_) => Err("microVM cgroup may still contain processes; slot retained".into()),
            Err(e) => Err(e.into()),
        }
    }
}

#[cfg(test)]
#[test]
fn configured_pool_ledger_keeps_its_first_pins() {
    let state = tempfile::tempdir().unwrap();
    let path = state.path().join("pool");
    let root = open_ledger(&path).unwrap();
    let asset = crate::linux::Asset {
        path: "/offline/asset".into(),
        sha256: "a".repeat(64),
    };
    let recorded = Definition {
        version: 1,
        worker_version: wire::VERSION,
        vm: Config {
            firecracker: asset.clone(),
            kernel: asset.clone(),
            rootfs: asset,
            cpus: 1,
            memory_mib: 256,
            boot_args: "console=ttyS0".into(),
        },
        disk_bytes: 4096,
        slots: NonZeroUsize::new(2).unwrap(),
    };
    recorded.validate().unwrap();
    assert_eq!(definition(&root).unwrap(), None);
    bind_definition(&root, &recorded).unwrap();
    let bytes = fs::read(root.join("definition.json")).unwrap();
    let mut older_worker = recorded.clone();
    older_worker.worker_version = wire::VERSION - 1;
    let old_root = open_ledger(&state.path().join("old-worker")).unwrap();
    older_worker.validate().unwrap();
    bind_definition(&old_root, &older_worker).unwrap();
    assert_eq!(definition(&old_root).unwrap(), Some(older_worker));
    let mut edited = recorded.clone();
    edited.vm.rootfs.sha256 = "b".repeat(64);
    assert!(bind_definition(&root, &edited).is_err());
    assert_eq!(definition(&root).unwrap(), Some(recorded.clone()));
    bind_definition(&root, &recorded).unwrap();
    assert_eq!(fs::read(root.join("definition.json")).unwrap(), bytes);

    let unrecorded = open_ledger(&state.path().join("other")).unwrap();
    fs::DirBuilder::new()
        .mode(0o700)
        .create(unrecorded.join("ev-microvm-00000000000000000000000000000001"))
        .unwrap();
    assert!(bind_definition(&unrecorded, &recorded).is_err());
    assert_eq!(definition(&unrecorded).unwrap(), None);
}
