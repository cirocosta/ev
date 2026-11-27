//! Reading and writing one record file safely.
//!
//! A write goes to a temporary file in the same directory (mode 0600),
//! is fsynced, and is renamed over the record, so a reader sees the old
//! file or the new one and never part of one. The directory is fsynced
//! afterwards so the rename survives a power cut; a failure there is
//! not an error, because the record is already in place.
//!
//! A read that fails for any reason except "not found" is logged to
//! stderr with the path and gives `None`: a record that cannot be read
//! reads as empty, as the old viewer did, and the next write replaces it.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;
use serde::de::DeserializeOwned;

/// Larger records are not read: a runaway file must not eat the memory
/// of a viewer that only wanted a few widths.
pub const READ_LIMIT: u64 = 8 * 1024 * 1024;

static NEXT: AtomicU64 = AtomicU64::new(0);

/// Creates `directory` and its parents with mode 0700.
pub fn private_directory(directory: &Path) -> io::Result<()> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(directory)
}

/// Writes `bytes` to `path` atomically; see the module docs.
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let directory = replace(path, bytes)?;
    let _ = File::open(directory).and_then(|dir| dir.sync_all());
    Ok(())
}

/// Writes a record and checks directory sync before acknowledging it.
pub(crate) fn write_durable(path: &Path, bytes: &[u8]) -> io::Result<()> {
    sync_directory(replace(path, bytes)?)
}

/// Replaces the record but leaves its directory sync to the caller.
pub(crate) fn replace<'a>(path: &'a Path, bytes: &[u8]) -> io::Result<&'a Path> {
    let directory = path
        .parent()
        .ok_or_else(|| io::Error::other("record path has no directory"))?;
    private_directory(directory)?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    // unique per process and call: two writers never share a temp file.
    let temporary = directory.join(format!(
        ".{name}.{}.{}.tmp",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temporary, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    result?;
    Ok(directory)
}

pub(crate) fn sync_directory(directory: &Path) -> io::Result<()> {
    File::open(directory)?.sync_all()?;
    // A newly created record directory must itself survive the rename.
    if let Some(parent) = directory.parent() {
        File::open(parent)?.sync_all()?;
    }
    Ok(())
}

/// Serializes `value` as compact JSON and writes it atomically.
pub fn write_json(path: &Path, value: &impl Serialize) -> io::Result<()> {
    let bytes = serde_json::to_vec(value).map_err(io::Error::other)?;
    write(path, &bytes)
}

fn ignoring(path: &Path, why: &dyn std::fmt::Display) {
    eprintln!("ev-view: ignoring record {}: {why}", path.display());
}

/// The bytes of a record: `None` when there is none, or it is larger than
/// [`READ_LIMIT`] or unreadable (logged).
pub fn read(path: &Path) -> Option<Vec<u8>> {
    match File::open(path).and_then(read_bounded) {
        Ok(bytes) => Some(bytes),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            ignoring(path, &error);
            None
        }
    }
}

pub(super) fn open_regular_at(directory: &File, name: &str) -> io::Result<Option<File>> {
    use rustix::fs::{Mode, OFlags, openat};
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
    let file = match openat(directory, name, flags, Mode::empty()) {
        Ok(file) => File::from(file),
        Err(rustix::io::Errno::NOENT) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    Ok(Some(file))
}

pub(super) fn read_json_at<T: DeserializeOwned>(
    directory: &File,
    path: &Path,
) -> io::Result<Option<T>> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .expect("fixed record name");
    let Some(file) = open_regular_at(directory, name)
        .map_err(|error| io::Error::new(error.kind(), format!("{name}: {error}")))?
    else {
        return Ok(None);
    };
    let value = read_bounded(file)
        .and_then(|bytes| serde_json::from_slice(&bytes).map_err(io::Error::other));
    match value {
        Ok(value) => Ok(Some(value)),
        Err(error) => {
            ignoring(path, &error);
            Ok(None)
        }
    }
}

pub(super) fn read_bounded(file: File) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(READ_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > READ_LIMIT {
        return Err(io::Error::other("larger than 8 MiB"));
    }
    Ok(bytes)
}

/// The record at `path` decoded, or `None` when there is none or it does
/// not decode (logged).
pub fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    let bytes = read(path)?;
    match serde_json::from_slice(&bytes) {
        Ok(value) => Some(value),
        Err(error) => {
            ignoring(path, &error);
            None
        }
    }
}

/// The files of `directory` whose names end in `.json`, sorted; none when
/// the directory is missing.
pub fn json_files(directory: &Path) -> Vec<PathBuf> {
    let Ok(entries) = fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json") && path.is_file())
        .collect();
    files.sort();
    files
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn write_creates_private_files_and_directories() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a/b/record.json");
        write(&path, b"{}").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"{}");
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(path.parent().unwrap()), 0o700);
        assert_eq!(mode(path.parent().unwrap().parent().unwrap()), 0o700);
    }

    #[test]
    fn write_replaces_and_leaves_no_temporary_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("record.json");
        write(&path, b"one").unwrap();
        write(&path, b"two").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        let names: Vec<_> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["record.json"]);
    }

    #[test]
    fn a_failed_write_keeps_the_old_record() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("record.json");
        write(&path, b"old").unwrap();
        // renaming a file over a directory fails after the temp file exists.
        let blocked = dir.path().join("blocked.json");
        fs::create_dir(&blocked).unwrap();
        assert!(write(&blocked, b"new").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"old");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2, "no temp left");
    }

    #[test]
    fn a_reader_never_sees_a_partial_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("record.json");
        write_json(&path, &vec![0_u32; 1]).unwrap();
        let writer = {
            let path = path.clone();
            std::thread::spawn(move || {
                for round in 1..=300_u32 {
                    // sizes vary so a torn write would not parse.
                    write_json(&path, &vec![round; (round as usize % 50) * 400 + 1]).unwrap();
                }
            })
        };
        let mut reads = 0;
        while !writer.is_finished() {
            let bytes = fs::read(&path).unwrap();
            let values: Vec<u32> = serde_json::from_slice(&bytes).expect("a whole file");
            assert!(values.windows(2).all(|pair| pair[0] == pair[1]));
            reads += 1;
        }
        writer.join().unwrap();
        assert!(reads > 0);
    }

    #[test]
    fn unreadable_records_read_as_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("record.json");
        assert_eq!(read(&path), None);
        assert_eq!(read_json::<Vec<u8>>(&path), None);
        fs::write(&path, "{not json").unwrap();
        assert!(read(&path).is_some());
        assert_eq!(read_json::<Vec<u8>>(&path), None);
        fs::write(&path, "[1,2]").unwrap();
        assert_eq!(read_json::<Vec<u8>>(&path), Some(vec![1, 2]));
        // a directory where a file should be.
        let blocked = dir.path().join("blocked.json");
        fs::create_dir(&blocked).unwrap();
        assert_eq!(read(&blocked), None);
    }

    #[test]
    fn json_files_lists_only_sorted_json_files() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["b.json", "a.json", "c.txt", ".x.json.1.tmp"] {
            fs::write(dir.path().join(name), "{}").unwrap();
        }
        fs::create_dir(dir.path().join("d.json")).unwrap();
        let names: Vec<_> = json_files(dir.path())
            .iter()
            .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, ["a.json", "b.json"]);
        assert_eq!(json_files(&dir.path().join("missing")).len(), 0);
    }
}
