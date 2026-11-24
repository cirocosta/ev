//! The Home folder picker. The UI only walks in-memory names.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use ev_host::Time;
use ev_protocol::HostDirectories;
use tokio_util::sync::{CancellationToken, DropGuard};

const CACHE_FOLDERS: usize = 8;
const CACHE_AGE: Duration = Duration::from_secs(10);
const SHOWN: usize = 7;
static NEXT: AtomicU64 = AtomicU64::new(1);

pub(crate) type Answer = Result<Arc<Listing>, Failure>;

#[derive(Clone, Debug, PartialEq)]
pub struct Failure {
    pub kind: ev_live::DirectoryFailure,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub answer: Answer,
    pub route: Option<ev_live::DirectoryRoute>,
    pub recent: Arc<[Arc<str>]>,
}

impl Reply {
    fn is_current(&self) -> bool {
        self.route
            .as_ref()
            .is_none_or(ev_live::DirectoryRoute::is_current)
    }
}

const SHOWN_RECENT: usize = 4;

/// Derive a few distinct working directories from the machine's top-level
/// sessions. The runtime scans the snapshot once on a cold home listing.
pub(crate) fn recent(snapshot: &ev_live::DirectorySnap, machine: &str) -> Arc<[Arc<str>]> {
    let mut paths: Vec<(i64, Arc<str>)> = Vec::with_capacity(SHOWN_RECENT);
    for row in &snapshot.rows {
        if &*row.key.machine != machine
            || row.parent.is_some()
            || !row.cwd.starts_with('/')
            || paths
                .last()
                .is_some_and(|(at, _)| paths.len() == SHOWN_RECENT && row.updated_ms <= *at)
        {
            continue;
        }
        if let Some(prior) = paths.iter().position(|(_, path)| *path == row.cwd) {
            if paths[prior].0 >= row.updated_ms {
                continue;
            }
            paths.remove(prior);
        }
        let at = paths.partition_point(|(updated, _)| *updated >= row.updated_ms);
        if paths.len() == SHOWN_RECENT {
            paths.pop();
        }
        paths.insert(at, (row.updated_ms, row.cwd.clone()));
    }
    paths.into_iter().map(|(_, path)| path).collect()
}

const MAX_NAMES: usize = 2_000;
const MAX_BYTES: usize = MAX_NAMES * 255;

#[derive(Debug, Default, PartialEq)]
pub struct Listing {
    text: String,
    ends: Vec<u32>,
    truncated: bool,
}

impl Listing {
    #[allow(clippy::needless_pass_by_value)] // the wire value ends here
    pub fn pack(source: HostDirectories) -> Self {
        let mut list = Self {
            text: String::with_capacity(
                source
                    .names
                    .iter()
                    .take(MAX_NAMES)
                    .map(String::len)
                    .sum::<usize>()
                    .min(MAX_BYTES),
            ),
            ends: Vec::with_capacity(source.names.len().min(MAX_NAMES)),
            truncated: source.truncated,
        };
        for name in &source.names {
            if list.ends.len() == MAX_NAMES
                || list.text.len().saturating_add(name.len()) > MAX_BYTES
            {
                list.truncated = true;
                break;
            }
            list.text.push_str(name);
            list.ends
                .push(u32::try_from(list.text.len()).expect("bounded names"));
        }
        list
    }

    fn name(&self, index: usize) -> Option<&str> {
        let end = *self.ends.get(index)? as usize;
        let start = if index == 0 {
            0
        } else {
            self.ends[index - 1] as usize
        };
        Some(&self.text[start..end])
    }
}

pub(crate) struct Request {
    pub ticket: u64,
    pub machine: Arc<str>,
    pub parent: Arc<str>,
    pub cancel: CancellationToken,
    /// A guess at what is opened next: it never waits for a busy server.
    pub speculative: bool,
}

struct Flight {
    ticket: u64,
    machine: Arc<str>,
    parent: Arc<str>,
    cancel: CancellationToken,
    speculative: bool,
    _guard: DropGuard,
}

struct Dwell {
    version: u64,
    target: u64,
    text: u64,
    row: usize,
    until: Time,
}

struct Cached {
    machine: Arc<str>,
    parent: Arc<str>,
    reply: Reply,
    at: Instant,
    /// Ends the watch of the reply's route with the entry.
    _watch: DropGuard,
}

#[derive(Default)]
pub(crate) struct Browser {
    cache: VecDeque<Cached>,
    flight: Option<Flight>,
    child: Option<Flight>,
    dwell: Option<Dwell>,
    /// A guess went unanswered: its machine may still hold a reader for it.
    /// A successful demand on that machine lifts the pause.
    paused_guesses: HashSet<Arc<str>>,
    route_rev: u64,
    version: u64,
}

#[derive(Clone, Copy)]
pub(crate) struct Query<'a> {
    pub path: &'a str,
    pub starting: bool,
    pub parent: &'a str,
    pub prefix: &'a str,
}

impl<'a> Query<'a> {
    pub fn new(path: &'a str) -> Option<Self> {
        let starting = path.is_empty() || path == "~";
        let path = if starting { "~/" } else { path };
        if !(path.starts_with('/') || path.starts_with("~/"))
            || path.len() > 4096
            || path.contains('\0')
        {
            return None;
        }
        let (parent, prefix) = path.split_at(path.rfind('/').expect("absolute or home path") + 1);
        Some(Self {
            path,
            starting,
            parent,
            prefix,
        })
    }

    /// The folder above this path's listed folder.
    pub fn up(self) -> Option<&'a str> {
        if matches!(self.parent, "/" | "~/") {
            return None;
        }
        let at = self.parent[..self.parent.len() - 1].rfind('/')?;
        Some(&self.parent[..=at])
    }
}

impl Browser {
    pub fn invalidate(&mut self) {
        let count = self.cache.len();
        self.cache.retain(|row| row.reply.is_current());
        if self.cache.len() != count {
            self.version = self.version.wrapping_add(1);
            self.route_rev = self.route_rev.wrapping_add(1);
        }
    }

    pub fn route_revision(&self) -> u64 {
        self.route_rev
    }

    pub fn is_current(&self, machine: &str, parent: &str) -> bool {
        self.cached(machine, parent)
            .is_none_or(|row| row.reply.is_current())
    }

    pub fn version(&self) -> u64 {
        self.version
    }

    pub fn request(&mut self, machine: &str, query: Query<'_>) -> Option<Request> {
        let matches =
            |flight: &Flight| &*flight.machine == machine && &*flight.parent == query.parent;
        if self.flight.as_ref().is_some_and(matches) {
            return None;
        }
        self.flight = None;
        if self.child.as_ref().is_some_and(matches) {
            self.flight = self.child.take();
            return None;
        }
        if self.fresh(machine, query.parent) {
            return None;
        }
        self.flight = Some(new_flight(machine, query.parent.into(), false));
        self.flight.as_ref().map(Flight::request)
    }

    pub fn cancel(&mut self) {
        self.flight = None;
        self.child = None;
        self.dwell = None;
    }

    /// The keyboard is not on a chosen row: guess nothing more.
    pub fn rest(&mut self) {
        self.dwell = None;
    }

    #[cfg(feature = "probe")]
    pub fn has_listing(&self, machine: &str, parent: &str) -> bool {
        self.cached(machine, parent)
            .is_some_and(|row| row.reply.is_current() && row.reply.answer.is_ok())
    }

    fn fresh(&self, machine: &str, path: &str) -> bool {
        self.cached(machine, path)
            .is_some_and(|row| row.at.elapsed() < CACHE_AGE)
    }

    /// Only one speculative request. A timer fires once when a row stays
    /// highlighted by the arrow keys. The warm timing path makes no child path strings.
    pub fn prefetch(
        &mut self,
        machine: &str,
        query: Query<'_>,
        rows: &Rows,
        key: (u64, u64, u64, usize),
        now: Time,
    ) -> (Option<Time>, Option<Request>) {
        let (version, target, text, row) = key;
        if self
            .view(machine, query, rows)
            .name(row)
            .is_none_or(|name| !token_name(name))
        {
            self.dwell = None;
            return (None, None);
        }
        let dwell = self.dwell.get_or_insert_with(|| Dwell {
            version,
            target,
            text,
            row,
            until: now + Duration::from_millis(80),
        });
        if (dwell.version, dwell.target, dwell.text, dwell.row) != key {
            *dwell = Dwell {
                version,
                target,
                text,
                row,
                until: now + Duration::from_millis(80),
            };
        }
        if now < dwell.until {
            return (Some(dwell.until), None);
        }
        // One guess at a time. Cancelling one does not free its reader on
        // the server; its reply brings the frame that sends the next.
        if dwell.until == Time::default()
            || self.child.is_some()
            || self.paused_guesses.contains(machine)
        {
            return (None, None);
        }
        dwell.until = Time::default();
        let name = self
            .view(machine, query, rows)
            .name(row)
            .expect("child row");
        let path: Arc<str> = format!("{}{name}/", query.parent).into();
        if path.len() > 4096 || self.fresh(machine, &path) {
            return (None, None);
        }
        self.child = Some(new_flight(machine, path, true));
        (None, self.child.as_ref().map(Flight::request))
    }

    pub fn receive(
        &mut self,
        ticket: u64,
        machine: Option<&str>,
        query: Option<Query<'_>>,
        reply: Reply,
    ) -> Option<Watch> {
        let selected = self.flight.as_ref().is_some_and(|f| f.ticket == ticket);
        let flight = if selected {
            self.flight.take()
        } else if self.child.as_ref().is_some_and(|f| f.ticket == ticket) {
            self.child.take()
        } else {
            return None;
        }
        .expect("matching flight");
        let failure = reply.answer.as_ref().err().map(|error| error.kind);
        if flight.speculative
            && failure == Some(ev_live::DirectoryFailure::Transient)
            && reply.is_current()
        {
            self.paused_guesses.insert(Arc::clone(&flight.machine));
        }
        if machine != Some(flight.machine.as_ref())
            || query.is_none_or(|q| selected && q.parent != &*flight.parent)
            || !reply.is_current()
            || (!selected && reply.answer.is_err())
            // a guess that became the demand never waited for a reader:
            // the next frame asks again as a demand.
            || (flight.speculative && failure == Some(ev_live::DirectoryFailure::Busy))
        {
            return None;
        }
        if selected && reply.answer.is_ok() {
            self.paused_guesses.remove(flight.machine.as_ref());
        }
        // A fast reply from the replacement endpoint may arrive before
        // the next declaration. Retire old hit identities first.
        self.invalidate();
        // An answer that did not arrive says nothing against a listing that
        // did. Keep the rows, and do not ask on every frame.
        if matches!(
            failure,
            Some(ev_live::DirectoryFailure::Busy | ev_live::DirectoryFailure::Transient)
        ) && let Some(kept) = self.cache.iter_mut().find(|row| {
            row.machine == flight.machine && row.parent == flight.parent && row.reply.answer.is_ok()
        }) {
            kept.at = Instant::now();
            return None;
        }
        self.cache
            .retain(|row| row.machine != flight.machine || row.parent != flight.parent);
        if self.cache.len() == CACHE_FOLDERS {
            let oldest = self
                .cache
                .iter()
                .position(|row| {
                    machine != Some(&*row.machine) || query.is_none_or(|q| q.parent != &*row.parent)
                })
                .expect("more than one cached folder");
            self.cache.remove(oldest);
        }
        let cancel = CancellationToken::new();
        let watch = reply.route.clone().map(|route| Watch {
            route,
            cancel: cancel.clone(),
        });
        self.cache.push_back(Cached {
            machine: flight.machine,
            parent: flight.parent,
            reply,
            at: Instant::now(),
            _watch: cancel.drop_guard(),
        });
        if selected {
            self.version = self.version.wrapping_add(1);
        }
        watch
    }

    pub fn retry(&mut self, machine: &str, parent: &str) {
        self.cache
            .retain(|row| &*row.machine != machine || &*row.parent != parent);
        self.version = self.version.wrapping_add(1);
    }

    fn cached(&self, machine: &str, parent: &str) -> Option<&Cached> {
        self.cache
            .iter()
            .rev()
            .find(|row| &*row.machine == machine && &*row.parent == parent)
    }

    pub fn view<'a>(&'a self, machine: &str, query: Query<'a>, rows: &'a Rows) -> View<'a> {
        let cached = self.cached(machine, query.parent);
        let answer = cached.map(|row| &row.reply.answer);
        let recent = cached
            .filter(|_| query.starting)
            .map_or(&[][..], |row| &*row.reply.recent);
        let note = match answer {
            Some(Ok(list)) if list.truncated => {
                Some("Partial list. Tab completion is unavailable.")
            }
            Some(Ok(_)) => None,
            Some(Err(error)) => Some(error.text.as_str()),
            None => Some("Listing folders…"),
        };
        View {
            query,
            rows,
            recent,
            list: answer.and_then(|answer| answer.as_deref().ok()),
            note,
            failed: matches!(answer, Some(Err(_))),
        }
    }

    /// Whether a folder shown from `list` can still be opened by name.
    pub fn offers(&self, machine: &str, parent: &str, list: &Arc<Listing>, name: &str) -> bool {
        match self.cached(machine, parent).map(|row| &row.reply.answer) {
            Some(Ok(now)) => {
                Arc::ptr_eq(now, list) || (0..now.ends.len()).any(|row| now.name(row) == Some(name))
            }
            Some(Err(_)) => false,
            None => true,
        }
    }

    pub fn rank(&self, machine: &str, query: Query<'_>) -> Rows {
        match self
            .cached(machine, query.parent)
            .map(|row| &row.reply.answer)
        {
            Some(Ok(list)) => Rows::rank(list, query.prefix),
            _ => Rows::default(),
        }
    }
}

/// The route of a cached reply, to be watched while the entry lives.
pub(crate) struct Watch {
    pub route: ev_live::DirectoryRoute,
    pub cancel: CancellationToken,
}

/// The rows last on screen. Keys refer to these, whatever arrived since.
#[derive(Default)]
pub(crate) struct Shown {
    path: String,
    /// A directory picker was on screen.
    pub open: bool,
    pub target: u64,
    pub route: u64,
    pub version: u64,
    /// The text's revision and selection under the rows.
    pub place: (u64, (usize, usize)),
    list: Option<Arc<Listing>>,
    recent: Option<Arc<[Arc<str>]>>,
    rows: Rows,
    pub at: usize,
    pub chosen: bool,
}

impl Shown {
    /// Takes the rows `picker` painted of `query`. Warm rows allocate
    /// nothing: the listing is shared and the path's buffer is reused.
    pub fn take(&mut self, browser: &Browser, machine: &str, query: Query<'_>, rows: Rows) {
        let cached = browser.cached(machine, query.parent);
        self.open = true;
        self.path.clear();
        self.path.push_str(query.path);
        self.list = cached.and_then(|row| row.reply.answer.as_ref().ok().cloned());
        self.recent = cached
            .filter(|_| query.starting)
            .map(|row| Arc::clone(&row.reply.recent));
        self.rows = rows;
    }

    pub fn clear(&mut self) {
        self.open = false;
        self.list = None;
        self.recent = None;
        self.rows = Rows::default();
    }

    pub fn is_of(&self, query: Query<'_>) -> bool {
        self.open && self.path == query.path
    }

    pub fn list(&self) -> Option<&Arc<Listing>> {
        self.list.as_ref()
    }

    /// The rows under `query`, which [`Shown::is_of`] accepted.
    pub fn view<'a>(&'a self, query: Query<'a>) -> View<'a> {
        View {
            query,
            rows: &self.rows,
            list: self.list.as_deref(),
            recent: self.recent.as_deref().unwrap_or_default(),
            note: None,
            failed: false,
        }
    }
}

fn new_flight(machine: &str, parent: Arc<str>, speculative: bool) -> Flight {
    let cancel = CancellationToken::new();
    Flight {
        ticket: NEXT.fetch_add(1, Ordering::Relaxed),
        machine: machine.into(),
        parent,
        _guard: cancel.clone().drop_guard(),
        speculative,
        cancel,
    }
}

impl Flight {
    fn request(&self) -> Request {
        Request {
            ticket: self.ticket,
            machine: self.machine.clone(),
            parent: self.parent.clone(),
            cancel: self.cancel.clone(),
            speculative: self.speculative,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Rows {
    order: [usize; SHOWN],
    len: usize,
    /// An exhaustive common prefix, as a slice of one of the actual names.
    completion: Option<(usize, usize)>,
}

impl Rows {
    fn rank(list: &Listing, prefix: &str) -> Self {
        let mut rows = Self::default();
        let mut ranks = [u8::MAX; SHOWN];
        let mut common: Option<(usize, usize)> = None;
        for index in 0..list.ends.len() {
            let name = list.name(index).expect("bounded index");
            if name.starts_with('.') && !prefix.starts_with('.') {
                continue;
            }
            let bytes = name.as_bytes();
            let starts = bytes
                .get(..prefix.len())
                .is_some_and(|s| s.eq_ignore_ascii_case(prefix.as_bytes()));
            let rank = if starts {
                if !list.truncated {
                    common = Some(match common {
                        None => (index, name.len()),
                        Some((first, length)) => (
                            first,
                            list.name(first).expect("found above").as_bytes()[..length]
                                .iter()
                                .zip(bytes)
                                .take_while(|(a, b)| a == b)
                                .count(),
                        ),
                    });
                }
                // the spelling typed beats a sibling of another case
                if name == prefix {
                    0
                } else if name.len() == prefix.len() {
                    1
                } else {
                    2
                }
            } else if word_start(bytes, prefix.as_bytes()) {
                3
            } else if subsequence(bytes, prefix.as_bytes()) {
                4
            } else {
                continue;
            };
            let Some(at) = ranks.iter().position(|old| rank < *old) else {
                continue;
            };
            ranks.copy_within(at..SHOWN - 1, at + 1);
            rows.order.copy_within(at..SHOWN - 1, at + 1);
            ranks[at] = rank;
            rows.order[at] = index;
            rows.len = (rows.len + 1).min(SHOWN);
        }
        rows.completion = common.and_then(|(index, mut length)| {
            let name = list.name(index)?;
            while !name.is_char_boundary(length) {
                length -= 1;
            }
            (length > prefix.len() && token_name(&name[..length])).then_some((index, length))
        });
        rows
    }
}

fn word_start(name: &[u8], query: &[u8]) -> bool {
    !query.is_empty()
        && name
            .windows(query.len())
            .enumerate()
            .skip(1)
            .any(|(at, word)| {
                matches!(name[at - 1], b'-' | b'_' | b'.' | b' ')
                    && word.eq_ignore_ascii_case(query)
            })
}

fn subsequence(name: &[u8], query: &[u8]) -> bool {
    let mut query = query.iter();
    let mut next = query.next();
    for b in name {
        if next.is_some_and(|c| b.eq_ignore_ascii_case(c)) {
            next = query.next();
        }
    }
    next.is_none()
}

pub(crate) fn marked<'a>(
    name: &str,
    prefix: &str,
    ranges: &'a mut [std::ops::Range<usize>; 8],
) -> &'a [std::ops::Range<usize>] {
    if !name.is_ascii() || !prefix.is_ascii() || prefix.is_empty() {
        return &[];
    }
    let query = prefix.as_bytes();
    if let Some((start, word)) =
        name.as_bytes()
            .windows(query.len())
            .enumerate()
            .find(|(at, word)| {
                (*at == 0 || matches!(name.as_bytes()[at - 1], b'-' | b'_' | b'.' | b' '))
                    && word.eq_ignore_ascii_case(query)
            })
    {
        ranges[0] = start..start + word.len();
        return &ranges[..1];
    }
    let mut len = 0;
    let mut next = 0;
    for (i, b) in name.bytes().enumerate() {
        if !b.eq_ignore_ascii_case(&query[next]) {
            continue;
        }
        if len > 0 && ranges[len - 1].end == i {
            ranges[len - 1].end += 1;
        } else {
            if len == ranges.len() {
                break;
            }
            ranges[len] = i..i + 1;
            len += 1;
        }
        next += 1;
        if next == query.len() {
            break;
        }
    }
    &ranges[..len]
}

pub(crate) fn token_name(name: &str) -> bool {
    !name.contains('@') && !name.contains(char::is_whitespace)
}

#[derive(Clone, Copy)]
pub(crate) struct View<'a> {
    pub query: Query<'a>,
    rows: &'a Rows,
    list: Option<&'a Listing>,
    pub recent: &'a [Arc<str>],
    pub note: Option<&'a str>,
    pub failed: bool,
}

/// What a row is, whatever its position.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RowKey<'a> {
    Recent(&'a str),
    Folder(&'a str),
    Typed,
}

impl<'a> View<'a> {
    /// The row for exactly what was typed, when no listing may be used.
    pub fn typed_only(query: Query<'a>, rows: &'a Rows) -> Self {
        Self {
            query,
            rows,
            list: None,
            recent: &[],
            note: None,
            failed: false,
        }
    }

    pub fn key(self, row: usize) -> RowKey<'a> {
        if let Some(path) = self.recent.get(row) {
            RowKey::Recent(path)
        } else {
            self.name(row).map_or(RowKey::Typed, RowKey::Folder)
        }
    }

    pub fn position(self, key: RowKey<'_>) -> Option<usize> {
        (0..self.len()).find(|&row| self.key(row) == key)
    }

    pub fn len(self) -> usize {
        self.recent.len() + self.list.map_or(0, |_| self.rows.len) + 1
    }

    pub fn name(self, row: usize) -> Option<&'a str> {
        let row = row.checked_sub(self.recent.len())?;
        (row < self.rows.len)
            .then(|| self.rows.order[row])
            .and_then(|index| self.list?.name(index))
    }

    pub fn label(self, row: usize) -> &'a str {
        self.recent
            .get(row)
            .map_or_else(|| self.name(row).unwrap_or(self.query.path), AsRef::as_ref)
    }

    pub fn path(self, row: usize) -> String {
        if let Some(path) = self.recent.get(row) {
            path.to_string()
        } else if let Some(name) = self.name(row) {
            format!("{}{name}", self.query.parent)
        } else {
            self.query.path.to_owned()
        }
    }

    pub fn completion(self) -> Option<&'a str> {
        if self.query.starting {
            return None;
        }
        let (name, len) = self.rows.completion?;
        // it is shown after the caret, so it has to continue what is typed
        self.list?
            .name(name)?
            .get(..len)
            .filter(|name| name.starts_with(self.query.prefix))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(names: &[&str], truncated: bool) -> Listing {
        Listing::pack(HostDirectories {
            names: names.iter().map(ToString::to_string).collect(),
            truncated,
        })
    }

    #[test]
    fn rank_filters_hidden_and_completes_from_all_names() {
        let list = listing(
            &[".ever", "developer", "ev", "ev-docs", "everything"],
            false,
        );
        let ranks = Rows::rank(&list, "EV");
        assert_eq!(&ranks.order[..ranks.len], &[2, 3, 4, 1]);
        assert_eq!(Ranks::completion(&list, &ranks), None);
        let ranks = Rows::rank(&list, ".");
        assert_eq!(&ranks.order[..ranks.len], &[0]);
        assert_eq!(Ranks::completion(&list, &ranks), Some(".ever"));

        let list = listing(&["evidence", "evident"], false);
        assert_eq!(
            Ranks::completion(&list, &Rows::rank(&list, "ev")),
            Some("eviden")
        );
        let partial = listing(&["evidence"], true);
        assert_eq!(
            Ranks::completion(&partial, &Rows::rank(&partial, "ev")),
            None
        );
    }

    struct Ranks;
    impl Ranks {
        fn completion<'a>(list: &'a Listing, rows: &'a Rows) -> Option<&'a str> {
            View {
                query: Query::new("~/").unwrap(),
                recent: &[],
                rows,
                list: Some(list),
                note: None,
                failed: false,
            }
            .completion()
        }
    }

    #[test]
    fn ranking_two_thousand_warm_names_allocates_nothing() {
        use ev_gauge::alloc::{installed, thread_counts};
        assert!(installed(), "use the counting allocator for this test");
        let list = Listing::pack(HostDirectories {
            names: (0..2_000).map(|n| format!("project-{n:04}")).collect(),
            truncated: false,
        });
        let before = thread_counts();
        for prefix in ["p", "project-1", "p9", "unlikely", ".hidden"]
            .into_iter()
            .cycle()
            .take(200)
        {
            std::hint::black_box(Rows::rank(&list, std::hint::black_box(prefix)));
        }
        assert_eq!(thread_counts(), before);
    }

    #[test]
    fn child_already_in_flight_is_promoted_without_another_request() {
        let mut browser = Browser::default();
        let parent = Query::new("~/project").unwrap();
        let request = browser.request("alpha", parent).unwrap();
        browser.receive(
            request.ticket,
            Some("alpha"),
            Some(parent),
            Reply {
                answer: Ok(Arc::new(listing(&["project"], false))),
                recent: Arc::default(),
                route: None,
            },
        );
        let rows = browser.rank("alpha", parent);
        let key = (browser.version(), 1, 1, 0);
        let (deadline, request) = browser.prefetch("alpha", parent, &rows, key, Time::default());
        assert!(request.is_none());
        let (_, request) = browser.prefetch("alpha", parent, &rows, key, deadline.unwrap());
        let request = request.unwrap();

        let child = Query::new("~/project/").unwrap();
        assert!(browser.request("alpha", child).is_none());
        assert!(!request.cancel.is_cancelled());
        browser.receive(
            request.ticket,
            Some("alpha"),
            Some(child),
            Reply {
                answer: Ok(Arc::new(listing(&["child"], false))),
                recent: Arc::default(),
                route: None,
            },
        );
        assert_eq!(
            browser
                .view("alpha", child, &browser.rank("alpha", child))
                .name(0),
            Some("child")
        );
    }

    #[test]
    fn another_machines_reply_cannot_change_the_same_path() {
        let query = Query::new("~/workspace/").unwrap();
        let reply = |answer| Reply {
            answer,
            route: None,
            recent: Arc::default(),
        };
        for stale in [
            Ok(Arc::new(listing(&["alpha-folder"], false))),
            Err(Failure {
                kind: ev_live::DirectoryFailure::Refused,
                text: "alpha's folder is unreadable".to_owned(),
            }),
        ] {
            let mut browser = Browser::default();
            let alpha = browser.request("alpha", query).unwrap();
            let beta = browser.request("beta", query).unwrap();
            assert!(alpha.cancel.is_cancelled());

            browser.receive(alpha.ticket, Some("beta"), Some(query), reply(stale));
            let rows = browser.rank("beta", query);
            let pending = browser.view("beta", query, &rows);
            assert_eq!(pending.len(), 1);
            assert!(!pending.failed);

            browser.receive(
                beta.ticket,
                Some("beta"),
                Some(query),
                reply(Ok(Arc::new(listing(&["beta-folder"], false)))),
            );
            let rows = browser.rank("beta", query);
            assert_eq!(
                browser.view("beta", query, &rows).name(0),
                Some("beta-folder")
            );
        }
    }

    #[test]
    fn late_reply_cannot_replace_the_new_folder_or_machine() {
        let mut browser = Browser::default();
        let old = Query::new("~/old/").unwrap();
        let current = Query::new("~/new/").unwrap();
        let first = browser.request("alpha", old).unwrap();
        browser.receive(
            first.ticket,
            Some("beta"),
            Some(current),
            Reply {
                answer: Ok(Arc::new(listing(&["old"], false))),
                recent: Arc::default(),
                route: None,
            },
        );
        assert_eq!(browser.version(), 0);
        let next = browser.request("beta", current).unwrap();
        browser.receive(
            first.ticket,
            Some("beta"),
            Some(current),
            Reply {
                answer: Ok(Arc::new(listing(&["stale"], false))),
                recent: Arc::default(),
                route: None,
            },
        );
        browser.receive(
            next.ticket,
            Some("beta"),
            Some(current),
            Reply {
                answer: Ok(Arc::new(listing(&["current"], false))),
                recent: Arc::default(),
                route: None,
            },
        );
        let rows = browser.rank("beta", current);
        assert_eq!(
            browser.view("beta", current, &rows).name(0),
            Some("current")
        );
        assert_eq!(
            browser
                .view("alpha", old, &browser.rank("alpha", old))
                .len(),
            1
        );
    }

    fn failed(kind: ev_live::DirectoryFailure) -> Reply {
        Reply {
            answer: Err(Failure {
                kind,
                text: "why".into(),
            }),
            route: None,
            recent: Arc::default(),
        }
    }

    fn listed(names: &[&str]) -> Reply {
        Reply {
            answer: Ok(Arc::new(listing(names, false))),
            route: None,
            recent: Arc::default(),
        }
    }

    #[test]
    fn a_failure_that_says_nothing_of_the_folder_keeps_its_rows() {
        use ev_live::DirectoryFailure::{Busy, Refused, Transient};
        for (kind, rows) in [(Busy, 2), (Transient, 2), (Refused, 1)] {
            let mut browser = Browser::default();
            let query = Query::new("~/w").unwrap();
            let first = browser.request("alpha", query).unwrap();
            browser.receive(first.ticket, Some("alpha"), Some(query), listed(&["work"]));
            // the listing is old: it is asked for again while it shows
            browser.cache[0].at = Instant::now().checked_sub(2 * CACHE_AGE).unwrap();
            let again = browser.request("alpha", query).unwrap();
            browser.receive(again.ticket, Some("alpha"), Some(query), failed(kind));
            let ranked = browser.rank("alpha", query);
            let view = browser.view("alpha", query, &ranked);
            assert_eq!(view.len(), rows, "{kind:?}");
            assert_eq!(view.failed, kind == Refused, "{kind:?}");
            assert!(
                browser.request("alpha", query).is_none(),
                "{kind:?}: the next frame does not ask again"
            );
        }
    }

    #[test]
    fn one_guess_at_a_time_and_none_after_one_failed() {
        let mut browser = Browser::default();
        let query = Query::new("~/").unwrap();
        let first = browser.request("alpha", query).unwrap();
        browser.receive(
            first.ticket,
            Some("alpha"),
            Some(query),
            listed(&["a", "b"]),
        );
        let rows = browser.rank("alpha", query);
        let (version, late) = (browser.version(), Time::default() + Duration::from_secs(9));
        let guess = |browser: &mut Browser, row| {
            let key = (version, 1, 1, row);
            browser.prefetch("alpha", query, &rows, key, Time::default());
            browser.prefetch("alpha", query, &rows, key, late).1
        };
        let held = guess(&mut browser, 0).expect("the first guess");
        assert!(guess(&mut browser, 1).is_none(), "the first still reads");
        assert!(!held.cancel.is_cancelled());
        let busy = failed(ev_live::DirectoryFailure::Transient);
        browser.receive(held.ticket, Some("alpha"), Some(query), busy);
        assert!(
            guess(&mut browser, 1).is_none(),
            "the server may still read"
        );
    }

    fn guess_after_dwell(
        browser: &mut Browser,
        machine: &str,
        query: Query<'_>,
        target: u64,
        row: usize,
    ) -> Option<Request> {
        let rows = browser.rank(machine, query);
        let key = (browser.version(), target, 1, row);
        let (until, _) = browser.prefetch(machine, query, &rows, key, Time::default());
        browser
            .prefetch(machine, query, &rows, key, until.unwrap())
            .1
    }

    #[test]
    fn a_refused_or_busy_guess_does_not_block_the_next_folder() {
        use ev_live::DirectoryFailure::{Busy, Refused};
        for kind in [Refused, Busy] {
            let mut browser = Browser::default();
            let query = Query::new("~/").unwrap();
            let demand = browser.request("alpha", query).unwrap();
            browser.receive(
                demand.ticket,
                Some("alpha"),
                Some(query),
                listed(&["a", "b"]),
            );
            let first = guess_after_dwell(&mut browser, "alpha", query, 1, 0).unwrap();
            browser.receive(first.ticket, Some("alpha"), Some(query), failed(kind));
            let next = guess_after_dwell(&mut browser, "alpha", query, 1, 1);
            assert_eq!(next.as_ref().map(|r| &*r.parent), Some("~/b/"), "{kind:?}");
        }
    }

    #[test]
    fn a_transient_guess_failure_does_not_block_another_machine() {
        let mut browser = Browser::default();
        let query = Query::new("~/").unwrap();
        for machine in ["beta", "alpha"] {
            let demand = browser.request(machine, query).unwrap();
            browser.receive(demand.ticket, Some(machine), Some(query), listed(&["a"]));
        }
        let first = guess_after_dwell(&mut browser, "alpha", query, 1, 0).unwrap();
        browser.receive(
            first.ticket,
            Some("alpha"),
            Some(query),
            failed(ev_live::DirectoryFailure::Transient),
        );
        assert!(browser.request("beta", query).is_none(), "beta is warm");
        let second = guess_after_dwell(&mut browser, "beta", query, 2, 0).unwrap();
        browser.receive(
            second.ticket,
            Some("beta"),
            Some(query),
            failed(ev_live::DirectoryFailure::Transient),
        );
        assert!(
            browser.request("alpha", query).is_none(),
            "alpha is still warm"
        );
        assert!(guess_after_dwell(&mut browser, "alpha", query, 3, 0).is_none());
        let other = Query::new("~/other/").unwrap();
        let demand = browser.request("alpha", other).unwrap();
        browser.receive(demand.ticket, Some("alpha"), Some(other), listed(&[]));
        assert!(guess_after_dwell(&mut browser, "beta", query, 4, 0).is_none());
        assert!(guess_after_dwell(&mut browser, "alpha", query, 5, 0).is_some());
    }

    #[test]
    fn a_guess_that_became_the_demand_is_asked_for_again_when_refused_busy() {
        let mut browser = Browser::default();
        let query = Query::new("~/").unwrap();
        let first = browser.request("alpha", query).unwrap();
        browser.receive(first.ticket, Some("alpha"), Some(query), listed(&["a"]));
        let rows = browser.rank("alpha", query);
        let key = (browser.version(), 1, 1, 0);
        browser.prefetch("alpha", query, &rows, key, Time::default());
        let late = Time::default() + Duration::from_secs(1);
        let guess = browser
            .prefetch("alpha", query, &rows, key, late)
            .1
            .unwrap();
        assert!(guess.speculative);
        let child = Query::new("~/a/").unwrap();
        assert!(browser.request("alpha", child).is_none(), "promoted");
        let busy = failed(ev_live::DirectoryFailure::Busy);
        browser.receive(guess.ticket, Some("alpha"), Some(child), busy);
        let demand = browser.request("alpha", child).expect("asked as a demand");
        assert!(!demand.speculative);
    }
}
