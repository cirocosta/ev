use crate::{
    AuthoritativeState, ErrorCode, Input, Manager, PathBuf, Result, Session, SessionError, Value,
    fs, json, lock, new_id, text, validate_id,
};
use std::{
    collections::VecDeque,
    io::{Read, Seek, Write},
    os::unix::fs::MetadataExt as _,
    path::Path,
};

const PROOF_CAP: usize = 64;

#[derive(Default)]
pub(crate) struct Proofs(VecDeque<Proof>);

struct Proof {
    id: [u8; 32],
    file: (u64, u64),
    digest: [u8; 32],
    _incarnation: [u8; 32],
}

impl Proofs {
    #[cfg(test)]
    pub(crate) fn evict_for_test(&mut self) {
        for n in 0..PROOF_CAP {
            self.insert(Proof {
                id: format!("{n:032x}").as_bytes().try_into().unwrap(),
                file: (0, 0),
                digest: [0; 32],
                _incarnation: [0; 32],
            });
        }
    }

    fn hit(&mut self, id: &str, file: (u64, u64), digest: [u8; 32]) -> bool {
        let Some(index) = self
            .0
            .iter()
            .position(|p| p.id == id.as_bytes() && p.file == file && p.digest == digest)
        else {
            return false;
        };
        let proof = self.0.remove(index).expect("matching proof");
        self.0.push_back(proof);
        true
    }

    fn insert(&mut self, proof: Proof) {
        self.0.retain(|p| p.id != proof.id);
        if self.0.len() == PROOF_CAP {
            self.0.pop_front();
        }
        self.0.push_back(proof);
    }
}

#[cfg(test)]
#[test]
fn blob_proof_cache_is_bounded_and_touches_hits() {
    let mut proofs = Proofs::default();
    let proof = |n| Proof {
        id: format!("{n:032x}").as_bytes().try_into().unwrap(),
        file: (1, 2),
        digest: [3; 32],
        _incarnation: [4; 32],
    };
    for n in 0..PROOF_CAP {
        proofs.insert(proof(n));
    }
    assert!(proofs.hit(&format!("{:032x}", 0), (1, 2), [3; 32]));
    proofs.insert(proof(PROOF_CAP));
    assert_eq!(proofs.0.len(), PROOF_CAP);
    assert!(!proofs.hit(&format!("{:032x}", 1), (1, 2), [3; 32]));
    assert!(proofs.hit(&format!("{:032x}", 0), (1, 2), [3; 32]));
    assert!(!proofs.hit(&format!("{:032x}", 0), (1, 3), [3; 32]));
}

fn file_id(metadata: &fs::Metadata) -> (u64, u64) {
    (metadata.dev(), metadata.ino())
}

fn unchanged(path: &Path, file: &fs::File, before: &fs::Metadata, bytes: u64) -> Result<()> {
    let after = file.metadata()?;
    let matches = |m: &fs::Metadata| {
        m.is_file()
            && file_id(m) == file_id(before)
            && m.len() == before.len()
            && (m.mtime(), m.mtime_nsec(), m.ctime(), m.ctime_nsec())
                == (
                    before.mtime(),
                    before.mtime_nsec(),
                    before.ctime(),
                    before.ctime_nsec(),
                )
    };
    if bytes != before.len()
        || !matches(&after)
        || !fs::symlink_metadata(path).is_ok_and(|m| matches(&m))
    {
        return Err(journal_moved());
    }
    Ok(())
}

fn journal_moved() -> SessionError {
    SessionError::conflict("session journal changed during attachment classification")
}

/// The largest attachment a session stores, in bytes.
pub const MAX_BLOB: usize = 16 << 20;
/// The SHA-256 and the length of a journal that had `limit` bytes when it
/// was opened, without keeping its bytes.
fn hash_journal(file: &mut fs::File, limit: u64) -> Result<([u8; 32], u64)> {
    let mut hash = ring::digest::Context::new(&ring::digest::SHA256);
    let mut reader = file.take(limit + 1);
    let mut buffer = [0; 16 * 1024];
    loop {
        let n = reader.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
    }
    let count = limit + 1 - reader.limit();
    if count > limit {
        return Err(journal_moved());
    }
    let digest = hash.finish().as_ref().try_into().expect("SHA-256 length");
    Ok((digest, count))
}

impl Manager {
    /// Read a stored attachment without recovering fenced history.
    pub fn stored_blob(&self, id: &str, reference: &str) -> Result<Vec<u8>> {
        validate_id(id)?;
        self.dormancy.step(id, "before blob reservation");
        let reservation = self.operations.reserve(self.admit(id), id);
        self.dormancy.step(id, "blob reserved");
        let _running = reservation.run();
        if let Some(session) = self.loaded(id) {
            return session.blob(reference);
        }
        let path = self.path(id);
        // A valid session header establishes the volume binding; later
        // workspace readiness can add ownership but cannot add a volume.
        let legacy = crate::volumes::passive_volume_header(&path).is_some_and(|(header, _)| {
            let mut state = AuthoritativeState::default();
            state.apply(&header).is_ok()
                && text(&state.session, "id") == id
                && !state.session["companion"].is_object()
                && state.session["volume"].is_null()
        });
        if !legacy && let Some((journal, approved)) = self.fenced_blob_history(id, &path)? {
            let bytes = read_blob_after_open(
                &self.config.directory.join(format!("{id}.blobs")),
                reference,
                || self.dormancy.step(id, "fenced attachment opened"),
            )?;
            unchanged(&path, &journal, &approved, approved.len())?;
            return Ok(bytes);
        }
        self.dormancy.step(id, "legacy blob classified");
        self.open_and_publish(id)?.blob(reference)
    }

    fn fenced_blob_history(
        &self,
        id: &str,
        path: &Path,
    ) -> Result<Option<(fs::File, fs::Metadata)>> {
        // Preserve legacy open errors and recovery for inputs we cannot open.
        let Ok((mut file, before)) = crate::journal::open_bounded_with_metadata(path) else {
            return Ok(None);
        };
        let limit = before.len();
        let identity = file_id(&before);
        let possible_hit = lock(&self.blob_proofs)
            .0
            .iter()
            .any(|p| p.id == id.as_bytes() && p.file == identity);
        let (bytes, digest, count) = if possible_hit {
            let (digest, count) = hash_journal(&mut file, limit)?;
            self.dormancy.step(id, "blob proof hashed");
            unchanged(path, &file, &before, count)?;
            if lock(&self.blob_proofs).hit(id, identity, digest) {
                return Ok(Some((file, before)));
            }
            self.dormancy.step(id, "blob proof reread");
            file.rewind()?;
            let capacity = usize::try_from(count).map_err(|_| journal_moved())?;
            let mut bytes = Vec::with_capacity(capacity);
            (&mut file).take(count + 1).read_to_end(&mut bytes)?;
            unchanged(path, &file, &before, bytes.len() as u64)?;
            if ring::digest::digest(&ring::digest::SHA256, &bytes).as_ref() != digest {
                return Err(journal_moved());
            }
            (bytes, digest, count)
        } else {
            let mut bytes = Vec::new();
            (&mut file).take(limit + 1).read_to_end(&mut bytes)?;
            let count = bytes.len() as u64;
            if count > limit {
                return Err(journal_moved());
            }
            let digest = ring::digest::digest(&ring::digest::SHA256, &bytes)
                .as_ref()
                .try_into()
                .expect("SHA-256 length");
            self.dormancy.step(id, "blob proof hashed");
            unchanged(path, &file, &before, count)?;
            (bytes, digest, count)
        };
        self.dormancy.step(id, "blob proof fold");
        let mut state = AuthoritativeState::default();
        let replay = crate::journal::scan_captured(bytes, |text, line| {
            state.apply_text(text, &line)?;
            Ok(())
        });
        unchanged(path, &file, &before, count)?;
        if state.archive_reclaim.is_some() {
            replay?;
            if text(&state.session, "id") != id {
                return Err(SessionError::invalid(
                    "journal session id does not match its filename",
                ));
            }
            if state.session["companion"].is_object() {
                return Err(SessionError::not_found());
            }
            if state.delete.is_some() {
                return Err(SessionError::closed());
            }
            let incarnation = text(&state.session, "incarnation").as_bytes();
            if let Ok(incarnation) = incarnation.try_into() {
                lock(&self.blob_proofs).insert(Proof {
                    id: id.as_bytes().try_into().expect("validated session id"),
                    file: identity,
                    digest,
                    _incarnation: incarnation,
                });
            }
            return Ok(Some((file, before)));
        }
        Ok(None)
    }
}

impl Session {
    pub(crate) fn blob_directory(&self) -> PathBuf {
        self.config.directory.join(format!(
            "{}.blobs",
            text(&lock(&self.inner).state.session, "id")
        ))
    }
    pub fn put_blob(&self, data: &[u8]) -> Result<Value> {
        self.put_blob_inner(data, None)
    }

    /// Stores an attachment only for the selected session incarnation.
    pub fn put_blob_guarded(&self, data: &[u8], expected: &str) -> Result<Value> {
        if expected.trim().is_empty() {
            return Err(SessionError::invalid(
                "expected incarnation must be nonempty",
            ));
        }
        self.put_blob_inner(data, Some(expected))
    }

    fn put_blob_inner(&self, data: &[u8], expected: Option<&str>) -> Result<Value> {
        let _upload = lock(&self.blob_lock);
        {
            let owner = lock(&self.inner);
            crate::input::check_incarnation(&owner, expected, "session_incarnation_mismatch")?;
            crate::check_loaded(&owner)?;
            // A retained owner must not write after delete releases its ID.
            if owner.state.delete.is_some() {
                return Err(SessionError::closed());
            }
        }
        if data.len() > MAX_BLOB {
            return Err(SessionError::invalid(
                "an attachment may have at most 16 MiB",
            ));
        }
        let mut description = describe(data)?;
        // an older server could have stored a damaged upload under its
        // correct hash. validate before reusing it. tools encode their own.
        if expected.is_some() {
            check_pixels(data)?;
        }
        let reference = sha256_hex(data);
        description["ref"] = json!(reference);
        let directory = self.blob_directory();
        fs::create_dir_all(&directory)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
        }
        let path = directory.join(&reference);
        // a stored copy that no longer matches its hash is replaced.
        if self.blob(&reference).is_ok() {
            return Ok(description);
        }
        let used = fs::read_dir(&directory)?
            .filter_map(std::result::Result::ok)
            .filter_map(|e| e.metadata().ok())
            .map(|m| m.len())
            .sum::<u64>();
        if used + data.len() as u64 > 128 << 20 {
            return Err(SessionError::conflict(
                "the session's attachments reached their size limit; start a new session to send more",
            ));
        }
        let temporary = directory.join(format!(".upload-{}", new_id()));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
        }
        let result = (|| -> Result<()> {
            let mut file = options.open(&temporary)?;
            file.write_all(data)?;
            file.sync_all()?;
            fs::rename(&temporary, &path)?;
            fs::File::open(&directory)?.sync_all()?;
            Ok(())
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temporary);
        }
        result?;
        Ok(description)
    }
    pub fn blob(&self, reference: &str) -> Result<Vec<u8>> {
        read_blob(&self.blob_directory(), reference)
    }
}

fn read_blob(directory: &Path, reference: &str) -> Result<Vec<u8>> {
    read_blob_after_open(directory, reference, || {})
}

fn read_blob_after_open(
    directory: &Path,
    reference: &str,
    after_open: impl FnOnce(),
) -> Result<Vec<u8>> {
    if !valid_reference(reference) {
        return Err(SessionError::invalid(
            "attachment reference must be a SHA-256 hash",
        ));
    }
    let path = directory.join(reference);
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let mut file = options.open(path).map_err(|error| {
        if error.kind() == std::io::ErrorKind::NotFound {
            SessionError::new(ErrorCode::NotFound, "no such attachment")
        } else {
            error.into()
        }
    })?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_BLOB as u64 {
        return Err(SessionError::invalid(
            "attachment must be a bounded regular file",
        ));
    }
    after_open();
    // leave room for the EOF probe so a repeated image read doesn't
    // grow a multi-megabyte buffer just to check its last byte.
    let mut data = Vec::with_capacity(usize::try_from(metadata.len()).unwrap_or(0) + 1);
    Read::by_ref(&mut file)
        .take((MAX_BLOB + 1) as u64)
        .read_to_end(&mut data)?;
    if data.len() > MAX_BLOB || sha256_hex(&data) != reference {
        return Err(SessionError::invalid(
            "attachment content does not match its reference",
        ));
    }
    Ok(data)
}

impl Session {
    pub(crate) fn resolve_attachments(&self, input: &mut Input) -> Result<()> {
        if input.attachments.len() > 8 {
            return Err(SessionError::invalid(
                "an input may have at most 8 attachments",
            ));
        }
        for attachment in &mut input.attachments {
            let data = self.blob(&attachment.reference)?;
            let described = describe(&data)?;
            text(&described, "mime").clone_into(&mut attachment.mime);
            attachment.size = data.len() as u64;
            attachment.width = u32::try_from(described["width"].as_u64().unwrap_or(0))
                .expect("validated image width");
            attachment.height = u32::try_from(described["height"].as_u64().unwrap_or(0))
                .expect("validated image height");
        }
        Ok(())
    }
}
/// The hash that names an attachment, as [`crate::file_version`] computes one.
pub(crate) fn sha256_hex(data: &[u8]) -> String {
    crate::hex(ring::digest::digest(&ring::digest::SHA256, data).as_ref())
}

fn valid_reference(reference: &str) -> bool {
    ev_protocol::is_lower_hex(reference, 64)
}
/// Refuses an image whose pixels cannot be read, like a file cut short. Its
/// header still gives a size, but a provider refuses the request that shows
/// it, and every later one, as history repeats the image.
fn check_pixels(data: &[u8]) -> Result<()> {
    use image::ImageError;
    let mut reader = image::ImageReader::new(std::io::Cursor::new(data)).with_guessed_format()?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(256 << 20);
    reader.limits(limits);
    match reader.decode() {
        Err(ImageError::Decoding(_) | ImageError::IoError(_)) => Err(SessionError::invalid(
            "attachment is damaged or incomplete; save the image again and attach the new file",
        )),
        // one too large or unusual to decode here may still suit a provider.
        _ => Ok(()),
    }
}
pub(crate) fn describe(data: &[u8]) -> Result<Value> {
    let format = image::guess_format(data)
        .map_err(|_| SessionError::invalid("attachments must be PNG, JPEG, or GIF images"))?;
    let mime = match format {
        image::ImageFormat::Png => "image/png",
        image::ImageFormat::Jpeg => "image/jpeg",
        image::ImageFormat::Gif => "image/gif",
        _ => {
            return Err(SessionError::invalid(
                "attachments must be PNG, JPEG, or GIF images",
            ));
        }
    };
    let (width, height) = image::ImageReader::with_format(std::io::Cursor::new(data), format)
        .into_dimensions()
        .map_err(|_| SessionError::invalid("attachment has invalid image dimensions"))?;
    if width == 0 || height == 0 || width > 8192 || height > 8192 {
        return Err(SessionError::invalid(
            "attachment dimensions must be between 1 and 8192 pixels",
        ));
    }
    Ok(json!({"mime":mime,"size":data.len(),"width":width,"height":height}))
}
