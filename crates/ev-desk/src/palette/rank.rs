//! What the palette searches and the worker that searches it.
//!
//! The UI thread keeps a [`Corpus`]: the items of each group, shared by
//! `Arc` with every snapshot of it. Ranking, which looks at every item,
//! runs on a worker; the UI thread posts a [`Job`] and takes the newest
//! [`Ranked`] when it is done, as the feed's search does
//! (`feed/search.rs`): a job publishes only while its sequence number is
//! the wanted one, checked under the lock that holds the result, so an
//! older query's result cannot overwrite a newer one's. The initial
//! build of the session items, and the file items, are worker jobs too.
//!
//! A corpus small enough that the work costs less than a thread's
//! hand-off ([`INLINE_MAX`] items) is ranked where it is asked for, so
//! the answer is there in the same frame, and the cost stays a constant
//! whatever the number of sessions.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};

use ev_host::Waker;
use ev_live::{SessionKey, Summary, Tree};
use rustc_hash::FxHashMap;

use super::search::{Query, Rank};
use super::{Item, Scope, Target};

/// The most candidates ranked, or summaries turned into items, on the
/// thread that asks.
pub(crate) const INLINE_MAX: usize = 512;

static CORPORA: AtomicU64 = AtomicU64::new(1);

/// The items of every group, as one version of them.
#[derive(Debug)]
pub(crate) struct Corpus {
    /// Tells two versions apart.
    pub id: u64,
    /// One per listed session, in the directory's order.
    pub sessions: Tree<Arc<Item>>,
    /// Commands, actions and machines.
    pub others: Arc<[Arc<Item>]>,
    /// The workspace's files.
    pub files: Arc<[Arc<Item>]>,
}

impl Corpus {
    pub fn new(
        sessions: Tree<Arc<Item>>,
        others: Arc<[Arc<Item>]>,
        files: Arc<[Arc<Item>]>,
    ) -> Self {
        Self {
            id: CORPORA.fetch_add(1, Ordering::Relaxed),
            sessions,
            others,
            files,
        }
    }

    /// The item at `at`: sessions first, then the others, then files.
    pub fn item(&self, at: u32) -> Option<&Arc<Item>> {
        let mut at = at as usize;
        if at < self.sessions.len() {
            return self.sessions.get(at);
        }
        at -= self.sessions.len();
        if at < self.others.len() {
            return self.others.get(at);
        }
        self.files.get(at - self.others.len())
    }

    /// How many items a search of `scope` goes over.
    pub fn candidates(&self, scope: Scope) -> usize {
        match scope {
            Scope::All => self.sessions.len() + self.others.len(),
            Scope::Sessions => self.sessions.len(),
            Scope::Files => self.files.len(),
            _ => self.others.len(),
        }
    }
}

/// What a search found: every match in order, over the corpus it
/// searched.
#[derive(Debug)]
pub(crate) struct Ranked {
    pub corpus: Arc<Corpus>,
    /// Indices into the corpus, best first.
    pub order: Vec<u32>,
    /// The scope the search covered.
    pub scope: Scope,
    /// The query it was for.
    pub query: Arc<Query>,
    /// The target the job asked about, and where it stands in `order`.
    pub kept: Option<Target>,
    pub kept_at: Option<usize>,
}

impl Ranked {
    pub fn empty() -> Self {
        Self {
            corpus: Arc::new(Corpus::new(Tree::new(), Arc::from([]), Arc::from([]))),
            order: Vec::new(),
            scope: Scope::All,
            query: Arc::new(Query::new("")),
            kept: None,
            kept_at: None,
        }
    }
}

/// A search to run.
pub(crate) struct Job {
    pub corpus: Arc<Corpus>,
    pub scope: Scope,
    pub query: Arc<Query>,
    /// The session the palette is over: not suggested.
    pub context: Option<SessionKey>,
    /// The list on screen: a query that extends its query searches only
    /// what it found.
    pub prev: Option<Arc<Ranked>>,
    /// The target to find in the result.
    pub keep: Option<Target>,
}

/// Session items built from the directory's rows.
pub(crate) struct Built {
    pub generation: u64,
    pub rows: Tree<Arc<Summary>>,
    pub items: Tree<Arc<Item>>,
}

/// A request of the UI to the worker, with the number it was asked as.
struct Slot<J, R> {
    wanted: u64,
    job: Option<(u64, J)>,
    done: Option<(u64, R)>,
}

impl<J, R> Default for Slot<J, R> {
    fn default() -> Self {
        Self {
            wanted: 0,
            job: None,
            done: None,
        }
    }
}

impl<J, R> Slot<J, R> {
    /// Replaces the job and drops what an older one left.
    fn ask(&mut self, job: J) -> u64 {
        self.wanted += 1;
        self.job = Some((self.wanted, job));
        self.done = None;
        self.wanted
    }

    /// Whether `seq` is still the one that is wanted: a result is
    /// published only then, under the lock that guards it.
    fn publish(&mut self, seq: u64, result: R) -> bool {
        let current = self.wanted == seq;
        if current {
            self.done = Some((seq, result));
        }
        current
    }
}

#[derive(Default)]
struct State {
    rank: Slot<Job, Ranked>,
    build: Slot<(u64, Tree<Arc<Summary>>), Built>,
    files: Slot<Vec<String>, Arc<[Arc<Item>]>>,
    /// Jobs taken and not published.
    running: u32,
    closed: bool,
}

/// What the worker leaves for the UI.
pub(crate) struct Taken {
    pub rank: Option<(u64, Ranked)>,
    pub build: Option<Built>,
    pub files: Option<Arc<[Arc<Item>]>>,
}

type Hook = Arc<dyn Fn(&'static str, u64) + Send + Sync>;

struct Shared {
    /// Tab order stays fixed until this palette closes.
    recent: FxHashMap<SessionKey, usize>,
    state: Mutex<State>,
    /// The worker waits here for a job.
    work: Condvar,
    /// A test waits here for the worker to go idle.
    idle: Condvar,
    ready: AtomicBool,
    /// Items the worker built.
    built: AtomicU64,
    /// Candidates the searches went over.
    #[cfg(feature = "probe")]
    visited: AtomicU64,
    waker: Waker,
    /// Called by a job after its last check and before it publishes: a
    /// test parks a job there.
    hook: Mutex<Option<Hook>>,
}

/// The palette's worker: a thread that starts with the first job that is
/// too large to run in place, and stops when the palette is dropped.
pub(crate) struct Ranker {
    shared: Arc<Shared>,
    started: bool,
}

impl Ranker {
    pub fn new(waker: Waker, recent: FxHashMap<SessionKey, usize>) -> Self {
        Self {
            shared: Arc::new(Shared {
                recent,
                state: Mutex::new(State::default()),
                work: Condvar::new(),
                idle: Condvar::new(),
                ready: AtomicBool::new(false),
                built: AtomicU64::new(0),
                #[cfg(feature = "probe")]
                visited: AtomicU64::new(0),
                waker,
                hook: Mutex::new(None),
            }),
            started: false,
        }
    }

    #[cfg(test)]
    pub fn set_hook(&self, hook: Hook) {
        if let Ok(mut slot) = self.shared.hook.lock() {
            *slot = Some(hook);
        }
    }

    /// Items the worker built.
    pub fn built(&self) -> u64 {
        self.shared.built.load(Ordering::Relaxed)
    }

    pub fn session(&self, summary: &Summary) -> Arc<Item> {
        Arc::new(Item::of_summary(summary, &self.shared.recent))
    }

    /// Candidates the searches went over, wherever they ran.
    #[cfg(feature = "probe")]
    pub fn visited(&self) -> u64 {
        self.shared.visited.load(Ordering::Relaxed)
    }

    /// A result waits to be taken.
    pub fn ready(&self) -> bool {
        self.shared.ready.load(Ordering::Acquire)
    }

    fn start(&mut self) {
        if self.started {
            return;
        }
        self.started = true;
        let shared = Arc::clone(&self.shared);
        let spawned = std::thread::Builder::new()
            .name("palette-rank".into())
            .spawn(move || while step(&shared, None) {});
        if spawned.is_err() {
            self.started = false;
        }
    }

    /// Asks for a search: in place when it is small, else of the worker.
    /// Returns its number.
    pub fn rank(&mut self, job: Job) -> u64 {
        let small = job.corpus.candidates(job.scope) <= INLINE_MAX;
        let seq = self.shared.lock().rank.ask(job);
        self.run(small.then_some(Kind::Rank));
        seq
    }

    /// Asks for session items of `rows`.
    pub fn build(&mut self, generation: u64, rows: Tree<Arc<Summary>>) {
        let small = rows.len() <= INLINE_MAX;
        self.shared.lock().build.ask((generation, rows));
        self.run(small.then_some(Kind::Build));
    }

    /// Asks for items of `paths`.
    pub fn files(&mut self, paths: Vec<String>) {
        let small = paths.len() <= INLINE_MAX;
        #[cfg(test)]
        let start = crate::palette_ops::refresh_test::start();
        self.shared.lock().files.ask(paths);
        #[cfg(test)]
        crate::palette_ops::refresh_test::record(
            start,
            crate::palette_ops::refresh_test::Stage::Slot,
        );
        self.run(small.then_some(Kind::Files));
    }

    #[cfg(test)]
    pub fn file_submissions(&self) -> u64 {
        self.shared.lock().files.wanted
    }

    /// Runs the job of `kind` here when it is small, else wakes the
    /// worker.
    fn run(&mut self, here: Option<Kind>) {
        if let Some(kind) = here {
            step(&self.shared, Some(kind));
        } else {
            self.start();
            self.shared.work.notify_one();
        }
    }

    /// The number the newest search was asked as.
    pub fn wanted(&self) -> u64 {
        self.shared.lock().rank.wanted
    }

    /// Takes what the worker finished since the last call.
    pub fn take(&self) -> Option<Taken> {
        if !self.shared.ready.swap(false, Ordering::Acquire) {
            return None;
        }
        let mut state = self.shared.lock();
        let taken = Taken {
            rank: state.rank.done.take(),
            build: state.build.done.take().map(|(_, built)| built),
            files: state.files.done.take().map(|(_, files)| files),
        };
        Some(taken)
    }

    /// Blocks until the worker has nothing to do: for a test, or a
    /// harness, that cannot go on without the answer.
    pub fn wait_idle(&self) {
        let mut state = self.shared.lock();
        while state.running > 0
            || state.rank.job.is_some()
            || state.build.job.is_some()
            || state.files.job.is_some()
        {
            state = match self.shared.idle.wait(state) {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
        }
    }
}

impl Drop for Ranker {
    fn drop(&mut self) {
        // the thread ends on its own: waiting for a search that is half
        // done would hold the window
        self.shared.lock().closed = true;
        self.shared.work.notify_all();
    }
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        match self.state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

enum Work {
    Rank(u64, Job),
    Build(u64, (u64, Tree<Arc<Summary>>)),
    Files(u64, Vec<String>),
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Kind {
    Rank,
    Build,
    Files,
}

/// Runs one job. With `only`, the caller's thread runs the job of that
/// kind if there is one and goes on; without, the worker's thread sleeps
/// until there is a job, runs the next, and returns whether to go on.
fn step(shared: &Arc<Shared>, only: Option<Kind>) -> bool {
    let work = {
        let mut state = shared.lock();
        loop {
            if state.closed {
                return false;
            }
            let wants = |kind| only.is_none_or(|only| only == kind);
            // what the UI needs first: the items a search is over
            let next = if let Some((seq, job)) =
                wants(Kind::Build).then(|| state.build.job.take()).flatten()
            {
                Some(Work::Build(seq, job))
            } else if let Some((seq, paths)) =
                wants(Kind::Files).then(|| state.files.job.take()).flatten()
            {
                Some(Work::Files(seq, paths))
            } else {
                wants(Kind::Rank)
                    .then(|| state.rank.job.take())
                    .flatten()
                    .map(|(seq, job)| Work::Rank(seq, job))
            };
            if let Some(work) = next {
                state.running += 1;
                break work;
            }
            if only.is_some() {
                return false;
            }
            shared.idle.notify_all();
            state = match shared.work.wait(state) {
                Ok(state) => state,
                Err(poisoned) => poisoned.into_inner(),
            };
        }
    };
    let (kind, seq) = match &work {
        Work::Rank(seq, _) => ("rank", *seq),
        Work::Build(seq, _) => ("build", *seq),
        Work::Files(seq, _) => ("files", *seq),
    };
    let result = match work {
        Work::Rank(seq, job) => Done::Rank(seq, compute(shared, seq, &job)),
        Work::Build(seq, (generation, rows)) => {
            let items: Tree<Arc<Item>> = rows
                .iter()
                .map(|summary| Arc::new(Item::of_summary(summary, &shared.recent)))
                .collect();
            shared
                .built
                .fetch_add(items.len() as u64, Ordering::Relaxed);
            Done::Build(
                seq,
                Built {
                    generation,
                    rows,
                    items,
                },
            )
        }
        Work::Files(seq, paths) => {
            let items: Arc<[Arc<Item>]> = paths
                .into_iter()
                .map(|path| Arc::new(Item::file(path)))
                .collect();
            shared
                .built
                .fetch_add(items.len() as u64, Ordering::Relaxed);
            Done::Files(seq, items)
        }
    };
    let hook = shared.hook.lock().ok().and_then(|hook| hook.clone());
    if let Some(hook) = hook {
        hook(kind, seq);
    }
    // validating the sequence and publishing are one step
    let published = {
        let mut state = shared.lock();
        let published = match result {
            Done::Rank(seq, Some(ranked)) => state.rank.publish(seq, ranked),
            Done::Rank(_, None) => false,
            Done::Build(seq, built) => state.build.publish(seq, built),
            Done::Files(seq, items) => state.files.publish(seq, items),
        };
        state.running -= 1;
        if published {
            shared.ready.store(true, Ordering::Release);
        }
        shared.idle.notify_all();
        published
    };
    // a job run in place is taken by its caller, which needs no wake
    if published && only.is_none() {
        shared.waker.wake();
    }
    true
}

enum Done {
    Rank(u64, Option<Ranked>),
    Build(u64, Built),
    Files(u64, Arc<[Arc<Item>]>),
}

/// Which groups of the corpus a scope searches: sessions, others, files.
/// A search goes over only those, so its cost is that of the scope.
fn groups(scope: Scope) -> (bool, bool, bool) {
    match scope {
        Scope::All => (true, true, false),
        Scope::Sessions => (true, false, false),
        Scope::Files => (false, false, true),
        _ => (false, true, false),
    }
}

/// The items of the groups `scope` searches, with their indices in the
/// corpus.
fn walk(corpus: &Corpus, scope: Scope) -> impl Iterator<Item = (usize, &Arc<Item>)> {
    let (in_sessions, in_others, in_files) = groups(scope);
    let (sessions, others) = (corpus.sessions.len(), corpus.others.len());
    corpus
        .sessions
        .iter()
        .enumerate()
        .take(if in_sessions { sessions } else { 0 })
        .chain(
            corpus
                .others
                .iter()
                .enumerate()
                .take(if in_others { others } else { 0 })
                .map(move |(offset, item)| (sessions + offset, item)),
        )
        .chain(
            corpus
                .files
                .iter()
                .enumerate()
                .take(if in_files { corpus.files.len() } else { 0 })
                .map(move |(offset, item)| (sessions + others + offset, item)),
        )
}

/// How often a search checks whether a newer one was asked for.
const CHECK_EVERY: usize = 2048;

/// Sessions precede other kinds on a tie. Recent tabs precede ordinary
/// sessions, then workers. The final tie breaker is the corpus index.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Score {
    rank: Rank,
    other: bool,
    recent: usize,
    worker: bool,
}

/// Short queries tend to tie many rows at the same offset. Keep one
/// score per slot, and handle collisions with the full score map.
struct Scores {
    slots: [[u16; OFFSETS]; 2],
    direct: Vec<(Score, usize)>,
    more: FxHashMap<Score, usize>,
    counts: Vec<usize>,
    rows: Vec<(u32, u32)>,
}

const OFFSETS: usize = 128;

impl Default for Scores {
    fn default() -> Self {
        Self {
            slots: [[0; OFFSETS]; 2],
            direct: Vec::new(),
            more: FxHashMap::default(),
            counts: Vec::new(),
            rows: Vec::new(),
        }
    }
}

impl Scores {
    fn push(&mut self, score: Score, at: u32) {
        let slot = &mut self.slots[usize::from(score.worker)][score.rank.start() % OFFSETS];
        // zero is vacant. a slot's first score stays there for the whole search.
        let group = if *slot == 0 {
            let group = self.counts.len();
            self.counts.push(0);
            self.direct.push((score, group));
            *slot = u16::try_from(self.direct.len()).expect("one score per slot");
            group
        } else {
            let (first, group) = self.direct[usize::from(*slot - 1)];
            if score == first {
                group
            } else {
                *self.more.entry(score).or_insert_with(|| {
                    let group = self.counts.len();
                    self.counts.push(0);
                    group
                })
            }
        };
        self.counts[group] += 1;
        self.rows.push((
            u32::try_from(group).expect("one score per addressable row"),
            at,
        ));
    }

    fn finish(mut self, narrow: bool) -> Vec<u32> {
        let mut groups = self.direct;
        groups.extend(self.more);
        groups.sort_unstable();
        // convert counts to write offsets in score order. scattering in
        // visit order preserves the corpus order of a full walk.
        let mut start = 0;
        for &(_, group) in &groups {
            let len = self.counts[group];
            self.counts[group] = start;
            start += len;
        }
        let mut order = vec![0; self.rows.len()];
        for (group, at) in self.rows {
            let group = group as usize;
            order[self.counts[group]] = at;
            self.counts[group] += 1;
        }
        if narrow {
            // a narrowed search visited rows in the previous score order
            let mut start = 0;
            for (_, group) in groups {
                let end = self.counts[group];
                order[start..end].sort_unstable();
                start = end;
            }
        }
        order
    }
}

/// Matches and orders the corpus for the job's query; `None` when a
/// newer search was asked for meanwhile.
fn compute(shared: &Shared, seq: u64, job: &Job) -> Option<Ranked> {
    let corpus = &job.corpus;
    let included = |item: &Item| match job.scope {
        Scope::All => item.scope() != Scope::Files,
        scope => item.scope() == scope,
    };
    let mut seen = 0usize;
    let query = job.query.text();
    let order = if query.is_empty() {
        suggestions(job, &included, &mut seen)
    } else {
        let stale = || shared.lock().rank.wanted != seq;
        let narrow = job.prev.as_ref().filter(|prev| {
            prev.corpus.id == corpus.id
                && prev.scope == job.scope
                && prev.order.len() < corpus.candidates(job.scope)
                && !prev.query.text().is_empty()
                && query.len() > prev.query.text().len()
                && query.starts_with(prev.query.text())
        });
        let limit = narrow.map_or_else(|| corpus.candidates(job.scope), |prev| prev.order.len());
        // only prepare searches that survived the hand-off to the worker.
        if limit > INLINE_MAX && stale() {
            return None;
        }
        let matcher = job.query.matcher(limit > INLINE_MAX);
        // sorting a small candidate set directly costs less than grouping
        let mut grouped = Scores::default();
        let mut flat = Vec::new();
        let mut score = |at: usize, item: &Item| {
            let Some(rank) = item.fields.rank(&matcher) else {
                return;
            };
            let score = Score {
                rank,
                other: at >= corpus.sessions.len(),
                recent: item.recent.unwrap_or(usize::MAX),
                worker: item.worker,
            };
            let at = u32::try_from(at).unwrap_or(u32::MAX);
            if limit <= INLINE_MAX {
                // a single match need not reserve space for every candidate.
                if flat.is_empty() {
                    flat.reserve(limit.min(8));
                } else if flat.len() == 8 {
                    flat.reserve_exact(limit - flat.len());
                }
                flat.push((score, at));
            } else {
                grouped.push(score, at);
            }
        };
        if let Some(prev) = narrow {
            for &at in &prev.order {
                seen += 1;
                if seen.is_multiple_of(CHECK_EVERY) && stale() {
                    return None;
                }
                if let Some(item) = corpus.item(at) {
                    score(at as usize, item);
                }
            }
        } else {
            let items = walk(corpus, job.scope);
            for (at, item) in items {
                seen += 1;
                if seen.is_multiple_of(CHECK_EVERY) && stale() {
                    return None;
                }
                if included(item) {
                    score(at, item);
                }
            }
        }
        if limit <= INLINE_MAX {
            flat.sort_unstable();
            flat.into_iter().map(|(_, at)| at).collect()
        } else {
            grouped.finish(narrow.is_some())
        }
    };
    #[cfg(feature = "probe")]
    shared.visited.fetch_add(seen as u64, Ordering::Relaxed);
    let kept_at = job.keep.as_ref().and_then(|target| {
        order
            .iter()
            .position(|&at| corpus.item(at).is_some_and(|item| item.target == *target))
    });
    Some(Ranked {
        corpus: Arc::clone(corpus),
        order,
        scope: job.scope,
        query: Arc::clone(&job.query),
        kept: job.keep.clone(),
        kept_at,
    })
}

/// The suggestions of an empty query. A scope lists its items in the
/// order of the corpus, sessions by how recently they were used; All
/// takes one of each kind in turn, the common actions and commands
/// first.
fn suggestions(job: &Job, included: &dyn Fn(&Item) -> bool, seen: &mut usize) -> Vec<u32> {
    let corpus = &job.corpus;
    let sessions = corpus.sessions.len();
    let hidden = |item: &Item| {
        item.hide_default
            || matches!((&item.target, &job.context), (Target::Session(key), Some(context)) if key == context)
    };
    // recently used first, then the sessions that are not workers, then
    // the workers, each in the directory's order
    let mut used: Vec<(usize, bool, u32)> = Vec::new();
    let (mut plain, mut workers) = (Vec::new(), Vec::new());
    let (in_sessions, in_others, in_files) = groups(job.scope);
    for (at, item) in
        corpus
            .sessions
            .iter()
            .enumerate()
            .take(if in_sessions { sessions } else { 0 })
    {
        *seen += 1;
        if !included(item) || hidden(item) {
            continue;
        }
        let at = u32::try_from(at).unwrap_or(u32::MAX);
        match item.recent {
            Some(recent) => used.push((recent, item.worker, at)),
            None if item.worker => workers.push(at),
            None => plain.push(at),
        }
    }
    used.sort_unstable();
    let mut ordered: Vec<u32> = used.into_iter().map(|(_, _, at)| at).collect();
    ordered.extend(plain);
    ordered.extend(workers);
    let others = corpus.others.len();
    let rest = (sessions..sessions + if in_others { others } else { 0 })
        .chain(sessions + others..sessions + others + if in_files { corpus.files.len() } else { 0 })
        .filter_map(|at| {
            *seen += 1;
            let at = u32::try_from(at).unwrap_or(u32::MAX);
            let item = corpus.item(at)?;
            (included(item) && !hidden(item)).then_some(at)
        });
    if job.scope != Scope::All {
        ordered.extend(rest);
        return ordered;
    }
    // buckets: sessions, actions, commands, machines
    let mut buckets: [Vec<u32>; 4] = std::array::from_fn(|_| Vec::new());
    buckets[0] = ordered;
    for at in rest {
        let Some(item) = corpus.item(at) else {
            continue;
        };
        let bucket = match item.scope() {
            Scope::Actions => 1,
            Scope::Commands => 2,
            Scope::Machines => 3,
            _ => continue,
        };
        buckets[bucket].push(at);
    }
    for bucket in &mut buckets[1..3] {
        bucket.sort_by_key(|&at| corpus.item(at).map_or(0, |item| item.suggestion_priority()));
    }
    let total: usize = buckets.iter().map(Vec::len).sum();
    let mut shown = Vec::with_capacity(total);
    let mut offset = 0;
    loop {
        let before = shown.len();
        for bucket in &buckets {
            if let Some(&at) = bucket.get(offset) {
                shown.push(at);
            }
        }
        if before == shown.len() {
            break;
        }
        offset += 1;
    }
    shown
}

#[test]
fn offset_collisions_preserve_the_full_order_including_narrowed_ties() {
    let query = Query::new("λ");
    let matcher = query.matcher(true);
    let at = |n| {
        super::search::Fields::new(&format!("{}λ", ".".repeat(n)), "")
            .rank(&matcher)
            .unwrap()
    };
    let first = at(1);
    let collision = at(1 + OFFSETS);
    let late = at(2 + 65_536);
    let mut scores = Scores::default();
    let mut push = |rank, recent, row| {
        scores.push(
            Score {
                rank,
                recent,
                worker: false,
                other: false,
            },
            row,
        );
    };
    // only the direct slot index is small. group numbers must not truncate.
    let n = u32::from(u16::MAX) + 2;
    for i in (0..n).rev() {
        push(first, i as usize, i);
    }
    push(late, 0, n + 3);
    push(collision, 0, n + 1);
    push(collision, 0, n);
    push(late, 0, n + 2);
    assert!(scores.finish(true).into_iter().eq(0..n + 4));
}

#[test]
fn sparse_matches_do_not_reserve_a_batch_of_candidates() {
    let score = Score {
        rank: Rank::default(),
        other: false,
        recent: usize::MAX,
        worker: false,
    };
    let mut scores = Scores::default();
    for at in 0..16 {
        scores.push(score, at);
        // allow room for growth, but keep sparse results under one KiB
        let bytes = scores.rows.capacity() * size_of::<(u32, u32)>();
        assert!(bytes < 1024, "reserved {bytes} bytes after hit {}", at + 1);
    }
}
