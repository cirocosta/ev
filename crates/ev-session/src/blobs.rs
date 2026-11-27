use crate::{
    AuthoritativeState, ErrorCode, Input, Journal, Manager, PathBuf, Result, Session, SessionError,
    Value, fs, json, lock, new_id, text, validate_id,
};
use sha2::{Digest as _, Sha256};
use std::io::{Read, Write};

/// The largest attachment a session stores, in bytes.
pub const MAX_BLOB: usize = 16 << 20;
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
        if !legacy {
            let mut state = AuthoritativeState::default();
            let replay = Journal::fold(&path, |text, line| {
                state.apply_text(text, &line)?;
                Ok(())
            });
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
                return read_blob(
                    &self.config.directory.join(format!("{id}.blobs")),
                    reference,
                );
            }
        }
        self.dormancy.step(id, "legacy blob classified");
        self.open_and_publish(id)?.blob(reference)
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
        if data.len() > MAX_BLOB {
            return Err(SessionError::invalid(
                "an attachment may have at most 16 MiB",
            ));
        }
        let mut description = describe(data)?;
        let reference = format!("{:x}", Sha256::digest(data));
        description["ref"] = json!(reference);
        let directory = self.blob_directory();
        let _upload = lock(&self.blob_lock);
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

fn read_blob(directory: &std::path::Path, reference: &str) -> Result<Vec<u8>> {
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
    let mut data = Vec::new();
    Read::by_ref(&mut file)
        .take((MAX_BLOB + 1) as u64)
        .read_to_end(&mut data)?;
    if data.len() > MAX_BLOB || format!("{:x}", Sha256::digest(&data)) != reference {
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
            attachment.name = attachment
                .name
                .chars()
                .filter(|c| !c.is_control())
                .take(100)
                .collect();
        }
        Ok(())
    }
}
fn valid_reference(reference: &str) -> bool {
    ev_protocol::is_lower_hex(reference, 64)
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
