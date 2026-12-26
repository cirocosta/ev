//! behavior through the public operations: real files, a fake clock, and
//! session ports that read a line-based stand-in for the journal format.

use super::*;
use std::collections::{BTreeSet, HashMap, VecDeque};
use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::Path;
use std::sync::mpsc::{Receiver, Sender, channel};

#[derive(Clone, Debug, PartialEq)]
struct Entry {
    id: String,
    status: String,
    updated: String,
    title: String,
    controller: String,
    watchers: usize,
    shells: usize,
    assistant: Option<String>,
    assistant_unknown: bool,
    damaged: Option<String>,
}

/// stops a port call after it has read its input.
struct Gate {
    entered: Sender<()>,
    release: Receiver<()>,
}

struct Paused {
    entered: Receiver<()>,
    release: Sender<()>,
}

fn gate() -> (Gate, Paused) {
    let (entered, entered_rx) = channel();
    let (release_tx, release) = channel();
    let paused = Paused {
        entered: entered_rx,
        release: release_tx,
    };
    (Gate { entered, release }, paused)
}

fn pass(gate: Option<Gate>) {
    if let Some(gate) = gate {
        gate.entered.send(()).unwrap();
        gate.release.recv().unwrap();
    }
}

struct Live {
    version: u64,
    shells: usize,
    entry: Entry,
}

#[derive(Default)]
struct Shared {
    dir: PathBuf,
    loaded: Mutex<HashMap<SessionId, Live>>,
    loaded_probes: AtomicUsize,
    watchers: Mutex<HashMap<SessionId, usize>>,
    folds: Mutex<Vec<SessionId>>,
    folding: AtomicUsize,
    most_folding: AtomicUsize,
    fold_gates: Mutex<HashMap<SessionId, Gate>>,
    open_gates: Mutex<HashMap<SessionId, Gate>>,
    /// taken in order, one per call that finds the session loaded.
    loaded_gates: Mutex<VecDeque<Gate>>,
    /// taken by the next call that finds the session not loaded.
    absent_gate: Mutex<Option<Gate>>,
    sort_gate: Mutex<Option<Gate>>,
    updated_reads: AtomicUsize,
    encode_gate: Mutex<Option<Gate>>,
    unreadable: Mutex<BTreeSet<SessionId>>,
    damage_log: Mutex<Vec<SessionId>>,
    /// every fold waits here until this many are running.
    rendezvous: Mutex<Option<Arc<std::sync::Barrier>>>,
    millis: AtomicU64,
}

struct Fake(Arc<Shared>);

fn blank(id: SessionId) -> Entry {
    Entry {
        id: id.to_string(),
        status: "idle".into(),
        updated: String::new(),
        title: String::new(),
        controller: String::new(),
        watchers: 0,
        shells: 0,
        assistant: None,
        assistant_unknown: false,
        damaged: None,
    }
}

/// `header <id> [companion|assistant=<name>]`, `title <updated> <text>`,
/// `delete`. an unterminated last line is a torn tail.
fn parse_journal(id: SessionId, text: &str) -> Fold<Entry, Option<String>> {
    let complete = text.rfind('\n').map_or("", |end| &text[..end]);
    let mut entry = blank(id);
    let (mut header_id, mut hidden, mut header) = (String::new(), false, None);
    for line in complete.lines() {
        let words: Vec<_> = line.splitn(3, ' ').collect();
        match words[..] {
            ["header", id] => {
                header_id = id.into();
                header = Some(None);
            }
            ["header", id, extra] => {
                header_id = id.into();
                hidden |= extra == "companion";
                entry.assistant = extra.strip_prefix("assistant=").map(Into::into);
                header = Some(entry.assistant.clone());
            }
            ["title", updated, title] => {
                entry.updated = updated.into();
                entry.title = title.into();
            }
            ["delete"] => hidden = true,
            _ => {
                let error = format!("bad record: {line}");
                return Fold::Invalid { error, header };
            }
        }
    }
    if complete.is_empty() {
        return Fold::Empty;
    }
    Fold::Session {
        header_id,
        hidden,
        entry,
    }
}

impl Sessions for Fake {
    type Entry = Entry;
    type Header = Option<String>;
    const MAX_JOURNAL_BYTES: u64 = u64::MAX;

    fn fold(&self, id: SessionId) -> FoldRead<Entry, Option<String>> {
        let running = self.0.folding.fetch_add(1, Ordering::SeqCst) + 1;
        self.0.most_folding.fetch_max(running, Ordering::SeqCst);
        self.0.folds.lock().unwrap().push(id);
        let gate = self.0.open_gates.lock().unwrap().remove(&id);
        pass(gate);
        let capture = || -> io::Result<_> {
            let file = fs::File::open(self.0.dir.join(format!("{id}.jsonl")))?;
            let before = FileKey::of(&file.metadata()?);
            let mut text = String::new();
            (&file).take(before.size).read_to_string(&mut text)?;
            Ok((file, before, text))
        };
        let captured = capture();
        let barrier = self.0.rendezvous.lock().unwrap().clone();
        if let Some(barrier) = barrier {
            barrier.wait();
        }
        let gate = self.0.fold_gates.lock().unwrap().remove(&id);
        pass(gate);
        self.0.folding.fetch_sub(1, Ordering::SeqCst);
        if self.0.unreadable.lock().unwrap().contains(&id) {
            return Err(io::Error::other(format!("cannot read {id}")));
        }
        let (file, before, text) = captured?;
        let after = FileKey::of(&file.metadata()?);
        Ok((text.len() as u64 == before.size).then(|| CapturedFold {
            before,
            after,
            fold: parse_journal(id, &text),
        }))
    }

    fn loaded(&self, id: SessionId, known: Option<LoadedKey>) -> Loaded<Entry> {
        self.0.loaded_probes.fetch_add(1, Ordering::Relaxed);
        let loaded = self.0.loaded.lock().unwrap();
        let Some(live) = loaded.get(&id) else {
            drop(loaded);
            let gate = self.0.absent_gate.lock().unwrap().take();
            pass(gate);
            return Loaded::Absent;
        };
        let key = LoadedKey {
            instance: 0,
            version: live.version,
            shells: live.shells,
        };
        if known == Some(key) {
            return Loaded::Unchanged;
        }
        let mut entry = live.entry.clone();
        entry.shells = live.shells;
        drop(loaded);
        let gate = self.0.loaded_gates.lock().unwrap().pop_front();
        pass(gate);
        Loaded::Changed {
            key,
            entry: Some(entry),
        }
    }

    fn dynamic_ids(&self) -> HashSet<SessionId> {
        let mut ids: HashSet<_> = self.0.loaded.lock().unwrap().keys().copied().collect();
        ids.extend(
            self.0
                .watchers
                .lock()
                .unwrap()
                .iter()
                .filter_map(|(&id, &n)| (n != 0).then_some(id)),
        );
        ids
    }

    fn watchers(&self, id: SessionId) -> usize {
        self.0.watchers.lock().unwrap().get(&id).map_or(0, |n| *n)
    }

    fn placeholder(
        &self,
        id: SessionId,
        error: &str,
        header: Option<&Option<String>>,
        modified: SystemTime,
    ) -> Entry {
        let since = modified.duration_since(SystemTime::UNIX_EPOCH).unwrap();
        Entry {
            status: "closed".into(),
            title: "Damaged journal".into(),
            updated: format!("{:020}", since.as_nanos()),
            damaged: Some(error.into()),
            assistant: header.cloned().flatten(),
            assistant_unknown: header.is_none(),
            ..blank(id)
        }
    }

    fn set_watchers(&self, entry: &mut Entry, watchers: usize) {
        entry.watchers = watchers;
    }

    fn updated<'a>(&self, entry: &'a Entry) -> &'a str {
        self.0.updated_reads.fetch_add(1, Ordering::Relaxed);
        let gate = self.0.sort_gate.lock().unwrap().take();
        pass(gate);
        &entry.updated
    }

    fn legacy_visible(&self, entry: &Entry) -> bool {
        entry.assistant.as_deref().is_none_or(|a| a == "default")
    }

    fn encode(&self, entry: &Entry) -> Vec<u8> {
        let gate = self.0.encode_gate.lock().unwrap().take();
        pass(gate);
        assert_eq!((entry.watchers, &entry.damaged), (0, &None));
        let assistant = entry.assistant.clone().unwrap_or_default();
        let fields = [&entry.id, &entry.updated, &entry.title, &assistant];
        fields.map(String::as_str).join("\n").into_bytes()
    }

    fn decode(&self, bytes: &[u8]) -> Option<Entry> {
        let text = std::str::from_utf8(bytes).ok()?;
        let [id, updated, title, assistant] = text.split('\n').collect::<Vec<_>>()[..] else {
            return None;
        };
        Some(Entry {
            updated: updated.into(),
            title: title.into(),
            assistant: (!assistant.is_empty()).then(|| assistant.into()),
            ..blank(SessionId::parse(id)?)
        })
    }

    fn log_damage(&self, id: SessionId, _: &str) {
        self.0.damage_log.lock().unwrap().push(id);
    }
}

struct FakeClock(Arc<Shared>);

impl Clock for FakeClock {
    fn wall(&self) -> SystemTime {
        SystemTime::now() + Duration::from_millis(self.0.millis.load(Ordering::SeqCst))
    }

    fn monotonic(&self) -> Instant {
        static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        *EPOCH.get_or_init(Instant::now)
            + Duration::from_millis(self.0.millis.load(Ordering::SeqCst))
    }
}

struct World {
    shared: Arc<Shared>,
    catalog: Catalog<Fake>,
}

impl Drop for World {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(self.dir());
    }
}

fn open(shared: &Arc<Shared>, projection_version: u32) -> Catalog<Fake> {
    Catalog::open(
        Fake(Arc::clone(shared)),
        Box::new(FsDirectory(shared.dir.clone())),
        Box::new(FakeClock(Arc::clone(shared))),
        Some(Cache {
            directory: shared.dir.clone(),
            projection_version,
        }),
    )
}

fn world() -> World {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let name = format!(
        "catalog-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    let dir = std::env::temp_dir().join(name);
    fs::create_dir_all(&dir).unwrap();
    let shared = Arc::new(Shared {
        dir,
        ..Shared::default()
    });
    let catalog = open(&shared, 10);
    World { shared, catalog }
}

fn id(n: u8) -> SessionId {
    SessionId([n; 16])
}

impl World {
    fn dir(&self) -> &Path {
        &self.shared.dir
    }

    fn path(&self, id: SessionId) -> PathBuf {
        self.dir().join(format!("{id}.jsonl"))
    }

    fn cache(&self) -> PathBuf {
        self.dir().join(CACHE_FILE_NAME)
    }

    fn write(&self, id: SessionId, text: &str) {
        fs::write(self.path(id), text).unwrap();
    }

    fn append(&self, id: SessionId, text: &str) {
        let mut file = OpenOptions::new().append(true).open(self.path(id)).unwrap();
        file.write_all(text.as_bytes()).unwrap();
    }

    /// a session as another process would leave it.
    fn session(&self, n: u8, updated: &str) -> SessionId {
        let id = id(n);
        self.write(id, &format!("header {id}\ntitle {updated} t{n}\n"));
        id
    }

    fn key(&self, id: SessionId) -> FileKey {
        FileKey::of(&fs::symlink_metadata(self.path(id)).unwrap())
    }

    fn load(&self, id: SessionId, version: u64, title: &str) {
        let entry = Entry {
            updated: "5".into(),
            title: title.into(),
            ..blank(id)
        };
        let live = Live {
            version,
            shells: 0,
            entry,
        };
        self.shared.loaded.lock().unwrap().insert(id, live);
        self.catalog.changed(id);
    }

    fn unload(&self, id: SessionId) {
        self.shared.loaded.lock().unwrap().remove(&id);
    }

    fn watch(&self, id: SessionId, watchers: usize) {
        self.shared.watchers.lock().unwrap().insert(id, watchers);
        self.catalog.touched();
    }

    fn pause_fold(&self, id: SessionId) -> Paused {
        let (gate, paused) = gate();
        self.shared.fold_gates.lock().unwrap().insert(id, gate);
        paused
    }

    fn pause_open(&self, id: SessionId) -> Paused {
        let (gate, paused) = gate();
        self.shared.open_gates.lock().unwrap().insert(id, gate);
        paused
    }

    /// pauses the next reader that finds a loaded session changed.
    fn pause_loaded(&self) -> Paused {
        let (gate, paused) = gate();
        self.shared.loaded_gates.lock().unwrap().push_back(gate);
        paused
    }

    fn advance(&self, time: Duration) {
        let millis = u64::try_from(time.as_millis()).unwrap();
        self.shared.millis.fetch_add(millis, Ordering::SeqCst);
    }

    fn listing(&self) -> Listing<Entry> {
        self.catalog.list_shared().unwrap()
    }

    fn titles(&self) -> Vec<String> {
        titles(&self.catalog)
    }

    fn folds(&self) -> usize {
        self.shared.folds.lock().unwrap().len()
    }

    /// folds caused by one operation.
    fn folds_in<T>(&self, run: impl FnOnce() -> T) -> (usize, T) {
        let before = self.folds();
        let value = run();
        (self.folds() - before, value)
    }
}

fn titles(catalog: &Catalog<Fake>) -> Vec<String> {
    let listing = catalog.list_shared().unwrap();
    listing.iter().map(|row| row.title.clone()).collect()
}

fn invalid<T>(result: &Result<T, CatalogError>) -> bool {
    matches!(result, Err(CatalogError::Invalid(_)))
}

#[test]
fn rows_and_errors_follow_the_condition_table() {
    let w = world();
    let old = w.session(1, "2026-01-01");
    let tied_high = w.session(3, "2026-02-01");
    let tied_low = w.session(2, "2026-02-01");
    let companion = id(4);
    w.write(companion, &format!("header {companion} companion\n"));
    let deleting = w.session(5, "9");
    w.append(deleting, "delete\n");
    let empty = id(6);
    w.write(empty, "");
    let mismatched = id(7);
    w.write(mismatched, &format!("header {old}\n"));
    let damaged = id(8);
    w.write(
        damaged,
        &format!("header {damaged} assistant=ann\nrubbish\n"),
    );
    let headerless = id(9);
    w.write(headerless, "rubbish\n");
    let link = id(10);
    symlink(w.path(old), w.path(link)).unwrap();
    fs::write(w.dir().join("notes.jsonl"), "x").unwrap();
    w.watch(damaged, 2);

    let listing = w.listing();
    let actual: Vec<_> = listing.iter().map(|row| row.id.as_str()).collect();
    // placeholders are dated by nanoseconds with leading zeros, so they are last.
    let mut placeholders = [damaged, headerless].map(|id| (w.key(id).modified(), id));
    placeholders.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let [(_, newer), (_, older)] = placeholders;
    let expected = [tied_low, tied_high, old, newer, older].map(|id| id.to_string());
    assert_eq!(actual, expected);

    let row = w.catalog.listed(&damaged.to_string()).unwrap();
    assert_eq!((row.status.as_str(), row.watchers), ("closed", 2));
    assert_eq!(row.assistant.as_deref(), Some("ann"));
    assert!(!row.assistant_unknown);
    let nanos = w.key(damaged).modified();
    let nanos = nanos.duration_since(SystemTime::UNIX_EPOCH).unwrap();
    assert_eq!(row.updated, format!("{:020}", nanos.as_nanos()));
    let row = w.catalog.listed(&headerless.to_string()).unwrap();
    assert!(row.assistant_unknown);
    let error = CatalogError::Invalid("bad record: rubbish".into());
    assert_eq!(w.catalog.describe(&damaged.to_string()), Err(error));

    for hidden in [companion, deleting, empty, mismatched, id(99)] {
        let hidden = hidden.to_string();
        assert_eq!(w.catalog.listed(&hidden), Err(CatalogError::NotFound));
        assert_eq!(w.catalog.describe(&hidden), Err(CatalogError::NotFound));
    }
    for bad in [link.to_string(), "../x".into(), "A".repeat(32)] {
        assert!(invalid(&w.catalog.listed(&bad)));
        assert!(invalid(&w.catalog.describe(&bad)));
    }

    // a named assistant's readable header hides its row; an unreadable one shows.
    let legacy = w.catalog.list_legacy_shared().unwrap();
    assert_eq!(legacy.len(), 4);
    assert!(legacy.iter().any(|row| row.id == headerless.to_string()));

    // reading the same damaged version again is not news.
    w.catalog.changed(damaged);
    w.listing();
    let mut logged = w.shared.damage_log.lock().unwrap().clone();
    logged.sort();
    assert_eq!(logged, [damaged, headerless]);
}

#[test]
fn one_unreadable_journal_fails_the_list_but_not_its_neighbours() {
    let w = world();
    let good = w.session(1, "1");
    let bad = w.session(2, "2");
    w.shared.unreadable.lock().unwrap().insert(bad);
    let error = CatalogError::Unavailable(format!("cannot read {bad}"));

    assert_eq!(w.catalog.list_shared().unwrap_err(), error);
    assert!(w.catalog.listed(&good.to_string()).is_ok());
    let missing = id(3);
    let described = w.catalog.describe_each(vec![missing, bad, good, bad]);
    let ids: Vec<_> = described.iter().map(|(id, _)| *id).collect();
    assert_eq!(ids, [good, bad, missing]);
    assert!(described[0].1.is_ok());
    assert_eq!(described[1].1, Err(error));
    assert_eq!(described[2].1, Err(CatalogError::NotFound));

    // the failure is not remembered.
    w.shared.unreadable.lock().unwrap().clear();
    assert_eq!(w.titles(), ["t2", "t1"]);
}

#[test]
fn reads_are_passive_while_a_writer_holds_the_lock() {
    let w = world();
    let good = w.session(1, "1");
    w.append(good, "title 2 torn");
    let damaged = id(2);
    w.write(damaged, "rubbish\n");
    let old_cache = w.dir().join(".summaries.json");
    fs::write(&old_cache, "old build").unwrap();
    let writer = OpenOptions::new().append(true).open(w.path(good)).unwrap();
    writer.lock().unwrap();
    let state = |path: &Path| {
        let meta = fs::metadata(path).unwrap();
        let mode = meta.permissions().mode();
        (FileKey::of(&meta), mode, fs::read(path).unwrap())
    };
    let paths = [w.path(good), w.path(damaged), old_cache];
    let before = paths.each_ref().map(|path| state(path));

    let row = w.catalog.listed(&good.to_string()).unwrap();
    assert_eq!(row.title, "t1");
    w.listing();
    w.catalog.list_fresh().unwrap();
    w.catalog.ids().unwrap();
    assert!(invalid(&w.catalog.describe(&damaged.to_string())));
    w.catalog.flush().unwrap();

    assert_eq!(paths.each_ref().map(|path| state(path)), before);
    assert_eq!(fs::read_dir(w.dir()).unwrap().count(), 4);
}

#[test]
fn a_change_does_not_wait_for_the_catalog_state_lock() {
    let w = world();
    let id = w.session(1, "1");
    assert_eq!(w.titles(), ["t1"]);
    w.append(id, "title 2 changed\n");
    let state = lock(&w.catalog.state);
    let (sent, received) = channel();
    thread::scope(|scope| {
        scope.spawn(|| {
            w.catalog.changed(id);
            let _ = sent.send(());
        });
        let completed = received.recv_timeout(Duration::from_secs(1));
        drop(state);
        completed.expect("change notification waited for the catalog state lock");
    });
    assert_eq!(w.titles(), ["changed"]);
}

#[test]
fn a_change_replaces_one_allocation_and_costs_one_fold() {
    let w = world();
    let ids = [1, 2, 3].map(|n| w.session(n, &n.to_string()));
    let (folds, first) = w.folds_in(|| w.listing());
    assert_eq!(folds, 3);
    let generation = w.catalog.listing_generation();
    w.shared.loaded_probes.store(0, Ordering::Relaxed);
    let (folds, again) = w.folds_in(|| w.listing());
    assert_eq!(folds, 0);
    assert_eq!(w.shared.loaded_probes.load(Ordering::Relaxed), 0);
    w.shared.loaded_probes.store(0, Ordering::Relaxed);
    assert!(Arc::ptr_eq(&first, &again));
    assert_eq!(w.catalog.listing_generation(), generation);

    // dormant mail: appended without loading.
    w.append(ids[1], "title 9 mail\n");
    w.catalog.changed(ids[1]);
    assert!(w.catalog.listing_generation() > generation);
    let (folds, second) = w.folds_in(|| w.listing());
    assert_eq!(folds, 1);
    assert!(w.shared.loaded_probes.load(Ordering::Relaxed) <= 2);
    assert_eq!(second[0].title, "mail");
    assert!(Arc::ptr_eq(&second[1], &first[0]));
    assert!(Arc::ptr_eq(&second[2], &first[2]));
    assert_eq!(first[1].title, "t2", "a published row was mutated");

    // a watcher needs no fold, and its row is the only new one.
    w.watch(ids[0], 1);
    let (folds, third) = w.folds_in(|| w.listing());
    assert_eq!((folds, third[2].watchers), (0, 1));
    assert!(!Arc::ptr_eq(&third[2], &second[2]));
    assert!(Arc::ptr_eq(&third[0], &second[0]));
    let fresh = w.catalog.list_fresh().unwrap();
    assert_eq!(fresh, third);
    assert!(fresh.iter().zip(&*third).all(|(a, b)| !Arc::ptr_eq(a, b)));
    assert!(Arc::ptr_eq(&w.listing(), &third));

    // The last viewer has left the dynamic ID set, but the prior row
    // still needs a point observation until that count has been cleared.
    w.watch(ids[0], 0);
    let (folds, fourth) = w.folds_in(|| w.listing());
    assert_eq!((folds, fourth[2].watchers), (0, 0));
    assert!(Arc::ptr_eq(&fourth[0], &third[0]));
}

#[test]
fn one_changed_row_moves_into_a_tie_without_sorting_the_rest() {
    let w = world();
    let first = w.session(1, "0");
    for n in 2..=64 {
        w.session(n, "1");
    }
    w.listing();
    w.append(first, "title 1 moved\n");
    w.catalog.changed(first);
    w.shared.updated_reads.store(0, Ordering::Relaxed);
    let listed = w.listing();
    assert_eq!(listed[0].title, "moved");
    assert!(w.shared.updated_reads.load(Ordering::Relaxed) <= 16);
    assert_eq!(listed, w.catalog.list_fresh().unwrap());
}

#[test]
fn loaded_rows_follow_their_owner() {
    let w = world();
    let a = w.session(1, "1");
    w.session(2, "2");
    w.listing();
    w.load(a, 7, "live");
    let (folds, live) = w.folds_in(|| w.listing());
    assert_eq!((folds, live[0].title.as_str()), (0, "live"));
    assert!(Arc::ptr_eq(&w.listing(), &live));

    // a new version that says the same thing keeps the row.
    w.shared.loaded.lock().unwrap().get_mut(&a).unwrap().version = 8;
    w.catalog.touched();
    assert!(Arc::ptr_eq(&w.listing(), &live));

    // a shell exits without an append.
    for shells in [1, 0] {
        w.shared.loaded.lock().unwrap().get_mut(&a).unwrap().shells = shells;
        w.catalog.touched();
        assert_eq!(w.listing()[0].shells, shells);
    }

    // a reload may arrive at the same version with different content.
    w.unload(a);
    w.catalog.changed(a);
    w.load(a, 8, "reloaded");
    assert_eq!(w.listing()[0].title, "reloaded");

    // a viewer that outlives the unload leaves the row's value, so its
    // allocation, alone; and the final row saves the fold.
    let watched = Entry {
        watchers: 1,
        ..(*w.listing()[0]).clone()
    };
    let entry = watched.clone();
    let mut loaded = w.shared.loaded.lock().unwrap();
    loaded.get_mut(&a).unwrap().entry = entry;
    loaded.get_mut(&a).unwrap().version += 1;
    drop(loaded);
    w.catalog.touched();
    let before = w.listing();
    w.append(a, "title 5 reloaded\n");
    let key = w.key(a);
    w.unload(a);
    w.watch(a, 1);
    w.catalog.retired(a, key, Some(watched));
    assert_eq!(w.catalog.kept(a, key).unwrap().title, "reloaded");
    let (folds, after) = w.folds_in(|| w.listing());
    assert_eq!(folds, 0);
    assert!(Arc::ptr_eq(&before, &after));
}

#[test]
fn a_final_row_that_lost_a_race_is_not_trusted() {
    let w = world();
    let a = w.session(1, "1");
    let final_row = w.catalog.listed(&a.to_string()).unwrap();
    let key = w.key(a);
    w.append(a, "title 2 newer\n");
    w.catalog.retired(a, key, Some((*final_row).clone()));
    assert_eq!(w.titles(), ["newer"]);
}

#[test]
fn other_processes_are_noticed_in_time() {
    let w = world();
    let a = w.session(1, "1");
    w.advance(Duration::from_secs(10));
    w.titles();
    let scans = w.catalog.stats().directory_scans;
    w.titles();
    assert_eq!(w.catalog.stats().directory_scans, scans);

    w.append(a, "title 2 foreign\n");
    w.advance(Duration::from_secs(60));
    assert_eq!(w.titles(), ["foreign"]);

    let b = w.session(2, "3");
    assert_eq!(w.titles(), ["t2", "foreign"]);
    fs::remove_file(w.path(b)).unwrap();
    assert_eq!(w.titles(), ["foreign"]);
    assert_eq!(w.catalog.ids().unwrap(), [a]);
}

/// a directory whose timestamp never moves, and whose reads can be paused
/// after they have their answer.
#[derive(Default)]
struct Gates {
    scan: Mutex<Option<Gate>>,
    stat: Mutex<Option<Gate>>,
}

struct Frozen {
    files: FsDirectory,
    stamp: FileKey,
    gates: Arc<Gates>,
}

impl Directory for Frozen {
    fn stamp(&self) -> io::Result<FileKey> {
        Ok(self.stamp)
    }

    fn scan(&self) -> io::Result<Vec<SessionId>> {
        let ids = self.files.scan();
        let gate = self.gates.scan.lock().unwrap().take();
        pass(gate);
        ids
    }

    fn stat(&self, id: SessionId) -> io::Result<Option<Stat>> {
        let stat = self.files.stat(id);
        let gate = self.gates.stat.lock().unwrap().take();
        pass(gate);
        stat
    }
}

fn frozen(w: &World) -> (Catalog<Fake>, Arc<Gates>) {
    let files = FsDirectory(w.dir().into());
    let gates = Arc::new(Gates::default());
    let directory = Frozen {
        stamp: files.stamp().unwrap(),
        files,
        gates: Arc::clone(&gates),
    };
    let clock = Box::new(FakeClock(Arc::clone(&w.shared)));
    let fake = Fake(Arc::clone(&w.shared));
    (Catalog::open(fake, Box::new(directory), clock, None), gates)
}

#[test]
fn a_directory_timestamp_is_trusted_only_once_it_has_settled() {
    let w = world();
    let (catalog, _) = frozen(&w);
    assert_eq!(titles(&catalog), [] as [String; 0]);
    // another process adds a file within the timestamp's resolution.
    w.session(1, "1");
    assert_eq!(titles(&catalog), ["t1"]);
    w.advance(Duration::from_secs(10));
    titles(&catalog);
    let scans = catalog.stats().directory_scans;
    titles(&catalog);
    assert_eq!(catalog.stats().directory_scans, scans);
}

#[test]
fn settled_pages_share_ids_until_filename_membership_changes() {
    let w = world();
    let a = w.session(1, "1");
    let b = w.session(2, "2");
    let (catalog, _) = frozen(&w);
    w.advance(Duration::from_secs(10));
    let first = catalog.id_snapshot().unwrap();
    assert_eq!(&*first, &[a, b]);
    catalog.describe(&a.to_string()).unwrap();
    assert!(Arc::ptr_eq(&first, &catalog.id_snapshot().unwrap()));

    fs::remove_file(w.path(a)).unwrap();
    catalog.changed(a);
    assert_eq!(&*catalog.id_snapshot().unwrap(), &[b]);
    assert_eq!(&*first, &[a, b]);
}

#[test]
fn a_loaded_point_read_cannot_restore_a_missing_filename() {
    let w = world();
    let id = w.session(1, "1");
    w.load(id, 1, "loaded");
    let (catalog, _) = frozen(&w);
    w.advance(Duration::from_secs(10));
    assert_eq!(titles(&catalog), ["loaded"]);

    fs::remove_file(w.path(id)).unwrap();
    w.advance(RECHECK);
    assert_eq!(catalog.ids().unwrap(), []);
    assert_eq!(catalog.describe(&id.to_string()).unwrap().title, "loaded");
    assert_eq!(catalog.ids().unwrap(), []);
    assert!(catalog.list_shared().unwrap().is_empty());
    assert!(catalog.list_fresh().unwrap().is_empty());
}

#[test]
fn a_delayed_load_cannot_publish_a_missing_filename() {
    let w = world();
    let id = w.session(1, "1");
    let (catalog, _) = frozen(&w);
    w.advance(Duration::from_secs(10));
    assert_eq!(titles(&catalog), ["t1"]);
    fs::remove_file(w.path(id)).unwrap();
    w.advance(RECHECK);
    assert!(catalog.list_shared().unwrap().is_empty());

    w.load(id, 1, "loaded");
    catalog.changed(id);
    assert!(catalog.list_shared().unwrap().is_empty());
    assert!(catalog.list_fresh().unwrap().is_empty());
    assert_eq!(catalog.describe(&id.to_string()).unwrap().title, "loaded");
}

#[test]
fn hooks_reach_the_next_listing_even_if_the_directory_looks_unchanged() {
    let w = world();
    let a = w.session(1, "1");
    let (catalog, gates) = frozen(&w);
    w.advance(Duration::from_secs(10));

    // created after the scan read the directory, before it is applied.
    let (slow, paused) = gate();
    *gates.scan.lock().unwrap() = Some(slow);
    let b = thread::scope(|scope| {
        let listing = scope.spawn(|| titles(&catalog));
        paused.entered.recv().unwrap();
        let b = w.session(2, "2");
        catalog.changed(b);
        paused.release.send(()).unwrap();
        listing.join().unwrap();
        b
    });
    assert_eq!(catalog.ids().unwrap(), [a, b]);
    assert_eq!(titles(&catalog), ["t2", "t1"]);

    // created after a reader found it missing, before that is applied.
    let (slow, paused) = gate();
    *gates.stat.lock().unwrap() = Some(slow);
    let c = thread::scope(|scope| {
        let reader = scope.spawn(|| catalog.listed(&id(3).to_string()));
        paused.entered.recv().unwrap();
        let c = w.session(3, "3");
        catalog.changed(c);
        paused.release.send(()).unwrap();
        assert_eq!(reader.join().unwrap(), Err(CatalogError::NotFound));
        c
    });
    assert_eq!(catalog.ids().unwrap(), [a, b, c]);
    assert_eq!(titles(&catalog), ["t3", "t2", "t1"]);

    fs::remove_file(w.path(a)).unwrap();
    catalog.changed(a);
    assert_eq!(catalog.ids().unwrap(), [b, c]);
    assert_eq!(titles(&catalog), ["t3", "t2"]);
    assert_eq!(catalog.stats().directory_scans, 1);
}

#[test]
fn a_reader_that_found_nothing_does_not_erase_a_later_discovery() {
    let w = world();
    let a = w.session(1, "1");
    let (catalog, gates) = frozen(&w);
    assert_eq!(catalog.ids().unwrap(), [a]);

    let (slow, paused) = gate();
    *gates.stat.lock().unwrap() = Some(slow);
    let b = id(2);
    thread::scope(|scope| {
        let reader = scope.spawn(|| catalog.listed(&b.to_string()));
        paused.entered.recv().unwrap();
        // another process creates it, so no hook fires; a settled scan finds it.
        w.session(2, "2");
        w.advance(Duration::from_secs(10));
        assert_eq!(catalog.ids().unwrap(), [a, b]);
        paused.release.send(()).unwrap();
        assert_eq!(reader.join().unwrap(), Err(CatalogError::NotFound));
    });
    let scans = catalog.stats().directory_scans;
    assert_eq!(catalog.ids().unwrap(), [a, b]);
    assert_eq!(titles(&catalog), ["t2", "t1"]);
    assert_eq!(catalog.stats().directory_scans, scans);
}

#[test]
fn a_reader_that_found_nothing_does_not_erase_what_another_confirmed() {
    // two readers of the ids stat the same doubtful session, one just before
    // another process creates it and one just after. either may finish first.
    for missing_first in [false, true] {
        let w = world();
        let a = w.session(1, "1");
        let (catalog, gates) = frozen(&w);
        w.advance(Duration::from_secs(10));
        let b = id(2);
        catalog.ids().unwrap();
        catalog.changed(b);
        let scans = catalog.stats().directory_scans;

        let pause_stat = || {
            let (slow, paused) = gate();
            *gates.stat.lock().unwrap() = Some(slow);
            paused
        };
        thread::scope(|scope| {
            let paused = pause_stat();
            let missing = scope.spawn(|| catalog.ids().unwrap());
            paused.entered.recv().unwrap();
            w.session(2, "2");
            let paused_present = pause_stat();
            let present = scope.spawn(|| catalog.ids().unwrap());
            paused_present.entered.recv().unwrap();

            let missing = (paused, missing, vec![a]);
            let present = (paused_present, present, vec![a, b]);
            let order = if missing_first {
                [missing, present]
            } else {
                [present, missing]
            };
            for (paused, reader, expected) in order {
                paused.release.send(()).unwrap();
                assert_eq!(reader.join().unwrap(), expected);
            }
        });
        assert_eq!(catalog.ids().unwrap(), [a, b], "{missing_first}");
        assert_eq!(titles(&catalog), ["t2", "t1"]);
        assert_eq!(catalog.stats().directory_scans, scans);
    }
}

#[test]
fn a_slow_fold_does_not_bring_back_a_session_found_missing_since() {
    let w = world();
    let a = w.session(1, "1");
    let (catalog, _) = frozen(&w);
    w.advance(Duration::from_secs(10));
    catalog.ids().unwrap();
    let b = w.session(2, "2");
    catalog.changed(b);

    let paused = w.pause_fold(b);
    thread::scope(|scope| {
        let reader = scope.spawn(|| catalog.listed(&b.to_string()));
        paused.entered.recv().unwrap();
        fs::remove_file(w.path(b)).unwrap();
        assert_eq!(catalog.ids().unwrap(), [a]);
        paused.release.send(()).unwrap();
        assert!(matches!(
            reader.join().unwrap(),
            Err(CatalogError::NotFound)
        ));
    });
    assert_eq!(catalog.ids().unwrap(), [a]);
    assert_eq!(titles(&catalog), ["t1"]);
}

#[test]
fn a_slow_scan_does_not_erase_a_row_read_since() {
    let w = world();
    let a = w.session(1, "1");
    let (catalog, gates) = frozen(&w);
    w.advance(Duration::from_secs(10));
    let (slow, paused) = gate();
    *gates.scan.lock().unwrap() = Some(slow);
    let b = id(2);
    let row = thread::scope(|scope| {
        let scanner = scope.spawn(|| catalog.ids().unwrap());
        paused.entered.recv().unwrap();
        // no hook: another process creates it after the directory was read.
        w.session(2, "2");
        let row = catalog.listed(&b.to_string()).unwrap();
        paused.release.send(()).unwrap();
        scanner.join().unwrap();
        row
    });
    assert_eq!(catalog.ids().unwrap(), [a, b]);
    let (folds, listing) = w.folds_in(|| catalog.list_shared().unwrap());
    assert_eq!(folds, 1, "only the other session is still unread");
    assert!(Arc::ptr_eq(&listing[0], &row));
    assert_eq!(catalog.stats().directory_scans, 1);
}

#[test]
fn a_slow_listing_does_not_replace_a_newer_one() {
    let w = world();
    let a = w.session(1, "1");
    w.session(2, "2");
    // paused after it has read every row, before it publishes them.
    let (slow, paused) = gate();
    *w.shared.sort_gate.lock().unwrap() = Some(slow);
    let newer = thread::scope(|scope| {
        let older = scope.spawn(|| w.listing());
        paused.entered.recv().unwrap();
        w.append(a, "title 3 newer\n");
        w.catalog.changed(a);
        let newer = w.listing();
        paused.release.send(()).unwrap();
        assert_eq!(older.join().unwrap()[1].title, "t1");
        newer
    });
    assert_eq!(newer[0].title, "newer");
    assert!(Arc::ptr_eq(&w.listing(), &newer));
}

#[test]
fn readers_of_one_loaded_version_share_its_row() {
    let w = world();
    let a = w.session(1, "1");
    w.listing();
    w.load(a, 1, "live");
    let pauses = [w.pause_loaded(), w.pause_loaded()];
    let rows = thread::scope(|scope| {
        // both have seen the new version before either can publish it.
        let readers = pauses.each_ref().map(|pause| {
            let reader = scope.spawn(|| w.catalog.listed(&a.to_string()).unwrap());
            pause.entered.recv().unwrap();
            reader
        });
        for pause in &pauses {
            pause.release.send(()).unwrap();
        }
        readers.map(|reader| reader.join().unwrap())
    });
    assert_eq!(rows[0].title, "live");
    assert!(Arc::ptr_eq(&rows[0], &rows[1]));
    assert!(Arc::ptr_eq(&rows[0], &w.listing()[0]));
}

#[test]
fn a_late_loaded_observation_does_not_replace_a_newer_row() {
    let w = world();
    let a = w.session(1, "1");
    w.load(a, 1, "live");
    w.shared.loaded.lock().unwrap().get_mut(&a).unwrap().shells = 1;
    let paused = w.pause_loaded();
    let current = thread::scope(|scope| {
        let slow = scope.spawn(|| w.catalog.listed(&a.to_string()).unwrap());
        paused.entered.recv().unwrap();
        // a shell exit moves no version, so only the order of readers tells.
        w.shared.loaded.lock().unwrap().get_mut(&a).unwrap().shells = 0;
        w.catalog.touched();
        let current = w.catalog.listed(&a.to_string()).unwrap();
        paused.release.send(()).unwrap();
        assert!(Arc::ptr_eq(&slow.join().unwrap(), &current));
        current
    });
    assert_eq!(current.shells, 0);
    assert!(Arc::ptr_eq(&w.listing()[0], &current));
}

#[test]
fn a_reader_that_saw_no_owner_does_not_fold_over_a_newer_live_row() {
    let w = world();
    let a = w.session(1, "1");
    let (slow, paused) = gate();
    *w.shared.absent_gate.lock().unwrap() = Some(slow);
    let (folds, live) = w.folds_in(|| {
        thread::scope(|scope| {
            let cold = scope.spawn(|| w.catalog.listed(&a.to_string()).unwrap());
            paused.entered.recv().unwrap();
            w.load(a, 1, "live");
            let live = w.catalog.listed(&a.to_string()).unwrap();
            paused.release.send(()).unwrap();
            assert!(Arc::ptr_eq(&cold.join().unwrap(), &live));
            live
        })
    });
    assert_eq!((folds, live.title.as_str()), (0, "live"));
    assert!(Arc::ptr_eq(&w.listing()[0], &live));
}

#[test]
fn a_first_row_crossed_by_another_sessions_hook_stays_shared() {
    let w = world();
    let a = w.session(1, "1");
    let b = w.session(2, "2");
    // nothing has scanned the directory or reported this session yet.
    let paused = w.pause_fold(a);
    let row = thread::scope(|scope| {
        let reader = scope.spawn(|| w.catalog.listed(&a.to_string()).unwrap());
        paused.entered.recv().unwrap();
        w.catalog.changed(b);
        paused.release.send(()).unwrap();
        reader.join().unwrap()
    });
    let (folds, again) = w.folds_in(|| w.catalog.listed(&a.to_string()).unwrap());
    assert_eq!(folds, 0);
    assert!(Arc::ptr_eq(&again, &row));
    assert!(Arc::ptr_eq(&w.listing()[1], &row));
}

#[test]
fn a_row_returned_across_its_unload_stays_shared() {
    let w = world();
    let a = w.session(1, "1");
    w.listing();
    w.load(a, 1, "live");
    let paused = w.pause_loaded();
    let row = thread::scope(|scope| {
        let slow = scope.spawn(|| w.catalog.listed(&a.to_string()).unwrap());
        paused.entered.recv().unwrap();
        w.append(a, "title 5 live\n");
        let live = w.shared.loaded.lock().unwrap().remove(&a).unwrap();
        w.catalog.retired(a, w.key(a), Some(live.entry));
        paused.release.send(()).unwrap();
        slow.join().unwrap()
    });
    assert_eq!(row.title, "live");
    assert!(Arc::ptr_eq(&w.listing()[0], &row));
}

#[test]
fn a_row_folded_just_before_its_hook_stays_shared() {
    let w = world();
    let a = w.session(1, "1");
    let paused = w.pause_fold(a);
    let row = thread::scope(|scope| {
        let reader = scope.spawn(|| w.catalog.listed(&a.to_string()).unwrap());
        paused.entered.recv().unwrap();
        // the fold already saw the change this reports.
        w.catalog.changed(a);
        paused.release.send(()).unwrap();
        reader.join().unwrap()
    });
    // the hook still forces a second look; an equal row is not a new one.
    let (folds, listing) = w.folds_in(|| w.listing());
    assert_eq!(folds, 1);
    assert!(Arc::ptr_eq(&listing[0], &row));
}

#[test]
fn a_change_during_a_fold_is_in_the_next_listing() {
    let w = world();
    let appended = w.session(1, "1");
    let deleted = w.session(2, "2");
    let loaded = w.session(3, "3");
    let pauses = [appended, deleted, loaded].map(|id| w.pause_fold(id));
    thread::scope(|scope| {
        let listing = scope.spawn(|| w.listing());
        for pause in &pauses {
            pause.entered.recv().unwrap();
        }
        // hooks and lock-free reads do not wait for the running folds.
        w.append(appended, "title 4 appended\n");
        w.catalog.changed(appended);
        fs::remove_file(w.path(deleted)).unwrap();
        w.catalog.changed(deleted);
        w.load(loaded, 1, "live");
        let created = w.session(4, "0");
        w.catalog.changed(created);
        assert!(w.catalog.kept(appended, w.key(appended)).is_none());
        // so does one row that is not being folded.
        assert_eq!(w.catalog.listed(&created.to_string()).unwrap().title, "t4");
        for pause in &pauses {
            pause.release.send(()).unwrap();
        }
        listing.join().unwrap();
    });
    assert_eq!(w.titles(), ["live", "appended", "t4"]);

    // an unload while its last loaded row is being listed beside a slow fold.
    let slow = w.session(5, "6");
    let pause = w.pause_fold(slow);
    thread::scope(|scope| {
        let listing = scope.spawn(|| w.listing());
        pause.entered.recv().unwrap();
        w.append(loaded, "title 5 final\n");
        w.unload(loaded);
        w.catalog.changed(loaded);
        pause.release.send(()).unwrap();
        listing.join().unwrap();
    });
    assert_eq!(w.titles(), ["t5", "final", "appended", "t4"]);
}

#[test]
fn an_unhooked_append_during_a_fold_is_not_hidden_by_newer_metadata() {
    let w = world();
    let a = w.session(1, "1");
    let pause = w.pause_fold(a);
    thread::scope(|scope| {
        let listing = scope.spawn(|| w.titles());
        pause.entered.recv().unwrap();
        w.append(a, "title 2 foreign\n");
        pause.release.send(()).unwrap();
        assert_eq!(listing.join().unwrap(), ["foreign"]);
    });
    assert_eq!(w.catalog.kept(a, w.key(a)).unwrap().title, "foreign");
}

#[test]
fn a_replaced_file_is_not_cached_under_the_restored_path_key() {
    let w = world();
    let id = w.session(1, "1");
    let (catalog, gates) = frozen(&w);
    let path = w.path(id);
    let original = w.dir().join("original");
    let replacement = w.dir().join("replacement");
    fs::write(&replacement, format!("header {id}\ntitle 2 replacement\n")).unwrap();
    let (stop, selected) = gate();
    *gates.stat.lock().unwrap() = Some(stop);
    let captured = w.pause_fold(id);
    thread::scope(|scope| {
        let reader = scope.spawn(|| catalog.listed(&id.to_string()).unwrap());
        selected
            .entered
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        fs::rename(&path, &original).unwrap();
        fs::rename(&replacement, &path).unwrap();
        selected.release.send(()).unwrap();
        captured
            .entered
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        fs::rename(&original, &path).unwrap();
        captured.release.send(()).unwrap();
        assert_eq!(reader.join().unwrap().title, "t1");
    });
    assert_eq!(catalog.kept(id, w.key(id)).unwrap().title, "t1");
}

#[test]
fn a_continuously_growing_journal_does_not_fail_the_listing() {
    growing_journal(World::pause_fold, "appended-3");
}

#[test]
fn a_journal_growing_before_each_open_does_not_fail_the_listing() {
    growing_journal(World::pause_open, "appended-4");
}

fn growing_journal(pause: fn(&World, SessionId) -> Paused, expected: &str) {
    let w = world();
    let id = w.session(1, "1");
    w.session(2, "0");
    let initial_key = w.key(id);
    let now = w.catalog.clock.monotonic();
    let mut captured = pause(&w, id);
    thread::scope(|scope| {
        let reader = scope.spawn(|| w.catalog.list_at(now));
        for n in 2..=4 {
            captured
                .entered
                .recv_timeout(Duration::from_secs(5))
                .unwrap();
            w.append(id, &format!("title {n} appended-{n}\n"));
            let next = (n < 4).then(|| pause(&w, id));
            captured.release.send(()).unwrap();
            if let Some(next) = next {
                captured = next;
            }
        }
        let (rows, deadline) = reader.join().unwrap().unwrap();
        assert_eq!(
            rows.iter()
                .map(|row| row.title.as_str())
                .collect::<Vec<_>>(),
            [expected, "t2"]
        );
        assert_eq!(deadline, now);
    });
    assert!(w.catalog.kept(id, initial_key).is_none());
    assert!(w.catalog.kept(id, w.key(id)).is_none());
    w.catalog.flush().unwrap();
    let restarted = open(&w.shared, 10);
    assert_eq!(
        w.folds_in(|| titles(&restarted)),
        (1, vec!["appended-4".into(), "t2".into()])
    );

    assert_eq!(w.titles(), ["appended-4", "t2"]);
    assert_eq!(w.catalog.kept(id, w.key(id)).unwrap().title, "appended-4");
    w.catalog.flush().unwrap();
    let restarted = open(&w.shared, 10);
    assert_eq!(
        w.folds_in(|| titles(&restarted)),
        (0, vec!["appended-4".into(), "t2".into()])
    );
}

#[test]
fn a_fold_after_an_append_is_not_kept_under_the_earlier_key() {
    let w = world();
    let id = w.session(1, "1");
    let (catalog, gates) = frozen(&w);
    let old_key = w.key(id);
    let (stop, paused) = gate();
    *gates.stat.lock().unwrap() = Some(stop);
    thread::scope(|scope| {
        let reader = scope.spawn(|| catalog.listed(&id.to_string()).unwrap());
        paused.entered.recv().unwrap();
        w.append(id, "title 2 later\n");
        paused.release.send(()).unwrap();
        assert_eq!(reader.join().unwrap().title, "later");
    });
    assert!(catalog.kept(id, old_key).is_none());
    assert_eq!(catalog.kept(id, w.key(id)).unwrap().title, "later");
}

#[test]
fn a_newer_publication_reuses_the_listing_when_the_rows_match() {
    let w = world();
    let a = w.session(1, "1");
    w.session(2, "2");
    let (stop, paused) = gate();
    *w.shared.sort_gate.lock().unwrap() = Some(stop);
    thread::scope(|scope| {
        let reader = scope.spawn(|| w.listing());
        paused.entered.recv().unwrap();
        w.catalog.changed(a);
        let next = w.listing();
        paused.release.send(()).unwrap();
        let first = reader.join().unwrap();
        assert!(same_rows(first.iter(), &next));
        assert!(Arc::ptr_eq(&first, &next));
    });
}

#[test]
fn concurrent_cold_readers_share_bounded_folds() {
    let w = world();
    // every fold waits for a full set of workers, so eight must run at once.
    let count = FOLD_WORKERS * 4;
    for n in 0..count {
        w.session(u8::try_from(n).unwrap() + 1, "1");
    }
    let barrier = Arc::new(std::sync::Barrier::new(FOLD_WORKERS));
    *w.shared.rendezvous.lock().unwrap() = Some(barrier);
    thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| assert_eq!(w.listing().len(), count));
        }
        // single readers share the same limit from the other end.
        for n in FOLD_WORKERS..count {
            let (w, id) = (&w, id(u8::try_from(n).unwrap() + 1).to_string());
            scope.spawn(move || w.catalog.listed(&id).unwrap());
        }
    });
    assert_eq!(w.folds(), count);
    assert_eq!(w.shared.most_folding.load(Ordering::SeqCst), FOLD_WORKERS);
}

#[test]
fn a_panicking_fold_does_not_strand_its_waiters() {
    let w = world();
    let a = w.session(1, "1");
    // dropping the release side makes the paused port panic.
    let Paused { entered, release } = w.pause_fold(a);
    thread::scope(|scope| {
        let broken = scope.spawn(|| w.catalog.listed(&a.to_string()));
        entered.recv().unwrap();
        let waiter = scope.spawn(|| {
            let row = w.catalog.listed(&a.to_string()).unwrap();
            row.title.clone()
        });
        drop(release);
        assert!(broken.join().is_err());
        assert_eq!(waiter.join().unwrap(), "t1");
    });
}

#[test]
fn shared_listing_equals_fresh_after_random_changes() {
    for seed in 1..=20_u64 {
        let w = world();
        let mut random = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut next = |bound: u64| {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            random % bound
        };
        let mut previous = w.listing();
        for step in 0..120 {
            let n = u8::try_from(next(8)).unwrap() + 1;
            let a = id(n);
            let exists = w.path(a).exists();
            // a damaged journal cannot be loaded, so it has no final row either.
            let damaged = fs::read_to_string(w.path(a)).is_ok_and(|t| t.contains("rubbish"));
            let is_loaded = w.shared.loaded.lock().unwrap().contains_key(&a);
            let title = format!("title {} s{step}\n", next(5));
            match next(8) {
                0 | 1 if !exists => {
                    w.session(n, &next(5).to_string());
                    w.catalog.changed(a);
                }
                2 | 3 if exists && !is_loaded => {
                    w.append(a, &title);
                    w.catalog.changed(a);
                }
                4 if exists && !is_loaded && !damaged => w.load(a, next(3), &format!("l{step}")),
                4 | 5 if is_loaded => {
                    let live = w.shared.loaded.lock().unwrap().remove(&a).unwrap();
                    w.append(a, &format!("title 5 {}\n", live.entry.title));
                    if next(2) == 0 {
                        w.catalog.retired(a, w.key(a), Some(live.entry));
                    } else {
                        w.catalog.changed(a);
                    }
                }
                6 => w.watch(a, usize::try_from(next(3)).unwrap()),
                7 if exists && !is_loaded && next(3) == 0 => {
                    fs::remove_file(w.path(a)).unwrap();
                    w.catalog.changed(a);
                }
                7 if exists && !is_loaded && next(4) == 0 => {
                    w.append(a, "rubbish\n");
                    w.catalog.changed(a);
                }
                _ => {}
            }
            let shared = w.listing();
            let fresh = w.catalog.list_fresh().unwrap();
            assert_eq!(shared, fresh, "seed {seed} step {step}");
            // same value, same allocation.
            for row in shared.iter() {
                let old = previous.iter().find(|old| old.id == row.id);
                if let Some(old) = old {
                    assert_eq!(old == row, Arc::ptr_eq(old, row), "seed {seed} step {step}");
                }
            }
            previous = shared;
        }
    }
}

#[test]
fn opening_does_not_load_the_cache_until_the_first_read() {
    let w = world();
    w.session(1, "1");
    let restarted = open(&w.shared, 10);
    w.listing();
    w.catalog.flush().unwrap();
    assert_eq!(w.folds_in(|| titles(&restarted)), (0, vec!["t1".into()]));
}

#[test]
fn a_restart_folds_only_what_changed() {
    let w = world();
    let a = w.session(1, "1");
    let b = w.session(2, "2");
    let companion = id(3);
    w.write(companion, &format!("header {companion} companion\n"));
    let damaged = id(4);
    w.write(damaged, "rubbish\n");
    w.watch(a, 3);
    let before = w.listing();
    assert!(!w.cache().exists(), "a read wrote the cache");
    w.catalog.flush().unwrap();
    // nothing new to write.
    w.listing();
    w.catalog.flush().unwrap();
    assert_eq!(w.catalog.stats().cache_writes, 1);
    let mode = fs::metadata(w.cache()).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);

    // the placeholder was never written down, so its journal is read again.
    let restarted = open(&w.shared, 10);
    assert!(restarted.kept(a, w.key(a)).is_none());
    let (folds, after) = w.folds_in(|| restarted.list_shared().unwrap());
    assert_eq!((folds, &after), (1, &before));
    assert!(restarted.kept(a, w.key(a)).is_some());
    assert!(restarted.kept(damaged, w.key(damaged)).is_none());

    w.append(b, "title 5 later\n");
    let restarted = open(&w.shared, 10);
    assert!(restarted.kept(b, w.key(b)).is_none());
    let (folds, _) = w.folds_in(|| restarted.list_shared().unwrap());
    assert_eq!(folds, 2);

    // rows from another projection are not reused.
    let upgraded = open(&w.shared, 11);
    let (folds, _) = w.folds_in(|| upgraded.list_shared().unwrap());
    assert_eq!(folds, 4);
}

#[test]
fn retirement_does_not_wait_for_the_catalog_state_lock() {
    let w = world();
    let id = w.session(1, "1");
    let key = w.key(id);
    let row = Entry {
        title: "final".into(),
        ..blank(id)
    };
    let state = lock(&w.catalog.state);
    let (sent, received) = channel();
    thread::scope(|scope| {
        scope.spawn(|| {
            w.catalog.retired(id, key, Some(row));
            let _ = sent.send(());
        });
        let completed = received.recv_timeout(Duration::from_secs(1));
        drop(state);
        completed.expect("retirement waited for the catalog state lock");
    });
    assert_eq!(w.catalog.kept(id, key).unwrap().title, "final");
}

#[test]
fn a_change_supersedes_an_unobserved_retirement() {
    let w = world();
    let id = w.session(1, "1");
    let key = w.key(id);
    let retirement = || Entry {
        title: "retired".into(),
        ..blank(id)
    };
    w.catalog.retired(id, key, Some(retirement()));
    w.catalog.changed(id);
    assert!(w.catalog.kept(id, key).is_none());
    assert_eq!(w.catalog.describe(&id.to_string()).unwrap().title, "t1");
    w.catalog.changed(id);
    w.catalog.retired(id, key, Some(retirement()));
    assert_eq!(w.catalog.kept(id, key).unwrap().title, "retired");
}

#[test]
fn final_rows_reach_the_cache_at_shutdown() {
    let w = world();
    let a = w.session(1, "1");
    w.listing();
    w.load(a, 1, "live");
    w.listing();
    w.append(a, "title 5 live\n");
    let live = w.shared.loaded.lock().unwrap().remove(&a).unwrap();
    w.catalog.retired(a, w.key(a), Some(live.entry));
    w.catalog.flush().unwrap();
    let restarted = open(&w.shared, 10);
    assert_eq!(w.folds_in(|| titles(&restarted)), (0, vec!["live".into()]));
}

#[test]
fn a_bad_cache_only_costs_folds() {
    let w = world();
    w.session(1, "1");
    w.session(2, "2");
    w.listing();
    w.catalog.flush().unwrap();
    let good = fs::read(w.cache()).unwrap();
    let mut variants = vec![Vec::new(), b"{}".to_vec(), good[..good.len() - 9].to_vec()];
    for at in 0..good.len() {
        let mut flipped = good.clone();
        flipped[at] ^= 1;
        variants.push(flipped);
    }
    for bytes in variants {
        fs::write(w.cache(), bytes).unwrap();
        let restarted = open(&w.shared, 10);
        assert_eq!(w.folds_in(|| titles(&restarted).len()), (2, 2));
    }
    // sparse, so this costs no disk.
    let file = OpenOptions::new().write(true).open(w.cache()).unwrap();
    file.set_len(cache::MAX_BYTES as u64 + 1).unwrap();
    let restarted = open(&w.shared, 10);
    assert_eq!(w.folds_in(|| titles(&restarted).len()), (2, 2));

    // a cache that cannot be replaced is reported, and is tried again.
    fs::remove_file(w.cache()).unwrap();
    fs::create_dir(w.cache()).unwrap();
    let restarted = open(&w.shared, 10);
    assert_eq!(titles(&restarted), ["t2", "t1"]);
    assert!(restarted.flush().is_err());
    assert_eq!(restarted.stats().cache_write_failures, 1);
    assert_eq!(titles(&restarted), ["t2", "t1"]);
    fs::remove_dir(w.cache()).unwrap();
    restarted.flush().unwrap();
    assert_eq!(restarted.stats().cache_writes, 1);
    let left = fs::read_dir(w.dir()).unwrap().count();
    assert_eq!(left, 3, "a temporary file was left behind");
}

#[test]
fn a_crashed_cache_write_does_not_block_the_next() {
    let w = world();
    w.session(1, "1");
    let temporary = w.dir().join(format!("{CACHE_FILE_NAME}.tmp"));
    fs::write(&temporary, "partial").unwrap();
    let restarted = open(&w.shared, 10);
    assert_eq!(titles(&restarted), ["t1"]);
    restarted.flush().unwrap();
    assert!(!temporary.exists());
    let restarted = open(&w.shared, 10);
    assert_eq!(w.folds_in(|| titles(&restarted)), (0, vec!["t1".into()]));
}

#[test]
fn a_slow_cache_writer_does_not_restore_an_older_snapshot() {
    let w = world();
    let a = w.session(1, "1");
    let (slow, paused) = gate();
    *w.shared.encode_gate.lock().unwrap() = Some(slow);
    thread::scope(|scope| {
        let first = scope.spawn(|| {
            w.listing();
            w.catalog.flush().unwrap();
        });
        paused.entered.recv().unwrap();
        w.append(a, "title 2 newer\n");
        w.catalog.changed(a);
        w.catalog.listed(&a.to_string()).unwrap();
        w.catalog.flush().unwrap();
        paused.release.send(()).unwrap();
        first.join().unwrap();
    });
    assert_eq!(w.catalog.stats().cache_writes, 1);
    let restarted = open(&w.shared, 10);
    assert_eq!(w.folds_in(|| titles(&restarted)), (0, vec!["newer".into()]));
}
