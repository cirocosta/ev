//! on-disk form of the catalog's dormant rows.
//!
//! the file is disposable: anything unexpected reads as "no cache". every row
//! still has to match its journal's current metadata before it is served, so
//! this file can only save folds, never decide content.
//!
//! layout, little endian: magic, format, projection version, rows, checksum.
//! row: id, device, inode, size, mtime seconds, mtime nanoseconds, tag, and for
//! a listable row its encoded length and bytes.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use super::{CACHE_FILE_NAME, FileKey, SessionId};

const MAGIC: &[u8; 8] = b"evcatlg\n";
const FORMAT: u32 = 1;
const CHECKSUM_LEN: usize = 8;
const HIDDEN: u8 = 0;
const LISTABLE: u8 = 1;

/// larger files are ignored on read, and never produced on write.
pub(super) const MAX_BYTES: usize = 256 * 1024 * 1024;

pub(super) struct Row<T> {
    pub(super) id: SessionId,
    pub(super) key: FileKey,
    /// `None` records a journal known not to be listable.
    pub(super) entry: Option<T>,
}

pub(super) struct Encoder {
    bytes: Vec<u8>,
}

impl Encoder {
    pub(super) fn new(projection: u32) -> Self {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(MAGIC);
        bytes.extend_from_slice(&FORMAT.to_le_bytes());
        bytes.extend_from_slice(&projection.to_le_bytes());
        Self { bytes }
    }

    /// skips a row that would take the file past its limit; it is refolded.
    pub(super) fn push(&mut self, row: &Row<Vec<u8>>) {
        let entry_len = row.entry.as_ref().map_or(0, Vec::len);
        let row_len = 16 + 5 * 8 + 1 + 4 + entry_len;
        let Ok(encoded_len) = u32::try_from(entry_len) else {
            return;
        };
        if self.bytes.len() + row_len + CHECKSUM_LEN > MAX_BYTES {
            return;
        }
        self.bytes.extend_from_slice(&row.id.0);
        for field in [row.key.device, row.key.inode, row.key.size] {
            self.bytes.extend_from_slice(&field.to_le_bytes());
        }
        for field in [row.key.mtime_seconds, row.key.mtime_nanoseconds] {
            self.bytes.extend_from_slice(&field.to_le_bytes());
        }
        match &row.entry {
            None => self.bytes.push(HIDDEN),
            Some(entry) => {
                self.bytes.push(LISTABLE);
                self.bytes.extend_from_slice(&encoded_len.to_le_bytes());
                self.bytes.extend_from_slice(entry);
            }
        }
    }

    pub(super) fn finish(mut self) -> Vec<u8> {
        let sum = checksum(&self.bytes);
        self.bytes.extend_from_slice(&sum.to_le_bytes());
        self.bytes
    }
}

/// the cache file, and the temporary file each write starts afresh.
pub(super) struct Store {
    path: PathBuf,
    temporary: PathBuf,
}

impl Store {
    pub(super) fn new(directory: &Path) -> Self {
        Self {
            path: directory.join(CACHE_FILE_NAME),
            temporary: directory.join(format!("{CACHE_FILE_NAME}.tmp")),
        }
    }

    /// returns the whole file, or `None` when it is missing, odd or too large.
    pub(super) fn load(&self) -> Option<Vec<u8>> {
        let meta = fs::symlink_metadata(&self.path).ok()?;
        if !meta.is_file() || meta.len() > MAX_BYTES as u64 {
            return None;
        }
        let mut bytes = Vec::with_capacity(usize::try_from(meta.len()).ok()?);
        let limit = MAX_BYTES as u64 + 1;
        File::open(&self.path)
            .ok()?
            .take(limit)
            .read_to_end(&mut bytes)
            .ok()?;
        (bytes.len() <= MAX_BYTES).then_some(bytes)
    }

    /// replaces the cache whole, or leaves the previous one. the caller
    /// serializes writes; the directory has no other writer.
    pub(super) fn write(&self, bytes: &[u8]) -> io::Result<()> {
        // an earlier writer may have crashed here.
        match fs::remove_file(&self.temporary) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
            _ => {}
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&self.temporary)?;
        let result = file
            .write_all(bytes)
            .and_then(|()| fs::rename(&self.temporary, &self.path));
        if result.is_err() {
            let _ = fs::remove_file(&self.temporary);
        }
        result
    }
}

pub(super) fn decode(bytes: &[u8], projection: u32) -> Option<Vec<Row<&[u8]>>> {
    let (body, sum) = bytes.split_at_checked(bytes.len().checked_sub(CHECKSUM_LEN)?)?;
    let mut input = Input(body);
    if input.take(MAGIC.len())? != MAGIC
        || u32::from_le_bytes(input.array()?) != FORMAT
        || u32::from_le_bytes(input.array()?) != projection
        || checksum(body).to_le_bytes() != sum
    {
        return None;
    }
    let mut rows = Vec::new();
    while !input.0.is_empty() {
        rows.push(Row {
            id: SessionId(input.array()?),
            key: FileKey {
                device: u64::from_le_bytes(input.array()?),
                inode: u64::from_le_bytes(input.array()?),
                size: u64::from_le_bytes(input.array()?),
                mtime_seconds: i64::from_le_bytes(input.array()?),
                mtime_nanoseconds: i64::from_le_bytes(input.array()?),
            },
            entry: match input.array()? {
                [HIDDEN] => None,
                [LISTABLE] => {
                    let len = u32::from_le_bytes(input.array()?);
                    Some(input.take(len as usize)?)
                }
                _ => return None,
            },
        });
    }
    Some(rows)
}

struct Input<'a>(&'a [u8]);

impl<'a> Input<'a> {
    fn take(&mut self, len: usize) -> Option<&'a [u8]> {
        let (head, tail) = self.0.split_at_checked(len)?;
        self.0 = tail;
        Some(head)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }
}

/// detects accidental damage only. it works on words because a large catalog
/// is hashed on every restart.
fn checksum(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325_u64 ^ bytes.len() as u64;
    for chunk in bytes.chunks(8) {
        let mut word = [0; 8];
        word[..chunk.len()].copy_from_slice(chunk);
        hash = (hash ^ u64::from_le_bytes(word))
            .wrapping_mul(0x0000_0100_0000_01b3)
            .rotate_left(29);
    }
    hash
}
