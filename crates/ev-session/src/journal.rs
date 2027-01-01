//! Locked append-only JSON journals and crash-tail recovery.
use crate::ErrorCode;
use crate::{Result, SessionError};
use bytes::Bytes;
use ev_protocol::authority::Any;
use serde_json::Value;
use std::{
    fs::{self, File, Metadata, OpenOptions, TryLockError},
    io::{Read, Seek, SeekFrom, Write},
    os::unix::fs::MetadataExt as _,
    path::Path,
    sync::Arc,
    sync::atomic::{AtomicU64, Ordering::Relaxed},
    time::Duration,
};

pub(crate) const MAX_LOG_BYTES: u64 = 64 << 20;
// assistants rotate at idle. leave room for work already admitted at that boundary.
pub(super) const ASSISTANT_BYTES: u64 = 128 << 20;
pub(crate) const ENDING_HEADROOM: u64 = (1 << 20) + (256 << 10);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AppendClass {
    Normal,
    Finalization,
    /// Server-authored settlement of existing work, safe to replay on archive.
    ArchiveReplayableFinalization,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PendingWrite {
    records: RecordBatch,
    class: AppendClass,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum RecordBatch {
    One([Bytes; 1]),
    Group(Vec<Bytes>),
}

impl RecordBatch {
    fn as_slice(&self) -> &[Bytes] {
        match self {
            Self::One(line) => line,
            Self::Group(lines) => lines,
        }
    }

    fn into_vec(self) -> Vec<Bytes> {
        match self {
            Self::One(line) => Vec::from(line),
            Self::Group(lines) => lines,
        }
    }
}

impl AppendClass {
    fn limit(self) -> u64 {
        match self {
            Self::Normal => MAX_LOG_BYTES,
            Self::Finalization | Self::ArchiveReplayableFinalization => {
                MAX_LOG_BYTES + ENDING_HEADROOM
            }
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
    pub(crate) fn line(&self) -> &Bytes {
        &self.bytes
    }
}

trait Storage: Write + Send {
    fn truncate(&mut self, size: u64) -> std::io::Result<()>;
    fn metadata(&self) -> Option<std::fs::Metadata> {
        None
    }
    /// Make the written bytes durable, returning how long that took.
    fn sync(&mut self) -> std::io::Result<Duration>;
    fn unlock(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
impl Storage for File {
    fn metadata(&self) -> Option<std::fs::Metadata> {
        File::metadata(self).ok()
    }
    fn truncate(&mut self, size: u64) -> std::io::Result<()> {
        self.set_len(size)?;
        self.seek(SeekFrom::Start(size))?;
        Ok(())
    }
    fn sync(&mut self) -> std::io::Result<Duration> {
        #[cfg(feature = "perf")]
        crate::perf::counters::record_sync();
        #[cfg(test)]
        RECORD_SYNCS.with(|syncs| syncs.set(syncs.get() + 1));
        sync(self)
    }
    fn unlock(&mut self) -> std::io::Result<()> {
        File::unlock(self)
    }
}

#[cfg(test)]
thread_local! {
    /// Syncs of written journal records on this thread.
    pub(crate) static RECORD_SYNCS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static FAIL_CREATE_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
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
    fn sync(&mut self) -> std::io::Result<Duration> {
        Err(detached())
    }
}
fn detached() -> std::io::Error {
    std::io::Error::other("the session journal was closed when the session unloaded")
}

/// Just a record's sequence number, decoded without the rest of it.
#[derive(serde::Deserialize)]
struct Seq {
    seq: u64,
}

#[cfg(test)]
thread_local! {
    /// The lines this thread's journal reads decoded to find a record.
    pub(crate) static DECODED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Whether `line` is a whole record numbered `seq`.
fn is_record(line: &[u8], seq: u64) -> bool {
    #[cfg(test)]
    DECODED.with(|decoded| decoded.set(decoded.get() + 1));
    serde_json::from_slice::<Seq>(line).is_ok_and(|record| record.seq == seq)
}

#[cfg(any(test, feature = "test-support"))]
#[derive(Clone, Copy)]
enum SyncFailure {
    Any,
    Kind(&'static str),
}

pub(crate) struct Journal {
    storage: Box<dyn Storage>,
    pub(crate) file: (u64, u64),
    pub(crate) lineage: String,
    pub(crate) size: u64,
    /// Each record's journaled line, newline included, shared with the
    /// authority's retained messages and with subscribers. The lines of
    /// one load share its buffer.
    lines: Vec<Bytes>,
    assistant: std::sync::OnceLock<bool>,
    /// The file offset where each record ends, so viewers of the unloaded
    /// journal can read on from a record.
    ends: Vec<u64>,
    /// The records of an uncertain write, one or a group, in order.
    pending: Option<PendingWrite>,
    /// The longest sync of written records, in nanoseconds, shared so the
    /// timing route reads it without the session's lock.
    worst_sync: Arc<AtomicU64>,
    #[cfg(any(test, feature = "test-support"))]
    fail_sync: Option<SyncFailure>,
    #[cfg(feature = "test-support")]
    before_sync: Option<Box<dyn FnOnce() + Send>>,
    /// Write only this many bytes of the next write, then fail.
    #[cfg(test)]
    fail_write_after: Option<usize>,
    /// Successful syncs of written records.
    #[cfg(test)]
    pub(crate) syncs: usize,
    /// A lower size limit, as if the log were nearly full.
    #[cfg(test)]
    pub(crate) limit: Option<u64>,
}
impl Drop for Journal {
    fn drop(&mut self) {
        // release the shared open-file lock explicitly. A concurrently forked
        // child can still hold a descriptor until exec closes it.
        let _ = self.storage.unlock();
    }
}
impl Journal {
    /// A journal over `storage`, `size` bytes long, holding `lines` that
    /// end at `ends`, with no write pending.
    fn from_parts(storage: Box<dyn Storage>, size: u64, lines: Vec<Bytes>, ends: Vec<u64>) -> Self {
        Self {
            storage,
            file: (0, 0),
            lineage: crate::new_id(),
            size,
            assistant: std::sync::OnceLock::new(),
            lines,
            ends,
            pending: None,
            worst_sync: Arc::default(),
            #[cfg(any(test, feature = "test-support"))]
            fail_sync: None,
            #[cfg(feature = "test-support")]
            before_sync: None,
            #[cfg(test)]
            fail_write_after: None,
            #[cfg(test)]
            syncs: 0,
            #[cfg(test)]
            limit: None,
        }
    }
    pub(crate) fn create(path: &Path) -> Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).append(true).create_new(true);
        private_options(&mut options);
        let file = options.open(path)?;
        let locked = lock_writer(&file);
        let journal = Self::from_parts(Box::new(file), 0, Vec::new(), Vec::new());
        if let Err(error) = locked {
            // a competing writer owns the journal now.
            if error.code == ErrorCode::Conflict {
                return Err(error);
            }
            return Err(journal.abort_create(path, error));
        }
        Self::sync_parent(path).map_err(|error| journal.abort_create(path, error))?;
        Ok(journal)
    }

    fn sync_parent(path: &Path) -> Result<()> {
        // a bare file name has an empty parent: the current directory.
        if let Some(parent) = path.parent() {
            let parent = if parent.as_os_str().is_empty() {
                Path::new(".")
            } else {
                parent
            };
            #[cfg(feature = "perf")]
            crate::perf::counters::other_sync();
            #[cfg(test)]
            if FAIL_CREATE_SYNC.take() {
                return Err(std::io::Error::from_raw_os_error(libc::EIO).into());
            }
            sync(&File::open(parent)?)?;
        }
        Ok(())
    }

    /// The caller still reserves the ID and holds the original descriptor.
    pub(crate) fn abort_create(&self, path: &Path, mut error: SessionError) -> SessionError {
        let removed = self
            .metadata()
            .ok_or_else(|| std::io::Error::other("cannot identify the new journal"))
            .and_then(|owned| remove_same(path, &owned));
        if let Err(cleanup) = removed {
            use std::fmt::Write as _;
            let _ = write!(
                error.message,
                " (could not remove {}: {cleanup})",
                path.display()
            );
        }
        error
    }

    /// Recheck an empty startup candidate under the same lock as a live writer.
    pub(crate) fn recover_empty(path: &Path, seen: &Metadata) -> Result<()> {
        let file = match open_passive(path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            result => result?,
        };
        match file.try_lock() {
            Err(TryLockError::WouldBlock) => return Ok(()),
            Err(TryLockError::Error(error)) => return Err(error.into()),
            Ok(()) => {}
        }
        let removed = file.metadata().and_then(|current| {
            if current.len() == 0 && (current.dev(), current.ino()) == (seen.dev(), seen.ino()) {
                remove_same(path, &current)?;
            }
            Ok(())
        });
        let _ = file.unlock();
        Ok(removed?)
    }
    #[cfg(test)]
    pub(crate) fn snapshot(path: &Path) -> Result<Vec<Value>> {
        let mut records = Vec::new();
        Self::fold(path, |text, _| {
            records.push(serde_json::from_str(text)?);
            Ok(())
        })?;
        Ok(records)
    }
    /// The complete records of the journal at `path` after the first
    /// `after`, as their lines, and the cursor after them.
    #[cfg(test)]
    pub(crate) fn read_after(path: &Path, after: u64) -> Result<(Vec<u8>, u64)> {
        let (file, metadata) = open_bounded_with_metadata(path)?;
        let (lines, next, _) =
            Self::read_records(&file, 0, metadata.len(), 0, after, 0, |_, _| {})?;
        Ok((lines, next))
    }
    /// The records of a journal no session holds after the first `after`,
    /// read from byte `offset` of `file` up to byte `limit`, where record
    /// `base` ends, as
    /// their lines; the cursor after them; and the byte where they end.
    /// `limit` is at most the length that was checked when `file` was
    /// opened: it is the size of the buffer, and another process can make
    /// the file longer at any time.
    /// It stops at a line that is not the next record, as one still being
    /// written; the first `checked` records an earlier read already found
    /// whole are only counted, and any other record it passes is checked
    /// too, so each end it reports is a whole record's. `ended` hears of
    /// each record it passes: how many records end there, and the byte
    /// where it ends.
    pub(crate) fn read_records(
        file: &File,
        offset: u64,
        limit: u64,
        base: u64,
        after: u64,
        checked: u64,
        mut ended: impl FnMut(u64, u64),
    ) -> Result<(Vec<u8>, u64, u64)> {
        // a bounded reader gives no size hint: without this the buffer
        // grows to a long journal's size by doubling.
        let unread = limit.saturating_sub(offset);
        let mut bytes = reserved(usize::try_from(unread).unwrap_or(usize::MAX))?;
        let mut reader = file;
        reader.seek(std::io::SeekFrom::Start(offset))?;
        reader.take(unread).read_to_end(&mut bytes)?;
        let mut start = 0;
        let mut count = base;
        let shorter = || {
            SessionError::new(
                ErrorCode::Cursor,
                "the session log is shorter than the client's; attach again",
            )
        };
        while count < after {
            let newline = memchr::memchr(b'\n', &bytes[start..]).ok_or_else(shorter)?;
            // marked ends are trusted as whole records: a cursor past an
            // unchecked line must not mark it so.
            if count >= checked && !is_record(&bytes[start..=start + newline], count + 1) {
                return Err(shorter());
            }
            start += newline + 1;
            count += 1;
            ended(count, offset + start as u64);
        }
        let mut end = start;
        while let Some(newline) = memchr::memchr(b'\n', &bytes[end..]) {
            // decoding is most of a read's cost: a known record is counted.
            let line = &bytes[end..=end + newline];
            if count >= checked && !is_record(line, count + 1) {
                break;
            }
            end += newline + 1;
            count += 1;
            ended(count, offset + end as u64);
        }
        if end - start < bytes.capacity() {
            // a viewer may hold these for long: not with the records
            // before its cursor.
            let mut lines = reserved(end - start)?;
            lines.extend_from_slice(&bytes[start..end]);
            bytes = lines;
        }
        Ok((bytes, count, offset + end as u64))
    }
    /// The journal at `path` opened to read, as no writer would.
    pub(crate) fn open_reader(path: &Path) -> Result<File> {
        open_bounded(path)
    }
    /// The validated metadata of the file a journal reader would open.
    pub(crate) fn reader_metadata(path: &Path) -> Result<std::fs::Metadata> {
        open_bounded_with_metadata(path).map(|(_, metadata)| metadata)
    }
    /// Pass each record of a journal, as its line's text checked to be one
    /// JSON value, and its line to `each` without retaining them.
    pub(crate) fn fold(path: &Path, each: impl FnMut(&str, Bytes) -> Result<()>) -> Result<()> {
        scan_text(&open_bounded(path)?, each).map(|_| ())
    }
    /// Unlike a reader displaying a valid prefix, proof of absence must
    /// reject any bytes the scan could not account for. No tail is repaired.
    pub(crate) fn fold_complete(
        path: &Path,
        each: impl FnMut(&str, Bytes) -> Result<()>,
    ) -> Result<()> {
        let file = open_bounded(path)?;
        let size = file.metadata()?.len();
        let (_, end) = scan_text(&file, each)?;
        if end != size || file.metadata()?.len() != size {
            return Err(SessionError::conflict(
                "journal changed or has an incomplete tail",
            ));
        }
        Ok(())
    }

    pub(crate) fn open(path: &Path) -> Result<Self> {
        Self::open_with_lines(path, |_, _| Ok(()), || {})
    }
    /// Lock and open the journal, passing each record to `each` in order as
    /// its line's text, checked to be one JSON value but not decoded, and
    /// its line; the journal keeps only the lines.
    pub(crate) fn open_with_lines(
        path: &Path,
        each: impl FnMut(&str, &Bytes) -> Result<()>,
        on_trim: impl FnOnce(),
    ) -> Result<Self> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).append(true);
        private_options(&mut options);
        let file = options.open(path)?;
        lock_writer(&file)?;
        match file
            .metadata()
            .map_err(SessionError::from)
            .and_then(|metadata| {
                Self::load(&file, &metadata, each, on_trim)
                    .map(|(size, lines, ends)| (metadata, size, lines, ends))
            }) {
            Ok((metadata, size, lines, ends)) => {
                let mut journal = Self::from_parts(Box::new(file), size, lines, ends);
                journal.file = (metadata.dev(), metadata.ino());
                Ok(journal)
            }
            Err(error) => {
                // closing alone keeps the lock while a child forked meanwhile
                // holds the open file, until it execs.
                let _ = file.unlock();
                Err(error)
            }
        }
    }
    /// Scan a locked journal, truncate its torn tail, and make it durable,
    /// returning its size, lines, and record ends.
    fn load(
        file: &File,
        metadata: &std::fs::Metadata,
        mut each: impl FnMut(&str, &Bytes) -> Result<()>,
        on_trim: impl FnOnce(),
    ) -> Result<(u64, Vec<Bytes>, Vec<u64>)> {
        check_bounded(file, metadata)?;
        let mut lines = Vec::new();
        let (ends, size) = scan_text(file, |text, line| {
            each(text, &line)?;
            lines.push(line);
            Ok(())
        })?;
        // truncating to the same length still updates mtime, which costs the
        // sync a metadata commit and changes the listing cache stamp.
        if size < metadata.len() {
            file.set_len(size)?;
            on_trim();
        }
        // records a crashed writer completed but never synced become durable
        // before this owner acts on them.
        #[cfg(feature = "perf")]
        crate::perf::counters::other_sync();
        sync(file)?;
        Ok((size, lines, ends))
    }
    pub(crate) fn encode_checked<'event>(
        &self,
        event: &'event Arc<Value>,
        class: AppendClass,
    ) -> Result<EncodedRecord<'event>> {
        let bytes = encode(event)?;
        self.check_capacity(bytes.len(), class)?;
        Ok(EncodedRecord {
            event: std::marker::PhantomData,
            bytes,
            class,
        })
    }
    fn check_capacity(&self, length: usize, class: AppendClass) -> Result<()> {
        self.check_capacity_after(0, length, class)
    }
    /// Whether a record of `length` bytes fits after `before` bytes not
    /// yet written, as the next record of a group.
    pub(crate) fn check_capacity_after(
        &self,
        before: u64,
        length: usize,
        class: AppendClass,
    ) -> Result<()> {
        let end = self
            .size
            .saturating_add(before)
            .saturating_add(length as u64);
        let mut limit = class.limit();
        if end > limit
            && length as u64 <= MAX_LOG_BYTES
            && let Some(first) = self.lines.first()
            && *self.assistant.get_or_init(|| assistant_header(&first[..]))
        {
            limit += ASSISTANT_BYTES - MAX_LOG_BYTES;
        }
        #[cfg(test)]
        let limit = self.limit.map_or(limit, |lower| lower.min(limit));
        if end > limit {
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
    pub(crate) fn append_encoded(&mut self, record: EncodedRecord<'_>) -> Result<Bytes> {
        self.check_pending()?;
        self.check_capacity(record.bytes.len(), record.class)?;
        let RecordBatch::One([line]) =
            self.commit(RecordBatch::One([record.bytes]), record.class)?
        else {
            unreachable!("single-record commit")
        };
        Ok(line)
    }
    /// Write `lines`, records [`encode`] encoded that one step admits
    /// together, with one write and one sync, then hand them back. Each
    /// must fit after the ones before it. A failure leaves the whole group
    /// pending, so [`Self::retry`] writes it again as a unit.
    pub(crate) fn append_lines(
        &mut self,
        lines: Vec<Bytes>,
        class: AppendClass,
    ) -> Result<Vec<Bytes>> {
        self.check_pending()?;
        let mut before = 0;
        for line in &lines {
            self.check_capacity_after(before, line.len(), class)?;
            before += line.len() as u64;
        }
        self.commit(RecordBatch::Group(lines), class)
            .map(RecordBatch::into_vec)
    }
    pub(crate) fn append(&mut self, event: &Value, class: AppendClass) -> Result<()> {
        self.check_pending()?;
        let bytes = encode(event)?;
        self.check_capacity(bytes.len(), class)?;
        self.commit(RecordBatch::One([bytes]), class).map(drop)
    }
    fn commit(&mut self, records: RecordBatch, class: AppendClass) -> Result<RecordBatch> {
        self.pending = Some(PendingWrite { records, class });
        self.write_pending()
    }
    /// Write and sync the pending records, then keep them; they leave
    /// `pending` only once durable.
    fn write_pending(&mut self) -> Result<RecordBatch> {
        let records = self
            .pending
            .as_ref()
            .expect("pending record")
            .records
            .as_slice();
        #[cfg(test)]
        if let Some(length) = self.fail_write_after.take() {
            let bytes = records.concat();
            self.storage.write_all(&bytes[..length.min(bytes.len())])?;
            return Err(std::io::Error::other("injected write failure").into());
        }
        let journal = crate::timing::enter(crate::timing::Regime::Journal);
        write_lines(self.storage.as_mut(), records)?;
        // every admitted command is durable before execution or publication.
        #[cfg(any(test, feature = "test-support"))]
        if self.fail_sync.is_some_and(|failure| match failure {
            SyncFailure::Any => true,
            SyncFailure::Kind(kind) => records.iter().any(|line| decode(line)["type"] == kind),
        }) {
            self.fail_sync = None;
            return Err(std::io::Error::other("injected sync failure").into());
        }
        #[cfg(feature = "test-support")]
        if let Some(before_sync) = self.before_sync.take() {
            before_sync();
        }
        let took = self.storage.sync()?;
        drop(journal);
        let ns = u64::try_from(took.as_nanos()).unwrap_or(u64::MAX);
        self.worst_sync.fetch_max(ns, Relaxed);
        #[cfg(test)]
        {
            self.syncs += 1;
        }
        let records = self.pending.take().expect("pending record").records;
        for line in records.as_slice() {
            self.size += line.len() as u64;
            self.lines.push(line.clone());
            self.ends.push(self.size);
        }
        Ok(records)
    }
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn fail_next_sync(&mut self) {
        self.fail_sync = Some(SyncFailure::Any);
    }
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn fail_sync_for(&mut self, kind: &'static str) {
        self.fail_sync = Some(SyncFailure::Kind(kind));
    }
    #[cfg(feature = "test-support")]
    pub(crate) fn before_next_sync(&mut self, before_sync: impl FnOnce() + Send + 'static) {
        self.before_sync = Some(Box::new(before_sync));
    }
    /// Write only the first `length` bytes of the next write, then fail.
    #[cfg(test)]
    pub(crate) fn fail_next_write_after(&mut self, length: usize) {
        self.fail_write_after = Some(length);
    }
    pub(crate) fn pending(&self) -> bool {
        self.pending.is_some()
    }
    pub(crate) fn pending_first(&self) -> Option<Value> {
        self.pending
            .as_ref()?
            .records
            .as_slice()
            .first()
            .map(|line| decode(line))
    }
    /// Inspect the batch length without decoding its records.
    pub(crate) fn pending_records(&self) -> impl ExactSizeIterator<Item = Value> + '_ {
        self.pending
            .as_ref()
            .map_or(&[][..], |pending| pending.records.as_slice())
            .iter()
            .map(|line| decode(line))
    }
    pub(crate) fn pending_class(&self) -> Option<AppendClass> {
        self.pending.as_ref().map(|pending| pending.class)
    }
    /// The longest sync of written records so far, in nanoseconds.
    pub(crate) fn worst_sync(&self) -> Arc<AtomicU64> {
        self.worst_sync.clone()
    }
    /// Replace an uncertain write with the exact pending bytes, one record
    /// or a whole group; returns each record now durable with its line, in
    /// order, and none when nothing was pending.
    pub(crate) fn retry(
        &mut self,
    ) -> Result<impl ExactSizeIterator<Item = (Arc<Value>, Bytes)> + use<>> {
        let Some(pending) = &self.pending else {
            return Ok(Vec::new().into_iter().zip(Vec::new()));
        };
        let events = pending
            .records
            .as_slice()
            .iter()
            .map(|line| Ok(Arc::new(serde_json::from_slice::<Value>(line)?)))
            .collect::<Result<Vec<_>>>()?;
        self.storage.truncate(self.size)?;
        self.lineage = crate::new_id();
        let lines = self.write_pending()?;
        Ok(events.into_iter().zip(lines.into_vec()))
    }
    /// Each record's journaled line, newline included.
    pub(crate) fn lines(&self) -> &[Bytes] {
        &self.lines
    }
    pub(crate) fn len(&self) -> usize {
        self.lines.len()
    }
    /// The file offset where each record ends.
    pub(crate) fn ends(&self) -> &[u64] {
        &self.ends
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
    /// The records from index `start` on, decoded when read. In a session
    /// journal, a record's sequence number is its index plus one.
    pub(crate) fn records(&self, start: usize) -> impl DoubleEndedIterator<Item = Value> + '_ {
        self.lines[start.min(self.lines.len())..]
            .iter()
            .map(|line| decode(line))
    }
    /// The line of the record numbered `seq`.
    pub(crate) fn line(&self, seq: u64) -> Option<&Bytes> {
        self.lines.get(usize::try_from(seq.checked_sub(1)?).ok()?)
    }
    /// The record numbered `seq`.
    pub(crate) fn record(&self, seq: u64) -> Option<Value> {
        self.line(seq).map(|line| decode(line))
    }
    /// The lines after the last `turn.start`, or all without one. Only lines
    /// that hold the quoted type are decoded, as in `mentioning`: no writer
    /// escapes a letter or a dot, whatever its key order and spaces.
    fn turn_lines(&self) -> &[Bytes] {
        let finder = memchr::memmem::Finder::new(b"\"turn.start\"");
        let start = self
            .lines
            .iter()
            .rposition(|line| finder.find(line).is_some() && decode(line)["type"] == "turn.start");
        &self.lines[start.map_or(0, |index| index + 1)..]
    }
    /// The last turn's records after its start, newest first, decoded when
    /// read.
    pub(crate) fn turn_records(&self) -> impl Iterator<Item = Value> + '_ {
        self.turn_lines().iter().rev().map(|line| decode(line))
    }
    /// Those of `turn_records` whose lines contain `needle`.
    pub(crate) fn turn_mentioning<'a>(
        &'a self,
        needle: &'a str,
    ) -> impl Iterator<Item = Value> + 'a {
        let finder = memchr::memmem::Finder::new(needle.as_bytes());
        self.turn_lines()
            .iter()
            .rev()
            .filter(move |line| finder.find(line).is_some())
            .map(|line| decode(line))
    }
    /// The records whose lines contain `needle`, decoded when read: a cheap
    /// superset test for a quoted record type, key, or id.
    pub(crate) fn mentioning<'a>(
        &'a self,
        needle: &'a str,
    ) -> impl DoubleEndedIterator<Item = Value> + 'a {
        let finder = memchr::memmem::Finder::new(needle.as_bytes());
        self.lines
            .iter()
            .filter(move |line| finder.find(line).is_some())
            .map(|line| decode(line))
    }
    pub(crate) fn metadata(&self) -> Option<std::fs::Metadata> {
        self.storage.metadata()
    }
    /// Release the writer lock and close the file, so another owner may
    /// open the journal; later writes and reads fail.
    pub(crate) fn detach(&mut self) {
        if let Err(error) = self.storage.unlock() {
            eprintln!("ev: releasing an unloaded session's journal lock: {error}");
        }
        self.storage = Box::new(Detached);
    }
    pub(crate) fn close(&mut self) -> Result<()> {
        let synced = self.storage.sync();
        let unlocked = self.storage.unlock();
        synced.and(unlocked).map_err(Into::into)
    }
}

/// Write `lines` in order with as few system calls as the storage takes:
/// one for a group of lines, unless the storage writes part of it.
fn write_lines(storage: &mut dyn Storage, lines: &[Bytes]) -> std::io::Result<()> {
    use std::io::IoSlice;

    // most appends are one record: written whole, with no slice list
    if let [line] = lines {
        return storage.write_all(line);
    }
    // opening and finalization commonly write only a few records together.
    let mut inline = [IoSlice::new(&[]); 4];
    let mut heap;
    let mut slices = if lines.len() <= inline.len() {
        let slots = &mut inline[..lines.len()];
        for (slot, line) in slots.iter_mut().zip(lines) {
            *slot = IoSlice::new(line);
        }
        slots
    } else {
        heap = lines
            .iter()
            .map(|line| IoSlice::new(line))
            .collect::<Vec<_>>();
        heap.as_mut_slice()
    };
    std::io::IoSlice::advance_slices(&mut slices, 0);
    while !slices.is_empty() {
        match storage.write_vectored(slices) {
            Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
            Ok(written) => std::io::IoSlice::advance_slices(&mut slices, written),
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// A journaled line's record: it decoded once before it was kept.
pub(crate) fn decode(line: &[u8]) -> Value {
    serde_json::from_slice(line).expect("journaled records decode")
}

/// `event` as one JSON line, in an allocation of exactly its length: a
/// loaded session keeps every line, and a vector grown while encoding
/// would keep up to twice the line and reallocate along the way.
///
/// Every journal line comes from here. Readers search lines for a quoted type,
/// key or id before they decode any, so printable text other than a quote or
/// a backslash must be written as it is, never as an escape.
pub(crate) fn encode(event: &(impl serde::Serialize + ?Sized)) -> Result<Bytes> {
    thread_local! {
        static SCRATCH: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    /// Scratch space kept between records; a larger record's is freed.
    const KEEP: usize = 64 << 10;
    SCRATCH.with_borrow_mut(|scratch| {
        scratch.clear();
        serde_json::to_writer(&mut *scratch, event)?;
        scratch.push(b'\n');
        let line = Bytes::copy_from_slice(scratch);
        if scratch.capacity() > KEEP {
            *scratch = Vec::new();
        }
        Ok(line)
    })
}

/// Make a journal's written bytes, or a directory's new entry, durable
/// across a crash of ev or of the operating system. On macOS this is a
/// plain fsync(2), as SQLite does by default: Rust's `sync_all` there asks
/// for `F_FULLFSYNC`, which also survives power loss but costs milliseconds per
/// record. Without it the drive may lose its last acknowledged writes when
/// power fails.
pub(crate) fn sync(file: &File) -> std::io::Result<Duration> {
    let start = std::time::Instant::now();
    #[cfg(target_vendor = "apple")]
    let synced = rustix::fs::fsync(file).map_err(Into::into);
    #[cfg(not(target_vendor = "apple"))]
    let synced = file.sync_all();
    let took = start.elapsed();
    crate::timing::SYNC.record(took);
    synced.map(|()| took)
}

/// An empty buffer for `len` bytes, or an error when there is no room.
fn reserved(len: usize) -> std::io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len)?;
    Ok(bytes)
}

pub(super) fn open_bounded(path: &Path) -> Result<File> {
    open_bounded_with_metadata(path).map(|(file, _)| file)
}

pub(super) fn open_bounded_with_metadata(path: &Path) -> Result<(File, std::fs::Metadata)> {
    let file = open_passive(path)?;
    let metadata = file.metadata()?;
    check_bounded(&file, &metadata)?;
    Ok((file, metadata))
}

pub(super) fn open_passive(path: &Path) -> std::io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    private_options(&mut options);
    options.open(path)
}

fn assistant_header(input: impl Read) -> bool {
    use std::io::{BufRead as _, BufReader};
    // skip instructions and skills even when the header exceeds the
    // small discovery probe. only a valid first record gets extra space.
    #[derive(serde::Deserialize)]
    struct Header {
        seq: u64,
        #[serde(rename = "type")]
        kind: String,
        session: Description,
    }
    #[derive(serde::Deserialize)]
    struct Description {
        assistant: ev_protocol::Assistant,
    }
    let mut line = Vec::new();
    BufReader::new(input.take(MAX_LOG_BYTES))
        .read_until(b'\n', &mut line)
        .is_ok()
        && line.last() == Some(&b'\n')
        && serde_json::from_slice::<Header>(&line).is_ok_and(|event| {
            event.seq == 1 && event.kind == "session" && event.session.assistant.chapter > 0
        })
}

/// use the same bounded header probe on the writer and every cold read.
pub(super) fn check_bounded(mut file: &File, metadata: &std::fs::Metadata) -> Result<()> {
    if metadata.is_file() && metadata.len() <= MAX_LOG_BYTES + ENDING_HEADROOM {
        return Ok(());
    }
    if metadata.is_file() && metadata.len() <= ASSISTANT_BYTES + ENDING_HEADROOM {
        let assistant = assistant_header(file);
        file.rewind()?;
        if assistant {
            return Ok(());
        }
    }
    Err(SessionError::invalid(
        "session journal must be a bounded regular file",
    ))
}

/// Take `file`'s exclusive lock, held by the journal's one writer.
fn lock_writer(file: &File) -> Result<()> {
    file.try_lock().map_err(|e| match e {
        TryLockError::WouldBlock => SessionError::conflict("session journal already has a writer"),
        TryLockError::Error(error) => error.into(),
    })
}

fn remove_same(path: &Path, owned: &Metadata) -> std::io::Result<()> {
    let current = match fs::symlink_metadata(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    if (current.dev(), current.ino()) != (owned.dev(), owned.ino()) {
        return Err(std::io::Error::other("journal was replaced"));
    }
    fs::remove_file(path)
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

/// Check that each complete record is one JSON value, as `Value` decodes it,
/// and pass its text and its line, which shares one buffer with the others.
/// A torn final record ends the scan; damage before the end is an error. A
/// line it cannot take as exactly one value goes to the line by line scan,
/// so damage, torn tails and holes read as they do there.
fn scan_text(
    mut file: &File,
    each: impl FnMut(&str, Bytes) -> Result<()>,
) -> Result<(Vec<u64>, u64)> {
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    scan_captured(bytes, each)
}

pub(super) fn scan_captured(
    bytes: impl Into<Bytes>,
    mut each: impl FnMut(&str, Bytes) -> Result<()>,
) -> Result<(Vec<u64>, u64)> {
    let bytes = bytes.into();
    let complete = memchr::memrchr(b'\n', &bytes).map_or(0, |last| last + 1);
    let mut ends = Vec::new();
    let mut start = 0;
    // one checker over the whole lines keeps its scratch space from record to
    // record, and the text is checked as UTF-8 once.
    if let Ok(text) = std::str::from_utf8(&bytes[..complete]) {
        let mut records = serde_json::Deserializer::from_str(text).into_iter::<Any>();
        while start < complete {
            let line_end = line_end(&bytes[..complete], start);
            if !matches!(records.next(), Some(Ok(Any)))
                || !alone(&bytes, records.byte_offset(), line_end)
            {
                break;
            }
            each(&text[start..line_end], bytes.slice(start..line_end))?;
            ends.push(line_end as u64);
            start = line_end;
        }
    }
    // only the line by line scan's failure path reads the sequence number
    // of the record before `start`, so decode it only when bytes remain.
    let last = if start < bytes.len() {
        previous_seq(&bytes, &ends)
    } else {
        None
    };
    scan_lines(&bytes, start, ends, last, |_, line| {
        let text = std::str::from_utf8(&line).expect("a line that decodes as JSON is UTF-8");
        each(text, line.clone())
    })
}

/// Where the line from `start` in `bytes`, which end in a newline, ends,
/// newline included.
fn line_end(bytes: &[u8], start: usize) -> usize {
    start + memchr::memchr(b'\n', &bytes[start..]).expect("whole lines end in newlines") + 1
}

/// Whether a record that ends at `end` is alone on its line, which ends
/// at `line_end`: only blanks follow it.
fn alone(bytes: &[u8], end: usize, line_end: usize) -> bool {
    end < line_end
        && bytes[end..line_end - 1]
            .iter()
            .all(|byte| matches!(byte, b' ' | b'\t' | b'\r'))
}

/// The sequence number of the last record of `bytes` that ends at
/// `ends`, decoded as `scan_lines` reads it.
fn previous_seq(bytes: &[u8], ends: &[u64]) -> Option<u64> {
    let offset = |end: u64| usize::try_from(end).expect("ends lie in the buffer");
    let (&end, before) = ends.split_last()?;
    let start = before.last().map_or(0, |&start| offset(start));
    let record: Value = serde_json::from_slice(&bytes[start..offset(end)]).ok()?;
    record.get("seq").and_then(Value::as_u64)
}

/// The scan from byte `start`, decoding each line on its own; `last` is
/// the sequence number of the record before it, when it has one.
fn scan_lines(
    bytes: &Bytes,
    mut start: usize,
    mut ends: Vec<u64>,
    mut last: Option<u64>,
    mut each: impl FnMut(Value, Bytes) -> Result<()>,
) -> Result<(Vec<u64>, u64)> {
    while let Some(newline) = memchr::memchr(b'\n', &bytes[start..]) {
        let end = start + newline + 1;
        match serde_json::from_slice::<Value>(&bytes[start..end]) {
            Ok(event) => {
                last = event.get("seq").and_then(Value::as_u64);
                each(event, bytes.slice(start..end))?;
                ends.push(end as u64);
                start = end;
            }
            // a line and its newline are written together, so a whole last
            // line is torn only when a lost page left NUL bytes in it.
            Err(_) if end == bytes.len() && memchr::memchr(0, &bytes[start..end]).is_some() => {
                break;
            }
            Err(_) if unsynced_hole(bytes, start, end, last) => break,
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

/// Whether the damaged line `start..end` begins a tail that no sync made
/// durable: an operating system crash can keep a later page of an unsynced
/// write and lose an earlier one, which then reads as NUL bytes. A sync
/// makes every earlier write durable, so a hole lies only in bytes written
/// after the last sync, which nothing published. The line holds a NUL, which
/// encoding never writes, and every later whole line is damaged the same way
/// or is a record that continues the sequence after `last`, the sequence
/// number of the record before the hole. Anything else is damage.
fn unsynced_hole(bytes: &[u8], start: usize, end: usize, last: Option<u64>) -> bool {
    let Some(last) = last else {
        return false;
    };
    if memchr::memchr(0, &bytes[start..end]).is_none() {
        return false;
    }
    // the hole holds part of the record after `last` at least.
    let mut next = last + 2;
    let mut contiguous = false;
    let mut start = end;
    while let Some(newline) = memchr::memchr(b'\n', &bytes[start..]) {
        let line = &bytes[start..=start + newline];
        start += newline + 1;
        if memchr::memchr(0, line).is_some() {
            contiguous = false;
            continue;
        }
        let Ok(Seq { seq }) = serde_json::from_slice(line) else {
            return false;
        };
        if seq < next || (contiguous && seq != next) {
            return false;
        }
        next = seq + 1;
        contiguous = true;
    }
    true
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
        interrupt_next_write: bool,
        short_next_write: Option<usize>,
        /// Each write and sync asked of the storage, in order.
        calls: Arc<Mutex<Vec<&'static str>>>,
    }
    impl Write for FaultFile {
        fn write_vectored(&mut self, slices: &[io::IoSlice<'_>]) -> io::Result<usize> {
            // one call, as a file's writev is.
            self.write(
                &slices
                    .iter()
                    .flat_map(|slice| slice.iter().copied())
                    .collect::<Vec<u8>>(),
            )
        }
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.calls.lock().unwrap().push("write");
            if std::mem::take(&mut self.interrupt_next_write) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let bytes = match self.short_next_write.take() {
                Some(limit) => &bytes[..limit.min(bytes.len())],
                None => bytes,
            };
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
        fn sync(&mut self) -> io::Result<Duration> {
            self.calls.lock().unwrap().push("sync");
            if self.fail_sync {
                self.fail_sync = false;
                Err(io::Error::other("injected sync failure"))
            } else {
                Ok(Duration::ZERO)
            }
        }
    }
    fn memory_journal(size: u64, storage: FaultFile) -> Journal {
        Journal::from_parts(Box::new(storage), size, Vec::new(), Vec::new())
    }
    #[test]
    fn finalization_can_spend_only_the_reserved_headroom() {
        let bytes = Arc::new(Mutex::new(Vec::new()));
        let event = Arc::new(serde_json::json!({"seq":1,"type":"close"}));
        let record_size = u64::try_from(serde_json::to_vec(&*event).unwrap().len()).unwrap() + 1;
        let mut journal = memory_journal(
            MAX_LOG_BYTES - record_size,
            FaultFile {
                bytes: bytes.clone(),
                ..FaultFile::default()
            },
        );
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
    fn a_turns_records_follow_its_start_newest_first() {
        let mut journal = memory_journal(0, FaultFile::default());
        let mut append = |kind: &str, text: &str| {
            let event = serde_json::json!({"seq":journal.len() + 1,"type":kind,"text":text});
            journal.append(&event, AppendClass::Normal).unwrap();
        };
        append("session", "");
        append("turn.start", "");
        append("message", "a message that quotes \"turn.start\"");
        append("turn.start", "");
        append("message", "turn.start");
        append("goal", "");
        let seqs = |records: Vec<Value>| -> Vec<_> {
            records
                .iter()
                .filter_map(|record| record["seq"].as_u64())
                .collect()
        };
        assert_eq!(seqs(journal.turn_records().collect()), [6, 5]);
        assert_eq!(seqs(journal.turn_mentioning("\"message\"").collect()), [5]);
        assert_eq!(journal.record(6).unwrap()["type"], "goal");
        assert!(journal.record(0).is_none() && journal.record(7).is_none());
    }
    #[test]
    fn encoding_escapes_no_text_that_readers_search_for() {
        let printable: String = (' '..='~').filter(|c| !matches!(c, '"' | '\\')).collect();
        let text = format!("{printable} \u{e9}\u{754c}\u{2028}\u{7f}");
        let line = encode(&serde_json::json!({&text: &text})).unwrap();
        assert_eq!(line, format!("{{\"{text}\":\"{text}\"}}\n"));
    }
    #[test]
    fn a_reopened_journal_finds_its_last_turn() {
        let path = std::env::temp_dir().join(format!("ev-journal-turn-{}", crate::new_id()));
        let header = r#"{"seq":1,"type":"session"}"#;
        let quoting = r#"{"seq":2,"turn.start":{"type":"turn.start"},"type":"status"}"#;
        // spaces and key order that ev does not write.
        let start = r#"{ "type" : "turn.start", "seq" : 3 }"#;
        let message = r#"{"message":{"text":"\"turn.start\""},"seq":4,"type":"message"}"#;
        for (lines, expected) in [
            (&[header, quoting][..], &[2, 1][..]),
            (&[header, quoting, start], &[]),
            (&[header, quoting, start, message], &[4]),
            (&[header, start, quoting, start, message], &[4]),
        ] {
            std::fs::write(&path, lines.join("\n") + "\n").unwrap();
            let journal = Journal::open(&path).unwrap();
            let seqs: Vec<_> = journal
                .turn_records()
                .map(|record| record["seq"].as_u64().unwrap())
                .collect();
            assert_eq!(seqs, expected, "{lines:?}");
        }
        std::fs::remove_file(path).unwrap();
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
            assert_eq!(
                journal.pending.as_ref().unwrap().records.as_slice(),
                std::slice::from_ref(&encoded_bytes)
            );
            Arc::make_mut(&mut event)["text"] = serde_json::json!("changed after failed write");
            let mut repaired = journal.retry().unwrap();
            assert_eq!(repaired.len(), 1);
            let (retried, written) = repaired.next().unwrap();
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
    fn group(seqs: std::ops::RangeInclusive<u64>) -> Vec<Bytes> {
        seqs.map(|seq| {
            encode(&serde_json::json!({"seq":seq,"type":"future","text":"line\nbreak"})).unwrap()
        })
        .collect()
    }
    #[test]
    fn a_group_continues_after_interruption_and_a_short_write() {
        // exercise both inline and heap-backed write descriptors.
        for count in [4, 5] {
            let lines = group(1..=count);
            let storage = FaultFile {
                interrupt_next_write: true,
                // stop inside the second line, not at a descriptor boundary.
                short_next_write: Some(lines[0].len() + 1),
                ..FaultFile::default()
            };
            let (bytes, calls) = (storage.bytes.clone(), storage.calls.clone());
            let mut journal = memory_journal(0, storage);
            let written = journal
                .append_lines(lines.clone(), AppendClass::Normal)
                .unwrap();
            assert_eq!(written, lines);
            assert_eq!(journal.lines(), lines);
            assert_eq!(*bytes.lock().unwrap(), lines.concat());
            assert_eq!(*calls.lock().unwrap(), ["write", "write", "write", "sync"]);
            assert!(!journal.pending());
        }
    }

    #[test]
    fn a_group_is_one_write_and_one_sync_and_retries_as_a_unit() {
        let lines = group(2..=4);
        let whole: Vec<u8> = lines.concat();
        let events: Vec<Value> = lines.iter().map(|line| decode(line)).collect();
        // a write torn inside the group's second record, a write that fails
        // before any byte, and a failed sync after the whole group.
        for (fail_write_after, fail_sync) in [
            (Some(lines[0].len() + 9), false),
            (Some(0), false),
            (None, true),
        ] {
            let storage = FaultFile::default();
            let (bytes, calls) = (storage.bytes.clone(), storage.calls.clone());
            let mut journal = memory_journal(0, storage);
            journal
                .append(
                    &serde_json::json!({"seq":1,"type":"before"}),
                    AppendClass::Normal,
                )
                .unwrap();
            let prefix = bytes.lock().unwrap().clone();
            calls.lock().unwrap().clear();
            journal
                .append_lines(lines.clone(), AppendClass::Normal)
                .unwrap();
            assert_eq!(*calls.lock().unwrap(), ["write", "sync"]);
            assert_eq!(journal.len(), 4);
            assert_eq!(journal.lines()[1..].concat(), whole);
            assert_eq!(journal.lines()[3], lines[2]);
            assert_eq!(
                journal.ends()[1..],
                [
                    prefix.len() as u64 + lines[0].len() as u64,
                    prefix.len() as u64 + (lines[0].len() + lines[1].len()) as u64,
                    (prefix.len() + whole.len()) as u64,
                ]
            );

            // the next group fails: none of it counts until all of it is durable.
            let durable = bytes.lock().unwrap().clone();
            let next = group(5..=7);
            journal.storage = Box::new(FaultFile {
                bytes: bytes.clone(),
                fail_sync,
                fail_write_after,
                calls: calls.clone(),
                ..FaultFile::default()
            });
            assert!(
                journal
                    .append_lines(next.clone(), AppendClass::Normal)
                    .is_err()
            );
            assert_eq!(journal.len(), 4);
            assert_eq!(journal.size, durable.len() as u64);
            assert_eq!(journal.pending.as_ref().unwrap().records.as_slice(), next);
            // another append waits for the repair.
            assert_eq!(
                journal
                    .append_lines(group(5..=5), AppendClass::Normal)
                    .unwrap_err()
                    .code,
                ErrorCode::Unavailable
            );
            let (retried, lines): (Vec<_>, Vec<_>) = journal
                .retry()
                .unwrap()
                .map(|(event, line)| (Arc::unwrap_or_clone(event), line))
                .unzip();
            assert_eq!(
                retried,
                next.iter().map(|line| decode(line)).collect::<Vec<_>>()
            );
            assert_eq!(lines, next);
            let mut expected = durable.clone();
            expected.extend_from_slice(&next.concat());
            assert_eq!(*bytes.lock().unwrap(), expected);
            assert_eq!(journal.len(), 7);
            assert_eq!(journal.records(1).take(3).collect::<Vec<_>>(), events);
            assert!(!journal.pending());
        }
    }
    #[test]
    fn a_group_checks_capacity_in_order_and_writes_nothing_past_it() {
        let storage = FaultFile::default();
        let bytes = storage.bytes.clone();
        let lines = group(1..=3);
        let mut journal = memory_journal(
            MAX_LOG_BYTES - (lines[0].len() + lines[1].len()) as u64,
            storage,
        );
        let error = journal
            .append_lines(lines.clone(), AppendClass::Normal)
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Conflict);
        assert!(bytes.lock().unwrap().is_empty());
        assert_eq!(journal.len(), 0);
        assert!(!journal.pending());
        journal
            .append_lines(lines, AppendClass::Finalization)
            .unwrap();
        assert_eq!(journal.len(), 3);
    }
    #[test]
    fn a_crash_inside_a_group_reopens_at_its_last_whole_record() {
        let dir = std::env::temp_dir().join(format!("ev-journal-group-{}", crate::new_id()));
        std::fs::create_dir(&dir).unwrap();
        let lines = group(2..=4);
        let first = encode(&serde_json::json!({"seq":1,"type":"before"})).unwrap();
        let whole = [&first[..], &lines.concat()].concat();
        let cut =
            |n: usize| (first.len() + lines[..n].iter().map(Bytes::len).sum::<usize>()) as u64;
        // what a crash between the group's write and its sync can leave: no
        // byte of it, a cut inside a record or between records, or all of it.
        for (size, kept) in [
            (cut(0), 1),
            (cut(1) - 1, 1),
            (cut(1), 2),
            (cut(2) + 5, 3),
            (cut(3) - 1, 3),
            (cut(3), 4),
        ] {
            let path = dir.join(format!("{size}.jsonl"));
            let mut journal = Journal::create(&path).unwrap();
            journal
                .append(&decode(&first), AppendClass::Normal)
                .unwrap();
            journal
                .append_lines(lines.clone(), AppendClass::Normal)
                .unwrap();
            drop(journal);
            File::options()
                .write(true)
                .open(&path)
                .unwrap()
                .set_len(size)
                .unwrap();
            let reopened = Journal::open(&path).unwrap();
            assert_eq!(reopened.len(), kept, "cut at {size}");
            assert_eq!(reopened.size, cut(kept - 1), "cut at {size}");
            assert_eq!(
                std::fs::read(&path).unwrap(),
                whole[..usize::try_from(reopened.size).unwrap()]
            );
            // the records kept are the group's first ones, in order.
            for (n, record) in reopened.records(0).enumerate() {
                assert_eq!(record["seq"], n as u64 + 1);
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
    /// Storage whose syncs take the given times, the last one first; a
    /// none, or a sync after them, fails.
    struct Timed(Vec<Option<Duration>>);
    impl Write for Timed {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            Ok(bytes.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    impl Storage for Timed {
        fn truncate(&mut self, _: u64) -> io::Result<()> {
            Ok(())
        }
        fn sync(&mut self) -> io::Result<Duration> {
            self.0
                .pop()
                .flatten()
                .ok_or_else(|| io::Error::other("injected sync failure"))
        }
    }
    #[test]
    fn the_worst_sync_is_the_longest_sync_of_written_records() {
        let ms = Duration::from_millis;
        let storage = Timed(vec![
            Some(ms(9)),
            None,
            Some(ms(2)),
            Some(ms(7)),
            Some(ms(3)),
        ]);
        let mut journal = Journal::from_parts(Box::new(storage), 0, Vec::new(), Vec::new());
        let worst = journal.worst_sync();
        assert_eq!(worst.load(Relaxed), 0);
        let event = Arc::new(serde_json::json!({"seq":1}));
        journal.append(&event, AppendClass::Normal).unwrap();
        assert_eq!(worst.load(Relaxed), 3_000_000);
        journal.append(&event, AppendClass::Normal).unwrap();
        journal.append(&event, AppendClass::Normal).unwrap();
        assert_eq!(worst.load(Relaxed), 7_000_000);
        // a failed sync is no sync of a written record; its retry is.
        assert!(journal.append(&event, AppendClass::Normal).is_err());
        assert_eq!(worst.load(Relaxed), 7_000_000);
        assert_eq!(journal.retry().unwrap().len(), 1);
        assert_eq!(worst.load(Relaxed), 9_000_000);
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
        let mut journal = memory_journal(
            0,
            FaultFile {
                bytes: bytes.clone(),
                fail_sync: true,
                ..FaultFile::default()
            },
        );
        let event =
            Arc::new(serde_json::json!({"seq":1,"type":"session","future":{"secret":"preserved"}}));
        assert!(journal.append(&event, AppendClass::Normal).is_err());
        assert_eq!(journal.len(), 0);
        assert!(journal.pending());
        assert!(journal.append(&event, AppendClass::Normal).is_err());
        let mut repaired = journal.retry().unwrap();
        assert_eq!(repaired.len(), 1);
        let (retried, written) = repaired.next().unwrap();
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
        // one write puts a line and its newline down together, so a whole
        // last line that does not decode is damage, not a torn write.
        for damaged in [&b"{\"seq\":1}\n{\"seq\":2,]\n"[..], b"invalid\n"] {
            std::fs::write(&path, damaged).unwrap();
            let error = Journal::open(&path).err().expect("damage is an error");
            assert_eq!(error.code, ErrorCode::Invalid);
            assert_eq!(std::fs::read(&path).unwrap(), damaged);
        }
        // a lost page reads as NUL bytes, even in the first record.
        std::fs::write(&path, b"{\"seq\":1\0\0\n").unwrap();
        assert_eq!(Journal::open(&path).unwrap().len(), 0);
        assert_eq!(std::fs::read(&path).unwrap(), b"");
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn a_nul_hole_in_unsynced_bytes_is_a_torn_tail_but_other_damage_is_not() {
        let dir = std::env::temp_dir().join(format!("ev-journal-hole-{}", crate::new_id()));
        std::fs::create_dir(&dir).unwrap();
        let record =
            |seq: u64| format!("{}\n", serde_json::json!({"seq":seq,"text":"x".repeat(40)}));
        // a page lost inside record 3: NULs over its middle, its end kept.
        let mut hole = record(3).into_bytes();
        hole[5..30].fill(0);
        let hole = String::from_utf8(hole).unwrap();
        let nuls = |n: usize| format!("{}\n", "\0".repeat(n));
        let base = format!("{}{}", record(1), record(2));
        let cases = [
            // the hole, then the group's later records.
            (format!("{base}{hole}{}{}", record(4), record(5)), Some(2)),
            // a hole over a newline: the next record is further on.
            (format!("{base}{hole}{}", record(5)), Some(2)),
            // holes with records between them, and a torn last record.
            (
                format!("{base}{hole}{}{}{}", record(4), nuls(9), &record(7)[..9]),
                Some(2),
            ),
            (format!("{base}{}", nuls(30)), Some(2)),
            (format!("{base}{hole}"), Some(2)),
            // a gap, a repeat, or a line that is not a record is damage.
            (format!("{base}{hole}{}{}", record(4), record(6)), None),
            (format!("{base}{hole}{}", record(2)), None),
            (format!("{base}{hole}hello\n{}", record(5)), None),
            (format!("{base}{hole}{{\"x\":1}}\n"), None),
            // damage without a NUL stays an error, as does a hole after
            // records without sequence numbers.
            (format!("{base}invalid\n{}", record(4)), None),
            (format!("{{\"t\":1}}\n{hole}{}", record(4)), None),
        ];
        for (n, (journal, kept)) in cases.into_iter().enumerate() {
            let path = dir.join(format!("{n}.jsonl"));
            std::fs::write(&path, &journal).unwrap();
            // a viewer of an unloaded journal stops where a load truncates.
            let read = Journal::read_after(&path, 0).map(|(_, next)| next);
            match (Journal::open(&path), kept) {
                (Ok(journal), Some(kept)) => {
                    assert_eq!(journal.len(), kept, "case {n}");
                    assert_eq!(std::fs::read(&path).unwrap(), base.as_bytes(), "case {n}");
                    assert_eq!(read.unwrap(), kept as u64, "case {n}");
                }
                (Err(error), None) => assert_eq!(error.code, ErrorCode::Invalid, "case {n}"),
                (got, want) => panic!("case {n}: {:?} for {want:?}", got.map(|j| j.len())),
            }
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn a_read_holds_only_its_records_and_fails_without_room_for_them() {
        let dir = std::env::temp_dir().join(format!("ev-read-room-{}", crate::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("journal.jsonl");
        let records = "{\"seq\":1}\n{\"seq\":2}\n{\"seq\":3}\n";
        std::fs::write(&path, format!("{records}{{\"seq\":")).unwrap();
        let (file, metadata) = open_bounded_with_metadata(&path).unwrap();
        let read = |limit, after| Journal::read_records(&file, 0, limit, 0, after, 0, |_, _| {});
        for after in 0..=3 {
            let (lines, next, _) = read(metadata.len(), after).unwrap();
            let skipped = 10 * usize::try_from(after).unwrap();
            assert_eq!(lines, &records.as_bytes()[skipped..]);
            assert_eq!((lines.capacity(), next), (lines.len(), 3));
        }
        // no allocator has room for this: an error, not an abort.
        assert_eq!(read(u64::MAX, 0).unwrap_err().code, ErrorCode::Unavailable);
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn a_cursor_past_a_line_no_read_checked_does_not_mark_it() {
        let dir = std::env::temp_dir().join(format!("ev-read-records-{}", crate::new_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("journal.jsonl");
        std::fs::write(&path, "{\"seq\":1}\n{\"seq\":2}\nhello\n{\"seq\":4}\n").unwrap();
        let (file, metadata) = open_bounded_with_metadata(&path).unwrap();
        let read = |after, checked| {
            let mut ends = Vec::new();
            let read =
                Journal::read_records(&file, 0, metadata.len(), 0, after, checked, |records, _| {
                    ends.push(records);
                });
            (
                read.map(|(_, next, _)| next).map_err(|error| error.code),
                ends,
            )
        };
        // reading from the start stops at the line that is not a record.
        assert_eq!(read(0, 0), (Ok(2), vec![1, 2]));
        // a cursor beyond it is not taken on trust, so nothing past it is
        // reported as a record's end.
        assert_eq!(read(4, 2), (Err(ErrorCode::Cursor), vec![1, 2]));
        assert_eq!(read(3, 0), (Err(ErrorCode::Cursor), vec![1, 2]));
        // records already checked are counted as they are.
        assert_eq!(read(2, 2), (Ok(2), vec![1, 2]));
        std::fs::remove_dir_all(dir).unwrap();
    }
    #[test]
    fn streamed_scans_match_the_line_by_line_scan() {
        let deep =
            |depth: usize| format!("{}{}\n", "[".repeat(depth), "]".repeat(depth)).into_bytes();
        let mut cases: Vec<Vec<u8>> = [
            &b""[..],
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
            b"{\"seq\":1}\n{\"seq\":2}\n\0\0\n{\"seq\":4}\n",
            b"{\"seq\":1}\n\0\0\n{\"seq\":2}\n",
            // what only a Value refuses: lone surrogates, private tokens.
            b"{\"seq\":1}\n{\"t\":\"\\ud800\"}\n{\"seq\":3}\n",
            b"{\"seq\":1}\n{\"\\udc00\":1}\n",
            b"{\"seq\":1,\"t\":\"\\ud83d\\ude00\"}\n",
            b"{\"seq\":1}\n{\"$serde_json::private::Number\":\"x\"}\n",
            b"{\"seq\":1}\n{\"$serde_json::private::Number\":\"2\"}\n{\"seq\":3}\n",
            b"{\"seq\":1}\n{\"a\":{\"$serde_json::private::RawValue\":\"[1\"}}\n",
            b"{\"seq\":1}\n{\"a\":{\"$serde_json::private::RawValue\":\"[1]\"}}\n",
            b"{\"seq\":1,\"seq\":2}\n{\"seq\":3}\n",
            // a hole after records whose sequence numbers a Value reads its
            // own way: repeated, private, or not numbers.
            b"{\"seq\":1,\"seq\":2}\n\0\0\n{\"seq\":4}\n",
            b"{\"seq\":{\"$serde_json::private::Number\":\"1\"}}\n\0\0\n{\"seq\":3}\n",
            b"{\"seq\":\"1\"}\n\0\0\n{\"seq\":3}\n",
            b"{\"seq\":1}\n{\"seq\":2}\n{\"seq\":3\0\0",
            b"{\"seq\":1}\n{\"seq\":2\0\0\n",
        ]
        .map(<[u8]>::to_vec)
        .into();
        for depth in [127, 128, 129] {
            let mut journal = b"{\"seq\":1}\n".to_vec();
            journal.extend(deep(depth));
            journal.extend_from_slice(b"{\"seq\":3}\n");
            cases.push(journal);
        }
        let path = std::env::temp_dir().join(format!("ev-journal-scan-{}", crate::new_id()));
        for bytes in cases {
            std::fs::write(&path, &bytes).unwrap();
            let mut texts = Vec::new();
            let checked = scan_text(&File::open(&path).unwrap(), |text, line| {
                assert_eq!(text.as_bytes(), &line[..]);
                texts.push(line);
                Ok(())
            })
            .map_err(|e| e.message);
            let mut lined = Vec::new();
            let expected = scan_lines(
                &Bytes::from(bytes.clone()),
                0,
                Vec::new(),
                None,
                |event, line| {
                    lined.push((event, line));
                    Ok(())
                },
            )
            .map_err(|e| e.message);
            let shown = String::from_utf8_lossy(&bytes);
            assert_eq!(checked, expected, "{shown:?}");
            let kept: Vec<_> = lined.into_iter().map(|(_, line)| line).collect();
            assert_eq!(texts, kept, "{shown:?}");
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
        let journal = Journal::from_parts(Box::new(file), 0, Vec::new(), Vec::new());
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

    // the child runs only read and _exit, which are async-signal-safe.
    #[allow(unsafe_code)]
    #[test]
    fn a_failed_open_releases_lock_while_a_forked_child_holds_it() {
        use std::os::fd::AsRawFd;
        let path = std::env::temp_dir().join(format!("ev-journal-forked-{}", crate::new_id()));
        std::fs::write(&path, b"{\"seq\":1}\n").unwrap();
        let (wait, mut release) = std::io::pipe().unwrap();
        let go = wait.as_raw_fd();
        let mut child = 0;
        // fork while the journal is open and locked, as a concurrent spawn
        // does; the child keeps the descriptor until it execs or exits.
        let opened = Journal::open_with_lines(
            &path,
            |_, _| {
                child = unsafe { libc::fork() };
                assert!(child >= 0);
                if child == 0 {
                    let mut byte = 0u8;
                    unsafe {
                        libc::read(go, (&raw mut byte).cast(), 1);
                        libc::_exit(0);
                    }
                }
                Err(SessionError::invalid("refused"))
            },
            || {},
        );
        assert_eq!(opened.err().map(|e| e.code), Some(ErrorCode::Invalid));
        let reopened = Journal::open(&path).map(|journal| journal.len());
        release.write_all(b"x").unwrap();
        assert_eq!(
            unsafe { libc::waitpid(child, std::ptr::null_mut(), 0) },
            child
        );
        assert_eq!(reopened.map_err(|e| e.message).unwrap(), 1);
        std::fs::remove_file(path).unwrap();
    }
}
