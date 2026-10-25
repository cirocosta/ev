//! Immutable workers bound to the exact installation manifest bytes.

mod binary;
pub use binary::verify_target;

use crate::Error;
use nix::fcntl::{OFlag, open as open_file};
use nix::sys::stat::Mode;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub path: PathBuf,
    pub sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Manifest {
    pub nonce: String,
    pub targets: BTreeMap<String, String>,
}

pub fn target(os: &str, arch: &str) -> bool {
    matches!(os, "linux" | "darwin") && matches!(arch, "arm64" | "amd64")
}

pub fn is_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .as_bytes()
            .iter()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
}

/// Opens a regular file without following its final path component.
fn regular(path: &Path) -> Result<File, Error> {
    let fd = open_file(
        path,
        OFlag::O_RDONLY | OFlag::O_CLOEXEC | OFlag::O_NOFOLLOW | OFlag::O_NONBLOCK,
        Mode::empty(),
    )
    .map_err(|e| Error(format!("open {}: {e}", path.display())))?;
    let file = File::from(fd);
    if !file.metadata()?.is_file() {
        return Err(Error("worker bundle entry is not a regular file".into()));
    }
    Ok(file)
}

/// The SHA-256 of the regular file at `path`, remembered for the process by
/// the file's identity, size and times: a worker is tens of megabytes, which
/// takes a fifth of a second to hash on a CPU without SHA instructions, at
/// every pod start. A file written since, or replaced, is hashed again.
pub fn hash(path: &Path) -> Result<String, Error> {
    use std::collections::HashMap;
    use std::os::unix::fs::MetadataExt;
    use std::sync::{Mutex, OnceLock};
    /// Digests by path, with the stamp each was taken at.
    type Hashes = HashMap<PathBuf, ([i64; 8], String)>;
    static HASHES: OnceLock<Mutex<Hashes>> = OnceLock::new();
    let file = regular(path)?;
    let meta = file.metadata()?;
    #[expect(
        clippy::cast_possible_wrap,
        reason = "identities only compare for equality"
    )]
    let stamp = [
        meta.dev() as i64,
        meta.ino() as i64,
        meta.len() as i64,
        meta.mtime(),
        meta.mtime_nsec(),
        meta.ctime(),
        meta.ctime_nsec(),
        i64::from(meta.mode()),
    ];
    let hashes = HASHES.get_or_init(Mutex::default);
    if let Some((_, digest)) = hashes
        .lock()
        .ok()
        .and_then(|hashes| hashes.get(path).filter(|(seen, _)| *seen == stamp).cloned())
    {
        return Ok(digest);
    }
    let digest = hash_file(file)?;
    if let Ok(mut hashes) = hashes.lock() {
        hashes.insert(path.to_owned(), (stamp, digest.clone()));
    }
    Ok(digest)
}

fn hash_file(mut file: File) -> Result<String, Error> {
    let mut digest = Sha256::new();
    let mut buf = vec![0_u8; 64 * 1024];
    loop {
        let count = file.read(&mut buf)?;
        if count == 0 {
            break;
        }
        digest.update(&buf[..count]);
    }
    Ok(format!("{:x}", digest.finalize()))
}

pub fn open(bundle_id: &str, os: &str, arch: &str) -> Result<Artifact, Error> {
    let executable = std::env::current_exe()?.canonicalize()?;
    let parent = executable
        .parent()
        .ok_or_else(|| Error("executable has no parent directory".into()))?;
    open_at(parent, bundle_id, os, arch)
}

pub fn open_at(bin: &Path, bundle_id: &str, os: &str, arch: &str) -> Result<Artifact, Error> {
    open_inner(bin, bundle_id, os, arch).map_err(|e| {
        Error(format!(
            "worker bundle: {e}; run make install INSTALL_WORKERS=1 or supply WORKER_ARTIFACTS on the local machine"
        ))
    })
}

fn open_inner(bin: &Path, id: &str, os: &str, arch: &str) -> Result<Artifact, Error> {
    if !is_digest(id) {
        return Err(Error("missing or invalid bundle ID".into()));
    }
    if !target(os, arch) {
        return Err(Error(format!("unsupported target {os}/{arch}")));
    }
    let dir = bin.join("ev-workers").join(id);
    let mut bytes = Vec::new();
    regular(&dir.join("manifest.json"))?
        .take(65_537)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 65_536 {
        return Err(Error("manifest too large".into()));
    }
    if format!("{:x}", Sha256::digest(&bytes)) != id {
        return Err(Error("manifest does not match bundle ID".into()));
    }
    let manifest: Manifest = serde_json::from_slice(&bytes)?;
    let key = format!("{os}-{arch}");
    let expected = manifest
        .targets
        .get(&key)
        .filter(|digest| is_digest(digest))
        .ok_or_else(|| Error("missing or invalid target digest".into()))?;
    let path = dir.join(key).join("ev");
    if hash(&path)? != *expected {
        return Err(Error("worker digest mismatch".into()));
    }
    Ok(Artifact {
        path,
        sha256: expected.clone(),
    })
}

/// Copies built worker executables into an immutable, content-addressed bundle.
/// The complete bundle becomes visible before a caller installs its local ev.
/// The caller must build the local executable with `EV_WORKER_BUNDLE_ID` set to
/// the returned ID; worker executables must be built without that binding.
pub fn publish(bin: &Path, artifacts: &BTreeMap<String, PathBuf>) -> Result<String, Error> {
    use std::fs::{self, OpenOptions};
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
    let root = bin.join("ev-workers");
    fs::create_dir_all(&root)?;
    let stage = tempfile::Builder::new()
        .prefix(".stage-")
        .tempdir_in(&root)?;
    let mut nonce = [0; 32];
    File::open("/dev/urandom")?.read_exact(&mut nonce)?;
    let nonce = format!("{:x}", Sha256::digest(nonce));
    let mut manifest = Manifest {
        nonce,
        targets: BTreeMap::new(),
    };
    for key in ["linux-amd64", "linux-arm64", "darwin-amd64", "darwin-arm64"] {
        let source = artifacts.get(key).ok_or_else(|| {
            Error(format!(
                "missing worker artifact {key}; build all four supported targets before publishing"
            ))
        })?;
        let mut input = regular(source)?;
        let dir = stage.path().join(key);
        fs::create_dir(&dir)?;
        let path = dir.join("ev");
        let mut output = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o555)
            .open(&path)?;
        std::io::copy(&mut input, &mut output)?;
        output.sync_all()?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o555))?;
        manifest.targets.insert(key.into(), hash(&path)?);
    }
    let bytes = serde_json::to_vec(&manifest)?;
    let id = format!("{:x}", Sha256::digest(&bytes));
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o444)
        .open(stage.path().join("manifest.json"))?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    let dest = root.join(&id);
    if fs::symlink_metadata(&dest).is_ok() {
        return Err(Error(format!(
            "bundle destination already exists: {}",
            dest.display()
        )));
    }
    fs::rename(stage.path(), &dest)?;
    File::open(&root)?.sync_all()?;
    Ok(id)
}

/// Remove bundles in `bin` older than the newest one before `kept`, once
/// an ev bound to `kept` is installed: each install publishes a new bundle,
/// and the old ones only filled the disk. The one before stays for a server
/// still running the previous ev, and newer ones for a concurrent install.
pub fn prune(bin: &Path, kept: &str) {
    if !is_digest(kept) {
        return;
    }
    let root = bin.join("ev-workers");
    let Ok(kept_modified) = std::fs::metadata(root.join(kept)).and_then(|meta| meta.modified())
    else {
        return;
    };
    let Ok(entries) = std::fs::read_dir(&root) else {
        return;
    };
    let mut older: Vec<_> = entries
        .flatten()
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| is_digest(name) && name != kept)
        })
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .filter(|(modified, _)| *modified < kept_modified)
        .collect();
    older.sort();
    older.pop();
    for (_, path) in older {
        let _ = std::fs::remove_dir_all(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::symlink;

    #[test]
    fn hashes_are_remembered_until_the_file_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ev");
        fs::write(&path, b"first worker").unwrap();
        let first = hash(&path).unwrap();
        assert_eq!(hash(&path).unwrap(), first);
        // same length, written again: the times move, so it is hashed anew.
        std::thread::sleep(std::time::Duration::from_millis(20));
        fs::write(&path, b"other worker").unwrap();
        let second = hash(&path).unwrap();
        assert_ne!(second, first);
        assert_eq!(second, format!("{:x}", Sha256::digest(b"other worker")));
        // a replacement under the same name is another file.
        let staged = dir.path().join("ev.tmp");
        fs::write(&staged, b"first worker").unwrap();
        fs::rename(&staged, &path).unwrap();
        assert_eq!(hash(&path).unwrap(), first);
    }

    #[test]
    fn verifies_exact_manifest_and_worker_bytes() {
        let tmp = tempfile::tempdir().unwrap();
        let worker = b"worker executable";
        let digest = format!("{:x}", Sha256::digest(worker));
        let manifest = serde_json::to_vec(&Manifest {
            nonce: "a random installation nonce".into(),
            targets: BTreeMap::from([("linux-amd64".into(), digest.clone())]),
        })
        .unwrap();
        let id = format!("{:x}", Sha256::digest(&manifest));
        let dir = tmp.path().join("ev-workers").join(&id);
        fs::create_dir_all(dir.join("linux-amd64")).unwrap();
        fs::write(dir.join("manifest.json"), &manifest).unwrap();
        fs::write(dir.join("linux-amd64/ev"), worker).unwrap();
        let artifact = open_at(tmp.path(), &id, "linux", "amd64").unwrap();
        assert_eq!(artifact.sha256, digest);
        fs::write(&artifact.path, b"modified").unwrap();
        assert!(
            open_at(tmp.path(), &id, "linux", "amd64")
                .unwrap_err()
                .to_string()
                .contains("worker digest mismatch")
        );
        fs::write(dir.join("manifest.json"), b"{}").unwrap();
        assert!(
            open_at(tmp.path(), &id, "linux", "amd64")
                .unwrap_err()
                .to_string()
                .contains("manifest does not match")
        );
    }

    #[test]
    fn refuses_symlink_and_fifo_artifacts() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("file"), b"data").unwrap();
        symlink("file", tmp.path().join("link")).unwrap();
        assert!(hash(&tmp.path().join("link")).is_err());
        nix::unistd::mkfifo(&tmp.path().join("fifo"), Mode::S_IRUSR | Mode::S_IWUSR).unwrap();
        assert!(hash(&tmp.path().join("fifo")).is_err());
    }
    #[test]
    fn publishing_copies_all_workers_before_manifest_becomes_available() {
        let temporary = tempfile::tempdir().unwrap();
        let source = temporary.path().join("source");
        fs::write(&source, b"worker fixture").unwrap();
        let bin = temporary.path().join("bin");
        let mut artifacts = BTreeMap::new();
        artifacts.insert("linux-amd64".into(), source.clone());
        assert!(publish(&bin, &artifacts).is_err());
        assert_eq!(fs::read_dir(bin.join("ev-workers")).unwrap().count(), 0);
        for key in ["linux-arm64", "darwin-amd64", "darwin-arm64"] {
            artifacts.insert(key.into(), source.clone());
        }
        let id = publish(&bin, &artifacts).unwrap();
        fs::write(&source, b"source changed after publish").unwrap();
        for (os, arch) in [
            ("linux", "amd64"),
            ("linux", "arm64"),
            ("darwin", "amd64"),
            ("darwin", "arm64"),
        ] {
            let artifact = open_at(&bin, &id, os, arch).unwrap();
            assert_eq!(fs::read(artifact.path).unwrap(), b"worker fixture");
        }
    }

    #[test]
    fn pruning_keeps_the_previous_and_newer_bundles() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("ev-workers");
        fs::create_dir(&root).unwrap();
        let ids: Vec<_> = (0..4).map(|index| format!("{index:064x}")).collect();
        for (index, id) in ids.iter().enumerate() {
            let path = root.join(id);
            fs::create_dir(&path).unwrap();
            let modified = std::time::UNIX_EPOCH
                + std::time::Duration::from_secs(1_700_000_000 + index as u64);
            fs::File::open(path)
                .unwrap()
                .set_times(fs::FileTimes::new().set_modified(modified))
                .unwrap();
        }
        // a concurrent install has published a newer bundle before cleanup.
        prune(tmp.path(), &ids[2]);
        assert!(!root.join(&ids[0]).exists());
        for id in &ids[1..] {
            assert!(root.join(id).is_dir(), "bundle {id} was removed");
        }
    }
}
