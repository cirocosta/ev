//! Bounded fingerprint of the private staged volume, including its Git data.
use std::{
    fs,
    io::{self, Read},
    os::unix::fs::MetadataExt as _,
    path::Path,
    process::Command,
};

use ev_protocol::{SessionVolume, volume_witness::VolumeWitness};
use ev_store::volume::Volumes;
use serde_json::Value;
use sha2::{Digest as _, Sha256};

pub(super) fn capture(
    root: &Path,
    description: &Value,
    volume: &SessionVolume,
) -> Option<VolumeWitness> {
    let [input] = volume.inputs.as_slice() else {
        return None;
    };
    if !description["pod"].is_null()
        || !input.directory.is_empty()
        || !input.volume.is_empty()
        || !input.pull_request.is_empty()
        || !input.repository.starts_with("https://")
    {
        return None;
    }
    let checkout = root.join(&input.name);
    let git = checkout.join(".git");
    if !fs::symlink_metadata(&git).ok()?.is_dir() {
        return None;
    }
    for path in [
        "commondir",
        "modules",
        "objects/info/alternates",
        "objects/info/http-alternates",
        "shallow",
        "info/grafts",
    ] {
        match fs::symlink_metadata(git.join(path)) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            _ => return None,
        }
    }
    let mut baseline = Sha256::new();
    hash_tree(root, &mut baseline, &mut (64 << 20), &mut 16_384, 0).ok()?;
    let object = |arg| {
        let output = Command::new("git")
            .env_clear()
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_NO_REPLACE_OBJECTS", "1")
            .env("GIT_NO_LAZY_FETCH", "1")
            .current_dir(&checkout)
            .args(["--git-dir=.git", "rev-parse", "--verify", arg])
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    if object("HEAD")? != input.commit || checkout.join(".gitmodules").exists() {
        return None;
    }
    let tree = object("HEAD^{tree}")?;
    let entries = Command::new("git")
        .env_clear()
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .current_dir(&checkout)
        .args(["--git-dir=.git", "ls-files", "--stage", "-z"])
        .output()
        .ok()?;
    if !entries.status.success()
        || entries
            .stdout
            .split(|b| *b == 0)
            .any(|entry| entry.starts_with(b"160000 "))
    {
        return None;
    }
    let witness = VolumeWitness {
        version: 1,
        incarnation: description["incarnation"].as_str()?.to_owned(),
        handle: volume.handle.clone(),
        generation: Volumes::new_handle().ok()?,
        input: input.name.clone(),
        source: ev_protocol::volume_witness::canonical_source(&input.repository)?,
        commit: input.commit.clone(),
        tree,
        baseline: format!("{:x}", baseline.finalize()),
    };
    witness
        .valid_for(&witness.incarnation, &volume.handle)
        .then_some(witness)
}

fn hash_tree(
    path: &Path,
    hash: &mut Sha256,
    bytes: &mut u64,
    entries: &mut usize,
    depth: usize,
) -> io::Result<()> {
    let unsupported = || io::Error::other("unsupported staged tree");
    *entries = entries.checked_sub(1).ok_or_else(unsupported)?;
    let meta = fs::symlink_metadata(path)?;
    hash.update(meta.mode().to_le_bytes());
    if meta.is_dir() && depth < 64 {
        let mut children = Vec::new();
        for entry in fs::read_dir(path)? {
            if children.len() >= *entries {
                return Err(unsupported());
            }
            children.push(entry?.file_name());
        }
        children.sort_unstable();
        hash.update((children.len() as u64).to_le_bytes());
        for child in children {
            let name = child.as_encoded_bytes();
            hash.update((name.len() as u64).to_le_bytes());
            hash.update(name);
            hash_tree(&path.join(child), hash, bytes, entries, depth + 1)?;
        }
    } else if meta.is_file() && meta.nlink() == 1 {
        *bytes = bytes.checked_sub(meta.len()).ok_or_else(unsupported)?;
        hash.update(meta.len().to_le_bytes());
        let mut file = fs::File::open(path)?.take(meta.len() + 1);
        if io::copy(&mut file, hash)? != meta.len() {
            return Err(unsupported());
        }
    } else {
        return Err(unsupported());
    }
    Ok(())
}
