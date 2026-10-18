//! The transcript of one followed session.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ev_client::{Client, Signal};
use ev_protocol::{Entry, Item, TYPE_CONTROL, TYPE_LIVE, TYPE_STATUS, Transcript, Turn};
use gpui::{
    AnyElement, Context, Entity, EventEmitter, IntoElement, ListAlignment, ListOffset, ListState,
    ParentElement, Pixels, Render, Styled, Task, Window, div, list, prelude::*, px,
};

use crate::cards;
use crate::feed::{self, Followed};
use crate::inspector;
use crate::markdown::{self, Block};
use crate::summary;
use crate::theme;
use crate::timeline;
use crate::tools;

/// Asks the window to open another session, such as a subagent's.
#[derive(Debug, Clone)]
pub struct OpenSession {
    pub machine: String,
    pub session: String,
}

/// The state of the stream behind the view.
#[derive(Debug, Clone, PartialEq)]
enum Connection {
    Connecting,
    Live,
    Lost(String),
    Ended(Option<String>),
}

/// One row of the transcript list: a turn header, an item of a turn, or a
/// note between turns.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Row {
    Turn(usize),
    Item(usize, usize),
    /// The error that ended a turn.
    TurnError(usize),
    Note(usize),
}

pub struct SessionView {
    pub machine: String,
    pub id: String,
    transcript: Transcript,
    rows: Vec<Row>,
    list: ListState,
    /// Whether the last row is in view, so that new rows keep it there.
    at_tail: Rc<Cell<bool>>,
    activity: String,
    connection: Connection,
    /// Tool cards the user expanded, by entry and item.
    expanded: HashSet<(usize, usize)>,
    /// Assistant messages parsed once; a message never changes.
    markdown: MarkdownCache,
    summary: summary::Summary,
    /// Tool card contents by entry, item, and whether the result arrived,
    /// so that a frame does not parse results again.
    tool_views: ToolCache,
    /// The turn the timeline shows, by entry; `None` follows the latest.
    timeline_turn: Option<usize>,
    timeline_open: bool,
    _follow: Task<()>,
}

impl EventEmitter<OpenSession> for SessionView {}

type MarkdownCache = RefCell<HashMap<(usize, usize), Rc<Vec<Block>>>>;
type ToolCache = RefCell<HashMap<(usize, usize, bool), Rc<(tools::Status, tools::Body)>>>;

impl SessionView {
    pub fn new(machine: String, id: String, client: Client, cx: &mut Context<Self>) -> Self {
        let rx = feed::follow(client, id.clone());
        let task = cx.spawn(async move |this, cx| {
            while let Ok(first) = rx.recv().await {
                // apply everything that is already waiting in one update.
                let mut batch = vec![first];
                while let Ok(next) = rx.try_recv() {
                    batch.push(next);
                }
                if this.update(cx, |view, cx| view.apply(batch, cx)).is_err() {
                    return;
                }
            }
        });
        let list = ListState::new(0, ListAlignment::Top, px(400.));
        let at_tail = Rc::new(Cell::new(true));
        let tail = at_tail.clone();
        list.set_scroll_handler(move |e, _, _| tail.set(e.visible_range.end >= e.count));
        Self {
            machine,
            id,
            transcript: Transcript::default(),
            rows: Vec::new(),
            list,
            at_tail,
            activity: String::new(),
            connection: Connection::Connecting,
            expanded: HashSet::new(),
            markdown: RefCell::new(HashMap::new()),
            summary: summary::Summary::default(),
            tool_views: RefCell::new(HashMap::new()),
            timeline_turn: None,
            timeline_open: true,
            _follow: task,
        }
    }

    fn apply(&mut self, batch: Vec<Followed>, cx: &mut Context<Self>) {
        // only the last entry can change; everything before it stays.
        let stable = first_row_of_last_entry(&self.rows);
        let before: Vec<(Row, u8)> = self.rows[stable..]
            .iter()
            .map(|r| (*r, shape(&self.transcript, *r)))
            .collect();
        let mut reset = false;
        for message in batch {
            match message {
                Followed::Signal(Signal::Connected) => self.connection = Connection::Live,
                Followed::Signal(Signal::Lost(why)) => self.connection = Connection::Lost(why),
                Followed::Signal(Signal::Reset) => {
                    self.transcript = Transcript::default();
                    self.expanded.clear();
                    self.markdown.borrow_mut().clear();
                    self.tool_views.borrow_mut().clear();
                    self.timeline_turn = None;
                    reset = true;
                }
                Followed::Signal(Signal::Unreadable(seq, why)) => {
                    self.transcript.unreadable(seq, why);
                }
                Followed::Signal(Signal::Event(e)) => match e.kind.as_str() {
                    TYPE_STATUS => {
                        self.activity = e.status.map(|s| s.activity).unwrap_or_default();
                    }
                    TYPE_LIVE => {
                        self.activity = e.live.map(|l| l.status.activity).unwrap_or_default();
                    }
                    TYPE_CONTROL => {}
                    _ => self.transcript.push(&e),
                },
                Followed::Ended(why) => self.connection = Connection::Ended(why),
            }
        }
        let old = self.rows.len();
        self.rows = rows(&self.transcript);
        if reset {
            self.list.reset(self.rows.len());
        } else {
            // re-measure only from the first row that changed: a splice
            // moves a reader scrolled inside it to its start.
            let changed = before.iter().enumerate().find_map(|(i, (row, was))| {
                let now = self
                    .rows
                    .get(stable + i)
                    .map(|r| (*r, shape(&self.transcript, *r)));
                (now != Some((*row, *was))).then_some(stable + i)
            });
            let first = changed.unwrap_or(old);
            if first < old || self.rows.len() != old {
                self.list.splice(first..old, self.rows.len() - first);
            }
        }
        self.summary = summary::summarize(&self.transcript, chrono::Utc::now().fixed_offset());
        if self.at_tail.get() {
            // past the end: the list clamps it to show the last rows, even
            // before it has measured them.
            self.list.scroll_to(ListOffset {
                item_ix: self.rows.len(),
                offset_in_item: px(0.),
            });
        }
        cx.notify();
    }

    /// Expands or collapses a tool card.
    pub fn toggle(&mut self, key: (usize, usize), cx: &mut Context<Self>) {
        if !self.expanded.remove(&key) {
            self.expanded.insert(key);
        }
        if let Some(ix) = self
            .rows
            .iter()
            .position(|row| *row == Row::Item(key.0, key.1))
        {
            // the card changes height, so the list measures it again.
            self.list.splice(ix..ix + 1, 1);
        }
        cx.notify();
    }

    /// Shows the turn `delta` turns away in the timeline.
    pub fn step_turn(&mut self, delta: isize, cx: &mut Context<Self>) {
        let turns = self.turn_entries();
        let Some(current) = self.timeline_entry(&turns) else {
            return;
        };
        let at = turns.iter().position(|e| *e == current).unwrap_or(0);
        let Some(next) = at.checked_add_signed(delta).and_then(|i| turns.get(i)) else {
            return;
        };
        self.timeline_turn = (Some(next) != turns.last()).then_some(*next);
        cx.notify();
    }

    /// Scrolls the transcript to an item, such as a clicked timeline bar.
    pub fn reveal(&mut self, key: (usize, usize), cx: &mut Context<Self>) {
        if let Some(ix) = self
            .rows
            .iter()
            .position(|row| *row == Row::Item(key.0, key.1))
        {
            self.at_tail.set(false);
            self.list.scroll_to(ListOffset {
                item_ix: ix,
                offset_in_item: px(0.),
            });
            cx.notify();
        }
    }

    fn toggle_timeline(&mut self, cx: &mut Context<Self>) {
        self.timeline_open = !self.timeline_open;
        cx.notify();
    }

    fn turn_entries(&self) -> Vec<usize> {
        let entries = self.transcript.entries.iter().enumerate();
        entries
            .filter(|(_, e)| matches!(e, Entry::Turn(_)))
            .map(|(i, _)| i)
            .collect()
    }

    fn timeline_entry(&self, turns: &[usize]) -> Option<usize> {
        self.timeline_turn
            .filter(|e| turns.contains(e))
            .or(turns.last().copied())
    }

    fn timeline(&self, view: &Entity<Self>) -> Option<AnyElement> {
        let turns = self.turn_entries();
        let entry = self.timeline_entry(&turns)?;
        let Some(Entry::Turn(turn)) = self.transcript.entries.get(entry) else {
            return None;
        };
        let number = turns.iter().position(|e| *e == entry)? + 1;
        Some(timeline::render(turn, number, turns.len(), entry, view))
    }

    fn tool_view(
        &self,
        key: (usize, usize),
        tool: &ev_protocol::ToolCallItem,
    ) -> Rc<(tools::Status, tools::Body)> {
        let result = tool.result.as_ref();
        self.tool_views
            .borrow_mut()
            .entry((key.0, key.1, result.is_some()))
            .or_insert_with(|| {
                Rc::new((
                    tools::status(&tool.call, result),
                    tools::body(&tool.call, result),
                ))
            })
            .clone()
    }

    fn blocks(&self, key: (usize, usize), text: &str) -> Rc<Vec<Block>> {
        self.markdown
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| Rc::new(markdown::parse(text)))
            .clone()
    }

    fn status_line(&self) -> String {
        let s = &self.transcript.state;
        [
            format!("{} {}", s.session.settings.model, s.session.settings.effort),
            s.session.settings.permissions.clone(),
            format!("{} turns", self.transcript.turns().count()),
            format!(
                "{} in / {} out",
                s.usage.input_tokens, s.usage.output_tokens
            ),
            self.status(),
        ]
        .join(" · ")
    }

    /// What the session is doing, or why the view lost it.
    fn status(&self) -> String {
        let s = &self.transcript.state;
        match &self.connection {
            Connection::Connecting => "connecting".into(),
            Connection::Live if s.turn.is_some() && !self.activity.is_empty() => {
                self.activity.clone()
            }
            Connection::Live if s.turn.is_some() => "running".into(),
            Connection::Live if s.closed => "closed".into(),
            Connection::Live => "idle".into(),
            Connection::Lost(why) => format!("reconnecting: {why}"),
            Connection::Ended(None) => "closed".into(),
            Connection::Ended(Some(why)) => format!("stopped: {why}"),
        }
    }

    fn render_row(&self, ix: usize, view: &Entity<Self>) -> AnyElement {
        let empty = || div().into_any_element();
        let Some(row) = self.rows.get(ix).copied() else {
            return empty();
        };
        let entries = &self.transcript.entries;
        let body = match (row, entries.get(row_entry(row))) {
            (Row::Turn(entry), Some(Entry::Turn(turn))) => {
                cards::turn_header(turn, self.turn_number(entry))
            }
            (
                Row::TurnError(_),
                Some(Entry::Turn(Turn {
                    end: Some((_, end)),
                    ..
                })),
            ) => cards::turn_error(&end.error),
            (Row::Note(_), Some(Entry::Note(note))) => cards::note(note),
            (Row::Item(entry, item), Some(Entry::Turn(turn))) => match turn.items.get(item) {
                Some(Item::User { text, .. }) => cards::user(ix, text),
                Some(Item::Assistant {
                    text, interrupted, ..
                }) => cards::assistant(ix, text, &self.blocks((entry, item), text), *interrupted),
                Some(Item::Tool(tool)) => {
                    let key = (entry, item);
                    let shown = self.tool_view(key, tool);
                    let (status, body) = &*shown;
                    let expanded = self.expanded.contains(&key);
                    cards::tool(ix, key, tool, (status, body, expanded), &self.machine, view)
                }
                Some(Item::Approval {
                    approval, decision, ..
                }) => cards::approval(approval, decision.as_ref()),
                Some(Item::Note(note)) => cards::note(note),
                None => empty(),
            },
            _ => empty(),
        };
        div().px_8().py_1().child(body).into_any_element()
    }

    fn turn_number(&self, entry: usize) -> usize {
        self.transcript.entries[..=entry]
            .iter()
            .filter(|e| matches!(e, Entry::Turn(_)))
            .count()
    }
}

fn rows(t: &Transcript) -> Vec<Row> {
    let mut rows = Vec::new();
    for (index, entry) in t.entries.iter().enumerate() {
        match entry {
            Entry::Turn(turn) => {
                rows.push(Row::Turn(index));
                rows.extend((0..turn.items.len()).map(|item| Row::Item(index, item)));
                if turn
                    .end
                    .as_ref()
                    .is_some_and(|(_, end)| !end.error.is_empty())
                {
                    rows.push(Row::TurnError(index));
                }
            }
            Entry::Note(_) => rows.push(Row::Note(index)),
        }
    }
    rows
}

/// What can change in a row once it is shown: a turn ends, a tool call
/// gets its result, an approval its decision.
fn shape(t: &Transcript, row: Row) -> u8 {
    match (row, t.entries.get(row_entry(row))) {
        (Row::Turn(_), Some(Entry::Turn(turn))) => u8::from(turn.end.is_some()),
        (Row::Item(_, item), Some(Entry::Turn(turn))) => match turn.items.get(item) {
            Some(Item::Tool(tool)) => u8::from(tool.result.is_some()),
            Some(Item::Approval { decision, .. }) => u8::from(decision.is_some()),
            _ => 0,
        },
        _ => 0,
    }
}

fn row_entry(row: Row) -> usize {
    match row {
        Row::Turn(e) | Row::Item(e, _) | Row::TurnError(e) | Row::Note(e) => e,
    }
}

fn first_row_of_last_entry(rows: &[Row]) -> usize {
    let Some(last) = rows.last().map(|row| row_entry(*row)) else {
        return 0;
    };
    rows.iter()
        .position(|row| row_entry(*row) == last)
        .unwrap_or(0)
}

impl Render for SessionView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view: Entity<Self> = cx.entity();
        let title = if self.transcript.state.title.is_empty() {
            self.id.clone()
        } else {
            self.transcript.state.title.clone()
        };
        let inspector = inspector::render(
            &self.transcript,
            &self.summary,
            &self.machine,
            &self.status(),
            &view,
        );
        let header = div()
            .px_8()
            .pt_6()
            .pb_3()
            .flex()
            .flex_col()
            .gap_1()
            .child(div().text_xl().child(title))
            .child(
                div()
                    .font_family(theme::MONO)
                    .text_xs()
                    .text_color(theme::muted())
                    .child(format!(
                        "{} · {} · {}",
                        self.machine,
                        short(&self.id),
                        self.status_line()
                    )),
            );
        let toggle = cx.listener(|view, _, _, cx| view.toggle_timeline(cx));
        let header = header.child(
            div()
                .id("timeline-toggle")
                .text_xs()
                .text_color(theme::muted())
                .cursor_pointer()
                .hover(|t| t.text_color(theme::text()))
                .on_click(toggle)
                .child(if self.timeline_open {
                    "▾ timeline"
                } else {
                    "▸ timeline"
                }),
        );
        let strip = if self.timeline_open {
            self.timeline(&view)
        } else {
            None
        };
        let transcript = list(self.list.clone(), move |ix, _window, cx| {
            view.read(cx).render_row(ix, &view)
        })
        .flex_1()
        .pb(Pixels::from(24.));
        div()
            .flex()
            .size_full()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(header)
                    .children(strip)
                    .child(transcript),
            )
            .child(inspector)
    }
}

/// The first 12 characters of an id, as ev shows them.
pub fn short(id: &str) -> &str {
    id.char_indices().nth(12).map_or(id, |(at, _)| &id[..at])
}
