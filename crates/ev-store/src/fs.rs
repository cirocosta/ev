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

/// Supported nontruncating access to a validated store or lock file.
#[derive(Debug, Clone, Copy)]
pub enum OpenMode {
    /// Open an existing file for reading.
    ReadOnly,
    /// Open an existing file for reading and writing.
    ReadWriteExisting,
    /// Open or create a file for reading and writing.
    ReadWriteCreate,
}

pub fn open_file(path: &Path, mode: OpenMode) -> Result<File> {
    let (write, create) = match mode {
        OpenMode::ReadOnly => (false, false),
        OpenMode::ReadWriteExisting => (true, false),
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
}

pub fn sync(path: &Path) -> Result<()> {
    #[cfg(test)]
    SYNCED.with(|synced| synced.borrow_mut().push(path.to_owned()));
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(
            (rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK)
                .bits()
                .cast_signed(),
        )
        .open(path)?;
    file.sync_all()?;
    Ok(())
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

pub fn append(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::{Seek, SeekFrom};
    let mut file = open_file(path, OpenMode::ReadWriteCreate)?;
    let boundary = file.seek(SeekFrom::End(0))?;
    append_at(path, &mut file, boundary, bytes)
}

/// Write at the caller-checked EOF on the same open journal descriptor.
pub(crate) fn append_at(path: &Path, file: &mut File, boundary: u64, bytes: &[u8]) -> Result<()> {
    let written = (|| {
        file.write_all(bytes)?;
        file.sync_all()?;
        // a file this append may have created is lost in a crash until its
        // directory entry is durable too.
        if boundary == 0 {
            let parent = match path.parent() {
                Some(parent) if !parent.as_os_str().is_empty() => parent,
                _ => Path::new("."),
            };
            sync(parent)?;
        }
        Ok(())
    })();
    if let Err(error) = written {
        // roll back uncertain bytes before another append can be admitted.
        file.set_len(boundary)?;
        file.sync_all()?;
        return Err(error);
    }
    Ok(())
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

    #[test]
    fn an_append_that_creates_its_file_syncs_the_directory() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("log.jsonl");
        let synced = || SYNCED.with(std::cell::RefCell::take);
        synced();
        append(&path, b"one\n").unwrap();
        assert_eq!(synced(), [root.path()]);
        append(&path, b"two\n").unwrap();
        assert_eq!(synced(), [] as [&Path; 0]);
        assert_eq!(fs::read(&path).unwrap(), b"one\ntwo\n");
    }
}
