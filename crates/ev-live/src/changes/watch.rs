//! The task of a [`ChangesWatch`]: it follows the session and its direct
//! subagent sessions with their edits watched, builds the list when one
//! of them changed, and serves the net diffs.
//!
//! Each followed session has a waiter that turns its slot's publishes
//! into one message to the task; the task loads the slots and compares
//! their edits by pointer, so a publish that changed no edit costs a
//! load. The list is built only when an edit, a source's title or the
//! session's readiness changed.
//!
//! A net diff is answered for the edits of every followed session as
//! the task holds them (a file can be changed by a parent and its child):
//! from the server's answer kept for them, or from a new request. An
//! answer or a failure that arrives after the edits moved on is not kept
//! and not served: the request for the current edits answers the waiters,
//! or the task asks again when none is out. A failure is served once and
//! not kept, so asking again asks the server again.

use std::sync::Arc;

use ev_protocol::FileChange;
use rustc_hash::FxHashMap;
use tokio::runtime::Handle;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::{ChangesSnap, Edits, NetFile, Source, SourceEdits, StepsFile, build, net_file};
use crate::directory::SessionKey;
use crate::hub::ChangesHub;
use crate::request::RequestError;
use crate::row::{Fold, Row, RowId};
use crate::session::{SessionSnap, Status};
use crate::slot::{Slot, Wakes};
use crate::tree::Tree;

/// What the label of the session's own edits says.
pub const OWN: &str = "this session";

/// The net diff of a file, or why there is none, for the revision of its
/// source's edits it was computed at.
#[derive(Clone, Debug)]
pub struct NetAnswer {
    pub session: SessionKey,
    pub path: Arc<str>,
    pub revision: u64,
    pub file: Result<Arc<NetFile>, RequestError>,
}

/// The steps of a file, or why they could not be read, for the revision
/// they were asked at.
#[derive(Clone, Debug)]
pub struct StepsAnswer {
    pub path: Arc<str>,
    pub revision: u64,
    pub file: Result<Arc<StepsFile>, RequestError>,
}

/// Equal answers: the same ticket and the same shared file, or the same
/// error.
impl PartialEq for NetAnswer {
    fn eq(&self, other: &Self) -> bool {
        self.session == other.session
            && self.path == other.path
            && self.revision == other.revision
            && same(&self.file, &other.file)
    }
}

impl PartialEq for StepsAnswer {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path && self.revision == other.revision && same(&self.file, &other.file)
    }
}

fn same<T>(a: &Result<Arc<T>, RequestError>, b: &Result<Arc<T>, RequestError>) -> bool {
    match (a, b) {
        (Ok(a), Ok(b)) => Arc::ptr_eq(a, b),
        (Err(a), Err(b)) => a == b,
        _ => false,
    }
}

type NetDone = Box<dyn FnOnce(NetAnswer) + Send>;

/// A server's changes for a session, and the revision they were asked
/// at.
type Fetched = (SessionKey, u64, Result<Arc<Vec<FileChange>>, RequestError>);

/// The places of a file's edits, by the source that made them.
type BySource = Vec<(u32, Vec<(u32, Option<u32>)>)>;

/// What the UI asks of the task.
enum Ask {
    Net {
        session: SessionKey,
        group: u32,
        path: Arc<str>,
        done: NetDone,
    },
}

/// A watch of a session's changes: see [`Hub::watch_changes`](
/// crate::Hub::watch_changes). Dropping it ends its task, which releases
/// the follows it held.
pub struct ChangesWatch {
    slot: Slot<ChangesSnap>,
    /// How many server answers the task took, for a test's barrier.
    #[cfg(feature = "probe")]
    taken: Arc<std::sync::atomic::AtomicU64>,
    asks: UnboundedSender<Ask>,
    hub: ChangesHub,
    handle: Handle,
    cancel: CancellationToken,
}

impl Drop for ChangesWatch {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

impl ChangesWatch {
    pub(crate) fn start(
        hub: ChangesHub,
        tasks: &TaskTracker,
        handle: &Handle,
        wakes: &Wakes,
        cancel: CancellationToken,
        root: &SessionKey,
    ) -> Self {
        let slot = Slot::new(Arc::new(ChangesSnap::default()), wakes);
        let (asks, asked) = mpsc::unbounded_channel();
        #[cfg(feature = "probe")]
        let taken = Arc::new(std::sync::atomic::AtomicU64::new(0));
        tasks.spawn_on(
            run(
                hub.clone(),
                tasks.clone(),
                handle.clone(),
                root.clone(),
                slot.clone(),
                asked,
                cancel.clone(),
                #[cfg(feature = "probe")]
                Arc::clone(&taken),
            ),
            handle,
        );
        Self {
            slot,
            #[cfg(feature = "probe")]
            taken,
            asks,
            hub,
            handle: handle.clone(),
            cancel,
        }
    }

    /// The newest list.
    pub fn slot(&self) -> &Slot<ChangesSnap> {
        &self.slot
    }

    /// How many answers of the servers the watch took, served or not: a
    /// test's barrier before it asserts what an answer did not do.
    #[cfg(feature = "probe")]
    #[doc(hidden)]
    pub fn answers_taken(&self) -> u64 {
        self.taken.load(std::sync::atomic::Ordering::Acquire)
    }

    /// Asks the net diff of file `file` of `snap`, which the server of the
    /// session that first changed it computes. `done` runs on a runtime
    /// thread, with the file's revision the answer is for (see
    /// [`File::revision`](super::File::revision)): a caller applies it
    /// only when that is still the revision it shows.
    pub fn net(
        &self,
        snap: &ChangesSnap,
        file: usize,
        done: impl FnOnce(NetAnswer) + Send + 'static,
    ) {
        let Some(file) = snap.files.get(file) else {
            return;
        };
        let Some(source) = snap
            .sources_of(file)
            .first()
            .and_then(|s| snap.sources.get(*s as usize))
        else {
            return;
        };
        let _ = self.asks.send(Ask::Net {
            session: source.key.clone(),
            group: file.group,
            path: Arc::clone(&file.path),
            done: Box::new(done),
        });
    }

    /// Asks the steps of file `file` of `snap`: the rows of each of its
    /// edits as the feed of the session that made it has them, the call's
    /// line first, read from that session's follow. `done` runs on a
    /// runtime thread with the file's `revision` it was asked at.
    pub fn steps(
        &self,
        snap: &ChangesSnap,
        file: usize,
        done: impl FnOnce(StepsAnswer) + Send + 'static,
    ) {
        let Some(file) = snap.files.get(file) else {
            return;
        };
        let path = Arc::clone(&file.path);
        let revision = file.revision;
        // the steps of each source, asked of its follow at once
        let steps = snap.steps_of(file);
        let mut by_source: BySource = Vec::new();
        for step in steps {
            let at = (step.edit.entry, step.edit.item);
            match by_source.iter_mut().find(|(s, _)| *s == step.source) {
                Some((_, list)) => list.push(at),
                None => by_source.push((step.source, vec![at])),
            }
        }
        let mut answers = Vec::with_capacity(by_source.len());
        for (source, list) in by_source {
            let Some(key) = snap.sources.get(source as usize).map(|s| s.key.clone()) else {
                continue;
            };
            let (tx, rx) = tokio::sync::oneshot::channel();
            self.hub.ask(
                &key,
                move |folder| folder.edit_rows(&list),
                move |rows| {
                    let _ = tx.send(rows);
                },
            );
            answers.push((source, salt(&key), rx));
        }
        let order: Vec<u32> = steps.iter().map(|s| s.source).collect();
        self.handle.spawn(async move {
            let mut rows_of: FxHashMap<u32, (u64, std::vec::IntoIter<Vec<Row>>)> =
                FxHashMap::default();
            for (source, salt, rx) in answers {
                let rows = match rx.await {
                    Ok(Ok(rows)) => rows,
                    Ok(Err(error)) => return done(failed(path, revision, error)),
                    Err(_) => {
                        let error = RequestError::new("the session's follow ended");
                        return done(failed(path, revision, error));
                    }
                };
                rows_of.insert(source, (salt, rows.into_iter()));
            }
            let mut tree = Tree::new();
            let mut parts = Vec::with_capacity(order.len());
            for source in order {
                let start = u32::try_from(tree.len()).unwrap_or(u32::MAX);
                if let Some((salt, rows)) = rows_of.get_mut(&source)
                    && let Some(rows) = rows.next()
                {
                    let base = rows.first().map_or(0, |r| r.depth);
                    for (at, row) in rows.into_iter().enumerate() {
                        tree.push(step_row(row, *salt, base, at == 0));
                    }
                }
                parts.push(start..u32::try_from(tree.len()).unwrap_or(u32::MAX));
            }
            done(StepsAnswer {
                path: Arc::clone(&path),
                revision,
                file: Ok(Arc::new(StepsFile {
                    path,
                    rows: tree,
                    parts: parts.into(),
                })),
            });
        });
    }
}

fn failed(path: Arc<str>, revision: u64, error: RequestError) -> StepsAnswer {
    StepsAnswer {
        path,
        revision,
        file: Err(error),
    }
}

/// A row of a step: its id mixed with its session's, so the rows of two
/// sessions never meet; its depth from the step's first row; the call's
/// line open, so its diff shows.
fn step_row(row: Row, salt: u64, base: u8, head: bool) -> Row {
    Row {
        id: RowId(crate::row::mix(salt, row.id.0)),
        depth: row.depth.saturating_sub(base),
        fold: if head && row.fold != Fold::None {
            Fold::Open
        } else {
            row.fold
        },
        ..row
    }
}

/// A key of a session, to keep its rows' ids apart from another's.
fn salt(key: &SessionKey) -> u64 {
    use std::hash::Hasher as _;
    let mut hasher = rustc_hash::FxHasher::default();
    hasher.write(key.machine.as_bytes());
    hasher.write_u8(0);
    hasher.write(key.id.as_bytes());
    hasher.finish()
}

/// A session the task follows.
struct Followed {
    key: SessionKey,
    slot: Slot<SessionSnap>,
    /// The edits and the title the list was last built from.
    edits: Arc<Edits>,
    title: Arc<str>,
    cwd: Arc<str>,
    /// For a child: its call's row and task in the session's feed.
    call: Option<(RowId, Arc<str>)>,
    /// Ends the waiter of its slot.
    waiter: CancellationToken,
}

/// What the task knows of a source's net changes. A server's answer is
/// for every file of its session, and a file can be changed by another
/// session too (a parent and its child), so what is kept is keyed by the
/// revisions of every session the task follows ([`Task::world`]).
#[derive(Default)]
struct Net {
    /// The server's answer, and the world it is for.
    kept: Option<(u64, Arc<Vec<FileChange>>)>,
    /// The world a request is out for.
    asking: Option<u64>,
    /// The files asked for while it is out, by group and path.
    waiting: Vec<(u32, Arc<str>, NetDone)>,
}

struct Task {
    hub: ChangesHub,
    tasks: TaskTracker,
    handle: Handle,
    cancel: CancellationToken,
    followed: Vec<Followed>,
    nets: FxHashMap<SessionKey, Net>,
    changed: UnboundedSender<()>,
    fetched: UnboundedSender<Fetched>,
    ready: bool,
    built: bool,
    /// The list built last.
    last: Option<Arc<ChangesSnap>>,
}

#[allow(clippy::too_many_arguments)] // the task's handles, passed once
async fn run(
    hub: ChangesHub,
    tasks: TaskTracker,
    handle: Handle,
    root: SessionKey,
    slot: Slot<ChangesSnap>,
    mut asked: UnboundedReceiver<Ask>,
    cancel: CancellationToken,
    #[cfg(feature = "probe")] taken: Arc<std::sync::atomic::AtomicU64>,
) {
    let (woke, mut wakes) = mpsc::unbounded_channel();
    let (fetched, mut answers) = mpsc::unbounded_channel();
    let mut task = Task {
        hub,
        tasks,
        handle,
        cancel: cancel.clone(),
        followed: Vec::new(),
        nets: FxHashMap::default(),
        changed: woke,
        fetched,
        ready: false,
        built: false,
        last: None,
    };
    if !task.follow(root, None) {
        return;
    }
    loop {
        if let Some(snap) = task.sync() {
            let snap = Arc::new(snap);
            task.last = Some(Arc::clone(&snap));
            slot.publish(snap);
        }
        tokio::select! {
            biased;
            () = cancel.cancelled() => break,
            ask = asked.recv() => match ask {
                Some(Ask::Net { session, group, path, done }) => {
                    task.ask_net(session, (group, path), done);
                }
                None => break,
            },
            Some(()) = wakes.recv() => {
                // a burst of publishes is one look at the slots
                while wakes.try_recv().is_ok() {}
            }
            Some((key, revision, answer)) = answers.recv() => {
                task.fetched(&key, revision, &answer);
                #[cfg(feature = "probe")]
                taken.fetch_add(1, std::sync::atomic::Ordering::Release);
            }
        }
    }
    for followed in std::mem::take(&mut task.followed) {
        followed.waiter.cancel();
        task.hub.close_watched(&followed.key);
    }
}

impl Task {
    /// Follows `key` with its edits watched, and wakes the task at each
    /// of its publishes. False when the hub is gone.
    fn follow(&mut self, key: SessionKey, call: Option<(RowId, Arc<str>)>) -> bool {
        let Some(slot) = self.hub.open_watched(&key) else {
            return false;
        };
        let waiter = self.cancel.child_token();
        let (watch, stop, tx) = (slot.clone(), waiter.clone(), self.changed.clone());
        self.tasks.spawn_on(
            async move {
                // from the start: a publish between the open and this task
                // (the watched edits' first) must wake the task, and a
                // spare look at the slot costs a load
                let mut seen = 0;
                loop {
                    tokio::select! {
                        () = stop.cancelled() => return,
                        () = watch.changed(seen) => {}
                    }
                    seen = watch.generation();
                    if tx.send(()).is_err() {
                        return;
                    }
                }
            },
            &self.handle,
        );
        self.followed.push(Followed {
            key,
            slot,
            edits: crate::changes::unwatched(),
            title: "".into(),
            cwd: "".into(),
            call,
            waiter,
        });
        true
    }

    /// Follows the children the session's edits name and releases the
    /// others; returns a new list when anything it is built from changed.
    fn sync(&mut self) -> Option<ChangesSnap> {
        let root = self.followed.first()?.slot.load();
        let own = Arc::clone(&self.followed[0].key.machine);
        // the children the session's calls name, each once
        let mut wanted: Vec<(SessionKey, RowId, Arc<str>)> = Vec::new();
        for call in root.edits.children.iter() {
            let machine = if call.machine.is_empty() {
                Arc::clone(&own)
            } else {
                Arc::clone(&call.machine)
            };
            let key = SessionKey {
                machine,
                id: Arc::clone(&call.id),
            };
            if key != self.followed[0].key && !wanted.iter().any(|(k, _, _)| *k == key) {
                wanted.push((key, call.row, Arc::clone(&call.task)));
            }
        }
        let mut dirty = !self.built;
        let before = self.followed.len();
        let mut at = 1;
        while at < self.followed.len() {
            if wanted.iter().any(|(k, _, _)| *k == self.followed[at].key) {
                at += 1;
            } else {
                let gone = self.followed.remove(at);
                gone.waiter.cancel();
                self.hub.close_watched(&gone.key);
                self.nets.remove(&gone.key);
            }
        }
        dirty |= self.followed.len() != before;
        for (key, row, task) in wanted {
            if !self.followed.iter().any(|f| f.key == key) {
                if !self.follow(key, Some((row, task))) {
                    return None;
                }
                dirty = true;
            }
        }
        for followed in &mut self.followed {
            let snap = followed.slot.load();
            if !Arc::ptr_eq(&followed.edits, &snap.edits)
                || !Arc::ptr_eq(&followed.title, &snap.title)
            {
                followed.edits = Arc::clone(&snap.edits);
                followed.title = Arc::clone(&snap.title);
                followed.cwd = Arc::clone(&snap.facts.cwd);
                dirty = true;
            }
        }
        let ready =
            root.edits.watched && !matches!(root.status, Status::Connecting | Status::Replaying);
        dirty |= ready != self.ready;
        self.ready = ready;
        if !dirty {
            return None;
        }
        self.built = true;
        let sources = self
            .followed
            .iter()
            .map(|f| SourceEdits {
                source: Source {
                    key: f.key.clone(),
                    label: match &f.call {
                        None => OWN.into(),
                        Some(_) if !f.title.is_empty() => super::short(&f.title, 40).into(),
                        Some((_, task)) if !task.is_empty() => Arc::clone(task),
                        Some(_) => "a subagent".into(),
                    },
                    cwd: Arc::clone(&f.cwd),
                    call: f.call.as_ref().map(|(row, _)| *row),
                    revision: f.edits.revision,
                },
                edits: &f.edits,
            })
            .collect();
        Some(build(sources, ready))
    }

    /// A token of the revisions of the edits of every session the task
    /// follows: it moves when any of them changes.
    fn world(&self) -> u64 {
        self.followed
            .iter()
            .fold(0, |acc, f| super::token(acc, &f.key, f.edits.revision))
    }

    /// The revision of the file at `path` of `group` in the list built
    /// last.
    fn file_revision(&self, (group, path): (u32, &str)) -> Option<u64> {
        let last = self.last.as_ref()?;
        Some(last.files[last.find(group, path)?].revision)
    }

    fn ask_net(&mut self, session: SessionKey, (group, path): (u32, Arc<str>), done: NetDone) {
        let world = self.world();
        let Some(revision) = self
            .file_revision((group, &path))
            .filter(|_| self.followed.iter().any(|f| f.key == session))
        else {
            done(NetAnswer {
                session,
                path,
                revision: 0,
                file: Err(RequestError::new("the session no longer lists this file")),
            });
            return;
        };
        let net = self.nets.entry(session.clone()).or_default();
        if let Some((kept, files)) = &net.kept
            && *kept == world
        {
            let file = net_file(files, &path, rev(world));
            done(NetAnswer {
                session,
                path,
                revision,
                file: Ok(Arc::new(file)),
            });
            return;
        }
        net.waiting.push((group, path, done));
        if net.asking != Some(world) {
            self.ask_server(&session, world);
        }
    }

    fn ask_server(&mut self, key: &SessionKey, world: u64) {
        if let Some(net) = self.nets.get_mut(key) {
            net.asking = Some(world);
        }
        let (tx, key2) = (self.fetched.clone(), key.clone());
        self.hub.changes(key, move |answer| {
            let _ = tx.send((key2, world, answer));
        });
    }

    fn fetched(
        &mut self,
        key: &SessionKey,
        asked: u64,
        answer: &Result<Arc<Vec<FileChange>>, RequestError>,
    ) {
        let current = self.world();
        let waiting = {
            let Some(net) = self.nets.get_mut(key) else {
                return;
            };
            if net.asking == Some(asked) {
                net.asking = None;
            }
            // the edits moved on while the server computed: the answer,
            // or the failure, is not this world's. It is never served: the
            // request out for the current world answers the waiters, or a
            // new one when none is out
            if asked != current {
                if net.asking.is_none() {
                    self.ask_server(key, current);
                }
                return;
            }
            if let Ok(files) = answer {
                net.kept = Some((asked, Arc::clone(files)));
            }
            std::mem::take(&mut net.waiting)
        };
        for (group, path, done) in waiting {
            let revision = self.file_revision((group, &path)).unwrap_or(0);
            let file = match answer {
                Ok(files) => Ok(Arc::new(net_file(files, &path, rev(asked)))),
                Err(error) => Err(error.clone()),
            };
            done(NetAnswer {
                session: key.clone(),
                path,
                revision,
                file,
            });
        }
    }
}

/// The revision of a diff's rows made for edits at `revision`: it rises
/// with them, so a surface prepares the rows of a newer answer again.
fn rev(revision: u64) -> u32 {
    u32::try_from(revision % u64::from(u32::MAX))
        .unwrap_or(1)
        .max(1)
}
