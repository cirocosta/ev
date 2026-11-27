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

    fn verify_dead(&self, fd: &OwnedFd) -> Result<()> {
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
        if let Some(fd) = directory(&self.dead, &self.name)? {
            let check = || self.verify_dead(&fd);
            check()?;
            remove_contents(&fd, &check)?;
            check()?;
            os(rf::unlinkat(
                &self.dead,
                self.name.as_str(),
                rf::AtFlags::REMOVEDIR,
            ))?;
        }
        os(rf::fsync(&self.dead))
    }
}

fn remove_contents(fd: &OwnedFd, check: &dyn Fn() -> Result<()>) -> Result<()> {
    for entry in os(rf::Dir::read_from(fd))? {
        let entry = os(entry)?;
        let name = entry.file_name();
        if matches!(name.to_bytes(), b"." | b"..") {
            continue;
        }
        check()?;
        // NO_XDEV also refuses same-device bind mounts. No fallback to
        // openat on kernels that do not support openat2.
        match rf::openat2(fd, name, DIR, rf::Mode::empty(), rf::ResolveFlags::NO_XDEV) {
            Ok(child) => {
                // Check the full pinned ancestry on each descent and unlink.
                // This detects observed moves, not arbitrary races with actors
                // outside the private store's original handle lock.
                let child_check = || {
                    check()?;
                    same_entry(fd, std::ffi::OsStr::from_bytes(name.to_bytes()), &child)
                };
                child_check()?;
                remove_contents(&child, &child_check)?;
                child_check()?;
                os(rf::unlinkat(fd, name, rf::AtFlags::REMOVEDIR))?;
            }
            Err(Errno::NOTDIR | Errno::LOOP) => {
                os(rf::unlinkat(fd, name, rf::AtFlags::empty()))?;
            }
            Err(err) => return os(Err(err)),
        }
    }
    Ok(())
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
