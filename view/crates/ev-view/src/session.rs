//! The transcript of one followed session.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ev_client::{Client, Signal};
use ev_protocol::{
    Entry, Input, Item, Streamed, TYPE_CONTROL, TYPE_INPUT, TYPE_LIVE, TYPE_STATUS, TYPE_TEXT,
    TYPE_TURN_START, Transcript,
};
use gpui::{
    AnyElement, Context, Div, DragMoveEvent, Entity, EventEmitter, ExternalPaths, IntoElement,
    KeyDownEvent, ListAlignment, ListState, ParentElement, Render, Stateful, Styled, Subscription,
    Task, Window, div, prelude::*, px,
};

use crate::cards;
use crate::commands::{self, Command, Pick, Suggestion};
use crate::composer::{self, Chips, Choice, Composer, Control, Picker, Waiting};
use crate::crumbs::{self, Reveal, Trail};
use crate::editor::{Editor, EditorEvent};
use crate::feed::{self, Followed};
use crate::flame;
use crate::icons::{self, Icon};
use crate::inspector;
use crate::markdown::{self, Block, Growing};
use crate::memory;
use crate::question::{self, Asking, Draft};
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

    pub fn toggle_section(&mut self, name: &'static str, cx: &mut Context<Self>) {
        flip(&mut self.closed_sections, name);
        cx.notify();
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

    /// Lists a tool's calls in the inspector, or folds them again.
    pub fn toggle_tool(&mut self, name: String, cx: &mut Context<Self>) {
        flip(&mut self.open_tools, name);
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

/// Adds `key` to `set`, or removes it when it is there.
fn flip<T: std::hash::Hash + Eq>(set: &mut HashSet<T>, key: T) {
    if !set.remove(&key) {
        set.insert(key);
    }
}

/// The first 12 characters of an id, as ev shows them.
pub fn short(id: &str) -> &str {
    id.char_indices().nth(12).map_or(id, |(at, _)| &id[..at])
}

mod attaching;
mod changing;
mod drawing;
#[cfg(any(test, feature = "perf"))]
mod fixture;
mod listing;
mod naming;
#[cfg(feature = "perf")]
pub mod perf;
mod reviewing;
mod rows;

pub use naming::{Described, Field, Naming};
use rows::{Folds, Row, ToolCache, wanted_children};

/// The events of a session that edits `edits` files, each a diff of
/// `hunks` hunks, for tests.
#[cfg(test)]
pub fn diff_events(edits: usize, hunks: usize) -> Vec<ev_protocol::Event> {
    fixture::diff_session(edits, hunks)
}
