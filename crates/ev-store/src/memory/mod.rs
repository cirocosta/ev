//! Versioned machine and project memory. Session facts remain in their journals.
use flume::{Receiver, Sender as SyncSender, TrySendError};
mod consolidate;
mod proposals;
mod recall;
mod text;
pub use ev_protocol::{Fact, FactSource, Recall, Time, Version};
pub use proposals::Proposal;
pub use recall::{CHILD_BUDGET, FIRST_BUDGET, Pool, recall, recall_text, search};
pub use text::{check_text, normalize_tags, secret, similar, words};

use crate::{Error, Result, fs, hex, invalid, random_id, valid_hex};
use chrono::{Duration, Utc};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::File,
    io::{Read, Seek, SeekFrom},
    os::unix::fs::FileExt,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, Weak,
        atomic::{AtomicU64, Ordering},
    },
};

pub const MAX_FACTS: usize = 200;
pub const MAX_SESSION: usize = 100;
const MAX_LINE: usize = 64 << 10;
const REPLAY_PAGE_RECORDS: usize = 128;
const REPLAY_PAGE_BYTES: usize = 128 << 10;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    pub level: String,
    #[serde(default)]
    pub scope: String,
    pub text: String,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub pinned: bool,
}
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Edit {
    pub text: Option<String>,
    pub tags: Option<Vec<String>>,
    pub pinned: Option<bool>,
    pub forgotten: Option<bool>,
    pub level: String,
    pub scope: String,
    pub verify: bool,
    pub reason: String,
    /// The text a proposal was made about. The edit is refused when the
    /// fact no longer reads so, or when it would forget a pinned fact: a
    /// person's later edit or pin outranks the proposal.
    pub quoted: Option<String>,
}

pub fn valid_id(id: &str) -> bool {
    id.strip_prefix('m').is_some_and(|id| valid_hex(id, 10))
}
pub fn new_id() -> Result<String> {
    Ok(format!("m{}", random_id(5)?))
}
pub fn after(previous: Time, now: Time) -> Time {
    if now > previous {
        now
    } else {
        previous + Duration::microseconds(1)
    }
}

pub fn new_fact(draft: Draft, source: FactSource, now: Time) -> Result<Version> {
    if !["session", "project", "machine"].contains(&draft.level.as_str()) {
        return Err(invalid("level is not session, project, or machine"));
    }
    Ok(Version {
        fact: Fact {
            id: new_id()?,
            level: draft.level,
            scope: draft.scope,
            text: check_text(&draft.text)?,
            tags: normalize_tags(&draft.tags)?,
            pinned: draft.pinned,
            source: source.clone(),
            created: Some(now),
            updated: Some(now),
            verified: Some(now),
            forgotten: false,
        },
        change: "add".into(),
        by: source,
        reason: String::new(),
        seq: 0,
    })
}
pub fn apply(fact: &Fact, edit: Edit, by: FactSource, now: Time) -> Result<Version> {
    // compared here, under the lock of the fact's owner, so that no edit
    // or pin lands between the comparison and the change.
    if let Some(quoted) = &edit.quoted {
        if *quoted != fact.text {
            return Err(Error::Conflict(
                "the fact changed after this was proposed; the proposal no longer applies".into(),
            ));
        }
        if edit.forgotten == Some(true) && fact.pinned {
            return Err(Error::Conflict(
                "the fact is pinned now; unpin it to forget it, or reject the proposal".into(),
            ));
        }
    }
    let reason = edit.reason.trim().to_owned();
    if reason.chars().count() > 300 || secret(&reason).is_some() {
        return Err(invalid(
            "reason is too long or looks like it holds a secret",
        ));
    }
    let mut next = fact.clone();
    next.updated = Some(now);
    if let Some(text) = edit.text {
        let text = check_text(&text)?;
        if text != next.text {
            next.text = text;
            next.verified = Some(now);
        }
    }
    if let Some(tags) = edit.tags {
        next.tags = normalize_tags(&tags)?;
    }
    let mut change = "update";
    if let Some(pinned) = edit.pinned
        && pinned != next.pinned
    {
        next.pinned = pinned;
        change = if pinned { "pin" } else { "unpin" };
    }
    if !edit.level.is_empty() && (edit.level != next.level || edit.scope != next.scope) {
        if !["session", "project", "machine"].contains(&edit.level.as_str()) {
            return Err(invalid("level is not session, project, or machine"));
        }
        next.level = edit.level;
        next.scope = edit.scope;
        change = "move";
    }
    if let Some(forgotten) = edit.forgotten
        && forgotten != next.forgotten
    {
        next.forgotten = forgotten;
        change = if forgotten { "forget" } else { "restore" };
    }
    if edit.verify {
        next.verified = Some(now);
    }
    Ok(Version {
        fact: next,
        change: change.into(),
        by,
        reason,
        seq: 0,
    })
}

pub struct Store {
    directory: PathBuf,
    machine: String,
    epoch: String,
    inner: Arc<Mutex<Inner>>,
    /// Counts the facts that sessions wrote; see [`Self::session_fact_written`].
    session_writes: AtomicU64,
    writer: File,
}
impl Drop for Store {
    fn drop(&mut self) {
        // forked children can retain the open-file lock until exec.
        let _ = self.writer.unlock();
    }
}

// the journal remains authoritative. this anonymous file holds normalized
// replay frames in sequence order and is rebuilt each time the store opens.
struct ReplayLog {
    file: Arc<File>,
    starts: Vec<u64>,
    end: u64,
}

impl ReplayLog {
    fn open(directory: &Path) -> Result<Self> {
        Ok(Self {
            file: Arc::new(tempfile::tempfile_in(directory)?),
            starts: Vec::new(),
            end: 0,
        })
    }

    // stage before the durable append. only indexed versions can be watched;
    // a stage error leaves the old cursor intact for the next attempt.
    fn stage<'a>(&mut self, versions: impl IntoIterator<Item = &'a Version>) -> Result<()> {
        let count = self.starts.len();
        let mut end = self.end;
        let result = (|| {
            let mut frame = Vec::new();
            for version in versions {
                frame.clear();
                frame.resize(8, 0);
                serde_json::to_writer(&mut frame, version)?;
                let len = u32::try_from(frame.len() - 8)
                    .map_err(|_| invalid("replay record too large"))?;
                let size = u32::try_from(replay_record_bytes(version))
                    .map_err(|_| invalid("replay record too large"))?;
                frame[..4].copy_from_slice(&len.to_le_bytes());
                frame[4..8].copy_from_slice(&size.to_le_bytes());
                self.file.write_all_at(&frame, end)?;
                self.starts.push(end);
                end += 8 + u64::from(len);
            }
            Ok(())
        })();
        if result.is_err() {
            self.starts.truncate(count);
        } else {
            self.end = end;
        }
        result
    }
}

type LiveWatchers = Mutex<HashMap<u64, SyncSender<Version>>>;

struct Inner {
    versions: Vec<Version>,
    replay: ReplayLog,
    latest: HashMap<String, usize>,
    known: HashSet<String>,
    clock: Option<Time>,
    watchers: Arc<LiveWatchers>,
    next_watcher: u64,
    proposals: Vec<Proposal>,
    /// Bumped when a proposal is added or decided, and when a fact is
    /// written: a new text closes the open proposals about the old one.
    proposed: u64,
    /// Each project's hash XOR and digest over the first `.0` versions;
    /// versions are only appended, so a read folds in just the rest.
    digests: (usize, BTreeMap<String, ([u8; 16], Digest)>),
    failed: bool,
}
pub struct Watcher {
    pub receiver: Receiver<Version>,
    replay: Option<Replay>,
    id: u64,
    owner: Weak<LiveWatchers>,
}
impl Watcher {
    pub fn has_replay(&self) -> bool {
        self.replay.is_some()
    }

    pub fn take_replay(&mut self) -> Option<Replay> {
        self.replay.take()
    }

    pub fn next_replay_page(&mut self) -> Result<Vec<Version>> {
        let Some(replay) = &mut self.replay else {
            return Ok(Vec::new());
        };
        let page = replay.next_page()?;
        if !replay.has_more() {
            self.replay = None;
        }
        Ok(page)
    }
}

/// An independent cursor over the committed prefix of a private replay file.
pub struct Replay {
    file: Arc<File>,
    offset: u64,
    end: u64,
    next: usize,
    cutoff: usize,
}

impl Replay {
    pub fn has_more(&self) -> bool {
        self.next < self.cutoff
    }

    /// Read one typed page, allowing one oversized record to make progress.
    pub fn next_page(&mut self) -> Result<Vec<Version>> {
        let mut page = Vec::new();
        let mut bytes = Vec::new();
        let mut budget = REPLAY_PAGE_BYTES;
        let (mut offset, mut next) = (self.offset, self.next);
        while next < self.cutoff && page.len() < REPLAY_PAGE_RECORDS {
            let mut header = [0; 8];
            self.file.read_exact_at(&mut header, offset)?;
            let len = u32::from_le_bytes(header[..4].try_into().unwrap());
            let size = u32::from_le_bytes(header[4..].try_into().unwrap()) as usize;
            let next_offset = offset + 8 + u64::from(len);
            if next_offset > self.end {
                return Err(invalid("replay record exceeds the committed prefix"));
            }
            if size > budget && !page.is_empty() {
                break;
            }
            bytes.resize(len as usize, 0);
            self.file.read_exact_at(&mut bytes, offset + 8)?;
            let mut version: Version = serde_json::from_slice(&bytes)?;
            version.seq = next as u64 + 1;
            page.push(version);
            offset = next_offset;
            next += 1;
            budget = budget.saturating_sub(size);
            if budget == 0 {
                break;
            }
        }
        // do not retain spare capacity for typed records outside the budget.
        page.shrink_to_fit();
        (self.offset, self.next) = (offset, next);
        Ok(page)
    }
}

fn replay_record_bytes(version: &Version) -> usize {
    fn source_bytes(source: &FactSource) -> usize {
        source.session.len()
            + source.turn.len()
            + source.call.len()
            + source.client.len()
            + source.routine.len()
            + source.machine.len()
    }
    let fact = &version.fact;
    size_of::<Version>()
        + fact.id.len()
        + fact.level.len()
        + fact.scope.len()
        + fact.text.len()
        + fact
            .tags
            .iter()
            .map(|tag| size_of::<String>() + tag.len())
            .sum::<usize>()
        + source_bytes(&fact.source)
        + version.change.len()
        + source_bytes(&version.by)
        + version.reason.len()
}

impl Drop for Watcher {
    fn drop(&mut self) {
        if let Some(owner) = self.owner.upgrade()
            && let Ok(mut owner) = owner.lock()
        {
            owner.remove(&self.id);
        }
    }
}
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Digest {
    pub count: usize,
    pub sum: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tidy {
    pub reason: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub merged: Vec<String>,
}

impl Store {
    /// The local machine identity used for fact provenance.
    pub fn machine(&self) -> &str {
        &self.machine
    }

    /// The replay epoch generated when this store was opened.
    pub fn epoch(&self) -> &str {
        &self.epoch
    }

    pub fn open(directory: impl AsRef<Path>, machine: impl Into<String>) -> Result<Self> {
        fs::private_dir(directory.as_ref())?;
        fs::private_dir(&directory.as_ref().join("projects"))?;
        let writer = fs::open_file(
            &directory.as_ref().join(".lock"),
            fs::OpenMode::ReadWriteCreate,
        )?;
        writer
            .try_lock()
            .map_err(|_| invalid("memory store already has a writer"))?;
        let store = Self {
            directory: directory.as_ref().to_path_buf(),
            machine: machine.into(),
            epoch: random_id(12)?,
            inner: Arc::new(Mutex::new(Inner::new(ReplayLog::open(directory.as_ref())?))),
            session_writes: AtomicU64::new(0),
            writer,
        };
        let mut paths = vec![store.directory.join("machine.jsonl")];
        let mut projects = std::fs::read_dir(store.directory.join("projects"))?
            .map(|entry| entry.map(|entry| entry.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        projects.sort();
        paths.extend(projects.into_iter().filter(|path| {
            path.extension()
                .is_some_and(|extension| extension == "jsonl")
        }));
        {
            let mut inner = store.lock()?;
            for path in paths {
                for line in read_lines(&path, consolidate::MAX_BATCH_LINE)? {
                    let versions = store.replay_consolidation(&path, &line);
                    for mut version in versions {
                        version.seq = 0;
                        if valid_id(&version.fact.id)
                            && !version.fact.level.is_empty()
                            && !inner.known.contains(&version_key(&version))
                        {
                            inner.replay.stage([&version])?;
                            inner.index(version);
                        }
                    }
                }
            }
            for line in read_lines(&store.directory.join("proposals.jsonl"), MAX_LINE)? {
                if let Ok(proposal) = serde_json::from_slice::<Proposal>(&line)
                    && valid_id(&proposal.id)
                {
                    if let Some(old) = inner.proposals.iter_mut().find(|old| old.id == proposal.id)
                    {
                        *old = proposal;
                    } else {
                        inner.proposals.push(proposal);
                    }
                }
            }
        }
        Ok(store)
    }
    fn lock(&self) -> Result<MutexGuard<'_, Inner>> {
        self.inner
            .lock()
            .map_err(|_| invalid("memory store owner failed; reopen the store"))
    }
    pub fn seq(&self) -> Result<u64> {
        Ok(self.lock()?.versions().len() as u64)
    }
    pub fn get(&self, id: &str) -> Result<Option<Fact>> {
        let inner = self.lock()?;
        Ok(inner
            .latest
            .get(id)
            .map(|index| inner.versions()[*index].fact.clone()))
    }
    pub fn facts(&self, level: &str, scope: &str, all: bool) -> Result<Vec<Fact>> {
        Ok(self.lock()?.facts(level, scope, all))
    }
    pub fn history(&self, id: &str) -> Result<Vec<Version>> {
        let mut versions = self
            .lock()?
            .versions()
            .iter()
            .filter(|version| version.fact.id == id)
            .cloned()
            .collect::<Vec<_>>();
        versions.sort_by_key(|version| version.fact.updated);
        Ok(versions)
    }
    pub fn search(&self, level: &str, scope: &str, query: &str, limit: usize) -> Result<Vec<Fact>> {
        search(&self.facts(level, scope, false)?, query, limit)
    }
    pub fn watch(&self, after: u64) -> Result<Watcher> {
        let mut inner = self.lock()?;
        let (sender, receiver) = flume::bounded(256);
        let cutoff = inner.versions().len();
        let next = usize::try_from(after).unwrap_or(usize::MAX).min(cutoff);
        let replay = (next < cutoff).then(|| Replay {
            file: Arc::clone(&inner.replay.file),
            offset: inner.replay.starts[next],
            end: inner
                .replay
                .starts
                .get(cutoff)
                .copied()
                .unwrap_or(inner.replay.end),
            next,
            cutoff,
        });
        inner.next_watcher = inner
            .next_watcher
            .checked_add(1)
            .ok_or_else(|| invalid("memory watcher identities exhausted"))?;
        let id = inner.next_watcher;
        inner
            .watchers
            .lock()
            .expect("live watcher registry")
            .insert(id, sender);
        Ok(Watcher {
            receiver,
            replay,
            id,
            owner: Arc::downgrade(&inner.watchers),
        })
    }
    pub fn add(&self, mut draft: Draft, mut by: FactSource, force: bool) -> Result<Version> {
        if draft.level == "machine" {
            draft.scope.clear();
        }
        let mut inner = self.lock()?;
        by.machine.clone_from(&self.machine);
        let mut version = new_fact(draft, by, inner.tick())?;
        self.path(&version.fact)?;
        let facts = inner.facts(&version.fact.level, &version.fact.scope, false);
        if facts.len() >= MAX_FACTS {
            return Err(invalid(
                "this scope holds 200 facts; forget or merge some first",
            ));
        }
        if !force {
            reject_similar(&facts, &version.fact.text, "")?;
        }
        while inner.latest.contains_key(&version.fact.id) {
            version.fact.id = new_id()?;
        }
        self.write(&mut inner, version)
    }
    pub fn change(&self, id: &str, mut edit: Edit, mut by: FactSource) -> Result<Vec<Version>> {
        let mut inner = self.lock()?;
        by.machine.clone_from(&self.machine);
        let old = inner.current(id)?;
        if edit.level == "machine" {
            edit.scope.clear();
        }
        if edit.level == "project" && edit.scope.is_empty() {
            return Err(invalid(
                "a project fact needs its project's key as its scope",
            ));
        }
        let version = apply(&old, edit, by, inner.tick())?;
        if version.fact.text != old.text && !version.fact.forgotten {
            reject_similar(
                &inner.facts(&version.fact.level, &version.fact.scope, false),
                &version.fact.text,
                id,
            )?;
        }
        self.place(&mut inner, &old, version)
    }
    pub fn revert(&self, id: &str, updated: Time, mut by: FactSource) -> Result<Vec<Version>> {
        let mut inner = self.lock()?;
        by.machine.clone_from(&self.machine);
        let current = inner.current(id)?;
        let old = inner
            .versions()
            .iter()
            .find(|version| version.fact.id == id && version.fact.updated == Some(updated))
            .ok_or_else(|| Error::NotFound("fact has no version at that time".into()))?
            .fact
            .clone();
        let mut next = old;
        next.created = current.created;
        next.source = current.source.clone();
        next.updated = Some(inner.tick());
        self.place(
            &mut inner,
            &current,
            Version {
                fact: next,
                change: "revert".into(),
                by,
                reason: String::new(),
                seq: 0,
            },
        )
    }
    pub fn put(&self, version: Version) -> Result<Version> {
        self.path(&version.fact)?;
        if !valid_id(&version.fact.id) {
            return Err(invalid("invalid memory fact id"));
        }
        check_text(&version.fact.text)?;
        normalize_tags(&version.fact.tags)?;
        let mut inner = self.lock()?;
        if let Some(index) = inner.latest.get(&version.fact.id) {
            let versions = inner.versions();
            if !newer(&version, &versions[*index]) {
                return Ok(versions[*index].clone());
            }
        }
        self.write(&mut inner, version)
    }
    fn place(&self, inner: &mut Inner, old: &Fact, mut next: Version) -> Result<Vec<Version>> {
        if old.level == next.fact.level && old.scope == next.fact.scope {
            if old.forgotten
                && !next.fact.forgotten
                && inner.facts(&next.fact.level, &next.fact.scope, false).len() >= MAX_FACTS
            {
                return Err(invalid(
                    "that scope holds 200 facts; forget or merge some first",
                ));
            }
            return Ok(vec![self.write(inner, next)?]);
        }
        if next.fact.level != "session" {
            self.path(&next.fact)?;
            if inner.facts(&next.fact.level, &next.fact.scope, false).len() >= MAX_FACTS {
                return Err(invalid(
                    "that scope holds 200 facts; forget or merge some first",
                ));
            }
        }
        let mut tomb = next.clone();
        tomb.fact.level.clone_from(&old.level);
        tomb.fact.scope.clone_from(&old.scope);
        tomb.fact.forgotten = true;
        let mut written = vec![self.write(inner, tomb)?];
        if next.fact.level != "session" {
            next.fact.updated = Some(inner.tick());
            written.push(self.write(inner, next)?);
        }
        Ok(written)
    }
    fn path(&self, fact: &Fact) -> Result<PathBuf> {
        match fact.level.as_str() {
            "machine" => Ok(self.directory.join("machine.jsonl")),
            "project" if !fact.scope.is_empty() => Ok(self.directory.join("projects").join(
                format!("{}.jsonl", hex(&Sha256::digest(fact.scope.as_bytes())[..8])),
            )),
            _ => Err(invalid(
                "the store holds machine and project facts, not session facts",
            )),
        }
    }
    fn write(&self, inner: &mut Inner, mut version: Version) -> Result<Version> {
        if inner.failed {
            return Err(invalid(
                "memory persistence failed; reopen the store before writing again",
            ));
        }
        version.seq = 0;
        let mut bytes = serde_json::to_vec(&version)?;
        bytes.push(b'\n');
        if bytes.len() > MAX_LINE {
            return Err(invalid("memory version exceeds 64 KiB"));
        }
        let path = self.path(&version.fact)?;
        inner.replay.stage([&version])?;
        if let Err(error) = fs::append(&path, &bytes) {
            inner.failed = true;
            return Err(error);
        }
        Ok(inner.index(version))
    }
    pub fn project_versions(&self, key: &str) -> Result<Vec<Version>> {
        Ok(self
            .lock()?
            .versions()
            .iter()
            .filter(|version| version.fact.level == "project" && version.fact.scope == key)
            .cloned()
            .map(|mut version| {
                version.seq = 0;
                version
            })
            .collect())
    }
    pub fn merge(&self, versions: Vec<Version>) -> Result<usize> {
        let mut inner = self.lock()?;
        let mut merged = 0;
        for mut version in versions {
            if version.fact.level != "project"
                || version.fact.scope.is_empty()
                || !valid_id(&version.fact.id)
                || version.fact.updated.is_none()
                || check_text(&version.fact.text).is_err()
                || normalize_tags(&version.fact.tags).is_err()
                || version.reason.chars().count() > 300
                || secret(&version.reason).is_some()
                || inner.known.contains(&version_key(&version))
            {
                continue;
            }
            version.seq = 0;
            self.write(&mut inner, version)?;
            merged += 1;
        }
        Ok(merged)
    }
    pub fn digests(&self) -> Result<BTreeMap<String, Digest>> {
        let mut inner = self.lock()?;
        let Inner {
            versions,
            digests: (summed, digests),
            ..
        } = &mut *inner;
        for version in &versions[*summed..] {
            if version.fact.level == "project" {
                // look up first so a cold read allocates once per project.
                let (sum, digest) = match digests.get_mut(&version.fact.scope) {
                    Some(entry) => entry,
                    None => digests.entry(version.fact.scope.clone()).or_default(),
                };
                for (sum, byte) in sum.iter_mut().zip(Sha256::digest(version_key(version))) {
                    *sum ^= byte;
                }
                digest.count += 1;
                // re-encode only the projects this fold touched.
                digest.sum.clear();
            }
        }
        *summed = versions.len();
        Ok(digests
            .iter_mut()
            .map(|(key, (sum, digest))| {
                if digest.sum.is_empty() {
                    digest.sum = hex(sum);
                }
                (key.clone(), digest.clone())
            })
            .collect())
    }
    pub fn steward(&self, key: &str) -> Result<String> {
        Ok(self
            .lock()?
            .versions()
            .iter()
            .filter(|version| {
                version.fact.level == "project"
                    && version.fact.scope == key
                    && !version.by.machine.is_empty()
            })
            .map(|version| &version.by.machine)
            .min()
            .cloned()
            .unwrap_or_default())
    }
    pub fn tidied(&self, ids: &[String]) -> Result<BTreeMap<String, Tidy>> {
        let inner = self.lock()?;
        let versions = inner.versions();
        let mut output = BTreeMap::new();
        for id in ids {
            if let Some(index) = inner.latest.get(id) {
                let version = &versions[*index];
                if !version.by.routine.is_empty() && !version.fact.forgotten {
                    output.insert(
                        id.clone(),
                        Tidy {
                            reason: if version.reason.is_empty() {
                                version.change.clone()
                            } else {
                                version.reason.clone()
                            },
                            merged: Vec::new(),
                        },
                    );
                }
            }
        }
        for index in inner.latest.values() {
            let version = &versions[*index];
            if version.fact.forgotten
                && !version.by.routine.is_empty()
                && let Some(target) = version.reason.strip_prefix("merged into ")
                && let Some(tidy) = output.get_mut(target)
            {
                tidy.merged.push(version.fact.id.clone());
            }
        }
        Ok(output)
    }
    pub fn replaced(&self, ids: &[String]) -> Result<BTreeMap<String, String>> {
        let inner = self.lock()?;
        let versions = inner.versions();
        let mut output = BTreeMap::new();
        for id in ids {
            if let Some(index) = inner.latest.get(id) {
                let version = &versions[*index];
                if version.fact.forgotten
                    && !version.by.routine.is_empty()
                    && let Some(target) = version.reason.strip_prefix("merged into ")
                {
                    output.insert(id.clone(), target.into());
                }
            }
        }
        Ok(output)
    }
}

impl Inner {
    fn new(replay: ReplayLog) -> Self {
        Self {
            versions: Vec::new(),
            replay,
            latest: HashMap::new(),
            known: HashSet::new(),
            clock: None,
            watchers: Arc::default(),
            next_watcher: 0,
            proposals: Vec::new(),
            proposed: 0,
            digests: (0, BTreeMap::new()),
            failed: false,
        }
    }

    fn versions(&self) -> &[Version] {
        &self.versions
    }

    fn tick(&mut self) -> Time {
        let now = Utc::now().fixed_offset();
        let time = self.clock.map_or(now, |clock| after(clock, now));
        self.clock = Some(time);
        time
    }
    fn index(&mut self, mut version: Version) -> Version {
        version.seq = self.versions.len() as u64 + 1;
        self.proposed += 1;
        self.known.insert(version_key(&version));
        if self
            .latest
            .get(&version.fact.id)
            .is_none_or(|index| newer(&version, &self.versions[*index]))
        {
            self.latest
                .insert(version.fact.id.clone(), self.versions.len());
        }
        if version.fact.updated > self.clock {
            self.clock = version.fact.updated;
        }
        self.versions.push(version.clone());
        self.watchers
            .lock()
            .expect("live watcher registry")
            .retain(|_, sender| match sender.try_send(version.clone()) {
                Ok(()) => true,
                Err(TrySendError::Full(_) | TrySendError::Disconnected(_)) => false,
            });
        version
    }
    fn facts(&self, level: &str, scope: &str, all: bool) -> Vec<Fact> {
        let versions = self.versions();
        let mut facts = self
            .latest
            .values()
            .map(|index| &versions[*index].fact)
            .filter(|fact| {
                fact.level == level
                    && (level == "machine" || fact.scope == scope)
                    && (all || !fact.forgotten)
            })
            .cloned()
            .collect::<Vec<_>>();
        facts.sort_by(|a, b| {
            b.pinned
                .cmp(&a.pinned)
                .then_with(|| b.updated.cmp(&a.updated))
                .then_with(|| a.id.cmp(&b.id))
        });
        facts
    }
    fn current(&self, id: &str) -> Result<Fact> {
        let versions = self.versions();
        let version = self
            .latest
            .get(id)
            .map(|index| &versions[*index])
            .ok_or_else(|| Error::NotFound("no such fact".into()))?;
        if version.fact.forgotten && version.change == "move" {
            return Err(invalid("the fact moved to a session; change it there"));
        }
        Ok(version.fact.clone())
    }
}
fn newer(a: &Version, b: &Version) -> bool {
    a.fact
        .updated
        .cmp(&b.fact.updated)
        .then_with(|| a.by.machine.cmp(&b.by.machine))
        .then_with(|| a.change.cmp(&b.change))
        .is_gt()
}
fn version_key(version: &Version) -> String {
    let time = version.fact.updated.map_or_else(String::new, |time| {
        let text = time
            .with_timezone(&Utc)
            .format("%Y-%m-%dT%H:%M:%S%.9f")
            .to_string();
        format!("{}Z", text.trim_end_matches('0').trim_end_matches('.'))
    });
    format!(
        "{}|{}|{}|{}",
        version.fact.id, time, version.by.machine, version.change
    )
}
fn reject_similar(facts: &[Fact], text: &str, skip: &str) -> Result<()> {
    if let Some(fact) = facts
        .iter()
        .find(|fact| fact.id != skip && !fact.forgotten && similar(&fact.text, text))
    {
        return Err(Error::Conflict(format!(
            "a similar {} fact exists, {}: {:?}; update it instead, or reword this one if it says something different",
            fact.level, fact.id, fact.text
        )));
    }
    Ok(())
}
fn read_lines(path: &Path, limit: usize) -> Result<Vec<Vec<u8>>> {
    let mut file = match fs::open_file(path, fs::OpenMode::ReadWriteExisting) {
        Ok(file) => file,
        Err(Error::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Vec::new());
        }
        Err(error) => return Err(error),
    };
    let mut lines = Vec::new();
    let mut buffer = [0; 8192];
    let mut pending = Vec::new();
    let mut offset = 0u64;
    let mut boundary = 0;
    let mut oversized = false;
    loop {
        let count = file.read(&mut buffer)?;
        if count == 0 {
            break;
        }
        for byte in &buffer[..count] {
            offset += 1;
            if *byte == b'\n' {
                boundary = offset;
                if !oversized {
                    lines.push(std::mem::take(&mut pending));
                }
                pending.clear();
                oversized = false;
            } else if !oversized {
                pending.push(*byte);
                if pending.len() > limit {
                    pending.clear();
                    oversized = true;
                }
            }
        }
    }
    if offset > boundary {
        file.set_len(boundary)?;
        file.seek(SeekFrom::Start(boundary))?;
        file.sync_all()?;
    }
    Ok(lines)
}

#[cfg(test)]
mod watcher_tests {
    use super::*;

    fn seed(inner: &mut Inner, version: Version) -> Version {
        inner.replay.stage([&version]).unwrap();
        inner.index(version)
    }
    #[test]
    fn replay_pages_bound_count_and_bytes_and_stop_at_the_cutoff() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path().join("memory"), "test").unwrap();
        {
            let mut inner = store.lock().unwrap();
            for _ in 0..REPLAY_PAGE_RECORDS {
                seed(&mut inner, Version::default());
            }
            // each of these fits alone, but not together. the last one
            // exceeds the budget and must still advance the cursor.
            for size in [
                REPLAY_PAGE_BYTES / 2,
                REPLAY_PAGE_BYTES / 2,
                REPLAY_PAGE_BYTES,
            ] {
                seed(
                    &mut inner,
                    Version {
                        reason: "x".repeat(size),
                        ..Version::default()
                    },
                );
            }
        }
        let mut watcher = store.watch(0).unwrap();
        let first = watcher.next_replay_page().unwrap();
        assert_eq!(first.len(), REPLAY_PAGE_RECORDS);
        assert_eq!(first.last().unwrap().seq, REPLAY_PAGE_RECORDS as u64);
        assert!(first.iter().map(replay_record_bytes).sum::<usize>() <= REPLAY_PAGE_BYTES);

        let live = seed(&mut store.lock().unwrap(), Version::default());
        for offset in 1..=3 {
            let page = watcher.next_replay_page().unwrap();
            assert_eq!(page.len(), 1);
            assert_eq!(page[0].seq, REPLAY_PAGE_RECORDS as u64 + offset);
        }
        assert_eq!(watcher.next_replay_page().unwrap(), []);
        assert_eq!(watcher.receiver.try_recv().unwrap(), live);
        assert!(!store.watch(u64::MAX).unwrap().has_replay());
    }

    #[test]
    fn replay_reads_committed_records_while_writer_holds_its_lock() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path().join("memory"), "test").unwrap();
        for _ in 0..=REPLAY_PAGE_RECORDS {
            seed(&mut store.lock().unwrap(), Version::default());
        }
        let mut watcher = store.watch(0).unwrap();
        assert_eq!(
            watcher.next_replay_page().unwrap().len(),
            REPLAY_PAGE_RECORDS
        );

        // hold the same lock that a journal write holds through fsync.
        std::thread::scope(|scope| {
            let writer = store.lock().unwrap();
            let (done, page) = std::sync::mpsc::channel();
            scope.spawn(move || done.send(watcher.next_replay_page()).unwrap());
            let result = page.recv_timeout(std::time::Duration::from_millis(250));
            drop(writer);
            let page = result
                .expect("committed replay must not wait for the writer")
                .unwrap();
            assert_eq!(page.len(), 1);
            assert_eq!(page[0].seq, REPLAY_PAGE_RECORDS as u64 + 1);
        });
    }

    #[test]
    fn idle_disconnects_release_channels_without_waiting_for_a_write() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path().join("memory"), "test").unwrap();
        for _ in 0..512 {
            let watcher = store.watch(0).unwrap();
            // unregister even while the writer holds its transaction lock.
            std::thread::scope(|scope| {
                let writer = store.lock().unwrap();
                assert_eq!(writer.watchers.lock().unwrap().len(), 1);
                let (done, dropped) = std::sync::mpsc::channel();
                scope.spawn(move || {
                    drop(watcher);
                    done.send(()).unwrap();
                });
                let result = dropped.recv_timeout(std::time::Duration::from_secs(1));
                drop(writer);
                result.expect("unregister must not wait for the writer");
            });
            assert_eq!(store.lock().unwrap().watchers.lock().unwrap().len(), 0);
        }
    }
    #[test]
    fn a_failed_replay_page_does_not_advance_the_cursor() {
        let directory = tempfile::tempdir().unwrap();
        let store = Store::open(directory.path().join("memory"), "test").unwrap();
        let (file, offset) = {
            let mut inner = store.lock().unwrap();
            seed(&mut inner, Version::default());
            seed(&mut inner, Version::default());
            (Arc::clone(&inner.replay.file), inner.replay.starts[1] + 8)
        };
        let mut watcher = store.watch(0).unwrap();
        let mut original = [0];
        file.read_exact_at(&mut original, offset).unwrap();
        file.write_all_at(b"!", offset).unwrap();
        assert!(watcher.next_replay_page().is_err());
        file.write_all_at(&original, offset).unwrap();
        let page = watcher.next_replay_page().unwrap();
        assert_eq!(
            page.iter().map(|record| record.seq).collect::<Vec<_>>(),
            [1, 2]
        );
    }

    #[test]
    fn watcher_does_not_keep_store_writer_alive() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("memory");
        let store = Store::open(&path, "test").unwrap();
        let committed = store
            .add(
                Draft {
                    level: "machine".into(),
                    text: "Replay outlives the writer".into(),
                    ..Draft::default()
                },
                FactSource::default(),
                false,
            )
            .unwrap();
        let mut watcher = store.watch(0).unwrap();
        drop(store);
        assert_eq!(
            watcher.receiver.try_recv(),
            Err(flume::TryRecvError::Disconnected)
        );
        let _next = Store::open(&path, "test").unwrap();
        assert!(watcher.has_replay());
        assert_eq!(watcher.next_replay_page().unwrap(), [committed]);
        assert!(!watcher.has_replay());
    }
}
