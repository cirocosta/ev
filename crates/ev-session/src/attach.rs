//! Attaching a viewer without loading the session. A viewer follows a
//! loaded session through a passive subscription, which an unload ends;
//! it reads a settled, unloaded session's records from its journal and
//! waits for a change, then attaches again from the cursor after the
//! records it has. A viewer can use that cursor across handoffs only
//! while the journal's lineage is unchanged.
//!
//! A dormant read holds a reservation of the id and runs, as a load does,
//! so no load, unload, or fence (mail, lifecycle work) writes the journal
//! meanwhile, and the watch it registers there sees every later change.
//! Records a writer completed but never synced become durable before a
//! viewer sees them, as a load makes them durable before it acts.
use crate::journal::Journal;
use crate::{
    ErrorCode, Manager, Result, SessionError, Subscription, frame, json, lock, validate_id,
};
use std::collections::{BTreeMap, HashMap};
use std::os::unix::fs::MetadataExt as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};

/// How a viewer follows a session from its cursor.
pub enum Attached {
    /// The session is loaded: its records after the cursor and its live
    /// frames, until an unload ends the subscription.
    Live(Subscription),
    /// The session is not loaded and leaves nothing to do when it loads.
    Dormant(Dormant),
}
/// An unloaded session's records after the cursor, read from its journal.
pub struct Dormant {
    /// The records as journaled, one JSON line each, in pieces of whole
    /// lines.
    pub replay: Vec<bytes::Bytes>,
    /// The cursor after `replay`.
    pub next: u64,
    /// The live frame the session would send once loaded and idle.
    pub live: serde_json::Value,
    /// Receives a message once the session loads, takes mail, or goes.
    pub changed: flume::Receiver<()>,
    _watch: Watch,
}

/// Attempts before an attach gives up on a session that keeps unloading
/// between its lookup and its subscription.
const ATTEMPTS: usize = 8;

/// A test's call at a dormant attach's step, with the id and the step.
#[cfg(test)]
pub(crate) type Hook = Arc<dyn Fn(&str, &str) + Send + Sync>;

/// What the manager keeps of unloaded sessions for their viewers.
#[derive(Default)]
pub(crate) struct Dormancy {
    parked: Mutex<Parking>,
    next_watch: AtomicU64,
    /// Calls between the steps of a dormant attach or of mail to an
    /// unloaded session, to test the windows.
    #[cfg(test)]
    pub(crate) hook: Mutex<Option<Hook>>,
    /// The journal syncs and bytes dormant reads made.
    #[cfg(test)]
    pub(crate) syncs: AtomicU64,
    #[cfg(test)]
    pub(crate) read: AtomicU64,
}
type Watches = HashMap<u64, flume::Sender<()>>;

#[derive(Default)]
struct Parking {
    history: HashMap<String, Parked>,
    /// only IDs with registered watches; listing work follows viewers, not
    /// the number of sessions ever parked or watched.
    watching: BTreeMap<String, Watches>,
}

#[derive(Default)]
struct Parked {
    /// The controller when the session unloaded; a load restores it.
    controller: String,
    synced: Option<Synced>,
}
/// Where the last records of a journal end, for viewers near its end.
const MARKS: usize = 64;
/// Where every this many records end too, for viewers far behind it.
const SPARSE: usize = if cfg!(test) { 16 } else { 1024 };
/// A journal's file, the length known durable, and where some of its
/// records end, as a dormant read or an unload left them. The journal
/// only grows while its session is unloaded, so a mark holds while the
/// file is the same one and as long.
struct Synced {
    file: (u64, u64),
    lineage: String,
    durable: u64,
    /// (records, the byte where the last of them ends), ascending.
    marks: Vec<(u64, u64)>,
    /// The same, for each multiple of `SPARSE` records.
    sparse: Vec<(u64, u64)>,
}
impl Synced {
    fn new(file: (u64, u64), lineage: String) -> Self {
        Self {
            file,
            lineage,
            durable: 0,
            marks: Vec::new(),
            sparse: Vec::new(),
        }
    }

    /// Whether these marks still describe the journal: the same file, no
    /// shorter than any byte they vouch for.
    fn matches(&self, file: (u64, u64), size: u64) -> bool {
        let end = |marks: &[(u64, u64)]| marks.last().map_or(0, |(_, end)| *end);
        self.file == file && self.durable <= size && end(&self.marks).max(end(&self.sparse)) <= size
    }

    /// The last mark at or before cursor `after`, else the start.
    fn base(&self, after: u64) -> (u64, u64) {
        let last = |marks: &[(u64, u64)]| {
            marks
                .iter()
                .rev()
                .find(|(records, _)| *records <= after)
                .copied()
        };
        last(&self.marks)
            .into_iter()
            .chain(last(&self.sparse))
            .max()
            .unwrap_or((0, 0))
    }
    /// How many records a read or the unloaded session found whole: the
    /// marks are only ever set where one ends.
    fn checked(&self) -> u64 {
        let last = |marks: &[(u64, u64)]| marks.last().map_or(0, |(records, _)| *records);
        last(&self.marks).max(last(&self.sparse))
    }
    /// Keep where `records` records end if they are a multiple of `SPARSE`.
    fn sparse(&mut self, records: u64, end: u64) {
        if !records.is_multiple_of(SPARSE as u64) {
            return;
        }
        if let Err(index) = self
            .sparse
            .binary_search_by_key(&records, |(records, _)| *records)
        {
            self.sparse.insert(index, (records, end));
        }
    }
    fn mark(&mut self, records: u64, end: u64) {
        if self.marks.last().is_none_or(|(last, _)| *last < records) {
            self.marks.push((records, end));
        }
        let extra = self.marks.len().saturating_sub(MARKS);
        self.marks.drain(..extra);
    }
}
/// A viewer's watch, removed when the viewer leaves.
struct Watch {
    dormancy: Weak<Dormancy>,
    generation: Weak<AtomicU64>,
    id: String,
    key: u64,
}
impl Drop for Watch {
    fn drop(&mut self) {
        let Some(dormancy) = self.dormancy.upgrade() else {
            return;
        };
        let removed = {
            let mut parked = lock(&dormancy.parked);
            let Some(watches) = parked.watching.get_mut(&self.id) else {
                return;
            };
            let removed = watches.remove(&self.key);
            if watches.is_empty() {
                parked.watching.remove(&self.id);
            }
            removed
        };
        // listings count the viewers of an unloaded session.
        if removed.is_some()
            && let Some(generation) = self.generation.upgrade()
        {
            generation.fetch_add(1, Ordering::Release);
        }
    }
}

impl Dormancy {
    #[cfg(test)]
    pub(crate) fn step(&self, id: &str, step: &str) {
        let hook = lock(&self.hook).clone();
        if let Some(hook) = hook {
            hook(id, step);
        }
    }
    #[cfg(not(test))]
    #[expect(clippy::unused_self, reason = "a hook in tests")]
    pub(crate) fn step(&self, _id: &str, _step: &str) {}
    /// Viewers waiting for `id`'s changes, connected or not yet dropped.
    pub(crate) fn watchers(&self, id: &str) -> usize {
        lock(&self.parked).watching.get(id).map_or(0, |watches| {
            watches
                .values()
                .filter(|sender| !sender.is_disconnected())
                .count()
        })
    }
    /// visit IDs that may have parked viewers; disconnected viewers are
    /// filtered when counting a row, not while gathering candidates.
    pub(super) fn visit_watched(&self, mut visit: impl FnMut(&str)) {
        for id in lock(&self.parked).watching.keys() {
            visit(id);
        }
    }

    /// The controller session `id` had when it unloaded.
    pub(crate) fn controller(&self, id: &str) -> String {
        lock(&self.parked)
            .history
            .get(id)
            .map(|parked| parked.controller.clone())
            .unwrap_or_default()
    }
    /// Keep what an unloaded session's viewers and next load need: call
    /// it under the session's lock, with its journal fully synced.
    pub(crate) fn park(
        &self,
        id: &str,
        controller: &str,
        journal: &Journal,
        metadata: &std::fs::Metadata,
    ) {
        let mut parked = lock(&self.parked);
        let parked = parked.history.entry(id.to_owned()).or_default();
        controller.clone_into(&mut parked.controller);
        let ends = journal.ends();
        let first = ends.len().saturating_sub(MARKS);
        parked.synced = Some(Synced {
            file: (metadata.dev(), metadata.ino()),
            lineage: journal.lineage.clone(),
            durable: journal.size,
            marks: (first..ends.len())
                .map(|index| (index as u64 + 1, ends[index]))
                .collect(),
            sparse: ends
                .iter()
                .enumerate()
                .skip(SPARSE - 1)
                .step_by(SPARSE)
                .map(|(index, end)| (index as u64 + 1, *end))
                .collect(),
        });
    }
}

impl Manager {
    pub(crate) fn open_managed_journal(
        &self,
        id: &str,
    ) -> Result<(Journal, crate::AuthoritativeState)> {
        self.dormancy.step(id, "managed writer open");
        let (mut journal, state) = crate::open_journal(&self.path(id), || {
            // invalidate even if the sync after truncation fails.
            if let Some(parked) = lock(&self.dormancy.parked).history.get_mut(id) {
                parked.synced = None;
            }
            self.signal_changed(id);
        })?;
        self.reconcile_lineage(id, &mut journal);
        Ok((journal, state))
    }

    /// Carry continuity from dormant reads or an unload into a writer.
    fn reconcile_lineage(&self, id: &str, journal: &mut Journal) {
        let changed = {
            let mut parked = lock(&self.dormancy.parked);
            let synced = &mut parked.history.entry(id.to_owned()).or_default().synced;
            if let Some(previous) = synced
                .as_ref()
                .filter(|old| old.matches(journal.file, journal.size))
            {
                journal.lineage.clone_from(&previous.lineage);
                false
            } else {
                synced
                    .replace(Synced::new(journal.file, journal.lineage.clone()))
                    .is_some()
            }
        };
        if changed {
            self.signal_changed(id);
        }
    }

    /// Follow session `id` after cursor `after` without loading it when it
    /// is settled; an unsettled session loads, so recovery and resumed
    /// work record what they must, as before.
    pub fn attach(&self, id: &str, after: u64) -> Result<Attached> {
        validate_id(id)?;
        for _ in 0..ATTEMPTS {
            if self.stopped.load(Ordering::Acquire) {
                return Err(SessionError::closed());
            }
            let loaded = self.loaded(id);
            let session = match loaded {
                Some(session) => session,
                None => match self.attach_unloaded(id, after)? {
                    Ok(dormant) => return Ok(Attached::Dormant(dormant)),
                    Err(Reload::Retry) => continue,
                    Err(Reload::Load) => self.get(id)?,
                },
            };
            match session.subscribe_passive(after) {
                Ok(subscription) => return Ok(Attached::Live(subscription)),
                // unloading or stopping since the lookup.
                Err(error) if error.code == ErrorCode::Closed => {}
                Err(error) => return Err(error),
            }
        }
        Err(SessionError::unavailable(
            "the session kept unloading as it was attached; attach again",
        ))
    }
    /// Read unloaded session `id` from its journal under a reservation of
    /// the id, and watch it; or say to load it or look again.
    fn attach_unloaded(
        &self,
        id: &str,
        after: u64,
    ) -> Result<std::result::Result<Dormant, Reload>> {
        let operation = self.admit(id);
        if lock(&self.sessions).contains_key(id) {
            return Ok(Err(Reload::Retry));
        }
        if self.stopped.load(Ordering::Acquire) {
            return Err(SessionError::closed());
        }
        let reservation = self.operations.reserve(operation, id);
        let running = reservation.run();
        // a fence may have loaded it while this waited for a slot.
        if lock(&self.sessions).contains_key(id) {
            return Ok(Err(Reload::Retry));
        }
        // a session read or unloaded here before has its summary. without
        // one, a turn left open is known from the journal's last bytes,
        // which spares a fold that the load would repeat.
        let known = lock(&self.dormancy.parked)
            .history
            .get(id)
            .is_some_and(|parked| parked.synced.is_some());
        if !known && self.ends_in_message(id) {
            return Ok(Err(Reload::Load));
        }
        // under the reservation, so viewers of one id fold it once.
        let summary = match self.describe(id) {
            Ok(summary) => summary,
            // a deleted session's journal answers as its load does.
            Err(error) if error.code == ErrorCode::NotFound && self.path(id).is_file() => {
                return Ok(Err(Reload::Load));
            }
            Err(error) => return Err(error),
        };
        if summary["settled"] != true {
            // only a close record can carry a legacy reclaim receipt. the
            // writer checks again under lock before repairing a changed tail.
            if matches!(
                summary["status"].as_str(),
                Some("idle" | "running" | "question" | "provisioning")
            ) {
                return Ok(Err(Reload::Load));
            }
            // a fenced archive can still have outstanding work. keep it passive.
            self.dormancy.step(id, "attach reclaim check");
            let mut state = crate::AuthoritativeState::default();
            Journal::fold(&self.path(id), |text, line| {
                state.apply_text(text, &line)?;
                Ok(())
            })?;
            if state.archive_reclaim.is_none() {
                return Ok(Err(Reload::Load));
            }
        }
        self.dormancy.step(id, "described");
        let (changed, watch) = self.watch(id);
        let (replay, next, lineage) = self.read_dormant(id, after)?;
        self.dormancy.step(id, "read");
        // A load can remove the parked controller once we release the ID.
        let controller = self.dormancy.controller(id);
        drop(running);
        drop(reservation);
        self.dormancy.step(id, "released");
        Ok(Ok(Dormant {
            replay: vec![replay.into()],
            next,
            live: frame(
                "live",
                "live",
                json!({"lineage":lineage,"controller":controller,"status":{"activity":""},"text":""}),
            ),
            changed,
            _watch: watch,
        }))
    }
    /// Whether the journal of `id` ends in a message, and so has an open turn:
    /// `State` refuses a message outside one, and a turn's end is a record.
    ///
    /// `encode` sorts a record's keys, and no key of a message's record sorts
    /// after its type. In valid JSON those last bytes can only be the
    /// record's own type, so another writer's order or a torn tail can hide a
    /// message, which costs the fold, but not invent one.
    fn ends_in_message(&self, id: &str) -> bool {
        use std::os::unix::fs::FileExt as _;
        const END: &[u8] = b",\"type\":\"message\"}\n";
        let mut end = [0; END.len()];
        crate::journal::open_bounded_with_metadata(&self.path(id)).is_ok_and(|(file, metadata)| {
            let at = metadata.len().saturating_sub(END.len() as u64);
            file.read_exact_at(&mut end, at).is_ok() && end == END
        })
    }
    /// The records of unloaded session `id` after `after`; call it under
    /// a reservation of the id.
    fn read_dormant(&self, id: &str, after: u64) -> Result<(Vec<u8>, u64, String)> {
        // the length checked against the log's bound: a later one is not.
        let (file, metadata) = crate::journal::open_bounded_with_metadata(&self.path(id))?;
        self.dormancy.step(id, "opened");
        let identity = (metadata.dev(), metadata.ino());
        // taken, not copied: the reservation keeps other reads and parks
        // of the id out until it is back.
        let mut synced = lock(&self.dormancy.parked)
            .history
            .get_mut(id)
            .and_then(|parked| parked.synced.take())
            .filter(|synced| synced.matches(identity, metadata.len()))
            .unwrap_or_else(|| Synced::new(identity, crate::new_id()));
        let read = (|| {
            // a writer that stopped, or a mail write whose sync failed, can
            // leave bytes no sync made durable.
            if metadata.len() > synced.durable {
                crate::journal::sync(&file)?;
                #[cfg(test)]
                self.dormancy.syncs.fetch_add(1, Ordering::Relaxed);
                synced.durable = metadata.len();
            }
            self.dormancy.step(id, "synced");
            // a viewer reads from the last mark it has passed.
            let (base, offset) = synced.base(after);
            let checked = synced.checked();
            let (replay, next, end) =
                // bytes appended after the sync are not durable: the next
                // read syncs and returns them.
                Journal::read_records(&file, offset, synced.durable, base, after, checked, |records, end| {
                    synced.sparse(records, end);
                })?;
            #[cfg(test)]
            self.dormancy
                .read
                .fetch_add(metadata.len() - offset, Ordering::Relaxed);
            synced.mark(next, end);
            Ok((replay, next, synced.lineage.clone()))
        })();
        lock(&self.dormancy.parked)
            .history
            .entry(id.to_owned())
            .or_default()
            .synced = Some(synced);
        read
    }
    /// A receiver that gets a message once session `id` changes.
    fn watch(&self, id: &str) -> (flume::Receiver<()>, Watch) {
        let (sender, receiver) = flume::bounded(1);
        let key = self.dormancy.next_watch.fetch_add(1, Ordering::Relaxed);
        lock(&self.dormancy.parked)
            .watching
            .entry(id.to_owned())
            .or_default()
            .insert(key, sender);
        self.generation.fetch_add(1, Ordering::Release);
        let watch = Watch {
            dormancy: Arc::downgrade(&self.dormancy),
            generation: Arc::downgrade(&self.generation),
            id: id.to_owned(),
            key,
        };
        (receiver, watch)
    }
    /// Signal the viewers waiting for `id`: it loaded, took mail, or went.
    /// Each attaches again from its cursor.
    pub(crate) fn signal_changed(&self, id: &str) {
        let waiting = lock(&self.dormancy.parked).watching.remove(id);
        self.wake_parked(waiting);
    }

    fn wake_parked(&self, waiting: Option<Watches>) {
        let Some(waiting) = waiting else { return };
        self.generation.fetch_add(1, Ordering::Release);
        for sender in waiting.into_values() {
            let _ = sender.try_send(());
        }
    }

    /// Session `id` loaded or went: its viewers attach again, and what
    /// was parked for it goes.
    pub(crate) fn release_parked(&self, id: &str) {
        let (history, waiting) = {
            let mut parked = lock(&self.dormancy.parked);
            (parked.history.remove(id), parked.watching.remove(id))
        };
        self.wake_parked(waiting);
        drop(history);
    }
}

#[cfg(test)]
#[test]
fn parked_watches_outlive_stale_guards_but_not_the_last_viewer() {
    let root = std::env::temp_dir().join(format!("ev-parked-watch-{}", crate::new_id()));
    let manager = Manager::open(crate::tests::private_config(root.join("sessions"))).unwrap();
    let id = crate::new_id();
    let dormant = &manager.dormancy;
    lock(&dormant.parked).history.insert(
        id.clone(),
        Parked {
            controller: "owner".into(),
            synced: None,
        },
    );
    let watched = || {
        let mut ids = Vec::new();
        dormant.visit_watched(|id| ids.push(id.to_owned()));
        ids
    };
    let (receiver, stale) = manager.watch(&id);
    manager.signal_changed(&id);
    assert_eq!(receiver.try_recv(), Ok(()));
    assert_eq!(watched(), [] as [String; 0]);

    let (_receiver, current) = manager.watch(&id);
    let (disconnected, other) = manager.watch(&id);
    drop(disconnected);
    let generation = manager.listing_generation();
    drop(stale);
    assert_eq!(manager.listing_generation(), generation);
    assert_eq!(dormant.watchers(&id), 1);
    assert_eq!(watched(), std::slice::from_ref(&id));
    drop(other);
    assert_eq!(watched(), std::slice::from_ref(&id));
    drop(current);
    assert_eq!(watched(), [] as [String; 0]);
    assert_eq!(dormant.controller(&id), "owner");
    manager.release_parked(&id);
    assert_eq!(dormant.controller(&id), "");
    manager.shutdown().unwrap();
    std::fs::remove_dir_all(root).unwrap();
}

/// Why an attach does not read an unloaded session.
enum Reload {
    /// It loaded meanwhile; look again.
    Retry,
    /// Loading it may record something, or its load answers best.
    Load,
}
