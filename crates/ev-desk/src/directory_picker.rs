//! The Home folder picker. The UI only walks in-memory names.

use std::collections::VecDeque;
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

pub(crate) type Answer = Result<Arc<Listing>, String>;

#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub answer: Answer,
    pub route: Option<ev_live::DirectoryRoute>,
    pub recent: Vec<Arc<str>>,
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
pub(crate) fn recent(snapshot: &ev_live::DirectorySnap, machine: &str) -> Vec<Arc<str>> {
    let mut paths: Vec<(i64, Arc<str>)> = Vec::with_capacity(SHOWN_RECENT);
    for row in snapshot.rows.iter() {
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
}

struct Flight {
    ticket: u64,
    machine: Arc<str>,
    parent: Arc<str>,
    cancel: CancellationToken,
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
}

#[derive(Default)]
pub(crate) struct Browser {
    cache: VecDeque<Cached>,
    flight: Option<Flight>,
    child: Option<Flight>,
    dwell: Option<Dwell>,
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
        self.flight = Some(new_flight(machine, query.parent.into()));
        self.flight.as_ref().map(Flight::request)
    }

    pub fn cancel(&mut self) {
        self.flight = None;
        self.child = None;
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
    /// highlighted. The warm timing path makes no child path strings.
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
            self.child = None;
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
            self.child = None;
        }
        if now < dwell.until {
            return (Some(dwell.until), None);
        }
        if dwell.until == Time::default() {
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
        self.child = Some(new_flight(machine, path));
        (None, self.child.as_ref().map(Flight::request))
    }

    pub fn receive(
        &mut self,
        ticket: u64,
        machine: Option<&str>,
        query: Option<Query<'_>>,
        reply: Reply,
    ) {
        let selected = self.flight.as_ref().is_some_and(|f| f.ticket == ticket);
        let flight = if selected {
            self.flight.take()
        } else if self.child.as_ref().is_some_and(|f| f.ticket == ticket) {
            self.child.take()
        } else {
            return;
        }
        .expect("matching flight");
        if machine != Some(flight.machine.as_ref())
            || query.is_none_or(|q| selected && q.parent != &*flight.parent)
            || !reply.is_current()
            || (!selected && reply.answer.is_err())
        {
            return;
        }
        // A fast reply from the replacement endpoint may arrive before
        // the next declaration. Retire old hit identities first.
        self.invalidate();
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
        self.cache.push_back(Cached {
            machine: flight.machine,
            parent: flight.parent,
            reply,
            at: Instant::now(),
        });
        if selected {
            self.version = self.version.wrapping_add(1);
        }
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
            .map_or(&[][..], |row| row.reply.recent.as_slice());
        let note = match answer {
            Some(Ok(list)) if list.truncated => {
                Some("Partial list. Tab completion is unavailable.")
            }
            Some(Ok(_)) => None,
            Some(Err(error)) => Some(error.as_str()),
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

fn new_flight(machine: &str, parent: Arc<str>) -> Flight {
    let cancel = CancellationToken::new();
    Flight {
        ticket: NEXT.fetch_add(1, Ordering::Relaxed),
        machine: machine.into(),
        parent,
        _guard: cancel.clone().drop_guard(),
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
        }
    }
}

#[derive(Debug, Default)]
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
                u8::from(name.len() != prefix.len())
            } else if word_start(bytes, prefix.as_bytes()) {
                2
            } else if subsequence(bytes, prefix.as_bytes()) {
                3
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

impl<'a> View<'a> {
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
        self.list?.name(name)?.get(..len)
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
                recent: Vec::new(),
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
                recent: Vec::new(),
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
            recent: Vec::new(),
        };
        for stale in [
            Ok(Arc::new(listing(&["alpha-folder"], false))),
            Err("alpha's folder is unreadable".to_owned()),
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
                recent: Vec::new(),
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
                recent: Vec::new(),
                route: None,
            },
        );
        browser.receive(
            next.ticket,
            Some("beta"),
            Some(current),
            Reply {
                answer: Ok(Arc::new(listing(&["current"], false))),
                recent: Vec::new(),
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
}
