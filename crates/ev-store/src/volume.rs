//! Volumes: directories with handles. A volume starts empty or from an
//! imported tar stream. Before publication, callers may copy other volumes
//! into it, which is how a session composes its inputs; copies share file
//! extents with their sources where the filesystem allows. The store knows
//! nothing about sessions or Git; callers describe provenance with labels.
//!
//! Layout below the store root, after Concourse's baggageclaim:
//!
//! ```text
//! init/<handle>/{volume.json,data/}   being created
//! live/<handle>/{volume.json,data/}   published
//! dead/<handle>/{volume.json,data/}   being destroyed
//! locks/<handle>                      exclusive to create or destroy, shared to read
//! ```
//!
//! One rename from `init` to `live` publishes a volume, so a reader never sees
//! partial data under `live`.

use crate::{Error, Result, fs, invalid, random_id, valid_hex};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self as stdfs, File},
    io::{self, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Component, Path, PathBuf},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

const METADATA: &str = "volume.json";
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(2);
const LOCK_RETRY: std::time::Duration = std::time::Duration::from_millis(10);

/// How file data was copied into the volume. `Reflink` shares extents with the
/// source until either side writes; `Copy` duplicated every byte.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Copy {
    #[default]
    None,
    Reflink,
    Copy,
}

/// A published volume as recorded in its metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Volume {
    pub handle: String,
    #[serde(default)]
    pub copy: Copy,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    pub created: String,
    /// Where the data lives; derived from the store root, never stored.
    #[serde(skip)]
    pub path: PathBuf,
}

/// Creation evidence shared with the session journal, not part of Volume.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreationOwnership {
    version: u8,
    generation: String,
    pub session_id: String,
    pub incarnation: String,
    pub handle: String,
    pub path: PathBuf,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
const CREATION_XATTR: &str = "user.ev.creation-ownership";

/// Inspect existing store state without initializing directories or locks.
pub fn confirms_creation(root: &Path, binding: &CreationOwnership) -> bool {
    fn inspect(root: &Path, binding: &CreationOwnership) -> Option<()> {
        use rustix::fs::{Mode, OFlags, open, openat};

        if binding.version != 1 {
            return None;
        }
        check_handle(&binding.handle).ok()?;
        let root = stdfs::canonicalize(root).ok()?;
        if root.join("live").join(&binding.handle).join("data") != binding.path {
            return None;
        }
        let read = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK;
        let dir = read | OFlags::DIRECTORY;
        let mode = Mode::empty();
        let root = open(&root, dir, mode).ok()?;
        let locks = openat(&root, "locks", dir, mode).ok()?;
        let lock = File::from(openat(&locks, binding.handle.as_str(), read, mode).ok()?);
        fs::check_file(&lock, Path::new(&binding.handle)).ok()?;
        // Busy is unproven for this passive check, not a reason to wait.
        lock.try_lock_shared().ok()?;
        let live = openat(&root, "live", dir, mode).ok()?;
        let handle = openat(&live, binding.handle.as_str(), dir, mode).ok()?;
        let header = File::from(openat(&handle, METADATA, read, mode).ok()?);
        fs::check_file(&header, Path::new(METADATA)).ok()?;
        let bytes = fs::read_from_file(header, 1 << 20).ok()?;
        let header: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
        let stored: CreationOwnership =
            serde_json::from_value(header.get("creation_ownership")?.clone()).ok()?;
        if &stored != binding || header["handle"].as_str()? != binding.handle {
            return None;
        }
        let data = openat(&handle, "data", dir, mode).ok()?;
        nonce_matches(&data, &binding.generation).then_some(())
    }
    inspect(root, binding).is_some()
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn data_fd(path: &Path) -> rustix::io::Result<std::os::fd::OwnedFd> {
    use rustix::fs::{Mode, OFlags, open};
    open(
        path,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn nonce_matches(fd: &std::os::fd::OwnedFd, generation: &str) -> bool {
    let mut bytes = [0; 32];
    rustix::fs::fgetxattr(fd, CREATION_XATTR, &mut bytes[..])
        .is_ok_and(|len| len == bytes.len() && bytes == generation.as_bytes())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn nonce_matches(_: &std::os::fd::OwnedFd, _: &str) -> bool {
    false
}

/// What to create. Staging a live handle again with the same labels returns
/// the existing volume, so callers can retry with a recorded handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Spec {
    pub handle: String,
    pub labels: BTreeMap<String, String>,
}

#[derive(Debug, Clone)]
pub struct Volumes {
    root: PathBuf,
}

impl Volumes {
    pub fn open(root: impl AsRef<Path>) -> Result<Self> {
        let root = root.as_ref();
        if !root.is_absolute() {
            return Err(invalid("volume store root must be absolute"));
        }
        fs::private_dir(root)?;
        let root = stdfs::canonicalize(root)?;
        for name in ["init", "live", "dead", "locks"] {
            fs::private_dir(&root.join(name))?;
        }
        Ok(Self { root })
    }

    /// Discard interrupted creations and destructions whose locks are free.
    /// Run once when the owner starts; an entry that cannot be removed stays
    /// for the next start and never blocks other volumes.
    pub fn recover(&self) -> Result<()> {
        for state in ["init", "dead"] {
            for entry in stdfs::read_dir(self.root.join(state))? {
                let entry = entry?;
                let Some(handle) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if check_handle(&handle).is_ok()
                    && let Ok(Some(_lock)) = self.try_lock_now(&handle)
                {
                    let _ = remove_tree(&entry.path());
                }
            }
        }
        Ok(())
    }

    pub fn new_handle() -> Result<String> {
        random_id(16)
    }

    /// Where a live volume's data is.
    pub fn path(&self, handle: &str) -> PathBuf {
        self.root.join("live").join(handle).join("data")
    }

    pub fn get(&self, handle: &str) -> Result<Option<Volume>> {
        check_handle(handle)?;
        Self::read(&self.root.join("live").join(handle))
    }

    pub fn list(&self) -> Result<Vec<Volume>> {
        let mut volumes = Vec::new();
        for entry in stdfs::read_dir(self.root.join("live"))? {
            let entry = entry?;
            if entry
                .file_name()
                .to_str()
                .is_some_and(|h| check_handle(h).is_ok())
                && let Some(volume) = Self::read(&entry.path())?
            {
                volumes.push(volume);
            }
        }
        volumes.sort_by(|a, b| a.created.cmp(&b.created).then(a.handle.cmp(&b.handle)));
        Ok(volumes)
    }

    /// Create an empty volume, or return the live one with the same spec.
    pub fn create(&self, spec: &Spec) -> Result<Volume> {
        match self.stage(spec)? {
            Stage::Live(volume) => Ok(volume),
            Stage::Staged(staged) => staged.publish(),
        }
    }

    /// Create a volume from a tar stream such as [`Volumes::export`] writes.
    /// Importing a handle that is already live with the same labels returns
    /// it without reading the stream, so a retried copy is a no-op.
    pub fn import(&self, spec: &Spec, archive: impl Read) -> Result<Volume> {
        self.import_with(spec, archive, false)
    }

    /// Like [`Volumes::import`], for a checkout sent from another machine:
    /// links that point outside it meant something only there, so they are
    /// dropped, as a pod drops them, instead of failing the import.
    pub fn import_checkout(&self, spec: &Spec, archive: impl Read) -> Result<Volume> {
        self.import_with(spec, archive, true)
    }

    fn import_with(&self, spec: &Spec, archive: impl Read, drop_escaping: bool) -> Result<Volume> {
        match self.stage(spec)? {
            Stage::Live(volume) => Ok(volume),
            Stage::Staged(staged) => {
                unpack(archive, &staged.data(), drop_escaping)?;
                staged.publish()
            }
        }
    }

    /// Unpack a tar stream of at most `limit` bytes that will replace a
    /// live volume's files, as when a session's pod hands its workspace
    /// back. Nothing changes until [`Replacement::commit`], so a caller can
    /// first confirm that the stream's producer succeeded. Links that would
    /// resolve outside the volume are dropped, not refused, since a workspace
    /// may hold them legitimately.
    pub fn prepare_replace(
        &self,
        handle: &str,
        archive: impl Read,
        limit: u64,
    ) -> Result<Replacement> {
        if self.get(handle)?.is_none() {
            return Err(Error::NotFound("volume not found".into()));
        }
        let Stage::Staged(next) = self.stage(&Spec {
            handle: Self::new_handle()?,
            labels: BTreeMap::new(),
        })?
        else {
            return Err(invalid("a new handle is already live"));
        };
        let mut bounded = Bounded {
            inner: archive,
            left: limit,
        };
        let dropped = unpack(&mut bounded, &next.data(), true)?;
        sync_all(&next.data())?;
        Ok(Replacement {
            store: self.clone(),
            handle: handle.to_owned(),
            next,
            dropped,
        })
    }

    /// Prepare an empty volume without publishing it.
    pub fn stage(&self, spec: &Spec) -> Result<Stage> {
        self.stage_locked(spec, self.lock(&spec.handle, false)?)
    }

    /// Like [`Volumes::stage`], or `None` while another creates the volume,
    /// for a caller that must be able to stop waiting.
    pub fn stage_now(&self, spec: &Spec) -> Result<Option<Stage>> {
        self.try_lock_now(&spec.handle)?
            .map(|lock| self.stage_locked(spec, lock))
            .transpose()
    }

    fn stage_locked(&self, spec: &Spec, lock: Lock) -> Result<Stage> {
        if let Some(volume) = self.get(&spec.handle)? {
            if volume.labels != spec.labels {
                return Err(Error::Conflict(
                    "volume handle belongs to a different spec".into(),
                ));
            }
            return Ok(Stage::Live(volume));
        }
        let init = self.root.join("init").join(&spec.handle);
        // the lock is ours, so an existing entry is an abandoned attempt.
        remove_tree(&init)?;
        fs::private_dir(&init)?;
        make_dir(&init.join("data"), 0o700)?;
        Ok(Stage::Staged(Staged {
            store: self.clone(),
            init,
            volume: Volume {
                handle: spec.handle.clone(),
                copy: Copy::None,
                labels: spec.labels.clone(),
                created: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
                path: self.path(&spec.handle),
            },
            copier: Copier::default(),
            _lock: lock,
        }))
    }

    /// Hold a live volume for reading: a shared lock keeps it from being
    /// destroyed while the caller checks it and copies or exports it.
    pub fn reader(&self, handle: &str) -> Result<Reader> {
        let lock = self.lock(handle, true)?;
        let volume = self
            .get(handle)?
            .ok_or_else(|| Error::NotFound(format!("volume {handle} not found")))?;
        Ok(Reader {
            volume,
            _lock: lock,
        })
    }

    /// Hold a volume exclusively, or `None` while another holds it, so a new
    /// writer cannot start during a copy or an export.
    pub fn hold(&self, handle: &str) -> Result<Option<Lock>> {
        self.try_lock(handle)
    }

    /// Write the volume's files as a tar stream that [`Volumes::import`]
    /// accepts. A failure never ends the stream with a valid trailer.
    pub fn export(&self, reader: &Reader, out: impl Write) -> Result<()> {
        export_dir(&reader.volume.path, &BTreeSet::new(), out)
    }

    /// Remove a volume. A volume being read is in use; the caller retries
    /// rather than waiting behind a slow reader.
    pub fn destroy(&self, handle: &str) -> Result<()> {
        self.retire(handle)?.remove()
    }

    /// Take a volume out of `live` so nothing can use it, leaving the slower
    /// removal of its data to [`Retired::remove`]; a crash between the two
    /// leaves an entry that recovery removes.
    pub fn retire(&self, handle: &str) -> Result<Retired> {
        self.retire_locked(handle, None, self.try_lock(handle)?)
    }

    /// Retire the checked volume with the ordinary lock wait policy.
    pub fn retire_current(&self, volume: &Volume) -> Result<Retired> {
        self.retire_locked(&volume.handle, Some(volume), self.try_lock(&volume.handle)?)
    }

    /// Retire the checked volume only if its exclusive lock is free now.
    pub fn retire_current_now(&self, volume: &Volume) -> Result<Retired> {
        self.retire_locked(
            &volume.handle,
            Some(volume),
            self.try_lock_now(&volume.handle)?,
        )
    }

    fn retire_locked(
        &self,
        handle: &str,
        expected: Option<&Volume>,
        lock: Option<Lock>,
    ) -> Result<Retired> {
        let Some(_lock) = lock else {
            return Err(Error::Conflict(
                "the volume is being copied or exported; retry".into(),
            ));
        };
        let volume = self
            .get(handle)?
            .ok_or_else(|| Error::NotFound("volume not found".into()))?;
        if expected.is_some_and(|expected| expected != &volume) {
            return Err(Error::Conflict("the volume changed; retry".into()));
        }
        let dead = self.root.join("dead").join(handle);
        stdfs::rename(self.root.join("live").join(handle), &dead)?;
        fs::sync(&self.root.join("live"))?;
        Ok(Retired(dead))
    }

    fn read(directory: &Path) -> Result<Option<Volume>> {
        match fs::read(&directory.join(METADATA), 1 << 20) {
            Ok(bytes) => {
                let mut volume: Volume = serde_json::from_slice(&bytes)?;
                volume.path = directory.join("data");
                Ok(Some(volume))
            }
            Err(Error::Io(error)) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn lock_file(&self, handle: &str) -> Result<File> {
        check_handle(handle)?;
        fs::open_file(
            &self.root.join("locks").join(handle),
            fs::OpenMode::ReadWriteCreate,
        )
    }

    fn lock(&self, handle: &str, shared: bool) -> Result<Lock> {
        let file = self.lock_file(handle)?;
        if shared {
            file.lock_shared()?;
        } else {
            file.lock()?;
        }
        Ok(Lock(file))
    }

    /// An exclusive lock, or `None` if readers keep it for a moment. The
    /// moment matters: a child process forked while a reader held its lock
    /// keeps the lock until it execs.
    fn try_lock(&self, handle: &str) -> Result<Option<Lock>> {
        let file = self.lock_file(handle)?;
        let deadline = std::time::Instant::now() + LOCK_WAIT;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Some(Lock(file))),
                Err(stdfs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(LOCK_RETRY);
                }
                Err(stdfs::TryLockError::WouldBlock) => return Ok(None),
                Err(stdfs::TryLockError::Error(error)) => return Err(error.into()),
            }
        }
    }

    /// An exclusive lock only if it is free now.
    fn try_lock_now(&self, handle: &str) -> Result<Option<Lock>> {
        let file = self.lock_file(handle)?;
        match file.try_lock() {
            Ok(()) => Ok(Some(Lock(file))),
            Err(stdfs::TryLockError::WouldBlock) => Ok(None),
            Err(stdfs::TryLockError::Error(error)) => Err(error.into()),
        }
    }
}

/// A held volume lock.
pub struct Lock(File);

impl Drop for Lock {
    fn drop(&mut self) {
        // closing alone keeps the lock while a child forked meanwhile
        // holds the open file, until it execs.
        let _ = self.0.unlock();
    }
}

pub enum Stage {
    /// The handle was already published with the same spec.
    Live(Volume),
    Staged(Staged),
}

/// Files ready to replace a live volume's; dropping it discards them.
pub struct Replacement {
    store: Volumes,
    handle: String,
    next: Staged,
    /// Links dropped because they resolved outside the volume.
    pub dropped: usize,
}

/// Owns the displaced or rejected workspace until cleanup is safe.
#[must_use = "drop the cleanup after releasing any caller locks"]
pub struct ReplacementCleanup {
    _stage: Staged,
}

impl Replacement {
    /// Swap the files in with one exchange of directories: readers see the
    /// old files or the new.
    pub fn commit(self) -> Result<usize> {
        self.exchange(None)
    }

    /// Try the volume lock only while caller admission holds. Do not keep the
    /// admission guard across retries, and recheck it before each lock attempt.
    /// `Ok(None)` means the caller withdrew admission before any exchange.
    pub fn commit_deferred_cleanup_guarded<G>(
        self,
        mut admit: impl FnMut() -> Option<G>,
        mut before_wait: impl FnMut(),
    ) -> (Result<Option<usize>>, ReplacementCleanup) {
        let result = (|| {
            let Some(mut guard) = admit() else {
                return Ok(None);
            };
            let file = self.store.lock_file(&self.handle)?;
            let deadline = std::time::Instant::now() + LOCK_WAIT;
            loop {
                match file.try_lock() {
                    Ok(()) => return self.exchange_locked(&Lock(file), None).map(Some),
                    Err(stdfs::TryLockError::WouldBlock)
                        if std::time::Instant::now() < deadline =>
                    {
                        drop(guard);
                        before_wait();
                        std::thread::sleep(LOCK_RETRY);
                        let Some(next) = admit() else {
                            return Ok(None);
                        };
                        guard = next;
                    }
                    Err(stdfs::TryLockError::WouldBlock) => {
                        return Err(Error::Conflict(
                            "the volume is being copied or exported; retry".into(),
                        ));
                    }
                    Err(stdfs::TryLockError::Error(error)) => return Err(error.into()),
                }
            }
        })();
        (result, ReplacementCleanup { _stage: self.next })
    }

    /// Publish a generation's final workspace once. The witness moves with
    /// the directory, so replay after exchange does not overwrite later edits.
    #[cfg(target_os = "linux")]
    pub fn commit_generation(self, generation: &str) -> Result<usize> {
        self.exchange(Some(generation))
    }

    fn exchange(&self, generation: Option<&str>) -> Result<usize> {
        let Some(lock) = self.store.try_lock(&self.handle)? else {
            return Err(Error::Conflict(
                "the volume is being copied or exported; retry".into(),
            ));
        };
        self.exchange_locked(&lock, generation)
    }

    fn exchange_locked(&self, _lock: &Lock, generation: Option<&str>) -> Result<usize> {
        #[cfg(not(target_os = "linux"))]
        let _ = generation;
        #[cfg(target_os = "linux")]
        if let Some(generation) = generation {
            const WITNESS: &str = "user.ev.final-generation";
            let live = self.store.path(&self.handle);
            let mut bytes = [0; 128];
            match rustix::fs::getxattr(&live, WITNESS, &mut bytes[..]) {
                Ok(n) if &bytes[..n] == generation.as_bytes() => {
                    fs::sync(&self.store.root.join("live").join(&self.handle))?;
                    return Ok(self.dropped);
                }
                Ok(_) | Err(rustix::io::Errno::NODATA) => {}
                Err(error) => return Err(io::Error::from(error).into()),
            }
            rustix::fs::setxattr(
                self.next.data(),
                WITNESS,
                generation.as_bytes(),
                rustix::fs::XattrFlags::empty(),
            )
            .map_err(io::Error::from)?;
            fs::sync(&self.next.data())?;
        }
        rustix::fs::renameat_with(
            rustix::fs::CWD,
            self.next.data(),
            rustix::fs::CWD,
            self.store.path(&self.handle),
            rustix::fs::RenameFlags::EXCHANGE,
        )
        .map_err(io::Error::from)?;
        fs::sync(&self.store.root.join("live").join(&self.handle))?;
        // dropping the stage removes the old files, now in its place.
        Ok(self.dropped)
    }
}

/// A live volume under a shared lock.
pub struct Reader {
    volume: Volume,
    _lock: Lock,
}

impl Reader {
    pub fn volume(&self) -> &Volume {
        &self.volume
    }

    /// `from` as a directory of this volume, without traversing links.
    pub fn directory(&self, from: &Path) -> Result<PathBuf> {
        let path = beneath(&self.volume.path, from)?;
        if !stdfs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
            return Err(invalid(format!(
                "{} is not a directory of volume {}",
                from.display(),
                self.volume.handle
            )));
        }
        Ok(path)
    }
}

/// A volume out of `live` whose data is not yet removed.
pub struct Retired(PathBuf);

impl Retired {
    pub fn remove(self) -> Result<()> {
        remove_tree(&self.0)
    }
}

/// A volume being created. Dropping it without publishing discards its data.
pub struct Staged {
    store: Volumes,
    init: PathBuf,
    volume: Volume,
    copier: Copier,
    _lock: Lock,
}

impl Staged {
    pub fn data(&self) -> PathBuf {
        self.init.join("data")
    }

    pub fn volume(&self) -> &Volume {
        &self.volume
    }

    /// Copy a host directory to `to` in this volume, as for an input taken
    /// from the caller's checkout, leaving out the entries `skip` names
    /// relative to `source`.
    pub fn copy_dir(
        &mut self,
        source: &Path,
        to: &Path,
        skip: &BTreeSet<PathBuf>,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<()> {
        if !stdfs::symlink_metadata(source).is_ok_and(|m| m.is_dir()) {
            return Err(invalid(format!("{} is not a directory", source.display())));
        }
        let destination = self.destination(to)?;
        let skipped = |path: &Path| {
            path.strip_prefix(source)
                .is_ok_and(|relative| skip.contains(relative))
        };
        self.copier.tree(source, &destination, &skipped, cancelled)
    }

    /// Copy `from` of a held volume to `to` in this volume. An empty `to`
    /// fills the staged root, which must still be empty; otherwise `to` must
    /// not exist yet. Callers make sure nothing writes to the source; the copy
    /// stops between files once `cancelled` says so.
    pub fn copy_in(
        &mut self,
        source: &Reader,
        from: &Path,
        to: &Path,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<()> {
        let source = source.directory(from)?;
        let destination = self.destination(to)?;
        self.copier
            .tree(&source, &destination, &|_| false, cancelled)
    }

    /// Where a copy to `to` goes: the empty root, or a new entry below it.
    fn destination(&self, to: &Path) -> Result<PathBuf> {
        if to.as_os_str().is_empty() {
            let data = self.data();
            if stdfs::read_dir(&data)?.next().is_some() {
                return Err(Error::Conflict("the volume root is not empty".into()));
            }
            stdfs::remove_dir(&data)?;
            return Ok(data);
        }
        let destination = beneath(&self.data(), to)?;
        if present(&destination)? {
            return Err(Error::Conflict(format!("{} already exists", to.display())));
        }
        Ok(destination)
    }

    pub fn publish(self) -> Result<Volume> {
        self.publish_with(None)
    }

    pub fn publish_session(
        self,
        session_id: &str,
        incarnation: &str,
    ) -> Result<Option<CreationOwnership>> {
        let binding = self.mark_creation(session_id, incarnation);
        self.publish_with(binding.as_ref())?;
        Ok(binding)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn mark_creation(&self, session_id: &str, incarnation: &str) -> Option<CreationOwnership> {
        check_handle(session_id).ok()?;
        check_handle(incarnation).ok()?;
        let generation = Volumes::new_handle().ok()?;
        let fd = data_fd(&self.data()).ok()?;
        rustix::fs::fsetxattr(
            fd,
            CREATION_XATTR,
            generation.as_bytes(),
            rustix::fs::XattrFlags::CREATE,
        )
        .ok()?;
        Some(CreationOwnership {
            version: 1,
            generation,
            session_id: session_id.to_owned(),
            incarnation: incarnation.to_owned(),
            handle: self.volume.handle.clone(),
            path: self.store.path(&self.volume.handle),
        })
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn mark_creation(&self, _: &str, _: &str) -> Option<CreationOwnership> {
        None
    }

    fn publish_with(mut self, binding: Option<&CreationOwnership>) -> Result<Volume> {
        self.volume.copy = self.copier.result();
        let data = self.data();
        let mut header = serde_json::to_value(&self.volume)?;
        if let Some(binding) = binding {
            header["creation_ownership"] = serde_json::to_value(binding)?;
        }
        fs::replace(
            &self.init.join(METADATA),
            &serde_json::to_vec_pretty(&header)?,
        )?;
        sync_all(&data)?;
        let live = self.store.root.join("live").join(&self.volume.handle);
        stdfs::rename(&self.init, &live)?;
        fs::sync(&self.store.root.join("live"))?;
        fs::sync(&self.store.root.join("init"))?;
        Ok(self.volume.clone())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        let _ = remove_tree(&self.init);
    }
}

/// Write a directory's files as a tar stream, as a volume exports. A failure
/// never ends the stream with a valid trailer.
pub fn export_dir(directory: &Path, skip: &BTreeSet<PathBuf>, out: impl Write) -> Result<()> {
    export(directory, skip, false, out)
}

/// Like [`export_dir`], for a directory that programs may still change: a
/// file that grows while it is read is cut at the size it had, as a log
/// keeps growing, and entries removed meanwhile are left out. A file that
/// shrinks still fails the export.
pub fn snapshot_dir(directory: &Path, skip: &BTreeSet<PathBuf>, out: impl Write) -> Result<()> {
    export(directory, skip, true, out)
}

fn export(directory: &Path, skip: &BTreeSet<PathBuf>, live: bool, out: impl Write) -> Result<()> {
    let failed = std::rc::Rc::new(std::cell::Cell::new(false));
    let mut builder = tar::Builder::new(Fused {
        inner: out,
        failed: failed.clone(),
    });
    builder.follow_symlinks(false);
    // keep modification times: Git's index and build tools rely on them.
    builder.mode(tar::HeaderMode::Complete);
    let root = stdfs::canonicalize(directory)?;
    if let Err(error) = append_tree(&mut builder, &root, directory, Path::new(""), skip, live) {
        // dropping the builder writes a trailer; refuse it.
        failed.set(true);
        return Err(error);
    }
    let mut out = builder.into_inner()?;
    out.write_all(END)?;
    out.flush()?;
    Ok(())
}

/// What Git ignores in `directory`, relative to it, with an ignored directory
/// named once: build output and caches that would make a copy huge. Nothing
/// is ignored outside a Git checkout or when Git fails.
pub fn git_ignored(directory: &Path) -> BTreeSet<PathBuf> {
    let Ok(output) = std::process::Command::new("git")
        .arg("-C")
        .arg(directory)
        // ls-files must not start a checkout's own fsmonitor command.
        .args(["-c", "core.fsmonitor=false"])
        .args(IGNORED_ARGS)
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .output()
    else {
        return BTreeSet::new();
    };
    if !output.status.success() {
        return BTreeSet::new();
    }
    ignored_paths(&output.stdout)
}

const IGNORED_ARGS: &[&str] = &[
    "ls-files",
    "-z",
    "--others",
    "--ignored",
    "--exclude-standard",
    "--directory",
];

/// Find ignored paths for server composition. Cancellation kills and reaps
/// Git before returning. A failed Git operation (including outside a checkout)
/// retains the empty-set fallback, but incomplete output must not be copied.
pub async fn git_ignored_cancellable(
    directory: &Path,
    cancellation: &tokio_util::sync::CancellationToken,
) -> Result<BTreeSet<PathBuf>> {
    match crate::project::run_git_bytes(directory, IGNORED_ARGS, false, cancellation).await {
        Ok(bytes) => Ok(ignored_paths(&bytes)),
        Err(Error::Invalid(_)) => Ok(BTreeSet::new()),
        Err(error) => Err(error),
    }
}

fn ignored_paths(bytes: &[u8]) -> BTreeSet<PathBuf> {
    bytes
        .split(|byte| *byte == 0)
        .filter(|name| !name.is_empty())
        .map(|name| {
            use std::os::unix::ffi::OsStrExt as _;
            let name = name.strip_suffix(b"/").unwrap_or(name);
            PathBuf::from(std::ffi::OsStr::from_bytes(name))
        })
        .collect()
}

/// Follows a complete archive. A tar reader accepts a stream cut at a block
/// boundary as finished; the marker tells a cut stream from a whole one.
const END: &[u8] = b"ev-archive-end\n";

/// Unpack a tar stream into an empty directory, with the checks of
/// [`Volumes::import`]. With `drop_escaping`, links that leave the directory
/// are removed instead of failing; their count is returned.
pub fn import_dir(archive: impl Read, directory: &Path, drop_escaping: bool) -> Result<usize> {
    unpack(archive, directory, drop_escaping)
}

/// Remove a tree even when its contents made directories read-only.
fn remove_tree(path: &Path) -> Result<()> {
    fn writable(path: &Path) -> io::Result<()> {
        let metadata = stdfs::symlink_metadata(path)?;
        if metadata.is_dir() {
            if metadata.mode() & 0o700 != 0o700 {
                stdfs::set_permissions(
                    path,
                    stdfs::Permissions::from_mode(metadata.mode() | 0o700),
                )?;
            }
            for entry in stdfs::read_dir(path)? {
                writable(&entry?.path())?;
            }
        }
        Ok(())
    }
    match writable(path).and_then(|()| stdfs::remove_dir_all(path)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub fn check_handle(handle: &str) -> Result<()> {
    if valid_hex(handle, 32) || valid_hex(handle, 64) {
        Ok(())
    } else {
        Err(invalid("invalid volume handle"))
    }
}

/// A relative path made of plain components, none of them a link, below
/// `root`. The final component may be absent.
fn beneath(root: &Path, relative: &Path) -> Result<PathBuf> {
    let mut path = root.to_path_buf();
    for component in relative.components() {
        let Component::Normal(part) = component else {
            return Err(invalid("volume paths are relative, without . or .."));
        };
        if stdfs::symlink_metadata(&path)?.file_type().is_symlink() {
            return Err(invalid("volume paths cannot traverse links"));
        }
        path.push(part);
    }
    if present(&path)? && stdfs::symlink_metadata(&path)?.file_type().is_symlink() {
        return Err(invalid("volume paths cannot traverse links"));
    }
    Ok(path)
}

fn present(path: &Path) -> Result<bool> {
    match stdfs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error.into()),
    }
}

fn make_dir(path: &Path, mode: u32) -> Result<()> {
    stdfs::DirBuilder::new().mode(mode).create(path)?;
    Ok(())
}

/// Flush staged data before publication. One syncfs covers the whole tree on
/// Linux; elsewhere every file and directory is synced.
fn sync_all(path: &Path) -> Result<()> {
    #[cfg(target_os = "linux")]
    {
        rustix::fs::syncfs(File::open(path)?).map_err(io::Error::from)?;
        Ok(())
    }
    #[cfg(not(target_os = "linux"))]
    {
        sync_tree(path)
    }
}

#[cfg(not(target_os = "linux"))]
fn sync_tree(path: &Path) -> Result<()> {
    let metadata = stdfs::symlink_metadata(path)?;
    if metadata.is_dir() {
        for entry in stdfs::read_dir(path)? {
            sync_tree(&entry?.path())?;
        }
        fs::sync(path)
    } else if metadata.is_file() {
        File::open(path)?.sync_all()?;
        Ok(())
    } else {
        Ok(())
    }
}

/// Copies trees, sharing file extents where the filesystem supports it.
#[derive(Default)]
struct Copier {
    /// Set once cloning fails, so later files skip the attempt.
    #[cfg(target_os = "linux")]
    no_reflink: bool,
    cloned: bool,
    copied: bool,
    #[cfg(test)]
    copy_override: Copy,
    #[cfg(test)]
    fail_spawn_after: Option<usize>,
    #[cfg(all(test, target_os = "macos"))]
    clone_error: Option<rustix::io::Errno>,
}

impl Copier {
    fn result(&self) -> Copy {
        match (self.cloned, self.copied) {
            (_, true) => Copy::Copy,
            (true, false) => Copy::Reflink,
            (false, false) => Copy::None,
        }
    }

    fn tree(
        &mut self,
        source: &Path,
        destination: &Path,
        skip: &dyn Fn(&Path) -> bool,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) -> Result<()> {
        #[cfg(not(target_os = "linux"))]
        let limit = 4;
        #[cfg(target_os = "linux")]
        let mut limit = 4;
        #[cfg(target_os = "linux")]
        {
            // the Btrfs lab regressed at four concurrent namespace writers.
            // its stable statfs magic identifies a policy limit, not support
            // for reflinks: each file still probes the actual operation.
            const BTRFS_MAGIC: u64 = 0x9123_683e;
            if let Ok(file) = File::open(destination.parent().unwrap_or(source))
                && let Ok(stat) = rustix::fs::fstatfs(file)
                && stat.f_type.cast_unsigned() == BTRFS_MAGIC
            {
                limit = 2;
            }
        }
        let workers = std::thread::available_parallelism()
            .map_or(1, usize::from)
            .min(limit);
        self.tree_with_workers(source, destination, skip, cancelled, workers)
    }

    fn tree_with_workers(
        &mut self,
        source: &Path,
        destination: &Path,
        skip: &dyn Fn(&Path) -> bool,
        cancelled: &(dyn Fn() -> bool + Sync),
        workers: usize,
    ) -> Result<()> {
        if workers <= 1 {
            return copy_tree(
                source,
                destination,
                skip,
                cancelled,
                true,
                &mut |from, to| self.file(from, to),
            );
        }
        let failed = AtomicBool::new(false);
        let error = Mutex::new(None);
        #[cfg(test)]
        let copy_override = self.copy_override;
        #[cfg(all(test, target_os = "macos"))]
        let clone_error = self.clone_error;
        std::thread::scope(|scope| {
            let (sender, receiver) = flume::bounded::<(PathBuf, PathBuf)>(workers * 2);
            let mut handles = Vec::with_capacity(workers);
            for _ in 0..workers {
                let receiver = receiver.clone();
                let failed = &failed;
                let error = &error;
                let run = move || {
                    let mut copier = Self {
                        #[cfg(test)]
                        copy_override,
                        #[cfg(all(test, target_os = "macos"))]
                        clone_error,
                        ..Self::default()
                    };
                    copier.copy_files(receiver, failed, error, cancelled);
                    copier
                };
                #[cfg(test)]
                let worker = if self.fail_spawn_after == Some(handles.len()) {
                    Err(io::Error::other("injected thread spawn failure"))
                } else {
                    std::thread::Builder::new()
                        .name("ev-volume-copy".into())
                        .spawn_scoped(scope, run)
                };
                #[cfg(not(test))]
                let worker = std::thread::Builder::new()
                    .name("ev-volume-copy".into())
                    .spawn_scoped(scope, run);
                match worker {
                    Ok(worker) => handles.push(worker),
                    Err(cause) => {
                        let mut first = error.lock().unwrap();
                        if first.is_none() {
                            *first = Some(cause.into());
                        }
                        failed.store(true, Ordering::Relaxed);
                        break;
                    }
                }
            }
            drop(receiver);
            let stopped = || cancelled() || failed.load(Ordering::Relaxed);
            let traversal = copy_tree(
                source,
                destination,
                skip,
                &stopped,
                false,
                &mut |from, to| {
                    sender
                        .send((from.to_owned(), to.to_owned()))
                        .map_err(|_| io::Error::other("volume copy workers stopped").into())
                },
            );
            drop(sender);
            let mut panicked = false;
            for handle in handles {
                match handle.join() {
                    Ok(copier) => {
                        self.cloned |= copier.cloned;
                        self.copied |= copier.copied;
                    }
                    Err(_) => panicked = true,
                }
            }
            if let Some(cause) = error.lock().unwrap().take() {
                return Err(cause);
            }
            if panicked {
                return Err(io::Error::other("volume copy worker panicked").into());
            }
            traversal?;
            finish_directory_modes(source, destination, cancelled)
        })
    }

    #[cfg(target_os = "macos")]
    #[cfg_attr(not(test), allow(clippy::unused_self))] // tests inject clone failures through the receiver.
    fn clone_file(&self, source: &File, destination: &Path) -> rustix::io::Result<()> {
        #[cfg(test)]
        if let Some(error) = self.clone_error {
            return Err(error);
        }
        rustix::fs::fclonefileat(
            source,
            rustix::fs::CWD,
            destination,
            rustix::fs::CloneFlags::NOOWNERCOPY,
        )
    }

    fn copy_files(
        &mut self,
        receiver: flume::Receiver<(PathBuf, PathBuf)>,
        failed: &AtomicBool,
        error: &Mutex<Option<Error>>,
        cancelled: &(dyn Fn() -> bool + Sync),
    ) {
        // drain after failure so a producer blocked on a full queue always
        // wakes; staging cannot be removed until every worker is joined.
        for (from, to) in receiver {
            if failed.load(Ordering::Relaxed) {
                continue;
            }
            let result = if cancelled() {
                Err(Error::Cancelled)
            } else {
                self.file(&from, &to)
            };
            if let Err(cause) = result {
                let mut first = error.lock().unwrap();
                if first.is_none() {
                    *first = Some(cause);
                }
                failed.store(true, Ordering::Relaxed);
            }
        }
    }

    fn file(&mut self, source: &Path, destination: &Path) -> Result<()> {
        let mut from = stdfs::OpenOptions::new()
            .read(true)
            .custom_flags(
                (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK)
                    .bits()
                    .cast_signed(),
            )
            .open(source)?;
        let metadata = from.metadata()?;
        if !metadata.is_file() {
            return Err(invalid("volume copy sources must be regular files"));
        }
        let mode = metadata.mode() & 0o7777;
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        let clone_allowed = {
            #[cfg(test)]
            {
                self.copy_override != Copy::Copy
            }
            #[cfg(not(test))]
            {
                true
            }
        };
        #[cfg(target_os = "macos")]
        {
            use std::os::macos::fs::MetadataExt;

            // small files cost more to clone; attributes and flags must not leak
            // into copies that previously carried only bytes, mode and mtime.
            if clone_allowed
                && metadata.len() >= 1024 * 1024
                && metadata.st_flags() == 0
                && rustix::fs::flistxattr(&from, &mut [0_u8; 0][..]) == Ok(0)
                && self.clone_file(&from, destination).is_ok()
            {
                let to = stdfs::OpenOptions::new()
                    .read(true)
                    .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed())
                    .open(destination)?;
                finish(&to, mode, &metadata)?;
                self.cloned = true;
                return Ok(());
            }
        }
        let mut to = stdfs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(destination)?;
        #[cfg(target_os = "linux")]
        if clone_allowed && !self.no_reflink {
            if rustix::fs::ioctl_ficlone(&to, &from).is_ok() {
                self.cloned = true;
                return finish(&to, mode, &metadata);
            }
            self.no_reflink = true;
        }
        self.copied = true;
        io::copy(&mut from, &mut to)?;
        finish(&to, mode, &metadata)
    }
}

fn copy_tree(
    source: &Path,
    destination: &Path,
    skip: &dyn Fn(&Path) -> bool,
    cancelled: &dyn Fn() -> bool,
    directory_modes: bool,
    file: &mut dyn FnMut(&Path, &Path) -> Result<()>,
) -> Result<()> {
    let mode = stdfs::symlink_metadata(source)?.mode() & 0o7777;
    make_dir(destination, 0o700)?;
    for entry in stdfs::read_dir(source)? {
        if cancelled() {
            return Err(Error::Cancelled);
        }
        let entry = entry?;
        let from = entry.path();
        if skip(&from) {
            continue;
        }
        let to = destination.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&from, &to, skip, cancelled, directory_modes, file)?;
        } else if kind.is_symlink() {
            std::os::unix::fs::symlink(stdfs::read_link(&from)?, &to)?;
        } else if kind.is_file() {
            file(&from, &to)?;
        }
        // sockets, fifos and devices are runtime state, not volume data.
    }
    if directory_modes {
        stdfs::set_permissions(destination, stdfs::Permissions::from_mode(mode | 0o700))?;
    }
    Ok(())
}

fn finish_directory_modes(
    source: &Path,
    destination: &Path,
    cancelled: &dyn Fn() -> bool,
) -> Result<()> {
    if cancelled() {
        return Err(Error::Cancelled);
    }
    for entry in stdfs::read_dir(destination)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            finish_directory_modes(&source.join(entry.file_name()), &entry.path(), cancelled)?;
        }
    }
    let metadata = stdfs::symlink_metadata(source)?;
    if !metadata.is_dir() {
        return Err(invalid("volume copy source directory changed"));
    }
    // delay special bits such as setgid until no worker can create children.
    // a second walk keeps pending directory metadata out of an unbounded list.
    stdfs::set_permissions(
        destination,
        stdfs::Permissions::from_mode((metadata.mode() & 0o7777) | 0o700),
    )?;
    Ok(())
}

/// Give a copied file its source's mode and modification time: Git's index
/// and build tools compare times, so a fresh time would look like a change.
fn finish(to: &File, mode: u32, metadata: &stdfs::Metadata) -> Result<()> {
    to.set_permissions(stdfs::Permissions::from_mode(mode))?;
    if let Ok(modified) = metadata.modified() {
        to.set_modified(modified)?;
    }
    Ok(())
}

fn append_tree<W: Write>(
    builder: &mut tar::Builder<W>,
    root: &Path,
    source: &Path,
    name: &Path,
    skip: &BTreeSet<PathBuf>,
    live: bool,
) -> Result<()> {
    let mut entries = match stdfs::read_dir(source) {
        Err(error) if live && error.kind() == io::ErrorKind::NotFound => return Ok(()),
        entries => entries?.collect::<io::Result<Vec<_>>>()?,
    };
    // Git only adds objects, and refs name them: reading a repository's
    // objects last keeps every ref read earlier whole, even while commits
    // are made during a snapshot.
    let git = source.file_name().is_some_and(|name| name == ".git");
    entries.sort_by_key(|entry| (git && entry.file_name() == "objects", entry.file_name()));
    for entry in entries {
        let from = entry.path();
        let kind = entry.file_type()?;
        let path = name.join(entry.file_name());
        if skip.contains(&path) {
            continue;
        }
        let appended = if kind.is_dir() {
            builder
                .append_dir(&path, &from)
                .map_err(Error::from)
                .and_then(|()| append_tree(builder, root, &from, &path, skip, live))
        } else if kind.is_symlink() {
            append_symlink(builder, root, &from, &path)
        } else if kind.is_file() {
            append_file(builder, &from, &path, live)
        } else {
            Ok(())
        };
        match appended {
            // a live directory loses entries while it is read; skip them.
            Err(Error::Io(error)) if live && error.kind() == io::ErrorKind::NotFound => {}
            appended => appended?,
        }
    }
    Ok(())
}

/// Relocate absolute links into the exported tree; outside links retain
/// their targets so the importer can apply its strict or checkout policy.
fn append_symlink<W: Write>(
    builder: &mut tar::Builder<W>,
    root: &Path,
    from: &Path,
    path: &Path,
) -> Result<()> {
    let target = stdfs::read_link(from)?;
    let target = if let Ok(inside) = target.strip_prefix(root)
        && inside
            .components()
            .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
    {
        let mut relative = PathBuf::new();
        for _ in path.parent().unwrap_or(Path::new("")).components() {
            relative.push("..");
        }
        relative.push(inside);
        if relative.as_os_str().is_empty() {
            relative.push(".");
        }
        relative
    } else {
        target
    };
    let mut header = tar::Header::new_gnu();
    header.set_metadata_in_mode(&stdfs::symlink_metadata(from)?, tar::HeaderMode::Complete);
    builder.append_link(&mut header, path, target)?;
    Ok(())
}

/// Append a file with exactly the size its header records, so a file that
/// shrinks while it is read fails the export instead of misframing the
/// archive. One that grows fails too, unless `live` copies it as far as it
/// was when opened.
fn append_file<W: Write>(
    builder: &mut tar::Builder<W>,
    from: &Path,
    path: &Path,
    live: bool,
) -> Result<()> {
    let file = stdfs::OpenOptions::new()
        .read(true)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits().cast_signed())
        .open(from)?;
    let metadata = file.metadata()?;
    let mut header = tar::Header::new_gnu();
    header.set_metadata_in_mode(&metadata, tar::HeaderMode::Complete);
    let size = metadata.len();
    let mut exact = Exact {
        inner: file.take(size),
        left: size,
    };
    builder.append_data(&mut header, path, &mut exact)?;
    let grew = !live && exact.inner.into_inner().metadata()?.len() != size;
    if exact.left != 0 || grew {
        return Err(invalid(format!(
            "{} changed while it was read",
            from.display()
        )));
    }
    Ok(())
}

/// Counts what a reader still owes.
struct Exact<R> {
    inner: R,
    left: u64,
}

impl<R: Read> Read for Exact<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.inner.read(buffer)?;
        if count == 0 && self.left > 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "a file shrank while it was read",
            ));
        }
        self.left -= count as u64;
        Ok(count)
    }
}

/// Refuses writes once the export failed, so a dropped builder cannot finish
/// a partial archive with a valid trailer.
struct Fused<W> {
    inner: W,
    failed: std::rc::Rc<std::cell::Cell<bool>>,
}

impl<W: Write> Write for Fused<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.failed.get() {
            return Err(io::Error::other("the export failed"));
        }
        self.inner.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.failed.get() {
            return Err(io::Error::other("the export failed"));
        }
        self.inner.flush()
    }
}

/// A reader that fails once it has passed `left` bytes, where `take` would
/// end quietly and pass a truncated archive.
pub struct Bounded<R> {
    inner: R,
    left: u64,
}

impl<R> Bounded<R> {
    pub fn new(inner: R, limit: u64) -> Self {
        Self { inner, left: limit }
    }
}

impl<R: Read> Read for Bounded<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = self.inner.read(buffer)?;
        self.left = self
            .left
            .checked_sub(count as u64)
            .ok_or_else(|| io::Error::other("the archive exceeds its size limit"))?;
        Ok(count)
    }
}

/// Unpack a tar stream into an empty directory. Only regular files,
/// directories and links that resolve inside the volume are accepted, and
/// ownership, setuid, setgid and sticky bits and extended attributes are
/// dropped; permission bits are kept. With
/// `drop_escaping`, links that leave the volume are removed and counted
/// instead of failing the import.
fn unpack(archive: impl Read, destination: &Path, drop_escaping: bool) -> Result<usize> {
    let mut archive = tar::Archive::new(archive);
    // without preserved permissions tar keeps only the 0o777 bits.
    archive.set_preserve_permissions(false);
    archive.set_preserve_ownerships(false);
    archive.set_unpack_xattrs(false);
    archive.set_overwrite(false);
    for entry in archive.entries()? {
        let mut entry = entry?;
        if !matches!(
            entry.header().entry_type(),
            tar::EntryType::Regular | tar::EntryType::Directory | tar::EntryType::Symlink
        ) {
            return Err(invalid(
                "volume archives contain only files, directories and links",
            ));
        }
        let directory = entry.header().entry_type() == tar::EntryType::Directory;
        let path = destination.join(entry.path()?);
        if !entry.unpack_in(destination)? {
            return Err(invalid("volume archive entry escapes the volume"));
        }
        // a read-only directory must still take its children.
        if directory
            && let Ok(metadata) = stdfs::symlink_metadata(&path)
            && metadata.is_dir()
            && metadata.mode() & 0o700 != 0o700
        {
            stdfs::set_permissions(
                &path,
                stdfs::Permissions::from_mode(metadata.mode() | 0o700),
            )?;
        }
    }
    // what follows the tar trailer is padding and the end marker, nothing
    // else; a stream that fails or ends early fails the import. Stop at the
    // marker rather than wait for the stream to close.
    let mut stream = archive.into_inner();
    let mut rest = Vec::new();
    let mut buffer = [0; 512];
    while !rest.ends_with(END) && rest.len() < 64 << 10 {
        let count = stream.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        rest.extend_from_slice(&buffer[..count]);
    }
    let complete = rest
        .strip_suffix(END)
        .is_some_and(|padding| padding.iter().all(|byte| *byte == 0));
    if !complete {
        return Err(invalid(
            if !rest.is_empty() && rest.iter().all(|byte| *byte == 0) {
                "the volume archive has no end marker; upgrade the ev server it came from"
            } else {
                "the volume archive ended early"
            },
        ));
    }
    let mut escaping = Vec::new();
    check_links(destination, Path::new(""), &mut escaping)?;
    if !drop_escaping && !escaping.is_empty() {
        return Err(invalid("volume archive links must stay inside the volume"));
    }
    for link in &escaping {
        stdfs::remove_file(destination.join(link))?;
    }
    Ok(escaping.len())
}

/// Collect the links below `directory` that resolve outside `root`, whether
/// or not their targets exist yet.
fn check_links(root: &Path, directory: &Path, escaping: &mut Vec<PathBuf>) -> Result<()> {
    for entry in stdfs::read_dir(root.join(directory))? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let relative = directory.join(entry.file_name());
        if kind.is_dir() {
            check_links(root, &relative, escaping)?;
        } else if kind.is_symlink() && !resolves_inside(root, &relative) {
            escaping.push(relative);
        }
    }
    Ok(())
}

/// Follow the link at `link` (relative to `root`) one component at a time,
/// through other links, and say whether it never leaves `root`.
fn resolves_inside(root: &Path, link: &Path) -> bool {
    use std::collections::VecDeque;
    use std::ffi::OsString;
    /// Queue a relative target's components ahead of what remains.
    fn queue(pending: &mut VecDeque<OsString>, target: &Path) -> bool {
        if target.is_absolute() {
            return false;
        }
        for component in target.components().rev() {
            pending.push_front(component.as_os_str().to_owned());
        }
        true
    }
    let mut stack: Vec<OsString> = link
        .parent()
        .into_iter()
        .flat_map(Path::components)
        .map(|c| c.as_os_str().to_owned())
        .collect();
    let mut pending = VecDeque::new();
    match stdfs::read_link(root.join(link)) {
        Ok(target) if queue(&mut pending, &target) => {}
        _ => return false,
    }
    let mut hops = 0;
    while let Some(part) = pending.pop_front() {
        match Path::new(&part).components().next() {
            Some(Component::CurDir) => {}
            Some(Component::ParentDir) => {
                if stack.pop().is_none() {
                    return false;
                }
            }
            Some(Component::Normal(name)) => {
                stack.push(name.to_owned());
                let here = stack.iter().fold(root.to_path_buf(), |p, c| p.join(c));
                if let Ok(next) = stdfs::read_link(&here) {
                    hops += 1;
                    stack.pop();
                    if hops > 40 || !queue(&mut pending, &next) {
                        return false;
                    }
                }
            }
            _ => return false,
        }
    }
    true
}

#[cfg(test)]
mod perf;
#[cfg(all(test, target_os = "linux"))]
mod reclaim;
#[cfg(test)]
mod tests;
