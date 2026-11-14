//! The transcript of one followed session.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use ev_client::Client;
use ev_gui::{
    AnyElement, AnyView, Context, DragMoveEvent, Entity, EventEmitter, ExternalPaths, IntoElement,
    ListAlignment, ListState, ParentElement, Pixels, Render, Size, Styled, Subscription, Task,
    Window, div, prelude::*, px,
};
use ev_protocol::{Input, Streamed, Transcript};

const TRANSCRIPT_BOTTOM_PADDING: f32 = 24.;

use crate::collections::flip;
use crate::composer::Picker;
use crate::crumbs::{Reveal, Trail};
use crate::editor::Editor;
use crate::feed::Followed;
use crate::inspector;
use crate::markdown::{self, Block, Growing};
use crate::memory;
use crate::question::Asking;
use crate::subagent::{Child, Clients};
use crate::summary;
use crate::theme;
use crate::timeline;

ev_gui::actions!(
    ev_view,
    [ToggleChanges, ToggleFilePreview, OpenExplorer, FindFeed]
);

pub fn search_bindings() -> Vec<ev_gui::KeyBinding> {
    vec![ev_gui::KeyBinding::new("cmd-f", FindFeed, None)]
}

/// Asks the window to open another session, such as a subagent's.
#[derive(Debug, Clone)]
pub struct OpenSession {
    pub machine: String,
    pub session: String,
}

/// Opens a linked message after the destination finishes replaying.
#[derive(Debug, Clone)]
pub(crate) struct OpenAt {
    pub session: OpenSession,
    pub seq: u64,
}

/// Asks the window to open a session this view just created, which no
/// listing may name yet.
#[derive(Debug, Clone)]
pub struct NewSession(pub OpenSession);

#[derive(Debug, Clone)]
pub(crate) struct CompanionCreated {
    pub session: OpenSession,
    pub dock: bool,
}
pub(crate) struct OpenContextDock;
pub(crate) struct HideContextDock;

/// Asks the window to review this session before archiving its workspace.
pub struct RequestArchive;

/// Reports a settled fork, including failures from a hidden source.
pub(crate) struct ForkSettled(pub Option<String>);

#[derive(Clone)]
pub struct RequestNew {
    pub machine: String,
    pub request: ev_client::Create,
}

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
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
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

    /// The entry of this session's transcript whose rows show the item.
    fn row_entry(self) -> usize {
        self.call.map_or(self.entry, |(entry, _)| entry)
    }
}

pub struct SessionView {
    pub machine: String,
    pub id: String,
    /// synthetic presentation never starts external work.
    showcase: showcase::Mode,
    transcript: Transcript,
    /// The rows the list shows, each with its shape when last measured.
    rows: Vec<(Row, u64)>,
    list: ListState,
    /// The list's width while it draws its rows, which lets an answer
    /// reuse the places its blocks took.
    list_width: Rc<Cell<Option<Pixels>>>,
    /// The bar, the transcript and the inspector, drawn as views of
    /// their own.
    panes: pane::Panes,
    /// the window owns navigation; this view only places its strip.
    tab_strip: Option<AnyView>,
    presentation: pane::Presentation,
    surface: Rc<Cell<Option<Size<Pixels>>>>,
    restore_anchor: Option<(local::LocalState, u64)>,
    opening: listing::Opening,
    /// Latest-position hint for the UI only; never permission to follow content.
    at_tail: Rc<Cell<bool>>,
    scroll_intent_generation: Cell<u64>,
    latest_jump: Cell<Option<(u64, u8)>>,
    feed_search: Option<search_ui::State>,
    feed_focus: ev_gui::FocusHandle,
    search: search_ui::Tracking,
    /// The move answer columns ask of the list, to keep the reader's
    /// place as they measure blocks above the view.
    shift: crate::markdown::column::Pending,
    stream_anchor: Rc<Cell<Option<reading::Anchor>>>,
    /// The last observed SVG completion, for async transcript reflow.
    svg_revision: Cell<u64>,
    activity: String,
    compaction: Option<Box<ev_protocol::CompactionProgress>>,
    compaction_clock: Option<Entity<compaction::Elapsed>>,
    connection: Connection,
    folds: Folds,
    /// Inspector sections the reader closed.
    closed_sections: HashSet<&'static str>,
    /// Assistant messages parsed once; a message never changes.
    markdown: MarkdownCache,
    /// What each block of an answer reserves in its selection, so that a
    /// frame builds only the blocks it lays out.
    answer_texts: RefCell<HashMap<Key, (u64, Rc<anchoring::AnswerTexts>)>>,
    /// The refs of answers, by message, built once: the runs they name
    /// finished before the answer.
    refs: RefCell<HashMap<Key, Option<Rc<markdown::Refs>>>>,
    /// The text the model streams, and its Markdown, parsed as it grows.
    streamed: Streamed,
    stream_markdown: Growing,
    /// When the parts of the streamed answer's growing paragraph appeared,
    /// which its glyphs fade in by.
    stream_reveal: RefCell<drawing::TailReveal>,
    summary: summary::Summary,
    /// The finished turns summarized, kept across events.
    summary_memo: summary::Memo,
    /// Tool card contents by entry, item, and whether the result arrived,
    /// so that a frame does not parse results again.
    tool_views: ToolCache,
    terminal_surfaces: terminal::Surfaces,
    /// Whether the timeline panel shows, and what it draws.
    strip: Strip,
    /// Where the reader is in the timeline panel.
    pub panel: timeline::Panel,
    client: Client,
    /// The clients of every listed machine, for children elsewhere.
    clients: Clients,
    /// The children of subagent calls the transcript follows, by call.
    children: HashMap<(usize, usize), Child>,
    agent_listings: agent_tip::Listings,
    full_surfaces: Rc<HashSet<crate::SessionKey>>,
    editor: Entity<Editor>,
    initial: Option<initial::State>,
    draft: Option<crate::draft_editor::Surface>,
    /// What the view knows of control, and the calls that need it.
    steering: Steering,
    /// Input this viewer sent that the server has not yet recorded.
    sending: Vec<Input>,
    /// Input that failed to send, back in the box with its id.
    unsent: Option<Input>,
    /// A composer submission is awaiting acceptance; editing stays enabled.
    submitting: Option<u64>,
    /// Why the last send failed, or what the next Enter does.
    notice: Option<String>,
    /// What a second Enter does, after a first one while another client
    /// had control.
    confirm: Option<Confirm>,
    /// The answer to the question that waits, as the reader writes it.
    asking: Asking,
    /// What the server's label routine last wrote of the session.
    label: Option<ev_client::Label>,
    /// An explicit AI label request is in flight.
    refreshing_label: bool,
    forking: forking::Forking,
    /// The refresh control whose area the pointer is over; controls are
    /// built only while hovered or refreshing.
    refresh_hover: Option<&'static str>,
    /// A first click on the title's refresh armed replacing its custom
    /// text; leaving the title disarms it.
    replacing_title: bool,
    /// The title or description being edited.
    naming: Option<naming::Naming>,
    fork_composer: Option<fork_composer::Composer>,
    fork_recoveries: Vec<fork_composer::Saved>,
    context_dock: Option<context_dock::Dock>,
    /// Whether the box takes the focus back at the next frame, as after a
    /// rename.
    refocus: naming::Refocus,
    /// A field to edit once the replay is in, so that the editor starts
    /// from the session's own title rather than an empty log's.
    pending_naming: Option<(naming::Field, naming::Surface)>,
    /// The title and description people set, as last told to the window.
    named: ev_protocol::Meta,
    /// Titles of the sessions the servers list, by id, for links; the
    /// window shares one map per listing with every view it opens.
    titles: Rc<HashMap<String, String>>,
    /// Tools whose calls the inspector lists, by name.
    open_tools: HashSet<String>,
    /// The model and effort picked for the next message, empty for the
    /// session's own.
    choice: ev_protocol::Change,
    /// What the server lets a session switch to.
    models: ev_client::Models,
    goals: crate::commands::GoalSupport,
    services_generation: u64,
    /// The open menu of the message box.
    picker: Option<Picker>,
    picker_at: usize,
    picker_scroll: ev_gui::ScrollHandle,
    picker_focus: [ev_gui::FocusHandle; 2],
    /// the viewport turn captured when the folding menu opened.
    folding_menu: Option<bar::FoldingMenu>,
    /// The commands the box suggests.
    slash: Slash,
    /// Where the session sits: its project and the sessions that led to
    /// it, as the window last found them.
    trail: Trail,
    /// The parents whose folded crumbs the reader opened, by id; another
    /// path folds again.
    crumbs_open: Option<Vec<String>>,
    /// The stream has replayed the log and now sends events as they
    /// happen; a turn that starts from then on opens.
    replayed: bool,
    plan_draft: planning::Draft,
    /// While a first replay folds away from the drawing thread, the
    /// batches that arrived after it, in order, and the fold.
    prefolding: Option<(Vec<Vec<crate::feed::Followed>>, Task<()>)>,
    /// The facts the session met and its own, shown in the inspector,
    /// with the subscriptions to its requests.
    memory: Option<(Entity<memory::MemoryPanel>, [Subscription; 2])>,
    follow_task: Task<()>,
    _editor: [Subscription; 2],
    _question: [Subscription; 2],
    /// Redraws when the inspector is resized or hidden.
    _panes: Subscription,
    /// The reader's review: draft comments, where comments show, and
    /// the comment being written.
    reviewing: reviewing::Reviewing,
    /// The Changes view: the files the session and its children changed.
    changing: changing::Changing,
    files: files::Files,
    prompt_inspector: Option<prompts::Inspector>,
    goal_markdown: inspector::GoalMarkdown,
    exploring: exploring::Explorer,
    /// Images on their way with the next message, and the thumbnails of
    /// those sent.
    attaching: attaching::Attaching,
    diagram_preview: Option<visuals::Preview>,
    /// Jev's verdicts on the turns, shown under each turn's end.
    jev: crate::jev::Verdicts,
    /// The window's voice and the subscriptions to it.
    voice: Option<(Entity<crate::voice::Voice>, [Subscription; 2])>,
    /// The lines being spoken in the voice on this session.
    voice_lines: Vec<ev_client::VoiceLine>,
    /// The status of the work the voice delegated here, by input id.
    voice_requests: HashMap<String, String>,
}

/// The reader asked to continue the session as Jev's verdict suggests,
/// which its notification's action does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JevContinue {
    pub machine: String,
    pub session: String,
}

/// The reader asked for the settings of a provider connection on the
/// session's machine, from the end of a turn that lacked its API key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenConnectionSettings {
    pub machine: String,
    pub connection: String,
}

impl EventEmitter<PresentFile> for SessionView {}
pub(crate) struct PresentFile;
/// Asks the workbench to open this session's Changes tab, or focus it.
impl EventEmitter<PresentChanges> for SessionView {}
pub(crate) struct PresentChanges;
/// Asks the workbench to show this session's conversation tab.
impl EventEmitter<PresentConversation> for SessionView {}
pub(crate) struct PresentConversation;
/// Asks the workbench to show the conversation whose box holds a comment
/// begun in the Changes tab, keeping that tab in view.
impl EventEmitter<PresentComment> for SessionView {}
pub(crate) struct PresentComment;

impl SessionView {
    /// The Changes tab's view, while it is open.
    pub(crate) fn changes_tab(&self) -> Option<&Entity<changing::ChangesTab>> {
        self.changing.tab.as_ref()
    }
}

impl EventEmitter<OpenSession> for SessionView {}
impl EventEmitter<OpenAt> for SessionView {}
impl EventEmitter<NewSession> for SessionView {}
impl EventEmitter<CompanionCreated> for SessionView {}
impl EventEmitter<OpenContextDock> for SessionView {}
impl EventEmitter<HideContextDock> for SessionView {}
impl EventEmitter<context_dock::Updated> for SessionView {}
impl EventEmitter<RequestArchive> for SessionView {}
impl EventEmitter<ForkSettled> for SessionView {}
impl EventEmitter<RequestNew> for SessionView {}
impl EventEmitter<Named> for SessionView {}
impl EventEmitter<Reveal> for SessionView {}
impl EventEmitter<JevContinue> for SessionView {}
impl EventEmitter<OpenConnectionSettings> for SessionView {}

impl Drop for SessionView {
    /// Frees the transcript on another thread: a long session's takes
    /// milliseconds, which would hold the frame that switches away.
    fn drop(&mut self) {
        let transcript = std::mem::take(&mut self.transcript);
        if !transcript.entries.is_empty() {
            std::thread::spawn(move || drop(transcript));
        }
    }
}

type MarkdownCache = RefCell<HashMap<Key, Rc<Vec<Block>>>>;

impl SessionView {
    /// Whether neither the file editor nor Changes covers the conversation.
    fn conversation_in_front(&self) -> bool {
        (!self.files.visible || self.presentation.managed) && !self.changes_in_feed()
    }

    /// Whether another surface hides the message box: the file editor,
    /// Changes, a draft, search, markup, an inspector, a preview, a question
    /// or a review comment; its draft stays, but nothing may send or
    /// attach into it unseen.
    pub(crate) fn composer_hidden(&self) -> bool {
        !self.conversation_in_front()
            || self.draft.is_some()
            || self.feed_search.is_some()
            || self.attaching.markup.is_some()
            || self.prompt_inspector.is_some()
            || self.diagram_preview.is_some()
            || self.answering()
            || self.reviewing.composing.is_some()
    }

    pub(super) fn stop_in_header(&self) -> bool {
        // search replaces the protected draft but still renders a Stop footer.
        let search_footer =
            self.feed_search.is_some() && self.conversation_in_front() && self.draft.is_none();
        self.composer_hidden() && !search_footer
    }

    /// Puts the cursor in the surface in front, or else the message box.
    pub fn focus_box(&self, window: &mut Window, cx: &ev_gui::App) {
        if self.presentation.managed
            && self.presentation.focus == pane::Focus::Changes
            && !self.commenting()
            && let Some(tab) = &self.changing.tab
        {
            tab.read(cx).focus.focus(window);
            return;
        }
        if self.presentation.managed && self.file_focused() {
            self.focus_open_file(window, cx);
            return;
        }
        if let Some(preview) = &self.diagram_preview {
            preview.focus.focus(window);
            return;
        }
        if let Some(inspector) = &self.prompt_inspector {
            inspector.focus(window);
            return;
        }
        if let Some(markup) = &self.attaching.markup {
            markup.editor.read(cx).focus(window);
            return;
        }
        if self.file_focused() {
            self.focus_open_file(window, cx);
            return;
        }
        if self.commenting() {
            ev_gui::Focusable::focus_handle(self.reviewing.comment_editor.read(cx), cx)
                .focus(window);
        } else if let Some(tab) = self
            .changing
            .tab
            .as_ref()
            .filter(|_| self.changes_in_feed())
        {
            tab.read(cx).focus.focus(window);
        } else if let Some(draft) = &self.draft {
            draft.focus(window, cx);
        } else if let Some(search) = &self.feed_search {
            if search.editing {
                ev_gui::Focusable::focus_handle(search.editor.read(cx), cx).focus(window);
            } else {
                self.feed_focus.focus(window);
            }
        } else if self.answering() {
            ev_gui::Focusable::focus_handle(self.asking.editor.read(cx), cx).focus(window);
        } else {
            ev_gui::Focusable::focus_handle(self.editor.read(cx), cx).focus(window);
        }
    }

    /// The session this view shows.
    pub fn key(&self) -> crate::SessionKey {
        (self.machine.clone(), self.id.clone())
    }

    pub fn new(
        machine: String,
        id: String,
        client: Client,
        clients: Clients,
        cx: &mut Context<Self>,
    ) -> Self {
        let follow = Self::follow_session(client.clone(), id.clone(), cx);
        Self::with_follow(machine, id, client, clients, follow, Mode::Live, cx)
    }

    /// A view of a session whose events come from `rx`.
    pub fn with_feed(
        machine: String,
        id: String,
        client: Client,
        clients: Clients,
        rx: async_channel::Receiver<Followed>,
        cx: &mut Context<Self>,
    ) -> Self {
        let follow = Self::follow_folded(rx, None, cx);
        Self::with_follow(machine, id, client, clients, follow, Mode::Live, cx)
    }

    // initialization keeps the session-owned fields together.
    #[allow(clippy::too_many_lines)]
    fn with_follow(
        machine: String,
        id: String,
        client: Client,
        clients: Clients,
        follow_task: Task<()>,
        showcase: showcase::Mode,
        cx: &mut Context<Self>,
    ) -> Self {
        let list = ListState::new(0, ListAlignment::Top, px(400.));
        let at_tail = Rc::new(Cell::new(false));
        let scroll_intent_generation = Cell::new(0);
        let stream_anchor = Rc::new(Cell::new(None));
        let editor = cx.new(|cx| Editor::new(PLACEHOLDER, cx).composer().with_images());
        let asking = Asking::new(cx);
        let reviewing = reviewing::Reviewing::with_drafts(
            if showcase.offline() {
                crate::review::Drafts::default()
            } else {
                crate::review::Drafts::load(&machine, &id)
            },
            cx,
        );
        if !showcase.offline() {
            Self::fetch_models(client.clone(), 0, cx);
            Self::fetch_goal_support(client.clone(), 0, cx);
            if !id.is_empty() {
                Self::fetch_verdicts(client.clone(), id.clone(), cx);
            }
        }
        let voice = Self::voice_events(cx);
        Self {
            machine,
            id,
            showcase,
            transcript: Transcript::default(),
            rows: Vec::new(),
            list,
            panes: pane::Panes::new(cx),
            tab_strip: None,
            presentation: pane::Presentation {
                managed: false,
                external: false,
                focus: pane::Focus::Session,
            },
            surface: Rc::default(),
            restore_anchor: None,
            opening: listing::Opening::Pending,
            at_tail,
            scroll_intent_generation,
            latest_jump: Cell::new(None),
            feed_search: None,
            feed_focus: cx.focus_handle(),
            search: search_ui::Tracking::default(),
            shift: Rc::default(),
            stream_anchor,
            svg_revision: Cell::new(0),
            activity: String::new(),
            compaction: None,
            compaction_clock: None,
            connection: Connection::Connecting,
            folds: Folds::default(),
            closed_sections: inspector::FOLDED.into_iter().collect(),
            markdown: RefCell::new(HashMap::new()),
            answer_texts: RefCell::default(),
            list_width: Rc::default(),
            refs: RefCell::new(HashMap::new()),
            streamed: Streamed::default(),
            stream_markdown: Growing::default(),
            stream_reveal: RefCell::default(),
            summary: summary::Summary::default(),
            summary_memo: summary::Memo::default(),
            tool_views: ToolCache::default(),
            terminal_surfaces: terminal::Surfaces::default(),
            strip: Strip::default(),
            panel: timeline::Panel::default(),
            client,
            clients,
            children: HashMap::new(),
            agent_listings: Rc::default(),
            full_surfaces: Rc::new(HashSet::new()),
            _editor: Self::box_events(&editor, cx),
            editor,
            initial: None,
            draft: None,
            steering: Steering::new(cx),
            sending: Vec::new(),
            unsent: None,
            submitting: None,
            notice: None,
            confirm: None,
            _question: Self::question_events(&asking.editor, cx),
            asking,
            replayed: false,
            plan_draft: planning::Draft::default(),
            prefolding: None,
            memory: None,
            label: None,
            refreshing_label: false,
            forking: forking::Forking::default(),
            refresh_hover: None,
            replacing_title: false,
            naming: None,
            refocus: naming::Refocus::Kept,
            fork_composer: None,
            fork_recoveries: Vec::new(),
            context_dock: None,
            pending_naming: None,
            named: ev_protocol::Meta::default(),
            titles: Rc::default(),
            open_tools: HashSet::new(),
            choice: ev_protocol::Change::default(),
            models: ev_client::Models::default(),
            goals: crate::commands::GoalSupport::default(),
            services_generation: 0,
            picker: None,
            picker_at: 0,
            picker_scroll: ev_gui::ScrollHandle::new(),
            picker_focus: std::array::from_fn(|_| cx.focus_handle().tab_stop(true)),
            folding_menu: None,
            slash: Slash::default(),
            trail: Trail::default(),
            crumbs_open: None,
            follow_task,
            _panes: cx.observe_global::<crate::layout::Panes>(|_, cx| cx.notify()),
            reviewing,
            changing: changing::Changing::new(),
            files: files::Files::default(),
            prompt_inspector: None,
            goal_markdown: inspector::GoalMarkdown::default(),
            exploring: exploring::Explorer::new(cx),
            attaching: attaching::Attaching::new(cx),
            diagram_preview: None,
            jev: crate::jev::Verdicts::default(),
            voice,
            voice_lines: Vec::new(),
            voice_requests: HashMap::new(),
        }
    }

    /// Shows what the label routine last wrote of the session, and the
    /// titles of the sessions it links to.
    pub fn set_label(
        &mut self,
        label: Option<ev_client::Label>,
        titles: Rc<HashMap<String, String>>,
        cx: &mut Context<Self>,
    ) {
        // listings may race the event stream; accepted observations never regress.
        let label = match self.transcript.state.label.as_ref() {
            Some(accepted) if label.as_ref().is_none_or(|l| l.through <= accepted.through) => {
                Some(accepted.clone())
            }
            _ => label,
        };
        // the titles cover every listed session; only the children the
        // inspector links to show, so a new session elsewhere redraws nothing.
        let linked_renamed = !Rc::ptr_eq(&self.titles, &titles)
            && self
                .summary
                .children
                .iter()
                .any(|(_, id, _)| self.titles.get(id) != titles.get(id));
        self.titles = titles;
        if self.label != label || linked_renamed {
            self.label = label;
            cx.notify();
        }
    }

    pub fn toggle_section(&mut self, name: &'static str, cx: &mut Context<Self>) {
        flip(&mut self.closed_sections, name);
        cx.notify();
    }

    /// Lists a tool's calls in the inspector, or folds them again.
    pub fn toggle_tool(&mut self, name: String, cx: &mut Context<Self>) {
        flip(&mut self.open_tools, name);
        cx.notify();
    }
}

impl Render for SessionView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _trace = crate::perf::span(c"session");
        self.render_traced(window, cx)
    }
}

impl SessionView {
    /// The inspector, unless it is hidden.
    fn inspector(&mut self, view: &Entity<Self>, cx: &mut Context<Self>) -> Option<AnyElement> {
        let width = crate::layout::Panes::inspector_width(cx);
        if width <= 0. {
            return None;
        }
        if self.exploring.files {
            let body = self.explorer_body(view);
            return Some(self.inspector_shell(body, view, width));
        }
        let voice = self.voice_line(cx);
        let plan_draft = self.inspector_plan(view);
        let details = inspector::Details {
            plan_draft,
            transcript: &self.transcript,
            summary: &self.summary,
            status: &self.state_line(),
            title: Described {
                text: self.title(),
                edited: self.set_by_person(Field::Title),
            },
            description: self.description(),
            naming: self.naming.as_ref(),
            label: self.label.as_ref(),
            summary_refresh: self
                .refresh_shown(labelling::SUMMARY)
                .then_some(self.refreshing_label),
            machine: &self.machine,
            titles: &self.titles,
            open_tools: &self.open_tools,
            closed: &self.closed_sections,
            memory: self.memory.as_ref().map(|(panel, _)| panel),
            voice,
            goal_blocks: self
                .goal_markdown
                .blocks(self.transcript.state.goal.as_ref()),
        };
        let body = inspector::render(details, view);
        Some(self.inspector_shell(body, view, width))
    }

    fn session_actions(frame: ev_gui::Div, cx: &mut Context<Self>) -> ev_gui::Div {
        frame
            .on_action(cx.listener(|view, _: &OpenExplorer, window, cx| {
                view.toggle_explorer(window, cx);
            }))
            .on_action(cx.listener(|view, _: &ToggleChanges, window, cx| {
                view.toggle_changes(window, cx);
            }))
            .on_action(cx.listener(|view, _: &ToggleFilePreview, _, cx| {
                view.toggle_file_preview(cx);
            }))
            .on_action(cx.listener(|view, _: &crate::voice::ToggleVoice, _, cx| {
                view.toggle_voice(cx);
            }))
    }

    fn render_traced(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let view: Entity<Self> = cx.entity();
        self.prepare_search(window, cx);
        let conversation = self.conversation_in_front();
        if self.presentation.focus == pane::Focus::Session
            && self.prompt_inspector.is_none()
            && self.diagram_preview.is_none()
        {
            if conversation && self.draft.is_none() && self.answering() {
                self.asking.focus_now(window);
            }
            self.focus_naming(window, cx);
        }
        if self.initial.is_some() {
            return self.empty_surface(window, cx);
        }
        let inspector = (!self.presentation.external)
            .then(|| {
                self.panes
                    .inspector(crate::layout::Panes::inspector_width(cx))
            })
            .flatten();
        let bar = self.panes.bar();
        let strip = conversation.then(|| self.timeline(&view, window)).flatten();
        let transcript = if !self.presentation.managed && self.files.visible {
            self.file_pane(window, cx)
                .unwrap_or_else(|| self.panes.transcript())
        } else if let Some(tab) = self
            .changing
            .tab
            .as_ref()
            .filter(|_| self.changes_in_feed())
        {
            ev_gui::AnyView::from(tab.clone()).into_any_element()
        } else {
            self.panes.transcript()
        };
        let composer = ((conversation || self.commenting()) && self.draft.is_none())
            .then(|| self.panes.composer(window, cx, self.surface_size(window)));
        let body = div()
            .debug_selector(|| "session-body".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .border_t_1()
            .border_color(theme::border());
        let feed = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .children(strip)
            .child(transcript)
            .into_any_element();
        let body = match self.draft.as_ref().filter(|_| conversation) {
            Some(draft) => body.child(draft.split(feed, cx)),
            None => body.child(feed).children(composer),
        };
        let preview = self.preview_overlay(window, &view, cx);
        let surface = Self::session_actions(div().flex().size_full(), cx);
        timeline::interactions(surface, cx)
            .on_drop(cx.listener(|view, paths: &ExternalPaths, _, cx| {
                if !view.composer_hidden() {
                    view.attach_paths(paths.paths(), cx);
                }
            }))
            .on_drag_move(|e: &DragMoveEvent<inspector::Resizing>, _, cx| {
                let width = f32::from(e.bounds.right() - e.event.position.x);
                let room = f32::from(e.bounds.size.width);
                crate::layout::Panes::drag_to(width, room, e.drag(cx).from, cx);
            })
            .on_drop(|_: &inspector::Resizing, _, cx| crate::layout::Panes::save(cx))
            .children(preview)
            .children(self.entry_overlay(window, cx))
            .children(self.prompt_overlay(window, &view))
            .children(self.diagram_overlay(window, cx))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .bg(theme::ground())
                    .when(conversation, |pane| {
                        pane.drag_over::<ExternalPaths>(|style, _, _, _| style.bg(theme::bubble()))
                    })
                    .child(bar)
                    .children(self.tab_strip.as_ref().map(pane::tab_strip))
                    .child(body),
            )
            .children(inspector)
            .into_any_element()
    }
}

/// The first 12 characters of an id, as ev shows them.
pub fn short(id: &str) -> &str {
    id.char_indices().nth(12).map_or(id, |(at, _)| &id[..at])
}

#[cfg(test)]
#[path = "timeline/interaction_tests.rs"]
mod flame_interaction_tests;

pub(crate) mod agent_tip;
mod anchoring;
mod annotating;
mod asking;
mod attaching;
mod bar;
mod changing;
#[cfg(test)]
mod changing_tests;
#[cfg(test)]
mod compacting_tests;
mod compaction;
mod composing;
mod context_dock;
mod credentials;
#[cfg(test)]
mod credentials_tests;
#[cfg(test)]
mod draft_tests;
mod drawing;
mod entry_actions;
pub(crate) mod exploring;
mod files;
pub(crate) use files::FileTab;
#[cfg(any(test, feature = "perf"))]
mod fixture;
#[cfg(test)]
pub(crate) use fixture::{batch, closed_view, test_view};
mod folding;
mod following;
pub(crate) use following::PREFOLD_FROM;
mod fork_composer;
mod forking;
pub(crate) mod initial;
mod judging;
pub(crate) mod labelling;
mod listing;
mod local;
mod naming;
mod pane;
mod planning;
#[cfg(test)]
mod prefold_tests;
pub(crate) mod prompts;
mod search;
mod search_drawing;
#[cfg(test)]
mod search_integration_tests;
mod search_text;
mod search_ui;
pub(crate) use local::LocalState;
#[cfg(feature = "perf")]
pub mod perf;
mod quoting;
mod reading;
mod reviewing;
mod rows;
mod steering;
mod strip;
#[cfg(test)]
mod submission_tests;
mod terminal;
mod visuals;
#[cfg(test)]
mod visuals_tests;
mod voicing;

use composing::{Confirm, PLACEHOLDER, Slash};
pub use naming::{Described, Field, Naming, Surface};
pub(crate) use rows::ToolCache;
use rows::{Folds, Row};
use showcase::Mode;
use steering::Steering;
use strip::Strip;
pub use voicing::Here;

/// The events of a session that edits `edits` files, each a diff of
/// `hunks` hunks, for tests.
#[cfg(test)]
pub fn diff_events(edits: usize, hunks: usize) -> Vec<ev_protocol::Event> {
    fixture::diff_session(edits, hunks)
}

#[cfg(test)]
mod timeline_tests;
#[cfg(test)]
mod usage_tests;

#[cfg(test)]
mod milestones;

mod showcase;
