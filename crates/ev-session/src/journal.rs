//! Locked append-only JSON journals and crash-tail recovery.
use crate::ErrorCode;
use crate::{Result, SessionError};
use bytes::Bytes;
use serde_json::Value;
use std::{
    fs::{File, OpenOptions},
    io::{Read, Seek, SeekFrom, Write},
    path::Path,
    sync::Arc,
};

pub const MAX_LOG_BYTES: u64 = 64 << 20;
pub const ENDING_HEADROOM: u64 = (1 << 20) + (256 << 10);

#[derive(Clone, Copy)]
pub(crate) enum AppendClass {
    Normal,
    Finalization,
}

impl AppendClass {
    fn limit(self) -> u64 {
        match self {
            Self::Normal => MAX_LOG_BYTES,
            Self::Finalization => MAX_LOG_BYTES + ENDING_HEADROOM,
        }
    }
}

#[must_use]
pub(crate) struct EncodedRecord<'event> {
    /// The encoded event stays borrowed, so it cannot change before the
    /// bytes are written.
    event: std::marker::PhantomData<&'event Value>,
    bytes: Bytes,
    class: AppendClass,
}
impl EncodedRecord<'_> {
    /// The line this record appends, newline included.
    pub fn line(&self) -> &Bytes {
        &self.bytes
    }
}

trait Storage: Write + Send {
    fn truncate(&mut self, size: u64) -> std::io::Result<()>;
    fn sync(&mut self) -> std::io::Result<()>;
    fn read_range(&self, start: u64, end: u64) -> std::io::Result<Vec<u8>>;
    fn unlock(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl Storage for File {
    fn truncate(&mut self, size: u64) -> std::io::Result<()> {
        self.set_len(size)?;
        self.seek(SeekFrom::Start(size))?;
        Ok(())
    }
    fn sync(&mut self) -> std::io::Result<()> {
        #[cfg(feature = "perf")]
        crate::perf::counters::record_sync();
        sync(self)
    }
    fn read_range(&self, start: u64, end: u64) -> std::io::Result<Vec<u8>> {
        use std::os::unix::fs::FileExt as _;
        let length = usize::try_from(end - start).map_err(std::io::Error::other)?;
        let mut bytes = vec![0; length];
        self.read_exact_at(&mut bytes, start)?;
        Ok(bytes)
    }
    fn unlock(&mut self) -> std::io::Result<()> {
        File::unlock(self)
    }
}

/// The storage of a detached journal: every operation fails.
struct Detached;
impl Write for Detached {
    fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
        Err(detached())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Err(detached())
    }
}
impl Storage for Detached {
    fn truncate(&mut self, _: u64) -> std::io::Result<()> {
        Err(detached())
    }
    fn sync(&mut self) -> std::io::Result<()> {
        Err(detached())
    }
    fn read_range(&self, _: u64, _: u64) -> std::io::Result<Vec<u8>> {
        Err(detached())
    }
}
fn detached() -> std::io::Error {
    std::io::Error::other("the session journal was closed when the session unloaded")
}

pub(crate) struct Journal {
    storage: Box<dyn Storage>,
    pub size: u64,
    /// Each record's journaled line, newline included, shared with the
    /// authority's retained messages and with subscribers. The lines of
    /// one load share its buffer.
    lines: Vec<Bytes>,
    /// The file offset where each record ends, so replay can copy the
    /// journaled bytes instead of cloning and encoding records again.
    ends: Vec<u64>,
    pending: Option<Bytes>,
    #[cfg(test)]
    fail_sync: bool,
}
impl Drop for Journal {
    fn drop(&mut self) {
        // release the shared open-file lock explicitly. A concurrently forked
        // child can still hold a descriptor until exec closes it.
        let _ = self.storage.unlock();
    }
}
impl Journal {
    pub fn create(path: &Path) -> Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).append(true).create_new(true);
        private_options(&mut options);
        let file = options.open(path)?;
        // a bare file name has an empty parent: the current directory.
        if let Some(parent) = path.parent() {
            let parent = if parent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                parent
            };
            #[cfg(feature = "perf")]
            crate::perf::counters::other_sync();
            sync(&File::open(parent)?)?;
        }
        file.try_lock().map_err(|e| {
            SessionError::new(
                ErrorCode::Conflict,
                format!("session journal already has a writer: {e}"),
            )
        })?;
        Ok(Self {
            storage: Box::new(file),
            size: 0,
            lines: Vec::new(),
            ends: Vec::new(),
            pending: None,
            #[cfg(test)]
            fail_sync: false,
        })
    }
    pub fn snapshot(path: &Path) -> Result<Vec<Value>> {
        let mut records = Vec::new();
        scan(&open_bounded(path)?, |event, _| {
            records.push(event);
            Ok(())
        })?;
        Ok(records)
    }
    /// The complete records of the journal at `path` after the first
    /// `after`, as their lines, and the cursor after them.
    #[cfg(test)]
    pub(crate) fn read_after(path: &Path, after: u64) -> Result<(Vec<u8>, u64)> {
        let (lines, next, _) = Self::read_records(&open_bounded(path)?, 0, 0, after)?;
        Ok((lines, next))
    }
    /// The records of a journal no session holds after the first `after`,
    /// read from byte `offset` of `file`, where record `base` ends, as
    /// their lines; the cursor after them; and the byte where they end.
    /// It stops at a line that is not the next record, as one still being
    /// written.
    pub(crate) fn read_records(
        file: &File,
        offset: u64,
        base: u64,
        after: u64,
    ) -> Result<(Vec<u8>, u64, u64)> {
        #[derive(serde::Deserialize)]
        struct Seq {
            seq: u64,
        }
        let mut bytes = Vec::new();
        let mut reader = file;
        reader.seek(std::io::SeekFrom::Start(offset))?;
        reader.read_to_end(&mut bytes)?;
        let mut start = 0;
        let mut count = base;
        while count < after {
            let Some(newline) = memchr::memchr(b'\n', &bytes[start..]) else {
                return Err(SessionError::new(
                    ErrorCode::Cursor,
                    "the session log is shorter than the client's; attach again",
                ));
            };
            start += newline + 1;
            count += 1;
        }
        let mut end = start;
        while let Some(newline) = memchr::memchr(b'\n', &bytes[end..]) {
            let line = &bytes[end..=end + newline];
            if serde_json::from_slice::<Seq>(line)
                .ok()
                .map(|line| line.seq)
                != Some(count + 1)
            {
                break;
            }
            end += newline + 1;
            count += 1;
        }
        bytes.truncate(end);
        bytes.drain(..start);
        Ok((bytes, count, offset + end as u64))
    }
    /// The journal at `path` opened to read, as no writer would.
    pub(crate) fn open_reader(path: &Path) -> Result<File> {
        open_bounded(path)
    }
    /// Pass each record of a journal and its line to `each` without
    /// retaining them.
    pub fn fold(path: &Path, each: impl FnMut(Value, Bytes) -> Result<()>) -> Result<()> {
        scan(&open_bounded(path)?, each).map(|_| ())
    }
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with(path, |_, _| Ok(()))
    }
    /// Open the journal, passing each record and its line to `each` in
    /// order; the journal keeps only the lines.
    pub fn open_with(
        path: &Path,
        mut each: impl FnMut(Value, &Bytes) -> Result<()>,
    ) -> Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).append(true);
        private_options(&mut options);
        let file = options.open(path)?;
        file.try_lock().map_err(|e| {
            SessionError::new(
                ErrorCode::Conflict,
                format!("session journal already has a writer: {e}"),
            )
        })?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() > MAX_LOG_BYTES + ENDING_HEADROOM {
            return Err(SessionError::invalid(
                "session journal must be a bounded regular file",
            ));
        }
        let mut lines = Vec::new();
        let (ends, size) = scan(&file, |event, line| {
            each(event, &line)?;
            lines.push(line);
            Ok(())
        })?;
        // truncating to the same length still updates mtime, which costs the
        // sync a metadata commit and changes the listing cache stamp.
        if size < metadata.len() {
            file.set_len(size)?;
        }
        // records a crashed writer completed but never synced become durable
        // before this owner acts on them.
        #[cfg(feature = "perf")]
        crate::perf::counters::other_sync();
        sync(&file)?;
        Ok(Self {
            storage: Box::new(file),
            size,
            lines,
            ends,
            pending: None,
            #[cfg(test)]
            fail_sync: false,
        })
    }
    pub fn encode_checked<'event>(
        &self,
        event: &'event Arc<Value>,
        class: AppendClass,
    ) -> Result<EncodedRecord<'event>> {
        let bytes = Bytes::from(encode(event)?);
        self.check_capacity(bytes.len(), class)?;
        Ok(EncodedRecord {
            event: std::marker::PhantomData,
            bytes,
            class,
        })
    }
    fn check_capacity(&self, length: usize, class: AppendClass) -> Result<()> {
        if self.size + length as u64 > class.limit() {
            return Err(SessionError::conflict(
                "the session log reached its size limit; start a new session",
            ));
        }
        Ok(())
    }
    fn check_pending(&self) -> Result<()> {
        if self.pending.is_some() {
            return Err(SessionError::unavailable(
                "session journal needs recovery before another write",
            ));
        }
        Ok(())
    }
    /// Write and sync `record`, then hand back the bytes written: one JSON
    /// line that subscribers can forward without encoding it again.
    pub fn append_encoded(&mut self, record: EncodedRecord<'_>) -> Result<Bytes> {
        self.check_pending()?;
        self.check_capacity(record.bytes.len(), record.class)?;
        self.commit(record.bytes)
    }
    pub fn append(&mut self, event: &Value, class: AppendClass) -> Result<()> {
        self.check_pending()?;
        let bytes = Bytes::from(encode(event)?);
        self.check_capacity(bytes.len(), class)?;
        self.commit(bytes).map(drop)
    }
    fn commit(&mut self, bytes: Bytes) -> Result<Bytes> {
        self.pending = Some(bytes);
        let written = self.write_pending()?;
        self.lines.push(written.clone());
        self.ends.push(self.size);
        Ok(written)
    }
    /// Write and sync the pending bytes; they leave `pending` only once
    /// durable.
    fn write_pending(&mut self) -> Result<Bytes> {
        let bytes = self.pending.as_ref().expect("pending record");
        self.storage.write_all(bytes)?;
        // every admitted command is durable before execution or publication.
        #[cfg(test)]
        if std::mem::take(&mut self.fail_sync) {
            return Err(std::io::Error::other("injected sync failure").into());
        }
        self.storage.sync()?;
        self.size += bytes.len() as u64;
        Ok(self.pending.take().expect("pending record"))
    }
    #[cfg(test)]
    pub fn fail_next_sync(&mut self) {
        self.fail_sync = true;
    }
    pub fn pending(&self) -> bool {
        self.pending.is_some()
    }
    /// Replace an uncertain write with the exact pending bytes; returns the
    /// record and the bytes now durable.
    pub fn retry(&mut self) -> Result<Option<(Arc<Value>, Bytes)>> {
        let Some(bytes) = self.pending.as_ref() else {
            return Ok(None);
        };
        let event = Arc::new(serde_json::from_slice::<Value>(bytes)?);
        self.storage.truncate(self.size)?;
        let written = self.write_pending()?;
        self.lines.push(written.clone());
        self.ends.push(self.size);
        Ok(Some((event, written)))
    }
    /// Each record's journaled line, newline included.
    pub fn lines(&self) -> &[Bytes] {
        &self.lines
    }
    pub fn len(&self) -> usize {
        self.lines.len()
    }
    /// The file offset where each record ends.
    pub(crate) fn ends(&self) -> &[u64] {
        &self.ends
    }
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
    /// The records from index `start` on, decoded when read. In a session
    /// journal, a record's sequence number is its index plus one.
    pub fn records(&self, start: usize) -> impl DoubleEndedIterator<Item = Value> + '_ {
        self.lines[start.min(self.lines.len())..]
            .iter()
            .map(|line| decode(line))
    }
    /// The records whose lines contain `needle`, decoded when read: a cheap
    /// superset test for a quoted record type, key, or id, as with
    /// [`Self::mentions`].
    pub fn mentioning<'a>(
        &'a self,
        needle: &'a str,
    ) -> impl DoubleEndedIterator<Item = Value> + 'a {
        let finder = memchr::memmem::Finder::new(needle.as_bytes());
        self.lines
            .iter()
            .filter(move |line| finder.find(line).is_some())
            .map(|line| decode(line))
    }
    /// The journaled lines of the records from index `after` on, byte for
    /// byte as they were written.
    pub fn replay_bytes(&self, after: usize) -> Result<Vec<u8>> {
        let start = after.checked_sub(1).map_or(0, |index| self.ends[index]);
        Ok(self.storage.read_range(start, self.size)?)
    }
    /// Release the writer lock and close the file, so another owner may
    /// open the journal; later writes and reads fail.
    pub fn detach(&mut self) {
        if let Err(error) = self.storage.unlock() {
            eprintln!("ev: releasing an unloaded session's journal lock: {error}");
        }
        self.storage = Box::new(Detached);
    }
    pub fn close(&mut self) -> Result<()> {
        let synced = self.storage.sync();
        let unlocked = self.storage.unlock();
        synced.and(unlocked).map_err(Into::into)
    }
    pub fn sync(&mut self) -> Result<()> {
        self.storage.sync().map_err(Into::into)
    }
}

/// A journaled line's record: it decoded once before it was kept.
pub(crate) fn decode(line: &[u8]) -> Value {
    serde_json::from_slice(line).expect("journaled records decode")
}

pub(crate) fn encode(event: &Value) -> Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(event)?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Make a journal's written bytes, or a directory's new entry, durable
/// across a crash of ev or of the operating system. On macOS this is a
/// plain fsync(2), as SQLite does by default: Rust's `sync_all` there asks
/// for `F_FULLFSYNC`, which also survives power loss but costs milliseconds per
/// record. Without it the drive may lose its last acknowledged writes when
/// power fails.
pub(crate) fn sync(file: &File) -> std::io::Result<()> {
    #[cfg(target_vendor = "apple")]
    {
        rustix::fs::fsync(file).map_err(Into::into)
    }
    #[cfg(not(target_vendor = "apple"))]
    {
        file.sync_all()
    }
}

fn open_bounded(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    private_options(&mut options);
    let file = options.open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() || metadata.len() > MAX_LOG_BYTES + ENDING_HEADROOM {
        return Err(SessionError::invalid(
            "session journal must be a bounded regular file",
        ));
    }
    Ok(file)
}

fn private_options(options: &mut OpenOptions) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
}

/// Decode each complete record in order and pass it with its line, which
/// shares one buffer with the others. A torn final record ends the scan;
/// damage before the end is an error.
fn scan(
    mut file: &File,
    mut each: impl FnMut(Value, Bytes) -> Result<()>,
) -> Result<(Vec<u64>, u64)> {
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let bytes = Bytes::from(bytes);
    let complete = memchr::memrchr(b'\n', &bytes).map_or(0, |last| last + 1);
    let mut ends = Vec::new();
    let mut start = 0;
    // one decoder over the whole lines keeps its scratch space from record to
    // record, and text checked once skips a UTF-8 check per string. A line it
    // cannot take as exactly one record goes to the line by line scan.
    if let Ok(text) = std::str::from_utf8(&bytes[..complete]) {
        let mut records = serde_json::Deserializer::from_str(text).into_iter::<Value>();
        while start < complete {
            let line_end = start
                + memchr::memchr(b'\n', &bytes[start..complete])
                    .expect("whole lines end in newlines")
                + 1;
            let Some(Ok(event)) = records.next() else {
                break;
            };
            let end = records.byte_offset();
            if end >= line_end
                || !bytes[end..line_end - 1]
                    .iter()
                    .all(|byte| matches!(byte, b' ' | b'\t' | b'\r'))
            {
                break;
            }
            each(event, bytes.slice(start..line_end))?;
            ends.push(line_end as u64);
            start = line_end;
        }
    }
    scan_lines(&bytes, start, ends, each)
}

/// [`scan`] from byte `start`, decoding each line on its own.
fn scan_lines(
    bytes: &Bytes,
    mut start: usize,
    mut ends: Vec<u64>,
    mut each: impl FnMut(Value, Bytes) -> Result<()>,
) -> Result<(Vec<u64>, u64)> {
    while let Some(newline) = memchr::memchr(b'\n', &bytes[start..]) {
        let end = start + newline + 1;
        match serde_json::from_slice(&bytes[start..end]) {
            Ok(event) => {
                each(event, bytes.slice(start..end))?;
                ends.push(end as u64);
                start = end;
            }
            // a damaged last record is torn, as one without its newline is.
            Err(_) if end == bytes.len() => break,
            Err(error) => {
                return Err(SessionError::invalid(format!(
                    "line {}: {error}",
                    ends.len() + 1
                )));
            }
        }
    }
    Ok((ends, start as u64))
}

#[cfg(all(test, feature = "perf"))]
mod perf;

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        io,
        sync::{Arc, Mutex},
    };
    #[derive(Default)]
    struct FaultFile {
        bytes: Arc<Mutex<Vec<u8>>>,
        fail_sync: bool,
        fail_write_after: Option<usize>,
    }
    impl Write for FaultFile {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let length = match self.fail_write_after {
                Some(0) => {
                    self.fail_write_after = None;
                    return Err(io::Error::other("injected write failure"));
                }
                Some(remaining) => {
                    let length = remaining.min(bytes.len());
                    self.fail_write_after = Some(remaining - length);
                    length
                }
                None => bytes.len(),
            };
            self.bytes
                .lock()
                .unwrap()
                .extend_from_slice(&bytes[..length]);
            Ok(length)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Storage for FaultFile {
        fn truncate(&mut self, size: u64) -> io::Result<()> {
            self.bytes
                .lock()
                .unwrap()
                .truncate(usize::try_from(size).expect("bounded fixture size"));
            Ok(())
        }
        fn sync(&mut self) -> io::Result<()> {
            if self.fail_sync {
                self.fail_sync = false;
                Err(io::Error::other("injected sync failure"))
            } else {
                Ok(())
            }
        }
        fn read_range(&self, start: u64, end: u64) -> io::Result<Vec<u8>> {
            let bytes = self.bytes.lock().unwrap();
            Ok(bytes[usize::try_from(start).unwrap()..usize::try_from(end).unwrap()].to_vec())
        }
    }
    fn memory_journal(size: u64, storage: FaultFile) -> Journal {
        Journal {
            storage: Box::new(storage),
            size,
            lines: Vec::new(),
            ends: Vec::new(),
            pending: None,
            fail_sync: false,
        }
    }
    #[test]
    fn finalization_can_spend_only_the_reserved_headroom() {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let event = Arc::new(serde_json::json!({"seq":1,"type":"close"}));
        let record_size = u64::try_from(serde_json::to_vec(&*event).unwrap().len()).unwrap() + 1;
        let mut journal = Journal {
            storage: Box::new(FaultFile {
                bytes: bytes.clone(),
                fail_sync: false,
                fail_write_after: None,
            }),
            size: MAX_LOG_BYTES - record_size,
            lines: Vec::new(),
            ends: Vec::new(),
            pending: None,
            fail_sync: false,
        };
        let encoded = journal.encode_checked(&event, AppendClass::Normal).unwrap();
        journal.append_encoded(encoded).unwrap();
        assert_eq!(journal.size, MAX_LOG_BYTES);
        let written = bytes.lock().unwrap().len();
        assert!(journal.encode_checked(&event, AppendClass::Normal).is_err());
        assert!(journal.append(&event, AppendClass::Normal).is_err());
        assert_eq!(bytes.lock().unwrap().len(), written);
        assert!(!journal.pending());
        let encoded = journal
            .encode_checked(&event, AppendClass::Finalization)
            .unwrap();
        journal.append_encoded(encoded).unwrap();
        assert_eq!(journal.size, MAX_LOG_BYTES + record_size);

        journal.size = MAX_LOG_BYTES + ENDING_HEADROOM - record_size;
        let encoded = journal
            .encode_checked(&event, AppendClass::Finalization)
            .unwrap();
        journal.append_encoded(encoded).unwrap();
        assert_eq!(journal.size, MAX_LOG_BYTES + ENDING_HEADROOM);
        let written = bytes.lock().unwrap().len();
        for class in [AppendClass::Normal, AppendClass::Finalization] {
            assert!(journal.encode_checked(&event, class).is_err());
            assert!(journal.append(&event, class).is_err());
        }
        assert_eq!(journal.size, MAX_LOG_BYTES + ENDING_HEADROOM);
        assert_eq!(bytes.lock().unwrap().len(), written);
        assert_eq!(journal.len(), 3);
        assert!(!journal.pending());
    }
    #[test]
    fn held_encoded_record_rechecks_current_capacity_without_writing() {
        let storage = FaultFile::default();
        let bytes = storage.bytes.clone();
        let event = Arc::new(serde_json::json!({"seq":1,"type":"close"}));
        let record_size = u64::try_from(encode(&event).unwrap().len()).unwrap();
        let mut journal = memory_journal(MAX_LOG_BYTES - record_size, storage);
        let encoded = journal.encode_checked(&event, AppendClass::Normal).unwrap();
        journal.append(&event, AppendClass::Normal).unwrap();
        let before = bytes.lock().unwrap().clone();
        let error = journal.append_encoded(encoded).unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert_eq!(journal.size, MAX_LOG_BYTES);
        assert_eq!(journal.len(), 1);
        assert_eq!(*bytes.lock().unwrap(), before);
        assert!(!journal.pending());
    }
    #[test]
    fn pending_record_precedes_capacity_checks_for_both_append_paths() {
        let storage = FaultFile::default();
        let bytes = storage.bytes.clone();
        let event = Arc::new(serde_json::json!({"seq":1,"type":"close"}));
        let record_size = u64::try_from(encode(&event).unwrap().len()).unwrap();
        let mut journal = memory_journal(MAX_LOG_BYTES - record_size, storage);
        let encoded = journal.encode_checked(&event, AppendClass::Normal).unwrap();
        journal.append(&event, AppendClass::Normal).unwrap();
        journal.fail_next_sync();
        assert!(journal.append(&event, AppendClass::Finalization).is_err());
        let pending = journal.pending.clone();
        let before = bytes.lock().unwrap().clone();
        drop(
            journal
                .encode_checked(&event, AppendClass::Finalization)
                .unwrap(),
        );
        let error = journal.append_encoded(encoded).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unavailable);
        let error = journal.append(&event, AppendClass::Normal).unwrap_err();
        assert_eq!(error.code, ErrorCode::Unavailable);
        assert_eq!(journal.pending, pending);
        assert_eq!(journal.size, MAX_LOG_BYTES);
        assert_eq!(journal.len(), 1);
        assert_eq!(*bytes.lock().unwrap(), before);
    }
    #[test]
    fn encoded_write_and_sync_failures_retry_exact_owned_bytes() {
        for storage in [
            FaultFile {
                fail_sync: true,
                ..FaultFile::default()
            },
            FaultFile {
                fail_write_after: Some(0),
                ..FaultFile::default()
            },
            FaultFile {
                fail_write_after: Some(7),
                ..FaultFile::default()
            },
        ] {
            let bytes = storage.bytes.clone();
            let mut journal = memory_journal(0, storage);
            let mut event = Arc::new(
                serde_json::json!({"seq":1,"type":"future","text":"original\nquoted \"value\""}),
            );
            let expected = Value::clone(&event);
            let encoded_bytes = encode(&event).unwrap();
            let encoded = journal.encode_checked(&event, AppendClass::Normal).unwrap();
            assert!(journal.append_encoded(encoded).is_err());
            assert_eq!(journal.size, 0);
            assert_eq!(journal.len(), 0);
            assert_eq!(journal.pending.as_ref().unwrap(), &encoded_bytes);
            Arc::make_mut(&mut event)["text"] = serde_json::json!("changed after failed write");
            let (retried, written) = journal.retry().unwrap().unwrap();
            assert_eq!(*retried, expected);
            // the retried bytes, not a new encoding of the changed value.
            assert_eq!(written, encoded_bytes);
            assert_eq!(*bytes.lock().unwrap(), encoded_bytes);
            assert_eq!(journal.len(), 1);
            assert_eq!(journal.records(0).next().unwrap(), expected);
            assert_eq!(journal.size, u64::try_from(encoded_bytes.len()).unwrap());
            assert!(!journal.pending());
        }
    }
    #[test]
    fn appended_lines_are_kept_as_written_and_decode_on_read() {
        let mut journal = memory_journal(0, FaultFile::default());
        let event = Arc::new(serde_json::json!({"seq":1,"text":"kept line".repeat(1024)}));
        let encoded = journal.encode_checked(&event, AppendClass::Normal).unwrap();
        let written = journal.append_encoded(encoded).unwrap();
        // subscribers get the retained line, not a copy.
        assert_eq!(journal.lines()[0].as_ptr(), written.as_ptr());
        assert_eq!(
            journal.records(0).collect::<Vec<_>>(),
            [Value::clone(&event)]
        );
        assert_eq!(journal.len(), 1);
    }
    #[test]
    fn uncertain_complete_write_is_replaced_before_retry() {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let mut journal = Journal {
            storage: Box::new(FaultFile {
                bytes: bytes.clone(),
                fail_sync: true,
                fail_write_after: None,
            }),
            size: 0,
            lines: Vec::new(),
            ends: Vec::new(),
            pending: None,
            #[cfg(test)]
            fail_sync: false,
        };
        let event =
            Arc::new(serde_json::json!({"seq":1,"type":"session","future":{"secret":"preserved"}}));
        assert!(journal.append(&event, AppendClass::Normal).is_err());
        assert_eq!(journal.len(), 0);
        assert!(journal.pending());
        assert!(journal.append(&event, AppendClass::Normal).is_err());
        let (retried, written) = journal.retry().unwrap().unwrap();
        assert_eq!(retried, event);
        assert_eq!(written, encode(&event).unwrap());
        assert_eq!(
            bytes
                .lock()
                .unwrap()
                .iter()
                .fold(0usize, |count, byte| count + usize::from(*byte == b'\n')),
            1
        );
        assert_eq!(journal.len(), 1);
    }
    #[test]
    fn torn_terminal_record_is_truncated_but_interior_damage_is_rejected() {
        let dir = std::env::temp_dir().join(format!(
            "ev-journal-test-{}-{}",
            std::process::id(),
            crate::new_id()
        ));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("log");
        std::fs::write(&path, b"{\"seq\":1}\n{\"seq\":2").unwrap();
        {
            let j = Journal::open(&path).unwrap();
            assert_eq!(j.len(), 1);
        }
        assert_eq!(std::fs::read(&path).unwrap(), b"{\"seq\":1}\n");
        std::fs::write(&path, b"{\"seq\":1}\ninvalid\n{\"seq\":3}\n").unwrap();
        assert!(Journal::open(&path).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn streamed_scan_matches_the_line_by_line_scan() {
        let cases: [&[u8]; 17] = [
            b"",
            b"{\"seq\":1}\n",
            b"{\"seq\":1}\n{\"seq\":2",
            b"{\"seq\":1}\n\n{\"seq\":3}\n",
            b"{\"seq\":1}\n\n",
            b"{\"seq\":1}\n  \n",
            b" {\"seq\":1} \r\n\t{\"seq\":2}\n",
            b"{\"seq\":1}{\"seq\":2}\n{\"seq\":3}\n",
            b"{\"seq\":\n1}\n{\"seq\":2}\n",
            b"{\"t\":\"a\\nb\\u00e9\\\"\"}\n{\"seq\":2}\ninvalid\n",
            b"{\"seq\":1}\ninvalid\n",
            b"{\"seq\":1}\ninvalid\n{\"seq\":3}\n",
            b"{\"seq\":1}\ninvalid\n{\"seq\":3",
            b"{\"t\":\"\xff\"}\n{\"seq\":2}\n",
            b"{\"seq\":1}\n{\"t\":\"\xc3\"}\n",
            b"1\n\"x\"\n[1,2]\nnull\n",
            b"{\"n\":123456789012345678901234567890,\"f\":1.5e300}\n",
        ];
        let path = std::env::temp_dir().join(format!("ev-journal-scan-{}", crate::new_id()));
        for bytes in cases {
            std::fs::write(&path, bytes).unwrap();
            let mut streamed = Vec::new();
            let scanned = scan(&File::open(&path).unwrap(), |event, _| {
                streamed.push(event);
                Ok(())
            })
            .map_err(|e| e.message);
            let mut lined = Vec::new();
            let expected = scan_lines(&Bytes::from_static(bytes), 0, Vec::new(), |event, _| {
                lined.push(event);
                Ok(())
            })
            .map_err(|e| e.message);
            let shown = String::from_utf8_lossy(bytes);
            assert_eq!(scanned, expected, "{shown:?}");
            assert_eq!(streamed, lined, "{shown:?}");
        }
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn opening_an_intact_journal_keeps_its_modification_time() {
        let path = std::env::temp_dir().join(format!("ev-journal-mtime-{}", crate::new_id()));
        std::fs::write(&path, b"{\"seq\":1}\n").unwrap();
        let past = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1 << 30);
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(past)
            .unwrap();
        drop(Journal::open(&path).unwrap());
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), past);
        std::fs::remove_file(path).unwrap();
    }
    #[test]
    fn writer_lock_excludes_another_session() {
        let path = std::env::temp_dir().join(format!("ev-journal-lock-{}", crate::new_id()));
        let j = Journal::create(&path).unwrap();
        assert!(Journal::open(&path).is_err());
        drop(j);
        assert!(Journal::open(&path).is_ok());
        std::fs::remove_file(path).unwrap();
    }
    #[cfg(unix)]
    #[test]
    fn symlink_journals_are_rejected() {
        let dir = std::env::temp_dir().join(format!("ev-journal-link-{}", crate::new_id()));
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("target"), b"{}").unwrap();
        std::os::unix::fs::symlink(dir.join("target"), dir.join("link")).unwrap();
        assert!(Journal::open(&dir.join("link")).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(all(test, unix))]
mod ownership_tests {
    use super::*;

    #[test]
    fn dropping_writer_releases_lock_even_with_an_inherited_descriptor() {
        let path = std::env::temp_dir().join(format!("ev-journal-inherited-{}", crate::new_id()));
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        file.try_lock().unwrap();
        // a duplicate models the open-file description inherited by a child
        // between fork and exec, before its close-on-exec descriptor closes.
        let inherited = file.try_clone().unwrap();
        let journal = Journal {
            storage: Box::new(file),
            size: 0,
            lines: Vec::new(),
            ends: Vec::new(),
            pending: None,
            #[cfg(test)]
            fail_sync: false,
        };
        assert!(Journal::open(&path).is_err());
        drop(journal);
        let reopened = Journal::open(&path);
        drop(inherited);
        assert!(
            reopened.is_ok(),
            "writer retained lock through inherited descriptor: {:?}",
            reopened.err()
        );
        std::fs::remove_file(path).unwrap();
    }
}
