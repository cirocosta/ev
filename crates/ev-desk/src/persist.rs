//! What the window remembers between launches, bridged to `record`: the
//! sidebar's width and visibility, the open tabs and the active one, and
//! for each session the scroll anchor (a row id and an offset, or the
//! tail), the folds the reader chose, and the unsent draft.
//!
//! The UI thread never serializes and never writes. It hands small values
//! to a shared model (`set_*`, which allocate nothing when a value only
//! changes); a thread of its own wakes when the model is dirty, waits a
//! moment so a burst of changes becomes one write, builds the bytes, and
//! gives them to the debounced `Recorder`. [`Persist::flush`] writes
//! everything now, for quitting.
//!
//! Compatibility with the old viewer: `view-layout.json` and the
//! workbench keep their shapes, and fields this version does not know
//! survive a rewrite. Native column placement is resolved after resources
//! register. Legacy flat setters remain available for older callers.

use std::collections::BTreeMap;
use std::io;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, TryLockError};
use std::thread::JoinHandle;
use std::time::Duration;

use ev_live::SessionKey;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::feed::{Folds, Restore};
use crate::record::Seen;
use crate::record::layout::Compact;
use crate::record::recorder::Receipt;
use crate::record::workbench::{
    self, Anchor, Column, Draft, Loaded, OpenFile, OpenView, SavedChip, SessionState, Tab,
    WorkbenchFile,
};
use crate::record::{Layout, Recorder, Records, atomic, draft_payload};

#[cfg(all(target_os = "macos", feature = "perf"))]
pub(crate) mod measure;

#[cfg(all(target_os = "macos", feature = "perf"))]
use ev_host::mac::measurement_now;

/// How long the model waits for a burst of changes to end before it hands
/// the bytes to the recorder, which writes them `record::DELAY` (750 ms)
/// after the first: a change reaches the disk about 750 ms after it was
/// made, as the product's does.
const COALESCE: Duration = Duration::from_millis(10);

pub(crate) fn record_key(key: &SessionKey) -> workbench::SessionKey {
    workbench::SessionKey(key.machine.to_string(), key.id.to_string())
}

fn live_key(key: &workbench::SessionKey) -> SessionKey {
    SessionKey::new(&key.0, &key.1)
}

/// What the records said at launch.
#[derive(Debug)]
pub struct Restored {
    /// The sidebar's width.
    pub sidebar_width: f32,
    /// Whether the sidebar shows.
    pub sidebar_open: bool,
    /// The open tabs, left to right.
    pub tabs: Vec<SessionKey>,
    /// The index of the active tab.
    pub active: Option<usize>,
    /// The file tabs that were open, left to right.
    pub files: Vec<OpenFile>,
    /// The Files and Details views that were open, and any kind this
    /// version does not know, left to right.
    pub views: Vec<OpenView>,
    /// The terminals the workbench keeps, as `(session, id)`: the tabs
    /// restore by attaching to these, never by starting a shell.
    pub terminals: Vec<(SessionKey, String)>,
    /// The index in `terminals` of the one that was on screen.
    pub terminal_active: Option<usize>,
    /// Native column placement, resolved after resources register.
    pub workbench: workbench::Workbench,
    /// Whether activity groups start collapsed in every session.
    pub compact: Compact,
    /// When the reader last saw each session.
    pub seen: Seen,
    /// What Home last picked.
    pub home: Option<workbench::HomePicks>,
    pub(crate) home_draft: Option<Result<crate::start::durable::Payload<'static>, String>>,
    sessions: FxHashMap<SessionKey, Remembered>,
    saved_sessions: workbench::Sessions,
    saved_drafts: Option<(Records, BTreeMap<String, Draft>)>,
}

#[derive(Debug)]
struct Remembered {
    view: Restore,
    // A folds update or closing a placeholder must not replace a payload.
    draft_known: bool,
}

impl Restored {
    /// Nothing remembered: the defaults.
    pub fn empty() -> Self {
        let layout = Layout::default();
        Self {
            sidebar_width: layout.sidebar,
            sidebar_open: layout.sidebar_open,
            tabs: Vec::new(),
            active: None,
            files: Vec::new(),
            views: Vec::new(),
            terminals: Vec::new(),
            terminal_active: None,
            workbench: workbench::Workbench::default(),
            compact: Compact::default(),
            seen: Seen::new(chrono::Utc::now().fixed_offset()),
            home: None,
            home_draft: None,
            sessions: FxHashMap::default(),
            saved_sessions: workbench::Sessions::default(),
            saved_drafts: None,
        }
    }

    /// Keeps what the reader left in the box of `key` when its tab closed,
    /// so that a reopen in this run starts from it and not from what the
    /// records held at launch.
    pub(crate) fn leave(
        &mut self,
        key: &SessionKey,
        draft: &str,
        unavailable: bool,
        chips: Vec<SavedChip>,
    ) {
        let entry = self.remembered(key);
        draft.clone_into(&mut entry.view.draft);
        entry.view.draft_unavailable = unavailable;
        entry.view.attachments = chips;
        entry.draft_known |= !unavailable;
    }

    fn remembered(&mut self, key: &SessionKey) -> &mut Remembered {
        let saved = &self.saved_sessions;
        self.sessions
            .entry(key.clone())
            .or_insert_with(|| Remembered {
                view: restore_session(saved.get(&record_key(key)), None),
                draft_known: false,
            })
    }

    pub(crate) fn pin_start_route(&mut self, key: &SessionKey, route: ev_live::DirectoryRoute) {
        self.remembered(key).view.start_route = Some(route);
    }

    pub(crate) fn start_route(&self, key: &SessionKey) -> Option<&ev_live::DirectoryRoute> {
        self.sessions.get(key)?.view.start_route.as_ref()
    }

    fn saved_draft(&self, key: &SessionKey) -> Option<(&Records, &Draft)> {
        if self
            .sessions
            .get(key)
            .is_some_and(|entry| entry.draft_known)
        {
            return None;
        }
        let (records, drafts) = self.saved_drafts.as_ref()?;
        Some((records, drafts.get(&record_key(key).name())?))
    }

    pub(crate) fn payload(&self, key: &SessionKey) -> Option<(&Records, &Draft)> {
        self.saved_draft(key)
            .filter(|(_, draft)| matches!(draft, Draft::Payload(_)))
    }

    pub(crate) fn has_saved_work(&self, key: &SessionKey) -> bool {
        let attachments_or_cached = self.sessions.get(key).map_or_else(
            || {
                self.saved_sessions
                    .get(&record_key(key))
                    .is_some_and(|s| !s.attachments.is_empty())
            },
            |entry| {
                !entry.view.attachments.is_empty()
                    || entry.view.draft_unavailable
                    || !entry.view.draft.trim().is_empty()
            },
        );
        attachments_or_cached
            || self.saved_draft(key).is_some_and(|(_, draft)| match draft {
                Draft::Inline(text) => !text.trim().is_empty(),
                // The reference cannot tell us whether the text trims to empty.
                Draft::Payload(_) => true,
            })
    }

    /// Where to put the reader of `key`, including draft bytes. May read disk.
    pub fn session(&self, key: &SessionKey) -> Restore {
        self.session_with(key, |records, draft| {
            draft_payload::load(records, draft).ok()
        })
    }

    /// Frame-safe restore: an unresolved payload is a placeholder, not a clear.
    pub(crate) fn session_for_tab(&self, key: &SessionKey) -> Restore {
        self.session_with(key, |_, draft| match draft {
            Draft::Inline(text) => Some(text.clone()),
            Draft::Payload(_) => None,
        })
    }

    fn session_with(
        &self,
        key: &SessionKey,
        text: impl FnOnce(&Records, &Draft) -> Option<String>,
    ) -> Restore {
        let mut view = self.sessions.get(key).map_or_else(
            || restore_session(self.saved_sessions.get(&record_key(key)), None),
            |entry| entry.view.clone(),
        );
        if let Some((records, draft)) = self.saved_draft(key) {
            let text = text(records, draft);
            view.draft_unavailable = text.is_none();
            view.draft = text.unwrap_or_default();
        }
        view
    }

    pub(crate) fn remember_folds(
        &mut self,
        key: &SessionKey,
        tab: &crate::feed::FeedTab,
        compact: Compact,
    ) {
        let entry = &mut self.remembered(key).view;
        entry.expanded = tab.folds().expanded.iter().copied().collect();
        entry.collapsed = tab.folds().collapsed.iter().copied().collect();
        // a reopen in this run reads the place the reader left, as a
        // relaunch does
        entry.anchor = match tab.anchor() {
            ev_ui::surface::Anchor::Row { id, offset } => Some((id, offset)),
            ev_ui::surface::Anchor::Tail => None,
        };
        entry.follow = tab.following();
        (entry.compact, entry.group_fold_epoch) = compact.stamp();
        entry
            .pending_group_reset
            .clone_from(tab.pending_group_reset());
    }
}

#[derive(Clone, Default)]
struct PerSession {
    /// Where the feed is scrolled to (`None`: the tail), and whether the
    /// reader follows its end: an intent, apart from where the view is.
    /// A session never on screen in this run has none, and the record
    /// keeps what it says.
    place: Option<(Option<(u64, f32)>, bool)>,
    folds: Option<SavedFolds>,
    /// The draft was set this run: the record follows it, an empty one
    /// removing the entry.
    draft: Option<Arc<str>>,
    /// The chips were set this run: the record follows them.
    chips: Option<Vec<SavedChip>>,
}

#[derive(PartialEq, Clone)]
struct SavedFolds {
    compact: Compact,
    folds: Arc<Folds>,
    pending_group_reset: Arc<FxHashSet<u64>>,
}

impl SavedFolds {
    fn apply(&self, state: &mut SessionState) {
        state.folds.expanded = self.folds.expanded.iter().copied().collect();
        state.folds.collapsed = self.folds.collapsed.iter().copied().collect();
        (state.compact, state.group_fold_epoch) = self.compact.stamp();
        state.pending_group_reset = self.pending_group_reset.iter().copied().collect();
    }

    fn snapshot(tab: &crate::feed::FeedTab, compact: Compact) -> Self {
        Self {
            compact,
            folds: tab.folds(),
            pending_group_reset: Arc::new(tab.pending_group_reset().clone()),
        }
    }
}

// independent switches of the model, not a state machine
#[allow(clippy::struct_excessive_bools)]
struct Model {
    layout: Layout,
    seen: Seen,
    /// `seen` has to be written. A session on screen is marked every two
    /// seconds, which must not write the workbench.
    seen_dirty: bool,
    file: WorkbenchFile,
    home_draft: Option<Arc<String>>,
    placement: Option<workbench::Workbench>,
    placement_changed: bool,
    claimed: Vec<Tab>,
    tabs: Vec<SessionKey>,
    active: Option<usize>,
    files: Vec<OpenFile>,
    views: Vec<OpenView>,
    terminals: Vec<(SessionKey, String)>,
    terminal_active: Option<usize>,
    sessions: FxHashMap<SessionKey, PerSession>,
    dirty: bool,
    generation: u64,
    stop: bool,
}

struct Shared {
    model: Mutex<Model>,
    /// Held by a write from its snapshot through its enqueue, so the
    /// thread's pass and `flush` hand their bytes to the recorder in the
    /// order they took them and the newest stays on disk. A setter never
    /// takes it: only the writers wait on each other.
    turn: Mutex<()>,
    wake: Condvar,
    // The generation belongs to the snapshot, not the time its receipt resolves.
    workbench_write: Mutex<Option<(u64, Result<Receipt, io::Error>)>>,
    drafts: Arc<Mutex<DraftState>>,
    #[cfg(all(target_os = "macos", feature = "perf"))]
    trace: Option<Arc<measure::Trace>>,
    #[cfg(test)]
    gate: Gate,
    #[cfg(test)]
    save_probe: Mutex<Option<SaveProbe>>,
}

#[cfg(test)]
struct SaveProbe {
    measured: std::sync::mpsc::Sender<(Duration, Duration, Duration)>,
    release: Option<std::sync::mpsc::Sender<()>>,
}

/// A test's hold on the background writer between its snapshot and its
/// enqueue, and the mark `flush` leaves once its place in the order of
/// writes is decided: a test orders a write of the window against the
/// writer's pass without a sleep.
#[cfg(test)]
#[derive(Default)]
struct Gate {
    state: Mutex<GateState>,
    changed: Condvar,
}

#[cfg(test)]
#[derive(Default)]
struct GateState {
    hold: bool,
    held: bool,
    flush: bool,
}

#[cfg(test)]
impl Gate {
    fn state(&self) -> MutexGuard<'_, GateState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn wait_until(&self, done: impl Fn(&GateState) -> bool) {
        let mut state = self.state();
        while !done(&state) {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }

    fn set(&self, change: impl FnOnce(&mut GateState)) {
        change(&mut self.state());
        self.changed.notify_all();
    }

    /// `flush` has its place in the order of writes: it waits for the
    /// turn the writer holds, or it handed its bytes on.
    fn placed(&self) {
        if std::thread::current().name() != Some("persist") {
            self.set(|state| state.flush = true);
        }
    }

    /// The background writer, after its snapshot: waits while held.
    fn pass(&self, has_work: bool) {
        if !has_work || std::thread::current().name() != Some("persist") {
            return;
        }
        let mut state = self.state();
        if !state.hold {
            return;
        }
        state.held = true;
        self.changed.notify_all();
        while state.hold {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The window's memory.
pub struct Persist {
    shared: Arc<Shared>,
    recorder: Arc<Recorder>,
    records: Records,
    thread: Option<JoinHandle<()>>,
}

impl Persist {
    pub(crate) fn fork_directory(&self) -> std::path::PathBuf {
        self.records.fork_intents()
    }

    pub(crate) fn question_directory(&self) -> std::path::PathBuf {
        self.records.question_operations()
    }

    /// Reads the records of `records` and starts the writer.
    pub fn open(records: Records) -> std::io::Result<(Self, Restored)> {
        Self::open_inner(
            records,
            crate::record::DELAY,
            #[cfg(all(target_os = "macos", feature = "perf"))]
            None,
        )
    }

    #[cfg(all(target_os = "macos", feature = "perf"))]
    pub(crate) fn open_measured(
        records: Records,
        trace: Arc<measure::Trace>,
    ) -> std::io::Result<(Self, Restored)> {
        Self::open_inner(records, crate::record::DELAY, Some(trace))
    }

    fn open_inner(
        records: Records,
        delay: std::time::Duration,
        #[cfg(all(target_os = "macos", feature = "perf"))] trace: Option<Arc<measure::Trace>>,
    ) -> std::io::Result<(Self, Restored)> {
        let crate::record::OpenWorkbench {
            loaded,
            layout,
            mut seen,
            writer_lock,
        } = records.open_workbench()?;
        let recorder = Recorder::with_workbench_lock(delay, writer_lock)?;
        let (mut file, set_aside) = match loaded {
            Loaded::Empty => (WorkbenchFile::default(), false),
            Loaded::Ready(file) => (*file, false),
            Loaded::Unusable(why) => {
                eprintln!(
                    "ev-view: {}: {why}; starting without saved tabs",
                    records.workbench().display()
                );
                (WorkbenchFile::default(), true)
            }
        };
        seen.prune(chrono::Utc::now().fixed_offset());
        let mut restored = restored(&records, &layout, &file);
        let drafts = Arc::new(Mutex::new(DraftState {
            committed: std::mem::take(&mut file.content.drafts),
            saved: BTreeMap::new(),
            home: None,
            set_aside,
            #[cfg(test)]
            before_publish: None,
        }));
        restored.seen = seen.clone();
        let model = Model {
            layout,
            seen,
            seen_dirty: false,
            file,
            home_draft: None,
            placement: None,
            placement_changed: false,
            claimed: Vec::new(),
            tabs: restored.tabs.clone(),
            active: restored.active,
            files: restored.files.clone(),
            views: restored.views.clone(),
            terminals: restored.terminals.clone(),
            terminal_active: restored.terminal_active,
            sessions: restored
                .sessions
                .iter()
                .map(|(key, r)| {
                    (
                        key.clone(),
                        PerSession {
                            place: Some((r.view.anchor, r.view.follow)),
                            ..PerSession::default()
                        },
                    )
                })
                .collect(),
            dirty: false,
            generation: 0,
            stop: false,
        };
        let shared = Arc::new(Shared {
            model: Mutex::new(model),
            turn: Mutex::new(()),
            wake: Condvar::new(),
            workbench_write: Mutex::new(None),
            drafts,
            #[cfg(all(target_os = "macos", feature = "perf"))]
            trace,
            #[cfg(test)]
            gate: Gate::default(),
            #[cfg(test)]
            save_probe: Mutex::default(),
        });
        let recorder = Arc::new(recorder);
        let thread = std::thread::Builder::new().name("persist".into()).spawn({
            let (shared, recorder, records) =
                (Arc::clone(&shared), Arc::clone(&recorder), records.clone());
            move || writer(&shared, &recorder, &records)
        })?;
        Ok((
            Self {
                shared,
                recorder,
                records,
                thread: Some(thread),
            },
            restored,
        ))
    }

    /// Remembers the sidebar's width and visibility.
    pub fn layout(&self, width: f32, open: bool) {
        let mut model = lock(&self.shared.model);
        if (model.layout.sidebar - width).abs() > 0.5 || model.layout.sidebar_open != open {
            model.layout.sidebar = width;
            model.layout.sidebar_open = open;
            self.touch(model);
        }
    }

    /// Remembers that the reader saw the session as of `at`.
    pub fn see(&self, key: &SessionKey, at: chrono::DateTime<chrono::FixedOffset>) {
        let mut model = lock(&self.shared.model);
        if model.seen.mark(&key.machine, &key.id, at) {
            self.touch_seen(model);
        }
    }

    /// Makes the turn of `key` that ended at `ended` unread again.
    pub fn unsee(&self, key: &SessionKey, ended: chrono::DateTime<chrono::FixedOffset>) {
        let mut model = lock(&self.shared.model);
        model.seen.forget(&key.machine, &key.id, Some(ended));
        self.touch_seen(model);
    }

    /// Remembers the open tabs and the active one.
    pub fn tabs<'a>(&self, keys: impl Iterator<Item = &'a SessionKey>, active: Option<usize>) {
        let mut model = lock(&self.shared.model);
        let keys: Vec<SessionKey> = keys.cloned().collect();
        if model.tabs != keys || model.active != active {
            model.tabs = keys;
            model.active = active;
            self.touch(model);
        }
    }

    /// Remembers the open file tabs. Only what changed is written.
    pub fn files(&self, files: &[OpenFile]) {
        let mut model = lock(&self.shared.model);
        if model.files != files {
            model.files = files.to_vec();
            self.touch(model);
        }
    }

    /// A successfully registered reference stays claimed after it closes.
    pub(crate) fn claim(&self, tab: Tab) {
        let mut model = lock(&self.shared.model);
        if !model.claimed.iter().any(|one| same_placement(one, &tab)) {
            model.claimed.push(tab);
            if model.placement_changed {
                self.touch(model);
            }
        }
    }

    /// Remember the projection without replacing the on-disk layout on startup.
    pub(crate) fn placement_baseline(&self, placement: workbench::Workbench) {
        lock(&self.shared.model).placement = Some(placement);
    }

    /// Projects live placement once per arrangement change, never per frame.
    pub(crate) fn arrangement(&self, placement: workbench::Workbench) {
        let mut model = lock(&self.shared.model);
        if model.placement.as_ref() != Some(&placement) {
            model.placement = Some(placement);
            model.placement_changed = true;
            self.touch(model);
        }
    }

    /// Remembers the open Files and Details views, and the kinds this
    /// version does not know. Only what changed is written.
    pub fn views(&self, views: &[OpenView]) {
        let mut model = lock(&self.shared.model);
        if model.views != views {
            model.views = views.to_vec();
            self.touch(model);
        }
    }

    /// Remembers the terminals the workbench keeps and the one on screen
    /// (an index into `terminals`). The ids are what a restart attaches
    /// to; one stays here until the server answered its close.
    pub fn terminals<'a>(
        &self,
        terminals: impl Iterator<Item = (&'a SessionKey, &'a str)>,
        shown: Option<usize>,
    ) {
        let mut model = lock(&self.shared.model);
        let terminals: Vec<(SessionKey, String)> = terminals
            .map(|(key, id)| (key.clone(), id.to_owned()))
            .collect();
        if model.terminals != terminals || model.terminal_active != shown {
            model.terminals = terminals;
            model.terminal_active = shown;
            self.touch(model);
        }
    }

    /// Remembers where `key`'s feed is scrolled to (`None`: the tail).
    /// It does not wait for the writer: it returns false when the model
    /// is busy, and the caller tries again with the next frame.
    pub fn anchor(&self, key: &SessionKey, anchor: Option<(u64, f32)>, follow: bool) -> bool {
        let mut model = match self.shared.model.try_lock() {
            Ok(model) => model,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return false,
        };
        let place = Some((anchor, follow));
        if (model.sessions.get(key)).is_some_and(|entry| entry.place == place) {
            return true;
        }
        model.sessions.entry(key.clone()).or_default().place = place;
        self.touch(model);
        true
    }

    /// Saves the bulk preference and current tabs' folds in one workbench write.
    pub(crate) fn compact<'a>(
        &self,
        compact: Compact,
        tabs: impl Iterator<Item = (&'a SessionKey, &'a crate::feed::FeedTab)>,
    ) {
        let tabs: Vec<_> = tabs
            .map(|(key, tab)| (key, SavedFolds::snapshot(tab, compact)))
            .collect();
        let mut model = lock(&self.shared.model);
        model.file.content.state.activity_groups = Some(compact);
        for (key, folds) in tabs {
            save_folds(&mut model, key, folds);
        }
        self.touch(model);
    }

    /// Stage a bounded replacement, or explicitly clear the old reference.
    pub(crate) fn home_draft(&self, encoded: Option<String>) {
        let mut model = lock(&self.shared.model);
        if model.home_draft.as_deref() == encoded.as_ref()
            && (encoded.is_some() || !model.file.content.extra.contains_key(HOME_DRAFT))
        {
            return;
        }
        model.home_draft = encoded.map(Arc::new);
        model.file.content.extra.remove(HOME_DRAFT);
        self.touch(model);
    }

    /// Remembers what Home picked, so a relaunch starts from it.
    pub(crate) fn home(&self, picks: &workbench::HomePicks) {
        let mut model = lock(&self.shared.model);
        if model.file.content.state.home.as_ref() != Some(picks) {
            model.file.content.state.home = Some(picks.clone());
            self.touch(model);
        }
    }

    /// Remembers the folds the reader chose in `key`.
    pub(crate) fn folds(&self, key: &SessionKey, tab: &crate::feed::FeedTab, compact: Compact) {
        let folds = SavedFolds::snapshot(tab, compact);
        let mut model = lock(&self.shared.model);
        if save_folds(&mut model, key, folds) {
            self.touch(model);
        }
    }

    /// Remembers the unsent message of `key`; an empty one forgets it.
    pub fn draft(&self, key: &SessionKey, text: &str) {
        let mut model = lock(&self.shared.model);
        let entry = model.sessions.entry(key.clone()).or_default();
        if entry.draft.as_deref() != Some(text) {
            entry.draft = Some(Arc::from(text));
            self.touch(model);
        }
    }

    /// Remembers the images above the box of `key`: the record keeps what
    /// it takes to send them again, never their bytes.
    pub fn chips(&self, key: &SessionKey, chips: Vec<SavedChip>) {
        let mut model = lock(&self.shared.model);
        let entry = model.sessions.entry(key.clone()).or_default();
        if entry.chips.as_ref() != Some(&chips) {
            entry.chips = Some(chips);
            self.touch(model);
        }
    }

    fn touch(&self, mut model: MutexGuard<'_, Model>) {
        model.dirty = true;
        model.generation = model
            .generation
            .checked_add(1)
            .expect("workbench generation");
        drop(model);
        self.shared.wake.notify_one();
    }

    fn touch_seen(&self, mut model: MutexGuard<'_, Model>) {
        model.seen_dirty = true;
        drop(model);
        self.shared.wake.notify_one();
    }

    /// Writes everything now and waits for the files when quitting.
    /// An in-flight writer pass gets its turn through enqueue before
    /// flush takes a newer snapshot.
    pub fn flush(&self) -> Result<(), crate::record::FlushError> {
        self.flush_handle().flush_generation().1
    }

    pub(crate) fn generation(&self) -> u64 {
        lock(&self.shared.model).generation
    }

    pub(crate) fn retire_saved(self) {
        std::thread::spawn(move || {
            let mut persist = self;
            persist.stop_writer();
        });
    }

    pub(crate) fn flush_handle(&self) -> FlushHandle {
        FlushHandle {
            shared: Arc::clone(&self.shared),
            recorder: Arc::clone(&self.recorder),
            records: self.records.clone(),
        }
    }

    pub(crate) fn blocks_exit(&self, error: &crate::record::FlushError) -> bool {
        let path = self.records.workbench();
        error.timed_out || error.failures.iter().any(|failure| failure.path == path)
    }

    /// Whether the latest attempt to save the workbench has failed.
    pub fn failed(&self) -> bool {
        workbench_failure(&self.shared).is_some()
    }
}

/// Access to the serialized write/barrier without ownership of the writer thread.
pub(crate) struct FlushHandle {
    shared: Arc<Shared>,
    recorder: Arc<Recorder>,
    records: Records,
}

impl FlushHandle {
    #[cfg(all(target_os = "macos", feature = "probe"))]
    fn hold_quit_probe(&self) {
        let Some(root) = std::env::var_os("EV_DESK_QUIT_PROBE") else {
            return;
        };
        let root = std::path::PathBuf::from(root);
        // Only a disposable workbench rooted under the explicit probe directory.
        if !root.is_absolute() || !self.records.workbench().starts_with(root.join("state")) {
            return;
        }
        let hold = root.join("hold-write");
        if !hold.is_file() {
            return;
        }
        eprintln!(
            "Desk quit probe: write held; remove {} to release",
            hold.display()
        );
        let until = std::time::Instant::now() + Duration::from_secs(60);
        while hold.is_file() && std::time::Instant::now() < until {
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    pub(crate) fn flush_generation(&self) -> (u64, Result<(), crate::record::FlushError>) {
        #[cfg(test)]
        if let Err(TryLockError::WouldBlock) = self.shared.turn.try_lock() {
            self.shared.gate.placed();
        }
        let _turn = lock(&self.shared.turn);
        #[cfg(all(target_os = "macos", feature = "probe"))]
        self.hold_quit_probe();
        write_now(
            &self.shared,
            &self.recorder,
            workbench_failure(&self.shared).is_some(),
            &self.records,
            #[cfg(all(target_os = "macos", feature = "perf"))]
            None,
        );
        #[cfg(test)]
        self.shared.gate.placed();
        let mut result = self.recorder.flush();
        let (generation, durable) = lock(&self.shared.workbench_write).as_ref().map_or(
            (0, false),
            |(generation, receipt)| {
                (
                    *generation,
                    matches!(
                        receipt.as_ref().ok().and_then(Receipt::result),
                        Some(Ok(()))
                    ),
                )
            },
        );
        if durable && let Err(error) = &mut result {
            let path = self.records.workbench();
            error.failures.retain(|failure| failure.path != path);
            if error.failures.is_empty() && error.omitted_failures == 0 && !error.timed_out {
                result = Ok(());
            }
        }
        if let Some(cause) = workbench_failure(&self.shared) {
            let mut error = result.err().unwrap_or(crate::record::FlushError {
                failures: Vec::new(),
                omitted_failures: 0,
                timed_out: false,
            });
            error.include_workbench(crate::record::Failure {
                path: self.records.workbench(),
                error: cause,
            });
            return (generation, Err(error));
        }
        (generation, result)
    }
}

fn workbench_failure(shared: &Shared) -> Option<io::Error> {
    fn copy_error(error: &io::Error) -> io::Error {
        error.raw_os_error().map_or_else(
            || io::Error::new(error.kind(), error.to_string()),
            io::Error::from_raw_os_error,
        )
    }
    match &*lock(&shared.workbench_write) {
        Some((_, Err(error))) => Some(copy_error(error)),
        Some((_, Ok(receipt))) => receipt
            .result()
            .and_then(Result::err)
            .as_deref()
            .map(copy_error),
        None => None,
    }
}

impl Persist {
    fn stop_writer(&mut self) {
        {
            let mut model = lock(&self.shared.model);
            model.stop = true;
        }
        self.shared.wake.notify_one();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for Persist {
    fn drop(&mut self) {
        if !lock(&self.shared.model).stop {
            self.stop_writer();
            // the writer's last pass may have been cut short by `stop`
            let _ = self.flush();
        }
    }
}

/// The thread: sleeps until the model is dirty, waits for a burst to
/// end, writes.
fn writer(shared: &Shared, recorder: &Recorder, records: &Records) {
    loop {
        {
            let mut model = lock(&shared.model);
            while !model.dirty && !model.seen_dirty && !model.stop {
                model = shared
                    .wake
                    .wait(model)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            if model.stop {
                return;
            }
        }
        std::thread::sleep(COALESCE);
        let _turn = lock(&shared.turn);
        write_now(
            shared,
            recorder,
            false,
            records,
            #[cfg(all(target_os = "macos", feature = "perf"))]
            shared.trace.as_deref(),
        );
    }
}

/// Takes an owned workbench snapshot under the model lock and encodes it
/// after releasing that lock. The writer turn preserves snapshot order
/// through enqueue (issue #896).
fn write_now(
    shared: &Shared,
    recorder: &Recorder,
    retry: bool,
    records: &Records,
    #[cfg(all(target_os = "macos", feature = "perf"))] trace: Option<&measure::Trace>,
) {
    #[cfg(all(target_os = "macos", feature = "perf"))]
    let mut timing = trace.map(|_| measure::WritePass {
        requested: measurement_now(),
        ..measure::WritePass::default()
    });
    let (seen, workbench) = {
        let mut model = lock(&shared.model);
        #[cfg(all(target_os = "macos", feature = "perf"))]
        if let Some(timing) = &mut timing {
            timing.locked = measurement_now();
        }
        let seen = std::mem::take(&mut model.seen_dirty)
            .then(|| serde_json::to_vec(&model.seen).ok())
            .flatten();
        let changed = std::mem::take(&mut model.dirty);
        let workbench = (changed || retry).then(|| {
            let layout = serde_json::to_vec(&model.layout).ok();
            let folds: Vec<_> = model
                .sessions
                .iter()
                .filter_map(|(key, entry)| Some((record_key(key), entry.folds.as_ref()?.clone())))
                .collect();
            (
                model.generation,
                layout,
                merged(&model),
                draft_updates(&model),
                folds,
                model.home_draft.clone(),
            )
        });
        #[cfg(all(target_os = "macos", feature = "perf"))]
        if let Some(timing) = &mut timing {
            timing.before_unlock = measurement_now();
        }
        (seen, workbench)
    };
    #[cfg(test)]
    shared.gate.pass(seen.is_some() || workbench.is_some());
    if let Some(bytes) = seen {
        let _ = recorder.put(&records.seen(), bytes);
    }
    let Some((generation, layout, mut file, updates, folds, home_draft)) = workbench else {
        return;
    };
    let path = records.workbench();
    let destination = records.clone();
    let drafts = Arc::clone(&shared.drafts);
    #[cfg(test)]
    let (probe, release) = lock(&shared.save_probe)
        .take()
        .map_or((None, None), |probe| {
            (
                Some((std::time::Instant::now(), probe.measured)),
                probe.release,
            )
        });
    let outcome = recorder.transact(&path, move || {
        use atomic::sync_directory;
        #[cfg(test)]
        let started = probe.as_ref().map(|_| std::time::Instant::now());
        for (key, saved) in folds {
            saved.apply(file.content.state.sessions.entry(&key));
        }
        #[cfg(test)]
        if let Some((submitted, measured)) = probe {
            let mut sync_elapsed = Duration::ZERO;
            let result = lock(&drafts).save(&destination, file, updates, home_draft, |path| {
                let start = std::time::Instant::now();
                let result = sync_directory(path);
                sync_elapsed = start.elapsed();
                result
            });
            let finished = std::time::Instant::now();
            let _ = measured.send((
                finished - submitted,
                finished - started.unwrap(),
                sync_elapsed,
            ));
            return result;
        }
        lock(&drafts).save(&destination, file, updates, home_draft, sync_directory)
    });
    #[cfg(all(target_os = "macos", feature = "perf"))]
    if let (Some(trace), Some(mut timing), true) = (trace, timing, outcome.is_ok()) {
        timing.enqueued = measurement_now();
        trace.record(timing);
    }
    *lock(&shared.workbench_write) = Some((generation, outcome.map_err(io::Error::other)));
    if let Some(bytes) = layout {
        let _ = recorder.put(&records.layout(), bytes);
    }
    #[cfg(test)]
    if let Some(release) = release {
        release
            .send(())
            .expect("recorder gate must be active through enqueue");
    }
}

fn draft_updates(model: &Model) -> Vec<(String, Arc<str>)> {
    model
        .sessions
        .iter()
        .filter_map(|(key, entry)| {
            entry
                .draft
                .as_ref()
                .map(|text| (record_key(key).name(), Arc::clone(text)))
        })
        .collect()
}

/// Only the recorder updates the committed draft index, in manifest write order.
struct DraftState {
    committed: BTreeMap<String, Draft>,
    saved: BTreeMap<String, (Arc<str>, Draft)>,
    // Only an acknowledged manifest proves these bytes are durable here.
    home: Option<(Arc<String>, serde_json::Value)>,
    set_aside: bool,
    #[cfg(test)]
    before_publish: Option<Box<dyn FnOnce() + Send>>,
}

impl DraftState {
    fn save(
        &mut self,
        records: &Records,
        mut file: WorkbenchFile,
        updates: Vec<(String, Arc<str>)>,
        home: Option<Arc<String>>,
        sync: impl FnOnce(&std::path::Path) -> io::Result<()>,
    ) -> io::Result<()> {
        let acknowledged = self.home.take();
        let home = if let Some(text) = home {
            let reference = match acknowledged {
                Some((saved, reference)) if Arc::ptr_eq(&saved, &text) => reference,
                _ => save_home(records, &text)?,
            };
            file.content
                .extra
                .insert(HOME_DRAFT.into(), reference.clone());
            Some((text, reference))
        } else {
            None
        };
        file.content.drafts.clone_from(&self.committed);
        let mut failure = None;
        for (key, text) in updates {
            if text.is_empty() {
                file.content.drafts.remove(&key);
                self.saved.remove(&key);
                continue;
            }
            if let Some((saved, reference)) = self.saved.get(&key)
                && Arc::ptr_eq(saved, &text)
            {
                file.content.drafts.insert(key, reference.clone());
                continue;
            }
            match draft_payload::save(records, &text) {
                Ok(reference) => {
                    self.saved.insert(key.clone(), (text, reference.clone()));
                    file.content.drafts.insert(key, reference);
                }
                Err(error) => {
                    failure.get_or_insert_with(|| {
                        io::Error::other(format!("draft {key} not saved: {error}"))
                    });
                }
            }
        }
        #[cfg(test)]
        if let Some(gate) = self.before_publish.take() {
            gate();
        }
        if let Err(error) = self.publish(records, file, sync) {
            // A repair may replace the directory, not just the manifest.
            self.saved.clear();
            return Err(error);
        }
        self.home = home;
        failure.map_or(Ok(()), Err)
    }

    fn publish(
        &mut self,
        records: &Records,
        file: WorkbenchFile,
        sync: impl FnOnce(&std::path::Path) -> io::Result<()>,
    ) -> io::Result<()> {
        let bytes = file.encode()?;
        let path = records.workbench();
        if self.set_aside {
            if let Err(error) = workbench::set_aside(&path)
                && !matches!(path.symlink_metadata(), Err(missing) if missing.kind() == io::ErrorKind::NotFound)
            {
                return Err(error);
            }
            self.set_aside = false;
        }
        let directory = atomic::replace(&path, &bytes)?;
        // Rename made these references visible even if the sync fails.
        self.committed = file.content.drafts;
        sync(directory)
    }
}

/// The workbench file with the model's tabs and session state in it.
fn merged(model: &Model) -> WorkbenchFile {
    let mut file = model.file.clone();
    let state = &mut file.content.state;
    state.files = model
        .files
        .iter()
        .cloned()
        .map(|mut file| {
            if let Some(old) = model
                .file
                .content
                .state
                .files
                .iter()
                .find(|old| file_identity(old).same_resource(&file_identity(&file)))
            {
                file.extra.clone_from(&old.extra);
            }
            file
        })
        .collect();
    state.views = model
        .views
        .iter()
        .cloned()
        .map(|mut view| {
            if let Some(old) = model
                .file
                .content
                .state
                .views
                .iter()
                .find(|old| view_identity(old) == view_identity(&view))
            {
                view.extra.clone_from(&old.extra);
            }
            view
        })
        .collect();
    if let Some(placement) = &model.placement {
        if model.placement_changed {
            state.workbench = merge_placement(
                &model.file.content.state.workbench,
                placement,
                &model.claimed,
            );
        }
    } else {
        merge_legacy_placement(model, &mut state.workbench);
    }
    for (key, entry) in &model.sessions {
        let state: &mut SessionState = state.sessions.entry(&record_key(key));
        if let Some((anchor, follow)) = entry.place {
            state.anchor = anchor.map(|(row, offset)| Anchor { row, offset });
            state.tail = follow;
        }
        if let Some(chips) = &entry.chips {
            state.attachments.clone_from(chips);
        }
    }
    file
}

// compatibility for callers that still submit the old flat session API.
fn merge_legacy_placement(model: &Model, bench: &mut workbench::Workbench) {
    let tabs: Vec<Tab> = model
        .tabs
        .iter()
        .map(|key| Tab::Session(record_key(key)))
        .collect();
    let terminal_tab = |(owner, id): &(SessionKey, String)| Tab::Terminal {
        owner: record_key(owner),
        id: id.clone(),
    };
    let terminals: Vec<Tab> = model.terminals.iter().map(terminal_tab).collect();
    let session_active = model
        .active
        .and_then(|at| model.tabs.get(at))
        .map(|key| Tab::Session(record_key(key)));
    // a terminal on screen is the focused tab, as the old viewer's is
    let active = model
        .terminal_active
        .and_then(|at| model.terminals.get(at))
        .map(terminal_tab)
        .or(session_active);
    if let Some(column) = bench.columns.first_mut() {
        {
            let others: Vec<Tab> = column
                .tabs
                .iter()
                .filter(|t| !matches!(t, Tab::Session(_) | Tab::Terminal { .. }))
                .cloned()
                .collect();
            column.tabs = tabs.into_iter().chain(terminals).chain(others).collect();
            column.active.clone_from(&active);
        }
    } else {
        {
            bench.columns.push(Column {
                id: 1,
                tabs: tabs.into_iter().chain(terminals).collect(),
                active: active.clone(),
                width: 640.0,
                extra: std::collections::BTreeMap::default(),
            });
            bench.next_id = bench.next_id.max(2);
        }
    }
    // the session tabs of other columns were folded into the first
    for column in bench.columns.iter_mut().skip(1) {
        column
            .tabs
            .retain(|t| !matches!(t, Tab::Session(_) | Tab::Terminal { .. }));
        if column
            .active
            .as_ref()
            .is_some_and(|a| matches!(a, Tab::Session(_) | Tab::Terminal { .. }))
        {
            column.active = None;
        }
    }
    bench.focused = active;
}

fn file_identity(file: &OpenFile) -> Tab {
    Tab::FileReference {
        file: workbench::FileReference {
            machine: file.session.0.clone(),
            root: if file.path.starts_with('/') {
                String::new()
            } else {
                file.root.clone()
            },
            path: crate::file_tabs::normalized(&file.path),
            session: Some(file.session.clone()),
            extra: std::collections::BTreeMap::default(),
        },
        extra: std::collections::BTreeMap::default(),
    }
}

fn view_identity(view: &OpenView) -> (&str, &str, &str, &str) {
    (&view.kind, &view.session.0, &view.session.1, &view.root)
}

// a sessionless reference can resolve to a route, but is not itself that route
fn same_placement(a: &Tab, b: &Tab) -> bool {
    a.route_session() == b.route_session() && a.same_resource(b)
}

fn legacy_placement<'a>(
    tab: &Tab,
    original: &'a workbench::Workbench,
    live: &workbench::Workbench,
    claimed: &[Tab],
) -> Option<&'a Tab> {
    tab.route_session()?;
    let old = original
        .columns
        .iter()
        .flat_map(|column| &column.tabs)
        .find(|old| old.route_session().is_none() && old.same_resource(tab))?;
    // a closed route still counts: the survivor must not inherit ambiguous metadata
    let unique = live
        .columns
        .iter()
        .flat_map(|column| &column.tabs)
        .filter(|one| one.same_resource(old))
        .take(2)
        .count()
        == 1
        && !claimed.iter().any(|one| {
            one.route_session().is_some() && one.same_resource(old) && !same_placement(one, tab)
        });
    unique.then_some(old)
}

fn copy_tab_extensions(tab: &mut Tab, old: &Tab) {
    use workbench::ViewReference::{Details, Files, Review, Timeline};
    match (tab, old) {
        (
            Tab::FileReference { file, extra },
            Tab::FileReference {
                file: old,
                extra: outer,
            },
        ) => {
            file.extra.clone_from(&old.extra);
            extra.clone_from(outer);
        }
        (
            Tab::ViewReference { view, extra },
            Tab::ViewReference {
                view: old,
                extra: outer,
            },
        ) => {
            extra.clone_from(outer);
            match (view, old) {
                (Details { extra, .. }, Details { extra: old, .. })
                | (Timeline { extra, .. }, Timeline { extra: old, .. })
                | (Files { extra, .. }, Files { extra: old, .. })
                | (Review { extra, .. }, Review { extra: old, .. }) => extra.clone_from(old),
                _ => {}
            }
        }
        _ => {}
    }
}

fn merge_placement(
    original: &workbench::Workbench,
    live: &workbench::Workbench,
    claimed: &[Tab],
) -> workbench::Workbench {
    let mut bench = live.clone();
    bench.extra.clone_from(&original.extra);
    bench.groups.clone_from(&original.groups);
    let mut migrated = Vec::new();
    for (column, live_column) in bench.columns.iter_mut().zip(&live.columns) {
        if let Some(old) = original.columns.iter().find(|old| old.id == column.id) {
            column.extra.clone_from(&old.extra);
        }
        for (tab, live_tab) in column.tabs.iter_mut().zip(&live_column.tabs) {
            let old = original
                .columns
                .iter()
                .flat_map(|column| &column.tabs)
                .find(|old| same_placement(old, live_tab))
                .or_else(|| {
                    let old = legacy_placement(live_tab, original, live, claimed)?;
                    migrated.push((old, live_tab));
                    Some(old)
                });
            if let Some(old) = old {
                copy_tab_extensions(tab, old);
            }
        }
        column.active = column
            .active
            .as_ref()
            .and_then(|active| column.tabs.iter().find(|tab| same_placement(tab, active)))
            .cloned();
    }
    let destination = |tab: &Tab| {
        migrated
            .iter()
            .find_map(|(old, live)| std::ptr::eq(*old, tab).then_some(*live))
            .or_else(|| {
                live.columns
                    .iter()
                    .flat_map(|column| &column.tabs)
                    .find(|one| same_placement(one, tab))
            })
    };
    for (at, old) in original.columns.iter().enumerate() {
        let opaque: Vec<_> = old
            .tabs
            .iter()
            .enumerate()
            .filter(|(_, tab)| {
                destination(tab).is_none() && !claimed.iter().any(|one| same_placement(one, tab))
            })
            .map(|(at, tab)| (at, tab.clone()))
            .collect();
        if opaque.is_empty() {
            continue;
        }
        if let Some(column) = bench.columns.iter_mut().find(|column| column.id == old.id) {
            for (old_at, tab) in opaque {
                let before = old.tabs[old_at + 1..].iter().find_map(|next| {
                    let next = destination(next)?;
                    column.tabs.iter().position(|one| same_placement(one, next))
                });
                column.tabs.insert(before.unwrap_or(column.tabs.len()), tab);
            }
        } else {
            let mut column = old.clone();
            column.tabs = opaque.into_iter().map(|(_, tab)| tab).collect();
            column.active = column
                .active
                .filter(|active| column.tabs.iter().any(|tab| same_placement(tab, active)));
            bench.columns.insert(at.min(bench.columns.len()), column);
        }
    }
    if !original.has_unknown_topology() {
        bench.stamp_topology(live.topology());
    }
    bench
}

fn save_folds(model: &mut Model, key: &SessionKey, saved: SavedFolds) -> bool {
    let entry = model.sessions.entry(key.clone()).or_default();
    if entry.folds.as_ref() == Some(&saved) {
        return false;
    }
    entry.folds = Some(saved);
    true
}

fn restore_session(state: Option<&SessionState>, draft: Option<io::Result<String>>) -> Restore {
    let draft = draft.unwrap_or_else(|| Ok(String::new()));
    Restore {
        draft_unavailable: draft.is_err(),
        draft: draft.unwrap_or_default(),
        anchor: state
            .filter(|s| !s.tail)
            .and_then(|s| s.anchor.as_ref())
            .map(|a| (a.row, a.offset)),
        follow: state.is_some_and(|s| s.tail),
        attachments: state.map(|s| s.attachments.clone()).unwrap_or_default(),
        ..restore_folds(state)
    }
}

fn restore_folds(state: Option<&SessionState>) -> Restore {
    state.map_or_else(Restore::default, |s| Restore {
        expanded: s.folds.expanded.iter().copied().collect(),
        collapsed: s.folds.collapsed.iter().copied().collect(),
        compact: s.compact,
        group_fold_epoch: s.group_fold_epoch,
        pending_group_reset: s.pending_group_reset.iter().copied().collect(),
        ..Restore::default()
    })
}

// Keep the extension opaque to the envelope reader: unknown references survive
// unrelated commits, even when this viewer cannot open Home.
const HOME_DRAFT: &str = "home_draft";

fn save_home(destination: &Records, text: &str) -> io::Result<serde_json::Value> {
    let Draft::Payload(digest) = draft_payload::save(destination, text)? else {
        unreachable!("immutable payload")
    };
    Ok(serde_json::json!({"version":1,"digest":digest}))
}

fn load_home(
    records: &Records,
    value: &serde_json::Value,
) -> Result<crate::start::durable::Payload<'static>, String> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Reference {
        version: u32,
        digest: String,
    }
    let reference =
        <Reference as serde::Deserialize>::deserialize(value).map_err(|e| e.to_string())?;
    if reference.version != 1 {
        return Err("unsupported Home draft version".into());
    }
    let body = draft_payload::load(records, &Draft::Payload(reference.digest))
        .map_err(|e| e.to_string())?;
    serde_json::from_str(&body).map_err(|e| e.to_string())
}

/// What the records say, as the window wants it.
fn restored(records: &Records, layout: &Layout, file: &WorkbenchFile) -> Restored {
    let state = &file.content.state;
    let mut tabs: Vec<SessionKey> = Vec::new();
    let mut terminals: Vec<(SessionKey, String)> = Vec::new();
    for column in &state.workbench.columns {
        for tab in &column.tabs {
            match tab {
                Tab::Session(key) => {
                    let key = live_key(key);
                    if !tabs.contains(&key) {
                        tabs.push(key);
                    }
                }
                Tab::Terminal { owner, id } => {
                    let terminal = (live_key(owner), id.clone());
                    if !terminals.contains(&terminal) {
                        terminals.push(terminal);
                    }
                }
                _ => {}
            }
        }
    }
    let active_tab = state.workbench.focused.as_ref().or_else(|| {
        state
            .workbench
            .columns
            .iter()
            .find_map(|column| column.active.as_ref())
    });
    let active = match active_tab {
        Some(Tab::Session(key)) => tabs.iter().position(|k| *k == live_key(key)),
        _ => None,
    };
    let terminal_active = match active_tab {
        Some(Tab::Terminal { owner, id }) => terminals
            .iter()
            .position(|(key, terminal)| *key == live_key(owner) && terminal == id),
        _ => None,
    };
    let sessions = tabs
        .iter()
        .map(|key| {
            let record_key = record_key(key);
            let state = state.sessions.get(&record_key);
            let draft = file
                .content
                .drafts
                .get(&record_key.name())
                .map(|draft| draft_payload::load(records, draft));
            (
                key.clone(),
                Remembered {
                    view: restore_session(state, draft),
                    draft_known: true,
                },
            )
        })
        .collect();
    Restored {
        sidebar_width: layout.sidebar,
        sidebar_open: layout.sidebar_open,
        tabs,
        active,
        files: state.files.clone(),
        views: state.views.clone(),
        terminals,
        terminal_active,
        workbench: state.workbench.clone(),
        compact: state.activity_groups.unwrap_or_default(),
        seen: Seen::new(chrono::Utc::now().fixed_offset()),
        home: state.home.clone(),
        home_draft: file
            .content
            .extra
            .get(HOME_DRAFT)
            .map(|value| load_home(records, value)),
        sessions,
        saved_sessions: state.sessions.clone(),
        // Off-layout payloads are read only when Desk opens that key.
        saved_drafts: Some((records.clone(), file.content.drafts.clone())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAYLOAD_PATH: &str = "EV_TEST_PAYLOAD_WINDOW_PATH";
    const PAYLOAD_STAGE: &str = "EV_TEST_PAYLOAD_WINDOW_STAGE";
    const PRIOR_DRAFT: &str = "prior draft café";
    const NEW_DRAFT: &str = "new draft 雪";
    const SMALL_DRAFT: &str = "unrelated draft";
    const RECOVERY_DRAFT: &str = "moved-aside draft";

    struct Process(std::process::Child);
    impl Process {
        fn finish(&mut self) -> std::process::ExitStatus {
            let until = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                if let Some(status) = self.0.try_wait().unwrap() {
                    return status;
                }
                assert!(std::time::Instant::now() < until, "child did not exit");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
    impl Drop for Process {
        fn drop(&mut self) {
            if !matches!(self.0.try_wait(), Ok(Some(_))) {
                let _ = self.0.kill();
                let _ = self.0.wait();
            }
        }
    }

    #[track_caller]
    fn published(records: &Records) -> Box<WorkbenchFile> {
        let Loaded::Ready(file) = WorkbenchFile::load(&records.workbench()) else {
            panic!("expected a published workbench");
        };
        file
    }

    fn assert_payload_aside(records: &Records, expected: bool) {
        let path = records
            .workbench_directory()
            .join("workbench.json.unusable");
        if expected {
            let file: WorkbenchFile =
                serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
            let name = record_key(&key(3)).name();
            assert_eq!(
                draft_payload::load(records, &file.content.drafts[&name]).unwrap(),
                RECOVERY_DRAFT
            );
        } else {
            assert!(!path.exists());
        }
    }

    fn payload_child(path: std::ffi::OsString) {
        use std::io::{Read, Write};

        let records = Records::new(path).isolated();
        let (persist, restored) = Persist::open(records.clone()).unwrap();
        let (session, small) = (key(1), key(2));
        match std::env::var(PAYLOAD_STAGE).unwrap().as_str() {
            "write" => {
                lock(&persist.shared.drafts).before_publish = Some(Box::new(|| {
                    // single-threaded libtest may leave the test name on this line.
                    println!("\nPAYLOAD VISIBLE");
                    std::io::stdout().flush().unwrap();
                    let mut request = [0];
                    std::io::stdin().read_exact(&mut request).unwrap();
                    assert_eq!(&request, b"?");
                    println!("CHECKPOINT OBSERVED");
                    std::io::stdout().flush().unwrap();
                    std::io::stdin().read_exact(&mut request).unwrap();
                    assert_eq!(&request, b"!");
                }));
                persist.draft(&session, NEW_DRAFT);
                persist.flush().unwrap();
            }
            "publish" => assert_eq!(restored.session(&session).draft, NEW_DRAFT),
            "restart" => assert_eq!(restored.session(&session).draft, PRIOR_DRAFT),
            stage => panic!("unexpected stage: {stage}"),
        }
        assert_eq!(restored.session(&small).draft, SMALL_DRAFT);
        assert_payload_aside(
            &records,
            std::env::var_os("EV_TEST_PAYLOAD_WINDOW_ASIDE").is_some(),
        );
    }

    #[test]
    fn only_a_known_draft_replaces_an_unresolved_payload() {
        let key = key(1);
        let mut restored = Restored::empty();
        restored.saved_drafts = Some((
            Records::new("unused"),
            BTreeMap::from([(record_key(&key).name(), Draft::Payload("unread".into()))]),
        ));
        restored.remembered(&key).view.anchor = Some((9, 2.0));
        assert!(restored.has_saved_work(&key));
        assert!(restored.session_for_tab(&key).draft_unavailable);
        assert_eq!(restored.session_for_tab(&key).anchor, Some((9, 2.0)));

        restored.leave(&key, "", true, Vec::new());
        assert!(restored.has_saved_work(&key));
        assert!(restored.payload(&key).is_some());

        restored.leave(&key, "", false, Vec::new());
        assert!(!restored.has_saved_work(&key));
        assert!(restored.payload(&key).is_none());
        assert!(!restored.session_for_tab(&key).draft_unavailable);
    }

    #[test]
    fn topology_is_stamped_after_opaque_column_merge_and_rejects_legacy_rewrites() {
        use crate::panes::SplitTree;
        let original: workbench::Workbench = serde_json::from_value(serde_json::json!({
            "columns": [
                {"id": 1, "tabs": [["mac", "a"]], "width": 600},
                {"id": 99, "tabs": [{"future": 1}], "width": 512, "color": "red"},
                {"id": 2, "tabs": [["mac", "b"]], "width": 600},
                {"id": 3, "tabs": [["mac", "c"]], "width": 600}
            ], "next_id": 100, "foreign": "preserved"
        }))
        .unwrap();
        assert!(original.topology().is_none());
        let mut live = original.clone();
        live.columns.remove(1);
        let tree: SplitTree = serde_json::from_value(serde_json::json!({"split": {"axis": "horizontal", "children": [
            [600, {"split": {"axis": "vertical", "children": [[260, {"leaf": 1}], [300, {"leaf": 2}]]}}],
            [600, {"leaf": 3}]
        ]}})).unwrap();
        live.stamp_topology(Some(tree.clone()));
        let merged = merge_placement(&original, &live, &[]);
        assert_eq!(merged.columns, original.columns);
        assert_eq!(merged.extra["foreign"], original.extra["foreign"]);
        assert_eq!(merged.topology(), Some(tree.clone()));
        let data = serde_json::to_string(&merged).unwrap();
        let restored: workbench::Workbench = serde_json::from_str(&data).unwrap();
        assert_eq!(restored.topology(), Some(tree));
        for reordered in [false, true] {
            let mut old_reader = restored.clone();
            if reordered {
                old_reader.columns.swap(0, 2);
            } else {
                old_reader.columns[1].width += 1.0;
            }
            assert!(old_reader.extra.contains_key("pane_topology"));
            assert!(old_reader.topology().is_none());
        }
        let mut malformed = restored;
        malformed.extra.get_mut("pane_topology").unwrap()["tree"]["split"]["children"][1][1]["leaf"] =
            serde_json::json!(1);
        assert!(malformed.topology().is_none());
    }

    #[test]
    fn rewriting_keeps_opaque_tabs_around_surviving_known_tabs() {
        let original: workbench::Workbench = serde_json::from_value(serde_json::json!({
            "columns": [{"id": 1, "tabs": [{"future": "a"}, ["alpha", "s1"], {"future": "a"}, ["alpha", "s2"], {"future": "b"}],
                         "active": ["alpha", "s1"], "width": 560}],
            "focused": ["alpha", "s1"], "next_id": 2
        }))
        .unwrap();
        let mut live = original.clone();
        live.columns[0]
            .tabs
            .retain(|tab| matches!(tab, Tab::Session(_)));
        assert_eq!(
            merge_placement(&original, &live, &[]).columns[0].tabs,
            original.columns[0].tabs
        );
    }

    #[test]
    fn rewriting_keeps_ambiguous_legacy_file_metadata_separate() {
        assert_legacy_metadata(
            "file",
            serde_json::json!({
                "file": {"machine":"alpha", "root":"/work", "path":"notes.txt"}
            }),
        );
    }

    #[test]
    fn rewriting_keeps_ambiguous_legacy_files_view_metadata_separate() {
        assert_legacy_metadata(
            "view",
            serde_json::json!({
                "view": {"kind":"files", "machine":"alpha", "root":"/work"}
            }),
        );
    }

    fn assert_legacy_metadata(kind: &str, base: serde_json::Value) {
        let mut legacy = base.clone();
        legacy[kind]["future"] = serde_json::json!(7);
        legacy["tab_color"] = serde_json::json!("blue");
        let mut a = base.clone();
        a[kind]["session"] = serde_json::json!(["alpha", "a"]);
        let mut b = base;
        b[kind]["session"] = serde_json::json!(["alpha", "b"]);
        let mut saved_a = a.clone();
        saved_a["tab_color"] = serde_json::json!("green");
        let bench = |tabs: Vec<serde_json::Value>| -> workbench::Workbench {
            serde_json::from_value(serde_json::json!({
                "columns": [{"id": 1, "tabs": tabs, "width": 560}], "next_id": 2
            }))
            .unwrap()
        };
        let rewritten = |original, live, claimed| {
            let live = bench(live);
            let claimed = bench(claimed);
            let merged = merge_placement(&bench(original), &live, &claimed.columns[0].tabs);
            serde_json::to_value(&merged.columns[0].tabs).unwrap()
        };

        // the exact match wins, and the ambiguous record keeps its position
        // and both extension fields even when both live tabs were claimed.
        assert_eq!(
            rewritten(
                vec![legacy.clone(), saved_a.clone()],
                vec![a.clone(), b.clone()],
                vec![a.clone(), b.clone()],
            ),
            serde_json::json!([legacy, saved_a, b])
        );
        assert_eq!(
            rewritten(vec![legacy.clone()], vec![a.clone()], vec![a.clone(), b]),
            serde_json::json!([a, legacy])
        );
        let mut migrated = a.clone();
        migrated[kind]["future"] = serde_json::json!(7);
        migrated["tab_color"] = serde_json::json!("blue");
        assert_eq!(
            rewritten(vec![legacy], vec![a.clone()], vec![a]),
            serde_json::json!([migrated])
        );
    }

    /// Remembers an anchor the way the window does: `anchor` answers
    /// `false` while the writer holds the model, and the caller offers
    /// the same value again with its next frame.
    fn anchored(persist: &Persist, key: &SessionKey, anchor: Option<(u64, f32)>) {
        while !persist.anchor(key, anchor, false) {
            std::thread::yield_now();
        }
    }

    fn key(n: usize) -> SessionKey {
        SessionKey::new("alpha", &format!("s{n}"))
    }

    /// The background writer takes a snapshot after `older` and is held
    /// before it hands the bytes on; the window then makes `newer` and
    /// quits (`flush`, then drop), and the writer is let go once the
    /// flush has its place in the order. Issue #896.
    fn quit_while_the_writer_holds_an_older_snapshot(
        records: &Records,
        older: impl FnOnce(&Persist),
        newer: impl FnOnce(&Persist),
    ) {
        let (persist, _) = Persist::open(records.clone()).expect("open");
        let gate = &persist.shared.gate;
        gate.set(|state| state.hold = true);
        older(&persist);
        gate.wait_until(|state| state.held);
        newer(&persist);
        std::thread::scope(|scope| {
            let quit = scope.spawn(|| persist.flush());
            gate.wait_until(|state| state.flush);
            gate.set(|state| state.hold = false);
            quit.join().expect("the flush").expect("flush");
        });
        drop(persist);
    }

    #[test]
    fn a_draft_changed_while_the_writer_is_mid_pass_is_the_one_kept() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        quit_while_the_writer_holds_an_older_snapshot(
            &records,
            |persist| {
                persist.tabs([key(1)].iter(), Some(0));
                persist.draft(&key(1), "older");
            },
            |persist| persist.draft(&key(1), "newer"),
        );
        let (_persist, restored) = Persist::open(records).expect("reopen");
        assert_eq!(restored.session(&key(1)).draft, "newer");
    }

    #[test]
    fn home_quit_waits_for_the_latest_payload() {
        let dir = tempfile::tempdir().unwrap();
        let records = Records::new(dir.path()).isolated();
        quit_while_the_writer_holds_an_older_snapshot(
            &records,
            |p| p.home_draft(Some("older".into())),
            |p| p.home_draft(Some("latest".into())),
        );
        let file = published(&records);
        let digest = file.content.extra[HOME_DRAFT]["digest"].as_str().unwrap();
        assert_eq!(
            draft_payload::load(&records, &Draft::Payload(digest.into())).unwrap(),
            "latest"
        );
    }

    #[test]
    fn unchanged_home_after_a_failed_quit_is_not_rewritten_by_layout() {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().unwrap();
        let records = Records::new(dir.path()).isolated();
        let (persist, _) = Persist::open(records.clone()).unwrap();
        let text = "h".repeat(draft_payload::LIMIT - 256);
        persist.home_draft(Some(text.clone()));
        persist.draft(&key(1), &"s".repeat(draft_payload::LIMIT + 1));
        persist.flush().expect_err("session draft refuses Quit");
        let file = published(&records);
        let reference = &file.content.extra[HOME_DRAFT];
        let digest = reference["digest"].as_str().unwrap();
        let path = records
            .workbench_directory()
            .join("draft-payloads")
            .join(digest);
        // Keep each inode live: an atomic replacement cannot reuse its number.
        let mut replacements = 0;
        for width in [301., 302., 303.] {
            let before = std::fs::File::open(&path).unwrap();
            persist.layout(width, true);
            persist.flush().expect_err("session still unsaved");
            assert_eq!(&published(&records).content.extra[HOME_DRAFT], reference);
            replacements +=
                usize::from(before.metadata().unwrap().ino() != path.metadata().unwrap().ino());
        }
        assert_eq!(
            draft_payload::load(&records, &Draft::Payload(digest.into())).unwrap(),
            text
        );
        assert_eq!(replacements, 0, "unchanged Home payload replacements");
        persist.draft(&key(1), "");
        persist.home_draft(None);
        persist.flush().unwrap();
        assert!(!published(&records).content.extra.contains_key(HOME_DRAFT));
        std::fs::write(&path, "not the original bytes").unwrap();
        persist.home_draft(Some(text.clone()));
        persist.flush().unwrap();
        assert_eq!(
            draft_payload::load(&records, &Draft::Payload(digest.into())).unwrap(),
            text
        );
    }

    #[test]
    fn views_changed_while_the_writer_is_mid_pass_are_the_ones_kept() {
        let view = |kind: &str| OpenView {
            session: record_key(&key(1)),
            kind: kind.into(),
            root: String::new(),
            shown: true,
            extra: std::collections::BTreeMap::new(),
        };
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        quit_while_the_writer_holds_an_older_snapshot(
            &records,
            |persist| persist.views(&[view("files")]),
            |persist| persist.views(&[view("details")]),
        );
        let (_persist, restored) = Persist::open(records).expect("reopen");
        assert_eq!(restored.views, [view("details")]);
    }

    #[test]
    fn homes_picks_come_back_after_a_relaunch() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        let picks = workbench::HomePicks {
            machine: "mac".into(),
            provider: "codex".into(),
            model: "gpt-6.2-sol".into(),
            effort: "high".into(),
            permission: "auto".into(),
            ..Default::default()
        };
        {
            let (persist, restored) = Persist::open(records.clone()).expect("open");
            assert_eq!(restored.home, None, "nothing picked yet");
            persist.home(&picks);
            persist.flush().expect("flush");
        }
        let (_persist, restored) = Persist::open(records).expect("reopen");
        assert_eq!(restored.home, Some(picks));
    }

    #[test]
    fn a_layout_changed_while_the_writer_is_mid_pass_is_the_one_kept() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        quit_while_the_writer_holds_an_older_snapshot(
            &records,
            |persist| persist.layout(300.0, true),
            |persist| persist.layout(420.0, false),
        );
        let (_persist, restored) = Persist::open(records).expect("reopen");
        assert!((restored.sidebar_width - 420.0).abs() < 0.01);
        assert!(!restored.sidebar_open);
    }

    #[test]
    fn a_mark_seen_while_the_writer_is_mid_pass_is_the_one_kept() {
        let now = chrono::Utc::now().fixed_offset();
        let (older, newer) = (now - chrono::Duration::minutes(2), now);
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        quit_while_the_writer_holds_an_older_snapshot(
            &records,
            |persist| persist.see(&key(1), older),
            |persist| persist.see(&key(1), newer),
        );
        let (_persist, restored) = Persist::open(records).expect("reopen");
        assert_eq!(restored.seen.last("alpha", "s1"), Some(newer));
    }

    #[test]
    fn an_unusable_workbench_set_aside_mid_pass_is_not_overwritten() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        std::fs::create_dir_all(records.workbench_directory()).expect("dir");
        std::fs::write(records.workbench(), r#"{"version":9}"#).expect("write");
        quit_while_the_writer_holds_an_older_snapshot(
            &records,
            |persist| persist.tabs([key(1)].iter(), Some(0)),
            |persist| persist.tabs([key(1), key(2)].iter(), Some(1)),
        );
        let aside = records
            .workbench_directory()
            .join("workbench.json.unusable");
        assert_eq!(
            std::fs::read_to_string(aside).expect("aside"),
            r#"{"version":9}"#
        );
        let (_persist, restored) = Persist::open(records).expect("reopen");
        assert_eq!(restored.tabs, [key(1), key(2)]);
    }

    #[test]
    fn isolated_rejects_unsafe_layout_and_seen_entries() {
        for path in [Records::layout, Records::seen] {
            for fifo in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let records = Records::new(dir.path()).isolated();
                crate::record::atomic::private_directory(&records.workbench_directory()).unwrap();
                let entry = path(&records);
                if fifo {
                    assert!(
                        std::process::Command::new("mkfifo")
                            .arg(&entry)
                            .status()
                            .unwrap()
                            .success()
                    );
                } else {
                    let target = dir.path().join("target.json");
                    std::fs::write(&target, "{}").unwrap();
                    std::os::unix::fs::symlink(&target, &entry).unwrap();
                }
                let error = Persist::open(records)
                    .err()
                    .expect("unsafe entry must fail startup");
                assert!(
                    error
                        .to_string()
                        .contains(entry.file_name().unwrap().to_str().unwrap())
                );
            }
        }
    }

    #[test]
    fn coexisting_workbench_writers_restore_distinct_layout_and_seen() {
        let dir = tempfile::tempdir().unwrap();
        let default = Records::new(dir.path());
        let isolated = default.clone().isolated();
        let now = chrono::Utc::now().fixed_offset();
        let earlier = now - chrono::Duration::minutes(10);
        let (legacy_writer, _) = Persist::open(default.clone()).unwrap();
        let (isolated_writer, fresh) = Persist::open(isolated.clone()).unwrap();
        assert!(fresh.seen.is_empty());
        legacy_writer.layout(300.0, false);
        legacy_writer.see(&key(1), earlier);
        legacy_writer.flush().unwrap();
        isolated_writer.layout(360.0, true);
        isolated_writer.see(&key(1), now);
        isolated_writer.flush().unwrap();
        drop(legacy_writer);
        drop(isolated_writer);
        for (records, width, open, at) in [
            (default, 300.0, false, earlier),
            (isolated, 360.0, true, now),
        ] {
            let (_, restored) = Persist::open(records).unwrap();
            assert_eq!(restored.sidebar_width, width);
            assert_eq!(restored.sidebar_open, open);
            assert_eq!(restored.seen.last("alpha", "s1"), Some(at));
        }
    }

    #[test]
    fn what_the_reader_saw_is_kept_in_view_seen_json_and_comes_back() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        let at = chrono::DateTime::parse_from_rfc3339("2026-11-02T09:30:00+01:00").expect("date");
        {
            let (persist, restored) = Persist::open(records.clone()).expect("open");
            assert!(restored.seen.is_empty());
            persist.see(&key(1), at);
            persist.flush().expect("flush");
        }
        let text = std::fs::read_to_string(records.seen()).expect("the old viewer's file");
        assert!(text.contains("alpha/s1"), "{text}");
        let (_persist, restored) = Persist::open(records).expect("reopen");
        assert_eq!(restored.seen.last("alpha", "s1"), Some(at));
    }

    #[test]
    fn seeing_a_session_writes_only_what_was_seen() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        let at = chrono::DateTime::parse_from_rfc3339("2026-11-02T09:30:00Z").expect("date");
        let (persist, _) = Persist::open(records.clone()).expect("open");
        persist.tabs([key(1)].iter(), Some(0));
        persist.flush().expect("flush");
        std::fs::remove_file(records.workbench()).expect("the workbench");
        std::fs::remove_file(records.layout()).expect("the layout");
        persist.see(&key(1), at);
        persist.flush().expect("flush");
        assert!(records.seen().exists());
        assert!(!records.workbench().exists(), "written again for a mark");
        assert!(!records.layout().exists(), "written again for a mark");
    }

    #[test]
    fn a_sidebar_toggle_writes_the_inspector_fields_back_unchanged() {
        // the window has no right panel any more: what an older viewer or
        // a later one keeps of it is not ours to rewrite
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        std::fs::write(
            records.layout(),
            r#"{"sidebar":300.0,"sidebar_open":true,"inspector":333.0,"inspector_open":false,"compact":false,"later":{"a":1}}"#,
        )
        .expect("write");
        {
            let (persist, _) = Persist::open(records.clone()).expect("open");
            persist.layout(300.0, false);
            persist.flush().expect("flush");
        }
        let text = std::fs::read_to_string(records.layout()).expect("the layout");
        let layout: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert_eq!(layout["sidebar_open"], false, "{text}");
        assert_eq!(layout["inspector"], 333.0, "{text}");
        assert_eq!(layout["inspector_open"], false, "{text}");
        assert_eq!(layout["later"]["a"], 1, "{text}");
    }

    #[test]
    fn what_was_saved_is_restored() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        {
            let (persist, restored) = Persist::open(records.clone()).expect("open");
            assert_eq!(restored.tabs, []);
            persist.layout(333.0, false);
            let keys = [key(1), key(2), key(3)];
            persist.tabs(keys.iter(), Some(1));
            anchored(&persist, &key(2), Some((77, 12.5)));
            let folds = Folds {
                expanded: [9u64, 4].into_iter().collect(),
                collapsed: [5u64].into_iter().collect(),
            };
            let mut model = lock(&persist.shared.model);
            assert!(save_folds(
                &mut model,
                &key(2),
                SavedFolds {
                    compact: Compact::default(),
                    folds: Arc::new(folds),
                    pending_group_reset: Arc::default(),
                }
            ));
            persist.touch(model);
            persist.draft(&key(2), "half a thought");
            persist.flush().expect("flush");
        }
        let (_persist, restored) = Persist::open(records).expect("reopen");
        assert!((restored.sidebar_width - 333.0).abs() < 0.01);
        assert!(!restored.sidebar_open);
        assert_eq!(restored.tabs, vec![key(1), key(2), key(3)]);
        assert_eq!(restored.active, Some(1));
        let two = restored.session(&key(2));
        assert_eq!(two.anchor, Some((77, 12.5)));
        assert_eq!(two.expanded, vec![4, 9]);
        assert_eq!(two.collapsed, vec![5]);
        assert_eq!(two.draft, "half a thought");
        let one = restored.session(&key(1));
        assert_eq!(one.anchor, None);
        assert_eq!(one.expanded, Vec::<u64>::new());
        assert_eq!(one.draft, "");
    }

    #[test]
    fn open_file_tabs_are_restored_and_keep_no_text() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        let open = OpenFile {
            session: workbench::SessionKey("alpha".into(), "s1".into()),
            root: "/work".into(),
            path: "src/a.rs".into(),
            line: 12,
            shown: true,
            extra: std::collections::BTreeMap::new(),
        };
        {
            let (persist, restored) = Persist::open(records.clone()).expect("open");
            assert_eq!(restored.files, []);
            persist.files(std::slice::from_ref(&open));
            persist.flush().expect("flush");
        }
        let (persist, restored) = Persist::open(records.clone()).expect("reopen");
        assert_eq!(restored.files, [open]);
        // closing the last file tab writes none
        persist.files(&[]);
        persist.flush().expect("flush");
        let (_persist, restored) = Persist::open(records).expect("again");
        assert_eq!(restored.files, []);
    }

    #[test]
    fn aggregate_drafts_reopen_without_exceeding_the_metadata_cap() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        let (persist, _) = Persist::open(records.clone()).expect("open");
        persist.tabs((1..=4).map(key).collect::<Vec<_>>().iter(), Some(0));
        for n in 1..=3 {
            persist.draft(&key(n), &format!("{n}{}", "\"\\\n".repeat(250_000)));
        }
        persist.draft(&key(4), "small independent draft");
        persist.layout(333.0, true);
        persist.flush().expect("individually valid drafts fit");
        assert!(std::fs::metadata(records.workbench()).unwrap().len() < 4096);
        let (_, restored) = Persist::open(records).expect("reopen");
        assert_eq!(restored.sidebar_width, 333.0);
        assert_eq!(restored.session(&key(4)).draft, "small independent draft");
        for n in 1..=3 {
            assert!(
                restored.session(&key(n)).draft == format!("{n}{}", "\"\\\n".repeat(250_000)),
                "draft {n} changed on reopen"
            );
        }
    }

    #[test]
    fn isolated_store_does_not_change_legacy_payloads() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = Records::new(dir.path());
        let isolated = legacy.clone().isolated();
        let key = key(1);
        let (old, _) = Persist::open(legacy.clone()).unwrap();
        old.tabs([&key].into_iter(), Some(0));
        old.draft(&key, "legacy café");
        old.flush().unwrap();
        let manifest = std::fs::read(legacy.workbench()).unwrap();
        let payload = std::fs::read_dir(legacy.workbench_directory().join("draft-payloads"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let mtime = payload.metadata().unwrap().modified().unwrap();
        let (new, restored) = Persist::open(isolated.clone()).unwrap();
        assert_eq!(restored.session(&key).draft, "");
        for (writer, records) in [(&old, &legacy), (&new, &isolated)] {
            writer.tabs([&key].into_iter(), Some(0));
            for draft in ["first edit", "second edit", ""] {
                writer.draft(&key, draft);
                writer.flush().unwrap();
            }
            assert!(
                std::fs::read_dir(records.workbench_directory().join("draft-payloads"))
                    .unwrap()
                    .count()
                    >= 2
            );
        }
        drop(old);
        // model an older writer republishing a cached reference, not rewriting its payload.
        std::fs::write(legacy.workbench(), manifest).unwrap();
        assert_eq!(payload.metadata().unwrap().modified().unwrap(), mtime);
        let (_, restored) = Persist::open(legacy).unwrap();
        assert_eq!(
            restored.session(&key).draft.as_bytes(),
            "legacy café".as_bytes()
        );
    }

    #[test]
    fn isolated_store_rejects_a_legacy_directory_alias() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = Records::new(dir.path());
        let isolated = legacy.clone().isolated();
        std::fs::create_dir(legacy.workbench_directory()).unwrap();
        std::os::unix::fs::symlink(legacy.workbench_directory(), isolated.workbench_directory())
            .unwrap();
        assert!(Persist::open(isolated).is_err());
        assert_eq!(
            std::fs::read_dir(legacy.workbench_directory())
                .unwrap()
                .count(),
            0
        );
    }

    #[test]
    fn isolated_rejects_reverse_directory_aliases() {
        for relative in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let legacy = Records::new(dir.path());
            let isolated = legacy.clone().isolated();
            let absolute = isolated.workbench_directory();
            let target = if relative {
                std::path::Path::new(absolute.file_name().unwrap())
            } else {
                &absolute
            };
            std::os::unix::fs::symlink(target, legacy.workbench_directory()).unwrap();
            let error = Persist::open(isolated)
                .err()
                .expect("reverse alias must be refused");
            assert!(error.to_string().contains("legacy workbench aliases"));
            assert!(!legacy.workbench().exists());
        }
    }

    #[test]
    fn isolated_rejects_manifest_symlinks() {
        for dangling in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let records = Records::new(dir.path()).isolated();
            crate::record::atomic::private_directory(&records.workbench_directory()).unwrap();
            let target = dir.path().join("other.json");
            let bytes = WorkbenchFile::default().encode().unwrap();
            if !dangling {
                std::fs::write(&target, &bytes).unwrap();
            }
            std::os::unix::fs::symlink(&target, records.workbench()).unwrap();
            assert!(Persist::open(records.clone()).is_err());
            assert_eq!(std::fs::read_link(records.workbench()).unwrap(), target);
            if !dangling {
                assert_eq!(std::fs::read(target).unwrap(), bytes);
            }
        }
    }

    #[test]
    fn isolated_rejects_manifest_fifo_without_a_writer() {
        let dir = tempfile::tempdir().unwrap();
        let records = Records::new(dir.path()).isolated();
        crate::record::atomic::private_directory(&records.workbench_directory()).unwrap();
        assert!(
            std::process::Command::new("mkfifo")
                .arg(records.workbench())
                .status()
                .unwrap()
                .success()
        );
        let error = Persist::open(records).err().expect("FIFO must be refused");
        assert!(
            error
                .to_string()
                .contains("workbench.json: not a regular file")
        );
    }

    #[test]
    fn isolated_process_handoff() {
        use std::io::{BufRead, Read, Write};
        use std::process::{Command, Stdio};
        const DRAFT: &str = "final café\n  雪\n";
        let session = key(1);
        let own_instance = |root: &std::path::Path, name: &str| {
            use crate::instance::{Identity, Instance, Role};
            let default =
                Identity::new(&root.join("server.sock"), &root.join(name), root, root).unwrap();
            let Role::Owner(default_owner) = Instance::acquire(&default).unwrap() else {
                panic!("expected independent default routing");
            };
            let Role::Owner(isolated_owner) = Instance::acquire(&default.isolated()).unwrap()
            else {
                panic!("expected independent isolated routing");
            };
            (default_owner, isolated_owner)
        };
        if let Some(path) = std::env::var_os("EV_TEST_ISOLATED_HANDOFF") {
            let _owners = own_instance(std::path::Path::new(&path), "child-settings");
            let records = Records::new(path).isolated();
            let (persist, _) = Persist::open(records).unwrap();
            let (entered, ready) = std::sync::mpsc::channel();
            let (release, released) = std::sync::mpsc::channel();
            persist
                .recorder
                .transact(&persist.records.state().join("gate"), move || {
                    entered.send(()).unwrap();
                    released.recv().unwrap();
                    Ok(())
                })
                .unwrap();
            persist.tabs([&session].into_iter(), Some(0));
            persist.draft(&session, DRAFT);
            std::thread::scope(|scope| {
                let shutdown = scope.spawn(move || drop(persist));
                ready.recv().unwrap();
                // single-threaded libtest prints the test name without a
                // newline. the parent waits for the marker on its own line.
                println!("\nRECORDER BUSY");
                std::io::stdin().read_exact(&mut [0]).unwrap();
                release.send(()).unwrap();
                shutdown.join().unwrap();
            });
            println!("RECORDER STOPPED");
            std::io::stdin().read_exact(&mut [0]).unwrap();
            return;
        }

        let dir = tempfile::tempdir().unwrap();
        let records = Records::new(dir.path()).isolated();
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "persist::tests::isolated_process_handoff",
                "--nocapture",
            ])
            .env("EV_TEST_ISOLATED_HANDOFF", dir.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let _owners = own_instance(dir.path(), "parent-settings");
        let mut input = child.stdin.take().unwrap();
        let mut lines = std::io::BufReader::new(child.stdout.take().unwrap()).lines();
        assert!(lines.by_ref().any(|line| line.unwrap() == "RECORDER BUSY"));
        let error = Persist::open(records.clone())
            .err()
            .expect("writer contention");
        assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
        assert!(error.to_string().contains("close it and retry"));
        input.write_all(b"1").unwrap();
        assert!(lines.any(|line| line.unwrap() == "RECORDER STOPPED"));
        let (_persist, restored) = Persist::open(records).unwrap();
        assert_eq!(
            restored.session(&session).draft.as_bytes(),
            DRAFT.as_bytes()
        );
        input.write_all(b"2").unwrap();
        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn recorder_payload_before_manifest() {
        use std::io::{BufRead, Write};
        use std::process::{Command, Stdio};

        let (session, small, recovery) = (key(1), key(2), key(3));
        if let Some(path) = std::env::var_os(PAYLOAD_PATH) {
            payload_child(path);
            return;
        }

        for aside in [false, true] {
            for kill in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let records = Records::new(dir.path()).isolated();
                if aside {
                    let (persist, _) = Persist::open(records.clone()).unwrap();
                    persist.draft(&recovery, RECOVERY_DRAFT);
                    persist.flush().unwrap();
                    drop(persist);
                    let mut file = published(&records);
                    file.version += 1;
                    std::fs::write(records.workbench(), file.encode().unwrap()).unwrap();
                }
                let (persist, _) = Persist::open(records.clone()).unwrap();
                persist.tabs([&session, &small].into_iter(), Some(0));
                persist.draft(&session, PRIOR_DRAFT);
                persist.draft(&small, SMALL_DRAFT);
                persist.flush().unwrap();
                drop(persist);
                let mut command = Command::new(std::env::current_exe().unwrap());
                command
                    .args([
                        "--exact",
                        "persist::tests::recorder_payload_before_manifest",
                        "--nocapture",
                    ])
                    .env(PAYLOAD_PATH, dir.path())
                    .env_remove("EV_TEST_PAYLOAD_WINDOW_ASIDE");
                if aside {
                    command.env("EV_TEST_PAYLOAD_WINDOW_ASIDE", "1");
                }
                let mut child = Process(
                    command
                        .env(PAYLOAD_STAGE, "write")
                        .stdin(Stdio::piped())
                        .stdout(Stdio::piped())
                        .spawn()
                        .unwrap(),
                );
                let mut input = child.0.stdin.take().unwrap();
                let output = child.0.stdout.take().unwrap();
                let (report, reports) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    for line in std::io::BufReader::new(output)
                        .lines()
                        .map_while(Result::ok)
                    {
                        if matches!(line.as_str(), "PAYLOAD VISIBLE" | "CHECKPOINT OBSERVED")
                            && report.send(line).is_err()
                        {
                            break;
                        }
                    }
                });
                let checkpoint = || reports.recv_timeout(Duration::from_secs(10)).unwrap();
                assert_eq!(checkpoint(), "PAYLOAD VISIBLE");
                input.write_all(b"?").unwrap();
                assert_eq!(checkpoint(), "CHECKPOINT OBSERVED");
                let file = published(&records);
                let name = record_key(&session).name();
                assert_eq!(
                    draft_payload::load(&records, &file.content.drafts[&name]).unwrap(),
                    PRIOR_DRAFT
                );
                let payloads = records.workbench_directory().join("draft-payloads");
                assert!(
                    std::fs::read_dir(payloads)
                        .unwrap()
                        .any(|entry| std::fs::read(entry.unwrap().path()).unwrap()
                            == NEW_DRAFT.as_bytes())
                );
                assert_payload_aside(&records, aside);
                if kill {
                    child.0.kill().unwrap();
                    assert!(!child.finish().success());
                } else {
                    input.write_all(b"!").unwrap();
                    assert!(child.finish().success());
                }
                let mut reopen = Process(
                    command
                        .env(PAYLOAD_STAGE, if kill { "restart" } else { "publish" })
                        .stdin(Stdio::null())
                        .stdout(Stdio::inherit())
                        .spawn()
                        .unwrap(),
                );
                assert!(reopen.finish().success());
            }
        }
    }

    #[test]
    #[ignore = "baseline benchmark; run separately on a quiet host"]
    fn measure_preseeded_recorder_latency() {
        use std::time::Instant;
        let percentile = |samples: &mut [Duration]| {
            samples.sort_unstable();
            samples[(samples.len() * 95).div_ceil(100) - 1]
        };
        for queued in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let records = Records::new(dir.path()).isolated();
            for i in 0..10_000 {
                draft_payload::save(&records, &format!("preseed {i:05}")).unwrap();
            }
            // Start the predecessor without waiting for the product debounce.
            let (persist, _) = Persist::open_inner(
                records.clone(),
                Duration::ZERO,
                #[cfg(all(target_os = "macos", feature = "perf"))]
                None,
            )
            .unwrap();
            let session = key(1);
            let mut flush = Vec::new();
            let mut save = Vec::new();
            let mut transaction = Vec::new();
            let mut root = Vec::new();
            let mut sync = Vec::new();
            for i in 0..100 {
                let release = if queued {
                    let (entered, active) = std::sync::mpsc::channel();
                    let (release, released) = std::sync::mpsc::channel();
                    // Occupy the actual lane before submitting the draft. This
                    // transaction never writes; the save probe releases it only
                    // after enqueue, so batch iteration order cannot bypass it.
                    persist
                        .recorder
                        .transact(&dir.path().join("benchmark-gate"), move || {
                            entered.send(()).unwrap();
                            released
                                .recv_timeout(Duration::from_secs(10))
                                .map_err(io::Error::other)
                        })
                        .unwrap();
                    active.recv_timeout(Duration::from_secs(10)).unwrap();
                    Some(release)
                } else {
                    None
                };
                let (timing, measured) = std::sync::mpsc::channel();
                *lock(&persist.shared.save_probe) = Some(SaveProbe {
                    measured: timing,
                    release,
                });
                let expected = format!("flush {i}");
                persist.draft(&session, &expected);
                let start = Instant::now();
                persist.flush().unwrap();
                flush.push(start.elapsed());
                let (end_to_end, pass, synced) =
                    measured.recv_timeout(Duration::from_secs(10)).unwrap();
                save.push(end_to_end);
                transaction.push(pass);
                sync.push(synced);
                let start = Instant::now();
                let file = published(&records);
                let name = record_key(&session).name();
                let reference = &file.content.drafts[&name];
                assert!(matches!(reference, Draft::Payload(_)));
                root.push(start.elapsed());
                assert_eq!(draft_payload::load(&records, reference).unwrap(), expected);
            }
            let max_pass = *transaction.iter().max().unwrap();
            println!(
                "queued={queued}, n=100, 10000 distinct 13-byte seed payloads: zero debounce; enqueue-to-save p95={:?}, flush p95={:?}, max workbench transaction={max_pass:?}, root read/decode/check max={:?}, manifest directory+parent sync max={:?}",
                percentile(&mut save),
                percentile(&mut flush),
                root.iter().max().unwrap(),
                sync.iter().max().unwrap()
            );
        }
    }

    #[test]
    fn measure_retained_payloads_after_revisions_and_send_clear() {
        for isolated in [false, true] {
            for aside in [false, true] {
                measure_revisions(isolated, aside);
            }
        }
    }

    fn measure_revisions(isolated: bool, aside: bool) {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        let records = if isolated {
            records.isolated()
        } else {
            records
        };
        let mut recovery = BTreeMap::new();
        if aside {
            let (persist, _) = Persist::open(records.clone()).unwrap();
            persist.draft(&key(3), "recovery draft");
            persist.flush().unwrap();
            drop(persist);
            let mut file = published(&records);
            recovery.clone_from(&file.content.drafts);
            file.version += 1;
            std::fs::write(records.workbench(), file.encode().unwrap()).unwrap();
        }
        let (persist, _) = Persist::open(records.clone()).expect("open");
        let (sent, other) = (key(1), key(2));
        let other_text = "keep this draft";
        persist.tabs([&sent, &other].into_iter(), Some(0));
        persist.draft(&other, other_text);

        let read_manifest = || {
            let file = published(&records);
            file.content.drafts
        };
        let measure = |stage: &str| {
            let current = read_manifest();
            let mut totals = [(0, 0, 0); 3];
            for entry in std::fs::read_dir(records.workbench_directory().join("draft-payloads"))
                .expect("payload directory")
            {
                let entry = entry.expect("payload entry");
                let name = entry.file_name();
                let name = name.as_encoded_bytes();
                if name.len() == 64
                    && name.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
                    && entry.file_type().expect("entry type").is_file()
                {
                    let references = |drafts: &BTreeMap<String, Draft>| {
                        drafts.values().any(|draft| {
                        matches!(draft, Draft::Payload(hash) if hash.as_bytes() == name)
                    })
                    };
                    let class = if references(&current) {
                        0
                    } else if references(&recovery) {
                        1
                    } else {
                        2
                    };
                    let meta = entry.metadata().expect("payload metadata");
                    let (count, logical, allocated) = &mut totals[class];
                    *count += 1;
                    *logical += meta.len();
                    *allocated += meta.blocks() * 512;
                }
            }
            // Observational baseline, not a contract to retain orphaned payloads.
            println!(
                "isolated={isolated} aside={aside} {stage}: (files, logical, allocated) current={:?} recovery-pinned={:?} unreferenced-on-known-roots={:?}; uncertain reachability={aside}",
                totals[0], totals[1], totals[2]
            );
        };
        let body = "é".repeat(524_280);
        for revision in 1..=8 {
            let text = format!("{revision}{body}");
            persist.draft(&sent, &text);
            persist.flush().expect("publish revision");
            let drafts = read_manifest();
            let name = record_key(&sent).name();
            let reference = &drafts[&name];
            assert!(matches!(reference, Draft::Payload(_)));
            assert_eq!(
                draft_payload::load(&records, reference).expect("payload"),
                text
            );
            measure(&format!("revision {revision}"));
        }

        // Send reports the emptied composer through remember_draft.
        persist.draft(&sent, "");
        persist.flush().expect("publish clear");
        let drafts = read_manifest();
        assert!(!drafts.contains_key(&record_key(&sent).name()));
        assert!(matches!(
            drafts[&record_key(&other).name()],
            Draft::Payload(_)
        ));
        measure("after Send-style clear");
        drop(persist);
        let (_persist, restored) = Persist::open(records.clone()).expect("reopen");
        measure("after restart");
        assert_eq!(restored.session(&sent).draft, "");
        assert_eq!(restored.session(&other).draft, other_text);
    }

    #[test]
    fn a_workbench_flush_handle_keeps_the_writer_lock() {
        let dir = tempfile::tempdir().unwrap();
        let records = Records::new(dir.path()).isolated();
        let (persist, _) = Persist::open(records.clone()).unwrap();
        persist.tabs([key(1)].iter(), Some(0));
        persist.draft(&key(1), "kept");
        let handle = persist.flush_handle();
        drop(persist);
        let blocked = Persist::open(records.clone())
            .err()
            .expect("the flush handle still owns the writer");
        assert_eq!(blocked.kind(), std::io::ErrorKind::WouldBlock);
        handle.flush_generation().1.unwrap();
        drop(handle);
        let (_persist, restored) = Persist::open(records).expect("writer released its lock");
        assert_eq!(restored.session(&key(1)).draft, "kept");
    }

    #[test]
    fn a_set_aside_workbench_keeps_its_published_draft_recoverable() {
        for isolated in [false, true] {
            assert_set_aside_draft_recoverable(isolated);
        }
    }

    fn assert_set_aside_draft_recoverable(isolated: bool) {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        let records = if isolated {
            records.isolated()
        } else {
            records
        };
        let (persist, _) = Persist::open(records.clone()).expect("open");
        let session = key(1);
        let name = record_key(&session).name();
        let original = "recover this exact text: café\n";
        persist.tabs([&session].into_iter(), Some(0));
        persist.draft(&session, original);
        persist.flush().expect("publish original draft");
        drop(persist);

        let mut file = published(&records);
        assert!(matches!(file.content.drafts[&name], Draft::Payload(_)));
        file.version += 1;
        let unsupported = file.encode().expect("encode unsupported workbench");
        std::fs::write(records.workbench(), &unsupported).expect("install unsupported workbench");

        let (persist, restored) = Persist::open(records.clone()).expect("open");
        assert_eq!(restored.session(&session).draft, "");
        persist.tabs([&session].into_iter(), Some(0));
        persist.draft(&session, "new draft");
        persist.flush().expect("publish after set-aside");
        drop(persist);

        let aside = records
            .workbench_directory()
            .join("workbench.json.unusable");
        let bytes = std::fs::read(aside).expect("read set-aside workbench");
        assert_eq!(bytes, unsupported);
        let backup: WorkbenchFile = serde_json::from_slice(&bytes).expect("decode recovery refs");
        assert_eq!(
            draft_payload::load(&records, &backup.content.drafts[&name])
                .expect("recover set-aside payload"),
            original
        );
        let (_persist, restored) = Persist::open(records).expect("reopen fresh workbench");
        assert_eq!(restored.session(&session).draft, "new draft");
    }

    #[test]
    fn a_refused_draft_keeps_its_previous_text_without_blocking_others() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        let (persist, _) = Persist::open(records.clone()).expect("open");
        persist.tabs([key(1), key(2)].iter(), Some(0));
        persist.draft(&key(1), "previous");
        persist.flush().expect("seed");
        persist.draft(&key(1), &"x".repeat(1024 * 1024 + 1));
        persist.draft(&key(2), "unrelated");
        for _ in 0..2 {
            persist.flush().expect_err("individual draft over limit");
        }
        let (_, restored) = Persist::open(records.clone()).expect("reopen");
        assert_eq!(restored.session(&key(1)).draft, "previous");
        assert_eq!(restored.session(&key(2)).draft, "unrelated");
        persist.draft(&key(1), "repaired");
        persist.flush().expect("retry latest");
        let (_, restored) = Persist::open(records).expect("reopen after repair");
        assert_eq!(restored.session(&key(1)).draft, "repaired");
    }

    #[test]
    fn workbench_metadata_budget_counts_encoded_bytes() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        let (persist, _) = Persist::open_inner(
            records.clone(),
            Duration::from_secs(60),
            #[cfg(all(target_os = "macos", feature = "perf"))]
            None,
        )
        .expect("open");
        let plain = "abc".repeat(250_000);
        let escaped = "\"\\\n".repeat(250_000);
        assert_eq!(plain.len(), escaped.len());
        persist.tabs((1..=4).map(key).collect::<Vec<_>>().iter(), Some(0));
        let metadata = |text: &str| serde_json::json!([text, text, text]);
        lock(&persist.shared.model)
            .file
            .extra
            .insert("future".into(), metadata(&plain));
        persist.draft(&key(4), "old small draft");
        persist.flush().expect("plain control fits");
        let previous = std::fs::read(records.workbench()).expect("plain workbench");
        {
            let _turn = lock(&persist.shared.turn);
            persist.draft(&key(4), "intermediate small draft");
            write_now(
                &persist.shared,
                &persist.recorder,
                false,
                &records,
                #[cfg(all(target_os = "macos", feature = "perf"))]
                None,
            );
        }

        lock(&persist.shared.model)
            .file
            .extra
            .insert("future".into(), metadata(&escaped));
        persist.draft(&key(4), "new small draft");
        persist.layout(333.0, true);
        for _ in 0..2 {
            let error = persist
                .flush()
                .expect_err("encoded aggregate exceeds the cap");
            assert!(error.to_string().contains("4 MiB"), "{error}");
            assert!(persist.failed());
            assert!(
                std::fs::read(records.workbench()).unwrap() == previous,
                "failed snapshot changed the prior file"
            );
        }
        let (_, restored) = Persist::open(records.clone()).expect("reopen after failure");
        assert_eq!(restored.sidebar_width, 333.0);
        assert_eq!(restored.session(&key(4)).draft, "old small draft");

        lock(&persist.shared.model).file.extra.insert(
            "future".into(),
            serde_json::json!([plain, escaped, escaped]),
        );
        persist.layout(334.0, true);
        persist.flush().expect("replacement fits");
        assert!(!persist.failed());
        let (_, restored) = Persist::open(records).expect("reopen after repair");
        assert_eq!(restored.session(&key(4)).draft, "new small draft");
    }

    #[test]
    fn a_visible_manifest_is_the_fallback_even_if_its_sync_fails() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        let mut state = DraftState {
            committed: BTreeMap::new(),
            saved: BTreeMap::new(),
            home: None,
            set_aside: false,
            before_publish: None,
        };
        let name = "alpha/s1";
        let home = Arc::new(String::from("Home"));
        let save =
            |state: &mut DraftState, text: &str, sync: fn(&std::path::Path) -> io::Result<()>| {
                state.save(
                    &records,
                    WorkbenchFile::default(),
                    vec![(name.into(), Arc::from(text))],
                    Some(home.clone()),
                    sync,
                )
            };
        save(&mut state, "old", atomic::sync_directory).expect("seed");
        save(&mut state, "visible", |directory| {
            let records = Records::new(directory.parent().unwrap());
            let name = "alpha/s1";
            let file = published(&records);
            assert_eq!(
                draft_payload::load(&records, &file.content.drafts[name]).unwrap(),
                "visible"
            );
            Err(io::Error::other("sync failed"))
        })
        .expect_err("manifest not acknowledged");
        assert!(
            state.home.is_none(),
            "directory sync did not acknowledge Home"
        );
        save(
            &mut state,
            &"x".repeat(1024 * 1024 + 1),
            atomic::sync_directory,
        )
        .expect_err("new draft refused");
        let file = published(&records);
        assert_eq!(
            draft_payload::load(&records, &file.content.drafts[name]).unwrap(),
            "visible"
        );
    }

    #[test]
    fn retry_recreates_payloads_lost_when_repairing_the_workbench_directory() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        let (persist, _) = Persist::open(records.clone()).expect("open");
        std::fs::create_dir_all(records.workbench()).expect("block manifest");
        persist.tabs([key(1)].iter(), Some(0));
        persist.draft(&key(1), "latest draft");
        persist.home_draft(Some("latest Home".into()));
        persist.flush().expect_err("blocked manifest");
        std::fs::rename(records.workbench_directory(), dir.path().join("backup"))
            .expect("move blocked workbench and staged payloads");
        persist.flush().expect("retry the same draft");
        let file = published(&records);
        let digest = file.content.extra[HOME_DRAFT]["digest"].as_str().unwrap();
        assert_eq!(
            draft_payload::load(&records, &Draft::Payload(digest.into())).unwrap(),
            "latest Home"
        );
        let (_, restored) = Persist::open(records).expect("reopen after repair");
        assert_eq!(restored.session(&key(1)).draft, "latest draft");
    }

    #[test]
    fn a_blocked_payload_can_retry_without_changing_the_draft() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        let (persist, _) = Persist::open(records.clone()).expect("open");
        persist.tabs([key(1), key(2)].iter(), Some(0));
        persist.draft(&key(1), "previous");
        persist.flush().expect("seed");
        let payload = draft_payload::save(&records, "latest").expect("seed unreferenced payload");
        let Draft::Payload(id) = payload else {
            panic!("payload reference")
        };
        let blocked = records
            .workbench_directory()
            .join("draft-payloads")
            .join(id);
        std::fs::remove_file(&blocked).expect("remove unreferenced payload");
        std::fs::create_dir(&blocked).expect("block only this payload");
        persist.draft(&key(1), "latest");
        persist.draft(&key(2), "unrelated");
        persist.flush().expect_err("blocked payload");
        let (_, restored) = Persist::open(records.clone()).expect("reopen");
        assert_eq!(restored.session(&key(1)).draft, "previous");
        assert_eq!(restored.session(&key(2)).draft, "unrelated");
        std::fs::remove_dir(blocked).expect("repair destination");
        persist.flush().expect("retry the same draft");
        let (_, restored) = Persist::open(records).expect("reopen after repair");
        assert_eq!(restored.session(&key(1)).draft, "latest");
    }

    #[test]
    fn a_new_payload_can_be_saved_alongside_inline_drafts() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        let (persist, _) = Persist::open(records.clone()).expect("open");
        persist.tabs([key(1), key(2), key(3)].iter(), Some(0));
        persist.flush().expect("seed tabs");
        drop(persist);
        let mut file = published(&records);
        file.content
            .drafts
            .insert("alpha/s1".into(), Draft::Inline("inline draft".into()));
        atomic::write(&records.workbench(), &file.encode().expect("encode"))
            .expect("write manifest");

        let (persist, _) = Persist::open(records.clone()).expect("open current workbench");
        persist.draft(&key(3), "new payload");
        persist.flush().expect("save new draft");
        let (_, restored) = Persist::open(records).expect("reopen mixed drafts");
        assert_eq!(restored.session(&key(1)).draft, "inline draft");
        assert_eq!(restored.session(&key(3)).draft, "new payload");
    }

    #[test]
    fn a_change_reaches_the_disk_after_the_products_750_ms_and_not_before() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        let (persist, _) = Persist::open(records.clone()).expect("open");
        let started = std::time::Instant::now();
        persist.tabs([key(1)].iter(), Some(0));
        while !records.workbench().exists() {
            assert!(started.elapsed() < Duration::from_secs(20), "never written");
            std::thread::sleep(Duration::from_millis(10));
        }
        // no upper bound: how long a write takes is up to the disk
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(700), "after {waited:?}");
    }

    #[test]
    fn a_noop_flush_reuses_the_workbench_generation() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        let (persist, _) = Persist::open(records.clone()).expect("open");
        persist.draft(&key(1), "first draft");
        let handle = persist.flush_handle();
        let (first, result) = handle.flush_generation();
        result.expect("first flush");
        assert!(first > 0);
        persist.draft(&key(1), "first draft");
        let (unchanged, result) = handle.flush_generation();
        result.expect("no-op flush");
        assert_eq!(unchanged, first);
        persist.draft(&key(1), "latest draft");
        let (latest, result) = std::thread::spawn(move || handle.flush_generation())
            .join()
            .expect("flush worker");
        result.expect("latest flush");
        assert!(latest > unchanged);
    }

    #[test]
    fn the_tail_is_remembered_as_no_anchor() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        {
            let (persist, _) = Persist::open(records.clone()).expect("open");
            persist.tabs([key(1)].iter(), Some(0));
            anchored(&persist, &key(1), Some((5, 1.0)));
            anchored(&persist, &key(1), None);
            persist.flush().expect("flush");
        }
        let (_persist, restored) = Persist::open(records).expect("reopen");
        assert_eq!(restored.session(&key(1)).anchor, None);
    }

    #[test]
    fn following_is_kept_apart_from_where_the_view_is() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        {
            let (persist, _) = Persist::open(records.clone()).expect("open");
            persist.tabs([key(1), key(2)].iter(), Some(0));
            // an empty feed that never followed is at its end, not following
            while !persist.anchor(&key(1), None, false) {
                std::thread::yield_now();
            }
            while !persist.anchor(&key(2), None, true) {
                std::thread::yield_now();
            }
            persist.flush().expect("flush");
        }
        let (_persist, restored) = Persist::open(records).expect("reopen");
        let (untouched, followed) = (restored.session(&key(1)), restored.session(&key(2)));
        assert!(!untouched.follow && untouched.anchor.is_none());
        assert!(followed.follow && followed.anchor.is_none());
    }

    #[test]
    fn words_for_a_closed_tab_leave_its_place_alone() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        {
            let (persist, _) = Persist::open(records.clone()).expect("open");
            persist.tabs([key(1)].iter(), Some(0));
            anchored(&persist, &key(1), Some((5, 1.0)));
            persist.tabs(std::iter::empty(), None);
            persist.flush().expect("flush");
        }
        {
            let (persist, _) = Persist::open(records.clone()).expect("reopen");
            persist.draft(&key(1), "from the panel");
            persist.flush().expect("flush");
        }
        let (_persist, restored) = Persist::open(records).expect("reopen");
        assert_eq!(restored.session(&key(1)).anchor, Some((5, 1.0)));
    }

    #[test]
    fn an_anchor_offered_while_the_model_is_busy_is_not_taken() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        {
            let (persist, _) = Persist::open(records.clone()).expect("open");
            persist.tabs([key(1)].iter(), Some(0));
            anchored(&persist, &key(1), Some((5, 1.0)));
            // the writer holds the model: the tail is not taken, and the
            // anchor stays where it was until it is offered again
            let busy = lock(&persist.shared.model);
            assert!(!persist.anchor(&key(1), None, false));
            drop(busy);
            let handle = persist.flush_handle();
            let (old, saved) = handle.flush_generation();
            saved.expect("old receipt");
            anchored(&persist, &key(1), Some((9, 2.0)));
            assert_ne!(
                persist.generation(),
                old,
                "old receipt cannot cover the retried anchor"
            );
            let (new, saved) = handle.flush_generation();
            saved.expect("new receipt");
            assert_eq!(new, persist.generation());
        }
        let (_persist, restored) = Persist::open(records).expect("reopen");
        assert_eq!(restored.session(&key(1)).anchor, Some((9, 2.0)));
    }

    #[test]
    fn fields_and_tabs_the_window_does_not_own_survive_a_rewrite() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        std::fs::create_dir_all(records.workbench_directory()).expect("dir");
        let text = r#"{"version":1,"future":7,"content":{"state":{"workbench":{"columns":[{"id":1,"tabs":[["alpha","s1"],{"owner":["alpha","s1"],"id":"t1"}],"active":["alpha","s1"],"width":640.0}],"focused":["alpha","s1"],"next_id":2},"surfaces":[]}}}"#;
        std::fs::write(records.workbench(), text).expect("write");
        let (persist, restored) = Persist::open(records.clone()).expect("open");
        assert_eq!(restored.tabs, vec![key(1)]);
        persist.tabs([key(1), key(2)].iter(), Some(1));
        persist.flush().expect("flush");
        let back = std::fs::read_to_string(records.workbench()).expect("read");
        assert!(back.contains("\"future\":7"), "{back}");
        assert!(back.contains("\"t1\""), "the terminal tab stays: {back}");
        assert!(back.contains("s2"));
    }

    #[test]
    fn an_unusable_workbench_moved_by_the_user_does_not_block_retry() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        std::fs::create_dir_all(records.workbench_directory()).expect("dir");
        std::fs::write(records.workbench(), r#"{"version":9}"#).expect("write");
        let (persist, _) = Persist::open(records.clone()).expect("open");
        persist.draft(&key(1), "recover me");
        persist.tabs([key(1)].iter(), Some(0));
        std::fs::create_dir(
            records
                .workbench_directory()
                .join("workbench.json.unusable"),
        )
        .expect("block backup");
        assert!(persist.flush().is_err());
        std::fs::rename(records.workbench(), dir.path().join("saved.json")).expect("move original");
        persist.flush().expect("retry after moving the original");
        let (_, restored) = Persist::open(records).expect("reopen");
        assert_eq!(restored.session(&key(1)).draft, "recover me");
    }

    #[test]
    fn an_unusable_workbench_is_set_aside_not_overwritten() {
        let dir = tempfile::tempdir().expect("dir");
        let records = Records::new(dir.path());
        std::fs::create_dir_all(records.workbench_directory()).expect("dir");
        std::fs::write(records.workbench(), r#"{"version":9}"#).expect("write");
        let blocked_aside = records
            .workbench_directory()
            .join("workbench.json.unusable");
        std::fs::create_dir(&blocked_aside).expect("block backup");
        let (persist, restored) = Persist::open(records.clone()).expect("open");
        assert_eq!(restored.tabs, []);
        persist.tabs([key(1)].iter(), Some(0));
        assert!(
            persist.flush().is_err(),
            "a failed backup refuses replacement"
        );
        assert!(persist.failed());
        assert_eq!(
            std::fs::read_to_string(records.workbench()).unwrap(),
            r#"{"version":9}"#
        );
        std::fs::remove_dir(blocked_aside).expect("unblock backup");
        persist.tabs([key(1), key(2)].iter(), Some(1));
        persist.flush().expect("flush");
        let aside = records
            .workbench_directory()
            .join("workbench.json.unusable");
        assert_eq!(
            std::fs::read_to_string(aside).expect("aside"),
            r#"{"version":9}"#
        );
        assert!(
            std::fs::read_to_string(records.workbench())
                .expect("new")
                .contains("s1")
        );
    }
}
