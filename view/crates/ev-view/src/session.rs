//! The transcript of one followed session.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ev_client::{Client, Signal};
use ev_protocol::{
    Entry, Input, Item, TYPE_CONTROL, TYPE_INPUT, TYPE_LIVE, TYPE_STATUS, TYPE_TURN_START,
    Transcript, Turn,
};
use gpui::{
    AnyElement, Context, Div, Entity, EventEmitter, IntoElement, ListAlignment, ListOffset,
    ListState, ParentElement, Pixels, Render, Stateful, Styled, Subscription, Task, Window, div,
    list, prelude::*, px,
};

use crate::cards;
use crate::composer::{self, Composer, Control, Waiting};
use crate::crumbs::{self, Reveal, Trail};
use crate::editor::{Editor, EditorEvent};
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

/// One row of the transcript list.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Row {
    Turn(usize),
    Item(usize, usize),
    /// A run of tool calls that starts at an item, shown as one line.
    Run(usize, usize),
    /// A tool call inside an open run.
    Nested(usize, usize),
    /// How a finished turn went.
    TurnEnd(usize),
    Note(usize),
}

/// What a reader opened or folded.
#[derive(Debug, Default)]
struct Folds {
    /// Tool calls whose output shows, by entry and item.
    calls: HashSet<(usize, usize)>,
    /// Runs of calls shown one per line, by entry and first item.
    runs: HashSet<(usize, usize)>,
    /// Turns shown open, by entry; the others show as one line.
    open: HashSet<usize>,
    /// Prompts and open calls that show all of their text, not only its
    /// start.
    full: HashSet<(usize, usize)>,
}

pub struct SessionView {
    pub machine: String,
    pub id: String,
    transcript: Transcript,
    /// The rows the list shows, each with its shape when last measured.
    rows: Vec<(Row, u64)>,
    list: ListState,
    /// Whether the last row is in view, so that new rows keep it there.
    at_tail: Rc<Cell<bool>>,
    activity: String,
    connection: Connection,
    folds: Folds,
    /// Inspector sections the reader closed.
    pub closed_sections: HashSet<&'static str>,
    /// Assistant messages parsed once; a message never changes.
    markdown: MarkdownCache,
    summary: summary::Summary,
    /// Tool card contents by entry, item, and whether the result arrived,
    /// so that a frame does not parse results again.
    tool_views: ToolCache,
    /// The turn the timeline shows, by entry; `None` follows the latest.
    timeline_turn: Option<usize>,
    timeline_open: bool,
    client: Client,
    /// The client that controls the session, as the server last said.
    controller: String,
    editor: Entity<Editor>,
    /// Input this viewer sent that the server has not yet recorded.
    sending: Vec<Input>,
    /// Input that failed to send, back in the box with its id.
    unsent: Option<Input>,
    /// Calls that need control, run in order by one worker.
    jobs: async_channel::Sender<Job>,
    /// Counts the frames that named a controller.
    control_frames: u64,
    /// Why the last send failed, or what the next Enter does.
    notice: Option<String>,
    /// Enter was pressed once while another client had control; a second
    /// press takes control and sends.
    confirm: bool,
    /// The turn this viewer asked to stop, until it ends.
    stopping: Option<String>,
    /// The approval this viewer answered, until the decision arrives.
    deciding: Option<String>,
    /// What the server's label routine last wrote of the session.
    label: Option<ev_client::Label>,
    /// Titles of the sessions the servers list, by id, for links.
    titles: HashMap<String, String>,
    /// Where the session sits: its project and the sessions that led to
    /// it, as the window last found them.
    trail: Trail,
    /// The parents whose folded crumbs the reader opened, by id; another
    /// path folds again.
    crumbs_open: Option<Vec<String>>,
    /// The stream has replayed the log and now sends events as they
    /// happen; a turn that starts from then on opens.
    replayed: bool,
    _follow: Task<()>,
    _worker: Task<()>,
    _editor: [Subscription; 2],
}

type Call = Box<dyn FnOnce(&Client, &str) -> Outcome + Send>;
type Done = Box<dyn FnOnce(&mut SessionView, Outcome, &mut Context<SessionView>)>;
type Outcome = Result<(), ev_client::Error>;

/// A call that needs control and what to do with its result.
struct Job {
    claim: bool,
    call: Call,
    done: Done,
}

/// The controller after a refusal named none: another client has it.
const UNKNOWN: &str = "?";

impl EventEmitter<OpenSession> for SessionView {}
impl EventEmitter<Reveal> for SessionView {}

type MarkdownCache = RefCell<HashMap<(usize, usize), Rc<Vec<Block>>>>;
type ToolCache = RefCell<HashMap<(usize, usize, bool), Rc<(tools::Status, tools::Body)>>>;

impl SessionView {
    pub fn new(machine: String, id: String, client: Client, cx: &mut Context<Self>) -> Self {
        let rx = feed::follow(client.clone(), id.clone());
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
        let editor = cx.new(|cx| Editor::new(PLACEHOLDER, cx));
        let (jobs, rx) = async_channel::unbounded();
        let worker = Self::worker(rx, client.clone(), id.clone(), cx);
        let events = [
            cx.subscribe(&editor, |view, _, e: &EditorEvent, cx| match e {
                EditorEvent::Send => view.send(false, false, cx),
                EditorEvent::Queue => view.send(true, false, cx),
                EditorEvent::Interrupt => view.escape(cx),
            }),
            // the send button follows what the box holds.
            cx.observe(&editor, |view, _, cx| {
                if view.confirm {
                    view.confirm = false;
                    view.notice = None;
                }
                cx.notify();
            }),
        ];
        Self {
            machine,
            id,
            transcript: Transcript::default(),
            rows: Vec::new(),
            list,
            at_tail,
            activity: String::new(),
            connection: Connection::Connecting,
            folds: Folds::default(),
            closed_sections: inspector::FOLDED.into_iter().collect(),
            markdown: RefCell::new(HashMap::new()),
            summary: summary::Summary::default(),
            tool_views: RefCell::new(HashMap::new()),
            timeline_turn: None,
            timeline_open: false,
            client,
            controller: String::new(),
            editor,
            sending: Vec::new(),
            unsent: None,
            jobs,
            control_frames: 0,
            notice: None,
            confirm: false,
            stopping: None,
            deciding: None,
            replayed: false,
            label: None,
            titles: HashMap::new(),
            trail: Trail::default(),
            crumbs_open: None,
            _follow: task,
            _worker: worker,
            _editor: events,
        }
    }

    fn apply(&mut self, batch: Vec<Followed>, cx: &mut Context<Self>) {
        let mut reset = false;
        for message in batch {
            match message {
                Followed::Signal(Signal::Connected) => self.connection = Connection::Live,
                Followed::Signal(Signal::Lost(why)) => self.connection = Connection::Lost(why),
                Followed::Signal(Signal::Reset) => {
                    self.transcript = Transcript::default();
                    self.folds = Folds::default();
                    self.replayed = false;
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
                        let live = e.live.unwrap_or_default();
                        self.activity = live.status.activity;
                        self.controller = live.controller;
                        self.control_frames += 1;
                        if !self.replayed {
                            self.replayed = true;
                            // a turn that runs when the reader arrives opens.
                            if self.transcript.state.turn.is_some()
                                && let Some(last) = self.turn_entries().last()
                            {
                                self.folds.open.insert(*last);
                            }
                        }
                    }
                    TYPE_CONTROL => {
                        self.controller = e.control.map(|c| c.client).unwrap_or_default();
                        self.control_frames += 1;
                    }
                    _ => {
                        if e.kind == TYPE_INPUT
                            && let Some(input) = &e.input
                        {
                            self.sending.retain(|s| s.id != input.id);
                        }
                        self.transcript.push(&e);
                        if e.kind == TYPE_TURN_START && self.replayed {
                            let last = self.transcript.entries.len().saturating_sub(1);
                            self.folds.open.insert(last);
                        }
                    }
                },
                Followed::Ended(why) => {
                    // nothing more will arrive to settle what waits.
                    self.connection = Connection::Ended(why);
                    self.sending.clear();
                    self.stopping = None;
                    self.deciding = None;
                }
            }
        }
        let state = &self.transcript.state;
        if self.stopping.is_some() && self.stopping != state.turn {
            self.stopping = None;
        }
        if self.deciding.is_some()
            && self.deciding.as_ref() != state.approval.as_ref().map(|a| &a.id)
        {
            self.deciding = None;
        }
        self.relayout(reset);
        self.summary = summary::summarize(&self.transcript, chrono::Utc::now().fixed_offset());
        let placeholder = if self.transcript.state.turn.is_some() {
            "Steer the running turn"
        } else {
            PLACEHOLDER
        };
        self.editor
            .update(cx, |editor, _| editor.set_placeholder(placeholder));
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

    /// Shows what the label routine last wrote of the session, and the
    /// titles of the sessions it links to.
    pub fn set_label(
        &mut self,
        label: Option<ev_client::Label>,
        titles: HashMap<String, String>,
        cx: &mut Context<Self>,
    ) {
        if self.label != label || self.titles != titles {
            self.label = label;
            self.titles = titles;
            cx.notify();
        }
    }

    /// Shows where the session sits, as the window's listing says.
    pub fn set_trail(&mut self, trail: Trail, cx: &mut Context<Self>) {
        if self.trail != trail {
            self.trail = trail;
            cx.notify();
        }
    }

    /// Shows the crumbs that the bar folded into "...".
    pub fn expand_crumbs(&mut self, cx: &mut Context<Self>) {
        self.crumbs_open = Some(self.parent_ids());
        cx.notify();
    }

    fn parent_ids(&self) -> Vec<String> {
        self.trail.parents.iter().map(|p| p.id.clone()).collect()
    }

    fn control(&self) -> Control {
        Control::of(&self.controller, self.client.id())
    }

    /// Sends what the box holds: now, into the running turn or as a new
    /// one, or queued for the next turn. When another client has control,
    /// the reader confirms first, by `take` or by a second Enter.
    pub fn send(&mut self, queue: bool, take: bool, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).text().trim().to_string();
        if text.is_empty() {
            return;
        }
        if self.transcript.state.closed {
            self.notice = Some("This session is closed".into());
            cx.notify();
            return;
        }
        let claim = match self.control() {
            Control::Other(client) if !take && !self.confirm => {
                self.confirm = true;
                self.notice = Some(format!(
                    "{} has control. Press Enter again to take control and send.",
                    cards::capitalize(composer::who(&client))
                ));
                cx.notify();
                return;
            }
            Control::Other(_) => true,
            Control::Mine | Control::Free => false,
        };
        self.confirm = false;
        self.notice = None;
        // text that failed to send keeps its id, so a send that reached
        // the server after all is not recorded twice.
        let id = match self.unsent.take() {
            Some(unsent) if unsent.text == text => unsent.id,
            _ => ev_client::new_input_id(),
        };
        let input = Input {
            id,
            text,
            mode: if queue { "queue" } else { "steer" }.into(),
        };
        self.sending.push(input.clone());
        self.editor.update(cx, |editor, cx| editor.set_text("", cx));
        self.at_tail.set(true);
        let sent = input.clone();
        self.run(
            claim,
            move |client, session| client.submit(session, &sent),
            move |view, result, cx| view.sent(input, result, cx),
        );
        cx.notify();
    }

    fn sent(&mut self, input: Input, result: Result<(), ev_client::Error>, cx: &mut Context<Self>) {
        // a sent input leaves the list when the server records it.
        let Err(err) = result else { return };
        self.sending.retain(|s| s.id != input.id);
        // the request failed on its way back, but the input arrived.
        if self.transcript.state.seen(&input.id) {
            return;
        }
        let typed = self.editor.read(cx).text().trim().to_string();
        let text = if typed.is_empty() {
            input.text.clone()
        } else {
            format!("{}\n{typed}", input.text)
        };
        self.editor
            .update(cx, |editor, cx| editor.set_text(&text, cx));
        self.notice = Some(match err.code() {
            Some("not_controller") => {
                self.controller = UNKNOWN.into();
                "Another client took control first; your message is back in the box".into()
            }
            Some("closed") => "This session is closed".into(),
            _ => format!("Could not send: {err}. Your message is back in the box."),
        });
        self.unsent = Some(input);
    }

    /// Esc in the box stops the running turn, but never takes control.
    fn escape(&mut self, cx: &mut Context<Self>) {
        if self.transcript.state.turn.is_none() {
            return;
        }
        if let Control::Other(client) = self.control() {
            self.notice = Some(format!(
                "{} has control. Use Take control and stop to stop the turn.",
                cards::capitalize(composer::who(&client))
            ));
            cx.notify();
            return;
        }
        self.interrupt(cx);
    }

    /// Stops the running turn, taking control first when another client
    /// has it; the button that calls this says so.
    pub fn interrupt(&mut self, cx: &mut Context<Self>) {
        let Some(turn) = self.transcript.state.turn.clone() else {
            return;
        };
        self.stopping = Some(turn.clone());
        self.notice = None;
        let claim = matches!(self.control(), Control::Other(_));
        self.run(
            claim,
            move |client, session| client.interrupt(session, &turn),
            |view, result, _| {
                if let Err(err) = result {
                    view.stopping = None;
                    view.failed("stop the turn", &err);
                }
            },
        );
        cx.notify();
    }

    /// Answers an approval, taking control first when another client has
    /// it; the row that calls this says so.
    pub fn decide(&mut self, approval: String, approved: bool, cx: &mut Context<Self>) {
        self.deciding = Some(approval.clone());
        self.notice = None;
        let decision = ev_protocol::Decision {
            approval,
            approved,
            reason: String::new(),
        };
        let claim = matches!(self.control(), Control::Other(_));
        self.run(
            claim,
            move |client, session| client.decide(session, &decision),
            |view, result, _| {
                if let Err(err) = result {
                    view.deciding = None;
                    view.failed("answer the approval", &err);
                }
            },
        );
        cx.notify();
    }

    fn failed(&mut self, what: &str, err: &ev_client::Error) {
        self.notice = Some(if err.code() == Some("not_controller") {
            self.controller = UNKNOWN.into();
            format!("Could not {what}: another client took control first")
        } else {
            format!("Could not {what}: {err}")
        });
    }

    /// Queues a call that needs control. Calls run one at a time, in the
    /// order the reader made them, each claiming first when `claim` says.
    fn run(
        &mut self,
        claim: bool,
        call: impl FnOnce(&Client, &str) -> Result<(), ev_client::Error> + Send + 'static,
        done: impl FnOnce(&mut Self, Result<(), ev_client::Error>, &mut Context<Self>) + 'static,
    ) {
        let job = Job {
            claim,
            call: Box::new(call),
            done: Box::new(done),
        };
        let _ = self.jobs.try_send(job);
    }

    /// Takes queued calls in order and applies each result.
    fn worker(
        rx: async_channel::Receiver<Job>,
        client: Client,
        session: String,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        cx.spawn(async move |this, cx| {
            while let Ok(job) = rx.recv().await {
                let Ok(frames) = this.read_with(cx, |view, _| view.control_frames) else {
                    return;
                };
                let (client, session) = (client.clone(), session.clone());
                let Job { claim, call, done } = job;
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        if claim {
                            client.claim(&session)?;
                        }
                        call(&client, &session)
                    })
                    .await;
                let applied = this.update(cx, |view, cx| {
                    // a control frame names the controller; without one
                    // since the call started, a call that took control,
                    // or found nobody with it, leaves this viewer in control.
                    if result.is_ok()
                        && view.control_frames == frames
                        && (claim || view.controller.is_empty())
                    {
                        view.controller = view.client.id().to_string();
                    }
                    done(view, result, cx);
                    cx.notify();
                });
                if applied.is_err() {
                    return;
                }
            }
        })
    }

    /// Input that waits: sent by this viewer and not yet recorded, or
    /// recorded by the server and not yet run.
    fn waiting(&self) -> Vec<Waiting> {
        let running = self.transcript.state.turn.is_some();
        let mine = self.sending.iter().map(|input| Waiting {
            label: "Sending",
            text: input.text.clone(),
        });
        let queued = self.transcript.state.queue().iter().map(|input| Waiting {
            label: if running && input.mode == "steer" {
                "Steering"
            } else {
                "Queued"
            },
            text: input.text.clone(),
        });
        queued.chain(mine).collect()
    }

    /// Lays the rows out again and has the list measure only those that
    /// changed: a splice moves a reader scrolled inside it to its start.
    fn relayout(&mut self, reset: bool) {
        let rows: Vec<(Row, u64)> = rows(&self.transcript, &self.folds)
            .into_iter()
            .map(|row| (row, shape(&self.transcript, &self.folds, row)))
            .collect();
        if reset {
            self.list.reset(rows.len());
        } else {
            let old = &self.rows;
            let same = |(a, b): (&(Row, u64), &(Row, u64))| a == b;
            let prefix = old.iter().zip(&rows).take_while(|p| same(*p)).count();
            let room = old.len().min(rows.len()) - prefix;
            let suffix = old
                .iter()
                .rev()
                .zip(rows.iter().rev())
                .take(room)
                .take_while(|p| same(*p))
                .count();
            if prefix + suffix != old.len() || old.len() != rows.len() {
                self.list
                    .splice(prefix..old.len() - suffix, rows.len() - prefix - suffix);
            }
        }
        self.rows = rows;
    }

    fn fold<T: std::hash::Hash + Eq>(set: &mut HashSet<T>, key: T) {
        if !set.remove(&key) {
            set.insert(key);
        }
    }

    /// Shows or hides a tool call's output.
    pub fn toggle(&mut self, key: (usize, usize), cx: &mut Context<Self>) {
        Self::fold(&mut self.folds.calls, key);
        self.relayout(false);
        cx.notify();
    }

    /// Shows all of a long prompt or of a call's output, or only its start.
    pub fn toggle_full(&mut self, key: (usize, usize), cx: &mut Context<Self>) {
        Self::fold(&mut self.folds.full, key);
        self.relayout(false);
        cx.notify();
    }

    /// Opens a run of tool calls into one line per call, or closes it.
    pub fn toggle_run(&mut self, key: (usize, usize), cx: &mut Context<Self>) {
        Self::fold(&mut self.folds.runs, key);
        self.relayout(false);
        cx.notify();
    }

    /// Folds a turn into its header, or unfolds it.
    pub fn toggle_turn(&mut self, entry: usize, cx: &mut Context<Self>) {
        Self::fold(&mut self.folds.open, entry);
        self.at_tail.set(false);
        self.relayout(false);
        cx.notify();
    }

    /// Folds every turn, or unfolds them all when all are folded.
    fn toggle_all(&mut self, cx: &mut Context<Self>) {
        if self.folds.open.is_empty() {
            self.folds.open.extend(self.turn_entries());
        } else {
            self.folds.open.clear();
        }
        self.at_tail.set(false);
        self.relayout(false);
        cx.notify();
    }

    pub fn toggle_section(&mut self, name: &'static str, cx: &mut Context<Self>) {
        Self::fold(&mut self.closed_sections, name);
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
        self.folds.open.insert(key.0);
        if let Some(Entry::Turn(turn)) = self.transcript.entries.get(key.0)
            && let Some((start, _)) = runs(turn).into_iter().find(|r| r.0 <= key.1 && key.1 < r.1)
        {
            self.folds.runs.insert((key.0, start));
        }
        self.relayout(false);
        if let Some(ix) = self.rows.iter().position(
            |(row, _)| matches!(*row, Row::Item(e, i) | Row::Nested(e, i) if (e, i) == key),
        ) {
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
        let turns = self.transcript.turns().count();
        [
            self.machine.clone(),
            format!("{} {}", s.session.settings.model, s.session.settings.effort),
            s.session.settings.permissions.clone(),
            format!("{turns} {}", if turns == 1 { "turn" } else { "turns" }),
            format!(
                "{} in · {} out",
                theme::tokens(s.usage.input_tokens),
                theme::tokens(s.usage.output_tokens)
            ),
        ]
        .into_iter()
        .filter(|part| !part.trim().is_empty())
        .collect::<Vec<_>>()
        .join("  ·  ")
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
        let Some((row, _)) = self.rows.get(ix).copied() else {
            return empty();
        };
        let entries = &self.transcript.entries;
        let Some(Entry::Turn(turn)) = entries.get(row_entry(row)) else {
            return match (row, entries.get(row_entry(row))) {
                (Row::Note(_), Some(Entry::Note(note))) => pad(cards::note(note), 16.),
                _ => empty(),
            };
        };
        let previous = ix
            .checked_sub(1)
            .and_then(|i| self.rows.get(i))
            .map(|r| r.0);
        let body = match row {
            Row::Turn(entry) => {
                let collapsed = (!self.folds.open.contains(&entry)).then(|| prompt(turn));
                let header =
                    cards::turn_header(turn, self.turn_number(entry), entry, collapsed, view);
                let top = match previous {
                    None => 14.,
                    Some(Row::Turn(e)) if !self.folds.open.contains(&e) => 6.,
                    Some(_) => 22.,
                };
                return pad(header, top);
            }
            Row::TurnEnd(_) => return pad(cards::turn_end(turn), 10.),
            Row::Run(entry, start) => {
                let end = runs(turn)
                    .into_iter()
                    .find(|r| r.0 == start)
                    .map_or(start, |r| r.1);
                let calls: Vec<_> = turn.items[start..end]
                    .iter()
                    .filter_map(|item| match item {
                        Item::Tool(tool) => Some(tool),
                        _ => None,
                    })
                    .collect();
                let running = turn.end.is_none() && end == turn.items.len();
                cards::run(
                    (entry, start),
                    &calls,
                    self.folds.runs.contains(&(entry, start)),
                    running,
                    view,
                )
            }
            Row::Item(entry, item) | Row::Nested(entry, item) => match turn.items.get(item) {
                Some(Item::User { text, .. }) => {
                    let full = self.folds.full.contains(&(entry, item));
                    cards::user(ix, (entry, item), text, full, view)
                }
                Some(Item::Assistant {
                    text, interrupted, ..
                }) => cards::assistant(ix, text, &self.blocks((entry, item), text), *interrupted),
                Some(Item::Tool(tool)) => {
                    let key = (entry, item);
                    let shown = self.tool_view(key, tool);
                    let (status, body) = &*shown;
                    let shown = cards::Shown {
                        expanded: self.folds.calls.contains(&key),
                        full: self.folds.full.contains(&key),
                    };
                    cards::tool(ix, key, tool, (status, body, shown), &self.machine, view)
                }
                Some(Item::Approval {
                    approval, decision, ..
                }) => cards::approval(approval, decision.as_ref(), self.answer(approval), view),
                Some(Item::Note(note)) => cards::note(note),
                None => empty(),
            },
            Row::Note(_) => empty(),
        };
        let top = self.spacing(row, previous);
        if let Row::Nested(..) = row {
            // calls inside an open run hang from a rule under its chevron.
            let nested = div()
                .ml(px(14.))
                .pl(px(8.))
                .border_l_1()
                .border_color(theme::border())
                .pt(px(2.))
                .child(body)
                .into_any_element();
            return pad(nested, top);
        }
        pad(body, top)
    }

    /// The space above a row: tight between tool calls, looser around
    /// messages.
    fn spacing(&self, row: Row, previous: Option<Row>) -> f32 {
        let entries = &self.transcript.entries;
        let quiet = |r: Option<Row>| match r {
            Some(Row::Run(..) | Row::Nested(..)) => true,
            Some(Row::Item(e, i)) => matches!(
                entries.get(e),
                Some(Entry::Turn(t)) if matches!(t.items.get(i), Some(Item::Tool(_) | Item::Approval { .. }))
            ),
            _ => false,
        };
        match row {
            Row::Nested(..) => 0.,
            _ if quiet(Some(row)) && quiet(previous) => 0.,
            _ if quiet(Some(row)) => 6.,
            _ => 10.,
        }
    }

    fn answer(&self, approval: &ev_protocol::Approval) -> cards::Answer {
        let state = &self.transcript.state;
        cards::Answer {
            open: !state.closed && state.approval.as_ref() == Some(approval),
            busy: self.deciding.as_ref() == Some(&approval.id),
            takes: match self.control() {
                Control::Other(client) => Some(composer::who(&client)),
                _ => None,
            },
        }
    }

    fn turn_number(&self, entry: usize) -> usize {
        self.transcript.entries[..=entry]
            .iter()
            .filter(|e| matches!(e, Entry::Turn(_)))
            .count()
    }
}

/// A row in the reading column, `top` pixels under the one before.
fn pad(body: AnyElement, top: f32) -> AnyElement {
    div()
        .w_full()
        .flex()
        .px_6()
        .child(
            div()
                .w_full()
                .max_w(px(theme::MEASURE))
                .pt(px(top))
                .child(body),
        )
        .into_any_element()
}

/// What the reader asked in a turn, shown when it is folded.
fn prompt(turn: &Turn) -> &str {
    turn.items
        .iter()
        .find_map(|item| match item {
            Item::User { text, .. } => Some(text.trim()),
            _ => None,
        })
        .unwrap_or_default()
}

/// Runs of two or more tool calls in a row, as item ranges.
fn runs(turn: &Turn) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    let mut start = None;
    for (index, item) in turn.items.iter().enumerate() {
        match (item, start) {
            (Item::Tool(_), None) => start = Some(index),
            (Item::Tool(_), Some(_)) | (_, None) => {}
            (_, Some(first)) => {
                if index - first > 1 {
                    runs.push((first, index));
                }
                start = None;
            }
        }
    }
    if let Some(first) = start
        && turn.items.len() - first > 1
    {
        runs.push((first, turn.items.len()));
    }
    runs
}

fn rows(t: &Transcript, folds: &Folds) -> Vec<Row> {
    let mut rows = Vec::new();
    for (entry, e) in t.entries.iter().enumerate() {
        let turn = match e {
            Entry::Turn(turn) => turn,
            Entry::Note(_) => {
                rows.push(Row::Note(entry));
                continue;
            }
        };
        rows.push(Row::Turn(entry));
        if !folds.open.contains(&entry) {
            continue;
        }
        let runs = runs(turn);
        let mut item = 0;
        while item < turn.items.len() {
            if let Some(&(start, end)) = runs.iter().find(|r| r.0 == item) {
                rows.push(Row::Run(entry, start));
                if folds.runs.contains(&(entry, start)) {
                    rows.extend((start..end).map(|i| Row::Nested(entry, i)));
                }
                item = end;
            } else {
                rows.push(Row::Item(entry, item));
                item += 1;
            }
        }
        if turn.end.is_some() {
            rows.push(Row::TurnEnd(entry));
        }
    }
    rows
}

/// What can change in a row once it is shown: a turn ends or folds, a
/// run grows or opens, a call gets its result or shows it, an approval
/// gets its decision.
fn shape(t: &Transcript, folds: &Folds, row: Row) -> u64 {
    let Some(Entry::Turn(turn)) = t.entries.get(row_entry(row)) else {
        return 0;
    };
    match row {
        Row::Turn(entry) => {
            u64::from(turn.end.is_some()) | u64::from(folds.open.contains(&entry)) << 1
        }
        Row::Run(entry, start) => {
            let end = runs(turn)
                .into_iter()
                .find(|r| r.0 == start)
                .map_or(start, |r| r.1);
            let done = turn.items[start..end]
                .iter()
                .filter(|i| matches!(i, Item::Tool(tool) if tool.result.is_some()))
                .count();
            let open = folds.runs.contains(&(entry, start));
            (end as u64) << 32 | (done as u64) << 1 | u64::from(open)
        }
        Row::Item(entry, item) | Row::Nested(entry, item) => match turn.items.get(item) {
            Some(Item::Tool(tool)) => {
                u64::from(tool.result.is_some())
                    | u64::from(folds.calls.contains(&(entry, item))) << 1
                    | u64::from(folds.full.contains(&(entry, item))) << 2
            }
            Some(Item::Approval { decision, .. }) => u64::from(decision.is_some()),
            Some(Item::User { .. }) => u64::from(folds.full.contains(&(entry, item))),
            _ => 0,
        },
        Row::TurnEnd(_) | Row::Note(_) => 0,
    }
}

fn row_entry(row: Row) -> usize {
    match row {
        Row::Turn(e)
        | Row::Item(e, _)
        | Row::Run(e, _)
        | Row::Nested(e, _)
        | Row::TurnEnd(e)
        | Row::Note(e) => e,
    }
}

/// A quiet button in the session's bar.
fn bar_button(id: &'static str, active: bool) -> Stateful<Div> {
    cards::clickable(id)
        .px_2()
        .py_0p5()
        .rounded_md()
        .text_xs()
        .text_color(if active {
            theme::text()
        } else {
            theme::muted()
        })
        .when(active, |b| b.bg(theme::selected()))
        .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
}

impl SessionView {
    /// The bar along the top: where the session sits, what it is doing,
    /// and the view's controls, in a window `width` wide.
    fn bar(&self, title: String, width: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let running = self.transcript.state.turn.is_some();
        let crumbs = self.crumbs(title, width, &cx.entity());
        let status = self.status();
        let all_folded = {
            let turns = self.turn_entries();
            !turns.is_empty() && self.folds.open.is_empty()
        };
        cards::drag_region("session-bar")
            .h(px(theme::BAR))
            .flex_none()
            .flex()
            .items_center()
            .px_6()
            .child(crumbs)
            .child(
                div()
                    .ml_4()
                    .flex_none()
                    .flex()
                    .items_center()
                    .text_xs()
                    .text_color(if running {
                        theme::accent()
                    } else {
                        theme::faint()
                    })
                    .child(div().size(px(6.)).rounded_full().bg(if running {
                        theme::accent()
                    } else {
                        theme::border()
                    }))
                    .child(div().ml_1p5().max_w(px(220.)).truncate().child(status)),
            )
            .children(running.then(|| self.stop_button(cx)))
            .child(
                div().ml_4().flex_none().child(
                    bar_button("fold-all", false)
                        .on_click(cx.listener(|view, _, _, cx| view.toggle_all(cx)))
                        .child(if all_folded { "Unfold all" } else { "Fold all" }),
                ),
            )
            .child(
                div().ml_1().flex_none().child(
                    bar_button("timeline-toggle", self.timeline_open)
                        .on_click(cx.listener(|view, _, _, cx| view.toggle_timeline(cx)))
                        .child("Timeline"),
                ),
            )
    }
}

impl SessionView {
    /// The crumbs from the project to `title`, with the middle ones
    /// folded when the path is long or the bar has no room for it.
    fn crumbs(&self, title: String, width: f32, view: &Entity<Self>) -> Div {
        let trail = &self.trail;
        let mut labels: Vec<&str> = trail
            .project
            .iter()
            .map(|(_, name)| name.as_str())
            .collect();
        labels.extend(trail.parents.iter().map(|p| p.label.as_str()));
        labels.push(&title);
        let open = self.crumbs_open.as_ref() == Some(&self.parent_ids());
        let narrow = !crumbs::fits(&labels, width - CHROME - self.controls_width());
        let folded = crumbs::hidden(trail.parents.len(), open, narrow);
        crumbs::render(trail, title, &folded, view)
    }

    /// About how much of the bar its status and buttons take.
    fn controls_width(&self) -> f32 {
        let stop = if self.transcript.state.turn.is_some() {
            90.
        } else {
            0.
        };
        // the status truncates at 220 pixels.
        #[allow(clippy::cast_precision_loss)]
        let status = (self.status().chars().count() as f32 * 6.5).min(220.);
        status + 200. + stop
    }

    /// Stops the running turn; it names the take-over when another client
    /// has control.
    fn stop_button(&self, cx: &mut Context<Self>) -> Div {
        let label = match (&self.stopping, self.control()) {
            (Some(_), _) => "Stopping",
            (None, Control::Other(_)) => "Take control and stop",
            (None, _) => "Stop",
        };
        let button = bar_button("stop", false)
            .text_color(theme::danger())
            .child(label);
        let button = if self.stopping.is_some() {
            button
        } else {
            button.on_click(cx.listener(|view, _, _, cx| view.interrupt(cx)))
        };
        div().ml_4().flex_none().child(button)
    }
}

impl Render for SessionView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let view: Entity<Self> = cx.entity();
        let width = f32::from(window.viewport_size().width);
        let title = match &self.label {
            Some(label) if !label.title.is_empty() => label.title.clone(),
            _ if self.transcript.state.title.is_empty() => short(&self.id).to_string(),
            _ => self.transcript.state.title.clone(),
        };
        let inspector = inspector::render(
            &inspector::Details {
                transcript: &self.transcript,
                summary: &self.summary,
                label: self.label.as_ref(),
                machine: &self.machine,
                titles: &self.titles,
                closed: &self.closed_sections,
            },
            &view,
        );
        let bar = self.bar(title, width, cx);
        let meta = div().px_6().pb_1().flex().child(
            div()
                .w_full()
                .max_w(px(theme::MEASURE))
                .text_xs()
                .text_color(theme::faint())
                .truncate()
                .child(self.status_line()),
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
        .text_size(px(14.))
        .pb(Pixels::from(24.));
        let composer = Composer {
            editor: &self.editor,
            control: self.control(),
            waiting: self.waiting(),
            notice: self.notice.clone(),
            closed: self.transcript.state.closed,
            empty: self.editor.read(cx).text().trim().is_empty(),
        }
        .render(Box::new(
            cx.listener(|view, _, _, cx| view.send(false, true, cx)),
        ));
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
                    .bg(theme::ground())
                    .child(bar)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .border_t_1()
                            .border_color(theme::border())
                            .child(div().pt_3().child(meta))
                            .children(strip)
                            .child(transcript)
                            .child(composer),
                    ),
            )
            .child(inspector)
    }
}

const PLACEHOLDER: &str = "Send a message";

/// What the window takes beside the bar's crumbs: the sidebar, the
/// inspector, and the bar's padding.
const CHROME: f32 = 272. + 300. + 48.;

/// The first 12 characters of an id, as ev shows them.
pub fn short(id: &str) -> &str {
    id.char_indices().nth(12).map_or(id, |(at, _)| &id[..at])
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::Event;

    fn transcript(name: &str) -> Transcript {
        let path = format!(
            "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
            env!("CARGO_MANIFEST_DIR")
        );
        let events: Vec<Event> = std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        Transcript::from_events(&events)
    }

    #[test]
    fn folds_hide_turns_and_runs() {
        let t = transcript("subagent");
        let mut folds = Folds::default();
        assert!(
            rows(&t, &folds).iter().all(|r| matches!(r, Row::Turn(_))),
            "turns start folded"
        );
        folds.open.extend(
            t.entries
                .iter()
                .enumerate()
                .filter(|(_, e)| matches!(e, Entry::Turn(_)))
                .map(|(i, _)| i),
        );
        let open = rows(&t, &folds);
        let entry = match open[0] {
            Row::Turn(entry) => entry,
            other => panic!("first row: {other:?}"),
        };
        let Some(Entry::Turn(turn)) = t.entries.get(entry) else {
            panic!("not a turn")
        };
        let Some(&(start, end)) = runs(turn).first() else {
            panic!("the fixture has a run of calls")
        };
        assert!(open.contains(&Row::Run(entry, start)));
        assert!(
            !open.contains(&Row::Item(entry, start)),
            "a run hides its calls"
        );

        folds.runs.insert((entry, start));
        let unfolded = rows(&t, &folds);
        let nested = unfolded
            .iter()
            .filter(|r| matches!(r, Row::Nested(..)))
            .count();
        assert_eq!(nested, end - start);
        assert_ne!(
            shape(&t, &folds, Row::Run(entry, start)),
            shape(&t, &Folds::default(), Row::Run(entry, start)),
            "opening a run changes its shape, so the list measures it again"
        );

        folds.open.remove(&entry);
        let folded = rows(&t, &folds);
        assert!(
            !folded
                .iter()
                .any(|r| row_entry(*r) == entry && *r != Row::Turn(entry)),
            "a folded turn shows only its header"
        );
    }
}
