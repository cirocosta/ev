//! Bounded fingerprint of the private staged volume, including its Git data.
use std::{
    fs,
    io::{self, Read},
    os::unix::fs::{MetadataExt as _, OpenOptionsExt as _},
    path::Path,
};

use crate::lifecycle::run_project;
use ev_protocol::{SessionVolume, volume_witness::VolumeWitness};
use ev_store::volume::Volumes;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tokio_util::sync::CancellationToken;

const MAX_BYTES: u64 = 2 << 20;
const MAX_ENTRIES: usize = 4096;

pub(super) fn capture(
    root: &Path,
    description: &Value,
    volume: &SessionVolume,
    cancellation: &CancellationToken,
    cancelled: &impl Fn() -> bool,
) -> Option<VolumeWitness> {
    let [input] = volume.inputs.as_slice() else {
        return None;
    };
    if !description["pod"].is_null()
        || !input.directory.is_empty()
        || !input.volume.is_empty()
        || !input.pull_request.is_empty()
    {
        return None;
    }
    let source = ev_protocol::volume_witness::canonical_source(&input.repository)?;
    let checkout = root.join(&input.name);
    if !matches!(fs::symlink_metadata(checkout.join(".gitmodules")), Err(e) if e.kind() == io::ErrorKind::NotFound)
    {
        return None;
    }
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
    // Validate every staged entry before letting Git interpret any of them.
    walk_tree(
        root,
        None,
        &mut { MAX_BYTES },
        &mut { MAX_ENTRIES },
        0,
        cancelled,
    )
    .ok()?;
    let probe = |args: &[&str]| {
        if cancelled() {
            return None;
        }
        run_project(ev_store::project::probe_checkout(
            &checkout,
            args,
            cancellation,
        ))
        .ok()
    };
    let object = |arg| {
        Some(
            String::from_utf8(probe(&["--git-dir=.git", "rev-parse", "--verify", arg])?)
                .ok()?
                .trim()
                .to_owned(),
        )
    };
    if object("HEAD")? != input.commit {
        return None;
    }
    let tree = object("HEAD^{tree}")?;
    let entries = probe(&["--git-dir=.git", "ls-files", "--stage", "-z"])?;
    if cancelled()
        || entries
            .split(|b| *b == 0)
            .any(|entry| entry.starts_with(b"160000 "))
    {
        return None;
    }
    let mut baseline = Sha256::new();
    walk_tree(
        root,
        Some(&mut baseline),
        &mut { MAX_BYTES },
        &mut { MAX_ENTRIES },
        0,
        cancelled,
    )
    .ok()?;
    let witness = VolumeWitness {
        version: 1,
        incarnation: description["incarnation"].as_str()?.to_owned(),
        handle: volume.handle.clone(),
        generation: Volumes::new_handle().ok()?,
        input: input.name.clone(),
        source,
        commit: input.commit.clone(),
        tree,
        baseline: format!("{:x}", baseline.finalize()),
    };
    witness
        .valid_for(&witness.incarnation, &volume.handle)
        .then_some(witness)
}

fn walk_tree(
    path: &Path,
    mut hash: Option<&mut Sha256>,
    bytes: &mut u64,
    entries: &mut usize,
    depth: usize,
    cancelled: &impl Fn() -> bool,
) -> io::Result<()> {
    if cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let unsupported = || io::Error::other("unsupported staged tree");
    *entries = entries.checked_sub(1).ok_or_else(unsupported)?;
    let meta = fs::symlink_metadata(path)?;
    if let Some(hash) = hash.as_deref_mut() {
        hash.update(meta.mode().to_le_bytes());
    }
    if meta.is_dir() && depth < 64 {
        let mut children = Vec::new();
        for entry in fs::read_dir(path)? {
            if cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            if children.len() >= *entries {
                return Err(unsupported());
            }
            children.push(entry?.file_name());
        }
        children.sort_unstable();
        if let Some(hash) = hash.as_deref_mut() {
            hash.update((children.len() as u64).to_le_bytes());
        }
        for child in children {
            let name = child.as_encoded_bytes();
            if let Some(hash) = hash.as_deref_mut() {
                hash.update((name.len() as u64).to_le_bytes());
                hash.update(name);
            }
            walk_tree(
                &path.join(child),
                hash.as_deref_mut(),
                bytes,
                entries,
                depth + 1,
                cancelled,
            )?;
        }
    } else if meta.is_file() && meta.nlink() == 1 {
        *bytes = bytes.checked_sub(meta.len()).ok_or_else(unsupported)?;
        let Some(hash) = hash else { return Ok(()) };
        hash.update(meta.len().to_le_bytes());
        let file = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(path)?;
        let opened = file.metadata()?;
        if !opened.is_file()
            || opened.nlink() != 1
            || opened.len() != meta.len()
            || opened.mode() != meta.mode()
            || opened.ino() != meta.ino()
            || opened.dev() != meta.dev()
        {
            return Err(unsupported());
        }
        let mut file = file.take(meta.len() + 1);
        let mut buffer = [0; 8192];
        let mut total = 0;
        loop {
            if cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hash.update(&buffer[..read]);
            total += read as u64;
        }
        if total != meta.len() {
            return Err(unsupported());
        }
    } else {
        return Err(unsupported());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_pass_counts_hidden_bytes_and_rejects_a_late_overflow() {
        let fixture = crate::volumes::tests::Fixture::new();
        let root = fixture.root.join("cap-check");
        fs::create_dir_all(root.join(".git")).unwrap();
        fs::write(root.join(".git/HEAD"), b"abc").unwrap();
        fs::write(root.join("a"), b"defg").unwrap();
        fs::write(root.join("z"), b"hi").unwrap();
        let mut bytes = 9;
        walk_tree(&root, None, &mut bytes, &mut 5, 0, &|| false).unwrap();
        assert_eq!(bytes, 0);
        let mut bytes = 8;
        assert!(walk_tree(&root, None, &mut bytes, &mut 5, 0, &|| false).is_err());
        assert_eq!(bytes, 1, "the last file is the one exceeding the budget");
    }
}
