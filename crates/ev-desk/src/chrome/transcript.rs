//! The Transcript view: a session's journal line by line, and what each
//! model request had of it.
//!
//! Two lists of one selection. **Context** is one request, as an ordered
//! list of what it had, then what it could have had and did not. **Journal**
//! is every line, with what it is to that request. The selected line shows
//! below the list, as words or as JSON. The lines are the journal's own
//! bytes, and what a request had comes from the server's fold
//! ([`ev_live::journal`]): the page works nothing out itself.

mod detail;
mod rows;

use std::fmt::Write as _;

use ev_draw::color::Paint;
use ev_draw::geom::Point;
use ev_host::{Cursor, Event, Key, KeyState, Modifiers};
use ev_live::SessionKey;
use ev_live::journal::{self, Journal, JournalPage, JournalReader, Mark, bytes_text, grouped};
use ev_ui::{
    Align, Anchor, Edges, Id, Role, Side, Sizing, Style, TextFieldState, TextFieldStyle, Ui,
};

use super::controls::{self, Button, IconButton, Kind, button, segmented};
use super::page_shell::typed;
use super::popup::Popup;
use super::search;
use crate::icons::{FloatMarks, Icon, Mark as IconMark};
use crate::theme::{Styles, Type, bleed, height, role, space};
use rows::{ROW, Row};

const SPLITTER: f32 = 11.0;
const LIST_MIN: f32 = 3.0 * ROW + 2.0 * space::S8;
const DETAIL_MIN: f32 = 176.0;
const DETAIL_INITIAL: f32 = 224.0;
/// The page's text edge.
const EDGE: f32 = space::S16;
/// The strip of requests: a bar for each, or for a few that follow each
/// other when there are more than fit. The target is wider than the bar.
const BAR: f32 = 8.0;
const TARGET: f32 = 12.0;
const BARS: f32 = height::SMALL;
const STACK_REQUESTS: f32 = 500.0;

/// Which of the two lists shows.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Lens {
    Context,
    Journal,
}

/// Which lines the Journal shows.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Filter {
    All,
    Sent,
    NotSent,
}

/// Where the page's contents are.
pub enum Load {
    /// The first page is out, or more follow.
    Reading,
    Ready,
    /// The data plane said why there is nothing, or no more: the sentence
    /// the page shows, made once.
    Failed(String),
}

/// The line that shows, and which part of it.
type Picked = (u64, Option<usize>);

/// What of the rows there are still holds.
enum Kept {
    /// All of them; lines came after this many.
    Appended(usize),
    /// Those that the longer search still finds.
    Narrowed,
}

/// What the lists were made from.
struct Made {
    lens: Lens,
    filter: Filter,
    request: Option<usize>,
    lines: usize,
    requests: usize,
    revision: u64,
    query: String,
}

/// The journal's find field, while it shows.
#[derive(Default)]
struct Find {
    field: TextFieldState,
    /// The field takes the keyboard when it next shows.
    focus: bool,
}

/// The request number being edited, not yet applied to the view.
struct RequestEdit {
    field: TextFieldState,
    focus: bool,
    error: Option<(usize, String)>,
}

/// The selected line's words, made when it is selected.
#[derive(Default)]
struct Detail {
    made: Option<(Picked, bool, bool, Option<usize>, Lens, usize)>,
    /// How many lines the text had room for.
    lines: u32,
    title: String,
    kind: String,
    facts: String,
    place: String,
    mark: Option<Mark>,
    sealed: bool,
    /// The conversation has a row for the line.
    told: bool,
    /// Its text is prose, not output or data.
    prose: bool,
    text: String,
    field: TextFieldState,
}

/// The page of one session.
// independent facts of the view, not a state machine
#[allow(clippy::struct_excessive_bools)]
pub struct Page {
    pub session: SessionKey,
    pub load: Load,
    journal: Journal,
    /// Away while a page of lines is read.
    reader: Option<Box<JournalReader>>,
    /// The incarnation the lines are of.
    pub(crate) incarnation: Option<String>,
    /// Names the reads of this journal: the answer to another is dropped.
    pub(crate) epoch: u64,
    /// The snapshot's line that a read last ended at.
    ended_at: u64,
    /// The session's line when the page was last opened: it has not read
    /// all the reader asked for before that.
    upto: u64,
    /// The session's connection dropped since the last read that could work.
    cut: bool,
    /// From which line on the requests are not known, and why.
    doubt: Option<String>,
    lens: Lens,
    filter: Filter,
    request: Option<usize>,
    request_edit: Option<RequestEdit>,
    /// The turn the page was opened on, until its request is known.
    turn: Option<u32>,
    /// The request shown is the last one, and stays it.
    follow: bool,
    picked: Option<Picked>,
    /// The reader chose the line, or the page has shown it whole: until
    /// then the best line to open on is not known.
    held: bool,
    /// The reader picked the line: a step to another request keeps it.
    chose: bool,
    /// The reader went to another request and its rows are not made yet.
    stepped: bool,
    find: Option<Find>,
    /// The find field's words, in lower case.
    query: String,
    /// The viewport used to declare the virtual list last frame.
    viewport: f32,
    /// The previous frame's list offset, after any explicit reveal.
    #[cfg(target_os = "macos")]
    list_offset: f32,
    #[cfg(target_os = "macos")]
    pub(crate) list_scroller: Option<Id>,
    /// The reader's chosen height before any viewport clamp.
    detail_height: f32,
    /// The displayed height when a splitter drag began.
    detail_drag: Option<f32>,
    raw: bool,
    whole: bool,
    made: Option<Made>,
    rows: Vec<Row>,
    /// The journal's lines the request had, whole and in part.
    had: (u64, u64),
    /// "6 of 20 lines sent" for the current request.
    count: String,
    bars: Bars,
    /// "2 of 5" while the find field has words, and what an empty list
    /// says: written again in place, so that a steady frame allocates
    /// nothing.
    matched: String,
    none: String,
    /// "Request 2 of 18", and what it cost.
    head: (String, String),
    /// The list takes the keyboard when it shows.
    grab: bool,
    /// Scroll so that the selected row shows.
    reveal: bool,
    detail: Detail,
}

/// The bars of the request strip.
#[derive(Default)]
struct Bars {
    /// The requests and how many share a bar when these were made.
    made: Option<(u64, usize, usize)>,
    all: Vec<Bar>,
    /// The most input a request had.
    most: i64,
}

struct Bar {
    first: usize,
    input: i64,
    words: String,
}

/// What the reader did in the page this frame.
#[derive(Default)]
pub struct Out {
    /// The list moved before this frame applied its selection reveal.
    #[cfg(target_os = "macos")]
    pub scrolled: bool,
    /// Show this journal line in the conversation.
    pub show: Option<u64>,
    /// Put this on the clipboard, after the event that asked for it.
    pub copy: Option<(String, usize)>,
    /// Read again after a failure.
    pub retry: bool,
    /// Go back to the conversation.
    pub leave: bool,
    /// The first mark the page declared and the node that clips them.
    pub marks: Option<(usize, Id)>,
}

impl Page {
    /// The page of `session` with no line read. `turn` opens it on the
    /// context of that turn's first request; none, on the journal.
    pub fn new(session: SessionKey, turn: Option<u32>) -> Self {
        Self {
            session,
            load: Load::Reading,
            journal: Journal::default(),
            reader: Some(Box::default()),
            incarnation: None,
            epoch: 0,
            ended_at: 0,
            upto: 0,
            cut: false,
            doubt: None,
            lens: if turn.is_some() {
                Lens::Context
            } else {
                Lens::Journal
            },
            filter: Filter::All,
            request: None,
            request_edit: None,
            turn,
            follow: turn.is_none(),
            picked: None,
            held: false,
            chose: false,
            stepped: false,
            find: None,
            query: String::new(),
            viewport: 0.0,
            #[cfg(target_os = "macos")]
            list_offset: 0.0,
            #[cfg(target_os = "macos")]
            list_scroller: None,
            detail_height: DETAIL_INITIAL,
            detail_drag: None,
            raw: false,
            whole: false,
            made: None,
            rows: Vec::new(),
            had: (0, 0),
            count: String::new(),
            bars: Bars::default(),
            matched: String::new(),
            none: String::new(),
            head: (String::new(), String::new()),
            grab: false,
            reveal: false,
            detail: Detail::default(),
        }
    }

    /// Shows the context of turn `turn`, or the journal, of a session that
    /// is at line `seq`. A page off screen reads nothing, so the turn can be
    /// in lines it does not have yet: it waits for them.
    pub fn open(&mut self, turn: Option<u32>, seq: u64) {
        self.lens = if turn.is_some() {
            Lens::Context
        } else {
            Lens::Journal
        };
        self.follow = turn.is_none();
        self.turn = turn;
        self.request = None;
        self.request_edit = None;
        self.upto = seq;
        if matches!(self.load, Load::Ready) && self.reached() < seq {
            self.load = Load::Reading;
        }
        self.picked = None;
        self.held = false;
        self.chose = false;
        self.drop_find();
        self.made = None;
        self.settle();
    }

    /// Opens the journal on a recorded answer, even before its page arrives.
    pub(crate) fn open_line(&mut self, incarnation: String, line: u64, seq: u64) {
        if self
            .incarnation
            .as_ref()
            .is_some_and(|old| old != &incarnation)
        {
            self.restart();
        }
        self.incarnation = Some(incarnation);
        self.open(None, seq);
        self.filter = Filter::All;
        self.picked = Some((line, None));
        self.held = true;
        self.chose = true;
        self.reveal = true;
    }

    /// Says why the lines up to `seq` cannot be read, when some are missing
    /// and no read of them is out.
    pub(crate) fn refuse(&mut self, seq: u64, why: &str) {
        let waits = matches!(self.load, Load::Reading) || self.behind(seq);
        // asked in each frame: only the first writes the words
        if waits && self.reader.is_some() {
            self.fail(why);
        }
    }

    fn fail(&mut self, why: &str) {
        self.load = Load::Failed(format!("Could not read the journal: {why}"));
    }

    /// Reads on after a failure, from the last line it has.
    pub(crate) fn resume(&mut self) {
        if matches!(self.load, Load::Failed(_)) {
            self.load = Load::Reading;
        }
    }

    /// Notes whether the session is reachable: a failure is tried again
    /// once it is back.
    pub(crate) fn reachable(&mut self, up: bool) {
        if !up {
            self.cut = true;
        } else if std::mem::take(&mut self.cut) {
            self.resume();
        }
    }

    /// Forgets every line: they are of another incarnation, or a read
    /// failed and starts over.
    pub(crate) fn restart(&mut self) {
        self.epoch += 1;
        self.journal = Journal::default();
        self.reader = Some(Box::default());
        self.load = Load::Reading;
        self.ended_at = 0;
        self.upto = 0;
        self.doubt = None;
        self.request = None;
        self.grab |= self.request_edit.take().is_some();
        self.follow = self.turn.is_none();
        self.bars = Bars::default();
        self.picked = None;
        self.held = false;
        self.chose = false;
        self.made = None;
        self.detail = Detail::default();
    }

    /// Opens the journal's find field, or gives it the keyboard again.
    pub(crate) fn search(&mut self) {
        self.request_edit = None;
        self.lens = Lens::Journal;
        let find = self.find.get_or_insert_default();
        find.focus = true;
        let end = find.field.text().len();
        find.field.select(0, end);
    }

    /// What the find field holds, while it shows.
    pub fn searched(&self) -> Option<&str> {
        self.find.as_ref().map(|find| find.field.text())
    }

    fn drop_find(&mut self) {
        self.find = None;
        self.query.clear();
    }

    /// Escape from the list: dismiss the number editor before search.
    fn escape(&mut self) -> bool {
        self.request_edit.take().is_some() || self.escape_find()
    }

    /// Escape within find clears the query, then closes the empty field.
    fn escape_find(&mut self) -> bool {
        let Some(find) = &mut self.find else {
            return false;
        };
        if find.field.text().is_empty() {
            self.drop_find();
            self.grab = true;
        } else {
            find.field.set_text("");
            find.focus = true;
            self.query.clear();
        }
        self.reveal = true;
        true
    }

    /// The reader, when the session, at line `seq`, has lines the page has
    /// not read and none are on their way.
    pub(crate) fn take_reader(&mut self, seq: u64) -> Option<Box<JournalReader>> {
        if !self.behind(seq) {
            return None;
        }
        self.reader.take()
    }

    /// Whether the session, at line `seq`, has lines to read.
    pub(crate) fn behind(&self, seq: u64) -> bool {
        self.reader.is_some() && !matches!(self.load, Load::Failed(_)) && self.reached() < seq
    }

    /// The session's line that the page has read up to.
    fn reached(&self) -> u64 {
        self.journal.last_seq().max(self.ended_at)
    }

    /// Takes a page of lines that was read while the session was at `seq`.
    pub(crate) fn read(
        &mut self,
        reader: Box<JournalReader>,
        page: Result<JournalPage, String>,
        seq: u64,
    ) {
        self.reader = Some(reader);
        match page {
            Ok(page) => {
                if page.is_empty() {
                    self.ended_at = seq;
                    // Reconcile the selection even when EOF added no rows.
                    self.made = None;
                }
                self.journal.extend(page);
                if self.doubt.is_none()
                    && let Some((line, why)) = self.journal.unsure()
                {
                    self.doubt = Some(format!(
                        "What the model had from line {line} on is not known: {why}"
                    ));
                }
                if self.reached() >= seq.max(self.upto) {
                    self.load = Load::Ready;
                }
                self.settle();
            }
            Err(why) => self.fail(&why),
        }
    }

    pub fn journal(&self) -> &Journal {
        &self.journal
    }

    pub fn lens(&self) -> Lens {
        self.lens
    }

    /// The request the lists are of, from 0.
    pub fn request(&self) -> Option<usize> {
        self.request
    }

    /// The line that shows below the list.
    pub fn picked(&self) -> Option<u64> {
        self.picked.map(|(seq, _)| seq)
    }

    /// Where the selected line is in the request, and its time and sizes,
    /// in the words that show.
    pub fn told(&self) -> (&str, &str) {
        (&self.detail.place, &self.detail.facts)
    }

    /// Picks the request and the line that show, from what is known now.
    fn settle(&mut self) {
        if let Some(turn) = self.turn {
            let whole = matches!(self.load, Load::Ready);
            let known = self
                .journal
                .first_of_turn(turn)
                .filter(|&at| whole || self.journal.requests()[at].turn == turn);
            if let Some(at) = known {
                // a turn that runs has no request until the first reply
                // comes: the one before it shows, and the page waits
                if self.journal.requests()[at].turn == turn {
                    self.turn = None;
                }
                self.reveal |= self.request != known;
                self.request = known;
            }
        } else if self.follow || self.request.is_none() {
            self.request = self.journal.requests().len().checked_sub(1);
        }
    }

    /// Shows request `at`.
    fn choose(&mut self, at: usize) {
        debug_assert!(at < self.journal.requests().len());
        self.request_edit = None;
        self.stepped = self.request != Some(at);
        self.reveal |= self.stepped;
        self.request = Some(at);
        self.turn = None;
        self.follow = at + 1 == self.journal.requests().len();
    }

    fn edit_request(&mut self, at: usize) {
        let mut field = TextFieldState::new();
        field.set_text(&grouped((at + 1) as u64));
        field.select(0, field.text().len());
        self.request_edit = Some(RequestEdit {
            field,
            focus: true,
            error: None,
        });
    }

    /// Makes the rows and the words above them, when what they are made
    /// from changed. New lines and a narrower search work on the rows there
    /// are: a long journal takes too long to go through for each.
    fn make(&mut self) {
        let (lines, requests) = (self.journal.lines().len(), self.journal.requests().len());
        let revision = self.journal.revision();
        let same_list = self.made.as_ref().is_some_and(|made| {
            (made.lens, made.filter, made.request) == (self.lens, self.filter, self.request)
                && (made.requests, made.revision) == (requests, revision)
        });
        // compared before a copy is made: a steady frame allocates nothing
        let kept = match &self.made {
            Some(made) if same_list && made.query == self.query => {
                if made.lines == lines {
                    return;
                }
                Some(Kept::Appended(made.lines))
            }
            // whatever holds the new words held the old ones
            Some(made) if same_list && made.lines == lines && self.query.contains(&made.query) => {
                Some(Kept::Narrowed)
            }
            _ => None,
        };
        let made = Made {
            lens: self.lens,
            filter: self.filter,
            request: self.request,
            lines,
            requests,
            revision,
            query: self.query.clone(),
        };
        match (self.lens, kept) {
            // a request's context has no line recorded after its reply
            (Lens::Context, Some(Kept::Appended(_))) => {}
            (Lens::Context, _) => {
                self.rows = self
                    .request
                    .map(|at| rows::context(&self.journal, at))
                    .unwrap_or_default();
            }
            (Lens::Journal, Some(Kept::Appended(from))) => self.journal_rows(from),
            (Lens::Journal, Some(Kept::Narrowed)) => {
                // both are in the journal's order
                let (mut lines, query) = (self.journal.lines().iter(), &self.query);
                self.rows.retain(|row| {
                    let line = row
                        .pick()
                        .and_then(|(seq, _)| lines.find(|line| line.seq == seq));
                    line.is_some_and(|line| line.matches(query))
                });
            }
            (Lens::Journal, None) => self.journal_rows(0),
        }
        let request = self.request.and_then(|at| self.journal.requests().get(at));
        self.head = match (self.request, request) {
            (Some(at), Some(request)) => (
                format!(
                    "Request {} of {}",
                    grouped((at + 1) as u64),
                    grouped(self.journal.requests().len() as u64)
                ),
                rows::cost(&self.journal, at, request),
            ),
            _ => (String::new(), String::new()),
        };
        // the pick stays while its line is in the list; a step to another
        // request moves a pick that the reader did not make
        let stepped = std::mem::take(&mut self.stepped);
        let stays = self.held && (self.chose || !stepped);
        let listed = self.picked_row().is_some();
        // An explicit line can still arrive after a failed read is retried.
        let missing = stays
            && self.chose
            && !listed
            && self.lens == Lens::Journal
            && self
                .picked()
                .is_some_and(|seq| self.journal.line(seq).is_none());
        let waiting = missing && !matches!(self.load, Load::Ready);
        // A filtered list with no rows normally keeps its pick.
        if !waiting && (!stays || !listed) && (!self.rows.is_empty() || missing) {
            let same = self
                .picked
                .filter(|_| stays)
                .and_then(|(seq, _)| self.rows.iter().find_map(|row| row.of(seq)));
            self.chose &= same.is_some();
            let new = || {
                self.rows
                    .iter()
                    .find(|row| row.is_new())
                    .and_then(Row::pick)
            };
            let first = || self.rows.iter().find_map(Row::pick);
            let last = || self.rows.iter().rev().find_map(Row::pick);
            self.picked = same.or_else(|| match self.lens {
                Lens::Context => new().or_else(first),
                Lens::Journal if !self.query.is_empty() => first(),
                Lens::Journal if stepped => new().or_else(last),
                Lens::Journal => last(),
            });
            self.reveal = true;
        }
        self.held |= matches!(self.load, Load::Ready);
        self.made = Some(made);
    }

    /// Adds the rows of the journal's lines from `from` on that the filter
    /// and the search keep, and counts those the request had. From 0, the
    /// rows are made anew.
    fn journal_rows(&mut self, from: usize) {
        if from == 0 {
            self.rows.clear();
            self.had = (0, 0);
        }
        let request = self.request.and_then(|at| self.journal.requests().get(at));
        let keep = |mark: Option<Mark>| {
            let sent = matches!(mark, Some(Mark::Sent | Mark::Part));
            match self.filter {
                Filter::All => true,
                Filter::Sent => sent,
                Filter::NotSent => !sent,
            }
        };
        let before = self
            .request
            .and_then(|at| at.checked_sub(1))
            .and_then(|at| self.journal.requests().get(at));
        let (mut sent, mut partly) = self.had;
        for line in &self.journal.lines()[from..] {
            let mark = request.map(|request| self.journal.mark(line, request));
            sent += u64::from(mark == Some(Mark::Sent));
            partly += u64::from(mark == Some(Mark::Part));
            if keep(mark) && (self.query.is_empty() || line.matches(&self.query)) {
                let status = self
                    .request
                    .map(|at| self.journal.status(line, at))
                    .unwrap_or_default();
                let new = mark == Some(Mark::Sent)
                    && before.is_none_or(|before| self.journal.mark(line, before) != Mark::Sent);
                self.rows.push(rows::line(line, mark, status, new));
            }
        }
        self.had = (sent, partly);
        let total = grouped(self.journal.lines().len() as u64);
        self.count = match self.request {
            Some(_) => {
                let mut words = format!("{} of {total} lines sent", grouped(sent));
                if partly > 0 {
                    // writing to a string cannot fail
                    let _ = write!(words, ", {} partly", grouped(partly));
                }
                words
            }
            None => format!("{total} lines"),
        };
    }

    /// Makes the selected line's words, when it or the request changed.
    fn describe(&mut self) {
        let Some(picked) = self.picked else {
            self.detail = Detail::default();
            return;
        };
        // a later line can change the sentence: a queued input is delivered
        let lines = self.journal.lines().len();
        let made = (picked, self.raw, self.whole, self.request, self.lens, lines);
        if self.detail.made == Some(made) {
            return;
        }
        let Some(line) = self.journal.line(picked.0) else {
            self.detail = Detail::default();
            return;
        };
        let request = self.request.and_then(|at| self.journal.requests().get(at));
        let old = self.detail.made;
        self.detail.mark = request.map(|request| self.journal.mark(line, request));
        self.detail.told = matches!(
            line.role,
            journal::Role::Record
                | journal::Role::Input
                | journal::Role::Shell
                | journal::Role::Checkpoint
        );
        let tool = picked
            .1
            .and_then(|part| line.parts.get(part))
            .is_some_and(|part| &*part.label == "Tool call");
        self.detail.prose =
            !self.raw && !tool && matches!(&*line.kind, "message user" | "message assistant");
        self.detail.title = format!("Line {}", line.seq);
        self.detail.kind = line.kind.to_string();
        // the context's rows with no part are what the request did not have
        let absent = self
            .request
            .filter(|_| self.lens == Lens::Context && picked.1.is_none())
            .and_then(|at| {
                let mut absent = self.journal.absent(at).into_iter();
                absent.find(|absent| absent.seq == picked.0)
            });
        let sent: u64 = self
            .request
            .filter(|_| absent.is_none() && self.detail.mark == Some(Mark::Sent))
            .map_or(0, |at| {
                self.journal
                    .items(at)
                    .iter()
                    .filter(|item| {
                        item.seq == line.seq && picked.1.is_none_or(|part| part == item.part)
                    })
                    .filter_map(|item| line.parts.get(item.part))
                    .map(|part| u64::from(part.bytes))
                    .sum()
            });
        let mut facts = vec![crate::zone::local(line.time, "%H:%M:%S").clone()];
        if sent > 0 {
            facts.push(format!("{} sent", bytes_text(sent)));
        }
        facts.push(format!(
            "{} recorded line",
            bytes_text(line.text.len() as u64)
        ));
        self.detail.facts = facts.join(" \u{b7} ");
        self.detail.place = match absent {
            Some(absent) => absent.note,
            None => self
                .request
                .map_or_else(String::new, |at| self.journal.place(line, at)),
        };
        if old.is_none_or(|old| (old.0, old.1, old.2) != (picked, self.raw, self.whole)) {
            self.detail.sealed = line.sealed();
            self.detail.text = if self.raw {
                line.json(self.whole)
            } else {
                line.readable(picked.1)
            };
            self.detail.field = TextFieldState::new();
            self.detail.field.set_text(&self.detail.text);
            self.detail.field.select(0, 0);
        }
        self.detail.made = Some(made);
    }

    /// Moves the pick by `by` rows that can be picked.
    fn step(&mut self, by: isize) {
        let at = self.picked_row();
        let mut last = at;
        let mut next = at.unwrap_or(0);
        let mut left = by.unsigned_abs();
        while left > 0 {
            let Some(to) = next.checked_add_signed(by.signum()) else {
                break;
            };
            let Some(row) = self.rows.get(to) else {
                break;
            };
            next = to;
            if row.pick().is_some() {
                last = Some(to);
                left -= 1;
            }
        }
        if let Some(pick) = last.and_then(|at| self.rows[at].pick()) {
            self.picked = Some(pick);
            self.held = true;
            self.chose = true;
            self.reveal = true;
        }
    }

    fn picked_row(&self) -> Option<usize> {
        let picked = self.picked?;
        if self.lens == Lens::Journal {
            // the records endpoint returns lines in sequence order, which
            // filtering preserves. each Journal row has exactly one pick.
            self.rows
                .binary_search_by_key(&Some(picked), Row::pick)
                .ok()
        } else {
            self.rows.iter().position(|row| row.is(picked))
        }
    }

    /// Goes to the next match, or the one before, around the ends. Only the
    /// journal has a find field, and each of its rows is a match.
    fn jump(&mut self, forward: bool) {
        let pick = match_in_direction(self.rows.len(), self.picked_row(), forward)
            .and_then(|at| self.rows[at].pick());
        let Some(pick) = pick else {
            return;
        };
        self.picked = Some(pick);
        self.held = true;
        self.chose = true;
        self.reveal = true;
    }

    /// Writes how many lines the find field's words are in.
    fn count_matches(&mut self) {
        self.matched.clear();
        if self.query.is_empty() {
            return;
        }
        let (total, at) = (self.rows.len(), self.picked_row());
        let _ = if total == 0 {
            self.matched.write_str("No matches")
        } else {
            match at {
                Some(at) => write!(self.matched, "{} of {total}", at + 1),
                None => write!(self.matched, "{total}"),
            }
        };
    }

    /// Makes the strip's bars again when a request was added or the
    /// number that share a bar changed.
    fn draw_bars(&mut self, each: usize) {
        let requests = self.journal.requests();
        let last = requests.last().map_or(0, |r| r.usage.input_tokens);
        let made = Some((last.unsigned_abs(), requests.len(), each));
        if self.bars.made == made {
            return;
        }
        let input = |request: &ev_live::journal::ModelRequest| request.usage.input_tokens;
        self.bars = Bars {
            made,
            most: requests.iter().map(input).max().unwrap_or(0).max(1),
            all: requests
                .chunks(each)
                .enumerate()
                .map(|(at, some)| {
                    let first = at * each;
                    let input = some.iter().map(input).max().unwrap_or(0);
                    let tokens = grouped(input.unsigned_abs());
                    let words = if some.len() > 1 {
                        let last = first + some.len();
                        format!(
                            "Requests {}-{last} \u{b7} up to {tokens} input tokens",
                            first + 1
                        )
                    } else {
                        format!("Request {} \u{b7} {tokens} input tokens", first + 1)
                    };
                    Bar {
                        first,
                        input,
                        words,
                    }
                })
                .collect(),
        };
    }
}

/// Declares the page, `width` wide; `grab` gives the list the keyboard.
pub fn show(
    ui: &mut Ui,
    styles: &Styles,
    marks: &mut Vec<IconMark>,
    floats: &mut FloatMarks,
    page: &mut Page,
    width: f32,
    grab: bool,
) -> Out {
    let mut out = Out {
        marks: Some((marks.len(), ui.scoped(Id::new("transcript-page")))),
        ..Out::default()
    };
    page.grab |= grab;
    page.make();
    let shell = Style::column().size(Sizing::GROW, Sizing::GROW);
    ui.container(Id::new("transcript-page"), &shell, |ui| {
        header(ui, styles, marks, page, width);
        // what the header chose shows in this frame
        page.make();
        rule(ui, "head-line");
        // a filter or a search with nothing in it keeps its controls
        let lines = page.lens == Lens::Journal && !page.journal.lines().is_empty();
        if page.rows.is_empty() && !lines {
            page.detail_drag = None;
            empty(ui, styles, page, &mut out);
            return;
        }
        failed(ui, styles, page, &mut out);
        let body = Id::new("transcript-body");
        let room = ui.rect(body).map_or_else(
            || {
                ui.request_frame();
                0.0
            },
            |rect| rect.h,
        );
        let fill = Style::column().size(Sizing::GROW, Sizing::GROW).clip();
        ui.container(body, &fill, |ui| {
            let side = Style::column().size(Sizing::GROW, Sizing::GROW);
            ui.container(Id::new("transcript-side"), &side, |ui| {
                if page.lens == Lens::Journal {
                    filters(ui, styles, page);
                    page.make();
                }
                let room = Style::column().size(Sizing::GROW, Sizing::GROW);
                ui.container(Id::new("found"), &room, |ui| {
                    // the find bar floats in a strip of its own
                    if page.find.is_some() {
                        let strip = Sizing::Fixed(search::REVEAL_INSET);
                        ui.spacer(Sizing::Fixed(0.0), strip);
                    }
                    list(ui, styles, page, &mut out);
                });
                // the bar is clipped by all under the filters, so that
                // its shadow has room
                find(ui, styles, floats, page, width);
                page.make();
            });
            if page.rows.iter().all(|row| row.pick().is_none()) {
                page.detail_drag = None;
                return;
            }
            page.describe();
            if page.detail.made.is_none() {
                page.detail_drag = None;
                return;
            }
            let tall = splitter(ui, page, room);
            detail::show(ui, styles, marks, page, tall, &mut out);
        });
    });
    out
}

/// Over lines that stay: why the page is not up to date, and Retry; or
/// from where on its requests are not known.
fn failed(ui: &mut Ui, styles: &Styles, page: &Page, out: &mut Out) {
    let (why, retry) = match (&page.load, &page.doubt) {
        (Load::Failed(why), _) => (why, true),
        (_, Some(doubt)) => (doubt, false),
        _ => return,
    };
    let row = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::STRIP))
        .padding(Edges {
            left: EDGE,
            right: EDGE,
            ..Edges::default()
        })
        .gap(space::S8)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("transcript-failed"), &row, |ui| {
        let words = Style::row().size(Sizing::GROW, Sizing::FIT);
        ui.container(Id::new("why"), &words, |ui| {
            let quiet = typed(styles, Type::LABEL, role::TEXT_2);
            ui.label_truncated(Id::new("t"), why, &quiet);
        });
        if retry {
            let retry = Button::new(Kind::Secondary, "Retry");
            out.retry |= button(ui, styles, None, Id::new("retry"), retry);
        }
    });
}

/// The in-flow grip after the list. Returns the detail's displayed height.
fn splitter(ui: &mut Ui, page: &mut Page, room: f32) -> f32 {
    let grip = Id::new("transcript-divider");
    let controls = if page.lens == Lens::Journal {
        height::STRIP
    } else {
        0.0
    } + if page.find.is_some() {
        search::REVEAL_INSET
    } else {
        0.0
    };
    let band = (room - controls).clamp(0.0, SPLITTER);
    let panes = (room - controls - band).max(0.0);
    // below the combined minima, share the shortage between the panes
    let min = DETAIL_MIN.min(panes * DETAIL_MIN / (LIST_MIN + DETAIL_MIN));
    let max = (panes - LIST_MIN).max(min);
    let mut style = Style::row()
        .size(Sizing::GROW, Sizing::Fixed((band - 1.0).max(0.0)))
        .cursor(Cursor::ResizeVertical);
    if page.detail_drag.is_some() || ui.hovered() == Some(ui.scoped(grip)) {
        style = style.fill(Paint::indexed(role::FILL_2));
    }
    if let Some(drag) = ui.drag_handle(grip, &style).drag() {
        let displayed = page.detail_height.clamp(min, max);
        let start = *page.detail_drag.get_or_insert(displayed);
        // A resize during capture can change the clamp without moving the pointer.
        if drag.delta.y.abs() > 0.0 {
            let tall = (start + (drag.start.y - drag.current.y)).clamp(min, max);
            if tall.to_bits() != displayed.to_bits() {
                page.detail_height = tall;
            }
        }
        if drag.ended {
            page.detail_drag = None;
        }
    } else {
        page.detail_drag = None;
    }
    if band >= 1.0 {
        rule(ui, "side-line");
    }
    page.detail_height.clamp(min, max)
}

/// A line between two parts of the page.
fn rule(ui: &mut Ui, id: &'static str) {
    let style = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(1.0))
        .fill(Paint::indexed(role::LINE));
    ui.container(Id::new(id), &style, |_| {});
}

/// The two lists, the request and what it cost.
fn header(ui: &mut Ui, styles: &Styles, marks: &mut Vec<IconMark>, page: &mut Page, width: f32) {
    let row = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::CONTROL))
        .gap(space::S4)
        .align(Align::Start, Align::Center);
    let column = Style::column()
        .size(Sizing::GROW, Sizing::FIT)
        .padding(Edges {
            // the first segment's fill starts where the rows' do
            left: EDGE - bleed::CHROME,
            right: EDGE,
            top: space::S8,
            bottom: space::S8,
        })
        .gap(space::S4);
    ui.container(Id::new("transcript-head"), &column, |ui| {
        let stacked = width < STACK_REQUESTS;
        if stacked {
            ui.container(Id::new("lenses"), &row, |ui| {
                lens_controls(ui, styles, page);
            });
        }
        // Keep the navigator in the same scope so resizing preserves field focus.
        if !stacked || page.request.is_some() {
            ui.container(Id::new("controls"), &row, |ui| {
                if !stacked {
                    lens_controls(ui, styles, page);
                    ui.spacer(Sizing::GROW, Sizing::Fixed(0.0));
                }
                request_navigation(ui, styles, marks, page);
            });
        }
        if let Some((for_count, error)) = page
            .request_edit
            .as_mut()
            .and_then(|edit| edit.error.as_mut())
        {
            let count = page.journal.requests().len();
            if *for_count != count {
                *for_count = count;
                *error = request_error(count);
            }
            let text = typed(styles, Type::LABEL, role::TEXT_2);
            ui.label(Id::new("request-error"), error, &text, true);
        }
        if !page.head.1.is_empty() {
            let line = Style::row()
                .size(Sizing::GROW, Sizing::Fixed(BARS))
                .padding(Edges {
                    // its words stay on the text edge
                    left: bleed::CHROME,
                    ..Edges::default()
                })
                .gap(space::S16)
                .align(Align::Start, Align::Center);
            let mut tip = None;
            ui.container(Id::new("cost"), &line, |ui| {
                let words = Style::row().size(Sizing::GROW, Sizing::FIT);
                ui.container(Id::new("words"), &words, |ui| {
                    ui.label_truncated(
                        Id::new("t"),
                        &page.head.1,
                        &typed(styles, Type::LABEL, role::TEXT_2),
                    );
                });
                tip = strip(ui, page, width * 0.4);
            });
            if let Some(bar) = tip.and_then(|at| page.bars.all.get(at)) {
                bar_tip(ui, styles, &bar.words);
            }
        }
    });
}

fn lens_controls(ui: &mut Ui, styles: &Styles, page: &mut Page) {
    let on = usize::from(page.lens == Lens::Journal);
    if let Some(at) = segmented(ui, styles, Id::new("lens"), &["Context", "Journal"], on) {
        page.request_edit = None;
        page.lens = if at == 0 {
            page.drop_find();
            Lens::Context
        } else {
            Lens::Journal
        };
        page.reveal = true;
    }
}

fn request_navigation(ui: &mut Ui, styles: &Styles, marks: &mut Vec<IconMark>, page: &mut Page) {
    let Some(at) = page.request else { return };
    let last = page.journal.requests().len() - 1;
    let step = |ui: &mut Ui, marks: &mut Vec<IconMark>, id, label, icon, to: Option<usize>| {
        let look = IconButton::CONTROL.enabled(to.is_some());
        let clicked = controls::icon_button(ui, marks, Id::new(id), label, icon, look);
        to.filter(|_| clicked)
    };
    let first = step(
        ui,
        marks,
        "first",
        "First request",
        Icon::ArrowLeft,
        (at > 0).then_some(0),
    );
    let previous = step(
        ui,
        marks,
        "previous",
        "Previous request",
        Icon::ChevronLeft,
        at.checked_sub(1),
    );
    let entered = request_number(ui, styles, page, at, last);
    let next = step(
        ui,
        marks,
        "next",
        "Next request",
        Icon::ChevronRight,
        (at < last).then_some(at + 1),
    );
    let latest = step(
        ui,
        marks,
        "latest",
        "Latest request",
        Icon::ArrowRight,
        (at < last).then_some(last),
    );
    if let Some(to) = first.or(previous).or(entered).or(next).or(latest) {
        page.choose(to);
        ui.request_frame();
    }
}

fn request_number(
    ui: &mut Ui,
    styles: &Styles,
    page: &mut Page,
    at: usize,
    last: usize,
) -> Option<usize> {
    let Some(edit) = &mut page.request_edit else {
        let spec = Button::new(Kind::Ghost, &page.head.0);
        if button(ui, styles, None, Id::new("request"), spec) {
            page.edit_request(at);
            ui.request_frame();
        }
        return None;
    };
    let id = Id::new("request-number");
    let mut style = TextFieldStyle::from_theme(ui.theme()).single_line();
    controls::field_edge(&mut style);
    style.padding = Edges::xy(space::S8, space::S4);
    let room = Style::row().size(Sizing::Fixed(112.0), Sizing::FIT);
    let mut request = None;
    let mut close = false;
    ui.container(Id::new("request-editor"), &room, |ui| {
        if ui.focus_requests_allowed() && std::mem::take(&mut edit.focus) {
            ui.focus(id);
        }
        let response = ui.text_field(id, &mut edit.field, "Request number", &style);
        if response.changed {
            edit.error = None;
        }
        if response.submitted {
            let count = last + 1;
            request = request_index(edit.field.text(), count);
            if request.is_none() {
                edit.error = Some((count, request_error(count)));
                edit.field.select(0, edit.field.text().len());
            }
            ui.request_frame();
        }
        close = response.escaped || request.is_some();
    });
    if close {
        page.request_edit = None;
        page.grab = true;
        ui.request_frame();
    }
    request
}

fn request_error(count: usize) -> String {
    format!("Enter a request from 1 to {}", grouped(count as u64))
}

fn request_index(text: &str, count: usize) -> Option<usize> {
    let text = text.trim();
    let number = if text.contains(',') {
        let number: usize = text.replace(',', "").parse().ok()?;
        (grouped(number as u64) == text).then_some(number)?
    } else {
        text.parse().ok()?
    };
    (number <= count).then_some(number)?.checked_sub(1)
}

/// How much each request had, as bars to choose one by. Two requests are
/// told apart without it.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn strip(ui: &mut Ui, page: &mut Page, room: f32) -> Option<usize> {
    let requests = page.journal.requests().len();
    if requests < 3 {
        return None;
    }
    let room = (room / TARGET).floor().max(1.0) as usize;
    let each = requests.div_ceil(room);
    page.draw_bars(each);
    let most = page.bars.most;
    let style = Style::row()
        .size(Sizing::FIT, Sizing::Fixed(BARS))
        .align(Align::Start, Align::End);
    let mut chosen = None;
    let mut tip = None;
    ui.container(Id::new("request-strip"), &style, |ui| {
        for (at, bar) in page.bars.all.iter().enumerate() {
            let on = page.request.is_some_and(|request| request / each == at);
            let id = Id::new("bar").with(at as u64);
            let hovered = ui.hovered() == Some(ui.scoped(id));
            let look = Style::column()
                .size(Sizing::Fixed(TARGET), Sizing::Fixed(BARS))
                .align(Align::End, Align::Center);
            let clicked = ui
                .control(id, Role::Button, &bar.words, &look, |ui, _| {
                    let tall = (bar.input as f32 / most as f32 * BARS).max(4.0);
                    let ink = if on {
                        role::BLUE
                    } else if hovered {
                        role::TEXT_2
                    } else {
                        role::LINE_STRONG
                    };
                    let fill = Style::row()
                        .size(Sizing::Fixed(BAR), Sizing::Fixed(tall))
                        .radius(2.0)
                        .fill(Paint::indexed(ink));
                    ui.container(Id::new("b"), &fill, |_| {});
                })
                .clicked();
            if clicked {
                chosen = Some(bar.first);
            }
            if hovered {
                tip = Some(at);
            }
        }
    });
    if let Some(at) = chosen {
        page.choose(at);
        ui.request_frame();
    }
    tip
}

/// What the bar under the pointer is, hung from the end of the cost line:
/// a float wider than its node cannot end where the node does.
fn bar_tip(ui: &mut Ui, styles: &Styles, words: &str) {
    let under = Anchor::Node {
        id: Id::new("cost"),
        side: Side::Below,
        align: Align::End,
        offset: Point::new(0.0, space::S4),
    };
    ui.floating(Id::new("request-tip"), under, &Popup::MENU.panel(), |ui| {
        let pad = Style::row()
            .size(Sizing::FIT, Sizing::FIT)
            .padding(Edges::xy(space::S8, space::S4));
        ui.container(Id::new("words"), &pad, |ui| {
            let text = typed(styles, Type::LABEL, role::TEXT);
            ui.label(Id::new("t"), words, &text, false);
        });
    });
}

/// Which lines of the journal show, and how many the request had.
fn filters(ui: &mut Ui, styles: &Styles, page: &mut Page) {
    let row = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(height::STRIP))
        .padding(Edges {
            left: EDGE - bleed::CHROME,
            right: EDGE,
            ..Edges::default()
        })
        .gap(space::S8)
        .align(Align::Start, Align::Center);
    ui.container(Id::new("filters"), &row, |ui| {
        let on = match page.filter {
            Filter::All => 0,
            Filter::Sent => 1,
            Filter::NotSent => 2,
        };
        if page.request.is_some()
            && let Some(at) = segmented(
                ui,
                styles,
                Id::new("filter"),
                &["All", "Sent", "Not sent"],
                on,
            )
        {
            page.filter = [Filter::All, Filter::Sent, Filter::NotSent][at];
            page.reveal = true;
        }
        let end = Style::row()
            .size(Sizing::GROW, Sizing::FIT)
            .align(Align::End, Align::Center);
        ui.container(Id::new("count"), &end, |ui| {
            ui.label_truncated(
                Id::new("t"),
                &page.count,
                &typed(styles, Type::LABEL, role::TEXT_2),
            );
        });
    });
}

fn match_in_direction(total: usize, at: Option<usize>, forward: bool) -> Option<usize> {
    let last = total.checked_sub(1)?;
    Some(match (at, forward) {
        (Some(at), true) if at < last => at + 1,
        (Some(at), false) if at > 0 => at - 1,
        (_, true) => 0,
        (_, false) => last,
    })
}

/// The journal's find field, over the list.
fn find(ui: &mut Ui, styles: &Styles, floats: &mut FloatMarks, page: &mut Page, width: f32) {
    if page.find.is_none() {
        return;
    }
    page.count_matches();
    let any = page.rows.iter().any(|row| row.pick().is_some());
    let focus = ui.focus_requests_allowed();
    let Some(find) = &mut page.find else {
        return;
    };
    let input = search::Input {
        field: &mut find.field,
        count: &page.matched,
        any,
        focus: focus && std::mem::take(&mut find.focus),
    };
    let out = search::bar(
        ui,
        styles,
        input,
        floats,
        (Id::new("found"), width),
        0.0,
        "Search the journal",
    );
    if out.changed {
        page.query = find.field.text().to_lowercase();
        page.reveal = true;
        ui.request_frame();
    }
    if out.next || out.submitted || out.previous {
        page.jump(!out.previous);
        ui.request_frame();
    }
    if out.escaped {
        page.escape_find();
        ui.request_frame();
    } else if out.close {
        page.drop_find();
        page.grab = true;
        page.reveal = true;
        ui.request_frame();
    }
}

/// The rows in view, and the keys that move among them.
#[allow(
    clippy::cast_precision_loss,
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss
)]
fn list(ui: &mut Ui, styles: &Styles, page: &mut Page, out: &mut Out) {
    let node = Id::new("transcript-rows");
    let holder = Id::new("transcript-list");
    if std::mem::take(&mut page.grab) {
        ui.focus(holder);
    }
    let look = Style::column().size(Sizing::GROW, Sizing::GROW);
    let mut clicked = None;
    ui.control(holder, Role::List, "Lines", &look, |ui, _| {
        let measured = ui.rect(node);
        let viewport = measured.map_or(0.0, |rect| rect.h);
        let resized = viewport.to_bits() != page.viewport.to_bits();
        if resized {
            // Rebuild the visible range without scrolling back to the pick.
            page.viewport = viewport;
            ui.request_frame();
        }
        let most = (page.rows.len() as f32 * ROW + 2.0 * space::S8 - viewport).max(0.0);
        let mut y = ui.scroll_offset_of(node).min(most);
        #[cfg(target_os = "macos")]
        {
            page.list_scroller = Some(ui.scoped(node));
            out.scrolled = !resized && y.to_bits() != page.list_offset.min(most).to_bits();
        }
        // An explicit reveal waits for the new split to settle.
        if measured.is_some()
            && !resized
            && page.reveal
            && let Some(at) = page.picked_row()
        {
            page.reveal = false;
            let top = at as f32 * ROW;
            let low = (top + ROW + 2.0 * space::S8 - viewport).max(0.0);
            // a scroll ends on a row's edge, so that the first one is whole
            let to = if y > top {
                if at == 0 { 0.0 } else { space::S8 + top }
            } else if y < low {
                (space::S8 + ((low - space::S8) / ROW).ceil() * ROW).min(space::S8 + top)
            } else {
                y
            };
            if to.to_bits() != y.to_bits() {
                y = to.min(most);
                ui.set_scroll_offset(node, y);
            }
        }
        #[cfg(target_os = "macos")]
        {
            page.list_offset = y;
        }
        let start = ((y / ROW) as usize).saturating_sub(4).min(page.rows.len());
        let end = (((y + viewport) / ROW).ceil() as usize + 4).min(page.rows.len());
        let skip = |ui: &mut Ui, rows: usize| {
            if rows > 0 {
                ui.spacer(Sizing::Fixed(0.0), Sizing::Fixed(rows as f32 * ROW));
            }
        };
        let column = Style::column()
            .grow()
            .padding(Edges::xy(space::S8, space::S8));
        if page.rows.is_empty() {
            page.none.clear();
            let _ = match page.find.as_ref().map(|find| find.field.text()) {
                Some(typed) if !page.query.is_empty() => {
                    write!(page.none, "No lines match \"{typed}\".")
                }
                _ => page.none.write_str("No lines under this filter."),
            };
        }
        ui.scroll(node, &column, |ui| {
            if page.rows.is_empty() {
                let pad = Style::row()
                    .size(Sizing::GROW, Sizing::FIT)
                    .padding(Edges::xy(space::S8, space::S8));
                ui.container(Id::new("none"), &pad, |ui| {
                    let quiet = typed(styles, Type::UI, role::TEXT_2);
                    ui.label(Id::new("t"), &page.none, &quiet, true);
                });
            }
            skip(ui, start);
            for (at, row) in page.rows[start..end].iter().enumerate() {
                let on = page.picked.is_some_and(|picked| row.is(picked));
                if rows::show(ui, styles, row, start + at, on) {
                    clicked = row.pick();
                }
            }
            skip(ui, page.rows.len() - end);
        });
    });
    if clicked.is_some() {
        page.picked = clicked;
        page.held = true;
        page.chose = true;
        ui.focus(holder);
        ui.request_frame();
    }
    keys(ui, page, ui.scoped(holder), out);
}

fn keys(ui: &mut Ui, page: &mut Page, node: Id, out: &mut Out) {
    let mut steps = 0_isize;
    let mut requests = 0_isize;
    for event in ui.events().filter(|e| e.target == Some(node)) {
        let Event::Key(key) = &event.event else {
            continue;
        };
        if event.consumed() || key.state != KeyState::Down || key.modifiers != Modifiers::NONE {
            continue;
        }
        match key.key {
            Key::Up => steps -= 1,
            Key::Down => steps += 1,
            Key::PageUp => steps -= 12,
            Key::PageDown => steps += 12,
            Key::Home => steps = isize::MIN + 1,
            Key::End => steps = isize::MAX,
            Key::Left => requests -= 1,
            Key::Right => requests += 1,
            Key::Escape => out.leave = !page.escape(),
            _ => continue,
        }
        event.consume();
    }
    if steps != 0 {
        page.step(steps);
        ui.request_frame();
    }
    if requests != 0
        && let Some(to) = page.request.and_then(|at| at.checked_add_signed(requests))
        && to < page.journal.requests().len()
    {
        page.choose(to);
        ui.request_frame();
    }
}

/// What stands in for the lists while there is nothing in them.
fn empty(ui: &mut Ui, styles: &Styles, page: &mut Page, out: &mut Out) {
    let column = Style::column()
        .size(Sizing::GROW, Sizing::GROW)
        .padding(Edges::all(space::S24))
        .gap(space::S8)
        .align(Align::Center, Align::Center);
    ui.container(Id::new("transcript-empty"), &column, |ui| {
        let quiet = typed(styles, Type::UI, role::TEXT_2);
        let say = |ui: &mut Ui, words: &str| {
            let room = Style::column().size(Sizing::fit(0.0, 420.0), Sizing::FIT);
            ui.container(Id::new("words"), &room, |ui| {
                ui.label(Id::new("t"), words, &quiet, true);
            });
        };
        match &page.load {
            Load::Failed(why) => {
                say(ui, why);
                out.retry = button(
                    ui,
                    styles,
                    None,
                    Id::new("retry"),
                    Button::new(Kind::Secondary, "Retry"),
                );
            }
            Load::Reading => say(ui, "Reading the journal\u{2026}"),
            Load::Ready if page.lens == Lens::Context && page.journal.hosted() => say(
                ui,
                "Claude Code builds its own requests, so ev cannot say what was in them. The Journal has every line ev recorded.",
            ),
            // a reply names its request since ev records them
            Load::Ready
                if page.lens == Lens::Context
                    && page
                        .journal
                        .lines()
                        .iter()
                        .any(|line| line.kind.ends_with("assistant")) =>
            {
                say(
                    ui,
                    "An earlier version of ev recorded these replies without their requests. The Journal has every line.",
                );
            }
            Load::Ready if page.lens == Lens::Context => say(ui, "No reply from the model yet."),
            Load::Ready => say(ui, "No lines."),
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lines `seqs` of a journal: messages, with a reply that names its
    /// request every hundred lines.
    fn lines(seqs: std::ops::RangeInclusive<u64>) -> bytes::Bytes {
        let mut out = String::new();
        for seq in seqs {
            let message = match seq {
                1 => r#""type":"session","session":{"id":"s","cwd":"/w"}"#.to_owned(),
                _ if seq % 100 == 0 => format!(
                    r#""type":"message","message":{{"role":"assistant","text":"reply {seq}","call":{{"start":"2026-10-18T10:00:00Z","model":"m","usage":{{"input_tokens":100,"output_tokens":5}}}}}}"#
                ),
                _ => format!(
                    r#""type":"message","message":{{"role":"user","text":"line number {seq} of the run"}}"#
                ),
            };
            writeln!(
                out,
                r#"{{"seq":{seq},"time":"2026-10-18T10:00:00Z",{message}}}"#
            )
            .expect("a string");
        }
        out.into()
    }

    fn page(count: u64) -> (Page, JournalReader) {
        let mut page = Page::new(SessionKey::new("m", "s"), None);
        let mut reader = JournalReader::default();
        page.journal.extend(reader.read(&lines(1..=count)));
        page.load = Load::Ready;
        page.settle();
        page.make();
        (page, reader)
    }

    #[test]
    fn a_restarted_page_follows_the_latest_request() {
        let mut page = Page::new(SessionKey::new("m", "s"), None);
        let mut reader = page.take_reader(10).unwrap();
        let read = reader.read(&turns(1..=3));
        page.read(reader, Ok(read), 10);
        assert_eq!(page.request(), Some(2));
        page.choose(0);
        page.edit_request(0);
        page.grab = false;
        page.restart();
        assert!(page.request_edit.is_none());
        assert!(page.grab);
        for (range, reached, want) in [(1..=1, 4, 0), (2..=3, 10, 2)] {
            let mut reader = page.take_reader(10).unwrap();
            let read = reader.read(&turns(range));
            page.read(reader, Ok(read), reached);
            assert_eq!(page.request(), Some(want));
        }
    }

    #[test]
    fn request_numbers_accept_only_valid_grouping_and_range() {
        for text in ["1,234", "1234", " 1,234 "] {
            assert_eq!(request_index(text, 1_234), Some(1233), "{text:?}");
        }
        for text in ["12,34", ",", "", "0", "1,235"] {
            assert_eq!(request_index(text, 1_234), None, "{text:?}");
        }
    }

    /// The journal of turns `turns`, three lines each, with one reply.
    fn turns(turns: std::ops::RangeInclusive<u32>) -> bytes::Bytes {
        let mut out = String::new();
        for turn in turns {
            let seq = u64::from(turn) * 3 - 1;
            if turn == 1 {
                out.push_str(r#"{"seq":1,"time":"2026-10-18T10:00:00Z","type":"session","session":{"id":"s","cwd":"/w"}}"#);
                out.push('\n');
            }
            for (at, record) in [
                format!(r#""type":"turn.start","turn_start":{{"id":"t{turn}"}}"#),
                r#""type":"message","message":{"role":"assistant","text":"done","call":{"start":"2026-10-18T10:00:00Z","model":"m","usage":{"input_tokens":1,"output_tokens":1}}}"#.to_owned(),
                format!(r#""type":"turn.end","turn_end":{{"id":"t{turn}","status":"done"}}"#),
            ]
            .into_iter()
            .enumerate()
            {
                let seq = seq + at as u64;
                writeln!(out, r#"{{"seq":{seq},"time":"2026-10-18T10:00:00Z",{record}}}"#).expect("a string");
            }
        }
        out.into()
    }

    /// A page off screen reads nothing, so it can be behind when a turn's
    /// Context control brings it back.
    #[test]
    fn a_page_that_is_behind_waits_for_the_turn_it_is_opened_on() {
        let mut page = Page::new(SessionKey::new("m", "s"), None);
        let mut reader = page.take_reader(4).unwrap();
        let first = reader.read(&turns(1..=1));
        page.read(reader, Ok(first), 4);
        assert_eq!(page.request(), Some(0));

        let reader = page.take_reader(5).unwrap();
        page.open(Some(2), 7);
        assert_eq!(page.request(), None, "turn 1's request is not turn 2's");
        assert!(matches!(page.load, Load::Reading));
        // a read that was on its way then ends before that turn
        page.read(reader, Ok(JournalPage::default()), 5);
        assert!(matches!(page.load, Load::Reading));
        assert_eq!(page.request(), None);

        let mut reader = page.take_reader(7).unwrap();
        let second = reader.read(&turns(2..=2));
        page.read(reader, Ok(second), 7);
        assert!(matches!(page.load, Load::Ready));
        assert_eq!(page.request(), Some(1));
        assert_eq!(page.journal.requests()[1].turn, 2);
    }

    /// A turn has no request until the model replied to its first. The page
    /// shows the one before it meanwhile, and goes on when it comes.
    #[test]
    fn a_page_opened_on_a_running_turn_goes_to_its_request() {
        let mut page = Page::new(SessionKey::new("m", "s"), None);
        let mut reader = page.take_reader(5).unwrap();
        let begun = turns(2..=2);
        let begun = begun.split(|b| *b == b'\n').next().unwrap().to_vec();
        let lines = [&turns(1..=1)[..], &begun, b"\n"].concat();
        let read = reader.read(&lines.into());
        page.open(Some(2), 5);
        page.read(reader, Ok(read), 5);
        assert!(matches!(page.load, Load::Ready));
        assert_eq!(page.request(), Some(0));

        let reply = turns(2..=2);
        let reply = &reply[begun.len() + 1..];
        let mut reader = page.take_reader(7).unwrap();
        let read = reader.read(&reply.to_vec().into());
        page.read(reader, Ok(read), 7);
        assert_eq!(page.request(), Some(1));
        assert_eq!(page.journal.requests()[1].turn, 2);
    }

    #[test]
    fn a_journal_line_target_survives_a_partial_read() {
        let mut page = Page::new(SessionKey::new("m", "s"), None);
        page.open_line("life".into(), 255, 260);
        let mut reader = page.take_reader(260).unwrap();
        let first = reader.read(&lines(1..=250));
        page.read(reader, Ok(first), 260);
        page.make();
        assert_eq!(page.picked(), Some(255));
        assert_eq!(page.picked_row(), None);

        let mut reader = page.take_reader(260).unwrap();
        let rest = reader.read(&lines(251..=260));
        page.read(reader, Ok(rest), 260);
        page.make();
        assert_eq!(page.picked(), Some(255));
        assert!(page.picked_row().is_some());
        assert!(page.reveal);
    }

    #[test]
    fn a_failed_partial_journal_keeps_the_target_until_completion() {
        let mut page = Page::new(SessionKey::new("m", "s"), None);
        let mut reader = page.take_reader(310).unwrap();
        let first = reader.read(&lines(1..=250));
        page.read(reader, Ok(first), 310);
        let reader = page.take_reader(310).unwrap();
        page.read(reader, Err("the next page failed".into()), 310);

        page.open_line("life".into(), 300, 310);
        page.make();
        assert_eq!(page.picked(), Some(300));
        page.resume();
        let mut reader = page.take_reader(310).unwrap();
        page.make();
        assert_eq!(page.picked(), Some(300));

        let end = reader.read(&bytes::Bytes::new());
        page.read(reader, Ok(end), 310);
        page.make();
        assert_eq!(
            page.picked(),
            Some(250),
            "the completed journal lacks line 300"
        );
    }

    #[test]
    fn a_held_journal_page_does_not_leave_the_old_detail_copyable() {
        let mut page = Page::new(SessionKey::new("m", "s"), None);
        page.open_line("life".into(), 200, 250);
        let mut reader = page.take_reader(250).unwrap();
        let first = reader.read(&lines(1..=250));
        page.read(reader, Ok(first), 250);
        page.make();
        page.describe();
        assert_eq!(page.detail.text, "reply 200");

        page.open_line("life".into(), 300, 310);
        let mut reader = page.take_reader(310).unwrap();
        page.make();
        page.describe();
        assert_eq!(page.picked(), Some(300));
        assert!(
            page.detail.text.is_empty(),
            "previous reply is still cached"
        );
        assert!(page.detail.made.is_none());

        let rest = reader.read(&lines(251..=310));
        page.read(reader, Ok(rest), 310);
        page.make();
        page.describe();
        assert_eq!(page.detail.text, "reply 300");
        assert!(page.reveal);
    }

    /// The rows and the words above them, as a comparison takes them.
    fn shown(page: &Page) -> (Vec<(Option<Picked>, bool)>, &str) {
        let rows = page.rows.iter().map(|row| (row.pick(), row.is_new()));
        (rows.collect(), &page.count)
    }

    /// Appending and narrowing give what making the rows again gives.
    #[test]
    fn rows_that_are_kept_are_the_rows_made_again() {
        for filter in [Filter::All, Filter::Sent, Filter::NotSent] {
            let (mut page, mut reader) = page(250);
            page.filter = filter;
            page.make();
            // lines after the last request: no request is new
            page.journal.extend(reader.read(&lines(251..=260)));
            page.make();
            let again = |page: &mut Page| {
                let kept = shown(page);
                let kept = (kept.0, kept.1.to_owned());
                page.made = None;
                page.make();
                assert_eq!(kept, (shown(page).0, page.count.clone()), "{filter:?}");
            };
            again(&mut page);
            for query in ["2", "25", "251", "25", ""] {
                page.query = query.into();
                page.make();
                again(&mut page);
            }
        }
    }

    #[test]
    fn journal_find_keeps_ranks_wrap_and_missing_selection() {
        let (mut page, _) = page(250);
        page.search();
        for filter in [Filter::All, Filter::Sent, Filter::NotSent] {
            page.filter = filter;
            for query in ["2", "25", "not in this journal"] {
                page.query = query.into();
                page.make();
                let picks: Vec<_> = page.rows.iter().filter_map(Row::pick).collect();
                assert_eq!(picks.len(), page.rows.len());
                assert!(picks.windows(2).all(|pair| pair[0] < pair[1]));
                for selected in [
                    None,
                    Some((2, Some(0))),
                    picks.first().copied(),
                    picks.get(picks.len() / 2).copied(),
                    picks.last().copied(),
                ] {
                    page.picked = selected;
                    page.count_matches();
                    let at = picks.iter().position(|pick| Some(*pick) == selected);
                    assert_eq!(page.picked_row(), at);
                    let label = match (picks.len(), at) {
                        (0, _) => "No matches".to_owned(),
                        (len, Some(at)) => format!("{} of {len}", at + 1),
                        (len, None) => len.to_string(),
                    };
                    assert_eq!(page.matched, label);
                    for forward in [true, false] {
                        page.picked = selected;
                        page.jump(forward);
                        let expected = match (at, forward) {
                            (Some(at), true) => picks.get(at + 1).or(picks.first()),
                            (Some(at), false) => at
                                .checked_sub(1)
                                .and_then(|i| picks.get(i))
                                .or(picks.last()),
                            (_, true) => picks.first(),
                            (_, false) => picks.last(),
                        };
                        assert_eq!(page.picked, expected.copied().or(selected));
                    }
                }
            }
        }
    }

    #[test]
    fn journal_find_reveals_a_match_from_a_later_page() {
        let (mut page, mut reader) = page(250);
        page.search();
        page.query = "of the run".into();
        page.make();
        let before = page.rows.len();

        page.journal.extend(reader.read(&lines(251..=260)));
        page.make();
        page.picked = Some((255, None));
        assert_eq!(page.picked_row(), Some(before + 4));
        page.count_matches();
        assert_eq!(page.matched, format!("{} of {}", before + 5, before + 10));

        page.reveal = false;
        page.jump(true);
        assert_eq!(page.picked(), Some(256));
        assert_eq!(page.picked_row(), Some(before + 5));
        assert!(page.reveal);
    }

    /// `cargo test -p ev-desk --lib times_the_rows -- --ignored --nocapture`
    #[test]
    #[ignore = "a timing, not an assertion"]
    fn times_the_rows_of_a_long_journal() {
        const LINES: u64 = 200_000;
        let (mut page, mut reader) = page(LINES);
        let time = |what: &str, page: &mut Page| {
            let start = std::time::Instant::now();
            page.make();
            eprintln!("{what}: {:?}, {} rows", start.elapsed(), page.rows.len());
        };
        page.made = None;
        time("all rows", &mut page);
        for at in 1..=3 {
            page.journal
                .extend(reader.read(&lines(LINES + at..=LINES + at)));
            time("one new line", &mut page);
        }
        for query in ["1", "12", "123", "1234"] {
            page.query = query.into();
            time(&format!("search {query:?}"), &mut page);
        }
    }
}
