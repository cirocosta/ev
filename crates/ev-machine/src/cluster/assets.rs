//! Private content-addressed preparation. No download or repair on read/status.
//!
//! Published mode-0500 inodes are immutable by cooperating-owner convention.
//! Handles prevent pathname substitution, not malicious mutation by the same UID.

use super::image::Content;
use crate::Error;
use crate::fsutil::{self, Directory};
use reqwest::{Client, Url};
use rustix::fs::{AtFlags, FlockOperation, Mode, OFlags, RenameFlags, flock};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileExt, PermissionsExt};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub struct Assets {
    directory: Arc<Directory>,
    client: Client,
}
impl Assets {
    pub fn open(path: &Path) -> Result<Self, Error> {
        Self::from_directory(Directory::open(path)?)
    }
    pub(crate) fn from_directory(directory: Directory) -> Result<Self, Error> {
        let client = client_builder()
            .build()
            .map_err(|_| Error::Download("cannot build HTTPS client"))?;
        Ok(Self {
            directory: Arc::new(directory),
            client,
        })
    }
    #[cfg(target_arch = "x86_64")]
    pub(crate) fn check_path(&self) -> Result<(), Error> {
        Ok(self.directory.check_path()?)
    }
    #[cfg(target_arch = "x86_64")]
    pub(crate) fn path(&self) -> &Path {
        &self.directory.path
    }
    /// Verify and rewind the same descriptor returned to the caller.
    pub async fn read(&self, content: &Content, cancel: &CancellationToken) -> Result<File, Error> {
        content.validate()?;
        let this = self.clone();
        let content = content.clone();
        let cancel = cancel.clone();
        tokio::task::spawn_blocking(move || this.read_sync(&content, &cancel, false))
            .await
            .map_err(|e| Error::Worker(e.to_string()))?
    }
    fn read_sync(
        &self,
        content: &Content,
        cancel: &CancellationToken,
        durable: bool,
    ) -> Result<File, Error> {
        let mut file = fsutil::openat(
            &self.directory.file,
            &content.sha256,
            OFlags::RDONLY,
            Mode::empty(),
        )?;
        fsutil::private_file(&file)?;
        let meta = file.metadata()?;
        if meta.permissions().mode() & 0o777 != 0o500 || meta.len() != content.bytes {
            return Err(Error::Invalid("asset mode or size mismatch"));
        }
        copy_verified(&mut file, &mut std::io::sink(), content, cancel)?;
        file.seek(SeekFrom::Start(0))?;
        if durable {
            file.sync_all()?;
            self.directory.file.sync_all()?;
        }
        Ok(file)
    }
    /// Import an opened regular source without changing its offset. This owned
    /// worker remains responsible for stage cleanup if its caller stops waiting.
    pub async fn import(
        &self,
        content: &Content,
        source: &File,
        cancel: &CancellationToken,
    ) -> Result<File, Error> {
        content.validate()?;
        if !source.metadata()?.is_file() || source.metadata()?.len() != content.bytes {
            return Err(Error::Invalid(
                "import requires opened regular source of pinned size",
            ));
        }
        let source = source.try_clone()?;
        let lock = self.lock(content, cancel).await?;
        let this = self.clone();
        let content = content.clone();
        let cancel = cancel.clone();
        tokio::task::spawn_blocking(move || {
            let _lock = lock;
            match this.read_sync(&content, &cancel, true) {
                Ok(file) => return Ok(file),
                Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
            let stage = Stage::new(this.directory.clone())?;
            let mut file = stage.file.try_clone()?;
            copy_verified(
                &mut Section {
                    source: &source,
                    offset: 0,
                },
                &mut file,
                &content,
                &cancel,
            )?;
            this.publish(&stage, &content, &cancel)
        })
        .await
        .map_err(|e| Error::Worker(e.to_string()))?
    }
    /// Only credential-free HTTPS; redirects stay on the original authority,
    /// except GitHub release-assets. Errors never include URLs or response bodies.
    pub async fn download(
        &self,
        content: &Content,
        source: &str,
        cancel: &CancellationToken,
    ) -> Result<File, Error> {
        content.validate()?;
        let url = Url::parse(source)
            .ok()
            .filter(https)
            .ok_or(Error::Download("require credential-free HTTPS source"))?;
        let lock = self.lock(content, cancel).await?;
        let this = self.clone();
        let content = content.clone();
        let cancel = cancel.clone();
        // the task owns the stage and cross-process lock for its entire lifetime.
        tokio::spawn(async move {
            let _lock = lock;
            let cache = this.clone(); let expected = content.clone(); let token = cancel.clone();
            match tokio::task::spawn_blocking(move || cache.read_sync(&expected, &token, true)).await.map_err(|e| Error::Worker(e.to_string()))? {
                Ok(file) => return Ok(file),
                Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => {},
                Err(e) => return Err(e),
            }
            let stage = Stage::new(this.directory.clone())?;
            let transfer = async {
                let mut response = this.client.get(url).send().await.map_err(|_| Error::Download("request failed; retry preparation"))?;
                if response.status() != reqwest::StatusCode::OK { return Err(Error::Download("unexpected HTTP status; retry preparation")); }
                if response.content_length().is_some_and(|size| size != content.bytes) { return Err(Error::Download("response length differs from pinned size")); }
                let mut size = 0u64;
                let mut hash = Sha256::new();
                let mut file = tokio::fs::File::from_std(stage.file.try_clone()?);
                while let Some(chunk) = response.chunk().await.map_err(|_| Error::Download("response read failed; retry preparation"))? {
                    // reject excess before writing it; compressed content is not
                    // automatically decoded, so identities always name wire bytes.
                    if chunk.len() as u64 > content.bytes - size { return Err(Error::Download("response exceeds pinned size")); }
                    size += chunk.len() as u64; hash.update(&chunk); file.write_all(&chunk).await?;
                }
                file.flush().await?;
                drop(file);
                if size != content.bytes || format!("{:x}", hash.finalize()) != content.sha256 { return Err(Error::Download("size or SHA-256 mismatch")); }
                Ok(())
            };
            tokio::select! { biased; () = cancel.cancelled() => return Err(Error::Canceled), result = transfer => result? }
            let token = cancel.clone();
            tokio::task::spawn_blocking(move || this.publish(&stage, &content, &token)).await.map_err(|e| Error::Worker(e.to_string()))?
        }).await.map_err(|e| Error::Worker(e.to_string()))?
    }
    async fn lock(&self, content: &Content, cancel: &CancellationToken) -> Result<File, Error> {
        let file = fsutil::openat(
            &self.directory.file,
            &format!(".lock-{}", content.sha256),
            OFlags::RDWR | OFlags::CREATE,
            Mode::from_raw_mode(0o600),
        )?;
        fsutil::private_file(&file)?;
        loop {
            if cancel.is_cancelled() {
                return Err(Error::Canceled);
            }
            match flock(&file, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => return Ok(file),
                Err(rustix::io::Errno::WOULDBLOCK) => {}
                Err(e) => return Err(Error::Io(e.into())),
            }
            tokio::select! { biased; () = cancel.cancelled() => return Err(Error::Canceled), () = tokio::time::sleep(Duration::from_millis(25)) => {} }
        }
        // never unlink lock files: every process must rendezvous on one inode.
    }
    fn publish(
        &self,
        stage: &Stage,
        content: &Content,
        cancel: &CancellationToken,
    ) -> Result<File, Error> {
        if cancel.is_cancelled() {
            return Err(Error::Canceled);
        }
        stage
            .file
            .set_permissions(std::fs::Permissions::from_mode(0o500))?;
        stage.file.sync_all()?;
        match rustix::fs::renameat_with(
            &self.directory.file,
            &stage.name,
            &self.directory.file,
            &content.sha256,
            RenameFlags::NOREPLACE,
        ) {
            Ok(()) | Err(rustix::io::Errno::EXIST) => {}
            Err(e) => return Err(Error::Io(e.into())),
        }
        self.read_sync(content, cancel, true)
    }
}
fn client_builder() -> reqwest::ClientBuilder {
    Client::builder()
        .timeout(Duration::from_secs(120))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            let via = attempt.previous();
            if via.len() >= 5
                || !https(attempt.url())
                || via
                    .first()
                    .is_none_or(|original| !authority_allowed(original, attempt.url()))
            {
                attempt.error("asset redirect rejected")
            } else {
                attempt.follow()
            }
        }))
}
fn https(url: &Url) -> bool {
    url.scheme() == "https"
        && url.host_str().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}
fn authority_allowed(original: &Url, target: &Url) -> bool {
    (original.host_str(), original.port_or_known_default())
        == (target.host_str(), target.port_or_known_default())
        || (original.host_str() == Some("github.com")
            && original.port_or_known_default() == Some(443)
            && target.host_str() == Some("release-assets.githubusercontent.com")
            && target.port_or_known_default() == Some(443))
}
pub(crate) fn stage(directory: &File) -> Result<(String, File), Error> {
    // /proc anchors tempfile's exclusive random-name creation to the retained
    // directory, even if the caller's original path was renamed.
    let temp = tempfile::Builder::new()
        .prefix(".asset-")
        .tempfile_in(format!("/proc/self/fd/{}", directory.as_raw_fd()))?;
    let name = temp
        .path()
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(Error::Invalid("invalid staging name"))?
        .to_owned();
    let (file, _) = temp.keep().map_err(|e| Error::Io(e.error))?;
    Ok((name, file))
}
struct Stage {
    name: String,
    file: File,
    directory: Arc<Directory>,
}
impl Stage {
    fn new(directory: Arc<Directory>) -> Result<Self, Error> {
        let (name, file) = stage(&directory.file)?;
        Ok(Self {
            name,
            file,
            directory,
        })
    }
}
impl Drop for Stage {
    fn drop(&mut self) {
        let _ = rustix::fs::unlinkat(&self.directory.file, &self.name, AtFlags::empty());
    }
}
struct Section<'a> {
    source: &'a File,
    offset: u64,
}
impl Read for Section<'_> {
    fn read(&mut self, bytes: &mut [u8]) -> std::io::Result<usize> {
        let n = self.source.read_at(bytes, self.offset)?;
        self.offset += n as u64;
        Ok(n)
    }
}
fn copy_verified(
    source: &mut impl Read,
    target: &mut impl Write,
    content: &Content,
    cancel: &CancellationToken,
) -> Result<(), Error> {
    let mut hash = Sha256::new();
    let mut size = 0u64;
    let mut buffer = vec![0; 64 << 10];
    loop {
        if cancel.is_cancelled() {
            return Err(Error::Canceled);
        }
        let bound = usize::try_from((content.bytes + 1 - size).min(buffer.len() as u64)).unwrap();
        let n = source.read(&mut buffer[..bound])?;
        if n == 0 {
            break;
        }
        size += n as u64;
        if size > content.bytes {
            return Err(Error::Invalid("asset exceeds pinned size"));
        }
        target.write_all(&buffer[..n])?;
        hash.update(&buffer[..n]);
    }
    if size != content.bytes || format!("{:x}", hash.finalize()) != content.sha256 {
        return Err(Error::Invalid("asset size or SHA-256 mismatch"));
    }
    Ok(())
}

#[cfg(all(test, target_arch = "x86_64"))]
mod tests;
