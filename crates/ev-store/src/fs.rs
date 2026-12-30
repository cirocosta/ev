//! Private files, bounded reads and atomic replacement shared by host stores.

use crate::{Result, invalid, random_id};
use serde::{
    Deserialize,
    de::{self, MapAccess, SeqAccess, Visitor},
};
use serde_json::{Map, Value};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::{
    fmt,
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::Path,
};

pub fn private_dir(path: &Path) -> Result<()> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true).mode(0o700).create(path)?;
    check_private_dir(path)
}

/// Checks that `path` is a private directory of this user, creating nothing.
pub fn check_private_dir(path: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_dir()
        || metadata.mode() & 0o077 != 0
        || metadata.uid() != rustix::process::getuid().as_raw()
    {
        return Err(invalid(format!(
            "{} must be an owned private directory (mode 0700)",
            path.display()
        )));
    }
    Ok(())
}

/// Open one child of an owned directory without crossing a link or mount.
pub(crate) fn child_directory(
    parent: &impl std::os::fd::AsFd,
    name: &std::ffi::OsStr,
) -> rustix::io::Result<std::os::fd::OwnedFd> {
    use rustix::fs as rf;
    let flags =
        rf::OFlags::RDONLY | rf::OFlags::DIRECTORY | rf::OFlags::NOFOLLOW | rf::OFlags::CLOEXEC;
    #[cfg(target_os = "linux")]
    {
        rf::openat2(
            parent,
            name,
            flags,
            rf::Mode::empty(),
            rf::ResolveFlags::NO_XDEV,
        )
    }
    #[cfg(target_os = "macos")]
    {
        let child = rf::openat(parent, name, flags, rf::Mode::empty())?;
        if rf::fstat(parent)?.st_dev != rf::fstat(&child)?.st_dev
            || rf::fstatfs(parent)?.f_mntonname != rf::fstatfs(&child)?.f_mntonname
        {
            return Err(rustix::io::Errno::XDEV);
        }
        Ok(child)
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        let _ = (parent, name, flags);
        Err(rustix::io::Errno::NOTSUP)
    }
}

/// Supported nontruncating access to a validated store or lock file.
#[derive(Debug, Clone, Copy)]
pub enum OpenMode {
    /// Open an existing file for reading.
    ReadOnly,
    /// Open or create a file for reading and writing.
    ReadWriteCreate,
}

pub fn open_file(path: &Path, mode: OpenMode) -> Result<File> {
    let (write, create) = match mode {
        OpenMode::ReadOnly => (false, false),
        OpenMode::ReadWriteCreate => (true, true),
    };
    let file = OpenOptions::new()
        .read(true)
        .write(write)
        .create(create)
        .mode(0o600)
        .custom_flags(
            (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK)
                .bits()
                .cast_signed(),
        )
        .open(path)?;
    check_file(&file, path)?;
    Ok(file)
}

pub(crate) fn check_file(file: &File, path: &Path) -> Result<()> {
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.nlink() != 1
        || metadata.mode() & 0o022 != 0
        || metadata.uid() != rustix::process::getuid().as_raw()
    {
        return Err(invalid(format!(
            "{} must be an ordinary single-link file owned by this user, not writable by others (mode 0600)",
            path.display()
        )));
    }
    Ok(())
}

pub fn read(path: &Path, max: u64) -> Result<Vec<u8>> {
    read_from_file(open_file(path, OpenMode::ReadOnly)?, max)
}

/// Reads a previously validated file, which may have been unlinked by rename.
pub(crate) fn read_from_file(file: File, max: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(max + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(invalid("stored file exceeds its size limit"));
    }
    Ok(bytes)
}

#[cfg(test)]
thread_local! {
    /// The paths this thread synced, in order.
    pub(crate) static SYNCED: std::cell::RefCell<Vec<std::path::PathBuf>> = const {
        std::cell::RefCell::new(Vec::new())
    };
    /// What was passed to the drive with no drain of its cache.
    #[cfg(target_vendor = "apple")]
    static PASSED: std::cell::RefCell<Vec<std::path::PathBuf>> = const {
        std::cell::RefCell::new(Vec::new())
    };
}

pub fn sync(path: &Path) -> Result<()> {
    #[cfg(test)]
    SYNCED.with(|synced| synced.borrow_mut().push(path.to_owned()));
    open_to_sync(path)?.sync_all()?;
    Ok(())
}

fn open_to_sync(path: &Path) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(
            (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK)
                .bits()
                .cast_signed(),
        )
        .open(path)
}

/// Make a whole tree durable, before a rename publishes it.
pub(crate) fn sync_tree(path: &Path) -> Result<()> {
    fn flush(path: &Path) -> Result<()> {
        let metadata = fs::symlink_metadata(path)?;
        if metadata.is_dir() {
            for entry in fs::read_dir(path)? {
                flush(&entry?.path())?;
            }
        } else if !metadata.is_file() {
            return Ok(());
        }
        // rust's sync_all is F_FULLFSYNC on macos: fsync(2), then a drain of
        // the drive's cache, which takes milliseconds while anything else
        // writes. fcntl(2) guarantees that the drain also persists all that
        // was passed to fsync(2) on the same device before it. a staged tree
        // is on one device, so its entries need only reach the drive here,
        // and the one drain below makes them all survive a power loss.
        #[cfg(target_vendor = "apple")]
        {
            rustix::fs::fsync(open_to_sync(path)?).map_err(std::io::Error::from)?;
            #[cfg(test)]
            PASSED.with(|passed| passed.borrow_mut().push(path.to_owned()));
        }
        #[cfg(not(target_vendor = "apple"))]
        sync(path)?;
        Ok(())
    }
    flush(path)?;
    sync(path)
}

#[cfg(any(test, feature = "test-support"))]
thread_local! {
    static BEFORE_REPLACE_SYNC: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
}

/// Runs `hook` once on this thread, after the next replacement's rename and
/// before its directory sync. Use a dedicated test writer thread.
#[cfg(any(test, feature = "test-support"))]
pub fn before_next_replace_sync(hook: impl FnOnce() + 'static) {
    assert!(BEFORE_REPLACE_SYNC.replace(Some(Box::new(hook))).is_none());
}

/// The parent directory must already exist. A failed publication leaves the old
/// file intact; a successful rename followed by fsync failure remains an error.
pub fn replace(path: &Path, data: &[u8]) -> Result<()> {
    let (parent, _) = rename_replacement(path, data)?;
    sync(parent)
}

/// Renames a synced temporary file over `path`, returning its parent and the
/// validated descriptor of any replaced file. The caller must sync the parent
/// before treating the replacement as durable.
pub(crate) fn rename_replacement<'a>(
    path: &'a Path,
    data: &[u8],
) -> Result<(&'a Path, Option<File>)> {
    let parent = path
        .parent()
        .ok_or_else(|| invalid("store file needs a parent directory"))?;
    let temporary = parent.join(format!(".ev-store-{}", random_id(12)?));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(data)?;
        file.sync_all()?;
        let previous = match open_file(path, OpenMode::ReadOnly) {
            Ok(file) => Some(file),
            Err(crate::Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        fs::rename(&temporary, path)?;
        #[cfg(any(test, feature = "test-support"))]
        if let Some(hook) = BEFORE_REPLACE_SYNC.take() {
            hook();
        }
        Ok((parent, previous))
    })();
    let _ = fs::remove_file(&temporary);
    result
}

/// Reject duplicate keys recursively instead of silently accepting the last one.
pub fn unique_json(bytes: &[u8]) -> Result<Value> {
    let mut deserializer = serde_json::Deserializer::from_slice(bytes);
    let value = Unique::deserialize(&mut deserializer)?.0;
    deserializer.end()?;
    Ok(value)
}

struct Unique(Value);
impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Self, D::Error> {
        struct UniqueVisitor;
        impl<'de> Visitor<'de> for UniqueVisitor {
            type Value = Unique;
            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a JSON value without duplicate keys")
            }
            fn visit_bool<E: de::Error>(self, value: bool) -> std::result::Result<Unique, E> {
                Ok(Unique(value.into()))
            }
            fn visit_i64<E: de::Error>(self, value: i64) -> std::result::Result<Unique, E> {
                Ok(Unique(value.into()))
            }
            fn visit_u64<E: de::Error>(self, value: u64) -> std::result::Result<Unique, E> {
                Ok(Unique(value.into()))
            }
            fn visit_f64<E: de::Error>(self, value: f64) -> std::result::Result<Unique, E> {
                serde_json::Number::from_f64(value)
                    .map(|n| Unique(Value::Number(n)))
                    .ok_or_else(|| E::custom("non-finite number"))
            }
            fn visit_str<E: de::Error>(self, value: &str) -> std::result::Result<Unique, E> {
                Ok(Unique(value.into()))
            }
            fn visit_string<E: de::Error>(self, value: String) -> std::result::Result<Unique, E> {
                Ok(Unique(value.into()))
            }
            fn visit_unit<E: de::Error>(self) -> std::result::Result<Unique, E> {
                Ok(Unique(Value::Null))
            }
            fn visit_none<E: de::Error>(self) -> std::result::Result<Unique, E> {
                Ok(Unique(Value::Null))
            }
            fn visit_seq<A: SeqAccess<'de>>(
                self,
                mut sequence: A,
            ) -> std::result::Result<Unique, A::Error> {
                let mut values = Vec::new();
                while let Some(value) = sequence.next_element::<Unique>()? {
                    values.push(value.0);
                }
                Ok(Unique(Value::Array(values)))
            }
            fn visit_map<A: MapAccess<'de>>(
                self,
                mut map: A,
            ) -> std::result::Result<Unique, A::Error> {
                let mut values = Map::new();
                while let Some((key, value)) = map.next_entry::<String, Unique>()? {
                    if values.insert(key, value.0).is_some() {
                        return Err(de::Error::custom("duplicate JSON key"));
                    }
                }
                Ok(Unique(Value::Object(values)))
            }
        }
        deserializer.deserialize_any(UniqueVisitor)
    }
}

/// Restrict an independently created Git administration file before replacing it.
/// A private staging directory does not make symlinks or shared inodes acceptable.
pub(crate) fn privatize(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(
            (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK)
                .bits()
                .cast_signed(),
        )
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.nlink() != 1
        || metadata.uid() != rustix::process::getuid().as_raw()
    {
        return Err(invalid(
            "Git administration is not an independently owned regular file",
        ));
    }
    file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn a_tree_ends_with_a_full_sync_of_its_root() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join("directory")).unwrap();
        fs::write(root.path().join("directory/file"), "text").unwrap();
        std::os::unix::fs::symlink("nowhere", root.path().join("link")).unwrap();
        SYNCED.take();
        sync_tree(root.path()).unwrap();
        let synced = SYNCED.take();
        assert_eq!(synced.last().unwrap(), root.path());
        let (directory, file) = (
            root.path().join("directory"),
            root.path().join("directory/file"),
        );
        #[cfg(target_vendor = "apple")]
        let synced = {
            assert_eq!(synced.len(), 1, "one full sync covers the tree");
            PASSED.take()
        };
        let place = |path| synced.iter().position(|synced| synced == path);
        // a file is there before the directory that names it
        assert!(place(&file).is_some() && place(&file) < place(&directory));
    }

    #[test]
    fn refused_files_and_directories_are_named() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("settings.json");
        fs::write(&file, "{}").unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o664)).unwrap();
        let error = open_file(&file, OpenMode::ReadOnly)
            .unwrap_err()
            .to_string();
        assert!(error.contains(&*file.to_string_lossy()), "{error}");
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o775)).unwrap();
        let error = private_dir(root.path()).unwrap_err().to_string();
        assert!(error.contains(&*root.path().to_string_lossy()), "{error}");
    }
}
