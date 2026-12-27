//! Immutable composer text, addressed by content rather than a disk path.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use rustix::fs::{Mode, OFlags, open, openat};
use sha2::{Digest, Sha256};

use super::{Records, atomic, workbench::Draft};

pub(crate) const LIMIT: usize = 1024 * 1024;

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(crate) fn save(records: &Records, text: &str) -> io::Result<Draft> {
    if text.len() > LIMIT {
        return Err(io::Error::other("draft exceeds 1 MiB"));
    }
    let id = digest(text.as_bytes());
    let directory = records.workbench_directory().join("draft-payloads");
    atomic::private_directory(&directory)?;
    require_directory(&directory)?;
    atomic::write_durable(&directory.join(&id), text.as_bytes())?;
    Ok(Draft::Payload(id))
}

pub(crate) fn load(records: &Records, draft: &Draft) -> io::Result<String> {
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
            #[cfg(feature = "probe")]
            if let Some(gate) = &records.draft_read_gate {
                gate.pass()?;
            }
            let bytes = read(&directory, Path::new(id))?;
            if digest(&bytes) != *id {
                return Err(io::Error::other("draft payload digest mismatch"));
            }
            String::from_utf8(bytes).map_err(io::Error::other)
        }
    }
}

fn require_directory(path: &Path) -> io::Result<()> {
    if !fs::symlink_metadata(path)?.is_dir() {
        return Err(io::Error::other("draft storage is not a directory"));
    }
    Ok(())
}

fn read(directory: &Path, name: &Path) -> io::Result<Vec<u8>> {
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
    file.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > LIMIT {
        return Err(io::Error::other("draft payload exceeds its limit"));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_load_requires_a_regular_file_with_the_expected_digest() {
        let dir = tempfile::tempdir().unwrap();
        let records = Records::new(dir.path());
        let draft = save(&records, "draft").unwrap();
        assert_eq!(load(&records, &draft).unwrap(), "draft");
        assert!(load(&records, &Draft::Payload("../escape".into())).is_err());
        let file = records
            .workbench_directory()
            .join("draft-payloads")
            .join(digest(b"draft"));
        fs::write(&file, "different text").unwrap();
        assert!(load(&records, &draft).is_err());
        fs::remove_file(&file).unwrap();
        let other = dir.path().join("outside");
        fs::write(&other, "draft").unwrap();
        std::os::unix::fs::symlink(other, file).unwrap();
        assert!(load(&records, &draft).is_err());
    }
}
