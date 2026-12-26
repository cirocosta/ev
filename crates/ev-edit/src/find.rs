//! Find: literal, case-sensitive search over the document, on a worker.
//!
//! Two ways in, one state. In NORMAL mode `/` opens a prompt in the footer
//! that previews as you type (the cursor jumps to the first match from
//! where you were; Esc puts it back, Enter keeps it and opens the find bar);
//! `n` and `N` step to the next and previous match. Cmd-F opens the find
//! bar, a text field with Prev, Next and Close, whose Enter and Shift-Enter
//! step. A query never matches across a line, and an empty one matches
//! nothing.
//!
//! The worker scans a snapshot in slices, checks for a newer query between
//! slices, and publishes the matches with the revision and query they
//! answer. The view draws matches only for the current revision. The count
//! reads `searching` until the first answer, `no match` for none, and
//! `3 of 12` otherwise. At most [`MAX_MATCHES`] matches are kept.

use std::ops::Range;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};

use ev_host::{Key, KeyEvent, Waker};

use crate::buffer::Snapshot;
use crate::doc::{Document, Mode};

/// Matches kept; a query with more shows the first this many.
pub const MAX_MATCHES: usize = 100_000;

/// The `/` prompt.
#[derive(Clone, Debug)]
pub(crate) struct Prompt {
    pub text: String,
    /// Where the cursor was when the prompt opened.
    pub origin: usize,
}

/// The matches of one query in one revision.
#[derive(Clone, Debug, Default)]
pub struct Results {
    /// The revision searched.
    pub revision: u64,
    /// The query searched.
    pub query: String,
    /// The matches, in order.
    pub ranges: Vec<Range<usize>>,
}

struct Request {
    text: Snapshot,
    revision: u64,
    query: String,
    generation: u64,
}

struct Shared {
    request: Mutex<Option<Request>>,
    wake: Condvar,
    out: Mutex<Option<Results>>,
    generation: AtomicU64,
    stop: AtomicBool,
    waker: Mutex<Option<Waker>>,
}

/// A worker thread with a one-slot inbox: a newer request replaces an older
/// one that has not started, and cancels one that has.
struct Worker {
    shared: Arc<Shared>,
}

impl Worker {
    fn start(waker: Option<Waker>) -> Option<Self> {
        let shared = Arc::new(Shared {
            request: Mutex::new(None),
            wake: Condvar::new(),
            out: Mutex::new(None),
            generation: AtomicU64::new(0),
            stop: AtomicBool::new(false),
            waker: Mutex::new(waker),
        });
        let me = Arc::clone(&shared);
        std::thread::Builder::new()
            .name("ev-edit-find".into())
            .spawn(move || {
                loop {
                    let request = {
                        let mut slot = me.request.lock().unwrap_or_else(PoisonError::into_inner);
                        loop {
                            if me.stop.load(Ordering::Relaxed) {
                                return;
                            }
                            if let Some(r) = slot.take() {
                                break r;
                            }
                            slot = me.wake.wait(slot).unwrap_or_else(PoisonError::into_inner);
                        }
                    };
                    let cancelled = || me.generation.load(Ordering::Relaxed) != request.generation;
                    let ranges =
                        request
                            .text
                            .find_up_to(&request.query, 0, MAX_MATCHES, &cancelled);
                    if cancelled() {
                        continue;
                    }
                    *me.out.lock().unwrap_or_else(PoisonError::into_inner) = Some(Results {
                        revision: request.revision,
                        query: request.query,
                        ranges,
                    });
                    if let Some(w) = me
                        .waker
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .as_ref()
                    {
                        w.wake();
                    }
                }
            })
            .ok()?;
        Some(Self { shared })
    }

    fn ask(&self, text: Snapshot, revision: u64, query: String) {
        let generation = self.shared.generation.fetch_add(1, Ordering::Relaxed) + 1;
        *self
            .shared
            .request
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Request {
            text,
            revision,
            query,
            generation,
        });
        self.shared.wake.notify_one();
    }

    fn cancel(&self) {
        self.shared.generation.fetch_add(1, Ordering::Relaxed);
        *self
            .shared
            .request
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
        *self
            .shared
            .out
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }

    fn has_answer(&self) -> bool {
        self.shared
            .out
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
    }

    fn take(&self) -> Option<Results> {
        self.shared
            .out
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        self.shared.generation.fetch_add(1, Ordering::Relaxed);
        self.shared.wake.notify_all();
    }
}

/// What a find bar's count says.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Count {
    /// No query: nothing.
    Empty,
    /// The answer for this query and revision has not come.
    Searching,
    /// The query matches nothing.
    NoMatch,
    /// The cursor is on match `at` (1-based; 0 before the first jump) of
    /// `of`; `capped` at [`MAX_MATCHES`].
    Matches { at: usize, of: usize, capped: bool },
}

impl Count {
    /// Writes the words into `out` in place of what it held.
    pub fn write(self, out: &mut String) {
        use std::fmt::Write as _;
        out.clear();
        match self {
            Count::Empty => {}
            Count::Searching => out.push_str("searching"),
            Count::NoMatch => out.push_str("no match"),
            Count::Matches { at, of, capped } => {
                let more = if capped { "+" } else { "" };
                let _ = write!(out, "{at} of {of}{more}");
            }
        }
    }
}

/// The search state of a document.
#[derive(Default)]
pub struct Find {
    /// What is searched for.
    pub(crate) query: String,
    /// The query of the last committed search: what `n` repeats.
    pub(crate) committed: String,
    pub(crate) prompt: Option<Prompt>,
    pub(crate) results: Option<Results>,
    /// The match the cursor last jumped to.
    pub(crate) active: Option<usize>,
    /// Matches are drawn and counted.
    pub(crate) visible: bool,
    /// The find bar is open.
    pub(crate) bar_open: bool,
    worker: Option<Worker>,
    /// The (revision, query) of the request in flight or answered.
    asked: Option<(u64, String)>,
    /// A step to take once the answer arrives.
    step_when_ready: Option<bool>,
    /// A jump to the first match from here, once the answer arrives.
    preview_from: Option<usize>,
    waker: Option<Waker>,
}

impl Find {
    /// Sets the waker the worker calls after an answer.
    pub fn set_waker(&mut self, waker: Waker) {
        self.waker = Some(waker);
    }

    /// Drops the matches of a text that another one replaces: its
    /// revisions count from the start again, so they would pass for the
    /// new text's. The worker goes too, with an answer on its way and
    /// the jump that waits for it.
    pub(crate) fn forget_matches(&mut self) {
        self.worker = None;
        self.results = None;
        self.asked = None;
        self.active = None;
        self.preview_from = None;
        self.step_when_ready = None;
    }

    /// Whether the query has matches in `revision`: Previous and Next
    /// have somewhere to go.
    pub fn has_matches(&self, revision: u64) -> bool {
        matches!(&self.results, Some(r)
            if r.query == self.query && r.revision == revision && !r.ranges.is_empty())
    }

    /// What the count says, as a value that is cheap to compare: a host
    /// writes the words ([`Count::write`]) only when it changes.
    pub fn count_state(&self, revision: u64) -> Count {
        if self.query.is_empty() {
            return Count::Empty;
        }
        match &self.results {
            Some(r) if r.query == self.query && r.revision == revision => {
                if r.ranges.is_empty() {
                    Count::NoMatch
                } else {
                    Count::Matches {
                        at: self.active.map_or(0, |i| i + 1),
                        of: r.ranges.len(),
                        capped: r.ranges.len() >= MAX_MATCHES,
                    }
                }
            }
            _ => Count::Searching,
        }
    }

    /// The count for the footer and the bar: `searching`, `no match`,
    /// `3 of 12`, or nothing for an empty query.
    pub fn count(&self, revision: u64) -> String {
        let mut out = String::new();
        self.count_state(revision).write(&mut out);
        out
    }

    /// The matches for the document at `revision`, if known.
    pub fn matches(&self, revision: u64) -> &[Range<usize>] {
        match &self.results {
            Some(r) if r.query == self.query && r.revision == revision && self.visible => &r.ranges,
            _ => &[],
        }
    }

    /// Whether the matches are known for `revision`.
    pub fn results_ready(&self, revision: u64) -> bool {
        self.results
            .as_ref()
            .is_some_and(|r| r.query == self.query && r.revision == revision)
    }

    /// The index of the active match.
    pub fn active(&self) -> Option<usize> {
        self.active
    }

    /// The query.
    pub fn query(&self) -> &str {
        &self.query
    }

    /// The text of the footer's search status: `/query  3 of 12`.
    pub fn status(&self, revision: u64) -> String {
        if self.query.is_empty() || !self.visible {
            String::new()
        } else {
            format!("/{}  {}", self.query, self.count(revision))
        }
    }

    /// Whether the find bar is open.
    pub fn bar_open(&self) -> bool {
        self.bar_open
    }

    /// The `/` prompt's text, while it is open.
    pub fn prompt_text(&self) -> Option<&str> {
        self.prompt.as_ref().map(|p| p.text.as_str())
    }
}

impl Document {
    /// Sets the waker the search worker calls.
    pub fn set_waker(&mut self, waker: Waker) {
        self.find.set_waker(waker);
    }

    /// The search state.
    pub fn find(&self) -> &Find {
        &self.find
    }

    /// Opens the find bar (Cmd-F).
    pub fn open_find_bar(&mut self) {
        self.find.bar_open = true;
        self.find.visible = true;
    }

    /// Closes the find bar and hides the matches.
    pub fn close_find_bar(&mut self) {
        self.find.bar_open = false;
        self.find.visible = false;
        self.find.preview_from = None;
    }

    /// Sets the query from the find bar's text field: the cursor jumps to
    /// the first match at or after where it is.
    pub fn set_find_query(&mut self, query: &str) {
        self.set_find_query_from(query, Some(self.cursor));
    }

    pub(crate) fn set_find_query_from(&mut self, query: &str, from: Option<usize>) {
        if self.find.query == query {
            return;
        }
        let query = query.replace(['\n', '\r'], "");
        self.find.query.clone_from(&query);
        self.find.committed = query;
        self.find.visible = true;
        self.find.active = None;
        self.find.step_when_ready = None;
        self.find.preview_from = from;
        self.find_request();
    }

    /// `n` and `N`, and Next and Prev: goes to the next or previous match
    /// of the committed query.
    pub fn find_step(&mut self, reverse: bool) {
        if self.find.query.is_empty() {
            self.find.query.clone_from(&self.find.committed);
        }
        if self.find.query.is_empty() {
            return;
        }
        self.find.visible = true;
        if self.find_ready() {
            self.jump(reverse, false, self.cursor);
        } else {
            self.find.step_when_ready = Some(reverse);
            self.find_request();
        }
    }

    fn find_ready(&self) -> bool {
        self.find
            .results
            .as_ref()
            .is_some_and(|r| r.query == self.find.query && r.revision == self.buf.revision())
    }

    /// Sends the query to the worker when the answer on hand is not for
    /// this revision and query.
    pub fn find_request(&mut self) {
        if self.find.query.is_empty() {
            if let Some(w) = &self.find.worker {
                w.cancel();
            }
            self.find.results = None;
            self.find.asked = None;
            return;
        }
        if self
            .find
            .asked
            .as_ref()
            .is_some_and(|(rev, q)| *rev == self.buf.revision() && *q == self.find.query)
        {
            return;
        }
        let want = (self.buf.revision(), self.find.query.clone());
        if self.find.worker.is_none() {
            self.find.worker = Worker::start(self.find.waker.clone());
        }
        if let Some(w) = &self.find.worker {
            w.ask(self.buf.snapshot(), want.0, want.1.clone());
        }
        self.find.asked = Some(want);
    }

    /// Takes the worker's answer and applies what waited for it. Returns
    /// whether anything changed.
    pub fn find_poll(&mut self) -> bool {
        let Some(results) = self.find.worker.as_ref().and_then(Worker::take) else {
            return false;
        };
        if results.query != self.find.query {
            return false;
        }
        let current = results.revision == self.buf.revision();
        self.find.results = Some(results);
        if !current {
            return true;
        }
        let cursor = self.cursor;
        self.find.active = self.match_at(cursor);
        if let Some(from) = self.find.preview_from.take() {
            self.jump(false, true, from);
        } else if let Some(reverse) = self.find.step_when_ready.take() {
            self.jump(reverse, false, cursor);
        }
        true
    }

    /// Whether the worker's answer waits to be taken.
    pub fn find_has_answer(&self) -> bool {
        self.find.worker.as_ref().is_some_and(Worker::has_answer)
    }

    /// Keeps the matches current while the text changes.
    pub fn find_maintain(&mut self) {
        if !self.find.query.is_empty() && self.find.visible {
            self.find_request();
        }
    }

    /// The index of the match that contains `at`.
    fn match_at(&self, at: usize) -> Option<usize> {
        let r = self.find.results.as_ref()?;
        let i = r.ranges.partition_point(|m| m.end <= at);
        r.ranges.get(i).filter(|m| m.start <= at).map(|_| i)
    }

    /// Moves the cursor to the next or previous match from `from`. With
    /// `include`, a match starting at `from` counts.
    fn jump(&mut self, reverse: bool, include: bool, from: usize) {
        let Some(r) = &self.find.results else { return };
        let n = r.ranges.len();
        if n == 0 {
            return;
        }
        let i = if reverse {
            let i = r.ranges.partition_point(|m| m.start < from);
            i.checked_sub(1).unwrap_or(n - 1)
        } else {
            let i = if include {
                r.ranges.partition_point(|m| m.start < from)
            } else {
                r.ranges.partition_point(|m| m.start <= from)
            };
            if i == n { 0 } else { i }
        };
        let at = r.ranges[i].start;
        self.find.active = Some(i);
        self.cursor = at;
        self.sel = None;
        self.goal = None;
        self.reveal = true;
        self.clamp_normal();
    }

    // --- the prompt ---

    /// `/`: opens the prompt.
    pub(crate) fn begin_prompt(&mut self) {
        self.visual = None;
        self.find.prompt = Some(Prompt {
            text: String::new(),
            origin: self.cursor,
        });
        self.find.query.clear();
        self.find.results = None;
        self.find.active = None;
        self.find.asked = None;
        self.find.visible = true;
        self.find.preview_from = None;
        self.find.bar_open = false;
    }

    /// A key while the prompt is open: always consumed.
    pub(crate) fn prompt_key(&mut self, k: &KeyEvent) -> bool {
        let name = match k.key {
            Key::Enter => "enter".to_owned(),
            Key::Escape => "escape".to_owned(),
            Key::Backspace => "backspace".to_owned(),
            Key::Up => "up".to_owned(),
            Key::Down => "down".to_owned(),
            Key::Space => " ".to_owned(),
            Key::Char { typed, .. } if !(k.modifiers.meta() || k.modifiers.ctrl()) => {
                typed.to_string()
            }
            _ => return true,
        };
        self.prompt_input(&name)
    }

    /// One key of the prompt by name: a character, `enter`, `escape`,
    /// `backspace`, `up` or `down`.
    pub(crate) fn prompt_input(&mut self, name: &str) -> bool {
        let Some(prompt) = &mut self.find.prompt else {
            return false;
        };
        match name {
            "enter" => self.finish_prompt(false),
            "escape" => self.finish_prompt(true),
            "backspace" => {
                if prompt.text.pop().is_none() {
                    self.finish_prompt(true);
                } else {
                    self.prompt_changed();
                }
            }
            "up" | "down" => {
                self.prompt_changed();
                self.find_step(name == "up");
            }
            text => {
                if text.chars().count() == 1 && !text.contains(['\n', '\r']) {
                    prompt.text.push_str(text);
                    self.prompt_changed();
                }
            }
        }
        true
    }

    fn prompt_changed(&mut self) {
        let Some(p) = &self.find.prompt else { return };
        let (text, origin) = (p.text.clone(), p.origin);
        self.find.query = text;
        self.find.active = None;
        self.find.step_when_ready = None;
        // a failed or empty preview must not keep the last query's jump
        self.cursor = origin;
        self.find.preview_from = Some(origin);
        self.reveal = true;
        self.find_request();
    }

    fn finish_prompt(&mut self, cancel: bool) {
        let Some(prompt) = self.find.prompt.take() else {
            return;
        };
        self.find.preview_from = None;
        if !cancel && !self.find.query.is_empty() && !self.find_ready() {
            // Enter before the answer: the jump happens when it arrives
            self.find.preview_from = Some(prompt.origin);
        }
        if cancel {
            self.find.query.clone_from(&self.find.committed);
            self.cursor = prompt.origin;
            self.find.step_when_ready = None;
            self.find_request();
        } else {
            if self.find.query.is_empty() {
                self.find.query.clone_from(&self.find.committed);
                self.find_request();
            }
            self.find.committed.clone_from(&self.find.query);
            self.find.bar_open = !self.find.query.is_empty();
        }
        self.reveal = true;
        self.clamp_normal();
    }

    /// Escape and Space hide the matches without forgetting the query.
    pub(crate) fn hide_find(&mut self) {
        self.find.visible = false;
    }

    /// The footer's left status: a pending command, or the search.
    pub fn status(&self) -> String {
        if let Some(p) = &self.find.prompt {
            let count = self.find.count(self.buf.revision());
            return if count.is_empty() {
                format!("/{}", p.text)
            } else {
                format!("/{}  {count}", p.text)
            };
        }
        if !self.pending.is_empty() {
            return self.pending.clone();
        }
        if self.mode == Mode::Insert {
            return String::new();
        }
        self.find.status(self.buf.revision())
    }

    /// Waits for the worker's answer to the current query and applies it:
    /// for tests and scripted demos, never for the UI thread of a window.
    pub fn find_wait(&mut self) {
        let t = std::time::Instant::now();
        loop {
            self.find_poll();
            if self.find_ready() || self.find.query.is_empty() {
                return;
            }
            if t.elapsed() > std::time::Duration::from_secs(10) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }
}
