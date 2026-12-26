//! the session catalog: which sessions exist, and what each looks like.
//!
//! journals and loaded sessions are the only authorities. the catalog reads
//! them passively and keeps one record per journal: the last published row,
//! what it was read from, and the last in-process change reported for it. the
//! directory index, row cache and sharing state are all that one map.
//!
//! a row is served without I/O only while no hook has fired since it was
//! observed and its journal was checked in the last minute. everything else
//! goes through a per-session flight, so concurrent readers share one fold.
//!
//! one counter, [`State::tick`], orders everything. it moves with every change
//! to the records, and a look at a session notes it before asking any port. two
//! rules follow, and nothing else decides between concurrent readers:
//!
//! - a row is kept only over the slot its look began with; otherwise the reader
//!   looks again. so every row handed out is the one its equal successors share.
//! - a session is dropped only if nothing found it after the look that missed it
//!   began. if the two overlap, neither is known to be newer: the row stays, but
//!   is not trusted until a later look settles whether its journal exists.
//!
//! no port is called while a catalog lock is held. hooks queue notices
//! without waiting for state readers and do no I/O. the read operations may
//! block on I/O, on another reader's flight and on the loaded source, so they
//! must not run under session locks. [`Catalog::kept`] and
//! [`Catalog::listing_generation`] are exempt: they never wait for a port.

use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

mod cache;
#[cfg(test)]
mod tests;

/// folds running at once, across every caller of one catalog.
pub const FOLD_WORKERS: usize = 8;
/// how long another process's append may stay unseen.
const RECHECK: Duration = Duration::from_secs(60);
/// a directory timestamp this close to its scan may hide a later change.
const DIRECTORY_SETTLE: Duration = Duration::from_secs(2);

/// the cache's name in its directory. public so that benchmarks can delete it.
pub const CACHE_FILE_NAME: &str = ".session-catalog-v1";

// ---------------------------------------------------------------- values

/// 32 lowercase hex characters. byte order equals string order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionId([u8; 16]);

impl SessionId {
    pub fn parse(text: &str) -> Option<Self> {
        fn nibble(byte: u8) -> Option<u8> {
            match byte {
                b'0'..=b'9' => Some(byte - b'0'),
                b'a'..=b'f' => Some(byte - b'a' + 10),
                _ => None,
            }
        }
        if text.len() != 32 {
            return None;
        }
        let mut id = [0; 16];
        let text = text.as_bytes();
        for (at, byte) in id.iter_mut().enumerate() {
            *byte = nibble(text[2 * at])? << 4 | nibble(text[2 * at + 1])?;
        }
        Some(Self(id))
    }

    pub(super) fn ascii(self) -> [u8; 32] {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = [0; 32];
        for (byte, pair) in self.0.into_iter().zip(out.as_chunks_mut::<2>().0) {
            pair[0] = HEX[usize::from(byte >> 4)];
            pair[1] = HEX[usize::from(byte & 15)];
        }
        out
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// one version of a file. a journal is append-only, so equal keys mean equal
/// content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileKey {
    pub device: u64,
    pub inode: u64,
    pub size: u64,
    pub mtime_seconds: i64,
    pub mtime_nanoseconds: i64,
}

impl FileKey {
    pub fn of(meta: &fs::Metadata) -> Self {
        Self {
            device: meta.dev(),
            inode: meta.ino(),
            size: meta.size(),
            mtime_seconds: meta.mtime(),
            mtime_nanoseconds: meta.mtime_nsec(),
        }
    }

    fn grows_to(self, after: Self, limit: u64) -> bool {
        self.device == after.device
            && self.inode == after.inode
            && self.size < after.size
            && after.size <= limit
    }

    pub fn modified(&self) -> SystemTime {
        let seconds = Duration::from_secs(self.mtime_seconds.unsigned_abs());
        let whole = if self.mtime_seconds < 0 {
            SystemTime::UNIX_EPOCH - seconds
        } else {
            SystemTime::UNIX_EPOCH + seconds
        };
        whole + Duration::from_nanos(self.mtime_nanoseconds.unsigned_abs())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CatalogError {
    /// malformed id, damaged journal, or not a regular file.
    Invalid(String),
    NotFound,
    /// an I/O failure that says nothing about the journal's content.
    Unavailable(String),
}

impl fmt::Display for CatalogError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Invalid(error) | Self::Unavailable(error) => f.write_str(error),
            Self::NotFound => f.write_str("session not found"),
        }
    }
}

impl std::error::Error for CatalogError {}

/// rows newest first. an unchanged listing is the same allocation.
pub type Listing<E> = Arc<[Arc<E>]>;
type LegacyListing<E> = (Vec<Arc<E>>, Instant);

/// work done since the catalog opened.
#[cfg(test)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub folds: u64,
    pub metadata_reads: u64,
    pub directory_scans: u64,
    pub cache_writes: u64,
    pub cache_write_failures: u64,
}

// ----------------------------------------------------------------- ports

/// result of the passive fold followed by the entry projection.
pub enum Fold<E, H> {
    Session {
        header_id: String,
        /// a companion, or a session whose deletion has started.
        hidden: bool,
        /// projected as unloaded: no controller or activity, zero shells.
        entry: E,
    },
    /// no complete record.
    Empty,
    /// interior damage, or a journal over the size limit.
    Invalid {
        error: String,
        header: Option<H>,
    },
    Unavailable(String),
}

/// a fold and the version of its open descriptor before and after capture.
pub struct CapturedFold<E, H> {
    pub before: FileKey,
    pub after: FileKey,
    pub fold: Fold<E, H>,
}

pub(super) type FoldRead<E, H> = io::Result<Option<CapturedFold<E, H>>>;

/// changes whenever a loaded session's row can change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadedKey {
    /// distinguishes owners of the same id across unload and reload.
    pub instance: u64,
    pub version: u64,
    pub shells: usize,
}

pub enum Loaded<E> {
    Absent,
    /// the key still equals the `known` one.
    Unchanged,
    /// key and entry from one observation; no entry if it is not listable.
    Changed {
        key: LoadedKey,
        entry: Option<E>,
    },
}

/// the existing session machinery, as the catalog sees it.
///
/// the catalog can skip individual lookups for checked, quiet rows. every
/// port here is passive: listing must not load an owner or repair its journal.
pub trait Sessions: Send + Sync {
    type Entry: Clone + PartialEq + Send + Sync;
    /// what a placeholder needs from a damaged journal's readable header.
    type Header;

    const MAX_JOURNAL_BYTES: u64;

    /// must not lock, write, repair or load. `None` means the capture raced
    /// with a replacement or truncation and must be retried.
    fn fold(&self, id: SessionId) -> FoldRead<Self::Entry, Self::Header>;
    /// must not load. compares and projects under one session observation.
    fn loaded(&self, id: SessionId, known: Option<LoadedKey>) -> Loaded<Self::Entry>;
    /// loaded owners and parked IDs with watchers, collected without probing
    /// the catalog's dormant rows. extra IDs are safe; missing IDs are not.
    fn dynamic_ids(&self) -> HashSet<SessionId>;
    /// viewers of an unloaded session.
    fn watchers(&self, id: SessionId) -> usize;

    fn placeholder(
        &self,
        id: SessionId,
        error: &str,
        header: Option<&Self::Header>,
        modified: SystemTime,
    ) -> Self::Entry;
    fn set_watchers(&self, entry: &mut Self::Entry, watchers: usize);
    fn updated<'a>(&self, entry: &'a Self::Entry) -> &'a str;
    /// the existing `list_legacy_shared` predicate.
    fn legacy_visible(&self, entry: &Self::Entry) -> bool;

    fn encode(&self, entry: &Self::Entry) -> Vec<u8>;
    fn decode(&self, bytes: &[u8]) -> Option<Self::Entry>;

    /// called once per damaged journal version.
    fn log_damage(&self, id: SessionId, error: &str);
}

#[derive(Clone, Copy, Debug)]
pub struct Stat {
    pub key: FileKey,
    pub regular: bool,
}

/// metadata of the sessions directory. see [`FsDirectory`].
pub trait Directory: Send + Sync {
    /// changes when a journal is added or removed.
    fn stamp(&self) -> io::Result<FileKey>;
    fn scan(&self) -> io::Result<Vec<SessionId>>;
    /// does not follow symlinks. `None` means missing.
    fn stat(&self, id: SessionId) -> io::Result<Option<Stat>>;
}

pub trait Clock: Send + Sync {
    /// comparable with file timestamps.
    fn wall(&self) -> SystemTime;
    /// shares the caller's monotonic clock domain.
    fn monotonic(&self) -> Instant;
}

pub struct FsDirectory(pub PathBuf);

impl Directory for FsDirectory {
    fn stamp(&self) -> io::Result<FileKey> {
        fs::metadata(&self.0).map(|meta| FileKey::of(&meta))
    }

    fn scan(&self) -> io::Result<Vec<SessionId>> {
        let mut ids = Vec::new();
        for entry in fs::read_dir(&self.0)?.filter_map(Result::ok) {
            let name = entry.file_name();
            let stem = name.to_str().and_then(|name| name.strip_suffix(".jsonl"));
            ids.extend(stem.and_then(SessionId::parse));
        }
        Ok(ids)
    }

    fn stat(&self, id: SessionId) -> io::Result<Option<Stat>> {
        match fs::symlink_metadata(self.0.join(format!("{id}.jsonl"))) {
            Ok(meta) => Ok(Some(Stat {
                key: FileKey::of(&meta),
                regular: meta.is_file(),
            })),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

pub struct SystemClock;

impl Clock for SystemClock {
    fn wall(&self) -> SystemTime {
        SystemTime::now()
    }

    fn monotonic(&self) -> Instant {
        Instant::now()
    }
}

// ----------------------------------------------------------------- state

struct Shown<E> {
    /// the entry with no watchers: what the journal alone says.
    base: Arc<E>,
    /// the count `row` shows; `None` if `row` predates `base`.
    watchers: Option<usize>,
    /// the published row.
    row: Arc<E>,
}

impl<E> Shown<E> {
    fn new(entry: E) -> Self {
        let base = Arc::new(entry);
        Self {
            row: Arc::clone(&base),
            watchers: None,
            base,
        }
    }
}

impl<E> Clone for Shown<E> {
    fn clone(&self) -> Self {
        Self {
            base: Arc::clone(&self.base),
            watchers: self.watchers,
            row: Arc::clone(&self.row),
        }
    }
}

/// what one session looks like. every read operation is a view of this.
enum Content<E> {
    Row(Shown<E>),
    Damaged(Shown<E>, Arc<str>),
    Hidden,
    NotRegular,
}

impl<E> Clone for Content<E> {
    fn clone(&self) -> Self {
        match self {
            Self::Row(shown) => Self::Row(shown.clone()),
            Self::Damaged(shown, error) => Self::Damaged(shown.clone(), Arc::clone(error)),
            Self::Hidden => Self::Hidden,
            Self::NotRegular => Self::NotRegular,
        }
    }
}

impl<E> Content<E> {
    fn shown(&self) -> Option<&Shown<E>> {
        match self {
            Self::Row(shown) | Self::Damaged(shown, _) => Some(shown),
            Self::Hidden | Self::NotRegular => None,
        }
    }

    fn shown_mut(&mut self) -> Option<&mut Shown<E>> {
        match self {
            Self::Row(shown) | Self::Damaged(shown, _) => Some(shown),
            Self::Hidden | Self::NotRegular => None,
        }
    }

    fn listed(self) -> Result<Arc<E>, CatalogError> {
        match self {
            Self::Row(shown) | Self::Damaged(shown, _) => Ok(shown.row),
            Self::Hidden => Err(CatalogError::NotFound),
            Self::NotRegular => Err(CatalogError::Invalid(
                "session journal must be a regular file".into(),
            )),
        }
    }

    fn described(self) -> Result<Arc<E>, CatalogError> {
        match self {
            Self::Damaged(_, error) => Err(CatalogError::Invalid(error.to_string())),
            other => other.listed(),
        }
    }
}

#[derive(Clone, Copy)]
enum Source {
    Loaded(LoadedKey),
    /// a validated append prefix that must be checked on the next read.
    Prefix(Instant),
    File {
        key: FileKey,
        /// when the key was last seen on disk; `None` before the first check.
        checked: Option<Instant>,
    },
}

/// one observation of a session. never changed once kept, so the allocation
/// identifies it.
struct Slot<E> {
    /// when the look that observed this began.
    observed: u64,
    source: Source,
    content: Content<E>,
}

impl<E> Slot<E> {
    fn deadline(&self) -> Option<Instant> {
        match self.source {
            Source::File { checked, .. } => checked.map(|at| at + RECHECK),
            Source::Prefix(at) => Some(at),
            Source::Loaded(_) => None,
        }
    }

    fn file_key(&self) -> Option<FileKey> {
        match self.source {
            Source::File { key, .. } => Some(key),
            Source::Loaded(_) | Source::Prefix(_) => None,
        }
    }
}

/// what is known of one session. every number is a [`State::tick`].
struct Record<E> {
    /// the last in-process change to this session.
    revision: u64,
    /// when it was last found, by a hook, a look or a scan.
    found: u64,
    /// when its journal's existence came into question; a look that begins
    /// later settles it.
    doubted: Option<u64>,
    slot: Option<Arc<Slot<E>>>,
}

impl<E> Record<E> {
    fn new(slot: Option<Slot<E>>) -> Self {
        Self {
            revision: 0,
            found: 0,
            doubted: None,
            slot: slot.map(Arc::new),
        }
    }

    /// whether this outlives a look that began at `began` and found no journal.
    fn outlives_miss(&mut self, began: u64, tick: u64) -> bool {
        let found_since = self.found > began;
        if found_since {
            self.doubted = Some(tick);
        }
        found_since
    }

    fn peek(&self, id: SessionId) -> Peek<E> {
        let clean = |slot: &Arc<Slot<E>>| self.revision <= slot.observed;
        Peek {
            id,
            clean: self.slot.as_ref().is_some_and(clean),
            doubted: self.doubted.is_some(),
            slot: self.slot.clone(),
        }
    }
}

/// what was kept for a session when a reader began.
struct Peek<E> {
    id: SessionId,
    slot: Option<Arc<Slot<E>>>,
    /// no hook had fired since the slot was observed.
    clean: bool,
    /// its journal may be gone.
    doubted: bool,
}

impl<E> Peek<E> {
    /// skip the owner and watcher ports only for a settled file row.
    /// a formerly watched row must still observe its last viewer leaving.
    fn quiet_until(&self, now: Instant) -> Option<Instant> {
        let slot = self.slot.as_deref()?;
        if !self.clean || self.doubted || !matches!(slot.source, Source::File { .. }) {
            return None;
        }
        if slot
            .content
            .shown()
            .is_some_and(|row| row.watchers != Some(0))
        {
            return None;
        }
        slot.deadline().filter(|&until| now < until)
    }

    fn still(&self, record: Option<&Record<E>>) -> bool {
        match (&self.slot, record.and_then(|record| record.slot.as_ref())) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        }
    }

    fn shown(&self) -> Option<&Shown<E>> {
        self.slot.as_ref()?.content.shown()
    }
}

struct Scan {
    began: u64,
    stamp: FileKey,
    /// false if a later change could carry the same directory timestamp.
    settled: bool,
    at: Instant,
}

/// every record at one tick, ascending. readers share it, so a listing of
/// unchanged sessions holds the state lock only to clone one pointer.
struct View<E> {
    tick: u64,
    /// the state's `version` at this tick.
    version: u64,
    records: Vec<Peek<E>>,
}

/// the last listing, and the rows it was sorted from in id order.
struct Published<E> {
    /// a view that showed these rows.
    tick: u64,
    by_id: Vec<Arc<E>>,
    order: Arc<[usize]>,
    listing: Listing<E>,
}

struct State<E> {
    /// every journal believed to exist, ascending.
    records: BTreeMap<SessionId, Record<E>>,
    /// moves with every change to the records, and when a scan begins.
    tick: u64,
    /// when a session was last dropped or a scan last applied. a session with no
    /// record leaves no other trace of having been missed.
    missed: u64,
    scan: Option<Scan>,
    membership: u64,
    ids: Option<Arc<[SessionId]>>,
    /// sessions with a metadata read or fold in progress.
    flights: HashSet<SessionId>,
    /// the newest view built. current if its tick is.
    view: Option<Arc<View<E>>>,
    published: Option<Arc<Published<E>>>,
    /// counts changes to persistable rows.
    version: u64,
    saved_version: u64,
}

impl<E> State<E> {
    fn peek(&self, id: SessionId) -> Peek<E> {
        let unknown = Peek {
            id,
            slot: None,
            clean: false,
            doubted: false,
        };
        self.records.get(&id).map_or(unknown, |r| r.peek(id))
    }

    /// whether what a look that began at `began` was judged by still holds.
    fn holds(&self, began: u64, peek: &Peek<E>) -> bool {
        let record = self.records.get(&peek.id);
        peek.still(record) && record.is_none_or(|record| record.revision <= began)
    }

    /// keeps what a look that began with `peek` observed, and returns what to
    /// show for it. `None` means another reader's was kept first, and may be
    /// newer or have published the same row: look again.
    ///
    /// an observation a hook has overtaken is kept too. it is not trusted, but
    /// an equal successor then shares the row that is about to be returned.
    fn commit(&mut self, began: u64, peek: &Peek<E>, slot: Slot<E>) -> Option<Content<E>> {
        if !peek.still(self.records.get(&peek.id)) {
            return None;
        }
        let content = slot.content.clone();
        match slot.source {
            Source::Loaded(_) => {
                // An owner can outlive its file. Share its row only if the
                // index has a record, without weakening a concurrent miss.
                if let Some(record) = self.records.get_mut(&peek.id) {
                    record.slot = Some(Arc::new(slot));
                    self.tick += 1;
                }
            }
            Source::File { .. } | Source::Prefix(_) => {
                self.find(peek.id, began).slot = Some(Arc::new(slot));
            }
        }
        Some(content)
    }

    fn membership_changed(&mut self) {
        self.membership += 1;
        self.ids = None;
    }

    /// the record of a session that a look or scan begun at `began` found.
    fn find(&mut self, id: SessionId, began: u64) -> &mut Record<E> {
        self.tick += 1;
        let missed_since = self.missed > began;
        if !self.records.contains_key(&id) {
            self.membership_changed();
        }
        let record = self.records.entry(id).or_insert_with(|| Record {
            doubted: missed_since.then_some(self.tick),
            ..Record::new(None)
        });
        record.found = self.tick;
        record.doubted = record.doubted.filter(|&doubted| doubted > began);
        record
    }

    /// a look that began at `began` found no journal.
    fn miss(&mut self, id: SessionId, began: u64) {
        let Some(record) = self.records.get_mut(&id) else {
            return;
        };
        self.tick += 1;
        let retained = record.outlives_miss(began, self.tick);
        self.membership_changed();
        if !retained {
            self.records.remove(&id);
            self.missed = self.tick;
            self.version += 1;
        }
    }

    fn begin_scan(&mut self) -> u64 {
        self.tick += 1;
        self.tick
    }

    fn apply_scan(&mut self, scan: Scan, present: &HashSet<SessionId>) {
        let began = scan.began;
        if self.scan.as_ref().is_some_and(|last| last.began > began) {
            return;
        }
        self.scan = Some(scan);
        self.membership_changed();
        self.tick += 1;
        let (before, tick) = (self.records.len(), self.tick);
        self.records
            .retain(|id, record| present.contains(id) || record.outlives_miss(began, tick));
        self.version += u64::from(self.records.len() != before);
        for &id in present {
            self.find(id, began);
        }
        self.missed = self.tick;
    }

    /// counts an in-process change and returns the record it applies to.
    fn note_change(&mut self, id: SessionId) -> &mut Record<E> {
        self.membership_changed();
        self.tick += 1;
        let record = self.records.entry(id).or_insert(Record::new(None));
        record.revision = self.tick;
        record.found = self.tick;
        record.doubted = Some(self.tick);
        record
    }
}

#[derive(Default)]
struct Counters {
    folds: AtomicU64,
    metadata_reads: AtomicU64,
    directory_scans: AtomicU64,
    cache_writes: AtomicU64,
    cache_write_failures: AtomicU64,
}

fn count(counter: &AtomicU64) {
    counter.fetch_add(1, Ordering::Relaxed);
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

// --------------------------------------------------------------- catalog

/// where the catalog keeps its disposable cache.
///
/// the catalog owns [`CACHE_FILE_NAME`] in this directory, and every name that
/// starts with it. only one catalog may write there at a time: nothing
/// coordinates two. rows are checked against their journals before use, so
/// breaking this rule can cost folds or a failed write, never a wrong row.
pub struct Cache {
    /// must exist. a directory other than the sessions one avoids a rescan
    /// after every write.
    pub directory: PathBuf,
    /// the entry projection's version. any other version is refolded.
    pub projection_version: u32,
}

/// one undrained notice per id, with the common change path storing no row.
struct Notices<E> {
    changed: HashSet<SessionId>,
    retired: BTreeMap<SessionId, (FileKey, Content<E>)>,
}

impl<E> Default for Notices<E> {
    fn default() -> Self {
        Self {
            changed: HashSet::new(),
            retired: BTreeMap::new(),
        }
    }
}

pub struct Catalog<S: Sessions> {
    sessions: S,
    directory: Box<dyn Directory>,
    clock: Box<dyn Clock>,
    cache: Option<(cache::Store, u32)>,
    cache_loaded: OnceLock<()>,
    state: Mutex<State<S::Entry>>,
    /// coalesces change notices without waiting for a state reader.
    notices: Mutex<Notices<S::Entry>>,
    /// signalled when a flight ends.
    landed: Condvar,
    generation: Arc<AtomicU64>,
    folding: Mutex<usize>,
    fold_finished: Condvar,
    /// the newest version on disk. held across a cache write, never with `state`.
    written: Mutex<u64>,
    counters: Counters,
}

impl<S: Sessions> Catalog<S> {
    /// creates an empty catalog without touching the filesystem.
    pub fn open(
        sessions: S,
        directory: Box<dyn Directory>,
        clock: Box<dyn Clock>,
        cache: Option<Cache>,
    ) -> Self {
        let cache = cache.map(|cache| {
            let store = cache::Store::new(&cache.directory);
            (store, cache.projection_version)
        });
        Self {
            sessions,
            directory,
            clock,
            cache,
            cache_loaded: OnceLock::new(),
            state: Mutex::new(State {
                records: BTreeMap::new(),
                tick: 0,
                missed: 0,
                scan: None,
                membership: 0,
                ids: None,
                flights: HashSet::new(),
                view: None,
                published: None,
                version: 0,
                saved_version: 0,
            }),
            notices: Mutex::default(),
            landed: Condvar::new(),
            generation: Arc::default(),
            folding: Mutex::new(0),
            fold_finished: Condvar::new(),
            written: Mutex::new(0),
            counters: Counters::default(),
        }
    }

    // ------------------------------------------------------------- hooks

    /// a session was created, forked, loaded, unloaded, deleted or appended to
    /// while unloaded. call after the change is visible through the ports.
    pub fn changed(&self, id: SessionId) {
        let superseded = {
            let mut pending = lock(&self.notices);
            pending.changed.insert(id);
            pending.retired.remove(&id)
        };
        self.touched();
        drop(superseded);
    }

    /// apply notices before observing state or validating work begun outside
    /// the lock. producers never take state, and applying the detached batch
    /// does not hold the inbox mutex.
    fn state_with_changes(&self) -> MutexGuard<'_, State<S::Entry>> {
        let mut state = lock(&self.state);
        let Notices { changed, retired } = std::mem::take(&mut *lock(&self.notices));
        for id in changed {
            state.note_change(id);
        }
        for (id, (key, content)) in retired {
            let record = state.note_change(id);
            let slot = Slot {
                observed: record.revision,
                // unchecked, so a load that raced this unload is still noticed.
                source: Source::File { key, checked: None },
                content: succeed(content, record.slot.as_deref()),
            };
            record.slot = Some(Arc::new(slot));
            state.version += 1;
        }
        state
    }

    /// something every listing already asks the ports about moved: a loaded
    /// session's row, its shells, or a dormant session's watchers.
    pub fn touched(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    /// replaces `changed` for an unload that knows its final row, and for clean
    /// shutdown. `key` must be read after the last append and before the writer
    /// lock is released. `None` marks a session that is not listable.
    pub fn retired(&self, id: SessionId, key: FileKey, entry: Option<S::Entry>) {
        let content = entry.map_or(Content::Hidden, |mut entry| {
            self.sessions.set_watchers(&mut entry, 0);
            Content::Row(Shown::new(entry))
        });
        let superseded = {
            let mut pending = lock(&self.notices);
            pending.changed.remove(&id);
            pending.retired.insert(id, (key, content))
        };
        self.touched();
        drop(superseded);
    }

    // -------------------------------------------------------- operations

    pub(super) fn generation_counter(&self) -> Arc<AtomicU64> {
        self.generation.clone()
    }

    pub fn listing_generation(&self) -> u64 {
        self.generation.load(Ordering::SeqCst)
    }

    pub fn list(&self) -> Result<Vec<S::Entry>, CatalogError> {
        let listing = self.list_shared()?;
        Ok(listing.iter().map(|row| S::Entry::clone(row)).collect())
    }

    pub fn list_shared(&self) -> Result<Listing<S::Entry>, CatalogError> {
        self.list_at(self.clock.monotonic()).map(|(rows, _)| rows)
    }

    fn list_at(&self, now: Instant) -> Result<(Listing<S::Entry>, Instant), CatalogError> {
        let mut deadline = self.refresh_index(now)?;
        let (view, last) = self.view();
        let generation = self.listing_generation();
        let dynamic = self.sessions.dynamic_ids();
        // The two source registries are sampled separately. If anything
        // moved across the sample, use individual observations instead.
        let quiet = generation == self.listing_generation();
        let (mut looked, mut cold) = (Vec::new(), Vec::new());
        for (at, peek) in view.records.iter().enumerate() {
            if quiet
                && let Some(until) = peek.quiet_until(now)
                && !dynamic.contains(&peek.id)
            {
                deadline = deadline.min(until);
                continue;
            }
            match self.look(now, view.tick, peek, ReadMode::Listing) {
                Look::Same => {
                    if let Some(until) = peek.slot.as_deref().and_then(Slot::deadline) {
                        deadline = deadline.min(until);
                    }
                }
                Look::Changed(slot) => looked.push((at, slot)),
                Look::Cold | Look::ConfirmLoaded => cold.push(at),
            }
        }
        if let (true, true, Some(last)) = (looked.is_empty(), cold.is_empty(), last)
            && last.tick == view.tick
        {
            return Ok((Arc::clone(&last.listing), deadline));
        }

        let mut changed = Vec::new();
        if !looked.is_empty() {
            let mut state = self.state_with_changes();
            for (at, slot) in looked {
                let until = slot.deadline();
                match state.commit(view.tick, &view.records[at], slot) {
                    Some(content) => {
                        if let Some(until) = until {
                            deadline = deadline.min(until);
                        }
                        changed.push((at, content));
                    }
                    None => cold.push(at),
                }
            }
        }
        let failed = AtomicBool::new(false);
        let resolved = fan_out(&cold, |&at| {
            if failed.load(Ordering::Relaxed) {
                return None;
            }
            let content = self.resolve_at(view.records[at].id, ReadMode::Listing, now);
            failed.fetch_or(content.is_err(), Ordering::Relaxed);
            Some(content)
        });
        for (at, content) in cold.into_iter().zip(resolved) {
            // skipped only after a failure, which this then returns.
            if let Some(content) = content {
                let (content, until) = content?;
                if let Some(until) = until {
                    deadline = deadline.min(until);
                }
                changed.push((at, content));
            }
        }
        changed.sort_unstable_by_key(|(at, _)| *at);

        let mut changed = changed.iter().peekable();
        let by_id = view.records.iter().enumerate().filter_map(|(at, peek)| {
            let shown = match changed.next_if(|(changed, _)| *changed == at) {
                Some((_, content)) => content.shown(),
                None => peek.shown(),
            };
            shown.map(|shown| Arc::clone(&shown.row))
        });
        Ok((self.publish(by_id.collect()), deadline))
    }

    pub fn list_legacy_shared(&self) -> Result<Vec<Arc<S::Entry>>, CatalogError> {
        self.legacy_at(self.clock.monotonic()).map(|(rows, _)| rows)
    }

    pub(super) fn legacy_at(&self, now: Instant) -> Result<LegacyListing<S::Entry>, CatalogError> {
        let (listing, deadline) = self.list_at(now)?;
        let visible = |row: &&Arc<S::Entry>| self.sessions.legacy_visible(row);
        Ok((listing.iter().filter(visible).cloned().collect(), deadline))
    }

    /// rebuilds every row from its authority and keeps none of them, so rows
    /// already shared stay shared.
    pub fn list_fresh(&self) -> Result<Listing<S::Entry>, CatalogError> {
        let mut ids = self.scan_directory()?;
        ids.sort_unstable();
        let found = fan_out(&ids, |&id| -> Result<_, CatalogError> {
            if let Loaded::Changed { entry, .. } = self.sessions.loaded(id, None) {
                return Ok(entry.map(|entry| Content::Row(Shown::new(entry))));
            }
            let read = self.read(id, None)?;
            Ok(read.map(|read| self.with_current_watchers(id, read.content)))
        });
        let found = found.into_iter().collect::<Result<Vec<_>, _>>()?;
        let row = |content: Content<_>| content.shown().map(|shown| Arc::clone(&shown.row));
        Ok(self.sorted(found.into_iter().flatten().filter_map(row).collect()))
    }

    pub fn listed(&self, id: &str) -> Result<Arc<S::Entry>, CatalogError> {
        self.resolve(parse(id)?, ReadMode::Point)?.listed()
    }

    pub fn describe(&self, id: &str) -> Result<Arc<S::Entry>, CatalogError> {
        self.resolve(parse(id)?, ReadMode::Point)?.described()
    }

    /// strict descriptions of the given sessions in ascending id order.
    #[allow(clippy::type_complexity)]
    pub fn describe_each(
        &self,
        mut ids: Vec<SessionId>,
    ) -> Vec<(SessionId, Result<Arc<S::Entry>, CatalogError>)> {
        ids.sort_unstable();
        ids.dedup();
        let results = fan_out(&ids, |&id| {
            self.resolve(id, ReadMode::Point)
                .and_then(Content::described)
        });
        ids.into_iter().zip(results).collect()
    }

    /// journal candidates in ascending id order, including damaged or
    /// unreadable files. only a confirmed absence removes a candidate.
    pub fn ids(&self) -> Result<Vec<SessionId>, CatalogError> {
        Ok(self.id_snapshot()?.to_vec())
    }

    pub(super) fn id_snapshot(&self) -> Result<Arc<[SessionId]>, CatalogError> {
        self.refresh_index(self.clock.monotonic())?;
        let (began, membership, mut ids, doubted) = {
            let state = self.state_with_changes();
            if let Some(ids) = &state.ids {
                return Ok(Arc::clone(ids));
            }
            let ids: Vec<_> = state.records.keys().copied().collect();
            let doubted = state.records.iter().filter(|(_, r)| r.doubted.is_some());
            let doubted: Vec<_> = doubted.map(|(id, _)| *id).collect();
            (state.tick, state.membership, ids, doubted)
        };
        let mut missing = HashSet::new();
        let mut uncertain = false;
        for id in doubted {
            // leave a candidate with unknown metadata in place. its reader
            // reports the error only if it reaches this id.
            let Ok(observed) = self.stat(id) else {
                uncertain = true;
                continue;
            };
            let present = observed.is_some();
            let mut state = self.state_with_changes();
            if present {
                state.find(id, began);
            } else {
                state.miss(id, began);
                missing.insert(id);
            }
        }
        if !missing.is_empty() {
            ids.retain(|id| !missing.contains(id));
        }
        let ids = Arc::from(ids);
        if !uncertain && missing.is_empty() {
            let mut state = self.state_with_changes();
            // a lookup can race a hook or scan; only remember a snapshot
            // if it still covers the index it started from.
            if state.membership == membership {
                return Ok(Arc::clone(state.ids.get_or_insert(ids)));
            }
        }
        Ok(ids)
    }

    /// the kept row of an undamaged journal, only if it was read from exactly
    /// this file version. no I/O and no waiting; `watchers` may be out of date.
    pub fn kept(&self, id: SessionId, key: FileKey) -> Option<Arc<S::Entry>> {
        let state = self.state_with_changes();
        let slot = state.records.get(&id)?.slot.as_ref()?;
        match &slot.content {
            Content::Row(shown) if slot.file_key() == Some(key) => {
                let row = if shown.watchers.is_some() {
                    &shown.row
                } else {
                    &shown.base
                };
                Some(Arc::clone(row))
            }
            _ => None,
        }
    }

    /// writes the cache if it is behind; otherwise only compares two counters.
    /// no read operation does this, so call it from a background timer, and at
    /// clean shutdown after the last `retired`. a failure leaves the previous
    /// cache in place, and the next call tries again.
    pub fn flush(&self) -> io::Result<()> {
        let Some((store, projection)) = &self.cache else {
            return Ok(());
        };
        {
            let state = self.state_with_changes();
            if state.saved_version >= state.version {
                return Ok(());
            }
        }
        self.load_cache();
        let (view, _) = self.view();
        let mut encoder = cache::Encoder::new(*projection);
        for row in view.records.iter().filter_map(persistable) {
            encoder.push(&cache::Row {
                id: row.id,
                key: row.key,
                entry: row.entry.map(|entry| self.sessions.encode(entry)),
            });
        }
        let bytes = encoder.finish();
        {
            let mut written = lock(&self.written);
            // a slower writer must not put its older snapshot back.
            if *written < view.version {
                if let Err(error) = store.write(&bytes) {
                    count(&self.counters.cache_write_failures);
                    return Err(error);
                }
                count(&self.counters.cache_writes);
                *written = view.version;
            }
        }
        let mut state = self.state_with_changes();
        state.saved_version = state.saved_version.max(view.version);
        Ok(())
    }

    /// loads the disposable cache outside the manager operation fence and
    /// before acquiring a volume lease. exact readers still validate the
    /// journal key; `kept` itself does no I/O.
    pub(super) fn load_cache(&self) {
        let Some((store, projection)) = &self.cache else {
            return;
        };
        self.cache_loaded.get_or_init(|| {
            let cached = cached_records(&self.sessions, store, *projection);
            if cached.is_empty() {
                return;
            }
            let mut state = self.state_with_changes();
            for (id, record) in cached {
                // hooks may already have observed this id, including while
                // the cache was being read. their information takes priority.
                state.records.entry(id).or_insert(record);
            }
            state.tick += 1;
        });
    }

    #[cfg(test)]
    pub fn stats(&self) -> Stats {
        let read = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        Stats {
            folds: read(&self.counters.folds),
            metadata_reads: read(&self.counters.metadata_reads),
            directory_scans: read(&self.counters.directory_scans),
            cache_writes: read(&self.counters.cache_writes),
            cache_write_failures: read(&self.counters.cache_write_failures),
        }
    }

    // --------------------------------------------------------- directory

    /// brings the set of records up to date, rescanning only if the journals
    /// that exist can have changed.
    fn refresh_index(&self, now: Instant) -> Result<Instant, CatalogError> {
        self.load_cache();
        let wall = self.clock.wall();
        // before the scan, so a file added during it moves the next stamp.
        count(&self.counters.metadata_reads);
        let stamp = self
            .directory
            .stamp()
            .map_err(|error| unavailable(&error))?;
        let began = {
            let mut state = self.state_with_changes();
            if let Some(scan) = state
                .scan
                .as_ref()
                .filter(|scan| scan.settled && scan.stamp == stamp && now < scan.at + RECHECK)
            {
                return Ok(scan.at + RECHECK);
            }
            state.begin_scan()
        };
        let present = self.scan_directory()?.into_iter().collect();
        let age = wall.duration_since(stamp.modified()).unwrap_or_default();
        let scan = Scan {
            began,
            stamp,
            settled: age >= DIRECTORY_SETTLE,
            at: now,
        };
        self.state_with_changes().apply_scan(scan, &present);
        Ok(now + RECHECK)
    }

    /// every record as of now, and the last listing published.
    #[allow(clippy::type_complexity)]
    fn view(&self) -> (Arc<View<S::Entry>>, Option<Arc<Published<S::Entry>>>) {
        let mut state = self.state_with_changes();
        let last = state.published.clone();
        if let Some(view) = state.view.as_ref().filter(|v| v.tick == state.tick) {
            return (Arc::clone(view), last);
        }
        let view = Arc::new(View {
            tick: state.tick,
            version: state.version,
            records: state.records.iter().map(|(&id, r)| r.peek(id)).collect(),
        });
        let replaced = state.view.replace(Arc::clone(&view));
        // this may free many rows, so not under the lock.
        drop(state);
        drop(replaced);
        (view, last)
    }

    fn scan_directory(&self) -> Result<Vec<SessionId>, CatalogError> {
        count(&self.counters.directory_scans);
        self.directory.scan().map_err(|error| unavailable(&error))
    }

    fn stat(&self, id: SessionId) -> Result<Option<Stat>, CatalogError> {
        count(&self.counters.metadata_reads);
        self.directory.stat(id).map_err(|error| unavailable(&error))
    }

    // --------------------------------------------------------- observing

    fn resolve(&self, id: SessionId, mode: ReadMode) -> Result<Content<S::Entry>, CatalogError> {
        self.resolve_at(id, mode, self.clock.monotonic())
            .map(|(content, _)| content)
    }

    fn resolve_at(
        &self,
        id: SessionId,
        mode: ReadMode,
        now: Instant,
    ) -> Result<Observation<S::Entry>, CatalogError> {
        self.load_cache();
        loop {
            let (began, peek) = {
                let state = self.state_with_changes();
                (state.tick, state.peek(id))
            };
            let content = match self.look(now, began, &peek, mode) {
                Look::Same => peek
                    .slot
                    .map(|slot| (slot.content.clone(), slot.deadline())),
                Look::Changed(slot) => {
                    let deadline = slot.deadline();
                    self.state_with_changes()
                        .commit(began, &peek, slot)
                        .map(|content| (content, deadline))
                }
                Look::ConfirmLoaded => {
                    let exists = self.stat(id)?.is_some();
                    let mut state = self.state_with_changes();
                    if !exists {
                        state.miss(id, began);
                        return Ok((Content::Hidden, Some(now + RECHECK)));
                    }
                    state.find(id, began);
                    None
                }
                Look::Cold => match self.fly(now, began, &peek) {
                    Some(result) => return result,
                    None => None,
                },
            };
            if let Some(content) = content {
                return Ok(content);
            }
        }
    }

    /// answers whatever needs no I/O: loaded sessions, and dormant ones whose
    /// row is still trusted. takes no lock and keeps nothing.
    fn look(
        &self,
        now: Instant,
        began: u64,
        peek: &Peek<S::Entry>,
        mode: ReadMode,
    ) -> Look<S::Entry> {
        // a reload may reuse version numbers, so a key from before a hook
        // proves nothing.
        let trusted = peek.slot.as_deref().filter(|_| peek.clean);
        let known = trusted.and_then(|slot| match slot.source {
            Source::Loaded(key) => Some(key),
            Source::File { .. } | Source::Prefix(_) => None,
        });
        match self.sessions.loaded(peek.id, known) {
            Loaded::Changed { .. } | Loaded::Unchanged
                if peek.doubted && matches!(mode, ReadMode::Listing) =>
            {
                // A load hook can follow a scan that saw the file unlinked.
                // The owner answers point reads but cannot prove membership.
                return Look::ConfirmLoaded;
            }
            Loaded::Unchanged if known.is_some() => return Look::Same,
            Loaded::Changed { key, entry } => {
                let content = entry.map_or(Content::Hidden, |entry| {
                    let same = peek.shown().filter(|prior| *prior.row == entry);
                    let row = same.map_or_else(|| Arc::new(entry), |p| Arc::clone(&p.row));
                    Content::Row(Shown {
                        base: Arc::clone(&row),
                        watchers: None,
                        row,
                    })
                });
                return Look::Changed(Slot {
                    observed: began,
                    source: Source::Loaded(key),
                    content,
                });
            }
            Loaded::Absent | Loaded::Unchanged => {}
        }
        let checked = |slot: &&Slot<_>| {
            !matches!(slot.source, Source::Prefix(_))
                && matches!(mode, ReadMode::Listing)
                && !peek.doubted
                && slot.deadline().is_some_and(|until| now < until)
        };
        let Some(slot) = trusted.filter(checked) else {
            return Look::Cold;
        };
        let watchers = slot.content.shown().map(|shown| shown.watchers);
        if watchers.is_none_or(|shown| shown == Some(self.sessions.watchers(peek.id))) {
            return Look::Same;
        }
        Look::Changed(Slot {
            observed: slot.observed,
            source: slot.source,
            content: self.with_current_watchers(peek.id, slot.content.clone()),
        })
    }

    /// finishes a look that [`Self::look`] judged cold, by reading the journal.
    /// `None` means the caller must look afresh: another reader was already
    /// reading it, or that judgement no longer holds. a session loaded since, for
    /// one, must not be folded over its live row.
    fn fly(
        &self,
        now: Instant,
        began: u64,
        peek: &Peek<S::Entry>,
    ) -> Option<Result<Observation<S::Entry>, CatalogError>> {
        let id = peek.id;
        {
            let mut state = self.state_with_changes();
            if state.flights.contains(&id) {
                let landed = self
                    .landed
                    .wait_while(state, |state| state.flights.contains(&id));
                drop(landed);
                return None;
            }
            if !state.holds(began, peek) {
                return None;
            }
            state.flights.insert(id);
        }
        let _flight = Flight { catalog: self, id };
        let prior = peek.slot.as_deref();

        // after a hook the journal is folded even if its metadata is the same.
        let read = match self.read(id, prior.filter(|_| peek.clean)) {
            Ok(Some(read)) => read,
            Ok(None) => {
                self.state_with_changes().miss(id, began);
                return Some(Ok((Content::Hidden, Some(now + RECHECK))));
            }
            Err(error) => return Some(Err(error)),
        };
        let content = if read.folded {
            succeed(read.content, prior)
        } else {
            read.content
        };
        let slot = Slot {
            observed: began,
            source: read.key.map_or(Source::Prefix(now), |key| Source::File {
                key,
                checked: Some(now),
            }),
            content: self.with_current_watchers(id, content),
        };
        let deadline = slot.deadline();
        let content = {
            let mut state = self.state_with_changes();
            let content = state.commit(began, peek, slot)?;
            state.version += u64::from(read.folded);
            content
        };
        if let (true, Some(key), Content::Damaged(_, error)) = (read.folded, read.key, &content) {
            let logged = prior.is_some_and(|slot| {
                matches!(slot.content, Content::Damaged(..)) && slot.file_key() == Some(key)
            });
            if !logged {
                self.sessions.log_damage(id, error);
            }
        }
        Some(Ok((content, deadline)))
    }

    /// a row can be kept only under the version of the descriptor it came
    /// from. if appends keep moving that version, return a valid prefix for
    /// this observation only. `None` means missing.
    fn read(
        &self,
        id: SessionId,
        kept: Option<&Slot<S::Entry>>,
    ) -> Result<Option<ReadJournal<S::Entry>>, CatalogError> {
        // A busy or replacing writer must not keep the listing here forever.
        const MAX_ATTEMPTS: usize = 3;
        let mut observed = self.stat(id)?;
        for attempt in 1..=MAX_ATTEMPTS {
            let Some(Stat { key, regular }) = observed else {
                return Ok(None);
            };
            let done = |key, content, folded| {
                Ok(Some(ReadJournal {
                    key,
                    content,
                    folded,
                }))
            };
            if !regular {
                return done(Some(key), Content::NotRegular, false);
            }
            if let Some(slot) = kept.filter(|slot| slot.file_key() == Some(key)) {
                return done(Some(key), slot.content.clone(), false);
            }
            let fold = {
                let _permit = self.fold_permit();
                count(&self.counters.folds);
                self.sessions.fold(id)
            };
            observed = self.stat(id)?;
            let Some(Stat {
                key: path,
                regular: true,
            }) = observed
            else {
                continue;
            };
            let CapturedFold {
                before,
                after,
                fold,
            } = match fold {
                Ok(Some(captured)) => captured,
                Err(error) if path == key => return Err(unavailable(&error)),
                Ok(None) | Err(_) => continue,
            };
            let exact = key == before && before == after && after == path;
            if !exact {
                let same_or_growing = |a: FileKey, b| a == b || a.grows_to(b, S::MAX_JOURNAL_BYTES);
                if attempt < MAX_ATTEMPTS
                    || !same_or_growing(key, before)
                    || !same_or_growing(before, after)
                    || !same_or_growing(after, path)
                    || !matches!(fold, Fold::Session { .. } | Fold::Empty)
                {
                    continue;
                }
            }
            let content = match fold {
                Fold::Unavailable(error) => return Err(CatalogError::Unavailable(error)),
                Fold::Empty => Content::Hidden,
                Fold::Session {
                    header_id, hidden, ..
                } if hidden || SessionId::parse(&header_id) != Some(id) => Content::Hidden,
                Fold::Session { mut entry, .. } => {
                    self.sessions.set_watchers(&mut entry, 0);
                    Content::Row(Shown::new(entry))
                }
                Fold::Invalid { error, header } => {
                    let mut entry =
                        self.sessions
                            .placeholder(id, &error, header.as_ref(), key.modified());
                    self.sessions.set_watchers(&mut entry, 0);
                    Content::Damaged(Shown::new(entry), error.into())
                }
            };
            return done(exact.then_some(key), content, true);
        }
        if observed.is_none() {
            return Ok(None);
        }
        Err(CatalogError::Unavailable(
            "session journal changed while reading".into(),
        ))
    }

    fn with_current_watchers(
        &self,
        id: SessionId,
        mut content: Content<S::Entry>,
    ) -> Content<S::Entry> {
        let Some(shown) = content.shown_mut() else {
            return content;
        };
        let watchers = self.sessions.watchers(id);
        if shown.watchers == Some(watchers) {
            return content;
        }
        let row = if watchers == 0 {
            Arc::clone(&shown.base)
        } else {
            let mut entry = S::Entry::clone(&shown.base);
            self.sessions.set_watchers(&mut entry, watchers);
            Arc::new(entry)
        };
        shown.watchers = Some(watchers);
        // an unchanged row keeps its published allocation.
        if *row != *shown.row {
            shown.row = row;
        }
        content
    }

    fn fold_permit(&self) -> FoldPermit<'_, S> {
        let folding = lock(&self.folding);
        let mut folding = self
            .fold_finished
            .wait_while(folding, |folding| *folding >= FOLD_WORKERS)
            .unwrap_or_else(PoisonError::into_inner);
        *folding += 1;
        FoldPermit(self)
    }

    // -------------------------------------------------------- publishing

    /// the shared listing of these rows. it is kept for later readers only if
    /// the records still show the same rows, and no newer one is kept.
    fn publish(&self, by_id: Vec<Arc<S::Entry>>) -> Listing<S::Entry> {
        let (view, last) = self.view();
        let (order, listing) = self.order_rows(&by_id, last.as_deref());
        let shown = view.records.iter().filter_map(Peek::shown);
        if !same_rows(shown.map(|shown| &shown.row), &by_id) {
            return listing;
        }
        let published = Arc::new(Published {
            tick: view.tick,
            by_id,
            order,
            listing: Arc::clone(&listing),
        });
        let mut state = self.state_with_changes();
        match &state.published {
            // a concurrent reader has published these very rows.
            Some(kept) if kept.tick == view.tick => Arc::clone(&kept.listing),
            Some(kept) if kept.tick > view.tick => {
                if same_rows(kept.by_id.iter(), &published.by_id) {
                    Arc::clone(&kept.listing)
                } else {
                    listing
                }
            }
            _ => {
                let replaced = state.published.replace(published);
                // this may free many rows, so not under the lock.
                drop(state);
                drop(replaced);
                listing
            }
        }
    }

    /// repair the previous permutation when just one visible offset changed.
    /// immutable rows at every other offset retain their relative order.
    fn order_rows(
        &self,
        by_id: &[Arc<S::Entry>],
        last: Option<&Published<S::Entry>>,
    ) -> (Arc<[usize]>, Listing<S::Entry>) {
        let cmp = |a: usize, b: usize| {
            self.sessions
                .updated(&by_id[b])
                .cmp(self.sessions.updated(&by_id[a]))
                .then_with(|| a.cmp(&b))
        };
        let repaired = last
            .filter(|last| last.by_id.len() == by_id.len())
            .and_then(|last| {
                let mut changed = last
                    .by_id
                    .iter()
                    .zip(by_id)
                    .enumerate()
                    .filter_map(|(at, (old, new))| (!Arc::ptr_eq(old, new)).then_some(at));
                match (changed.next(), changed.next()) {
                    (None, _) => Some((Arc::clone(&last.order), Arc::clone(&last.listing))),
                    (Some(at), None) => {
                        let mut order: Vec<_> =
                            last.order.iter().copied().filter(|&i| i != at).collect();
                        let insert = order.partition_point(|&other| cmp(other, at).is_lt());
                        order.insert(insert, at);
                        Some(Self::ordered(by_id, order))
                    }
                    _ => None,
                }
            });
        repaired.unwrap_or_else(|| {
            let mut order: Vec<_> = (0..by_id.len()).collect();
            order.sort_unstable_by(|&a, &b| cmp(a, b));
            Self::ordered(by_id, order)
        })
    }

    fn ordered(by_id: &[Arc<S::Entry>], order: Vec<usize>) -> (Arc<[usize]>, Listing<S::Entry>) {
        let listing = order.iter().map(|&at| Arc::clone(&by_id[at])).collect();
        (order.into(), listing)
    }

    /// newest `updated` string first. the sort is stable and its input is in id
    /// order, which settles ties.
    fn sorted(&self, mut rows: Vec<Arc<S::Entry>>) -> Listing<S::Entry> {
        rows.sort_by(|a, b| self.sessions.updated(b).cmp(self.sessions.updated(a)));
        rows.into()
    }
}

type Observation<E> = (Content<E>, Option<Instant>);

#[derive(Clone, Copy)]
enum ReadMode {
    Listing,
    Point,
}

/// what a session looks like without I/O.
enum Look<E> {
    /// as its kept slot says.
    Same,
    Changed(Slot<E>),
    /// the journal has to be looked at.
    Cold,
    /// a loaded owner whose filename the index has not confirmed.
    ConfirmLoaded,
}

struct ReadJournal<E> {
    key: Option<FileKey>,
    content: Content<E>,
    folded: bool,
}

/// ends a flight even if a port panics, so waiters never hang.
struct Flight<'a, S: Sessions> {
    catalog: &'a Catalog<S>,
    id: SessionId,
}

impl<S: Sessions> Drop for Flight<'_, S> {
    fn drop(&mut self) {
        lock(&self.catalog.state).flights.remove(&self.id);
        self.catalog.landed.notify_all();
    }
}

struct FoldPermit<'a, S: Sessions>(&'a Catalog<S>);

impl<S: Sessions> Drop for FoldPermit<'_, S> {
    fn drop(&mut self) {
        *lock(&self.0.folding) -= 1;
        self.0.fold_finished.notify_one();
    }
}

fn parse(id: &str) -> Result<SessionId, CatalogError> {
    SessionId::parse(id).ok_or_else(|| CatalogError::Invalid("invalid session id".into()))
}

fn unavailable(error: &io::Error) -> CatalogError {
    CatalogError::Unavailable(error.to_string())
}

fn same_rows<'a, E: 'a>(a: impl Iterator<Item = &'a Arc<E>>, b: &[Arc<E>]) -> bool {
    let mut b = b.iter();
    let mut a = a;
    a.all(|a| b.next().is_some_and(|b| Arc::ptr_eq(a, b))) && b.next().is_none()
}

/// carries the published row over to newly read content, so the watcher step
/// can keep its allocation if the value turns out not to have changed.
fn succeed<E>(mut content: Content<E>, prior: Option<&Slot<E>>) -> Content<E> {
    let prior = prior.and_then(|slot| slot.content.shown());
    if let (Some(shown), Some(prior)) = (content.shown_mut(), prior) {
        shown.row = Arc::clone(&prior.row);
    }
    content
}

/// rows worth writing down: read from a journal, undamaged, and not overtaken.
fn persistable<E>(peek: &Peek<E>) -> Option<cache::Row<&E>> {
    let slot = peek.slot.as_ref().filter(|_| peek.clean)?;
    let entry = match &slot.content {
        Content::Row(shown) => Some(&*shown.base),
        Content::Hidden => None,
        Content::Damaged(..) | Content::NotRegular => return None,
    };
    Some(cache::Row {
        id: peek.id,
        key: slot.file_key()?,
        entry,
    })
}

fn cached_records<S: Sessions>(
    sessions: &S,
    store: &cache::Store,
    projection: u32,
) -> BTreeMap<SessionId, Record<S::Entry>> {
    let Some(bytes) = store.load() else {
        return BTreeMap::new();
    };
    let rows = cache::decode(&bytes, projection).unwrap_or_default();
    let record = |row: cache::Row<&[u8]>| {
        let content = match row.entry {
            None => Content::Hidden,
            Some(bytes) => Content::Row(Shown::new(sessions.decode(bytes)?)),
        };
        let slot = Slot {
            observed: 0,
            source: Source::File {
                key: row.key,
                checked: None,
            },
            content,
        };
        Some((row.id, Record::new(Some(slot))))
    };
    rows.into_iter().filter_map(record).collect()
}

/// runs jobs on at most [`FOLD_WORKERS`] threads, this one included, and
/// returns results in job order.
fn fan_out<J: Sync, T: Send>(jobs: &[J], run: impl Fn(&J) -> T + Sync) -> Vec<T> {
    let next = AtomicUsize::new(0);
    let work = || {
        let mut done = Vec::new();
        loop {
            let at = next.fetch_add(1, Ordering::Relaxed);
            let Some(job) = jobs.get(at) else {
                return done;
            };
            done.push((at, run(job)));
        }
    };
    let mut done = thread::scope(|scope| {
        let helpers = jobs.len().min(FOLD_WORKERS).saturating_sub(1);
        let helpers: Vec<_> = (0..helpers).map(|_| scope.spawn(work)).collect();
        let mut done = work();
        for helper in helpers {
            match helper.join() {
                Ok(more) => done.extend(more),
                Err(panic) => std::panic::resume_unwind(panic),
            }
        }
        done
    });
    done.sort_unstable_by_key(|(at, _)| *at);
    done.into_iter().map(|(_, result)| result).collect()
}
