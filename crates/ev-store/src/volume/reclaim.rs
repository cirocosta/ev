//! Disabled reclamation primitives. No lifecycle caller.
use super::*;
use rustix::{fs as rf, io::Errno};
use std::os::{
    fd::{AsFd, OwnedFd},
    unix::ffi::OsStrExt,
};

const DIR: rf::OFlags = rf::OFlags::RDONLY
    .union(rf::OFlags::DIRECTORY)
    .union(rf::OFlags::NOFOLLOW)
    .union(rf::OFlags::CLOEXEC);
const READ: rf::OFlags = rf::OFlags::RDONLY
    .union(rf::OFlags::NONBLOCK)
    .union(rf::OFlags::NOFOLLOW)
    .union(rf::OFlags::CLOEXEC);
const MARKER: &str = "user.ev.reclaim-v1";

fn os<T>(result: rustix::io::Result<T>) -> Result<T> {
    Ok(result.map_err(io::Error::from)?)
}
fn directory(parent: &impl AsFd, name: &str) -> Result<Option<OwnedFd>> {
    match rf::openat2(
        parent,
        name,
        DIR,
        rf::Mode::empty(),
        rf::ResolveFlags::NO_XDEV,
    ) {
        Ok(fd) => Ok(Some(fd)),
        Err(Errno::NOENT) => Ok(None),
        Err(err) => os(Err(err)),
    }
}
fn required(parent: &impl AsFd, name: &str) -> Result<OwnedFd> {
    directory(parent, name)?.ok_or_else(|| io::Error::from(io::ErrorKind::NotFound).into())
}
fn same(parent: &impl AsFd, name: &str, fd: &impl AsFd) -> Result<()> {
    same_entry(parent, std::ffi::OsStr::new(name), fd)
}

fn same_entry(parent: &impl AsFd, name: &std::ffi::OsStr, fd: &impl AsFd) -> Result<()> {
    let found = os(rf::statat(parent, name, rf::AtFlags::SYMLINK_NOFOLLOW))?;
    let held = os(rf::fstat(fd))?;
    if (found.st_dev, found.st_ino) != (held.st_dev, held.st_ino) {
        return Err(Error::Conflict("reclaim entry changed".into()));
    }
    Ok(())
}
fn matches(fd: &impl AsFd, key: &str, generation: &str) -> Result<bool> {
    let mut bytes = [0; 32];
    match rf::fgetxattr(fd, key, &mut bytes[..]) {
        Ok(n) => Ok(n == bytes.len() && bytes == generation.as_bytes()),
        Err(Errno::NODATA | Errno::RANGE) => Ok(false),
        Err(err) => os(Err(err)),
    }
}

/// Holds the original handle lock through inspection, retirement and unlink.
struct Reclaim<'a> {
    binding: &'a CreationOwnership,
    live: OwnedFd,
    dead: OwnedFd,
    name: String,
    _lock: Lock,
}

#[derive(Debug, PartialEq, Eq)]
enum Retirement {
    Missing,
    Unproven,
    Retired,
}

impl<'a> Reclaim<'a> {
    fn open(store: &Volumes, binding: &'a CreationOwnership) -> Result<Self> {
        check_handle(&binding.handle)?;
        if binding.version != 1 || !valid_hex(&binding.generation, 32) {
            return Err(invalid("invalid reclaim generation"));
        }
        let root = stdfs::canonicalize(&store.root)?;
        if root.join("live").join(&binding.handle).join("data") != binding.path {
            return Err(invalid("reclaim path does not match the store"));
        }
        let root = os(rf::open(&root, DIR, rf::Mode::empty()))?;
        let locks = required(&root, "locks")?;
        let file = File::from(os(rf::openat(
            &locks,
            binding.handle.as_str(),
            READ,
            rf::Mode::empty(),
        ))?);
        fs::check_file(&file, Path::new(&binding.handle))?;
        match file.try_lock() {
            Ok(()) => (),
            Err(stdfs::TryLockError::WouldBlock) => {
                return Err(Error::Conflict("volume is busy".into()));
            }
            Err(stdfs::TryLockError::Error(err)) => return Err(err.into()),
        }
        same(&locks, &binding.handle, &file)?;
        Ok(Self {
            binding,
            live: required(&root, "live")?,
            dead: required(&root, "dead")?,
            name: format!("reclaim-v1-{}-{}", binding.handle, binding.generation),
            _lock: Lock(file),
        })
    }

    fn verify_dead(&self, fd: &impl AsFd) -> Result<()> {
        same(&self.dead, &self.name, fd)?;
        if !matches(fd, MARKER, &self.binding.generation)? {
            return Err(Error::Conflict("tombstone generation mismatch".into()));
        }
        Ok(())
    }

    // Caller syncs the armed receipt before calling, while holding this lock.
    fn retire(&self) -> Result<Retirement> {
        self.retire_with(|_| Ok(()))
    }

    fn retire_with(&self, checkpoint: impl Fn(&str) -> Result<()>) -> Result<Retirement> {
        if let Some(fd) = directory(&self.dead, &self.name)? {
            self.verify_dead(&fd)?;
            self.sync_rename(&checkpoint)?;
            return Ok(Retirement::Retired);
        }
        let binding = self.binding;
        let Some(outer) = directory(&self.live, &binding.handle)? else {
            return Ok(Retirement::Missing);
        };
        let header = match rf::openat(&outer, METADATA, READ, rf::Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(Errno::NOENT) => return Ok(Retirement::Unproven),
            Err(err) => return os(Err(err)),
        };
        fs::check_file(&header, Path::new(METADATA))?;
        let bytes = fs::read_from_file(header.try_clone()?, 1 << 20)?;
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
            return Ok(Retirement::Unproven);
        };
        if value["handle"] != binding.handle
            || !serde_json::from_value::<CreationOwnership>(value["creation_ownership"].clone())
                .is_ok_and(|found| &found == binding)
        {
            return Ok(Retirement::Unproven);
        }
        let Some(data) = directory(&outer, "data")? else {
            return Ok(Retirement::Unproven);
        };
        if !matches(&data, CREATION_XATTR, &binding.generation)? {
            return Ok(Retirement::Unproven);
        }
        os(rf::fsetxattr(
            &outer,
            MARKER,
            binding.generation.as_bytes(),
            rf::XattrFlags::empty(),
        ))?;
        checkpoint("marker written")?;
        os(rf::fsync(&outer))?;
        checkpoint("marker synced")?;
        same(&self.live, &binding.handle, &outer)?;
        same(&outer, METADATA, &header)?;
        same(&outer, "data", &data)?;
        if !matches(&data, CREATION_XATTR, &binding.generation)? {
            return Ok(Retirement::Unproven);
        }
        os(rf::renameat_with(
            &self.live,
            binding.handle.as_str(),
            &self.dead,
            self.name.as_str(),
            rf::RenameFlags::NOREPLACE,
        ))?;
        checkpoint("renamed")?;
        self.sync_rename(&checkpoint)?;
        Ok(Retirement::Retired)
    }

    fn sync_rename(&self, checkpoint: &impl Fn(&str) -> Result<()>) -> Result<()> {
        os(rf::fsync(&self.live))?;
        checkpoint("live synced")?;
        os(rf::fsync(&self.dead))?;
        checkpoint("dead synced")
    }

    // Caller syncs the retired receipt first. Never consult a live entry here.
    fn remove_retired(&self) -> Result<()> {
        let mut cursor = Removal::default();
        loop {
            if cursor.step(self, MAX_STEP_WORK)?.complete {
                return Ok(());
            }
        }
    }
}

// A frame owns the directory stream's one descriptor, not a second copy.
const MAX_FRAMES: usize = 768;
const MAX_STEP_WORK: usize = 2 * MAX_FRAMES + 12;

struct Frame {
    name: std::ffi::CString,
    dir: rf::Dir,
}

struct Removal {
    frames: Vec<Frame>,
    max_frames: usize,
    opened: bool,
    complete: bool,
    failed: bool,
}

impl Default for Removal {
    fn default() -> Self {
        Self::with_max_frames(MAX_FRAMES)
    }
}

#[derive(Debug)]
struct Progress {
    work: usize,
    complete: bool,
}

impl Removal {
    fn with_max_frames(max_frames: usize) -> Self {
        Self {
            frames: Vec::new(),
            max_frames,
            opened: false,
            complete: false,
            failed: false,
        }
    }

    // Count conservative units for directory-stream work and syscalls. Never
    // yield between an ancestry check and its corresponding unlink. These
    // checks detect observed moves under the private store's cooperative lock;
    // they are not atomic with unlink against an outside writer.
    fn step(&mut self, reclaim: &Reclaim<'_>, budget: usize) -> Result<Progress> {
        if self.failed {
            return Err(Error::Conflict("restart failed reclaim traversal".into()));
        }
        if budget < 2 * self.max_frames + 12 {
            return Err(invalid("reclaim budget cannot cover one complete step"));
        }
        let mut progress = Progress {
            work: 0,
            complete: self.complete,
        };
        while !self.complete {
            let cost = 2 * self.frames.len() + 12;
            if budget - progress.work < cost {
                break;
            }
            progress.work += cost;
            if let Err(error) = self.advance(reclaim) {
                self.failed = true;
                self.frames.clear();
                return Err(error);
            }
        }
        progress.complete = self.complete;
        Ok(progress)
    }

    fn advance(&mut self, reclaim: &Reclaim<'_>) -> Result<()> {
        if !self.opened {
            if let Some(fd) = directory(&reclaim.dead, &reclaim.name)? {
                reclaim.verify_dead(&fd)?;
                self.frames.push(Frame {
                    name: std::ffi::CString::new(reclaim.name.as_str()).expect("validated handle"),
                    dir: os(rf::Dir::new(fd))?,
                });
            }
            self.opened = true;
            return Ok(());
        }
        let Some(frame) = self.frames.last_mut() else {
            os(rf::fsync(&reclaim.dead))?;
            self.complete = true;
            return Ok(());
        };
        let entry = frame.dir.next().transpose().map_err(io::Error::from)?;
        let Some(entry) = entry else {
            self.validate(reclaim)?;
            let last = self.frames.len() - 1;
            let parent = if last == 0 {
                reclaim.dead.as_fd()
            } else {
                os(self.frames[last - 1].dir.fd())?
            };
            os(rf::unlinkat(
                parent,
                &self.frames[last].name,
                rf::AtFlags::REMOVEDIR,
            ))?;
            self.frames.pop();
            return Ok(());
        };
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            return Ok(());
        }
        self.validate(reclaim)?;
        let parent = os(self.frames.last().expect("active directory").dir.fd())?;
        // NO_XDEV also refuses same-device bind mounts; no openat fallback.
        match rf::openat2(
            parent,
            name,
            DIR,
            rf::Mode::empty(),
            rf::ResolveFlags::NO_XDEV,
        ) {
            Ok(child) => {
                if self.frames.len() == self.max_frames {
                    return Err(Error::Conflict(
                        "reclaim directory depth limit exceeded".into(),
                    ));
                }
                same_entry(
                    &parent,
                    std::ffi::OsStr::from_bytes(name.to_bytes()),
                    &child,
                )?;
                self.frames.push(Frame {
                    name: name.to_owned(),
                    dir: os(rf::Dir::new(child))?,
                });
            }
            Err(Errno::NOTDIR | Errno::LOOP) => {
                os(rf::unlinkat(parent, name, rf::AtFlags::empty()))?;
            }
            Err(err) => return os(Err(err)),
        }
        Ok(())
    }

    fn validate(&self, reclaim: &Reclaim<'_>) -> Result<()> {
        reclaim.verify_dead(&os(self.frames[0].dir.fd())?)?;
        for pair in self.frames.windows(2) {
            same_entry(
                &os(pair[0].dir.fd())?,
                std::ffi::OsStr::from_bytes(pair[1].name.to_bytes()),
                &os(pair[1].dir.fd())?,
            )?;
        }
        Ok(())
    }
}

fn fixture() -> (tempfile::TempDir, Volumes, CreationOwnership) {
    let tmp = tempfile::tempdir().unwrap();
    let volumes = Volumes::open(tmp.path().join("volumes")).unwrap();
    let spec = Spec {
        handle: Volumes::new_handle().unwrap(),
        labels: BTreeMap::new(),
    };
    let Stage::Staged(stage) = volumes.stage(&spec).unwrap() else {
        panic!("fresh handle")
    };
    stdfs::write(stage.data().join("original"), b"original").unwrap();
    let binding = stage
        .publish_session(&"a".repeat(32), &"b".repeat(32))
        .unwrap()
        .unwrap();
    (tmp, volumes, binding)
}

#[test]
fn busy_and_same_header_replacement() {
    let (_tmp, volumes, binding) = fixture();
    let reader = volumes.reader(&binding.handle).unwrap();
    assert!(matches!(
        Reclaim::open(&volumes, &binding),
        Err(Error::Conflict(_))
    ));
    drop(reader);
    stdfs::rename(&binding.path, binding.path.with_file_name("saved")).unwrap();
    stdfs::create_dir(&binding.path).unwrap();
    let reclaim = Reclaim::open(&volumes, &binding).unwrap();
    assert_eq!(reclaim.retire().unwrap(), Retirement::Unproven);
    assert!(binding.path.is_dir());
}

#[test]
fn dead_generation_survives_partial_cleanup_and_replacement() {
    let (_tmp, volumes, binding) = fixture();
    let reclaim = Reclaim::open(&volumes, &binding).unwrap();
    assert_eq!(reclaim.retire().unwrap(), Retirement::Retired);
    let tombstone = volumes.root.join("dead").join(&reclaim.name);
    stdfs::remove_dir_all(tombstone.join("data")).unwrap();
    drop(reclaim);
    volumes.recover().unwrap();
    assert!(tombstone.is_dir());
    volumes
        .create(&Spec {
            handle: binding.handle.clone(),
            labels: BTreeMap::new(),
        })
        .unwrap();
    stdfs::write(binding.path.join("replacement"), b"keep me").unwrap();
    let reclaim = Reclaim::open(&volumes, &binding).unwrap();
    assert_eq!(reclaim.retire().unwrap(), Retirement::Retired);
    reclaim.remove_retired().unwrap();
    reclaim.remove_retired().unwrap();
    assert!(!tombstone.exists());
    assert_eq!(
        stdfs::read(binding.path.join("replacement")).unwrap(),
        b"keep me"
    );
}

#[test]
fn occupied_and_ambiguous_are_not_missing() {
    let (_tmp, volumes, binding) = fixture();
    let reclaim = Reclaim::open(&volumes, &binding).unwrap();
    let tombstone = volumes.root.join("dead").join(&reclaim.name);
    stdfs::create_dir(&tombstone).unwrap();
    assert!(reclaim.retire().is_err());
    assert!(reclaim.remove_retired().is_err());
    stdfs::remove_dir(&tombstone).unwrap();
    std::os::unix::fs::symlink(&binding.path, &tombstone).unwrap();
    assert!(reclaim.retire().is_err());
    stdfs::remove_file(&tombstone).unwrap();
    stdfs::rename(binding.path.parent().unwrap(), volumes.root.join("saved")).unwrap();
    assert_eq!(reclaim.retire().unwrap(), Retirement::Missing);
}

#[test]
fn retries_after_each_retirement_write_boundary() {
    for boundary in [
        "marker written",
        "marker synced",
        "renamed",
        "live synced",
        "dead synced",
    ] {
        let (_tmp, volumes, binding) = fixture();
        let reclaim = Reclaim::open(&volumes, &binding).unwrap();
        let failed = reclaim.retire_with(|at| {
            if at == boundary {
                Err(io::Error::other("simulated interruption").into())
            } else {
                Ok(())
            }
        });
        assert!(failed.is_err(), "{boundary}");
        drop(reclaim);
        let reclaim = Reclaim::open(&volumes, &binding).unwrap();
        assert_eq!(reclaim.retire().unwrap(), Retirement::Retired, "{boundary}");
        reclaim.remove_retired().unwrap();
    }
}

#[test]
fn removal_yields_to_a_wide_peer_and_resumes_after_restart() {
    interleaved_removal(12, 8, 16);
}

#[test]
#[ignore = "stress fixture requires more than 512 available file descriptors"]
fn deep_removal_yields_to_a_wide_peer_and_resumes_after_restart() {
    interleaved_removal(512, 512, MAX_FRAMES);
}

fn interleaved_removal(depth: usize, width: usize, max_frames: usize) {
    let (_deep_root, deep_store, deep_binding) = fixture();
    let (_wide_root, wide_store, wide_binding) = fixture();
    let mut tip = deep_binding.path.clone();
    for _ in 0..depth {
        tip.push("d");
        stdfs::create_dir(&tip).unwrap();
    }
    stdfs::write(tip.join("flag"), b"deep").unwrap();
    for i in 0..width {
        stdfs::write(wide_binding.path.join(i.to_string()), b"wide").unwrap();
    }
    let deep = Reclaim::open(&deep_store, &deep_binding).unwrap();
    let wide = Reclaim::open(&wide_store, &wide_binding).unwrap();
    assert_eq!(deep.retire().unwrap(), Retirement::Retired);
    assert_eq!(wide.retire().unwrap(), Retirement::Retired);
    let deep_tomb = deep_store.root.join("dead").join(&deep.name);
    let wide_tomb = wide_store.root.join("dead").join(&wide.name);
    let mut deep_removal = Removal::with_max_frames(max_frames);
    let mut wide_removal = Removal::with_max_frames(max_frames);
    let budget = 2 * max_frames + 12;
    let mut peak_frames = 0;
    let mut slices = 0;
    while !wide_removal.complete {
        for (cursor, reclaim) in [(&mut deep_removal, &deep), (&mut wide_removal, &wide)] {
            let progress = cursor.step(reclaim, budget).unwrap();
            assert!((1..=budget).contains(&progress.work));
        }
        slices += 1;
        peak_frames = peak_frames.max(deep_removal.frames.len() + wide_removal.frames.len());
        assert!(slices <= 32, "wide job failed to make progress");
    }
    assert!(!wide_tomb.exists());
    assert!(!deep_removal.complete);
    assert!(deep_tomb.is_dir());
    let deep_flag = deep_tomb.join("data").join("d/".repeat(depth)).join("flag");
    assert!(deep_flag.is_file());
    while deep_flag.exists() {
        let progress = deep_removal.step(&deep, budget).unwrap();
        assert!((1..=budget).contains(&progress.work));
        assert!(!progress.complete);
        peak_frames = peak_frames.max(deep_removal.frames.len());
        slices += 1;
        assert!(slices <= 1024, "deep job failed to make progress");
    }
    assert!(peak_frames <= 2 * max_frames);
    drop(deep_removal);
    drop(deep);
    deep_store.recover().unwrap();
    assert!(deep_tomb.is_dir());
    let resumed = Reclaim::open(&deep_store, &deep_binding).unwrap();
    resumed.remove_retired().unwrap();
    assert!(!deep_tomb.exists());
    eprintln!("{slices} slices through interruption; peak {peak_frames} directory frames");
}

#[test]
fn over_depth_remains_retired_and_retry_cannot_progress() {
    const LIMIT: usize = 12;
    let (_root, volumes, binding) = fixture();
    let mut tip = binding.path.clone();
    for _ in 0..LIMIT {
        tip.push("d");
        stdfs::create_dir(&tip).unwrap();
    }
    stdfs::write(tip.join("flag"), b"preserved").unwrap();
    let reclaim = Reclaim::open(&volumes, &binding).unwrap();
    assert_eq!(reclaim.retire().unwrap(), Retirement::Retired);
    let tombstone = volumes.root.join("dead").join(&reclaim.name);
    let flag = tombstone.join("data").join("d/".repeat(LIMIT)).join("flag");
    for _ in 0..2 {
        let mut removal = Removal::with_max_frames(LIMIT);
        let error = (0..256)
            .find_map(|_| match removal.step(&reclaim, 2 * LIMIT + 12) {
                Ok(progress) => {
                    assert!(!progress.complete);
                    assert!(progress.work > 0);
                    None
                }
                Err(error) => Some(error),
            })
            .expect("over-depth removal must stop");
        assert!(
            matches!(error, Error::Conflict(ref message) if message == "reclaim directory depth limit exceeded")
        );
        assert_eq!(stdfs::read(&flag).unwrap(), b"preserved");
    }
}

#[test]
fn changed_tombstone_marker_stops_partial_unlink() {
    let (_tmp, volumes, binding) = fixture();
    let reclaim = Reclaim::open(&volumes, &binding).unwrap();
    assert_eq!(reclaim.retire().unwrap(), Retirement::Retired);
    let tombstone = volumes.root.join("dead").join(&reclaim.name);
    stdfs::remove_dir_all(tombstone.join("data")).unwrap();
    let fd = required(&reclaim.dead, &reclaim.name).unwrap();
    rf::fsetxattr(&fd, MARKER, b"changed", rf::XattrFlags::empty()).unwrap();
    assert!(reclaim.remove_retired().is_err());
    assert!(tombstone.join(METADATA).is_file());
}

#[test]
fn no_xdev_rejects_existing_mount_without_mutation() {
    let root = rf::open("/", DIR, rf::Mode::empty()).unwrap();
    assert!(
        matches!(directory(&root, "proc"), Err(Error::Io(err)) if err.raw_os_error() == Some(Errno::XDEV.raw_os_error()))
    );
}

#[test]
#[ignore = "run only in an isolated private mount namespace with bind privileges"]
fn nested_same_device_bind_is_not_traversed() {
    use std::os::unix::fs::MetadataExt;
    use std::process::Command;

    let (tmp, volumes, binding) = fixture();
    let external = tmp.path().join("external");
    stdfs::create_dir(&external).unwrap();
    stdfs::write(external.join("sentinel"), b"outside").unwrap();
    let reclaim = Reclaim::open(&volumes, &binding).unwrap();
    assert_eq!(reclaim.retire().unwrap(), Retirement::Retired);
    let mountpoint = volumes
        .root
        .join("dead")
        .join(&reclaim.name)
        .join("data/mount");
    stdfs::create_dir(&mountpoint).unwrap();
    assert!(
        Command::new("mount")
            .arg("--bind")
            .arg(&external)
            .arg(&mountpoint)
            .status()
            .unwrap()
            .success()
    );
    let same_device =
        stdfs::metadata(&external).unwrap().dev() == stdfs::metadata(&mountpoint).unwrap().dev();
    let result = reclaim.remove_retired();
    let unmounted = Command::new("umount")
        .arg(&mountpoint)
        .status()
        .unwrap()
        .success();
    assert!(unmounted);
    assert!(same_device);
    assert!(
        matches!(result, Err(Error::Io(err)) if err.raw_os_error() == Some(Errno::XDEV.raw_os_error()))
    );
    assert_eq!(stdfs::read(external.join("sentinel")).unwrap(), b"outside");
}
