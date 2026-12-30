//! Own the private directory and disk operations of a fork stage.
//!
//! lifecycle owns the staging slot and publication fence; this module does not acquire either.

use std::collections::BTreeSet;
use std::io::{Read as _, Write as _};
use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};

use bytes::Bytes;

use crate::journal::AppendClass;
use crate::{Journal, Manager, Path, PathBuf, Result, SessionError, fs, new_id, valid_id};

impl Manager {
    pub(crate) fn recover_lifecycle(&self) -> Result<()> {
        for entry in fs::read_dir(&self.config.directory)? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if name.strip_prefix(".fork-").is_some_and(valid_id) {
                if entry.file_type()?.is_dir() {
                    fs::remove_dir_all(entry.path())?;
                } else {
                    fs::remove_file(entry.path())?;
                }
            } else if name.strip_suffix(".jsonl").is_some_and(valid_id) {
                // a stop came between creating the journal and its first
                // record: loading it would remove it too.
                let metadata = entry.metadata()?;
                if metadata.is_file() && metadata.len() == 0 {
                    Journal::recover_empty(&entry.path(), &metadata)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn branch_stage(&self) -> Result<BranchStage> {
        let directory = self.config.directory.join(format!(".fork-{}", new_id()));
        fs::DirBuilder::new().mode(0o700).create(&directory)?;
        let stage = BranchStage(directory);
        fs::set_permissions(&stage.0, fs::Permissions::from_mode(0o700))?;
        Ok(stage)
    }

    pub(super) fn stage_branch_blobs(
        &self,
        source: &str,
        references: &BTreeSet<&str>,
    ) -> Result<BranchStage> {
        let staged = self.branch_stage().and_then(|stage| {
            self.copy_branch_blobs(source, &stage.0, references)?;
            Ok(stage)
        });
        #[cfg(test)]
        if let Some(hook) = AFTER_BRANCH_BLOB_COPY.take() {
            hook();
        }
        staged
    }

    pub(super) fn publish_branch(
        &self,
        stage: &BranchStage,
        target: &str,
        lines: Vec<Bytes>,
    ) -> Result<()> {
        let stage = &stage.0;
        let log = stage.join("log");
        // one write and one sync, as the branch publishes all at once.
        Journal::create(&log)?.append_lines(lines, AppendClass::Normal)?;
        let blobs = self.config.directory.join(format!("{target}.blobs"));
        match fs::symlink_metadata(&blobs) {
            Ok(metadata) if metadata.is_dir() => fs::remove_dir_all(&blobs)?,
            Ok(_) => {
                return Err(SessionError::invalid(
                    "orphan attachment path must be a directory, not a symlink or file",
                ));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let copied = stage.join("blobs").exists();
        if copied {
            fs::rename(stage.join("blobs"), &blobs)?;
        }
        if let Err(error) = fs::hard_link(&log, self.path(target)) {
            if copied {
                let _ = fs::remove_dir_all(&blobs);
            }
            return Err(error.into());
        }
        fs::File::open(&self.config.directory)?.sync_all()?;
        // listed even if loading it fails.
        self.catalog_changed(target);
        Ok(())
    }

    fn copy_branch_blobs(
        &self,
        source: &str,
        stage: &Path,
        references: &BTreeSet<&str>,
    ) -> Result<()> {
        #[cfg(test)]
        if let Some(hook) = BEFORE_BRANCH_BLOB_COPY.take() {
            hook();
        }
        let source_dir = self.config.directory.join(format!("{source}.blobs"));
        let directory = stage.join("blobs");
        let mut total = 0;
        for (index, &reference) in references.iter().enumerate() {
            if !ev_protocol::is_lower_hex(reference, 64) {
                return Err(SessionError::invalid("invalid attachment reference"));
            }
            let file = fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(source_dir.join(reference))
                .map_err(|error| {
                    SessionError::invalid(format!(
                        "the source lost attachment {}; fork from an earlier message: {error}",
                        &reference[..12]
                    ))
                })?;
            if !file.metadata()?.is_file() || file.metadata()?.len() > crate::MAX_BLOB as u64 {
                return Err(SessionError::invalid(
                    "attachment must be a bounded regular file",
                ));
            }
            let mut data = Vec::new();
            file.take((crate::MAX_BLOB + 1) as u64)
                .read_to_end(&mut data)?;
            if data.len() > crate::MAX_BLOB || crate::blobs::sha256_hex(&data) != reference {
                return Err(SessionError::invalid("attachment hash mismatch"));
            }
            total += data.len();
            if total > 128 << 20 {
                return Err(SessionError::invalid("fork attachments exceed 128 MB"));
            }
            if index == 0 {
                fs::create_dir_all(&directory)?;
                fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
            }
            let mut output = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(directory.join(reference))?;
            output.write_all(&data)?;
            output.sync_all()?;
        }
        // The stage is private and nothing is published until every file
        // and the complete directory have been synced.
        sync_branch_blob_directory(&directory)
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static AFTER_BRANCH_BLOB_COPY: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
    pub(super) static BEFORE_BRANCH_BLOB_COPY: std::cell::Cell<Option<Box<dyn FnOnce()>>> = const { std::cell::Cell::new(None) };
    pub(super) static BRANCH_BLOB_DIR_SYNCS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static FAIL_BRANCH_BLOB_DIR_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn sync_branch_blob_directory(directory: &Path) -> Result<()> {
    #[cfg(test)]
    {
        BRANCH_BLOB_DIR_SYNCS.with(|syncs| syncs.set(syncs.get() + 1));
        if FAIL_BRANCH_BLOB_DIR_SYNC.with(|fail| fail.replace(false)) {
            return Err(std::io::Error::other("branch attachment directory sync failed").into());
        }
    }
    fs::File::open(directory)?.sync_all()?;
    Ok(())
}

/// Own a private stage until publication finishes or the fork is abandoned.
pub(super) struct BranchStage(PathBuf);
impl Drop for BranchStage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::Fixture;
    use super::*;

    #[test]
    fn missing_first_blob_is_reported_before_destination_setup() {
        let fixture = Fixture::new();
        let stage = fixture.root.join("stage");
        fs::create_dir(&stage).unwrap();
        fs::write(stage.join("blobs"), b"not a directory").unwrap();
        let missing = "a".repeat(64);
        let error = fixture
            .manager
            .copy_branch_blobs(&new_id(), &stage, &BTreeSet::from([missing.as_str()]))
            .unwrap_err();
        assert_eq!(error.code, crate::ErrorCode::Invalid);
        assert!(error.message.contains("the source lost attachment"));
    }
}
