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
mod tests;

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
