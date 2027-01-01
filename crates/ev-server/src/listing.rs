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
}
impl Kept {
    fn body_builder(&self, key: Key) -> BodyBuilder {
        let previous = self.listed.as_ref().filter(|listed| listed.key == key);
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
        if index != 0 {
            self.append(b",");
        }
        self.append(bytes);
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
impl Entry {
    /// Whether this entry still says what a new one of `info` would.
    fn still(
        &self,
        info: &Value,
        repo: Option<&str>,
        changed: Option<&HashSet<String>>,
        decisions: bool,
        started: Instant,
    ) -> bool {
        self.repo.as_deref() == repo
            && changed.is_some_and(|changed| {
                // the id is read only when some result changed.
                changed.is_empty() || !changed.contains(info["id"].as_str().unwrap_or_default())
            })
            && self.decisions == decisions
            && self.lapses.is_none_or(|at| started < at)
    }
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
    let (infos, catalog_until) = app.sessions.legacy_listing_at(started)?;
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
    let mut until = catalog_until.min(started + MAX_AGE);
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
        let reused = held.filter(|entry| entry.still(info, repo, changed, decisions, started));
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
/// Encode overrides in key order without copying the shared summary.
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
        || ended["inherited"] == true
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
mod tests;
