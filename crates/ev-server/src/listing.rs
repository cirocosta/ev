//! Derived audit decoration; session journals remain the source of session state.
mod page;
pub(crate) use page::{PageQuery, page};

use crate::notifications::decisions;
use crate::{App, error::ServerError};
use axum::body::Bytes;
use ev_protocol::{Goal, Time};
use ev_store::routine::RunResult;
use serde::ser::SerializeMap as _;
use serde::{Deserialize as _, Serialize};
use serde_json::{Value, json};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};
use std::hash::Hasher as _;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// How long one listing answers requests while its generations stand.
/// It bounds how long a change they miss, such as a journal another
/// process wrote, goes unlisted.
const MAX_AGE: Duration = Duration::from_secs(60);
/// How long after a turn ends its verdict shows as checking.
const CHECKING: chrono::Duration = chrono::Duration::minutes(10);

/// The last listing's body and tag, derived from the sessions and kept
/// while nothing it shows changed, so an unchanged poll costs no
/// session locks, encoding, or hashing; and each session's entry in it,
/// which the next listing reuses while the session's summary and
/// decoration stand, so a change costs the sessions it changed.
#[derive(Default)]
pub(crate) struct Cache {
    kept: Mutex<Kept>,
    gzip_slot: Arc<tokio::sync::Mutex<()>>,
    /// Admits one listing request to the blocking workers at a time. The
    /// others would only wait for `kept` there, so they queue here first,
    /// holding no worker that other routes need.
    pub(crate) turn: Arc<tokio::sync::Mutex<()>>,
    /// Only one page can sort or scan a detached listing at a time.
    pub(crate) page_turn: Arc<tokio::sync::Mutex<()>>,
    projection: Mutex<()>,
    #[cfg(test)]
    before_scan: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

#[cfg(test)]
impl Cache {
    pub(crate) fn set_time(&self, instant: Instant, wall_time: Time) {
        self.kept.lock().unwrap().clock = Some((instant, wall_time));
    }
}

#[derive(Default)]
struct Kept {
    listed: Option<Listed>,
    /// Keyed by the address of each summary the listed generation holds.
    /// Reuse needs no lookup of fields within the summary.
    /// By the address of the summary each was decorated from; a
    /// rebuild moves every entry, so the map hashes with foldhash.
    entries: HashMap<usize, Entry, foldhash::fast::RandomState>,
    /// When the sessions' origins are read again; `None` reads them now.
    origins_due: Option<Instant>,
    #[cfg(test)]
    clock: Option<(Instant, Time)>,
    #[cfg(test)]
    force_eager_body: bool,
}
impl Kept {
    fn body_builder(&self, key: Key) -> BodyBuilder {
        let previous = self.listed.as_ref().filter(|listed| listed.key == key);
        #[cfg(test)]
        let previous = previous.filter(|_| !self.force_eager_body);
        BodyBuilder::new(
            previous.map(|listed| listed.body.clone()),
            self.listed.as_ref().map_or(0, |listed| listed.body.len()),
        )
    }

    fn body_or_previous(&self, body: Option<Vec<u8>>) -> Bytes {
        body.map_or_else(
            || {
                self.listed
                    .as_ref()
                    .expect("a verified previous body")
                    .body
                    .clone()
            },
            Bytes::from,
        )
    }
}
/// A session's encoded entry and the decoration used to build it.
struct Entry {
    status: u8,
    top_level: bool,
    /// The directory whose origin it shows, and that origin.
    cwd: Option<String>,
    repo: Option<String>,
    decisions: bool,
    /// When a checking verdict in it lapses.
    lapses: Option<Instant>,
    bytes: Vec<u8>,
    hash: u64,
}
struct Listed {
    key: Key,
    until: Instant,
    body: Bytes,
    tag: String,
    gzip: crate::gzip::Memo,
    projection: Arc<Projection>,
}

impl Listed {
    // The tag is order-independent; keep offsets and sort keys only when
    // the encoded rows and the summaries that pin their cache keys match.
    fn matches(
        &self,
        generation: u64,
        rows: &[Row],
        summaries: &[Arc<Value>],
        body: Option<&[u8]>,
    ) -> bool {
        let cached = &self.projection;
        cached.generation == generation
            && cached.rows == rows
            && cached.summaries.len() == summaries.len()
            && cached
                .summaries
                .iter()
                .zip(summaries)
                .all(|(previous, current)| Arc::ptr_eq(previous, current))
            && body.is_none_or(|body| self.body.as_ref() == body)
    }
}

/// On expiry without a generation change, compare each row with the last
/// body and allocate only on the first byte difference. A changed generation
/// starts with a buffer: it must not scan a long prefix only to copy it.
struct BodyBuilder {
    previous: Option<Bytes>,
    prefix: usize,
    bytes: Vec<u8>,
}

impl BodyBuilder {
    fn new(previous: Option<Bytes>, capacity: usize) -> Self {
        let bytes = if previous.is_some() {
            Vec::new()
        } else {
            Vec::with_capacity(capacity)
        };
        Self {
            previous,
            prefix: 0,
            bytes,
        }
    }

    fn row(&mut self, index: usize, bytes: &[u8]) {
        if self.previous.is_none() {
            if index != 0 {
                self.bytes.push(b',');
            }
            self.bytes.extend_from_slice(bytes);
        } else {
            if index != 0 {
                self.append(b",");
            }
            self.append(bytes);
        }
    }

    fn append(&mut self, bytes: &[u8]) {
        if let Some(previous) = &self.previous {
            if previous[self.prefix..].starts_with(bytes) {
                self.prefix += bytes.len();
                return;
            }
            self.bytes
                .reserve(previous.len().max(self.prefix + bytes.len()));
            self.bytes.extend_from_slice(&previous[..self.prefix]);
            self.previous = None;
        }
        self.bytes.extend_from_slice(bytes);
    }

    /// None means the complete previous body was verified byte for byte.
    fn finish(mut self) -> Option<Vec<u8>> {
        if let Some(previous) = self.previous {
            if self.prefix == previous.len() {
                return None;
            }
            self.bytes.extend_from_slice(&previous[..self.prefix]);
        }
        #[cfg(test)]
        BODY_MATERIALIZED.set(BODY_MATERIALIZED.get() + self.bytes.len());
        Some(self.bytes)
    }
}

struct Projection {
    generation: u64,
    page_order: OnceLock<Option<Vec<page::Span>>>,
    // the ordered summaries used to form these spans also pin the entry cache's address keys.
    summaries: Vec<Arc<Value>>,
    rows: Vec<Row>,
    completed: Mutex<Completed>,
}

const MAX_PROJECTED_BYTES: usize = 64 << 10;

#[derive(Default)]
struct Completed {
    replies: VecDeque<(Hint, Bytes, String)>,
    // one completed size rejection, separate from the small-body budget.
    too_large: Option<Hint>,
}

impl Completed {
    fn get(&self, hint: Hint) -> Option<(Bytes, String)> {
        self.replies
            .iter()
            .find_map(|(key, body, tag)| (*key == hint).then(|| (body.clone(), tag.clone())))
    }

    fn insert(&mut self, hint: Hint, body: Bytes, tag: String) {
        // A competing scan may have published this hint after our cache miss.
        if self.replies.iter().any(|(key, ..)| *key == hint) {
            return;
        }
        let mut total = body.len() + self.replies.iter().map(|(_, b, _)| b.len()).sum::<usize>();
        while self.replies.len() >= 3 || total > MAX_PROJECTED_BYTES {
            let (_, oldest, _) = self
                .replies
                .pop_front()
                .expect("a projected reply fits alone");
            total -= oldest.len();
        }
        self.replies.push_back((hint, body, tag));
    }
}
/// What a listing shows besides the time: changes move one of these.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Key {
    sessions: u64,
    /// How many jev results were written: the only routine rows show.
    results: u64,
    decisions: bool,
}

/// The listing's JSON body, its strong tag, and the memo that keeps the
/// body's compression for the network callers that share it.
pub(crate) fn listing(app: &App) -> Result<(Bytes, String, crate::gzip::Memo), ServerError> {
    let kept = current(app)?;
    let listed = kept.listed.as_ref().expect("a current listing");
    Ok((listed.body.clone(), listed.tag.clone(), listed.gzip.clone()))
}
/// Hints can narrow a response, but an unsupported value must not hide rows.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Hint {
    statuses: u8,
    top_level: bool,
    last: Option<usize>,
}
impl Hint {
    pub(crate) fn parse(
        status: Option<&str>,
        top_level: Option<&str>,
        last: Option<&str>,
    ) -> Option<Self> {
        let (statuses, top_level) = parse_filters(status, top_level)?;
        let last = match last {
            None => None,
            Some(value) => {
                if !value.bytes().all(|byte| byte.is_ascii_digit()) {
                    return None;
                }
                let count = value.parse().ok()?;
                if !(1..=ev_protocol::MAX_SESSION_LIST_LAST).contains(&count) {
                    return None;
                }
                Some(count)
            }
        };
        (top_level || statuses != 0 || last.is_some()).then_some(Self {
            statuses,
            top_level,
            last,
        })
    }

    fn matches(self, row: Row) -> bool {
        (!self.top_level || row.top_level)
            && (self.statuses == 0 || self.statuses & row.status != 0)
    }
}

fn parse_filters(status: Option<&str>, top_level: Option<&str>) -> Option<(u8, bool)> {
    let top_level = match top_level {
        Some("true") => true,
        None | Some("false") => false,
        _ => return None,
    };
    let mut statuses = 0;
    if let Some(status) = status {
        for status in status.split(',') {
            let bit = status_bit(status);
            if bit == 0 {
                return None;
            }
            statuses |= bit;
        }
    }
    Some((statuses, top_level))
}

fn status_bit(status: &str) -> u8 {
    match status {
        "idle" => 1 << 0,
        "running" => 1 << 1,
        "approval" => 1 << 2,
        "question" => 1 << 3,
        "closed" => 1 << 4,
        "provisioning" => 1 << 5,
        _ => 0,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Row {
    // zero means this row cannot be represented in the compact index.
    len: u32,
    status: u8,
    top_level: bool,
}

pub(crate) fn filtered(
    app: &App,
    hint: Hint,
    turn: tokio::sync::OwnedMutexGuard<()>,
) -> Result<(Bytes, String, Option<crate::gzip::Memo>), ServerError> {
    let kept = current(app)?;
    let listed = kept.listed.as_ref().expect("a current listing");
    let too_large = {
        let completed = listed.projection.completed.lock().unwrap();
        if let Some((body, tag)) = completed.get(hint) {
            return Ok((body, tag, None));
        }
        completed.too_large == Some(hint)
    };
    let (body, tag, gzip) = (listed.body.clone(), listed.tag.clone(), listed.gzip.clone());
    if too_large {
        return Ok((body, tag, Some(gzip)));
    }
    // a burst of scans must not take the workers that full requests need.
    let Ok(_scan) = app.listing.projection.try_lock() else {
        return Ok((body, tag, Some(gzip)));
    };
    let projection = listed.projection.clone();
    // the scan needs only this generation, not admission to the catalogue.
    drop(kept);
    drop(turn);

    #[cfg(test)]
    {
        let hook = app.listing.before_scan.lock().unwrap().take();
        if let Some(hook) = hook {
            hook();
        }
    }

    let projected = match project(&body, &projection.rows, &projection.summaries, hint) {
        Ok(projected) => projected,
        Err(Rejected::TooLarge) => {
            projection.completed.lock().unwrap().too_large = Some(hint);
            return Ok((body, tag, Some(gzip)));
        }
        Err(Rejected::Unrepresentable) => return Ok((body, tag, Some(gzip))),
    };
    let mut hash = std::hash::DefaultHasher::new();
    hash.write(&projected);
    let body = Bytes::from(projected.into_boxed_slice());
    let tag = format!("\"filter-{:016x}\"", hash.finish());
    // a late scan can only publish to the snapshot it read.
    projection
        .completed
        .lock()
        .unwrap()
        .insert(hint, body.clone(), tag.clone());
    Ok((body, tag, None))
}

#[derive(Debug, PartialEq, Eq)]
enum Rejected {
    TooLarge,
    Unrepresentable,
}

fn project(
    body: &[u8],
    rows: &[Row],
    summaries: &[Arc<Value>],
    hint: Hint,
) -> Result<Vec<u8>, Rejected> {
    debug_assert_eq!(rows.len(), summaries.len());
    let limit = MAX_PROJECTED_BYTES.min(body.len() / 2);
    if limit < 3 {
        return Err(Rejected::TooLarge);
    }
    let mut projected = vec![b'['];
    let mut append = |bytes: &[u8]| {
        let comma = projected.len() > 1;
        if projected.len() + bytes.len() + usize::from(comma) + 2 > limit {
            return Err(Rejected::TooLarge);
        }
        if comma {
            projected.push(b',');
        }
        projected.extend_from_slice(bytes);
        Ok(())
    };
    let mut newest = BinaryHeap::new();
    let mut end = 0;
    for (index, row) in rows.iter().enumerate() {
        if row.len == 0 {
            return Err(Rejected::Unrepresentable);
        }
        let start = end + 1;
        end = start + row.len as usize;
        if !hint.matches(*row) {
            continue;
        }
        let bytes = &body[start..end];
        if let Some(n) = hint.last {
            let summary = &summaries[index];
            let id = summary["id"]
                .as_str()
                .filter(|id| !id.is_empty())
                .ok_or(Rejected::Unrepresentable)?;
            let updated = summary["updated"]
                .as_str()
                .and_then(|time| time.parse::<Time>().ok())
                .ok_or(Rejected::Unrepresentable)?;
            // the worst retained rank is at the top; timestamps on the wire can have different offsets.
            let candidate = (Reverse(updated), id, start, end);
            if newest.len() < n {
                newest.push(candidate);
            } else if let Some(mut worst) = newest.peek_mut()
                && candidate < *worst
            {
                *worst = candidate;
            }
        } else {
            append(bytes)?;
        }
    }
    // copy the winning decorated rows in their original listing order.
    let mut winners = newest.into_vec();
    winners.sort_unstable_by_key(|row| row.2);
    for (_, _, start, end) in winners {
        append(&body[start..end])?;
    }
    projected.extend_from_slice(b"]\n");
    Ok(projected)
}

/// Session `id`'s entry as the listing shows it, and a strong tag of its
/// bytes. It describes that session alone, so reading one costs the same
/// however many sessions there are, and the listing is left as it stands.
/// The inner `Err` names the session's directory when another request is
/// reading it for the first time, for the caller to wait on.
pub(crate) fn row(app: &App, id: &str) -> Result<Result<(Bytes, String), String>, ServerError> {
    let info = app.sessions.listed(id)?;
    let decisions = decisions(app);
    if let Some(cwd) = app.repositories.refresh_row(&info) {
        return Ok(Err(cwd));
    }
    let repo = app.repositories.origins().of(&info).map(str::to_owned);
    let now = chrono::Utc::now().fixed_offset();
    let entry = decorate(app, &info, repo, decisions, now, Instant::now())?;
    let tag = format!("\"{:016x}\"", entry.hash);
    Ok(Ok((Bytes::from(entry.bytes), tag)))
}
/// What the listing keeps, brought up to date.
fn current(app: &App) -> Result<std::sync::MutexGuard<'_, Kept>, ServerError> {
    let decisions = decisions(app);
    // read before listing: a change after this moves the key again.
    let sessions = app.sessions.listing_generation();
    // one listing at a time; the others wait for it and reuse it.
    let mut kept = app
        .listing
        .kept
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // also read before listing, with the sessions whose results changed
    // since the kept listing.
    let (results, changed) = app
        .results
        .changes("jev", kept.listed.as_ref().map(|listed| listed.key.results))
        .map_err(|e| ServerError::internal(e.to_string()))?;
    let key = Key {
        sessions,
        results,
        decisions,
    };
    let now = Instant::now;
    #[cfg(test)]
    let now = || kept.clock.map_or_else(now, |(at, _)| at);
    if kept
        .listed
        .as_ref()
        .is_some_and(|listed| listed.key == key && now() < listed.until)
    {
        return Ok(kept);
    }
    rebuild(app, &mut kept, key, changed.as_ref())?;
    Ok(kept)
}
/// List afresh as of `key`, reusing the entries of sessions whose jev
/// result is not `changed`; with `None`, any may have.
fn rebuild(
    app: &App,
    kept: &mut Kept,
    key: Key,
    changed: Option<&HashSet<String>>,
) -> Result<(), ServerError> {
    let decisions = key.decisions;
    let started = Instant::now();
    let now = chrono::Utc::now().fixed_offset();
    #[cfg(test)]
    let (started, now) = kept.clock.unwrap_or((started, now));
    let infos = app.sessions.list_shared()?;
    // origins change rarely, and asking for them visits every session: a
    // rebuild asks only once one is due, or a directory has none yet.
    let refresh = |kept: &mut Kept| {
        let due = app.repositories.refresh(infos.iter().map(|info| &**info));
        kept.origins_due = Some(due.unwrap_or(started + MAX_AGE));
    };
    let mut refreshed = kept.origins_due.is_none_or(|due| started >= due);
    if refreshed {
        refresh(kept);
    }
    let mut until = started + MAX_AGE;
    let mut entries =
        HashMap::with_capacity_and_hasher(infos.len(), foldhash::fast::RandomState::default());
    let mut rows = Vec::with_capacity(infos.len());
    let mut body = kept.body_builder(key);
    body.append(b"[");
    // the tag sums the entries' hashes: kept up per entry, with no pass
    // over the whole body.
    let mut tag = 0u64;
    let mut origins = app.repositories.origins();
    for (index, info) in infos.iter().enumerate() {
        let address = Arc::as_ptr(info) as usize;
        let held = kept.entries.remove(&address);
        let cwd = match &held {
            Some(entry) => entry.cwd.as_deref(),
            None => crate::repositories::directory(info),
        };
        // a directory read too long ago, as one that left the listing and
        // came back, is read again before its origin is shown.
        let repo = match origins.at(cwd, started) {
            (_, true) if !refreshed => {
                drop(origins);
                refreshed = true;
                refresh(kept);
                origins = app.repositories.origins();
                origins.at(cwd, Instant::now()).0
            }
            (repo, _) => repo,
        };
        let reused = held.filter(|entry| {
            entry.repo.as_deref() == repo
                && changed.is_some_and(|changed| {
                    // the id is read only when some result changed.
                    changed.is_empty() || !changed.contains(info["id"].as_str().unwrap_or_default())
                })
                && entry.decisions == decisions
                && entry.lapses.is_none_or(|at| started < at)
        });
        let entry = match reused {
            Some(reused) => reused,
            None => decorate(app, info, repo.map(str::to_owned), decisions, now, started)?,
        };
        if let Some(at) = entry.lapses {
            until = until.min(at);
        }
        body.row(index, &entry.bytes);
        tag = tag.wrapping_add(entry.hash);
        rows.push(Row {
            len: u32::try_from(entry.bytes.len()).unwrap_or(0),
            status: entry.status,
            top_level: entry.top_level,
        });
        entries.insert(address, entry);
    }
    drop(origins);
    let until = until.min(kept.origins_due.unwrap_or(started));
    body.append(b"]\n");
    let body = body.finish();
    kept.entries = entries;
    if let Some(listed) = &mut kept.listed
        && listed.matches(tag, &rows, &infos, body.as_deref())
    {
        listed.key = key;
        listed.until = until;
        return Ok(());
    }
    let generation = tag;
    let tag = format!("\"{:x}-{tag:016x}\"", kept.entries.len());
    let body = kept.body_or_previous(body);
    kept.listed = Some(Listed {
        key,
        until,
        body,
        tag,
        gzip: crate::gzip::Memo::with_listing_gate(&app.listing.gzip_slot),
        projection: Arc::new(Projection {
            generation,
            page_order: OnceLock::new(),
            summaries: infos,
            rows,
            completed: Mutex::default(),
        }),
    });
    Ok(())
}

/// The entry of `info` as `sessions` decorates it, encoded.
fn decorate(
    app: &App,
    info: &Value,
    repo: Option<String>,
    decisions: bool,
    now: Time,
    started: Instant,
) -> Result<Entry, ServerError> {
    #[cfg(test)]
    DECORATED.set(DECORATED.get() + 1);
    let id = info["id"].as_str().unwrap_or_default();
    let result = app.results.get("jev", id).ok().flatten();
    let jev = verdict(info, result.as_ref(), decisions, now);
    let lapses = info["ended"]["time"]
        .as_str()
        .and_then(|time| Time::parse_from_rfc3339(time).ok())
        .and_then(|ended| (ended + CHECKING - now).to_std().ok())
        .map(|left| started + left);
    let origin = repo.as_deref().map(Value::from);
    let decorated = Decorated {
        info,
        jev: jev.as_ref(),
        repo: origin.as_ref(),
    };
    let bytes = serde_json::to_vec(&decorated).map_err(|e| ServerError::internal(e.to_string()))?;
    let mut hash = std::hash::DefaultHasher::new();
    hash.write(&bytes);
    Ok(Entry {
        status: status_bit(info["status"].as_str().unwrap_or_default()),
        top_level: info["parent"].is_null(),
        cwd: crate::repositories::directory(info).map(str::to_owned),
        repo,
        decisions,
        lapses,
        bytes,
        hash: hash.finish(),
    })
}
#[cfg(test)]
thread_local! {
    static BODY_MATERIALIZED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static DECORATED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
/// `info` with `jev` and `repo` set, encoded as setting them in a copy
/// of it would be, without the copy.
struct Decorated<'a> {
    info: &'a Value,
    jev: Option<&'a Value>,
    repo: Option<&'a Value>,
}
impl Serialize for Decorated<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let Some(object) = self.info.as_object() else {
            return self.info.serialize(serializer);
        };
        // a sorted `Value` object keeps its keys sorted; these are too.
        let mut set = [("jev", self.jev), ("repo", self.repo)]
            .into_iter()
            .filter_map(|(key, value)| Some((key, value?)))
            .peekable();
        let mut map = serializer.serialize_map(None)?;
        for (key, value) in object {
            let mut replaced = false;
            while let Some((name, given)) = set.next_if(|(name, _)| *name <= key.as_str()) {
                map.serialize_entry(name, given)?;
                replaced |= name == key;
            }
            if !replaced {
                map.serialize_entry(key, value)?;
            }
        }
        for (name, given) in set {
            map.serialize_entry(name, given)?;
        }
        map.end()
    }
}
/// The decorated summaries built afresh for comparison with `listing`.
#[cfg(test)]
pub(crate) fn sessions(app: &App, enabled: bool) -> Result<Vec<Value>, ServerError> {
    let now = app.listing.kept.lock().unwrap().clock.map_or_else(
        || chrono::Utc::now().fixed_offset(),
        |(_, wall_time)| wall_time,
    );
    let mut infos = app.sessions.list_fresh()?;
    app.repositories.decorate(&mut infos);
    for info in &mut infos {
        let id = info["id"].as_str().unwrap_or_default();
        let result = app.results.get("jev", id).ok().flatten();
        if let Some(verdict) = verdict(info, result.as_ref(), enabled, now) {
            info["jev"] = verdict;
        }
    }
    Ok(infos)
}
pub(crate) fn verdict(
    info: &Value,
    result: Option<&RunResult>,
    enabled: bool,
    now: Time,
) -> Option<Value> {
    let ended = info.get("ended")?;
    let turn = ended["turn"].as_str()?;
    let checking = || json!({"turn":turn,"ended":ended["time"],"verdict":"checking"});
    if let Some(goal) = info
        .get("goal")
        .and_then(|goal| Goal::deserialize(goal).ok())
    {
        if let Some(last) = goal.last().filter(|last| last.turn == turn) {
            return serde_json::to_value(last).ok();
        }
        if goal.status == "working" {
            return None;
        }
    }
    if info["status"] != "idle"
        || info["parent"].is_object()
        || ended["status"] != "done"
        || ended["goal"].is_string()
    {
        return None;
    }
    if let Some(last) = result
        .and_then(|result| result.data["verdicts"].as_array())
        .and_then(|verdicts| verdicts.last())
        .filter(|last| last["turn"] == turn)
    {
        return Some(last.clone());
    }
    if !enabled || turn.is_empty() {
        return None;
    }
    if let Some(result) = result.filter(|result| result.marker == turn && !result.error.is_empty())
    {
        return Some(
            json!({"turn":turn,"ended":ended["time"],"verdict":"unavailable","reason":result.error,"time":result.time}),
        );
    }
    let time = ended["time"]
        .as_str()
        .and_then(|time| Time::parse_from_rfc3339(time).ok())?;
    (now.signed_duration_since(time) <= CHECKING).then(checking)
}
#[cfg(all(test, feature = "perf"))]
mod perf;

#[cfg(test)]
mod tests {
    mod pages;
    use super::*;
    use crate::api::tests::fixture;
    #[test]
    fn decorated_encodes_as_a_decorated_copy() {
        let infos = [
            json!({}),
            json!({"id":"s","title":"t"}),
            json!({"a":1,"jev":"old","repo":"old","z":[1.50]}),
            json!({"id":"s","project_id":"p","repo":{"x":1},"status":"idle"}),
            // out of order, for objects that keep insertion order.
            json!({"z":1,"repo":"old","id":"s","jev":"old"}),
            json!({"z":1,"jev":"old","a":2}),
        ];
        let jev = json!({"verdict":"checking"});
        let repo = json!("github.com/o/r");
        for info in &infos {
            for jev in [None, Some(&jev)] {
                for repo in [None, Some(&repo)] {
                    let mut copy = info.clone();
                    if let Some(repo) = repo {
                        copy["repo"] = repo.clone();
                    }
                    if let Some(jev) = jev {
                        copy["jev"] = jev.clone();
                    }
                    let decorated = Decorated { info, jev, repo };
                    assert_eq!(
                        serde_json::to_vec(&decorated).unwrap(),
                        serde_json::to_vec(&copy).unwrap()
                    );
                }
            }
        }
    }
    #[test]
    fn shows_pending_failure_and_durable_verdict_without_requiring_current_policy() {
        let now = chrono::Utc::now().fixed_offset();
        let info =
            json!({"id":"s","status":"idle","ended":{"turn":"t","status":"done","time":now}});
        assert_eq!(
            verdict(&info, None, true, now).unwrap()["verdict"],
            "checking"
        );
        assert!(verdict(&info, None, false, now).is_none());
        assert!(verdict(&info, None, true, now + chrono::Duration::minutes(11)).is_none());
        let mut result = RunResult {
            marker: "t".into(),
            time: now,
            error: "provider unavailable".into(),
            ..RunResult::default()
        };
        assert_eq!(
            verdict(&info, Some(&result), true, now).unwrap()["verdict"],
            "unavailable"
        );
        result.data = json!({"verdicts":[{"turn":"t","verdict":"verified"}]});
        assert_eq!(
            verdict(&info, Some(&result), false, now).unwrap()["verdict"],
            "verified"
        );
        let mut child = info.clone();
        child["parent"] = json!({"session":"p"});
        assert!(verdict(&child, Some(&result), true, now).is_none());
        let mut goal = info;
        goal["goal"] = json!({"status":"working"});
        assert!(verdict(&goal, Some(&result), true, now).is_none());
        goal["goal"]["status"] = json!("complete");
        goal["ended"]["goal"] = json!("g");
        assert!(verdict(&goal, Some(&result), true, now).is_none());
    }

    /// An app whose `n` sessions each ended a turn long ago, so each
    /// lists the verdict its jev result gives, and nothing by time.
    fn finished(n: usize) -> (tempfile::TempDir, App) {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("state").join("sessions");
        std::fs::create_dir_all(&directory).unwrap();
        let time = "2025-01-01T00:00:00Z";
        for i in 0..n {
            let id = finished_id(i);
            let journal = [
                json!({"seq":1,"time":time,"type":"session","session":{"id":id,"cwd":root.path()}}),
                json!({"seq":2,"time":time,"type":"turn.start","turn_start":{"id":TURN}}),
                json!({"seq":3,"time":time,"type":"turn.end","turn_end":{"id":TURN,"status":"done"}}),
            ]
            .map(|record| format!("{record}\n"));
            std::fs::write(directory.join(format!("{id}.jsonl")), journal.concat()).unwrap();
        }
        let config = crate::Config::new(
            root.path().join("state"),
            root.path().join("home"),
            root.path().into(),
        );
        let (shutdown, _) = tokio::sync::watch::channel(false);
        let app = crate::make_app(
            config,
            "secret".into(),
            shutdown,
            crate::identity::synthetic(),
        )
        .unwrap();
        (root, app)
    }
    const TURN: &str = "0123456789abcdef0123456789abcdef";
    fn finished_id(i: usize) -> String {
        format!("f1ca0000000040008000{i:012x}")
    }
    fn put(app: &App, routine: &str, target: &str, verdict: &str) {
        app.results
            .put(RunResult {
                routine: routine.into(),
                target: target.into(),
                marker: TURN.into(),
                time: chrono::Utc::now().fixed_offset(),
                data: json!({"verdicts":[{"turn":TURN,"verdict":verdict}]}),
                error: String::new(),
            })
            .unwrap();
    }
    /// The listing's body, checked against one built afresh.
    fn listed(app: &App) -> Bytes {
        let (body, _, _) = listing(app).unwrap();
        let fresh = sessions(app, false).unwrap();
        let mut expected = serde_json::to_vec(&fresh).unwrap();
        expected.push(b'\n');
        assert_eq!(body, expected);
        body
    }
    /// How many entries this thread decorated since the last call.
    fn decorated() -> usize {
        DECORATED.replace(0)
    }

    #[test]
    fn body_builder_only_reuses_complete_equal_bytes() {
        for previous in [
            b"[]\n".as_slice(),
            b"[1,22,333]\n",
            b"[22,1,333]\n",
            b"[1,22]\n",
        ] {
            let previous = Bytes::copy_from_slice(previous);
            for next in [
                b"[]\n".as_slice(),
                b"[1,22,333]\n",
                b"[22,1,333]\n",
                b"[1,22]\n",
                b"[1,22,333,4444]\n",
                b"[1,22",
            ] {
                for (chunk, compare_prefix) in [1, 3, next.len()]
                    .into_iter()
                    .flat_map(|chunk| [(chunk, true), (chunk, false)])
                {
                    let mut body =
                        BodyBuilder::new(compare_prefix.then(|| previous.clone()), previous.len());
                    for piece in next.chunks(chunk) {
                        body.append(piece);
                    }
                    let built = body.finish();
                    assert_eq!(built.as_deref().unwrap_or(&previous), next);
                    assert_eq!(built.is_none(), compare_prefix && previous.as_ref() == next);
                }
            }
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn unchanged_expiry_materializes_no_new_body() {
        let (_root, app) = finished(16);
        let started = Instant::now();
        let wall = chrono::Utc::now().fixed_offset();
        app.listing.set_time(started, wall);
        let (body, tag, _) = listing(&app).unwrap();
        let old_projection = app
            .listing
            .kept
            .lock()
            .unwrap()
            .listed
            .as_ref()
            .unwrap()
            .projection
            .clone();
        BODY_MATERIALIZED.set(0);
        app.listing
            .set_time(started + MAX_AGE, wall + chrono::Duration::minutes(1));
        let (next, next_tag, _) = listing(&app).unwrap();
        assert_eq!(next, body);
        assert_eq!(next.as_ptr(), body.as_ptr());
        assert_eq!(next_tag, tag);
        assert!(Arc::ptr_eq(
            &old_projection,
            &app.listing
                .kept
                .lock()
                .unwrap()
                .listed
                .as_ref()
                .unwrap()
                .projection
        ));
        assert_eq!(
            BODY_MATERIALIZED.get(),
            0,
            "unchanged expiry copied a new JSON body"
        );
        put(&app, "jev", &finished_id(8), "verified");
        let (changed, changed_tag, _) = listing(&app).unwrap();
        assert_ne!(changed_tag, tag);
        assert_ne!(changed, body);
        assert_eq!(changed, listed(&app));
        assert_eq!(BODY_MATERIALIZED.get(), changed.len());
        app.sessions.shutdown().unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "manual scoped performance comparison"]
    async fn bench_expired_listing() {
        fn report(case: &str, times: &mut [Duration], materialized: Option<usize>) {
            times.sort_unstable();
            let p50 = times[times.len() / 2];
            let p95 = times[(times.len() - 1) * 95 / 100];
            println!(
                "{case}: n={} p50={p50:?} p95={p95:?} body_materialized_max={materialized:?}",
                times.len()
            );
        }
        let counts = std::env::var("EV_LISTING_SESSIONS").unwrap_or_else(|_| "10000,50000".into());
        let eager_history = std::env::var_os("EV_LISTING_EAGER_HISTORY").is_some();
        println!("eager expiry history: {eager_history}");
        for count in counts.split(',').map(|n| n.parse::<usize>().unwrap()) {
            let (_root, app) = finished(count);
            let started = Instant::now();
            let wall = chrono::Utc::now().fixed_offset();
            app.listing.set_time(started, wall);
            let (body, mut tag, _) = listing(&app).unwrap();
            println!("rows={count} body_bytes={}", body.len());
            // Force only the listing deadline, leaving origin and verdict time fixed.
            // Each expired sample runs the real rebuild; warm/changed are controls.
            let expire = || {
                app.listing
                    .kept
                    .lock()
                    .unwrap()
                    .listed
                    .as_mut()
                    .unwrap()
                    .until = started;
            };
            for case in ["warm", "expired", "changed"] {
                // Change only the preceding expiry allocation history, not measured
                // changed-row behavior; both modes use the same compiled binary.
                app.listing.kept.lock().unwrap().force_eager_body =
                    eager_history && case == "expired";
                let mut times = Vec::new();
                let mut materialized = 0;
                for i in 0..34 {
                    if case == "expired" {
                        expire();
                    } else if case == "changed" {
                        put(
                            &app,
                            "jev",
                            &finished_id(count - 1),
                            if i % 2 == 0 { "verified" } else { "rejected" },
                        );
                    }
                    BODY_MATERIALIZED.set(0);
                    let began = Instant::now();
                    let (next, next_tag, _) = listing(&app).unwrap();
                    let elapsed = began.elapsed();
                    std::hint::black_box(next);
                    assert_eq!(next_tag == tag, case != "changed");
                    tag = next_tag;
                    if i >= 3 {
                        times.push(elapsed);
                        materialized = materialized.max(BODY_MATERIALIZED.get());
                    }
                }
                report(case, &mut times, Some(materialized));
            }
            let mut first = Vec::new();
            let mut concurrent = Vec::new();
            let mut queued = Vec::new();
            for i in 0..34 {
                expire();
                let poll = || async {
                    let start = Instant::now();
                    let response = get_with_tag(&app, "/v1/sessions", Some(&tag))
                        .await
                        .unwrap();
                    let elapsed = start.elapsed();
                    assert_eq!(response.status(), axum::http::StatusCode::NOT_MODIFIED);
                    let queue = response
                        .extensions()
                        .get::<crate::api::HandlerQueueTime>()
                        .unwrap()
                        .0;
                    (elapsed, queue)
                };
                let (a, b) = tokio::join!(poll(), poll());
                if i >= 3 {
                    first.push(a.0.min(b.0));
                    concurrent.push(a.0.max(b.0));
                    queued.push(a.1.max(b.1));
                }
            }
            report("paired 304 faster", &mut first, None);
            report("paired 304 slower", &mut concurrent, None);
            report("paired 304 max queue", &mut queued, None);
            app.sessions.shutdown().unwrap();
        }
    }

    /// Read the current OS thread's page faults without allocating a String.
    #[cfg(target_os = "linux")]
    fn thread_faults() -> (u64, u64) {
        use std::io::Read as _;
        let mut bytes = [0; 4096];
        let n = std::fs::File::open("/proc/thread-self/stat")
            .unwrap()
            .read(&mut bytes)
            .unwrap();
        let stat = std::str::from_utf8(&bytes[..n]).unwrap();
        let mut fields = stat.rsplit_once(')').unwrap().1.split_ascii_whitespace();
        let minor = fields.nth(7).unwrap().parse().unwrap();
        let major = fields.nth(1).unwrap().parse().unwrap();
        (minor, major)
    }

    #[cfg(target_os = "linux")]
    #[derive(Clone, Copy)]
    struct ListingSample {
        elapsed: Duration,
        minor: u64,
        major: u64,
        body_bytes: usize,
        #[cfg(feature = "perf")]
        allocated: ev_session::perf::alloc::Count,
    }
    #[cfg(target_os = "linux")]
    fn measure_listing(app: &App, previous: &mut String, expect_changed: bool) -> ListingSample {
        BODY_MATERIALIZED.set(0);
        let before = thread_faults();
        #[cfg(feature = "perf")]
        let allocation_before = ev_session::perf::alloc::counted();
        let began = Instant::now();
        let (body, tag, _) = listing(app).unwrap();
        let elapsed = began.elapsed();
        #[cfg(feature = "perf")]
        let allocation_after = ev_session::perf::alloc::counted();
        let after = thread_faults();
        assert_eq!(&tag != previous, expect_changed);
        *previous = tag;
        std::hint::black_box(body);
        ListingSample {
            elapsed,
            minor: after.0 - before.0,
            major: after.1 - before.1,
            body_bytes: BODY_MATERIALIZED.get(),
            #[cfg(feature = "perf")]
            allocated: ev_session::perf::alloc::Count {
                allocs: allocation_after.allocs - allocation_before.allocs,
                bytes: allocation_after.bytes - allocation_before.bytes,
            },
        }
    }
    #[cfg(target_os = "linux")]
    fn report_listing_samples(case: &str, samples: &[ListingSample]) {
        if samples.is_empty() {
            return;
        }
        let mut times: Vec<_> = samples.iter().map(|s| s.elapsed).collect();
        let mut faults: Vec<_> = samples.iter().map(|s| s.minor).collect();
        times.sort_unstable();
        faults.sort_unstable();
        let middle = samples.len() / 2;
        let tail = (samples.len() - 1) * 95 / 100;
        let major: u64 = samples.iter().map(|s| s.major).sum();
        let materialized = samples.iter().map(|s| s.body_bytes).max().unwrap();
        println!(
            "{case}: n={} p50={:?} p95={:?} minor_p50={} minor_p95={} major_total={major} bytes_max={materialized}",
            samples.len(),
            times[middle],
            times[tail],
            faults[middle],
            faults[tail]
        );
        #[cfg(feature = "perf")]
        {
            let mut allocations: Vec<_> = samples.iter().map(|s| s.allocated.allocs).collect();
            let mut requested: Vec<_> = samples.iter().map(|s| s.allocated.bytes).collect();
            allocations.sort_unstable();
            requested.sort_unstable();
            println!(
                "{case} allocations: median_count={} median_bytes={}",
                allocations[middle], requested[middle]
            );
        }
    }

    /// Compare changed-only and interleaved refreshes in fresh processes:
    /// no client holds the initial body. Run with --features perf on Linux
    /// with a pinned CPU set to use the server's counting mimalloc.
    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[ignore = "manual scoped performance comparison"]
    async fn bench_listing_sequence() {
        let count = std::env::var("EV_LISTING_SESSIONS").map_or(50_000, |n| n.parse().unwrap());
        let every = std::env::var("EV_LISTING_EVERY").map_or(10, |n| n.parse::<usize>().unwrap());
        let eager = std::env::var_os("EV_LISTING_EAGER_HISTORY").is_some();
        println!(
            "rows={count} expiry_every={every} eager_expiry={eager} counting_mimalloc={}",
            cfg!(feature = "perf")
        );
        let (_root, app) = finished(count);
        let started = Instant::now();
        app.listing
            .set_time(started, chrono::Utc::now().fixed_offset());
        let (body, mut tag, _) = listing(&app).unwrap();
        println!("body_bytes={}", body.len());
        drop(body);
        let mut changed = Vec::new();
        let mut after_expiry = Vec::new();
        let mut other = Vec::new();
        let mut expired = Vec::new();
        for i in 0..120 {
            let refresh_due = every != 0 && i % every == 0;
            if refresh_due {
                {
                    let mut kept = app.listing.kept.lock().unwrap();
                    kept.force_eager_body = eager;
                    kept.listed.as_mut().unwrap().until = started;
                }
                let sample = measure_listing(&app, &mut tag, false);
                if i >= 20 {
                    expired.push(sample);
                }
                app.listing.kept.lock().unwrap().force_eager_body = false;
            }
            put(
                &app,
                "jev",
                &finished_id(count - 1),
                if i % 2 == 0 { "verified" } else { "rejected" },
            );
            let sample = measure_listing(&app, &mut tag, true);
            if i >= 20 {
                changed.push(sample);
                if refresh_due {
                    after_expiry.push(sample);
                } else {
                    other.push(sample);
                }
            }
        }
        report_listing_samples("changed", &changed);
        report_listing_samples("changed after expiry", &after_expiry);
        report_listing_samples("changed other", &other);
        report_listing_samples("expired", &expired);
        app.sessions.shutdown().unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn other_routines_keep_the_listing_and_jev_redecorates_its_rows() {
        let (_root, app) = finished(2);
        let (a, b) = (finished_id(0), finished_id(1));
        let body = listed(&app);
        let (_, tag, _) = listing(&app).unwrap();
        // more than the store recalls, for both sessions.
        for i in 0..300 {
            put(&app, "memory", if i % 2 == 0 { &a } else { &b }, "x");
        }
        let (kept, kept_tag, _) = listing(&app).unwrap();
        assert_eq!(
            kept.as_ptr(),
            body.as_ptr(),
            "the same listing, not rebuilt"
        );
        assert_eq!(kept_tag, tag);
        decorated();
        put(&app, "jev", &a, "verified");
        assert!(listed(&app).windows(8).any(|w| w == b"verified"));
        assert_eq!(decorated(), 1, "only a's entry, whose verdict changed");
        // more jev writes than recalled: every entry is decorated again.
        for _ in 0..300 {
            put(&app, "jev", &b, "verified");
        }
        put(&app, "jev", &a, "rejected");
        listed(&app);
        assert_eq!(decorated(), 2);
        app.sessions.shutdown().unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_jev_result_written_while_listing_shows_next_time() {
        let (_root, app) = finished(1);
        let id = finished_id(0);
        listed(&app);
        // a rebuild as `current` runs it, with a result written after it
        // read what changed and before it decorates.
        let mut kept = app.listing.kept.lock().unwrap();
        let held = kept.listed.as_ref().unwrap().key;
        let (results, changed) = app.results.changes("jev", Some(held.results)).unwrap();
        put(&app, "jev", &id, "verified");
        let key = Key { results, ..held };
        rebuild(&app, &mut kept, key, changed.as_ref()).unwrap();
        assert!(
            !kept
                .listed
                .as_ref()
                .unwrap()
                .body
                .windows(8)
                .any(|w| w == b"verified")
        );
        drop(kept);
        // the listing kept names the count it read, so this one sees the
        // write, rather than reusing a listing that misses it.
        assert!(listed(&app).windows(8).any(|w| w == b"verified"));
        app.sessions.shutdown().unwrap();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn warm_routes_bypass_an_unrelated_routine_write() {
        use axum::{body::to_bytes, http::StatusCode};

        let (_root, app) = finished(2);
        let (hit, miss) = (finished_id(0), finished_id(1));
        put(&app, "jev", &hit, "verified");
        let catalogue = "/v1/sessions";
        let hit_path = format!("{catalogue}/{hit}");
        let miss_path = format!("{catalogue}/{miss}");
        let fetch = |path: &str, tag: Option<&str>, sample: Option<&'static str>| {
            let request = get_with_tag(&app, path, tag);
            async move {
                let started = Instant::now();
                let response = request.await.unwrap();
                let queue = response
                    .extensions()
                    .get::<crate::api::HandlerQueueTime>()
                    .copied();
                let status = response.status();
                assert!(matches!(status, StatusCode::OK | StatusCode::NOT_MODIFIED));
                let tag = response.headers()["ETag"].to_str().unwrap().to_owned();
                let body = to_bytes(response.into_body(), 1 << 20).await.unwrap();
                if let Some(sample) = sample {
                    eprintln!(
                        "{sample}: wall={:?}, dispatch queue={:?}",
                        started.elapsed(),
                        queue.unwrap().0
                    );
                }
                (status, tag, body)
            }
        };
        let (_, tag, _) = fetch(catalogue, None, None).await;
        let hit_row = fetch(&hit_path, None, None).await;
        let miss_row = fetch(&miss_path, None, None).await;
        let hit_info: Value = serde_json::from_slice(&hit_row.2).unwrap();
        let miss_info: Value = serde_json::from_slice(&miss_row.2).unwrap();
        assert_eq!(hit_info["jev"]["verdict"], "verified");
        assert!(miss_info.get("jev").is_none());
        let unchanged = (StatusCode::NOT_MODIFIED, tag.clone(), Bytes::new());
        assert_eq!(
            fetch(catalogue, Some(&tag), Some("unchanged 304")).await,
            unchanged
        );

        let (renamed, at_sync) = tokio::sync::oneshot::channel();
        let (release, resume) = std::sync::mpsc::channel::<()>();
        let writer = std::thread::spawn({
            let app = app.clone();
            move || {
                ev_store::fs::before_next_replace_sync(move || {
                    renamed.send(()).unwrap();
                    let _ = resume.recv();
                });
                put(&app, "label", &hit, "unused");
            }
        });
        let deadline = Duration::from_secs(5);
        tokio::time::timeout(deadline, at_sync)
            .await
            .unwrap()
            .unwrap();
        let (conditional, cached_hit, cached_miss) = tokio::join!(
            tokio::time::timeout(
                deadline,
                fetch(catalogue, Some(&tag), Some("held write 304"))
            ),
            tokio::time::timeout(deadline, fetch(&hit_path, None, None)),
            tokio::time::timeout(deadline, fetch(&miss_path, None, None)),
        );
        // release even on timeout so failed requests cannot strand the test runtime.
        drop(release);
        writer.join().unwrap();
        assert!(
            conditional.is_ok() && cached_hit.is_ok() && cached_miss.is_ok(),
            "responses before label directory sync: catalogue={}, cached hit={}, cached absence={}",
            conditional.is_ok(),
            cached_hit.is_ok(),
            cached_miss.is_ok(),
        );
        assert_eq!(conditional.unwrap(), unchanged);
        assert_eq!(cached_hit.unwrap(), hit_row);
        assert_eq!(cached_miss.unwrap(), miss_row);

        put(&app, "jev", &miss, "verified");
        let (status, next, body) = fetch(catalogue, Some(&tag), None).await;
        assert_eq!(status, StatusCode::OK);
        assert_ne!(next, tag);
        let rows: Vec<Value> = serde_json::from_slice(&body).unwrap();
        let updated = rows.iter().find(|row| row["id"] == miss).unwrap();
        assert_eq!(updated["jev"]["verdict"], "verified");
        assert_eq!(
            fetch(catalogue, Some(&next), None).await,
            (StatusCode::NOT_MODIFIED, next, Bytes::new()),
        );
        app.sessions.shutdown().unwrap();
    }

    fn get(app: &App, path: &str) -> crate::routes::Pending {
        get_with_tag(app, path, None)
    }

    fn get_with_tag(app: &App, path: &str, tag: Option<&str>) -> crate::routes::Pending {
        use tower::ServiceExt as _;
        let mut request = axum::http::Request::builder()
            .uri(path)
            .header("X-Ev-Client", "test");
        if let Some(tag) = tag {
            request = request.header("If-None-Match", tag);
        }
        let request = request.body(axum::body::Body::empty()).unwrap();
        let router = crate::router(app.clone());
        Box::pin(async move { Ok(router.oneshot(request).await.unwrap()) })
    }

    #[tokio::test]
    async fn recent_listing_selects_by_instant_then_session_id() {
        let (root, app) = finished(12);
        for (number, time) in [
            (12, "2025-01-02T02:00:00+02:00"),
            (13, "2025-01-02T01:30:00Z"),
            (14, "2025-01-02T05:30:00+04:00"),
        ] {
            let id = finished_id(number);
            let event =
                json!({"seq":1,"time":time,"type":"session","session":{"id":id,"cwd":root.path()}});
            std::fs::write(
                root.path().join(format!("state/sessions/{id}.jsonl")),
                format!("{event}\n"),
            )
            .unwrap();
        }
        let response = get(&app, "/v1/sessions?last=1").await.unwrap();
        let first_tag = response.headers()["ETag"].clone();
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let rows: Vec<Value> = serde_json::from_slice(&body).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], finished_id(13));
        let path = "/v1/sessions?last=2";
        let second = get_with_tag(&app, path, first_tag.to_str().ok())
            .await
            .unwrap();
        assert_eq!(second.status(), axum::http::StatusCode::OK);
        let second_tag = second.headers()["ETag"].clone();
        assert_ne!(first_tag, second_tag);
        let body = axum::body::to_bytes(second.into_body(), usize::MAX)
            .await
            .unwrap();
        let rows: Vec<Value> = serde_json::from_slice(&body).unwrap();
        let mut ids: Vec<_> = rows.iter().map(|row| row["id"].as_str().unwrap()).collect();
        ids.sort_unstable();
        assert_eq!(ids, [finished_id(13), finished_id(14)]);
        assert_eq!(
            get_with_tag(&app, path, second_tag.to_str().ok())
                .await
                .unwrap()
                .status(),
            axum::http::StatusCode::NOT_MODIFIED
        );
        app.sessions.shutdown().unwrap();
    }

    #[tokio::test]
    async fn session_list_hints_are_advisory() {
        use axum::http::{StatusCode, header::ETAG};
        use std::fmt::Write as _;
        let (root, app) = finished(16);
        let id = finished_id(16);
        let child = finished_id(17);
        let newest_idle = finished_id(18);
        for (id, parent, time, close) in [
            (&id, Value::Null, "2025-01-02T00:00:00Z", true),
            (
                &child,
                json!({"session":id,"call":"child"}),
                "2025-01-04T00:00:00Z",
                true,
            ),
            (&newest_idle, Value::Null, "2025-01-03T00:00:00Z", false),
        ] {
            let event = json!({"seq":1,"time":time,"type":"session",
                "session":{"id":id,"cwd":root.path(),"parent":parent}});
            let mut journal = format!("{event}\n");
            if close {
                let closed = json!({"seq":2,"time":time,"type":"close"});
                writeln!(journal, "{closed}").unwrap();
            }
            std::fs::write(
                root.path().join(format!("state/sessions/{id}.jsonl")),
                journal,
            )
            .unwrap();
        }
        let full = get(&app, "/v1/sessions").await.unwrap();
        let tag = full.headers()[ETAG].clone();
        let body = axum::body::to_bytes(full.into_body(), usize::MAX)
            .await
            .unwrap();
        for hint in [
            "status=idle",
            "status=idle,future",
            "status=closed&top_level=future",
            "status=closed,idle",
            "last=1&status=approval,future_state",
            "last=1&top_level=unknown",
            "last=0&status=closed",
            "last=65&status=closed",
            "last=invalid",
            "last=999999999999999999999999",
        ] {
            let path = format!("/v1/sessions?{hint}");
            assert_eq!(
                get_with_tag(&app, &path, tag.to_str().ok())
                    .await
                    .unwrap()
                    .status(),
                StatusCode::NOT_MODIFIED
            );
            let response = get(&app, &path).await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()[ETAG], tag, "{hint}");
            assert!(response.extensions().get::<crate::gzip::Memo>().is_some());
            assert_eq!(
                axum::body::to_bytes(response.into_body(), usize::MAX)
                    .await
                    .unwrap(),
                body
            );
        }
        let path = "/v1/sessions?status=closed%2Cquestion&top_level=true";
        let response = get(&app, path).await.unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let projected_tag = response.headers()[ETAG].to_str().unwrap().to_owned();
        assert_ne!(projected_tag, tag);
        assert!(response.extensions().get::<crate::gzip::Memo>().is_none());
        let projected = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let rows: Vec<Value> = serde_json::from_slice(&projected).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], id);
        assert_eq!(
            get_with_tag(&app, path, Some(&projected_tag))
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_MODIFIED
        );
        let recent = get_with_tag(
            &app,
            "/v1/sessions?status=closed&top_level=true&last=1",
            tag.to_str().ok(),
        )
        .await
        .unwrap();
        assert_eq!(recent.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(recent.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(bytes, projected);
        app.sessions.shutdown().unwrap();
    }

    #[test]
    fn a_recent_projection_requires_a_rank_for_every_eligible_row() {
        let hint = Hint::parse(None, None, Some("1")).unwrap();
        let older = json!({"id":"older","updated":"2025-01-01T00:00:00Z","title":"x".repeat(256)});
        let good = json!({"id":"newer","updated":"2025-01-02T00:00:00Z","damaged":"diagnostic"});
        let project_pair = |second: &Value| {
            let encoded = [older.to_string(), second.to_string()];
            let rows = encoded.each_ref().map(|text| Row {
                len: u32::try_from(text.len()).unwrap(),
                status: status_bit("idle"),
                top_level: true,
            });
            project(
                format!("[{}]\n", encoded.join(",")).as_bytes(),
                &rows,
                &[Arc::new(older.clone()), Arc::new(second.clone())],
                hint,
            )
        };
        let projected = project_pair(&good).unwrap();
        assert_eq!(
            serde_json::from_slice::<Vec<Value>>(&projected).unwrap(),
            [good]
        );
        for malformed in [
            json!({"id":"missing-time"}),
            json!({"id":"invalid-time","updated":"unknown"}),
            json!({"updated":"2025-01-02T00:00:00Z"}),
        ] {
            assert_eq!(project_pair(&malformed), Err(Rejected::Unrepresentable));
        }
    }

    #[test]
    fn completed_polls_share_one_byte_budget_and_evict_in_insertion_order() {
        let mut completed = Completed::default();
        let hint = |n| Hint {
            statuses: 0,
            top_level: false,
            last: Some(n),
        };
        let body = |kib: usize| Bytes::from(vec![0; kib * 1024]);
        for (n, kib) in [(1, 24), (2, 24), (3, 16)] {
            completed.insert(hint(n), body(kib), n.to_string());
        }
        assert_eq!(completed.get(hint(1)).unwrap().1, "1");
        completed.insert(hint(1), body(24), String::from("duplicate"));
        assert_eq!(completed.get(hint(1)).unwrap().1, "1");
        completed.insert(hint(4), body(32), String::from("4"));
        assert!(completed.get(hint(1)).is_none());
        assert!(completed.get(hint(2)).is_none());
        assert!(completed.get(hint(3)).is_some());
        for n in [5, 6] {
            completed.insert(hint(n), body(1), n.to_string());
        }
        assert!(completed.get(hint(3)).is_none());
        for n in [4, 5, 6] {
            assert_eq!(completed.get(hint(n)).unwrap().1, n.to_string());
        }
    }

    #[tokio::test]
    async fn dense_poll_reuses_only_its_generations_size_fallback() {
        use axum::http::{StatusCode, header::ETAG};

        let (_root, app) = finished(32);
        let path = "/v1/sessions?status=idle";
        let full = get(&app, "/v1/sessions").await.unwrap();
        let tag = full.headers()[ETAG].to_str().unwrap().to_owned();
        let body = axum::body::to_bytes(full.into_body(), usize::MAX)
            .await
            .unwrap();
        for (attempt, path, validator) in [
            (0, path, None),
            (1, "/v1/sessions?status=idle,idle", None),
            (2, path, Some(tag.as_str())),
        ] {
            let ran = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let mark = ran.clone();
            *app.listing.before_scan.lock().unwrap() = Some(Box::new(move || {
                mark.store(true, std::sync::atomic::Ordering::Relaxed);
            }));
            let reply = get_with_tag(&app, path, validator).await.unwrap();
            assert_eq!(reply.headers()[ETAG], tag);
            assert_eq!(
                reply.status(),
                if validator.is_some() {
                    StatusCode::NOT_MODIFIED
                } else {
                    StatusCode::OK
                }
            );
            let bytes = axum::body::to_bytes(reply.into_body(), usize::MAX)
                .await
                .unwrap();
            assert_eq!(
                &bytes[..],
                if validator.is_some() { &[] } else { &body[..] }
            );
            assert_eq!(ran.load(std::sync::atomic::Ordering::Relaxed), attempt == 0);
        }
        app.listing.before_scan.lock().unwrap().take();

        for i in 1..32 {
            app.sessions
                .get(&finished_id(i))
                .unwrap()
                .close("test")
                .unwrap();
        }
        let full = get(&app, "/v1/sessions").await.unwrap();
        let tag = full.headers()[ETAG].to_str().unwrap();
        let sparse = get_with_tag(&app, path, Some(tag)).await.unwrap();
        assert_eq!(sparse.status(), StatusCode::OK);
        assert_ne!(sparse.headers()[ETAG], tag);
        let bytes = axum::body::to_bytes(sparse.into_body(), usize::MAX)
            .await
            .unwrap();
        let rows: Vec<Value> = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], finished_id(0));
        app.sessions.shutdown().unwrap();
    }

    #[tokio::test]
    async fn mixed_poll_validators_survive_a_busy_scan() {
        use axum::http::{StatusCode, header::ETAG};
        let (_root, app) = finished(32);
        let sparse = "/v1/sessions?status=closed,question&top_level=true";
        let mut primed = Vec::new();
        for path in ["/v1/sessions?last=1", "/v1/sessions?last=8", sparse] {
            let response = get(&app, path).await.unwrap();
            let tag = response.headers()[ETAG].to_str().unwrap().to_owned();
            assert!(tag.starts_with("\"filter-"));
            primed.push((path, tag));
        }

        let (entered, paused) = tokio::sync::oneshot::channel();
        let (release, resume) = std::sync::mpsc::channel::<()>();
        *app.listing.before_scan.lock().unwrap() = Some(Box::new(move || {
            entered.send(()).unwrap();
            let _ = resume.recv();
        }));
        let held = tokio::spawn(get(&app, "/v1/sessions?status=closed,question"));
        let responses = tokio::time::timeout(Duration::from_secs(5), async {
            paused.await.unwrap();
            let full = get(&app, "/v1/sessions").await.unwrap();
            let busy = get(&app, "/v1/sessions?last=2").await.unwrap();
            assert_eq!(busy.headers()[ETAG], full.headers()[ETAG]);
            assert!(busy.extensions().get::<crate::gzip::Memo>().is_some());
            let mut responses = Vec::new();
            for (path, tag) in primed {
                let path = if path == sparse {
                    "/v1/sessions?status=question,closed,closed&top_level=true"
                } else {
                    path
                };
                let response = get_with_tag(&app, path, Some(&tag)).await.unwrap();
                responses.push((path, tag, response));
            }
            responses
        })
        .await;
        drop(release);
        held.await.unwrap().unwrap();
        for (path, tag, response) in responses.expect("completed polls do not wait for the scan") {
            assert_eq!(response.status(), StatusCode::NOT_MODIFIED, "{path}");
            assert_eq!(response.headers()[ETAG], tag);
        }
        app.sessions.shutdown().unwrap();
    }

    #[tokio::test]
    async fn a_held_recent_scan_cannot_seed_the_next_listing() {
        use axum::http::{StatusCode, header::ETAG};

        let (_root, app) = finished(8);
        get(&app, "/v1/sessions").await.unwrap();
        let generation = Arc::downgrade(
            &app.listing
                .kept
                .lock()
                .unwrap()
                .listed
                .as_ref()
                .unwrap()
                .projection,
        );
        let (entered, paused) = tokio::sync::oneshot::channel();
        let (release, resume) = std::sync::mpsc::channel::<()>();
        *app.listing.before_scan.lock().unwrap() = Some(Box::new(move || {
            entered.send(()).unwrap();
            let _ = resume.recv();
        }));
        let path = "/v1/sessions?last=1";
        let held = tokio::spawn(get(&app, path));
        let rows = |response: axum::response::Response| async move {
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            serde_json::from_slice::<Vec<Value>>(&body).unwrap()
        };
        let rebuilt = tokio::time::timeout(Duration::from_secs(5), async {
            paused.await.unwrap();
            for i in 0..8 {
                app.sessions
                    .get(&finished_id(i))
                    .unwrap()
                    .close("test")
                    .unwrap();
            }
            rows(get(&app, "/v1/sessions").await.unwrap()).await
        })
        .await;
        drop(release);
        let old = held.await.unwrap().unwrap();
        let old_tag = old.headers()[ETAG].to_str().unwrap().to_owned();
        assert!(old_tag.starts_with("\"filter-"));
        let old = rows(old).await;
        let rebuilt = rebuilt.expect("the full listing proceeds while the old scan is held");
        assert_eq!(rebuilt.len(), 8);
        assert!(rebuilt.iter().all(|row| row["status"] == "closed"));
        assert_eq!(old.len(), 1);
        assert_eq!(old[0]["id"], finished_id(0));
        assert_eq!(old[0]["status"], "idle");
        assert!(generation.upgrade().is_none());
        assert!(
            app.listing
                .kept
                .lock()
                .unwrap()
                .listed
                .as_ref()
                .unwrap()
                .projection
                .completed
                .lock()
                .unwrap()
                .get(Hint::parse(None, None, Some("1")).unwrap())
                .is_none(),
            "the held scan must not populate the new generation"
        );
        let fresh = get_with_tag(&app, path, Some(&old_tag)).await.unwrap();
        assert_eq!(fresh.status(), StatusCode::OK);
        let tag = fresh.headers()[ETAG].to_str().unwrap().to_owned();
        assert_ne!(tag, old_tag);
        assert!(tag.starts_with("\"filter-"));
        let fresh = rows(fresh).await;
        assert_eq!(fresh.len(), 1);
        assert!(rebuilt.contains(&fresh[0]));
        let unchanged = get_with_tag(&app, path, Some(&tag)).await.unwrap();
        assert_eq!(unchanged.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(unchanged.headers()[ETAG], tag);
        app.sessions.shutdown().unwrap();
    }

    #[tokio::test]
    async fn expired_listing_does_not_reuse_a_late_projection_for_the_same_key() {
        use axum::http::{StatusCode, header::ETAG};
        let (_root, app) = finished(16);
        for i in 1..16 {
            app.sessions
                .get(&finished_id(i))
                .unwrap()
                .close("test")
                .unwrap();
        }
        let (mut providers, revision) = app.providers.config().unwrap();
        providers.defaults.decisions.enabled = true;
        app.providers.save(&revision, providers).unwrap();
        assert!(decisions(&app));
        let started = Instant::now();
        let now = Time::parse_from_rfc3339("2025-01-01T00:09:59Z").unwrap();
        app.listing.set_time(started, now);
        let path = "/v1/sessions?status=idle";
        let full = get(&app, "/v1/sessions").await.unwrap();
        let tag = full.headers()[ETAG].to_str().unwrap();
        let key = app
            .listing
            .kept
            .lock()
            .unwrap()
            .listed
            .as_ref()
            .unwrap()
            .key;
        let (entered, paused) = tokio::sync::oneshot::channel();
        let (release, resume) = std::sync::mpsc::channel::<()>();
        *app.listing.before_scan.lock().unwrap() = Some(Box::new(move || {
            entered.send(()).unwrap();
            let _ = resume.recv();
        }));
        let held = tokio::spawn(get(&app, path));
        let deadline = Duration::from_secs(5);
        let next = tokio::time::timeout(deadline, async {
            paused.await.unwrap();
            assert_eq!(
                get_with_tag(&app, "/v1/sessions", Some(tag))
                    .await
                    .unwrap()
                    .status(),
                StatusCode::NOT_MODIFIED
            );
            app.listing.set_time(
                started + Duration::from_secs(2),
                now + chrono::Duration::seconds(2),
            );
            let full = get(&app, "/v1/sessions").await.unwrap();
            assert!(
                app.listing
                    .kept
                    .lock()
                    .unwrap()
                    .listed
                    .as_ref()
                    .unwrap()
                    .key
                    == key
            );
            assert_ne!(full.headers()[ETAG], tag);
            let busy = get(&app, path).await.unwrap();
            assert_eq!(busy.headers()[ETAG], full.headers()[ETAG]);
        })
        .await;
        drop(release);
        let held = held.await.unwrap().unwrap();
        next.expect("the full poll and next generation finish before the scan resumes");
        assert_ne!(held.headers()[ETAG], tag);
        let sparse_rows = |response: axum::response::Response| async move {
            let body = axum::body::to_bytes(response.into_body(), usize::MAX)
                .await
                .unwrap();
            let rows = serde_json::from_slice::<Vec<Value>>(&body).unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["id"], finished_id(0));
            rows.into_iter().next().unwrap()
        };
        let old_tag = held.headers()[ETAG].to_str().unwrap().to_owned();
        assert_eq!(sparse_rows(held).await["jev"]["verdict"], "checking");
        let next = get_with_tag(&app, path, Some(&old_tag)).await.unwrap();
        assert_eq!(next.status(), StatusCode::OK);
        let next_tag = next.headers()[ETAG].to_str().unwrap().to_owned();
        assert_ne!(next_tag, old_tag);
        assert!(sparse_rows(next).await.get("jev").is_none());
        assert_eq!(
            get_with_tag(&app, path, Some(&next_tag))
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_MODIFIED
        );
        app.sessions.shutdown().unwrap();
    }

    #[tokio::test]
    #[expect(clippy::await_holding_lock, reason = "a rebuild in progress")]
    async fn queued_listings_leave_workers_to_other_routes() {
        let (_root, mut app) = fixture(true);
        // one worker for the listing that builds, one for everything else.
        app.shared_mut().handlers = Arc::new(tokio::sync::Semaphore::new(2));
        let building = app.listing.kept.lock().unwrap();
        // the trailing slash names the same route, and queues the same way.
        let listings: Vec<_> = ["/v1/sessions", "/v1/sessions/", "/v1/sessions"]
            .into_iter()
            .map(|path| tokio::spawn(get(&app, path)))
            .collect();
        tokio::time::sleep(Duration::from_millis(50)).await;
        // a session's own row does not wait for the catalogue.
        let row = format!("/v1/sessions/{}", "a".repeat(32));
        let row = tokio::time::timeout(Duration::from_secs(5), get(&app, &row))
            .await
            .expect("a free worker")
            .unwrap();
        assert_eq!(row.status(), axum::http::StatusCode::NOT_FOUND);
        assert_eq!(app.handlers.available_permits(), 1);
        drop(building);
        for listing in listings {
            let listing = listing.await.unwrap().unwrap();
            assert_eq!(listing.status(), axum::http::StatusCode::OK);
        }
        app.sessions.shutdown().unwrap();
    }

    #[tokio::test]
    async fn a_listing_canceled_before_a_worker_frees_its_turn() {
        let (_root, app) = fixture(true);
        let all = u32::try_from(crate::api::BLOCKING_HANDLERS).unwrap();
        let busy = app.handlers.clone().acquire_many_owned(all).await.unwrap();
        for path in ["/v1/sessions", "/v1/sessions/"] {
            let mut waiting = get(&app, path);
            let polled =
                std::future::poll_fn(|cx| std::task::Poll::Ready(waiting.as_mut().poll(cx))).await;
            assert!(polled.is_pending());
            assert!(app.listing.turn.try_lock().is_err(), "{path} owns the turn");
            drop(waiting);
            // freed with every worker still taken: nothing else releases it.
            assert!(app.listing.turn.try_lock().is_ok(), "{path} released it");
            assert_eq!(app.handlers.available_permits(), 0);
        }
        // neither canceled request started a listing.
        assert!(app.listing.kept.lock().unwrap().listed.is_none());
        drop(busy);
        let listing = get(&app, "/v1/sessions").await.unwrap();
        assert_eq!(listing.status(), axum::http::StatusCode::OK);
        app.sessions.shutdown().unwrap();
    }
}
