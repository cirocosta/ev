//! Immutable composer text, addressed by content rather than a disk path.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use rustix::fs::{Mode, OFlags, open, openat};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{Records, atomic, workbench::Draft};

const LIMIT: u64 = 1024 * 1024;
// Legacy payloads are JSON strings, which can expand up to sixfold.
const LEGACY_LIMIT: u64 = 8 * LIMIT;

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(crate) fn save(records: &Records, text: &str) -> io::Result<Draft> {
    if text.len() as u64 > LIMIT {
        return Err(io::Error::other("draft exceeds 1 MiB"));
    }
    let id = digest(text.as_bytes());
    let directory = records.workbench_directory().join("draft-payloads");
    atomic::private_directory(&directory)?;
    require_directory(&directory)?;
    atomic::write_durable(&directory.join(&id), text.as_bytes())?;
    Ok(Draft::Payload(id))
}

pub(crate) fn load(records: &Records, key: &str, draft: &Draft) -> io::Result<String> {
    match draft {
        Draft::Inline(text) => Ok(text.clone()),
        Draft::Payload(id) => {
            if id.len() != 64
                || !id
                    .bytes()
                    .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
            {
                return Err(io::Error::other("invalid draft payload identifier"));
            }
            let directory = records.workbench_directory().join("draft-payloads");
            let bytes = read(&directory, Path::new(id), LIMIT)?;
            if digest(&bytes) != *id {
                return Err(io::Error::other("draft payload digest mismatch"));
            }
            String::from_utf8(bytes).map_err(io::Error::other)
        }
        Draft::Recovery(path) => {
            let directory = records.workbench_directory().join("recovery");
            let parent = path
                .parent()
                .ok_or_else(|| io::Error::other("missing legacy draft directory"))?;
            if parent != directory && parent.canonicalize()? != directory.canonicalize()? {
                return Err(io::Error::other(
                    "legacy draft is outside the recovery directory",
                ));
            }
            let name = path
                .file_name()
                .ok_or_else(|| io::Error::other("missing legacy draft name"))?;
            let payload: Legacy =
                serde_json::from_slice(&read(&directory, Path::new(name), LEGACY_LIMIT)?)
                    .map_err(io::Error::other)?;
            if payload.session != key {
                return Err(io::Error::other("legacy draft session mismatch"));
            }
            Ok(payload.text)
        }
    }
}

#[derive(Deserialize)]
struct Legacy {
    session: String,
    text: String,
}

fn require_directory(path: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(path)?.is_dir() {
        return Err(io::Error::other("draft storage is not a directory"));
    }
    Ok(())
}

fn read(directory: &Path, name: &Path, limit: u64) -> io::Result<Vec<u8>> {
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let directory = open(directory, flags | OFlags::DIRECTORY, Mode::empty())?;
    let file = File::from(openat(
        directory,
        name,
        flags | OFlags::NONBLOCK,
        Mode::empty(),
    )?);
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("draft payload is not a regular file"));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::other("draft payload exceeds its limit"));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_relative_path_reads_only_the_expected_regular_file() {
        let dir = tempfile::tempdir_in(".").expect("dir");
        let records = Records::new(dir.path().canonicalize().expect("absolute state"));
        let recovery = dir.path().join("view-workbench/recovery");
        let path = recovery.join("old.json");
        atomic::write(&path, br#"{"session":"alpha/s1","text":"old"}"#).expect("write legacy");
        assert_eq!(
            load(&records, "alpha/s1", &Draft::Recovery(path.clone())).unwrap(),
            "old"
        );
        assert!(load(&records, "alpha/s2", &Draft::Recovery(path)).is_err());
        let link = recovery.join("link.json");
        std::os::unix::fs::symlink("old.json", &link).expect("symlink");
        assert!(load(&records, "alpha/s1", &Draft::Recovery(link)).is_err());
    }
}
