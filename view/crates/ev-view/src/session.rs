//! The transcript of one followed session.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ev_client::{Client, Signal};
use ev_protocol::{
    Entry, Input, Item, Streamed, TYPE_CONTROL, TYPE_INPUT, TYPE_LIVE, TYPE_STATUS, TYPE_TEXT,
    TYPE_TURN_START, Transcript, Turn,
};
use gpui::{
    AnyElement, Context, Div, DragMoveEvent, ElementId, Entity, EventEmitter, ExternalPaths,
    IntoElement, KeyDownEvent, ListAlignment, ListOffset, ListState, ParentElement, Pixels, Render,
    Stateful, Styled, Subscription, Task, Window, div, list, prelude::*, px,
};

use crate::cards;
use crate::commands::{self, Command, Pick, Suggestion};
use crate::composer::{self, Chips, Choice, Composer, Control, Picker, Waiting};
use crate::crumbs::{self, Reveal, Trail};
use crate::diff;
use crate::editor::{Editor, EditorEvent};
use crate::feed::{self, Followed};
use crate::flame;
use crate::icons::{self, Icon};
use crate::inspector;
use crate::markdown::{self, Block, Growing};
use crate::memory;
use crate::question::{self, Asking, Draft};
use crate::refs;
use crate::review;
use crate::subagent::{Child, Clients};
use crate::summary;
use crate::theme;
use crate::timeline;
use crate::tools;

gpui::actions!(ev_view, [ToggleChanges]);

/// Asks the window to open another session, such as a subagent's.
#[derive(Debug, Clone)]
pub struct OpenSession {
    pub machine: String,
    pub session: String,
}

/// Asks the window to open a session this view just created, which no
/// listing may name yet.
#[derive(Debug, Clone)]
pub struct NewSession(pub OpenSession);

/// Tells the window the title and description people set of the
/// session, as its log now says, so the sidebar shows them before the
/// next listing.
#[derive(Debug, Clone)]
pub struct Named(pub ev_protocol::Meta);

/// The state of the stream behind the view.
#[derive(Debug, Clone, PartialEq)]
enum Connection {
    Connecting,
    Live,
    Lost(String),
    Ended(Option<String>),
}

/// Where an item is: in this session, or in the child session of one of
/// its subagent calls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Key {
    /// The subagent call, by entry and item, whose child holds the item.
    pub call: Option<(usize, usize)>,
    pub entry: usize,
    pub item: usize,
}

impl Key {
    fn top(entry: usize, item: usize) -> Self {
        Self {
            call: None,
            entry,
            item,
        }
    }

    fn child(call: (usize, usize), entry: usize, item: usize) -> Self {
        Self {
            call: Some(call),
            entry,
            item,
        }
    }
}

/// A row inside one turn: an item, a run of calls, or a call inside an
/// open run.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Step {
    Item(usize, usize),
    Run(usize, usize),
    Nested(usize, usize),
    /// The turn's plan, where its first plan call is.
    Plan(usize, usize),
    /// What a child does while it has no steps to show.
    Empty,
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
    /// The turn's plan, at its first plan call.
    Plan(usize, usize),
    /// How a finished turn went.
    TurnEnd(usize),
    Note(usize),
    /// A step of the child of a subagent call, under that call.
    Child((usize, usize), Step),
    /// A file of the tests a shell call ran, or one of its cases, under
    /// that call.
    Test(TestRow),
    /// A line of the diff of a file change, under its call.
    Diff(DiffRow),
    /// A block of the text the model streams, at the end of the running
    /// turn, until its message replaces it: one row per final block and
    /// one for the blocks that may still change, so that a frame lays out
    /// only the blocks in view.
    Stream(usize, usize),
}

/// A file of a test run, or a case of it when `case` is set.
#[derive(Debug, Clone, Copy, PartialEq)]
struct TestRow {
    entry: usize,
    item: usize,
    file: usize,
    case: Option<usize>,
    /// The call shows inside an open run.
    nested: bool,
}

impl TestRow {
    fn key(self) -> Key {
        Key::top(self.entry, self.item)
    }
}

/// A line of the diff a call shows, or the row that shows the lines a
/// long diff hides; `edge` says where it sits in the diff's box.
#[derive(Debug, Clone, Copy, PartialEq)]
struct DiffRow {
    entry: usize,
    item: usize,
    line: DiffLine,
    edge: diff::Edge,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum DiffLine {
    Line(usize),
    /// "Show all", and how many lines it shows.
    ShowAll(usize),
}

/// What a reader opened or folded.
#[derive(Debug, Default)]
struct Folds {
    /// Tool calls whose output, or child, shows.
    calls: HashSet<Key>,
    /// Runs of calls shown one per line, by their first item.
    runs: HashSet<Key>,
    /// Turns shown open, by entry; the others show as one line.
    open: HashSet<usize>,
    /// Prompts and open calls that show all of their text, not only its
    /// start.
    full: HashSet<Key>,
    /// Plans the reader opened or folded, by their first call: a plan is
    /// open while its turn runs, and folds once the turn ends.
    plans: HashSet<Key>,
    /// Files and cases of test runs the reader opened or folded, by call,
    /// file, and case: those that failed open, the others fold.
    tests: HashSet<(Key, usize, Option<usize>)>,
    /// Diagrams shown as their source, by message and source hash.
    sources: HashSet<(Key, u64)>,
}

impl Folds {
    fn plan_open(&self, turn: &Turn, key: Key) -> bool {
        turn.end.is_none() != self.plans.contains(&key)
    }

    /// Whether a call's tests show their files: those of a run that
    /// failed do until the reader folds them, the others once opened.
    fn tests_open(&self, key: Key, failed: bool) -> bool {
        failed != self.calls.contains(&key)
    }

    fn test_open(&self, row: TestRow, failed: bool) -> bool {
        failed != self.tests.contains(&(row.key(), row.file, row.case))
    }

    /// Whether a call's diff shows: open until the reader folds it.
    fn diff_open(&self, key: Key) -> bool {
        !self.calls.contains(&key)
    }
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
    /// The refs of answers, by message, built once: the runs they name
    /// finished before the answer.
    refs: RefCell<HashMap<Key, Option<Rc<markdown::Refs>>>>,
    /// The text the model streams, and its Markdown, parsed as it grows.
    streamed: Streamed,
    stream_markdown: Growing,
    summary: summary::Summary,
    /// The finished turns summarized, kept across events.
    summary_memo: summary::Memo,
    /// Tool card contents by entry, item, and whether the result arrived,
    /// so that a frame does not parse results again.
    tool_views: ToolCache,
    timeline_open: bool,
    /// Where the reader is in the timeline panel.
    pub panel: timeline::Panel,
    /// What the timeline panel draws, built when it shows and dropped
    /// when the transcript or a child changes.
    /// The model holds the chart or the graph, as the panel showed.
    flame: RefCell<Option<(bool, Rc<flame::Model>)>>,
    /// The finished turns the timeline laid out, kept across rebuilds.
    flame_memo: RefCell<flame::Memo>,
    client: Client,
    /// The clients of every listed machine, for children elsewhere.
    clients: Clients,
    /// The children of subagent calls the transcript follows, by call.
    children: HashMap<(usize, usize), Child>,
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
    /// The answer to the question that waits, as the reader writes it.
    asking: Asking,
    /// What the server's label routine last wrote of the session.
    label: Option<ev_client::Label>,
    /// The title or description being edited.
    naming: Option<naming::Naming>,
    /// A field to edit once the replay is in, so that the editor starts
    /// from the session's own title rather than an empty log's.
    pending_naming: Option<naming::Field>,
    /// The title and description people set, as last told to the window.
    named: ev_protocol::Meta,
    /// Titles of the sessions the servers list, by id, for links.
    titles: HashMap<String, String>,
    /// Tools whose calls the inspector lists, by name.
    open_tools: HashSet<String>,
    /// The model and effort picked for the next message, empty for the
    /// session's own.
    choice: ev_protocol::Change,
    /// What the server lets a session switch to.
    models: ev_client::Models,
    /// The open menu of the message box.
    picker: Option<Picker>,
    /// The commands that match the box, while it holds a command.
    slash: Option<Vec<Suggestion>>,
    /// The highlighted suggestion.
    slash_at: usize,
    /// The text the suggestions were made for.
    slash_text: String,
    /// A command that needs control waits for a second Enter, because
    /// another client has it.
    confirming: Option<Command>,
    /// Where the session sits: its project and the sessions that led to
    /// it, as the window last found them.
    trail: Trail,
    /// The parents whose folded crumbs the reader opened, by id; another
    /// path folds again.
    crumbs_open: Option<Vec<String>>,
    /// The stream has replayed the log and now sends events as they
    /// happen; a turn that starts from then on opens.
    replayed: bool,
    /// The facts the session met and its own, shown in the inspector,
    /// with the subscriptions to its requests.
    memory: Option<(Entity<memory::MemoryPanel>, [Subscription; 2])>,
    _follow: Task<()>,
    _worker: Task<()>,
    _editor: [Subscription; 2],
    _question: [Subscription; 2],
    /// Redraws when the inspector is resized or hidden.
    _panes: Subscription,
    /// The reader's review: draft comments, where comments show, and
    /// the comment being written.
    reviewing: reviewing::Reviewing,
    /// The Changes view: the files the session and its children changed.
    changing: changing::Changing,
    /// Images on their way with the next message, and the thumbnails of
    /// those sent.
    attaching: attaching::Attaching,
    /// Jev's verdicts on the turns, shown under each turn's end.
    jev: crate::jev::Verdicts,
}

/// The reader asked to continue the session as Jev's verdict suggests,
/// which its notification's action does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JevContinue {
    pub machine: String,
    pub session: String,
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
impl EventEmitter<NewSession> for SessionView {}
impl EventEmitter<Named> for SessionView {}
impl EventEmitter<Reveal> for SessionView {}
impl EventEmitter<JevContinue> for SessionView {}

type MarkdownCache = RefCell<HashMap<Key, Rc<Vec<Block>>>>;
type ToolCache = RefCell<HashMap<(Key, bool), Rc<ToolView>>>;

/// What a tool card shows, built once per result.
struct ToolView {
    status: tools::Status,
    body: tools::Body,
    tests: Option<tools::Tests>,
}

impl SessionView {
    /// Puts the cursor in the message box, for a session just started.
    pub fn focus_box(&self, window: &mut Window, cx: &gpui::App) {
        gpui::Focusable::focus_handle(self.editor.read(cx), cx).focus(window);
    }

    pub fn new(
        machine: String,
        id: String,
        client: Client,
        clients: Clients,
        cx: &mut Context<Self>,
    ) -> Self {
        let rx = feed::follow(client.clone(), id.clone());
        Self::with_feed(machine, id, client, clients, rx, cx)
    }

    /// A view of a session whose events come from `rx`.
    #[allow(clippy::too_many_lines)] // it sets each of the view's fields once
    pub fn with_feed(
        machine: String,
        id: String,
        client: Client,
        clients: Clients,
        rx: async_channel::Receiver<Followed>,
        cx: &mut Context<Self>,
    ) -> Self {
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
        let editor = cx.new(|cx| Editor::new(PLACEHOLDER, cx).with_images());
        let asking = Asking::new(cx);
        let question_events = Self::question_events(&asking.editor, cx);
        let reviewing = reviewing::Reviewing::new(&machine, &id, cx);
        let changing = changing::Changing::new(cx);
        let attaching = attaching::Attaching::new(cx);
        let (jobs, rx) = async_channel::unbounded();
        let worker = Self::worker(rx, client.clone(), id.clone(), cx);
        Self::fetch_models(client.clone(), cx);
        Self::fetch_verdicts(client.clone(), id.clone(), cx);
        let events = [
            cx.subscribe(&editor, |view, _, e: &EditorEvent, cx| match e {
                EditorEvent::Pasted => view.attach_pasted(cx),
                _ if view.slash.is_some() => view.slash_key(*e, cx),
                EditorEvent::Send => view.send(false, false, cx),
                EditorEvent::Queue => view.send(true, false, cx),
                EditorEvent::Interrupt => view.escape(cx),
                EditorEvent::Complete | EditorEvent::Move(_) => {}
            }),
            // the send button and the suggestions follow what the box
            // holds.
            cx.observe(&editor, |view, _, cx| {
                view.edited(cx);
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
            refs: RefCell::new(HashMap::new()),
            streamed: Streamed::default(),
            stream_markdown: Growing::default(),
            summary: summary::Summary::default(),
            summary_memo: summary::Memo::default(),
            tool_views: RefCell::new(HashMap::new()),
            timeline_open: false,
            panel: timeline::Panel::default(),
            flame: RefCell::new(None),
            flame_memo: RefCell::default(),
            client,
            clients,
            children: HashMap::new(),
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
            asking,
            replayed: false,
            memory: None,
            label: None,
            naming: None,
            pending_naming: None,
            named: ev_protocol::Meta::default(),
            titles: HashMap::new(),
            open_tools: HashSet::new(),
            choice: ev_protocol::Change::default(),
            models: ev_client::Models::default(),
            picker: None,
            slash: None,
            slash_at: 0,
            slash_text: String::new(),
            confirming: None,
            trail: Trail::default(),
            crumbs_open: None,
            _follow: task,
            _worker: worker,
            _editor: events,
            _question: question_events,
            _panes: cx.observe_global::<crate::layout::Panes>(|_, cx| cx.notify()),
            reviewing,
            changing,
            attaching,
            jev: crate::jev::Verdicts::default(),
        }
    }

    /// The goal line atop the transcript, while there is a goal.
    fn goal_line(&self, view: &Entity<Self>) -> Option<Div> {
        let goal = self.transcript.state.goal.as_ref()?;
        if goal.status == "cleared" {
            return None;
        }
        let running = self.transcript.state.turn.is_some();
        Some(crate::goal::line(goal, running, self.jev.goal_open, view))
    }

    /// Shows the goal's verdicts under the turns they judged.
    fn sync_goal_verdicts(&mut self) {
        if let Some(goal) = &self.transcript.state.goal {
            for v in goal.audits.clone() {
                self.jev.put(v);
            }
        }
    }

    /// How the goal stands for the box's suggestions: empty without one.
    fn goal_status(&self) -> String {
        let running = self.transcript.state.turn.is_some();
        self.transcript
            .state
            .goal
            .as_ref()
            .map(|g| crate::goal::status(g, running).0.to_string())
            .unwrap_or_default()
    }

    /// Acts on the goal from its line: Edit puts it in the box to change;
    /// the others run as /goal does.
    pub fn goal_action(&mut self, action: &str, window: &mut Window, cx: &mut Context<Self>) {
        if action == "edit" {
            let objective = self
                .transcript
                .state
                .goal
                .as_ref()
                .map(|g| g.objective.clone())
                .unwrap_or_default();
            self.set_box(&format!("/goal edit {objective}"), cx);
            self.focus_box(window, cx);
            cx.notify();
            return;
        }
        self.command(Command::Goal, Some(action.to_string()), cx);
        cx.notify();
    }

    pub fn toggle_goal_history(&mut self, cx: &mut Context<Self>) {
        self.jev.goal_open = !self.jev.goal_open;
        cx.notify();
    }

    /// Sends a change of the goal: set, edit, pause, resume, or clear.
    fn change_goal(&mut self, value: &str, claim: bool) {
        let change = match value.split_once(' ') {
            Some(("edit", objective)) => ev_protocol::GoalChange {
                action: "edit".into(),
                objective: objective.trim().to_string(),
                ..ev_protocol::GoalChange::default()
            },
            _ if matches!(value, "pause" | "resume" | "clear") => ev_protocol::GoalChange {
                action: value.to_string(),
                ..ev_protocol::GoalChange::default()
            },
            _ => ev_protocol::GoalChange {
                action: "set".into(),
                objective: value.trim().to_string(),
                ..ev_protocol::GoalChange::default()
            },
        };
        self.run(
            claim,
            move |client, id| client.goal(id, &change),
            |view, result, cx| {
                if let Err(err) = result {
                    view.failed("change the goal", &err);
                    cx.notify();
                }
            },
        );
    }

    /// Asks the server for Jev's verdicts on the session's turns.
    fn fetch_verdicts(client: Client, id: String, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let verdicts = cx
                .background_executor()
                .spawn(async move { client.verdicts(&id).unwrap_or_default() })
                .await;
            let _ = this.update(cx, |view, cx| {
                let mut changed = false;
                for v in verdicts {
                    changed |= view.jev.put(v);
                }
                if changed {
                    view.relayout(false);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Shows the verdict a listing carries on the last turn.
    pub fn set_verdict(&mut self, verdict: Option<ev_client::Verdict>, cx: &mut Context<Self>) {
        if let Some(v) = verdict
            && self.jev.put(v)
        {
            self.relayout(false);
            cx.notify();
        }
    }

    /// Shows what the session's notification says: its verdict, and
    /// whether it offers Continue.
    pub fn set_notification(
        &mut self,
        notification: Option<(Option<ev_client::Verdict>, bool)>,
        cx: &mut Context<Self>,
    ) {
        let (verdict, continues) = notification.unwrap_or((None, false));
        let mut changed = verdict.is_some_and(|v| self.jev.put(v));
        if self.jev.can_continue != continues {
            self.jev.can_continue = continues;
            changed = true;
        }
        if changed {
            self.relayout(false);
            cx.notify();
        }
    }

    /// Opens or closes what Jev read for a turn.
    pub fn toggle_why(&mut self, turn: &str, cx: &mut Context<Self>) {
        self.jev.toggle(turn);
        self.relayout(false);
        cx.notify();
    }

    /// Continues the session with Jev's reason, through its notification.
    pub fn continue_jev(&mut self, cx: &mut Context<Self>) {
        cx.emit(JevContinue {
            machine: self.machine.clone(),
            session: self.id.clone(),
        });
    }

    /// The shape of a turn end's verdict line.
    fn verdict_shape(&self, row: Row) -> u64 {
        let Row::TurnEnd(entry) = row else {
            return 0;
        };
        match self.transcript.entries.get(entry) {
            Some(Entry::Turn(turn)) => self
                .jev
                .shape(&turn.id, entry + 1 == self.transcript.entries.len()),
            _ => 0,
        }
    }

    /// A finished turn's end: how long it worked, and Jev's verdict.
    fn turn_end(&self, entry: usize, turn: &ev_protocol::Turn, view: &Entity<Self>) -> AnyElement {
        let end = cards::turn_end(turn);
        let Some(v) = self.jev.get(&turn.id) else {
            return end;
        };
        let last = entry + 1 == self.transcript.entries.len();
        let continues = last && self.jev.can_continue && v.verdict != "verified";
        div()
            .flex()
            .flex_col()
            .child(end)
            .child(crate::jev::line(
                v,
                self.jev.is_open(&turn.id),
                continues,
                view,
            ))
            .into_any_element()
    }

    /// Asks the server what models a session may switch to.
    fn fetch_models(client: Client, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let models = cx
                .background_executor()
                .spawn(async move { client.models().unwrap_or_default() })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.models = models;
                view.suggest(cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn apply(&mut self, batch: Vec<Followed>, cx: &mut Context<Self>) {
        let _trace = crate::perf::span("apply");
        let mut reset = false;
        // events change only the last entry or add entries.
        let from = self.transcript.entries.len().saturating_sub(1);
        // a batch of text frames changes only the streaming row.
        let mut only_text = true;
        let mut streamed = false;
        let only_meta = !batch.is_empty()
            && batch.iter().all(|m| {
                matches!(m, Followed::Signal(Signal::Event(e)) if e.kind == ev_protocol::TYPE_META)
            });
        for message in batch {
            if let Followed::Signal(Signal::Event(e)) = &message {
                streamed |= self.streamed.apply(e);
                if e.kind == TYPE_TEXT {
                    continue;
                }
            }
            only_text = false;
            match message {
                Followed::Signal(Signal::Connected) => self.connection = Connection::Live,
                Followed::Signal(Signal::Lost(why)) => self.connection = Connection::Lost(why),
                Followed::Signal(Signal::Reset) => {
                    self.transcript = Transcript::default();
                    streamed |= self.streamed.clear();
                    self.flame_memo.take();
                    self.summary_memo = summary::Memo::default();
                    self.folds = Folds::default();
                    self.replayed = false;
                    self.markdown.borrow_mut().clear();
                    self.refs.borrow_mut().clear();
                    self.tool_views.borrow_mut().clear();
                    self.children.clear();
                    self.panel = timeline::Panel::default();
                    self.reviewing.placed_for = None;
                    self.changing.forget();
                    self.reviewing.composing = None;
                    reset = true;
                }
                Followed::Signal(Signal::Unreadable(seq, why)) => {
                    self.transcript.unreadable(seq, why);
                }
                Followed::Signal(Signal::Event(e)) => self.event(*e),
                Followed::Ended(why) => {
                    // nothing more will arrive to settle what waits.
                    self.connection = Connection::Ended(why);
                    self.sending.clear();
                    self.stopping = None;
                    self.deciding = None;
                    if let Some(draft) = self.asking.draft.as_mut() {
                        draft.sending = false;
                    }
                }
            }
        }
        if self.streamed.text.is_empty() {
            self.stream_markdown = Growing::default();
        }
        if only_meta && !reset {
            // an edit of the title or description changes no row.
            self.tell_named(cx);
            cx.notify();
            return;
        }
        if only_text {
            if streamed {
                self.restream();
                self.keep_tail();
                cx.notify();
            }
            return;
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
        self.sync_question(cx);
        self.sync_goal_verdicts();
        // a child followed or dropped changes the rows of its call.
        let from = if self.sync_children(cx) { 0 } else { from };
        self.relayout_from(reset, from);
        self.drop_flame();
        self.summary = {
            let _trace = crate::perf::span("summarize");
            let now = chrono::Utc::now().fixed_offset();
            summary::summarize_with(&self.transcript, now, &mut self.summary_memo)
        };
        let placeholder = if self.transcript.state.turn.is_some() {
            "Steer the running turn"
        } else {
            PLACEHOLDER
        };
        self.editor
            .update(cx, |editor, _| editor.set_placeholder(placeholder));
        self.tell_named(cx);
        self.load_thumbs(cx);
        self.sync_memory(cx);
        self.keep_tail();
        cx.notify();
    }

    /// Hands the memory panel what the log says of the facts the session
    /// met; the panel starts once the replay is in, so a reconnect does
    /// not list facts for an empty log.
    fn sync_memory(&mut self, cx: &mut Context<Self>) {
        if !self.replayed {
            return;
        }
        let panel = if let Some((panel, _)) = &self.memory {
            panel.clone()
        } else {
            let scope = memory::Scope::Session(self.id.clone());
            let client = self.client.clone();
            let panel = cx.new(|cx| memory::MemoryPanel::new(client, scope, cx));
            let events = [
                cx.subscribe(&panel, |view, _, jump: &memory::JumpTo, cx| {
                    view.jump((jump.0, jump.1), cx);
                }),
                cx.subscribe(&panel, |_, _, open: &memory::OpenSource, cx| {
                    cx.emit(OpenSession {
                        machine: open.machine.clone(),
                        session: open.session.clone(),
                    });
                }),
            ];
            self.memory = Some((panel.clone(), events));
            panel
        };
        let uses = &self.transcript.memory;
        panel.update(cx, |panel, cx| panel.set_uses(uses, cx));
    }

    /// Tells the window of a new title or description, once the replay
    /// is in: a reconnect starts from an empty log, which is no edit.
    fn tell_named(&mut self, cx: &mut Context<Self>) {
        if self.replayed && self.transcript.state.meta != self.named {
            self.named = self.transcript.state.meta.clone();
            cx.emit(Named(self.named.clone()));
        }
        if self.replayed
            && let Some(field) = self.pending_naming.take()
        {
            self.start_naming(field, cx);
        }
    }

    /// Applies one event or live frame of the stream.
    fn event(&mut self, e: ev_protocol::Event) {
        match e.kind.as_str() {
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
                if let Some(m) = &e.message {
                    self.attaching.want(&m.attachments);
                }
                self.transcript.push(&e);
                if e.kind == TYPE_TURN_START && self.replayed {
                    let last = self.transcript.entries.len().saturating_sub(1);
                    self.folds.open.insert(last);
                }
            }
        }
    }

    /// Keeps the last row in view when it was.
    fn keep_tail(&self) {
        if self.at_tail.get() {
            // past the end: the list clamps it to show the last rows, even
            // before it has measured them.
            self.list.scroll_to(ListOffset {
                item_ix: self.rows.len(),
                offset_in_item: px(0.),
            });
        }
    }

    /// Follows the children the transcript shows, folded while they run
    /// or open, and stops following the others.
    fn sync_children(&mut self, cx: &mut Context<Self>) -> bool {
        let wanted = wanted_children(
            &self.transcript,
            &self.folds,
            self.replayed,
            self.timeline_open,
            self.changing.open,
        );
        let followed = self.children.len();
        self.children
            .retain(|call, _| wanted.iter().any(|(c, _)| c == call));
        let mut changed = self.children.len() != followed;
        let shown = |key: &Key| key.call.is_none_or(|c| wanted.iter().any(|(w, _)| *w == c));
        self.markdown.borrow_mut().retain(|key, _| shown(key));
        self.tool_views
            .borrow_mut()
            .retain(|(key, _), _| shown(key));
        for (call, link) in wanted {
            let machine = if link.machine.is_empty() {
                self.machine.clone()
            } else {
                link.machine
            };
            let client = if machine == self.machine {
                Some(self.client.clone())
            } else {
                self.clients.borrow().get(&machine).cloned()
            };
            let child = self.children.entry(call).or_insert_with(|| {
                changed = true;
                Child::new(machine, link.session)
            });
            if let (true, Some(client)) = (child.waiting(), client) {
                child.start(call, client, cx);
            }
        }
        changed
    }

    /// Takes what the follow of a child reported.
    pub fn child_changed(
        &mut self,
        call: (usize, usize),
        batch: Vec<Followed>,
        cx: &mut Context<Self>,
    ) {
        if !self.children.contains_key(&call) {
            return;
        }
        self.drop_flame();
        let Some(child) = self.children.get_mut(&call) else {
            return;
        };
        let reset = child.apply(batch);
        if child.missing() {
            // its server did not know the child yet: follow it again soon,
            // even if nothing else happens in the meantime.
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(crate::subagent::RETRY_AFTER)
                    .await;
                let _ = this.update(cx, |view, cx| {
                    view.sync_children(cx);
                    cx.notify();
                });
            })
            .detach();
        }
        if reset {
            let theirs = |key: &Key| key.call == Some(call);
            self.markdown.borrow_mut().retain(|key, _| !theirs(key));
            self.tool_views
                .borrow_mut()
                .retain(|(key, _), _| !theirs(key));
        }
        self.relayout(false);
        self.keep_tail();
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
        // a command runs instead; the button that takes control
        // confirms it as a second Enter would.
        if let Some(slash) = &self.slash {
            if let Some(Suggestion {
                pick: Pick::Run(command),
                ..
            }) = slash.get(self.slash_at)
                && take
            {
                self.confirming = Some(*command);
            }
            self.slash_key(EditorEvent::Send, cx);
            return;
        }
        let text = self.editor.read(cx).text().trim().to_string();
        // drafts go as a review, with the box as its summary.
        let review = self.review(&text);
        if text.is_empty() && review.is_none() && self.attaching.pending.is_empty() {
            return;
        }
        let attachments = match self.attaching.ready() {
            Ok(attachments) => attachments,
            Err(why) => {
                self.notice = Some(why);
                cx.notify();
                return;
            }
        };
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
            Some(unsent) if unsent.text == text && unsent.attachments == attachments => unsent.id,
            _ => ev_client::new_input_id(),
        };
        let input = Input {
            id,
            text,
            mode: if queue { "queue" } else { "steer" }.into(),
            review,
            attachments,
        };
        self.sending.push(input.clone());
        self.editor.update(cx, |editor, cx| editor.set_text("", cx));
        self.attaching.pending.clear();
        self.at_tail.set(true);
        let sent = input.clone();
        // a picked model or effort applies from this message on.
        let change = self.change();
        self.run(
            claim,
            move |client, session| {
                if change != ev_protocol::Change::default() {
                    client.configure(session, &change)?;
                }
                client.submit(session, &sent)
            },
            move |view, result, cx| {
                if result.is_ok() {
                    view.choice = ev_protocol::Change::default();
                    if let Some(review) = &input.review {
                        view.reviewed(review, cx);
                    }
                }
                view.sent(input, result, cx);
            },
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
        self.restore_attachments(&input.attachments);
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

    /// Enter in the answer field goes on, and Esc leaves it for the
    /// options; what it holds belongs to the question on screen.
    fn question_events(editor: &Entity<Editor>, cx: &mut Context<Self>) -> [Subscription; 2] {
        [
            cx.subscribe(editor, |view, _, e: &EditorEvent, cx| match e {
                EditorEvent::Send | EditorEvent::Queue => view.question_step(1, cx),
                EditorEvent::Complete | EditorEvent::Move(_) | EditorEvent::Pasted => {}
                // Esc leaves the field for the options.
                EditorEvent::Interrupt => {
                    view.asking.take_focus = true;
                    cx.notify();
                }
            }),
            cx.observe(editor, |view, editor, cx| {
                let text = editor.read(cx).text().to_string();
                if let Some(draft) = view.asking.draft.as_mut()
                    && let Some(slot) = draft.texts.get_mut(draft.step)
                    && *slot != text
                {
                    *slot = text;
                    view.relayout(false);
                }
            }),
        ]
    }

    /// Starts a draft when a question comes to wait, and drops it once
    /// none waits.
    fn sync_question(&mut self, cx: &mut Context<Self>) {
        let waiting = self.transcript.state.question.as_ref();
        let draft = match (waiting, &self.asking.draft) {
            (Some(q), Some(d)) if d.id == q.id => return,
            (Some(q), _) => Some(Draft::new(q)),
            (None, None) => return,
            (None, Some(_)) => None,
        };
        self.asking.take_focus = draft.is_some();
        self.asking.draft = draft;
        self.asking
            .editor
            .update(cx, |editor, cx| editor.set_text("", cx));
    }

    /// Picks an option of the question on screen.
    pub fn pick_option(&mut self, option: usize, cx: &mut Context<Self>) {
        let Some(question) = &self.transcript.state.question else {
            return;
        };
        let Some(draft) = self.asking.draft.as_mut().filter(|d| !d.sending) else {
            return;
        };
        if let Some(query) = question.questions.get(draft.step) {
            draft.pick(query, option);
        }
        self.asking.take_focus = true;
        cx.notify();
    }

    /// Letters pick options, Enter goes to the next question or sends,
    /// and the left arrow goes back.
    pub fn question_key(&mut self, e: &KeyDownEvent, cx: &mut Context<Self>) {
        let key = &e.keystroke;
        if key.modifiers.modified() {
            return;
        }
        match key.key.as_str() {
            "enter" => self.question_step(1, cx),
            "left" => self.question_step(-1, cx),
            other => {
                // the typed character, so that letters follow the layout.
                let typed = key.key_char.as_deref().unwrap_or(other);
                if let Some(option) = question::letter_option(typed) {
                    self.pick_option(option, cx);
                }
            }
        }
    }

    /// Moves `delta` questions on; past the last one, sends the answer.
    pub fn question_step(&mut self, delta: isize, cx: &mut Context<Self>) {
        let Some(question) = &self.transcript.state.question else {
            return;
        };
        let count = question.questions.len();
        let Some(draft) = self.asking.draft.as_mut().filter(|d| !d.sending) else {
            return;
        };
        let Some(next) = draft.step.checked_add_signed(delta) else {
            return;
        };
        if next >= count {
            self.send_answer(cx);
            return;
        }
        draft.step = next;
        let text = draft.texts[next].clone();
        self.asking
            .editor
            .update(cx, |editor, cx| editor.set_text(&text, cx));
        self.asking.take_focus = true;
        self.relayout(false);
        cx.notify();
    }

    /// Sends the draft, taking control first when another client has it;
    /// the form says so.
    fn send_answer(&mut self, cx: &mut Context<Self>) {
        let Some(draft) = self.asking.draft.as_mut() else {
            return;
        };
        draft.sending = true;
        let answer = ev_protocol::Answer {
            question: draft.id.clone(),
            answers: draft.replies(),
            reason: String::new(),
        };
        self.notice = None;
        let claim = matches!(self.control(), Control::Other(_));
        self.run(
            claim,
            move |client, session| client.answer(session, &answer),
            |view, result, _| {
                if let Err(err) = result {
                    if let Some(draft) = view.asking.draft.as_mut() {
                        draft.sending = false;
                    }
                    view.failed("send the answer", &err);
                    view.relayout(false);
                }
            },
        );
        self.relayout(false);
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
        // a review reads as its count, not as the text the model reads.
        let text = |input: &Input| match &input.review {
            Some(r) => format!("Review: {}", review::count(r.comments.len())),
            None if input.text.is_empty() => images(input.attachments.len()),
            None => input.text.clone(),
        };
        let mine = self.sending.iter().map(|input| Waiting {
            label: "Sending",
            text: text(input),
        });
        let queued = self.transcript.state.queue().iter().map(|input| Waiting {
            label: if running && input.mode == "steer" {
                "Steering"
            } else {
                "Queued"
            },
            text: text(input),
        });
        queued.chain(mine).collect()
    }

    /// Lays the rows out again and has the list measure only those that
    /// changed: a splice moves a reader scrolled inside it to its start.
    fn relayout(&mut self, reset: bool) {
        self.relayout_from(reset, 0);
    }

    /// Lays out the rows of the entries from `from` on, when nothing else
    /// changed the rows of those before it.
    fn relayout_from(&mut self, reset: bool, from: usize) {
        let _trace = crate::perf::span("relayout");
        // new comments may land on the rows of any entry.
        let placed = self.reviewing.placed_for;
        self.place();
        let from = if reset || placed != self.reviewing.placed_for {
            0
        } else {
            from
        };
        let kept = self.rows.partition_point(|(row, _)| row_entry(*row) < from);
        let mut rows: Vec<(Row, u64)> = rows_with(
            &self.transcript,
            &self.folds,
            &self.children,
            &self.tool_views,
            from,
        )
        .into_iter()
        .map(|row| {
            let shape = shape(&self.transcript, &self.folds, &self.children, row)
                ^ self.draft_shape(row)
                ^ self.comment_shape(row)
                ^ self.verdict_shape(row);
            (row, shape)
        })
        .collect();
        rows.extend(stream_rows(
            &self.transcript,
            &self.folds,
            &self.streamed,
            &mut self.stream_markdown,
        ));
        if reset {
            self.list.reset(rows.len());
        } else {
            let old = &self.rows[kept..];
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
                let count = rows.len() - prefix - suffix;
                let range = kept + prefix..kept + old.len() - suffix;
                self.splice(range, &rows[prefix..prefix + count]);
            }
        }
        self.rows.truncate(kept);
        self.rows.extend(rows);
        if self.changing.open {
            self.changing.forget();
            self.relayout_pane();
        }
    }

    /// Has the list measure the rows in `range` again, now `new`. The
    /// list would move a reader scrolled inside them to their start: one
    /// on a row that stays, though it changed, or inside the streaming
    /// rows, whose text only grew or became its message, stays where they
    /// were.
    fn splice(&self, range: std::ops::Range<usize>, new: &[(Row, u64)]) {
        let top = self.list.logical_scroll_top();
        let keep = match self.rows.get(top.item_ix) {
            _ if !range.contains(&top.item_ix) => None,
            Some((Row::Stream(..), _)) => Some(ListOffset {
                item_ix: range.start,
                offset_in_item: self.offset_below(range.start, top),
            }),
            // a row that stays, even when it grew, such as by a comment
            // under one of its blocks, keeps the reader's place in it.
            Some((old, _)) => new
                .iter()
                .position(|(row, _)| row == old)
                .map(|at| ListOffset {
                    item_ix: range.start + at,
                    offset_in_item: top.offset_in_item,
                }),
            None => None,
        };
        self.list.splice(range, new.len());
        if let Some(top) = keep {
            self.list.scroll_to(top);
        }
    }

    /// How far `top` is below the start of row `ix`, by the heights the
    /// list measured.
    fn offset_below(&self, ix: usize, top: ListOffset) -> Pixels {
        let at = |offset: ListOffset| {
            self.list.scroll_to(offset);
            -self.list.scroll_px_offset_for_scrollbar().y
        };
        let start = at(ListOffset {
            item_ix: ix,
            offset_in_item: px(0.),
        });
        at(top) - start
    }

    /// Measures the streaming rows again as the text grows: the rows of
    /// blocks that became final and the last one. Text frames change no
    /// other row.
    fn restream(&mut self) {
        let start = self
            .rows
            .iter()
            .position(|(row, _)| matches!(row, Row::Stream(..)))
            .unwrap_or(self.rows.len());
        let new = stream_rows(
            &self.transcript,
            &self.folds,
            &self.streamed,
            &mut self.stream_markdown,
        );
        let old = &self.rows[start..];
        let same = old.iter().zip(&new).take_while(|(a, b)| a == b).count();
        if same == old.len() && same == new.len() {
            return;
        }
        self.splice(start + same..self.rows.len(), &new[same..]);
        self.rows.truncate(start);
        self.rows.extend(new);
    }

    /// What the reader did in the form of a waiting question that changes
    /// its height; zero for other rows.
    fn draft_shape(&self, row: Row) -> u64 {
        let (Row::Item(entry, item), Some(draft)) = (row, &self.asking.draft) else {
            return 0;
        };
        match self.transcript.entries.get(entry) {
            Some(Entry::Turn(turn)) => match turn.items.get(item) {
                Some(Item::Question {
                    question,
                    answer: None,
                    ..
                }) if question.id == draft.id => draft.shape() << 2,
                _ => 0,
            },
            _ => 0,
        }
    }

    fn fold<T: std::hash::Hash + Eq>(set: &mut HashSet<T>, key: T) {
        if !set.remove(&key) {
            set.insert(key);
        }
    }

    /// Shows or hides a tool call's output, or a subagent's child.
    pub fn toggle(&mut self, key: Key, cx: &mut Context<Self>) {
        Self::fold(&mut self.folds.calls, key);
        self.sync_children(cx);
        self.relayout(false);
        cx.notify();
    }

    /// Shows all of a long prompt or of a call's output, or only its start.
    pub fn toggle_full(&mut self, key: Key, cx: &mut Context<Self>) {
        Self::fold(&mut self.folds.full, key);
        self.relayout(false);
        cx.notify();
    }

    /// Shows a message's diagram as its source, or as a diagram again.
    pub fn toggle_source(&mut self, key: Key, hash: u64, cx: &mut Context<Self>) {
        Self::fold(&mut self.folds.sources, (key, hash));
        self.relayout(false);
        cx.notify();
    }

    /// What the reader may do with the diagrams of the message at `key`.
    fn diagrams(&self, key: Key, view: &Entity<Self>) -> markdown::Diagrams {
        let sources = self
            .folds
            .sources
            .iter()
            .filter(|(k, _)| *k == key)
            .map(|&(_, hash)| hash)
            .collect();
        let view = view.clone();
        markdown::Diagrams::new(
            Rc::new(sources),
            Some(Rc::new(move |hash, _, cx| {
                view.update(cx, |v, cx| v.toggle_source(key, hash, cx));
            })),
        )
    }

    /// The refs of this session's answer at `key`: what each names, and
    /// a click that opens its latest call, the run or a later poll, in
    /// the transcript.
    fn refs(
        &self,
        key: Key,
        text: &str,
        marks: &[ev_protocol::Mark],
        view: &Entity<Self>,
    ) -> Option<Rc<markdown::Refs>> {
        self.refs
            .borrow_mut()
            .entry(key)
            .or_insert_with(|| {
                let tips = refs::tips(&self.transcript, text, marks);
                if tips.is_empty() {
                    return None;
                }
                let calls = refs::targets(text, marks);
                let view = view.clone();
                Some(Rc::new(markdown::Refs {
                    tips,
                    open: Rc::new(move |at, _, cx| {
                        let Some(call) = calls.get(&at) else {
                            return;
                        };
                        view.update(cx, |v, cx| {
                            if let Some((entry, item, _)) = refs::find_call(&v.transcript, call) {
                                v.jump((entry, item), cx);
                            }
                        });
                    }),
                }))
            })
            .clone()
    }

    /// Opens a plan into its steps, or folds it to its line.
    pub fn toggle_plan(&mut self, key: Key, cx: &mut Context<Self>) {
        Self::fold(&mut self.folds.plans, key);
        self.relayout(false);
        cx.notify();
    }

    /// Opens a file of a test run into its cases, or a case into its
    /// message, or folds it.
    fn toggle_test(&mut self, row: TestRow, cx: &mut Context<Self>) {
        Self::fold(&mut self.folds.tests, (row.key(), row.file, row.case));
        self.relayout(false);
        cx.notify();
    }

    /// Opens a run of tool calls into one line per call, or closes it.
    pub fn toggle_run(&mut self, key: Key, cx: &mut Context<Self>) {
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
        self.fold_all(!self.folds.open.is_empty(), cx);
    }

    fn fold_all(&mut self, fold: bool, cx: &mut Context<Self>) {
        if fold {
            self.folds.open.clear();
        } else {
            self.folds.open.extend(self.turn_entries());
        }
        self.at_tail.set(false);
        self.relayout(false);
        cx.notify();
    }

    pub fn toggle_section(&mut self, name: &'static str, cx: &mut Context<Self>) {
        Self::fold(&mut self.closed_sections, name);
        cx.notify();
    }

    /// Scrolls the transcript to an item, such as a clicked timeline bar.
    pub fn reveal(&mut self, key: (usize, usize), cx: &mut Context<Self>) {
        self.folds.open.insert(key.0);
        if let Some(Entry::Turn(turn)) = self.transcript.entries.get(key.0)
            && let Some((start, _)) = runs(turn).into_iter().find(|r| r.0 <= key.1 && key.1 < r.1)
        {
            self.folds.runs.insert(Key::top(key.0, start));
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

    /// The settings the next message changes, given the picks.
    fn change(&self) -> ev_protocol::Change {
        let current = &self.transcript.state.session.settings;
        let differs = |pick: &String, now: &String| {
            if pick.is_empty() || pick == now {
                String::new()
            } else {
                pick.clone()
            }
        };
        ev_protocol::Change {
            model: differs(&self.choice.model, &current.model),
            effort: differs(&self.choice.effort, &current.effort),
        }
    }

    /// The model and effort the next message runs with.
    fn picked(&self) -> (String, String) {
        let settings = &self.transcript.state.session.settings;
        let pick = |pick: &String, now: &String| {
            if pick.is_empty() {
                now.clone()
            } else {
                pick.clone()
            }
        };
        (
            pick(&self.choice.model, &settings.model),
            pick(&self.choice.effort, &settings.effort),
        )
    }

    /// Follows an edit of the box: a changed text drops what a second
    /// Enter would have done, and suggests again.
    fn edited(&mut self, cx: &mut Context<Self>) {
        if self.editor.read(cx).text() == self.slash_text {
            return;
        }
        if self.confirm || self.confirming.is_some() {
            self.confirm = false;
            self.confirming = None;
            self.notice = None;
        }
        self.slash_at = 0;
        self.suggest(cx);
    }

    /// Makes the suggestions for what the box holds.
    fn suggest(&mut self, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).text().to_string();
        let (model, effort) = self.picked();
        let choices = commands::Choices {
            models: &self.models.models,
            efforts: &self.models.efforts,
            model: &model,
            effort: &effort,
            goal: &self.goal_status(),
        };
        self.slash = commands::suggest(&text, &choices);
        self.slash_text = text;
        let on = self.slash.as_ref().is_some_and(|s| !s.is_empty());
        self.editor
            .update(cx, |editor, _| editor.set_suggesting(on));
    }

    /// Replaces what the box holds, and suggests for it at once.
    fn set_box(&mut self, text: &str, cx: &mut Context<Self>) {
        self.editor
            .update(cx, |editor, cx| editor.set_text(text, cx));
        self.edited(cx);
    }

    /// A key of the box while it holds a command.
    fn slash_key(&mut self, e: EditorEvent, cx: &mut Context<Self>) {
        let count = self
            .slash
            .as_ref()
            .map_or(0, |s| s.len().min(composer::MAX_CHIPS));
        match e {
            EditorEvent::Move(delta) if count > 0 => {
                // the highlight wraps around the row.
                let back = if delta < 0 { count - 1 } else { 1 };
                self.slash_at = (self.slash_at + back) % count;
            }
            EditorEvent::Interrupt => self.set_box("", cx),
            EditorEvent::Send | EditorEvent::Queue | EditorEvent::Complete if count > 0 => {
                self.pick_slash(self.slash_at, cx);
            }
            EditorEvent::Send | EditorEvent::Queue => {
                self.notice = Some("No command matches; Esc clears the box".into());
            }
            _ => {}
        }
        cx.notify();
    }

    /// Takes a suggestion: runs its command, or shows its choices.
    pub fn pick_slash(&mut self, ix: usize, cx: &mut Context<Self>) {
        let Some(pick) = self
            .slash
            .as_ref()
            .and_then(|s| s.get(ix))
            .map(|s| s.pick.clone())
        else {
            return;
        };
        match pick {
            Pick::Choose(command) => self.set_box(&format!("{} ", command.name()), cx),
            Pick::Run(Command::Help) => self.set_box("/", cx),
            Pick::Run(command) => self.command(command, None, cx),
            Pick::With(command, value) => self.command(command, Some(value), cx),
        }
        cx.notify();
    }

    /// Puts the session's next step in the box, to edit before sending.
    pub fn use_next(&mut self, text: &str, cx: &mut Context<Self>) {
        self.set_box(text, cx);
        cx.notify();
    }

    fn command(&mut self, command: Command, value: Option<String>, cx: &mut Context<Self>) {
        let needs_control = matches!(command, Command::Close | Command::Stop | Command::Goal);
        let claim = needs_control && matches!(self.control(), Control::Other(_));
        if claim && self.confirming != Some(command) {
            let Control::Other(client) = self.control() else {
                return;
            };
            let again = match &value {
                Some(value) => format!("{} {value}", command.name()),
                None => command.name().to_string(),
            };
            self.set_box(&again, cx);
            self.confirming = Some(command);
            let what = match command {
                Command::Close => "close the session",
                Command::Goal => "change the goal",
                _ => "stop the turn",
            };
            self.notice = Some(format!(
                "{} has control. Press Enter again to take control and {what}.",
                cards::capitalize(composer::who(&client))
            ));
            return;
        }
        self.set_box("", cx);
        match (command, value) {
            (Command::New, _) => self.create_session(cx),
            (Command::Close, _) => self.close(claim),
            (Command::Stop, _) if self.transcript.state.turn.is_none() => {
                self.notice = Some("No turn is running".into());
            }
            (Command::Stop, _) => self.interrupt(cx),
            (Command::Model, Some(value)) => self.pick(Picker::Model, value, cx),
            (Command::Effort, Some(value)) => self.pick(Picker::Effort, value, cx),
            (Command::Fold, _) => self.fold_all(true, cx),
            (Command::Unfold, _) => self.fold_all(false, cx),
            (Command::Timeline, _) => self.toggle_timeline(cx),
            (Command::Goal, Some(value)) => self.change_goal(&value, claim),
            _ => {}
        }
    }

    fn close(&mut self, claim: bool) {
        if self.transcript.state.closed {
            self.notice = Some("This session is closed".into());
            return;
        }
        self.run(claim, ev_client::Client::close, |view, result, _| {
            if let Err(err) = result {
                view.failed("close the session", &err);
            }
        });
    }

    /// Starts a session in this one's directory with the model and
    /// effort picked now, and asks the window to open it.
    fn create_session(&mut self, cx: &mut Context<Self>) {
        let (model, effort) = self.picked();
        let session = &self.transcript.state.session;
        let request = ev_client::Create {
            id: ev_client::new_input_id(),
            cwd: session.cwd.clone(),
            model,
            effort,
            permissions: session.settings.permissions.clone(),
        };
        let (client, machine) = (self.client.clone(), self.machine.clone());
        cx.spawn(async move |this, cx| {
            let created = cx
                .background_executor()
                .spawn(async move { client.create(&request) })
                .await;
            let _ = this.update(cx, |view, cx| {
                match created {
                    Ok(info) => cx.emit(NewSession(OpenSession {
                        machine,
                        session: info.id,
                    })),
                    Err(err) => view.failed("start a session", &err),
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Opens a menu of the message box, or closes it.
    pub fn open_picker(&mut self, picker: Option<Picker>, cx: &mut Context<Self>) {
        self.picker = picker;
        cx.notify();
    }

    /// Picks a model or an effort for the next message.
    pub fn pick(&mut self, picker: Picker, value: String, cx: &mut Context<Self>) {
        match picker {
            Picker::Model => self.choice.model = value,
            Picker::Effort => self.choice.effort = value,
        }
        self.picker = None;
        cx.notify();
    }

    /// Jumps to a call from the inspector: reveals it and opens its
    /// output.
    pub fn jump(&mut self, key: (usize, usize), cx: &mut Context<Self>) {
        let call = Key::top(key.0, key.1);
        // a diff shows unless folded; other output shows once opened.
        let diff = match self.transcript.entries.get(key.0) {
            Some(Entry::Turn(turn)) => matches!(turn.items.get(key.1),
                Some(Item::Tool(t)) if tools::has_diff(&t.call, t.result.as_ref())),
            _ => false,
        };
        if diff {
            self.folds.calls.remove(&call);
        } else {
            self.folds.calls.insert(call);
        }
        self.sync_children(cx);
        self.reveal(key, cx);
    }

    /// Lists a tool's calls in the inspector, or folds them again.
    pub fn toggle_tool(&mut self, name: String, cx: &mut Context<Self>) {
        Self::fold(&mut self.open_tools, name);
        cx.notify();
    }

    fn toggle_timeline(&mut self, cx: &mut Context<Self>) {
        self.timeline_open = !self.timeline_open;
        self.drop_flame();
        self.sync_children(cx);
        cx.notify();
    }

    /// Drops the timeline's model, so the next frame builds it again from
    /// what it can keep of this one.
    fn drop_flame(&self) {
        if let Some((false, model)) = self.flame.take() {
            self.flame_memo.borrow_mut().recycle(model);
        }
    }

    fn turn_entries(&self) -> Vec<usize> {
        let entries = self.transcript.entries.iter().enumerate();
        entries
            .filter(|(_, e)| matches!(e, Entry::Turn(_)))
            .map(|(i, _)| i)
            .collect()
    }

    /// What the timeline panel draws, while it shows.
    pub fn flame_model(&self) -> Option<Rc<flame::Model>> {
        if !self.timeline_open {
            return None;
        }
        let mut cache = self.flame.borrow_mut();
        let graph = self.panel.graph;
        if cache.as_ref().is_none_or(|(built, _)| *built != graph) {
            let children: flame::Children = self
                .children
                .iter()
                .map(|(call, child)| (*call, &child.transcript))
                .collect();
            let now = chrono::Utc::now().fixed_offset();
            let _trace = crate::perf::span("flame build");
            let memo = &mut self.flame_memo.borrow_mut();
            let model = flame::build_within(
                &self.transcript,
                &children,
                now,
                memo,
                graph,
                Some(LAY_BUDGET),
            );
            *cache = Some((graph, Rc::new(model)));
        }
        cache.as_ref().map(|(_, model)| Rc::clone(model))
    }

    /// The timeline panel. A long session lays out over a few frames: each
    /// lays out what it has time for and asks for the next.
    fn timeline(&self, view: &Entity<Self>, window: &mut Window) -> Option<AnyElement> {
        let pending = |cache: &Option<(bool, Rc<flame::Model>)>| {
            cache.as_ref().is_some_and(|(_, model)| model.pending > 0)
        };
        if pending(&self.flame.borrow()) {
            self.drop_flame();
        }
        let model = self.flame_model()?;
        if pending(&self.flame.borrow()) {
            crate::perf::next_frame(window);
        }
        Some(timeline::render(&self.panel, &model, view))
    }

    fn tool_view(&self, key: Key, tool: &ev_protocol::ToolCallItem) -> Rc<ToolView> {
        tool_view(&self.tool_views, key, tool)
    }

    fn blocks(&self, key: Key, text: &str) -> Rc<Vec<Block>> {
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
        let _trace = crate::perf::span("row");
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
                let collapsed = (!self.folds.open.contains(&entry)).then(|| {
                    let text = prompt(turn);
                    if text.starts_with(crate::jev::RESUME) {
                        return "Resumed the goal".to_string();
                    }
                    match crate::jev::continuation(text) {
                        Some(reason) => format!(
                            "Continued after Jev \u{b7} {}",
                            crate::cards::capitalize(reason)
                        ),
                        None => text.to_string(),
                    }
                });
                let header = cards::turn_header(
                    turn,
                    self.turn_number(entry),
                    entry,
                    collapsed.as_deref(),
                    view,
                );
                let top = match previous {
                    None => 14.,
                    Some(Row::Turn(e)) if !self.folds.open.contains(&e) => 6.,
                    Some(_) => 22.,
                };
                return pad(header, top);
            }
            Row::TurnEnd(entry) => return pad(self.turn_end(entry, turn, view), 10.),
            Row::Child(call, step) => return self.render_step(ix, call, step, previous, view),
            Row::Test(test) => return self.test_row(ix, turn, test, view),
            Row::Diff(row) => return self.diff_row(ix, turn, row, view),
            Row::Run(entry, start) => self.run_card(ix, turn, Key::top(entry, start), view),
            Row::Plan(entry, item) => self.plan_card(ix, turn, Key::top(entry, item), view),
            Row::Item(entry, item) | Row::Nested(entry, item) => {
                self.item_card(ix, Key::top(entry, item), turn.items.get(item), view)
            }
            Row::Stream(_, part) => self.stream_card(ix, part, view),
            Row::Note(_) => empty(),
        };
        let top = self.spacing(row, previous);
        if let Row::Nested(..) = row {
            return pad(nest(body), top);
        }
        pad(body, top)
    }

    /// A file or a case of a test run, hung from a rule under its call's
    /// mark.
    fn test_row(&self, ix: usize, turn: &Turn, row: TestRow, view: &Entity<Self>) -> AnyElement {
        let Some(Item::Tool(tool)) = turn.items.get(row.item) else {
            return div().into_any_element();
        };
        let shown = self.tool_view(row.key(), tool);
        let Some(file) = shown.tests.as_ref().and_then(|t| t.files.get(row.file)) else {
            return div().into_any_element();
        };
        let toggle = {
            let view = view.clone();
            move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut gpui::App| {
                view.update(cx, |v, cx| v.toggle_test(row, cx));
            }
        };
        let body = match row.case.and_then(|c| file.cases.get(c)) {
            None => {
                let open = self.folds.test_open(row, file.failed);
                cards::test_file(ix, file, open, toggle)
            }
            Some(case) => {
                let failed = case.status == tools::CaseStatus::Fail;
                let open = case.opens() && self.folds.test_open(row, failed);
                cards::test_case(ix, case, open, toggle)
            }
        };
        let spot = review::Spot {
            entry: row.entry,
            item: row.item,
            part: review::Part::Test(row.file, row.case),
        };
        let body = cards::hang(self.anchored(ix, spot, body, view));
        pad(if row.nested { nest(body) } else { body }, 0.)
    }

    /// A line of a call's diff, in the diff's box under the call.
    fn diff_row(&self, ix: usize, turn: &Turn, row: DiffRow, view: &Entity<Self>) -> AnyElement {
        let Some(Item::Tool(tool)) = turn.items.get(row.item) else {
            return div().into_any_element();
        };
        let shown = self.tool_view(Key::top(row.entry, row.item), tool);
        let tools::Body::Diff(diff) = &shown.body else {
            return div().into_any_element();
        };
        let id = ElementId::NamedInteger("diff".into(), ix as u64);
        let body = match row.line {
            DiffLine::Line(line) => {
                let extra = self.line_extra(ix, row, line, view);
                diff::row(diff, id, line, row.edge, extra)
            }
            DiffLine::ShowAll(hidden) => {
                let view = view.clone();
                let key = Key::top(row.entry, row.item);
                diff::show_all(id, hidden, row.edge, move |_, _, cx| {
                    view.update(cx, |v, cx| v.toggle_full(key, cx));
                })
            }
        };
        pad(body, 0.)
    }

    /// A run of calls that starts at `key`, as one line.
    fn run_card(&self, ix: usize, turn: &Turn, key: Key, view: &Entity<Self>) -> AnyElement {
        let end = run_end(turn, key.item);
        let calls: Vec<_> = turn.items[key.item..end]
            .iter()
            .filter_map(|item| match item {
                Item::Tool(tool) if !tool.is_plan() => Some(tool),
                _ => None,
            })
            .collect();
        let running = turn.end.is_none() && end == turn.items.len();
        let open = self.folds.runs.contains(&key);
        cards::run(ix, key, &calls, open, running, view)
    }

    /// The plan of a turn, at its first plan call `key`.
    fn plan_card(&self, ix: usize, turn: &Turn, key: Key, view: &Entity<Self>) -> AnyElement {
        match turn.plan() {
            Some(plan) => {
                let steps = self.plan_steps(ix, key, view);
                cards::plan(ix, key, plan, self.folds.plan_open(turn, key), &steps, view)
            }
            None => div().into_any_element(),
        }
    }

    /// One item, of this session or of a child; a child's messages are
    /// muted and its approvals cannot be answered from here.
    fn item_card(
        &self,
        ix: usize,
        key: Key,
        item: Option<&Item>,
        view: &Entity<Self>,
    ) -> AnyElement {
        let whole = review::Spot {
            entry: key.entry,
            item: key.item,
            part: review::Part::Whole,
        };
        let top = key.call.is_none();
        match item {
            Some(Item::User {
                text,
                input,
                attachments,
                ..
            }) => {
                let card = if let Some(review) = self.review_of(input) {
                    self.review_prompt(ix, key, review, text, view)
                } else {
                    self.user_card(ix, key, text, attachments, view)
                };
                if top {
                    return self.anchored(ix, whole, card, view);
                }
                card
            }
            Some(Item::Assistant {
                text,
                interrupted,
                marks,
                ..
            }) => {
                let blocks = self.blocks(key, text);
                let mut diagrams = self.diagrams(key, view);
                if key.call.is_none() && !marks.is_empty() {
                    diagrams.refs = self.refs(key, text, marks, view);
                }
                let markdown = if top {
                    self.answer_blocks(ix, key, &blocks, &diagrams, view)
                } else {
                    markdown::render(&blocks, &diagrams)
                };
                let card = cards::assistant(ix, text, markdown, *interrupted);
                if key.call.is_none() {
                    return card;
                }
                // a child's words read quieter and smaller than the parent's.
                div()
                    .text_size(px(theme::SMALL))
                    .text_color(theme::muted())
                    .child(card)
                    .into_any_element()
            }
            Some(Item::Tool(tool)) if top => {
                let card = self.tool_card(ix, key, tool, view);
                self.anchored(ix, whole, card, view)
            }
            Some(Item::Tool(tool)) => self.tool_card(ix, key, tool, view),
            Some(Item::Approval {
                approval, decision, ..
            }) => {
                let answer = match key.call {
                    None => self.answer(approval),
                    Some(_) => cards::Answer {
                        open: false,
                        busy: false,
                        takes: None,
                    },
                };
                let full = self.folds.full.contains(&key);
                cards::approval((ix, key, full), approval, decision.as_ref(), answer, view)
            }
            Some(Item::Question {
                question, answer, ..
            }) => {
                let card = match answer {
                    Some(answer) => question::answered(
                        ix,
                        key,
                        question,
                        answer,
                        self.folds.calls.contains(&key),
                        view,
                    ),
                    None => question::waiting(question, self.question_form(key, question), view),
                };
                if top {
                    return self.anchored(ix, whole, card, view);
                }
                card
            }
            Some(Item::Memory { recall, .. }) => {
                let toggle = view.clone();
                cards::recalled(ix, recall, self.folds.calls.contains(&key), move |cx| {
                    toggle.update(cx, |v, cx| v.toggle(key, cx));
                })
            }
            Some(Item::Note(note)) => cards::note(note),
            None => div().into_any_element(),
        }
    }

    /// A part of the streaming text, drawn as its message will be: a
    /// final block, or the blocks that may still change. The first part
    /// carries the message's copy button.
    fn stream_card(&self, ix: usize, part: usize, view: &Entity<Self>) -> AnyElement {
        let _trace = crate::perf::span("stream");
        let [kept, tail] = self.stream_markdown.parts();
        let blocks = kept.get(part..=part).unwrap_or(tail);
        // the message's diagrams share one scale and a source switch, keyed
        // by the item the message will land as.
        let diagrams = stream_key(&self.transcript)
            .map(|key| self.diagrams(key, view))
            .unwrap_or_default()
            .grouped(&[kept, tail]);
        let markdown = markdown::render_parts(&[blocks], &diagrams);
        if part > 0 {
            return markdown;
        }
        cards::assistant(ix, &self.streamed.text, markdown, false)
    }

    fn tool_card(
        &self,
        ix: usize,
        key: Key,
        tool: &ev_protocol::ToolCallItem,
        view: &Entity<Self>,
    ) -> AnyElement {
        let shown = self.tool_view(key, tool);
        let (status, body) = (&shown.status, &shown.body);
        if let Some(tests) = &shown.tests {
            // only this session's runs list their files, in the rows under
            // the call.
            let open = key.call.is_none() && self.folds.tests_open(key, tests.failed > 0);
            return cards::tests(ix, key, tool, tests, open, view);
        }
        // this session's diffs show in the rows under the call.
        let rows = key.call.is_none() && matches!(body, tools::Body::Diff(_));
        let expanded = if rows {
            self.folds.diff_open(key)
        } else {
            self.folds.calls.contains(&key)
        };
        // only this session's calls show their children in place.
        let child = match key.call {
            None => self.children.get(&(key.entry, key.item)),
            Some(_) => None,
        };
        let shown = cards::Shown {
            expanded,
            full: self.folds.full.contains(&key),
            inline: expanded && (child.is_some() || rows),
            live: child.filter(|_| !expanded).and_then(Child::live),
        };
        let machine = key
            .call
            .and_then(|call| self.children.get(&call))
            .map_or(self.machine.as_str(), |c| c.machine.as_str());
        cards::tool(ix, key, tool, (status, body, shown), machine, view)
    }

    /// A step of a child, hung from a rule under its subagent call's mark.
    fn render_step(
        &self,
        ix: usize,
        call: (usize, usize),
        step: Step,
        previous: Option<Row>,
        view: &Entity<Self>,
    ) -> AnyElement {
        let Some(child) = self.children.get(&call) else {
            return div().into_any_element();
        };
        let turn = |entry: usize| match child.transcript.entries.get(entry) {
            Some(Entry::Turn(turn)) => Some(turn),
            _ => None,
        };
        let empty = || div().into_any_element();
        let body = match step {
            Step::Empty => cards::child_status(child.status()),
            Step::Run(entry, start) => turn(entry).map_or_else(empty, |t| {
                self.run_card(ix, t, Key::child(call, entry, start), view)
            }),
            Step::Item(entry, item) => turn(entry).map_or_else(empty, |t| {
                self.item_card(ix, Key::child(call, entry, item), t.items.get(item), view)
            }),
            Step::Nested(entry, item) => turn(entry).map_or_else(empty, |t| {
                nest(self.item_card(ix, Key::child(call, entry, item), t.items.get(item), view))
            }),
            Step::Plan(entry, item) => turn(entry).map_or_else(empty, |t| {
                self.plan_card(ix, t, Key::child(call, entry, item), view)
            }),
        };
        let quiet = |r: Option<Row>| match r {
            Some(Row::Child(c, s)) => step_quiet(&child.transcript, s) || c != call,
            _ => true,
        };
        let top = if quiet(Some(Row::Child(call, step))) && quiet(previous) {
            0.
        } else {
            6.
        };
        let hung = div()
            .ml(px(cards::MARK_CENTER))
            .pl(px(cards::MARK_WIDTH - cards::MARK_CENTER + 4.))
            .border_l_1()
            .border_color(theme::border())
            .pt(px(top))
            .child(body)
            .into_any_element();
        pad(hung, 0.)
    }

    /// The space above a row: tight between tool calls, looser around
    /// messages.
    fn spacing(&self, row: Row, previous: Option<Row>) -> f32 {
        let entries = &self.transcript.entries;
        let quiet = |r: Option<Row>| match r {
            Some(Row::Run(..) | Row::Nested(..) | Row::Child(..) | Row::Test(_) | Row::Diff(_)) => {
                true
            }
            Some(Row::Item(e, i)) => matches!(
                entries.get(e),
                Some(Entry::Turn(t)) if matches!(t.items.get(i), Some(Item::Tool(_) | Item::Approval { .. }))
            ),
            _ => false,
        };
        match row {
            Row::Nested(..) => 0.,
            // a child's steps and a test run's files end with a little
            // air under their rule.
            _ if matches!(previous, Some(Row::Child(..) | Row::Test(_) | Row::Diff(_))) => 6.,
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

    /// The form of a question this viewer can answer: one of this session
    /// that waits, in a session that is open.
    fn question_form(
        &self,
        key: Key,
        question: &ev_protocol::Question,
    ) -> Option<question::Form<'_>> {
        let state = &self.transcript.state;
        let draft = self.asking.draft.as_ref().filter(|d| d.id == question.id)?;
        if key.call.is_some() || state.closed || state.question.as_ref() != Some(question) {
            return None;
        }
        Some(question::Form {
            draft,
            editor: &self.asking.editor,
            focus: &self.asking.focus,
            takes: match self.control() {
                Control::Other(client) => Some(composer::who(&client)),
                _ => None,
            },
        })
    }

    /// This session's calls that show diffs.
    #[cfg(feature = "perf")]
    fn diff_calls(&self) -> Vec<Key> {
        let mut calls = Vec::new();
        for (entry, e) in self.transcript.entries.iter().enumerate() {
            let Entry::Turn(turn) = e else { continue };
            for (item, i) in turn.items.iter().enumerate() {
                if let Item::Tool(tool) = i
                    && tools::has_diff(&tool.call, tool.result.as_ref())
                {
                    calls.push(Key::top(entry, item));
                }
            }
        }
        calls
    }

    /// The chips over the box: the commands that match it, the draft
    /// review, or the session's next step.
    fn chips(&self, empty: bool) -> Chips<'_> {
        let next = self.label.as_ref().map_or("", |l| l.next.trim());
        match &self.slash {
            Some(items) => Chips::Commands {
                items,
                at: self.slash_at,
            },
            None if self.draft_count() > 0 => Chips::Review(self.draft_count()),
            None if empty && !next.is_empty() => Chips::Next(next),
            None => Chips::None,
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

/// Calls inside an open run hang from a rule under its chevron.
fn nest(body: AnyElement) -> AnyElement {
    div()
        .ml(px(14.))
        .pl(px(8.))
        .border_l_1()
        .border_color(theme::border())
        .pt(px(2.))
        .child(body)
        .into_any_element()
}

/// Whether an item joins runs: a subagent call with a child stands on
/// its own line, so that it can open in place, an ask call shows as its
/// questions, and a test run that failed shows its failures.
fn joins_runs(item: &Item) -> bool {
    matches!(item, Item::Tool(tool) if tool.child.is_none() && tool.call.name != ASK
        && !tools::has_diff(&tool.call, tool.result.as_ref())
        && !tools::writes_memory(&tool.call, tool.result.as_ref()))
        && test_facts(Some(item)).is_none_or(|t| t.totals.failed == 0)
}

/// The tool that asks the reader questions.
const ASK: &str = "ask";

/// Whether an item is an ask call whose questions the turn shows.
fn shown_as_question(turn: &Turn, item: &Item) -> bool {
    let Item::Tool(tool) = item else { return false };
    tool.call.name == ASK
        && turn.items.iter().any(
            |i| matches!(i, Item::Question { question, .. } if question.call_id == tool.call.id),
        )
}

fn is_plan(item: &Item) -> bool {
    matches!(item, Item::Tool(tool) if tool.is_plan())
}

/// The turn's first plan call, where its plan shows; later plan calls
/// update that plan in place.
fn first_plan(turn: &Turn) -> Option<usize> {
    turn.items.iter().position(is_plan)
}

/// Runs of two or more tool calls in a row, as item ranges. The first
/// plan call stands apart, and later ones neither join nor end a run.
fn runs(turn: &Turn) -> Vec<(usize, usize)> {
    let plan = first_plan(turn);
    let mut runs = Vec::new();
    // the first item of the open run and how many calls it has.
    let mut open: Option<(usize, usize)> = None;
    for (index, item) in turn.items.iter().enumerate() {
        if is_plan(item) && Some(index) != plan {
            continue;
        }
        match open {
            _ if joins_runs(item) && !is_plan(item) => {
                let (first, calls) = open.unwrap_or((index, 0));
                open = Some((first, calls + 1));
            }
            Some((first, calls)) => {
                if calls > 1 {
                    runs.push((first, index));
                }
                open = None;
            }
            None => {}
        }
    }
    if let Some((first, calls)) = open
        && calls > 1
    {
        runs.push((first, turn.items.len()));
    }
    runs
}

/// Where the run that starts at `start` ends.
fn run_end(turn: &Turn, start: usize) -> usize {
    runs(turn)
        .into_iter()
        .find(|r| r.0 == start)
        .map_or(start, |r| r.1)
}

/// The steps of one turn: its items, with runs of calls as one step and,
/// when `open` says a run is open, its calls under it.
fn steps(turn: &Turn, entry: usize, open: impl Fn(usize) -> bool) -> Vec<Step> {
    let runs = runs(turn);
    let plan = first_plan(turn).filter(|_| turn.plan().is_some());
    let mut steps = Vec::new();
    let mut item = 0;
    while item < turn.items.len() {
        if let Some(&(start, end)) = runs.iter().find(|r| r.0 == item) {
            steps.push(Step::Run(entry, start));
            if open(start) {
                let calls = (start..end).filter(|i| !is_plan(&turn.items[*i]));
                steps.extend(calls.map(|i| Step::Nested(entry, i)));
            }
            item = end;
            continue;
        }
        if Some(item) == plan {
            steps.push(Step::Plan(entry, item));
        } else if !is_plan(&turn.items[item]) && !shown_as_question(turn, &turn.items[item]) {
            steps.push(Step::Item(entry, item));
        }
        item += 1;
    }
    steps
}

/// The steps a child shows under its call: what it did and said, without
/// the task it was given, which the call already shows.
fn child_steps(t: &Transcript, folds: &Folds, call: (usize, usize)) -> Vec<Step> {
    let mut all = Vec::new();
    for (entry, e) in t.entries.iter().enumerate() {
        let Entry::Turn(turn) = e else { continue };
        let open = |start| folds.runs.contains(&Key::child(call, entry, start));
        all.extend(steps(turn, entry, open).into_iter().filter(
            |s| !matches!(s, Step::Item(_, i) if matches!(turn.items[*i], Item::User { .. })),
        ));
    }
    if all.is_empty() {
        all.push(Step::Empty);
    }
    all
}

/// What a tool card shows, from the cache or built once.
fn tool_view(views: &ToolCache, key: Key, tool: &ev_protocol::ToolCallItem) -> Rc<ToolView> {
    let result = tool.result.as_ref();
    views
        .borrow_mut()
        .entry((key, result.is_some()))
        .or_insert_with(|| {
            Rc::new(ToolView {
                status: tools::status(&tool.call, result),
                body: tools::body(&tool.call, result),
                tests: tools::tests(&tool.call, result),
            })
        })
        .clone()
}

#[cfg(test)]
fn rows(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    from: usize,
) -> Vec<Row> {
    rows_with(t, folds, children, &ToolCache::default(), from)
}

/// The rows of the entries from `from` on, with the diffs of `views`.
fn rows_with(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    views: &ToolCache,
    from: usize,
) -> Vec<Row> {
    let mut rows = Vec::new();
    for (entry, e) in t.entries.iter().enumerate().skip(from) {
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
        let open = |start| folds.runs.contains(&Key::top(entry, start));
        for step in steps(turn, entry, open) {
            match step {
                Step::Run(e, i) => rows.push(Row::Run(e, i)),
                Step::Nested(e, i) => {
                    rows.push(Row::Nested(e, i));
                    test_rows(turn, folds, (e, i), true, &mut rows);
                }
                Step::Plan(e, i) => rows.push(Row::Plan(e, i)),
                Step::Item(e, i) => {
                    rows.push(Row::Item(e, i));
                    test_rows(turn, folds, (e, i), false, &mut rows);
                    diff_rows(turn, folds, views, (e, i), &mut rows);
                    let child = children.get(&(e, i));
                    if let Some(child) = child.filter(|_| folds.calls.contains(&Key::top(e, i))) {
                        let steps = child_steps(&child.transcript, folds, (e, i));
                        rows.extend(steps.into_iter().map(|s| Row::Child((e, i), s)));
                    }
                }
                Step::Empty => {}
            }
        }
        if turn.end.is_some() {
            rows.push(Row::TurnEnd(entry));
        }
    }
    rows
}

/// The tests a finished shell call reported, when the call has them.
fn test_facts(item: Option<&Item>) -> Option<&ev_protocol::TestFacts> {
    let Some(Item::Tool(tool)) = item else {
        return None;
    };
    let result = tool
        .result
        .as_ref()
        .filter(|r| !r.failed && !r.interrupted)?;
    let tests = result.facts.as_ref()?.tests.as_ref()?;
    (tool.call.name == "shell" && tests.totals.tests > 0).then_some(tests)
}

/// The files of the tests a call ran, while they show, and the cases of
/// the files that are open.
fn test_rows(
    turn: &Turn,
    folds: &Folds,
    (entry, item): (usize, usize),
    nested: bool,
    rows: &mut Vec<Row>,
) {
    let Some(tests) = test_facts(turn.items.get(item)) else {
        return;
    };
    if !folds.tests_open(Key::top(entry, item), tests.totals.failed > 0) {
        return;
    }
    for (file, f) in tests.files.iter().enumerate() {
        let row = TestRow {
            entry,
            item,
            file,
            case: None,
            nested,
        };
        rows.push(Row::Test(row));
        if folds.test_open(row, f.failed() > 0) {
            rows.extend((0..f.cases.len()).map(|case| {
                Row::Test(TestRow {
                    case: Some(case),
                    ..row
                })
            }));
        }
    }
}

/// The lines of a call's diff while it shows, up to "Show all" unless
/// the reader asked for all.
fn diff_rows(
    turn: &Turn,
    folds: &Folds,
    views: &ToolCache,
    (entry, item): (usize, usize),
    rows: &mut Vec<Row>,
) {
    let Some(Item::Tool(tool)) = turn.items.get(item) else {
        return;
    };
    let key = Key::top(entry, item);
    if !tools::has_diff(&tool.call, tool.result.as_ref()) || !folds.diff_open(key) {
        return;
    }
    let shown = tool_view(views, key, tool);
    let tools::Body::Diff(diff) = &shown.body else {
        return;
    };
    let (count, hidden) = diff::shown(diff, folds.full.contains(&key));
    let total = count + usize::from(hidden > 0);
    let lines = (0..count).map(DiffLine::Line);
    let more = (hidden > 0).then_some(DiffLine::ShowAll(hidden));
    rows.extend(lines.chain(more).enumerate().map(|(n, line)| {
        Row::Diff(DiffRow {
            entry,
            item,
            line,
            edge: diff::Edge {
                first: n == 0,
                last: n + 1 == total,
            },
        })
    }));
}

/// The subagent calls whose children to follow: those the reader opened
/// and, once the stream is live, those that run.
fn wanted_children(
    t: &Transcript,
    folds: &Folds,
    live: bool,
    timeline: bool,
    changes: bool,
) -> Vec<((usize, usize), ev_protocol::Child)> {
    let mut wanted = Vec::new();
    let mut extra = 0;
    for (entry, e) in t.entries.iter().enumerate() {
        let Entry::Turn(turn) = e else { continue };
        for (item, i) in turn.items.iter().enumerate() {
            let Item::Tool(tool) = i else { continue };
            let Some(child) = &tool.child else { continue };
            let running = live && turn.end.is_none() && tool.result.is_none();
            // the Changes view shows what every child changed.
            if running || changes || folds.calls.contains(&Key::top(entry, item)) {
                wanted.push(((entry, item), child.clone()));
            } else if timeline && extra < TIMELINE_CHILDREN {
                // the timeline shows what every child did.
                extra += 1;
                wanted.push(((entry, item), child.clone()));
            }
        }
    }
    wanted
}

/// Whether a step of a child sits tight against the step before it.
fn step_quiet(t: &Transcript, step: Step) -> bool {
    match step {
        Step::Item(e, i) => matches!(
            t.entries.get(e),
            Some(Entry::Turn(turn)) if matches!(turn.items.get(i), Some(Item::Tool(_) | Item::Approval { .. }))
        ),
        Step::Run(..) | Step::Nested(..) | Step::Empty => true,
        Step::Plan(..) => false,
    }
}

/// What can change in a row once it is shown: a turn ends or folds, a
/// run grows or opens, a call gets its result or shows it, an approval
/// gets its decision.
fn shape(
    t: &Transcript,
    folds: &Folds,
    children: &HashMap<(usize, usize), Child>,
    row: Row,
) -> u64 {
    let Some(Entry::Turn(turn)) = t.entries.get(row_entry(row)) else {
        return 0;
    };
    match row {
        Row::Turn(entry) => {
            u64::from(turn.end.is_some()) | u64::from(folds.open.contains(&entry)) << 1
        }
        Row::Run(entry, start) => run_shape(turn, folds, Key::top(entry, start)),
        Row::Plan(entry, item) => plan_shape(turn, folds, Key::top(entry, item)),
        Row::Item(entry, item) | Row::Nested(entry, item) => {
            item_shape(turn, folds, Key::top(entry, item))
        }
        Row::Child(call, step) => children
            .get(&call)
            .map_or(0, |child| step_shape(&child.transcript, folds, call, step)),
        Row::Test(row) => test_facts(turn.items.get(row.item))
            .and_then(|t| t.files.get(row.file))
            .map_or(0, |file| {
                let failed = match row.case {
                    None => file.failed() > 0,
                    Some(case) => file
                        .cases
                        .get(case)
                        .is_some_and(ev_protocol::TestCase::failed),
                };
                u64::from(folds.test_open(row, failed))
            }),
        // relayout gives the streaming rows their own shapes; a diff
        // row's place is part of the row.
        Row::TurnEnd(_) | Row::Note(_) | Row::Stream(..) | Row::Diff(_) => 0,
    }
}

/// The entry of the turn whose streaming text shows, while the running
/// turn is open and the model streams text.
fn stream_entry(t: &Transcript, folds: &Folds, streamed: &Streamed) -> Option<usize> {
    let entry = t.entries.len().checked_sub(1)?;
    let running = matches!(t.entries.get(entry), Some(Entry::Turn(turn)) if turn.end.is_none());
    (running && !streamed.text.is_empty() && folds.open.contains(&entry)).then_some(entry)
}

/// The streaming rows with their shapes, after parsing what the text
/// added: a row per final block, which never changes, then one for the
/// blocks that may, shaped by the text's length.
fn stream_rows(
    t: &Transcript,
    folds: &Folds,
    streamed: &Streamed,
    growing: &mut Growing,
) -> Vec<(Row, u64)> {
    let Some(entry) = stream_entry(t, folds, streamed) else {
        return Vec::new();
    };
    growing.update(&streamed.text);
    let [kept, tail] = growing.parts();
    // a part's diagrams shown as source change its height.
    let sources = |blocks: &[Block]| {
        stream_key(t).map_or(0, |key| {
            markdown::diagram_hashes(blocks)
                .into_iter()
                .filter(|&hash| folds.sources.contains(&(key, hash)))
                .fold(0, |shape, hash| shape ^ hash)
        })
    };
    let mut rows: Vec<(Row, u64)> = (0..kept.len())
        .map(|part| (Row::Stream(entry, part), sources(&kept[part..=part])))
        .collect();
    if !tail.is_empty() || rows.is_empty() {
        let shape = streamed.text.len() as u64 ^ sources(tail);
        rows.push((Row::Stream(entry, kept.len()), shape));
    }
    rows
}

/// The key the streaming text's message will have once it lands, so that
/// a diagram shown as source while streaming stays so.
fn stream_key(t: &Transcript) -> Option<Key> {
    let entry = t.entries.len().checked_sub(1)?;
    match t.entries.get(entry) {
        Some(Entry::Turn(turn)) => Some(Key::top(entry, turn.items.len())),
        _ => None,
    }
}

fn step_shape(t: &Transcript, folds: &Folds, call: (usize, usize), step: Step) -> u64 {
    let (Step::Run(entry, item)
    | Step::Item(entry, item)
    | Step::Nested(entry, item)
    | Step::Plan(entry, item)) = step
    else {
        return 0;
    };
    let Some(Entry::Turn(turn)) = t.entries.get(entry) else {
        return 0;
    };
    let key = Key::child(call, entry, item);
    match step {
        Step::Run(..) => run_shape(turn, folds, key),
        Step::Plan(..) => plan_shape(turn, folds, key),
        _ => item_shape(turn, folds, key),
    }
}

/// A plan changes with every plan call, and when it opens or folds.
fn plan_shape(turn: &Turn, folds: &Folds, key: Key) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::hash::DefaultHasher::new();
    turn.plan().hash(&mut hasher);
    folds.plan_open(turn, key).hash(&mut hasher);
    hasher.finish()
}

fn run_shape(turn: &Turn, folds: &Folds, key: Key) -> u64 {
    let end = run_end(turn, key.item);
    let done = turn.items[key.item..end]
        .iter()
        .filter(|i| matches!(i, Item::Tool(tool) if tool.result.is_some()))
        .count();
    let open = folds.runs.contains(&key);
    (end as u64) << 32 | (done as u64) << 1 | u64::from(open)
}

fn item_shape(turn: &Turn, folds: &Folds, key: Key) -> u64 {
    match turn.items.get(key.item) {
        Some(Item::Tool(tool)) => {
            u64::from(tool.result.is_some())
                | u64::from(folds.calls.contains(&key)) << 1
                | u64::from(folds.full.contains(&key)) << 2
        }
        Some(Item::Approval { decision, .. }) => {
            u64::from(decision.is_some()) | u64::from(folds.full.contains(&key)) << 1
        }
        Some(Item::Question { answer, .. }) => {
            u64::from(answer.is_some()) | u64::from(folds.calls.contains(&key)) << 1
        }
        Some(Item::User { .. }) => u64::from(folds.full.contains(&key)),
        Some(Item::Memory { .. }) => u64::from(folds.calls.contains(&key)),
        // a diagram shown as source is as tall as its source.
        Some(Item::Assistant { .. }) => folds
            .sources
            .iter()
            .filter(|(k, _)| *k == key)
            .fold(0, |shape, &(_, hash)| shape ^ hash),
        _ => 0,
    }
}

fn row_entry(row: Row) -> usize {
    match row {
        Row::Turn(e)
        | Row::Item(e, _)
        | Row::Run(e, _)
        | Row::Nested(e, _)
        | Row::Plan(e, _)
        | Row::TurnEnd(e)
        | Row::Note(e)
        | Row::Stream(e, _)
        | Row::Child((e, _), _)
        | Row::Test(TestRow { entry: e, .. })
        | Row::Diff(DiffRow { entry: e, .. }) => e,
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
        let room = width
            - crate::layout::Panes::sidebar_width(cx)
            - crate::layout::Panes::inspector_width(cx);
        let crumbs = self.crumbs(title, room, &cx.entity());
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
                    .child(div().ml_1p5().max_w(px(220.)).truncate().child(status))
                    .children(self.current_step().map(|step| {
                        div()
                            .ml_2()
                            .max_w(px(220.))
                            .truncate()
                            .text_color(theme::faint())
                            .child(step)
                    })),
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
                    bar_button("changes-toggle", self.changing.open)
                        .on_click(
                            cx.listener(|view, _, window, cx| view.toggle_changes(window, cx)),
                        )
                        .child("Changes"),
                ),
            )
            .child(
                div().ml_1().flex_none().child(
                    bar_button("timeline-toggle", self.timeline_open)
                        .on_click(cx.listener(|view, _, _, cx| view.toggle_timeline(cx)))
                        .child("Timeline"),
                ),
            )
            .child({
                let open = crate::layout::Panes::of(cx).inspector_open;
                div().ml_1().flex_none().child(
                    bar_button("inspector-toggle", open)
                        .py_1()
                        .on_click(|_, _, cx| {
                            crate::layout::Panes::toggle(cx);
                            crate::layout::Panes::save(cx);
                        })
                        .child(icons::icon(
                            Icon::PanelRight,
                            13.,
                            if open { theme::text() } else { theme::muted() },
                        )),
                )
            })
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
        crumbs::render(trail, self.title_crumb(title, view), &folded, view)
    }

    /// The session's state for the inspector: from its log and the live
    /// status, which are fresher than a listing.
    pub fn state_line(&self) -> crate::attention::Status {
        let state = &self.transcript.state;
        let last = self.transcript.turns().last();
        let status = if state.closed {
            "closed"
        } else if state.approval.is_some() {
            "approval"
        } else if state.question.is_some() {
            "question"
        } else if state.turn.is_some() {
            "running"
        } else {
            "idle"
        };
        // the approval's call in one line, as a listing's hint says it.
        let waiting = match (&state.approval, &state.question) {
            (Some(a), _) => last
                .and_then(|t| {
                    t.items.iter().find_map(|item| match item {
                        ev_protocol::Item::Tool(tool) if tool.call.id == a.call_id => {
                            Some(tools::hint(&tool.call))
                        }
                        _ => None,
                    })
                })
                .filter(|h| !h.is_empty())
                .unwrap_or_else(|| a.tool.clone()),
            (None, Some(q)) => q
                .questions
                .first()
                .map(|q| q.question.clone())
                .unwrap_or_default(),
            (None, None) => String::new(),
        };
        let facts = crate::attention::Facts {
            status,
            activity: &self.activity,
            started: last.filter(|t| t.end.is_none()).map(|t| t.start),
            ended: last
                .and_then(|t| t.end.as_ref())
                .map(|(time, end)| (*time, end.status.as_str(), end.error.as_str())),
            waiting: &waiting,
            blocked: self
                .label
                .as_ref()
                .filter(|l| l.state == "blocked")
                .map(|l| l.next.as_str()),
        };
        crate::attention::status(&facts, chrono::Utc::now().fixed_offset())
    }

    /// The plan step in progress while a turn runs, for the bar.
    fn current_step(&self) -> Option<String> {
        let state = &self.transcript.state;
        let plan = state.plan.as_ref().filter(|_| state.turn.is_some())?;
        let step = plan.current()?;
        let number = plan.steps.iter().position(|s| std::ptr::eq(s, step))? + 1;
        Some(format!("{number}/{} {}", plan.steps.len(), step.text))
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
        #[allow(clippy::cast_precision_loss)]
        let plan = self
            .current_step()
            .map_or(0., |s| (s.chars().count() as f32 * 6.5).min(220.) + 8.);
        status + plan + 230. + stop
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
        let _trace = crate::perf::span("session");
        self.render_traced(window, cx)
    }
}

impl SessionView {
    /// The transcript's rows. The list lays them out apart from the rest
    /// of the tree, so they inherit no text style: each row sets the
    /// transcript's size itself.
    /// Scrolls the transcript as a scroll wheel over it does: the list
    /// moves and the view that holds it draws again.
    #[cfg(feature = "perf")]
    pub fn scroll_transcript(&mut self, by: Pixels, cx: &mut Context<Self>) {
        self.list.scroll_by(by);
        cx.notify();
    }

    fn transcript_list(&self, view: &Entity<Self>) -> gpui::List {
        let rows_view = view.clone();
        list(self.list.clone(), move |ix, _window, cx| {
            div()
                .text_size(px(theme::TEXT))
                .child(rows_view.read(cx).render_row(ix, &rows_view))
                .into_any_element()
        })
        .flex_1()
        .pb(Pixels::from(24.))
    }

    /// The box and what sits around it.
    fn composer(&self, view: &Entity<Self>, cx: &mut Context<Self>) -> AnyElement {
        let (model, effort) = self.picked();
        let empty = self.editor.read(cx).text().trim().is_empty()
            && self.draft_count() == 0
            && self.attaching.pending.is_empty();
        let chips = self.chips(empty);
        Composer {
            editor: &self.editor,
            choice: Choice {
                model: &model,
                effort: &effort,
                models: &self.models.models,
                efforts: &self.models.efforts,
                open: self.picker,
                view,
            },
            chips,
            attachments: self.attachment_row(view),
            control: self.control(),
            waiting: self.waiting(),
            notice: self.notice.clone(),
            closed: self.transcript.state.closed,
            empty,
        }
        .render(Box::new(
            cx.listener(|view, _, _, cx| view.send(false, true, cx)),
        ))
    }

    fn render_traced(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let view: Entity<Self> = cx.entity();
        self.asking.focus_now(window);
        let width = f32::from(window.viewport_size().width);
        self.focus_naming(window, cx);
        let title = self.title();
        let status = self.state_line();
        let inspector_width = crate::layout::Panes::inspector_width(cx);
        let inspector = (inspector_width > 0.).then(|| {
            inspector::render(
                &inspector::Details {
                    transcript: &self.transcript,
                    summary: &self.summary,
                    status: &status,
                    description: self.description(),
                    describing: self.naming_of(Field::Description),
                    label: self.label.as_ref(),
                    machine: &self.machine,
                    titles: &self.titles,
                    open_tools: &self.open_tools,
                    closed: &self.closed_sections,
                    memory: self.memory.as_ref().map(|(panel, _)| panel),
                },
                &view,
                inspector_width,
            )
        });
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
            self.timeline(&view, window)
        } else {
            None
        };
        let transcript = if self.changing.open {
            self.render_changes(&view)
        } else {
            self.transcript_list(&view).into_any_element()
        };
        let composer = self.composer(&view, cx);
        let preview = self.preview_overlay(window, &view);
        div()
            .flex()
            .size_full()
            .on_action(cx.listener(|view, _: &ToggleChanges, window, cx| {
                view.toggle_changes(window, cx);
            }))
            .on_drop(cx.listener(|view, paths: &ExternalPaths, _, cx| {
                view.attach_paths(paths.paths(), cx);
            }))
            .on_drag_move(|e: &DragMoveEvent<inspector::Resizing>, _, cx| {
                let width = f32::from(e.bounds.right() - e.event.position.x);
                let room = f32::from(e.bounds.size.width);
                crate::layout::Panes::drag_to(width, room, e.drag(cx).from, cx);
            })
            .on_drop(|_: &inspector::Resizing, _, cx| crate::layout::Panes::save(cx))
            .children(preview)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(theme::ground())
                    .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(theme::bubble()))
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
                            .children(self.goal_line(&view))
                            .children(strip)
                            .child(transcript)
                            .child(composer),
                    ),
            )
            .children(inspector)
    }
}

const PLACEHOLDER: &str = "Send a message";

/// How long a frame may spend laying out the turns of the timeline.
const LAY_BUDGET: std::time::Duration = std::time::Duration::from_millis(4);

/// The most children the open timeline follows beyond those shown in
/// place, so a session with many subagents stays cheap.
const TIMELINE_CHILDREN: usize = 32;

/// What the bar takes beside its crumbs and controls: its padding and
/// some room.
const CHROME: f32 = 20. + 48.;

/// A count of images in words.
fn images(count: usize) -> String {
    if count == 1 {
        "1 image".into()
    } else {
        format!("{count} images")
    }
}

/// The first 12 characters of an id, as ev shows them.
pub fn short(id: &str) -> &str {
    id.char_indices().nth(12).map_or(id, |(at, _)| &id[..at])
}

mod attaching;
mod changing;
#[cfg(any(test, feature = "perf"))]
mod fixture;
mod naming;
#[cfg(feature = "perf")]
pub mod perf;
mod reviewing;

pub use naming::{Described, Field, Naming};

/// The events of a session that edits `edits` files, each a diff of
/// `hunks` hunks, for tests.
#[cfg(test)]
pub fn diff_events(edits: usize, hunks: usize) -> Vec<ev_protocol::Event> {
    fixture::diff_session(edits, hunks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::Event;

    fn events(name: &str) -> Vec<Event> {
        let path = format!(
            "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
            env!("CARGO_MANIFEST_DIR")
        );
        std::fs::read_to_string(path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    /// Showing all of an approval's effect changes its row's shape, so
    /// the list measures it again rather than drawing it over the next.
    #[test]
    fn an_unfolded_effect_measures_its_row_again() {
        let t = transcript("approval");
        let (entry, item) = t
            .entries
            .iter()
            .enumerate()
            .find_map(|(e, entry)| match entry {
                Entry::Turn(turn) => turn
                    .items
                    .iter()
                    .position(|i| matches!(i, Item::Approval { .. }))
                    .map(|i| (e, i)),
                Entry::Note(_) => None,
            })
            .expect("an approval");
        let row = Row::Item(entry, item);
        let mut folds = Folds::default();
        let folded = shape(&t, &folds, &HashMap::new(), row);
        folds.full.insert(Key::top(entry, item));
        assert_ne!(shape(&t, &folds, &HashMap::new(), row), folded);
    }

    fn transcript(name: &str) -> Transcript {
        Transcript::from_events(&events(name))
    }

    fn open_all(t: &Transcript, folds: &mut Folds) {
        folds.open.extend(
            t.entries
                .iter()
                .enumerate()
                .filter(|(_, e)| matches!(e, Entry::Turn(_)))
                .map(|(i, _)| i),
        );
    }

    /// The subagent call of the parent fixture, by entry and item.
    fn subagent_call(t: &Transcript) -> (usize, usize) {
        t.entries
            .iter()
            .enumerate()
            .find_map(|(entry, e)| match e {
                Entry::Turn(turn) => turn
                    .items
                    .iter()
                    .position(|i| matches!(i, Item::Tool(tool) if tool.child.is_some()))
                    .map(|item| (entry, item)),
                Entry::Note(_) => None,
            })
            .expect("the fixture has a subagent call")
    }

    fn no_children() -> HashMap<(usize, usize), Child> {
        HashMap::new()
    }

    #[test]
    fn a_diff_shows_its_lines_under_its_call_until_folded() {
        let t = Transcript::from_events(&fixture::diff_session(3, 3));
        let mut folds = Folds::default();
        open_all(&t, &mut folds);
        let views = ToolCache::default();
        let shown = rows_with(&t, &folds, &no_children(), &views, 0);
        // file changes stand alone, each with its 3 hunks of 23 lines and
        // a header each, in one box.
        assert!(!shown.iter().any(|r| matches!(r, Row::Run(..))));
        let lines = |rows: &[Row], item: usize| -> Vec<DiffRow> {
            rows.iter()
                .filter_map(|r| match r {
                    Row::Diff(d) if d.item == item => Some(*d),
                    _ => None,
                })
                .collect()
        };
        let Some(Row::Item(entry, item)) = shown
            .iter()
            .find(|r| matches!(r, Row::Item(_, i) if !lines(&shown, *i).is_empty()))
            .copied()
        else {
            panic!("no diff rows: {shown:?}");
        };
        let first = lines(&shown, item);
        assert_eq!(first.len(), 3 * 24);
        assert!(first[0].edge.first && first.last().unwrap().edge.last);
        assert_eq!(first[1].line, DiffLine::Line(1));
        // building the rows again reuses the diff built once.
        let built = views.borrow().len();
        rows_with(&t, &folds, &no_children(), &views, 0);
        assert_eq!(views.borrow().len(), built);
        folds.calls.insert(Key::top(entry, item));
        assert_eq!(
            lines(&rows_with(&t, &folds, &no_children(), &views, 0), item),
            []
        );
    }

    #[test]
    fn a_long_diff_shows_all_on_request() {
        let t = Transcript::from_events(&fixture::diff_session(1, 8));
        let mut folds = Folds::default();
        open_all(&t, &mut folds);
        let views = ToolCache::default();
        let diff_rows = |folds: &Folds| -> Vec<DiffRow> {
            rows_with(&t, folds, &no_children(), &views, 0)
                .into_iter()
                .filter_map(|r| match r {
                    Row::Diff(d) => Some(d),
                    _ => None,
                })
                .collect()
        };
        let folded = diff_rows(&folds);
        assert_eq!(folded.len(), diff::SHOWN + 1);
        assert_eq!(
            folded.last().unwrap().line,
            DiffLine::ShowAll(8 * 24 - diff::SHOWN)
        );
        let key = Key::top(folded[0].entry, folded[0].item);
        folds.full.insert(key);
        assert_eq!(diff_rows(&folds).len(), 8 * 24);
    }

    #[test]
    fn failed_test_runs_open_to_their_failures() {
        let t = transcript("tests");
        let mut folds = Folds::default();
        open_all(&t, &mut folds);
        let kids = no_children();
        let shown = rows(&t, &folds, &kids, 0);
        let tests: Vec<TestRow> = shown
            .iter()
            .filter_map(|r| match r {
                Row::Test(row) => Some(*row),
                _ => None,
            })
            .collect();
        // the failed run stands apart from the call before it, its file
        // opens to its three cases, and the failed case to its message.
        let (entry, item) = (tests[0].entry, tests[0].item);
        assert!(shown.contains(&Row::Item(entry, item)));
        assert!(!shown.iter().any(|r| matches!(r, Row::Run(..))));
        let cases: Vec<_> = tests.iter().map(|r| (r.file, r.case)).collect();
        assert_eq!(cases, [(0, None), (0, Some(0)), (0, Some(1)), (0, Some(2))]);
        let failed = tests[3];
        let shape = |folds: &Folds, row| shape(&t, folds, &kids, Row::Test(row));
        assert_eq!(shape(&folds, failed), 1);
        assert_eq!(shape(&folds, tests[1]), 0);

        // folding the file hides its cases; folding the call, its files.
        folds.tests.insert((failed.key(), 0, None));
        assert_eq!(
            rows(&t, &folds, &kids, 0)
                .iter()
                .filter(|r| matches!(r, Row::Test(_)))
                .count(),
            1
        );
        folds.calls.insert(failed.key());
        assert!(
            !rows(&t, &folds, &kids, 0)
                .iter()
                .any(|r| matches!(r, Row::Test(_)))
        );
    }

    #[test]
    fn an_ask_call_shows_as_its_questions() {
        let t = transcript("question");
        let mut folds = Folds::default();
        open_all(&t, &mut folds);
        let shown: Vec<&Item> = rows(&t, &folds, &no_children(), 0)
            .into_iter()
            .filter_map(|row| match row {
                Row::Item(e, i) => match &t.entries[e] {
                    Entry::Turn(turn) => turn.items.get(i),
                    Entry::Note(_) => None,
                },
                _ => None,
            })
            .collect();
        assert!(
            !shown
                .iter()
                .any(|i| matches!(i, Item::Tool(tool) if tool.call.name == ASK)),
            "an ask call with questions is hidden"
        );
        assert_eq!(
            shown
                .iter()
                .filter(|i| matches!(i, Item::Question { .. }))
                .count(),
            2
        );
    }

    #[test]
    fn folds_hide_turns_and_runs() {
        let t = transcript("child");
        let kids = no_children();
        let mut folds = Folds::default();
        assert!(
            rows(&t, &folds, &kids, 0)
                .iter()
                .all(|r| matches!(r, Row::Turn(_))),
            "turns start folded"
        );
        open_all(&t, &mut folds);
        let open = rows(&t, &folds, &kids, 0);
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

        folds.runs.insert(Key::top(entry, start));
        let unfolded = rows(&t, &folds, &kids, 0);
        let nested = unfolded
            .iter()
            .filter(|r| matches!(r, Row::Nested(..)))
            .count();
        assert_eq!(nested, end - start);
        assert_ne!(
            shape(&t, &folds, &kids, Row::Run(entry, start)),
            shape(&t, &Folds::default(), &kids, Row::Run(entry, start)),
            "opening a run changes its shape, so the list measures it again"
        );

        folds.open.remove(&entry);
        let folded = rows(&t, &folds, &kids, 0);
        assert!(
            !folded
                .iter()
                .any(|r| row_entry(*r) == entry && *r != Row::Turn(entry)),
            "a folded turn shows only its header"
        );
    }

    #[test]
    fn subagent_calls_stand_alone() {
        let t = transcript("subagent");
        let mut folds = Folds::default();
        open_all(&t, &mut folds);
        let call = subagent_call(&t);
        let rows = rows(&t, &folds, &no_children(), 0);
        assert!(
            rows.contains(&Row::Item(call.0, call.1)),
            "a subagent call has its own line, not a place in a run"
        );
        assert!(!rows.iter().any(|r| matches!(r, Row::Run(..))));
    }

    #[test]
    fn an_open_subagent_call_shows_its_child_under_it() {
        let t = transcript("subagent");
        let call = subagent_call(&t);
        let mut folds = Folds::default();
        open_all(&t, &mut folds);
        let mut kids = no_children();
        let mut child = Child::new("xps".into(), "5d78c9487205".into());
        child.transcript = transcript("child");
        kids.insert(call, child);

        let folded = rows(&t, &folds, &kids, 0);
        assert!(
            !folded.iter().any(|r| matches!(r, Row::Child(..))),
            "a folded call hides its child"
        );

        folds.calls.insert(Key::top(call.0, call.1));
        let open = rows(&t, &folds, &kids, 0);
        let at = open
            .iter()
            .position(|r| *r == Row::Item(call.0, call.1))
            .unwrap();
        let steps: Vec<Step> = open[at + 1..]
            .iter()
            .map_while(|r| match r {
                Row::Child(c, s) if *c == call => Some(*s),
                _ => None,
            })
            .collect();
        let child = &kids[&call].transcript;
        let Some(Entry::Turn(turn)) = child.entries.first() else {
            panic!("the child fixture starts with a turn")
        };
        let (start, end) = runs(turn)[0];
        assert_eq!(
            steps,
            vec![Step::Run(0, start), Step::Item(0, end)],
            "the child's calls fold into a run, its answer follows, its task does not show"
        );
        assert_eq!(
            open.len(),
            folded.len() + steps.len(),
            "the child's rows are the only new rows"
        );

        folds.runs.insert(Key::child(call, 0, start));
        let nested = rows(&t, &folds, &kids, 0)
            .into_iter()
            .filter(|r| matches!(r, Row::Child(_, Step::Nested(..))))
            .count();
        assert_eq!(
            nested,
            end - start,
            "an open run in a child lists its calls"
        );
        assert_ne!(
            shape(&t, &folds, &kids, Row::Child(call, Step::Run(0, start))),
            shape(
                &t,
                &Folds::default(),
                &kids,
                Row::Child(call, Step::Run(0, start))
            ),
        );
    }

    #[test]
    fn a_growing_child_changes_its_rows() {
        let t = transcript("subagent");
        let call = subagent_call(&t);
        let mut folds = Folds::default();
        open_all(&t, &mut folds);
        folds.calls.insert(Key::top(call.0, call.1));
        let mut kids = no_children();
        kids.insert(call, Child::new("xps".into(), "5d78c9487205".into()));
        let empty = rows(&t, &folds, &kids, 0);
        assert!(
            empty.contains(&Row::Child(call, Step::Empty)),
            "a child with no steps says what it does"
        );

        // the child's calls arrive one at a time; the run that holds them
        // grows, so its shape changes and the list measures it again.
        let events = events("child");
        let first_call = events
            .iter()
            .position(|e| e.message.as_ref().is_some_and(|m| m.role == "tool"))
            .unwrap();
        let second_call = first_call + 2;
        let child = kids.get_mut(&call).unwrap();
        child.transcript = Transcript::from_events(&events[..=second_call]);
        let run = Row::Child(call, Step::Run(0, 1));
        let before = shape(&t, &folds, &kids, run);
        assert!(rows(&t, &folds, &kids, 0).contains(&run));
        kids.get_mut(&call).unwrap().transcript =
            Transcript::from_events(&events[..=second_call + 2]);
        assert_ne!(before, shape(&t, &folds, &kids, run));
    }

    #[test]
    fn only_open_or_live_running_children_are_followed() {
        let all = events("subagent");
        // stop before the subagent's result: the call runs.
        let result = all
            .iter()
            .rposition(|e| e.message.as_ref().is_some_and(|m| m.role == "tool"))
            .unwrap();
        let running = Transcript::from_events(&all[..result]);
        let folds = Folds::default();
        assert!(
            wanted_children(&running, &folds, false, false, false).is_empty(),
            "a replay does not load every child it passes"
        );
        assert_eq!(
            wanted_children(&running, &folds, true, false, false).len(),
            1
        );

        let done = transcript("subagent");
        assert!(
            wanted_children(&done, &folds, true, false, false).is_empty(),
            "a finished child shows only when opened"
        );
        assert_eq!(
            wanted_children(&done, &folds, false, true, false).len(),
            1,
            "the open timeline follows every child"
        );
        let mut folds = Folds::default();
        let call = subagent_call(&done);
        folds.calls.insert(Key::top(call.0, call.1));
        let wanted = wanted_children(&done, &folds, false, false, false);
        assert_eq!(wanted.len(), 1);
        assert_eq!(wanted[0].1.machine, "xps");
    }

    #[test]
    fn a_turn_shows_its_plan_once_where_it_began() {
        let t = transcript("plan");
        let kids = no_children();
        let mut folds = Folds::default();
        open_all(&t, &mut folds);
        let e = t
            .entries
            .iter()
            .position(|e| matches!(e, Entry::Turn(_)))
            .unwrap();
        // items: prompt, plan, write, failed plan, plan, shell, plan, answer.
        assert_eq!(
            rows(&t, &folds, &kids, 0),
            [
                Row::Turn(e),
                Row::Item(e, 0),
                Row::Plan(e, 1),
                Row::Run(e, 2),
                Row::Item(e, 7),
                Row::TurnEnd(e)
            ],
            "later plan calls neither show nor end the run"
        );
        folds.runs.insert(Key::top(e, 2));
        let nested: Vec<_> = rows(&t, &folds, &kids, 0)
            .into_iter()
            .filter(|r| matches!(r, Row::Nested(..)))
            .collect();
        assert_eq!(nested, [Row::Nested(e, 2), Row::Nested(e, 5)]);
    }

    #[test]
    fn a_plan_is_open_while_its_turn_runs() {
        let mut events = events("plan");
        let ended = transcript("plan");
        events.pop();
        let running = Transcript::from_events(&events);
        let turn = |t: &Transcript| t.turns().next().unwrap().clone();
        let key = Key::top(0, 1);
        let mut folds = Folds::default();
        assert!(folds.plan_open(&turn(&running), key));
        assert!(!folds.plan_open(&turn(&ended), key));
        folds.plans.insert(key);
        assert!(folds.plan_open(&turn(&ended), key), "the reader opened it");
        let before = plan_shape(&turn(&ended), &folds, key);
        folds.plans.clear();
        assert_ne!(before, plan_shape(&turn(&ended), &folds, key));
    }

    #[test]
    fn streamed_text_shows_at_the_end_of_the_open_running_turn() {
        let mut events = events("plan");
        let ended = transcript("plan");
        events.pop();
        let running = Transcript::from_events(&events);
        let streamed = Streamed {
            text: "## So far".into(),
            gap: false,
        };
        let mut folds = Folds::default();
        open_all(&ended, &mut folds);
        let e = running.entries.len() - 1;
        assert_eq!(stream_entry(&running, &folds, &streamed), Some(e));
        assert_eq!(
            stream_entry(&ended, &folds, &streamed),
            None,
            "the turn ended"
        );
        assert_eq!(stream_entry(&running, &folds, &Streamed::default()), None);
        folds.open.clear();
        assert_eq!(stream_entry(&running, &folds, &streamed), None, "folded");
    }

    #[test]
    fn streamed_text_shows_a_row_per_final_block() {
        let mut events = events("plan");
        events.pop();
        let running = Transcript::from_events(&events);
        let mut folds = Folds::default();
        open_all(&running, &mut folds);
        let e = running.entries.len() - 1;
        let mut growing = Growing::default();
        let mut streamed = Streamed {
            text: "## So far".into(),
            gap: false,
        };
        let rows = stream_rows(&running, &folds, &streamed, &mut growing);
        assert_eq!(rows, [(Row::Stream(e, 0), 9)]);
        streamed.text.push_str("\n\nOne.\n\nTwo.\n\nThree");
        let rows = stream_rows(&running, &folds, &streamed, &mut growing);
        let parts: Vec<Row> = rows.iter().map(|(row, _)| *row).collect();
        assert_eq!(parts.len(), growing.parts()[0].len() + 1);
        assert!(parts.len() > 1, "final blocks get rows of their own");
        assert_eq!(
            rows.last(),
            Some(&(Row::Stream(e, parts.len() - 1), streamed.text.len() as u64))
        );
        assert!(
            rows[..rows.len() - 1].iter().all(|(_, shape)| *shape == 0),
            "final blocks never change"
        );
    }

    /// A streamed diagram shown as source re-measures its row, keyed as
    /// the message will land, so the choice survives the message.
    #[test]
    fn a_streamed_diagram_shown_as_source_changes_its_row() {
        let mut events = events("plan");
        events.pop();
        let running = Transcript::from_events(&events);
        let mut folds = Folds::default();
        open_all(&running, &mut folds);
        let streamed = Streamed {
            text: "Look:\n\n```mermaid\nflowchart LR\n  A --> B\n```\n\nMore.\n\nAnd more".into(),
            gap: false,
        };
        let mut growing = Growing::default();
        let before = stream_rows(&running, &folds, &streamed, &mut growing);
        let hash = crate::diagram::hash("flowchart LR\n  A --> B");
        let key = stream_key(&running).expect("a running turn");
        folds.sources.insert((key, hash));
        let after = stream_rows(&running, &folds, &streamed, &mut growing);
        let changed: Vec<_> = before
            .iter()
            .zip(&after)
            .filter(|(a, b)| a != b)
            .map(|(_, b)| b.1)
            .collect();
        assert_eq!(changed, [hash], "only the diagram's row changes");
    }
}
