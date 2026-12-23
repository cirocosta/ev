//! The file editor widget: [`Editor`] over a [`Document`], drawn in a
//! reserved node and hosted by the application.
//!
//! # The frame
//!
//! The application calls [`Editor::show`] while it builds the window and
//! [`Editor::paint`] when it paints (the toolkit's `reserve` plus `paint`
//! pair). `show` handles the frame's input in order, declares the editor's
//! chrome (the reserved text area, the find bar, the notice with its
//! buttons, the footer), and tells the input method where the caret is.
//! `paint` builds the chunks that are missing for the lines in view and
//! appends everything to the frame. See `view.rs` for what is retained and
//! `paint.rs` for how a line becomes a chunk.
//!
//! The editor and the terminal are not surfaces: this retained model is
//! edited by the UI thread, and a frame costs the lines in view.
//!
//! # What the application does
//!
//! The editor never touches a file. It emits [`EditorEvent`]s (a save
//! request with the whole text, a close) and the application carries them
//! out and answers ([`Editor::save_succeeded`], [`Editor::save_failed`],
//! ...). [`Editor::dialog`] describes the question the application can host
//! for closing with unsaved changes; the editor also draws the same
//! question as a notice with buttons, so an application that hosts nothing
//! still has the product's behavior.
//!
//! # Limits
//!
//! Left-to-right text; columns are monospace cells, so a font that is not
//! monospace misaligns the caret; `Tab` in INSERT mode reaches the editor
//! only while it is the one focusable node of the window (the toolkit
//! moves focus on `Tab` otherwise); `p` pastes the clipboard as of the last
//! copy or paste shortcut the toolkit saw.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::Arc;
use std::time::Duration;

use ev_draw::arena::Arena;
use ev_draw::atlas::Atlas;
use ev_draw::chunk::ChunkBuilder;
use ev_draw::color::Paint;
use ev_draw::geom::Rect;
use ev_draw::text::{FontId, Shaper, StyleRun, TextStyle};
use ev_host::{
    Button, Cursor, Event, Key, KeyEvent, KeyState, PointerKind, ScrollPhase, ScrollUnit,
    TextEvent, TextInput, Time, Waker,
};
use ev_ui::{
    Align, Context, Edges, Id, Input, Response, Role, Sizing, Style, TextFieldState,
    TextFieldStyle, Ui, slot,
};

use crate::changes::Changes;
use crate::doc::{Cx, DocEvent, Document, Mode, byte_to_utf16, utf16_to_byte};
use crate::highlight::{
    Highlighter, Language, MARGIN_LINES, MAX_PARSE_BYTES, Role as SyntaxRole, SpanStore,
};
use crate::palette::{role_paint, slot as pslot};
use crate::session::{Control, Dialog, FileState, Operation, Outcome, Recovery, SaveRequest};
use crate::view::{Metrics, View};
use crate::vim::VimScroll;

/// How long a caret is on, and off.
const BLINK: Duration = Duration::from_millis(500);
/// Rows a notched wheel step scrolls.
const WHEEL_ROWS: f32 = 3.0;
/// Bytes of text on each side of the cursor told to the input method.
const AROUND: usize = 512;

const BAR: Id = Id::new("bar");
const FIND: Id = Id::new("find");
const NOTICE: Id = Id::new("notice");
const FOOTER: Id = Id::new("footer");

/// What the editor needs from the stack: the text backend, the glyph atlas
/// and the instance arena that chunks are built into.
#[derive(Clone)]
pub struct EditEnv {
    /// The text backend.
    pub shaper: Arc<dyn Shaper>,
    /// The glyph atlas.
    pub atlas: Atlas,
    /// The instance arena.
    pub arena: Arena,
    /// Wakes the UI thread: workers call it after an answer.
    pub waker: Option<Waker>,
}

impl From<&Context> for EditEnv {
    fn from(cx: &Context) -> Self {
        Self {
            shaper: Arc::clone(&cx.shaper),
            atlas: cx.atlas.clone(),
            arena: cx.arena.clone(),
            waker: Some(cx.waker.clone()),
        }
    }
}

/// How the editor's text looks.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct EditorStyle {
    /// A monospace font.
    pub font: FontId,
    /// Its size in logical pixels.
    pub size: f32,
    /// A row's height.
    pub line_height: f32,
    /// Whether long lines wrap at the view's width.
    pub wrap: bool,
}

impl EditorStyle {
    /// The default: IBM Plex Mono when the host registered it, else the
    /// system monospace font, at 13 points, 20 high, wrapping.
    pub fn new(shaper: &dyn Shaper) -> Self {
        // a shaper answers a family it lacks with the system UI font, which
        // is how to tell that the host did not register Plex
        let plex = shaper.font("IBM Plex Mono", 400, false);
        let font = if plex == shaper.font("system-ui", 400, false) {
            shaper.font("ui-monospace", 400, false)
        } else {
            plex
        };
        Self {
            font,
            size: 13.0,
            line_height: 20.0,
            wrap: true,
        }
    }
}

/// How the find bar looks. It floats at the top right of the text
/// area; the host fills this from its design tokens so that the bar has
/// the look of its other floating surfaces ([`Editor::set_find_look`]).
/// [`FindLook::from_theme`] is a plain look from the toolkit's theme.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct FindLook {
    /// The surface: fill, edge, corner, padding and shadow. The bar is a
    /// row of it.
    pub panel: Style,
    /// The bar's width when the text area has the room.
    pub width: f32,
    /// From the text area's top and right edges.
    pub margin: f32,
    /// Between the bar's parts, and under the bar for a revealed line.
    pub gap: f32,
    /// The query's field.
    pub field: TextFieldStyle,
    /// The count beside the field.
    pub count: TextStyle,
    /// The side of the Previous, Next and Close buttons, and their
    /// corner.
    pub button: f32,
    pub button_radius: f32,
    /// The side of the icon node in each button. The host paints the
    /// icons there ([`Editor::find_icons`]); `None` draws the buttons'
    /// words in `count`'s style instead, for a host that paints none.
    pub icon: Option<f32>,
}

impl FindLook {
    /// A plain look from the toolkit's theme: a raised panel with a
    /// hairline, a field with a border, and buttons that say their words.
    pub fn from_theme(theme: &ev_ui::Theme) -> Self {
        Self {
            panel: Style::row()
                .fill(theme.raised)
                .border(1.0, theme.border)
                .radius(theme.radius + 2.0)
                .padding(Edges::all(4.0)),
            width: 400.0,
            margin: 8.0,
            gap: 8.0,
            field: TextFieldStyle::from_theme(theme).single_line(),
            count: theme.caption,
            button: 28.0,
            button_radius: theme.radius,
            icon: None,
        }
    }

    /// The bar's height: a button and the panel's padding.
    pub fn height(&self) -> f32 {
        self.button + self.panel.padding.top + self.panel.padding.bottom
    }
}

/// The nodes of the find bar's icons in the frame being built, for a host
/// that paints them ([`FindLook::icon`]): they lie in the float `float`,
/// above the window's own layer.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FindIcons {
    /// The bar's floating layer, as `Ui::scoped` names it.
    pub float: Id,
    /// The previous-match button's icon.
    pub previous: Id,
    /// The next-match button's icon.
    pub next: Id,
    /// The close button's icon.
    pub close: Id,
    /// There are matches to step through: Previous and Next do something.
    pub steps: bool,
}

/// What the editor asks of the application.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditorEvent {
    /// The text changed.
    Changed,
    /// Save this: write the text if the file still has the version.
    Save(SaveRequest),
    /// Close the editor; the user chose, or nothing is unsaved.
    Close,
    /// Read the file again and call [`Editor::open`].
    Reload,
    /// Claim control of the session, then save.
    TakeControl,
}

/// What `show` tells the application.
#[derive(Clone, Debug)]
pub struct EditorResponse {
    /// The text area's node.
    pub response: Response,
    /// The editor holds keyboard focus.
    pub focused: bool,
    /// The text changed during this frame's events.
    pub changed: bool,
}

/// What one frame built, for the perf gate and the demo.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct EditorStats {
    /// Cell chunks built this frame.
    pub cells_built: u32,
    /// Line-number chunks built this frame.
    pub gutters_built: u32,
    /// Lines mapped (columns counted) this frame.
    pub lines_mapped: u32,
    /// Chunks drawn this frame.
    pub chunks_drawn: u32,
    /// Ranges computed for the selection this frame: one for an ordinary
    /// selection, one per line in view for a block.
    pub selection_lines: u32,
}

#[derive(Copy, Clone, Debug)]
struct Drag {
    anchor: usize,
    // scripted input has no toolkit press owner to reconcile.
    press_epoch: Option<u64>,
    /// The unit a double or triple click selected, which the drag extends
    /// by.
    unit: Option<(usize, usize)>,
}

/// What the input method was told last, to map its offsets back.
#[derive(Copy, Clone, Debug)]
struct Published {
    base: usize,
    end: usize,
}

#[derive(Copy, Clone)]
struct FindInput {
    trigger: usize,
    // the key or click that returned to the editor, if one is queued
    through: Option<usize>,
}

/// Input already processed by an editor for this frame.
#[must_use]
pub struct FrameInput {
    focused: bool,
    rect: Option<Rect>,
    find_inputs: Vec<FindInput>,
    events: Vec<DocEvent>,
}

/// The editor of one open file.
#[allow(clippy::struct_excessive_bools)] // independent facts
pub struct Editor {
    pub(crate) id: Id,
    pub(crate) full: Id,
    pub(crate) doc: Document,
    pub(crate) view: View,
    pub(crate) env: EditEnv,
    pub(crate) style: EditorStyle,
    pub(crate) metrics: Option<Metrics>,
    hl: Option<Highlighter>,
    hl_window: Range<usize>,
    pub(crate) spans: SpanStore,
    pub(crate) changes: Changes,
    /// The state of the open file: notices, version, what is in flight.
    pub files: FileState,
    find_field: TextFieldState,
    find_look: Option<FindLook>,
    find_icons: Option<FindIcons>,
    /// The bar's count, written when what it says changes.
    find_count: (Option<crate::find::Count>, String),
    path: String,
    /// The buffer revision the view, spans and markers are synced to.
    seen: u64,
    events: Vec<EditorEvent>,
    injected: VecDeque<Event>,
    pub(crate) focused: bool,
    pub(crate) presentation_visible: bool,
    drag: Option<Drag>,
    pub(crate) epoch: Time,
    clock: Time,
    published: Option<Published>,
    footer: Footer,
    pub(crate) stats: EditorStats,
    pub(crate) builder: ChunkBuilder,
    pub(crate) display: String,
    pub(crate) runs: Vec<StyleRun>,
    pub(crate) styles: [TextStyle; 14],
    pub(crate) gutter_style: [TextStyle; 2],
    pub(crate) laid: Option<Rect>,
    changed_now: bool,
    edge_scroll: Option<f32>,
    pub(crate) blink_on: bool,
    want_find_focus: bool,
    want_focus: bool,
    keyboard_from: Option<Id>,
    node_rect: Option<Rect>,
}

#[derive(Default)]
struct Footer {
    left: String,
    right: String,
    key: Option<[usize; 9]>,
}

/// Whether spans for the lines `window` color a line of `view`. With
/// nothing laid out yet, any answer does: the first frame needs it.
fn answer_shows(window: &Range<usize>, view: &Range<usize>) -> bool {
    view.is_empty() || (window.start < view.end && view.start < window.end)
}

impl Editor {
    /// An empty editor. `id` names its text area; give each editor of a
    /// window its own scope.
    pub fn new(id: Id, env: EditEnv) -> Self {
        let style = EditorStyle::new(&*env.shaper);
        let mut doc = Document::new("");
        let mut changes = Changes::default();
        if let Some(w) = &env.waker {
            doc.set_waker(w.clone());
            changes.set_waker(w.clone());
        }
        let mut e = Self {
            id,
            full: id,
            doc,
            view: View::default(),
            env,
            style,
            metrics: None,
            hl: None,
            hl_window: 0..0,
            spans: SpanStore::default(),
            changes,
            files: FileState::default(),
            find_field: TextFieldState::new(),
            find_look: None,
            find_icons: None,
            find_count: (None, String::new()),
            path: String::new(),
            seen: 0,
            events: Vec::new(),
            injected: VecDeque::new(),
            focused: false,
            presentation_visible: true,
            drag: None,
            epoch: Time::default(),
            clock: Time::default(),
            published: None,
            footer: Footer::default(),
            stats: EditorStats::default(),
            builder: ChunkBuilder::new(),
            display: String::new(),
            runs: Vec::new(),
            styles: [TextStyle {
                font: FontId(0),
                size: 13.0,
                line_height: 20.0,
                paint: Paint::indexed(slot::TEXT),
                underline: false,
                strike: false,
                background: None,
            }; 14],
            gutter_style: [TextStyle {
                font: FontId(0),
                size: 13.0,
                line_height: 20.0,
                paint: Paint::indexed(slot::TEXT),
                underline: false,
                strike: false,
                background: None,
            }; 2],
            laid: None,
            changed_now: false,
            edge_scroll: None,
            blink_on: true,
            want_find_focus: false,
            want_focus: false,
            keyboard_from: None,
            node_rect: None,
        };
        e.restyle();
        e
    }

    /// Changes how the text looks; every built chunk is dropped.
    pub fn set_style(&mut self, style: EditorStyle) {
        self.style = style;
        self.restyle();
    }

    fn restyle(&mut self) {
        let s = self.style;
        let base = TextStyle {
            font: s.font,
            size: s.size,
            line_height: s.line_height,
            paint: Paint::indexed(slot::TEXT),
            underline: false,
            strike: false,
            background: None,
        };
        self.styles = [base; 14];
        for role in SyntaxRole::ALL {
            self.styles[1 + role as usize].paint = role_paint(role);
        }
        self.gutter_style = [base; 2];
        self.gutter_style[0].paint = Paint::indexed(pslot::GUTTER_TEXT);
        self.gutter_style[1].paint = Paint::indexed(pslot::GUTTER_ACTIVE);
        // a column is the advance of a digit
        let shaped = ev_draw::text::shape(
            &*self.env.shaper,
            "0",
            &[StyleRun {
                len: 1,
                style: base,
            }],
        );
        let cw = shaped.glyphs().first().map_or(s.size * 0.6, |g| g.advance);
        self.metrics = Some(Metrics {
            cw,
            lh: s.line_height,
        });
        self.view.lines.clear();
        self.laid = None;
    }

    // --- loading ---

    /// Opens `text` as the file at `path`, with the cursor on line `line`
    /// (from 1) and the version the server reported.
    pub fn open(&mut self, path: &str, text: &str, version: Option<String>, line: usize) {
        path.clone_into(&mut self.path);
        self.doc.load(text, line);
        self.view = View::default();
        self.spans = SpanStore::default();
        self.hl = None;
        self.hl_window = 0..0;
        self.laid = None;
        let mut head = text.len().min(256);
        while !text.is_char_boundary(head) {
            head -= 1;
        }
        let language = Language::detect(path, &text[..head]);
        if let Some(language) = language
            && text.len() <= MAX_PARSE_BYTES
        {
            self.hl = Highlighter::new(language, self.env.waker.clone());
        }
        self.changes.set_head(None);
        self.seen = self.doc.buf.revision();
        self.files.loaded(version);
        self.footer.key = None;
        self.find_field.clear();
        self.restyle();
        self.view.scroll_to_line(0);
        self.doc.reveal = true;
    }

    /// Sets the file's text at the Git `HEAD`, for the change markers.
    pub fn set_git_head(&mut self, head: Option<&str>) {
        self.changes.set_head(head);
        self.footer.key = None;
    }

    /// The language the file is colored as.
    pub fn language(&self) -> Option<Language> {
        self.hl.as_ref().map(Highlighter::language)
    }

    /// The file's path, as given to [`Editor::open`].
    pub fn path(&self) -> &str {
        &self.path
    }

    /// Makes the editor read-only: a preview of source.
    pub fn set_read_only(&mut self, read_only: bool) {
        self.doc.set_read_only(read_only);
        self.footer.key = None;
    }

    /// Enters INSERT mode so ordinary typing changes the document.
    pub fn start_insert(&mut self) {
        self.doc.enter_insert();
        self.footer.key = None;
    }

    /// Makes the editor use the draft editor's words and rules.
    pub fn use_draft_words(&mut self) {
        self.files.draft_words = true;
    }

    /// Gives the find bar the host's look.
    pub fn set_find_look(&mut self, look: FindLook) {
        self.find_look = Some(look);
    }

    // --- read ---

    /// The nodes of the find bar's icons in the frame just declared, while
    /// the bar shows and its look has icons.
    pub fn find_icons(&self) -> Option<FindIcons> {
        self.find_icons
    }

    /// The node events for the editor target, as of the last frame: an
    /// application that handles a key of its own (the draft editor's
    /// Cmd-Enter) before the editor does matches the events' target.
    pub fn node(&self) -> Id {
        self.full
    }

    /// The document.
    pub fn document(&self) -> &Document {
        &self.doc
    }

    /// The document, mutably: scripts and tests type into it.
    pub fn document_mut(&mut self) -> &mut Document {
        &mut self.doc
    }

    /// The text, copied.
    pub fn text(&self) -> String {
        self.doc.text()
    }

    /// Whether the text differs from the saved file, or a composition is
    /// open.
    pub fn dirty(&self) -> bool {
        self.doc.dirty() || self.doc.composing()
    }

    /// The mode.
    pub fn mode(&self) -> Mode {
        self.doc.mode()
    }

    /// What the last frame built.
    pub fn stats(&self) -> EditorStats {
        self.stats
    }

    /// The highlighter's counters, if the file is colored.
    pub fn highlight_stats(&self) -> Option<crate::highlight::Stats> {
        self.hl.as_ref().map(Highlighter::stats)
    }

    /// The footer's left and right labels.
    pub fn footer_text(&self) -> (&str, &str) {
        (&self.footer.left, &self.footer.right)
    }

    /// The rectangles of the native or VISUAL selection in window
    /// coordinates, one per row, as they were last laid out.
    pub fn selection_rects(&self, push: &mut dyn FnMut(Rect)) {
        self.doc.visit_selection(self.visible_lines(), |range| {
            self.view.range_rects(&self.doc.buf, &range, &mut *push);
        });
    }

    /// The text area in window coordinates, as last laid out: where a
    /// pointer or wheel event reaches the text.
    pub fn text_rect(&self) -> Rect {
        self.view.text
    }

    /// The first line in view and the lines the view holds.
    pub fn visible_lines(&self) -> Range<usize> {
        let first = self.view.vis.first().map_or(0, |v| v.line);
        let last = self.view.vis.last().map_or(0, |v| v.line + 1);
        first..last
    }

    /// Scrolls so that line `line` (from 0) is the first in view.
    pub fn scroll_to_line(&mut self, line: usize) {
        self.view
            .scroll_to_line(line.min(self.doc.buf.line_count() - 1));
    }

    /// Scrolls by `dy` pixels.
    pub fn scroll_by(&mut self, dy: f32) {
        self.view.scroll_by(&self.doc.buf, dy);
    }

    /// Whether the highlighter has colored the lines in view.
    pub fn highlighted(&self) -> bool {
        let r = self.visible_lines();
        r.clone().all(|l| self.spans.has(l)) && !r.is_empty()
    }

    /// Whether a worker's answer changes what is on screen, for
    /// `App::wake`. The highlighter also answers for lines out of view (a
    /// window around the view); those wait for the frame that scrolls
    /// them in. Without this an idle editor would draw a frame for every
    /// answer.
    pub fn wants_frame(&self) -> bool {
        if !self.presentation_visible {
            return false;
        }
        if self.doc.find_has_answer() || self.changes.has_answer() {
            return true;
        }
        let Some(window) = self.hl.as_ref().and_then(Highlighter::pending_window) else {
            return false;
        };
        answer_shows(&window, &self.visible_lines())
    }

    /// Takes what the editor asks of the application.
    pub fn take_events(&mut self) -> Vec<EditorEvent> {
        std::mem::take(&mut self.events)
    }

    /// Takes keyboard focus on the next frame.
    pub fn request_focus(&mut self) {
        self.want_focus = true;
    }

    /// Take the keyboard from a field this editor replaces. Only the
    /// first input pass can accept keys and plain commits for that field.
    pub fn request_focus_from(&mut self, field: Id) {
        self.request_focus();
        self.keyboard_from = Some(field);
    }

    /// Queues an input event for the next frame as if the host had sent it
    /// to the focused editor: scripted demos and tests.
    pub fn feed(&mut self, event: Event) {
        self.injected.push_back(event);
    }

    // --- the application's answers ---

    /// A save request was carried out. Returns whether the editor should be
    /// closed now (a save-and-close with no newer edits).
    pub fn save_succeeded(&mut self, request: &SaveRequest, version: Option<String>) -> bool {
        if request.generation != self.files.generation {
            return false;
        }
        // the saved text is what the file holds; edits since stay dirty
        self.doc.mark_saved_token(request.token);
        self.footer.key = None;
        let close = self.files.saved(version, self.dirty(), request.close);
        if close {
            self.events.push(EditorEvent::Close);
        }
        close
    }

    /// A save request failed with the server's `code`, if it gave one.
    pub fn save_failed(&mut self, request: &SaveRequest, code: Option<&str>, error: &str) {
        if request.generation == self.files.generation {
            self.files.save_failed(code, error);
        }
    }

    /// Control of the session was claimed: save again.
    pub fn claimed(&mut self) {
        self.files.claimed();
    }

    /// The connection changed under an operation.
    pub fn connection_changed(&mut self) {
        self.files.connection_changed();
    }

    // --- close, dialog, controls ---

    /// The user asked to close (Cmd-W, a button).
    pub fn request_close(&mut self) -> Outcome {
        let out = self.files.close(self.dirty());
        if out == Outcome::Proceed {
            self.events.push(EditorEvent::Close);
        }
        out
    }

    /// The question about unsaved changes, while one is up, for the
    /// application to host.
    pub fn dialog(&self) -> Option<Dialog> {
        self.files.dialog()
    }

    /// Does what a button of the notice or the dialog says.
    pub fn apply(&mut self, control: Control) {
        match control {
            Control::SaveAndClose => self.save(true),
            Control::KeepEditing => {
                self.files.keep_editing();
                self.footer.key = None;
            }
            Control::Discard => {
                let what = self.files.discard;
                if self.files.force_close() == Outcome::Proceed {
                    match what {
                        Some(crate::session::Discard::Reload) => {
                            self.events.push(EditorEvent::Reload);
                        }
                        _ => self.events.push(EditorEvent::Close),
                    }
                }
            }
            Control::ReloadFromDisk => {
                if self.files.reload(self.dirty()) == Outcome::Proceed {
                    self.events.push(EditorEvent::Reload);
                }
            }
            Control::CopyDraft => {
                self.doc.copy = Some(self.doc.text());
            }
            Control::TakeControl => self.events.push(EditorEvent::TakeControl),
        }
    }

    /// Asks to save the buffer as it is now, as `:w` (or `:wq` with
    /// `close`) does; it does nothing while an operation is out.
    pub fn save(&mut self, close: bool) {
        if self.doc.read_only() {
            return;
        }
        if let Some((close, generation)) = self.files.begin_save(self.doc.composing(), close) {
            self.events.push(EditorEvent::Save(SaveRequest {
                text: self.doc.text(),
                version: self.files.version.clone(),
                close,
                generation,
                token: self.doc.save_token(),
                snapshot: self.doc.buffer().snapshot(),
                revision: self.doc.buffer().revision(),
            }));
        }
    }

    fn doc_event(&mut self, event: DocEvent) {
        match event {
            DocEvent::Save => self.save(false),
            DocEvent::Quit => {
                if self.files.quit_command(self.dirty()) == Outcome::Proceed {
                    self.events.push(EditorEvent::Close);
                }
            }
            DocEvent::SaveAndQuit => self.save(true),
            DocEvent::ForceQuit => {
                if self.files.force_close() == Outcome::Proceed {
                    self.events.push(EditorEvent::Close);
                }
            }
        }
    }

    // --- the frame: input ---

    /// Handles the frame's input, declares the chrome, and informs the input
    /// method. Call it while building; see the module documentation.
    pub fn show(&mut self, ui: &mut Ui) -> EditorResponse {
        let input = self.begin_frame(ui, false);
        self.finish_frame(ui, input)
    }

    /// Applies input routed to this buffer before the host settles a reload.
    /// A later focus change does not retarget already routed input.
    pub fn begin_reload_frame(&mut self, ui: &mut Ui) -> FrameInput {
        self.begin_frame(ui, true)
    }

    fn begin_frame(&mut self, ui: &mut Ui, use_routed_focus: bool) -> FrameInput {
        self.presentation_visible = ui.presentation_visible();
        self.clock = ui.now();
        self.changed_now = false;
        self.stats = EditorStats::default();
        let focused = ui.focused() == Some(self.full);
        if focused && !self.focused {
            self.epoch = self.clock;
        }
        self.focused = focused;
        let rect = self.node_rect.or(self.laid);
        self.sync();
        let pending_copy = self.doc.take_copy();
        let mut copy = None;
        let find_inputs = self.input(ui, focused || use_routed_focus, &mut copy);
        self.sync();
        if let Some(text) = self.doc.take_copy() {
            ui.clipboard_set(&text);
        } else if let Some((order, text)) = copy {
            ui.clipboard_set_at(&text, order);
        } else if let Some(text) = pending_copy {
            ui.clipboard_set(&text);
        }
        FrameInput {
            focused,
            rect,
            find_inputs,
            events: self.doc.take_events(),
        }
    }

    /// Finishes a frame without declaring the editor if its view was hidden.
    pub fn finish_hidden_frame(&mut self, input: FrameInput) {
        for event in input.events {
            self.doc_event(event);
        }
    }

    /// Lays out and declares the editor after the host has settled its replies.
    pub fn finish_frame(&mut self, ui: &mut Ui, input: FrameInput) -> EditorResponse {
        let metrics = self.metrics.unwrap_or(Metrics { cw: 7.8, lh: 20.0 });
        self.view.top_inset = self.find_inset(ui);
        if self.presentation_visible {
            self.layout_and_reveal(input.rect, metrics);
            self.workers();
            self.footer_text_update();
        }
        for event in input.events {
            self.doc_event(event);
        }
        let response = self.declare(ui, input.focused, metrics, &input.find_inputs);
        self.focused = ui.focused() == Some(self.full);
        EditorResponse {
            response,
            focused: self.focused,
            changed: self.changed_now,
        }
    }

    /// Brings the view, spans and markers up to the buffer's revision.
    fn sync(&mut self) {
        let rev = self.doc.buf.revision();
        if self.seen == rev {
            return;
        }
        self.changed_now = true;
        self.events.push(EditorEvent::Changed);
        self.files.edited();
        self.footer.key = None;
        if let Some(changes) = self.doc.buf.changes_since(self.seen) {
            for ch in changes {
                self.view.apply(ch);
                self.spans.apply(ch);
                self.changes.apply(ch);
            }
        } else {
            self.view.lines.clear();
            self.spans = SpanStore::default();
        }
        self.seen = rev;
        self.epoch = self.clock;
        self.published = None;
        self.laid = None;
    }

    fn input(
        &mut self,
        ui: &Ui,
        focused: bool,
        copy: &mut Option<(usize, String)>,
    ) -> Vec<FindInput> {
        let mut find_inputs = Vec::<FindInput>::new();
        let previous = self
            .keyboard_from
            .take()
            .filter(|&id| ui.focus_requests_allowed() && ui.focused() == Some(id));
        for (at, e) in ui.events().enumerate() {
            if matches!(e.event, Event::Pointer(_)) {
                self.reconcile_capture(e.press_epoch(), e.press_owner());
            }
            // the toolkit marks the primary press and release on the
            // editor's surface consumed (its response used them), but the
            // cursor and the selection are ours to move
            if e.consumed() && !matches!(e.event, Event::Pointer(_)) {
                continue;
            }
            // pointer geometry and IME replacement ranges still belong
            // to the previous widget.
            let inherited = previous.is_some()
                && e.target == previous
                && matches!(
                    e.event,
                    Event::Key(_) | Event::Text(TextEvent::Commit(_), _)
                );
            let mine = inherited || e.target == Some(self.full);
            if find_inputs
                .last()
                .is_some_and(|input| input.through.is_none_or(|end| at <= end))
                && mine
                && matches!(e.event, Event::Key(_) | Event::Text(..))
            {
                continue;
            }
            let cx = Cx {
                clipboard: copy
                    .as_ref()
                    .map(|(_, text)| text.as_str())
                    .or_else(|| ui.clipboard_sample_at(e.order)),
                now: self.clock,
            };
            let wants_find_focus = self.want_find_focus;
            if self.handle(
                &e.event,
                mine,
                focused || inherited,
                &cx,
                ui,
                Some(e.press_epoch()),
            ) {
                if let Some(text) = self.doc.take_copy() {
                    *copy = Some((e.order, text));
                }
                e.consume();
                if !wants_find_focus
                    && self.want_find_focus
                    && ui.focus_requests_allowed()
                    && let Some(input) = self.find_input_after(ui, at, e.target)
                {
                    find_inputs.push(input);
                }
            }
        }
        // preserve earlier moves, then stop capture before layout/edge scrolling.
        self.reconcile_capture(ui.press_epoch(), ui.pressed());
        if !self.injected.is_empty() {
            let cx = Cx {
                clipboard: ui.clipboard_get(),
                now: self.clock,
            };
            while let Some(event) = self.injected.pop_front() {
                self.handle(&event, true, true, &cx, ui, None);
            }
        }
        find_inputs
    }

    fn find_input_after(
        &mut self,
        ui: &Ui,
        trigger: usize,
        owner: Option<Id>,
    ) -> Option<FindInput> {
        let mut through = None;
        let mut transfer = !self.doc.composing();
        for (at, event) in ui.events().enumerate().skip(trigger + 1) {
            let mine = event.target == owner;
            let moved = match &event.event {
                Event::Key(key) => {
                    let down = key.state == KeyState::Down;
                    let mods = key.modifiers;
                    if down
                        && key.key == Key::Escape
                        && !event.consumed()
                        && !(mods.meta() || mods.alt() || mods.ctrl())
                    {
                        through.get_or_insert(at);
                    }
                    !mine || (down && key.key == Key::Tab && event.consumed())
                }
                Event::Text(text, _) => {
                    // Composition ranges still refer to the old editor.
                    if through.is_none() && !matches!(text, TextEvent::Commit(_)) {
                        transfer = false;
                    }
                    !mine
                }
                Event::Pointer(pointer)
                    if pointer.kind == PointerKind::Down
                        && matches!(pointer.button, Some(Button::Left) | None) =>
                {
                    through.get_or_insert(at);
                    !mine
                }
                Event::Focus(false) => true,
                _ => false,
            };
            if moved {
                self.want_find_focus = false;
                return None;
            }
            if through.is_some() {
                break;
            }
        }
        self.want_find_focus = through.is_none();
        transfer.then_some(FindInput { trigger, through })
    }

    fn reconcile_capture(&mut self, epoch: u64, owner: Option<Id>) {
        if self.drag.is_some_and(|drag| {
            drag.press_epoch
                .is_some_and(|pressed| pressed != epoch || owner != Some(self.full))
        }) {
            self.drag = None;
            self.edge_scroll = None;
        }
    }

    /// One event. Returns whether the editor used it.
    fn handle(
        &mut self,
        event: &Event,
        mine: bool,
        focused: bool,
        cx: &Cx,
        ui: &Ui,
        press_epoch: Option<u64>,
    ) -> bool {
        match event {
            Event::Key(k) if k.state == KeyState::Down && focused && mine => {
                let used = self.key(k, cx, ui);
                if used {
                    self.files.dismiss_saved();
                }
                used
            }
            Event::Text(t, time) if focused && mine => {
                if !matches!(t, TextEvent::CancelCompose) {
                    self.files.dismiss_saved();
                }
                self.text_input(t, *time, cx);
                true
            }
            Event::Pointer(p) => self.pointer(p, mine, ui.input(), press_epoch),
            Event::Scroll(s) if mine => {
                self.scroll(s);
                true
            }
            _ => false,
        }
    }

    fn key(&mut self, k: &KeyEvent, cx: &Cx, ui: &Ui) -> bool {
        let m = k.modifiers;
        // Cmd-F opens the find bar
        if m.meta()
            && !m.alt()
            && !m.ctrl()
            && k.key
                .base_char()
                .is_some_and(|c| c.eq_ignore_ascii_case(&'f'))
        {
            self.open_find_bar();
            return true;
        }
        self.epoch = self.clock;
        self.doc.wrap = self.view.wrap;
        self.doc.page_rows = self.page_rows();
        if let Some(scroll) = self.doc.vim_scroll(k) {
            self.view.top_inset = self.find_inset(ui);
            self.scroll_vim(scroll);
            return true;
        }
        self.doc.key(k, cx)
    }

    fn scroll_vim(&mut self, scroll: VimScroll) {
        if !self.view.ready() {
            return;
        }
        // earlier edits or wheel events can change the anchor before layout
        let relayout = self.seen != self.doc.buf.revision()
            || self.view.vis.first().is_none_or(|v| {
                v.line != self.view.top_line || v.y.to_bits() != (-self.view.top_px).to_bits()
            });
        self.sync();
        let rect = self.view.rect;
        let metrics = Metrics {
            cw: self.view.cw,
            lh: self.view.lh,
        };
        if relayout {
            self.view
                .layout(&self.doc.buf, rect, self.style.wrap, metrics);
        }
        // input in this frame may have moved the cursor before the scroll key
        if std::mem::take(&mut self.doc.reveal) {
            self.view.reveal(&self.doc.buf, self.doc.cursor());
            self.view
                .layout(&self.doc.buf, rect, self.style.wrap, metrics);
        }
        let cursor = self.doc.cursor();
        let target = match scroll {
            VimScroll::Lines(lines) => {
                let top = self.view.top_line.saturating_add_signed(lines);
                self.view.scroll_to_line(top);
                cursor
            }
            VimScroll::HalfPage { down, count } => {
                let target = self
                    .view
                    .scroll_half_page(&self.doc.buf, cursor, down, count);
                if target == cursor {
                    return;
                }
                target
            }
        };
        self.view
            .layout(&self.doc.buf, rect, self.style.wrap, metrics);
        let next = self.view.cursor_in_view(&self.doc.buf, target);
        if cursor != next {
            self.doc.cursor = next;
            self.doc.goal = None;
            self.doc.goal_row = None;
            self.doc.clamp_normal();
        }
    }

    fn page_rows(&self) -> usize {
        if self.view.lh > 0.0 {
            // a view is a few hundred pixels tall
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let rows = (self.view.rect.h / self.view.lh).floor().max(1.0) as usize;
            rows.saturating_sub(1).max(1)
        } else {
            20
        }
    }

    fn text_input(&mut self, t: &TextEvent, time: Time, cx: &Cx) {
        self.epoch = self.clock;
        // An earlier edit in this frame can invalidate the byte window
        // before sync clears it. Fall back to input without a range.
        let range = match (t, &self.published) {
            (
                TextEvent::CommitReplacing { range, .. }
                | TextEvent::Compose {
                    replacement: Some(range),
                    ..
                },
                Some(p),
            ) if self.seen == self.doc.buf.revision() => Some(self.map_range(*range, p)),
            _ => None,
        };
        let cx = Cx { now: time, ..*cx };
        self.doc.text_event_in(t, range, &cx);
    }

    /// A range of the host's text as bytes of ours.
    fn map_range(&self, (from, to): (usize, usize), p: &Published) -> Range<usize> {
        let end = p.end.min(self.doc.buf.len());
        let base = p.base.min(end);
        let text = self.doc.buf.slice(base..end);
        let (from, to) = (from.min(to), from.max(to));
        let lo = self
            .doc
            .buf
            .floor_boundary(base + utf16_to_byte(&text, from));
        let hi = self.doc.buf.floor_boundary(base + utf16_to_byte(&text, to));
        lo..hi.max(lo)
    }

    fn scroll(&mut self, s: &ev_host::Scroll) {
        match s.phase {
            ScrollPhase::MayBegin | ScrollPhase::Cancelled => return,
            _ => {}
        }
        let unit = if s.unit == ScrollUnit::Lines {
            self.view.lh * WHEEL_ROWS
        } else {
            1.0
        };
        let (dx, dy) = s.delta;
        if dy != 0.0 {
            self.view.scroll_by(&self.doc.buf, -dy * unit);
        }
        if dx != 0.0 {
            self.view.scroll_x_by(-dx * unit);
        }
    }

    fn pointer(
        &mut self,
        p: &ev_host::Pointer,
        mine: bool,
        input: &Input,
        press_epoch: Option<u64>,
    ) -> bool {
        let at = ev_draw::geom::Point::new(p.position.0, p.position.1);
        let left = matches!(p.button, Some(Button::Left) | None);
        match p.kind {
            PointerKind::Down if mine && left => {
                let Some(offset) = self.view.hit(&self.doc.buf, at) else {
                    return false;
                };
                self.epoch = self.clock;
                let clicks = (p.clicks.max(1) - 1) % 3 + 1;
                let buf = &self.doc.buf;
                match clicks {
                    2 => {
                        let w = self.doc.word_range(offset);
                        self.doc.select(w.start, w.end);
                        self.drag = Some(Drag {
                            press_epoch,
                            anchor: w.start,
                            unit: Some((w.start, w.end)),
                        });
                    }
                    3 => {
                        let l = buf.line_of(offset);
                        let (a, b) = (buf.line_start(l), buf.line_start(l + 1));
                        self.doc.select(a, b);
                        self.drag = Some(Drag {
                            press_epoch,
                            anchor: a,
                            unit: Some((a, b)),
                        });
                    }
                    _ if p.modifiers.shift() => {
                        let anchor = self.doc.sel_anchor().unwrap_or(self.doc.cursor());
                        self.doc.select(anchor, offset);
                        self.drag = Some(Drag {
                            anchor,
                            unit: None,
                            press_epoch,
                        });
                    }
                    _ => {
                        self.doc.place_cursor(offset);
                        // the click's own place, not the cursor's: NORMAL mode
                        // moves the cursor off a line's end, and a release
                        // there would select the last character
                        self.drag = Some(Drag {
                            press_epoch,
                            anchor: offset,
                            unit: None,
                        });
                    }
                }
                self.doc.reveal = false;
                self.edge_scroll = None;
                true
            }
            PointerKind::Moved | PointerKind::Up if self.drag.is_some() => {
                let drag = self.drag.unwrap_or(Drag {
                    press_epoch,
                    anchor: 0,
                    unit: None,
                });
                // past the top or bottom edge the view scrolls toward the pointer
                let r = self.view.rect;
                self.edge_scroll = if at.y < r.y {
                    Some(at.y - r.y)
                } else if at.y > r.y + r.h {
                    Some(at.y - (r.y + r.h))
                } else {
                    None
                };
                if let Some(offset) = self.view.hit(&self.doc.buf, at) {
                    let (a, b) = match drag.unit {
                        Some((us, ue)) if offset < us => (ue, offset),
                        Some((us, ue)) => (us, offset.max(ue)),
                        None => (drag.anchor, offset),
                    };
                    self.doc.select(a, b);
                    self.doc.reveal = false;
                }
                if p.kind == PointerKind::Up {
                    self.drag = None;
                    self.edge_scroll = None;
                }
                let _ = input;
                true
            }
            _ => false,
        }
    }

    // --- the frame: layout, workers ---

    fn layout_and_reveal(&mut self, rect: Option<Rect>, m: Metrics) {
        let Some(rect) = rect else { return };
        self.doc.wrap = self.view.wrap;
        if let Some(speed) = self.edge_scroll {
            // dragging a selection past an edge scrolls, a row-ish per frame
            self.view.scroll_by(&self.doc.buf, speed.clamp(-60.0, 60.0));
        }
        self.view.layout(&self.doc.buf, rect, self.style.wrap, m);
        self.laid = Some(rect);
        self.doc.wrap = self.view.wrap;
        if self.doc.reveal {
            self.doc.reveal = false;
            self.view.reveal(&self.doc.buf, self.doc.cursor());
            self.view.layout(&self.doc.buf, rect, self.style.wrap, m);
        }
        self.stats.lines_mapped += std::mem::take(&mut self.view.lines.built);
    }

    /// Takes answers from the workers and sends them what they need.
    fn workers(&mut self) {
        // find
        self.doc.find_maintain();
        if self.doc.find_poll() {
            self.footer.key = None;
            self.view_cursor_follow();
        }
        // git markers
        if self.changes.has_head() {
            if let Some(rev) = self.changes.poll()
                && let Some(it) = self.doc.buf.changes_since(rev)
            {
                for ch in it {
                    self.changes.apply(ch);
                }
            }
            self.changes
                .request(self.doc.buf.snapshot(), self.doc.buf.revision());
        }
        // highlighting
        self.highlight();
    }

    fn view_cursor_follow(&mut self) {
        self.doc.reveal = true;
    }

    fn highlight(&mut self) {
        let Some(hl) = &mut self.hl else { return };
        let rev = self.doc.buf.revision();
        if let Some(sp) = hl.take()
            && let Some(it) = self.doc.buf.changes_since(sp.revision)
        {
            {
                let mut store = sp.store;
                for ch in it {
                    store.apply(ch);
                }
                self.spans = store;
            }
        }
        let n = self.doc.buf.line_count();
        let first = self.view.vis.first().map_or(0, |v| v.line);
        let last = self.view.vis.last().map_or(0, |v| v.line + 1);
        let want = first.saturating_sub(MARGIN_LINES)..(last + MARGIN_LINES).min(n);
        let w = &self.hl_window;
        let outside = self.view.vis.is_empty()
            || w.is_empty()
            || (first < w.start + 20 && w.start > 0)
            || (last + 20 > w.end && w.end < n);
        if hl.told() == Some(rev) && !outside {
            return;
        }
        if self.view.vis.is_empty() && hl.told().is_some() {
            return;
        }
        if hl.stopped() {
            self.hl = None;
            return;
        }
        let changes = match hl.told() {
            Some(told) => self
                .doc
                .buf
                .changes_since(told)
                .map(|it| it.copied().collect::<Vec<_>>()),
            None => None,
        };
        let window = if self.view.vis.is_empty() {
            0..MARGIN_LINES.min(n)
        } else {
            want
        };
        hl.update(self.doc.buf.snapshot(), rev, changes, window.clone());
        self.hl_window = window;
    }

    /// Rebuilds the footer's two lines when something they show changed.
    fn footer_text_update(&mut self) {
        let key = self.doc.status_key();
        if self.footer.key == Some(key) {
            return;
        }
        self.footer.key = Some(key);
        let status = self.doc.status();
        let label = if self.doc.read_only() {
            "PREVIEW"
        } else {
            self.doc.mode().label()
        };
        self.footer.left = if status.is_empty() {
            label.to_owned()
        } else {
            format!("{label}  {status}")
        };
        self.footer.right = if self.dirty() {
            format!("Modified  {}", self.doc.position_label())
        } else {
            self.doc.position_label()
        };
    }

    fn inform_input_method(&mut self, ui: &mut Ui, m: Metrics) {
        let blink_on = if !self.presentation_visible {
            false
        } else if self.doc.mode() == Mode::Insert || self.doc.wants_text() {
            let n = self.clock.since(self.epoch).as_nanos() / BLINK.as_nanos();
            let next = self.epoch + BLINK * u32::try_from(n + 1).unwrap_or(u32::MAX);
            ui.request_frame_at(next);
            n.is_multiple_of(2)
        } else {
            true
        };
        self.blink_on = blink_on;
        if !self.doc.wants_text() {
            self.published = None;
            return;
        }
        let buf = &self.doc.buf;
        let cursor = self.doc.cursor();
        let base = buf.floor_boundary(cursor.saturating_sub(AROUND));
        let end = buf.floor_boundary((cursor + AROUND).min(buf.len()));
        let text = buf.slice(base..end).into_owned();
        let anchor = self.doc.sel_anchor().unwrap_or(cursor).clamp(base, end);
        let sel = (
            byte_to_utf16(&text, anchor - base),
            byte_to_utf16(&text, cursor.clamp(base, end) - base),
        );
        let at = self
            .view
            .pos_of(buf, cursor)
            .unwrap_or(ev_draw::geom::Point::new(
                self.view.text.x,
                self.view.text.y,
            ));
        self.published = Some(Published { base, end });
        ui.set_text_input(
            self.id,
            TextInput {
                rect: ev_host::Rect {
                    x: at.x,
                    y: at.y,
                    width: m.cw,
                    height: m.lh,
                },
                text,
                selection: sel,
            },
        );
    }

    // --- the frame: declaration ---

    /// Opens or refocuses Find in this editor.
    pub fn open_find_bar(&mut self) {
        self.doc.open_find_bar();
        let q = self.doc.find().query().to_owned();
        self.find_field.set_text(&q);
        self.want_find_focus = true;
    }

    #[allow(clippy::too_many_lines)] // one declaration, top to bottom
    fn declare(
        &mut self,
        ui: &mut Ui,
        focused: bool,
        metrics: Metrics,
        find_inputs: &[FindInput],
    ) -> Response {
        let (surface, border, caption) = {
            let t = ui.theme();
            (t.surface, t.border, t.caption)
        };
        self.find_icons = None;
        let root = Style {
            fill: Some(Paint::indexed(pslot::BODY)),
            padding: Edges {
                top: 8.0,
                ..Edges::default()
            },
            ..Style::column().grow()
        };
        let mut response = None;
        ui.container(Id::new("edit"), &root, |ui| {
            // the node's id depends on the containers above it
            self.full = ui.scoped(self.id);
            if self.want_focus {
                self.want_focus = false;
                ui.focus(self.id);
            }
            response = Some(ui.reserve_with(
                self.id,
                Role::TextField,
                Sizing::GROW,
                Sizing::GROW,
                ev_ui::FocusIndicator::Custom,
            ));
            if focused {
                self.inform_input_method(ui, metrics);
            }
            if self.doc.find().bar_open() {
                self.declare_bar(ui, find_inputs);
            }
            self.declare_notice(ui, caption, border, surface);
            let bar = Style {
                padding: Edges::xy(12.0, 4.0),
                height: Sizing::Fixed(28.0),
                align_cross: Align::Center,
                fill: Some(surface),
                border: None,
                ..Style::row().width(Sizing::GROW)
            };
            ui.container(FOOTER, &bar, |ui| {
                let (left, right) = self.footer_text();
                ui.label(Id::new("l"), left, &caption, false);
                // leave the full command or search prompt visible while typing it.
                if self.doc.pending().is_empty()
                    && self.doc.find.prompt_text().is_none()
                    && let Some(notice) = self.files.footer_notice()
                {
                    ui.spacer(Sizing::Fixed(8.0), Sizing::Fixed(1.0));
                    ui.label(Id::new("save-status"), notice, &caption, false);
                }
                ui.spacer(Sizing::GROW, Sizing::Fixed(1.0));
                ui.label(Id::new("r"), right, &caption, false);
            });
        });
        let response = response.unwrap_or_else(|| {
            ui.reserve_with(
                self.id,
                Role::TextField,
                Sizing::GROW,
                Sizing::GROW,
                ev_ui::FocusIndicator::Custom,
            )
        });
        self.node_rect = response.rect();
        response
    }

    /// The find bar's look: the host's, else one from the theme.
    fn look(&self, ui: &Ui) -> FindLook {
        self.find_look
            .unwrap_or_else(|| FindLook::from_theme(ui.theme()))
    }

    /// Keeps revealed cursors below the find bar that floats over the text.
    fn find_inset(&self, ui: &Ui) -> f32 {
        if self.doc.find().bar_open() {
            let look = self.look(ui);
            look.margin + look.height() + look.gap
        } else {
            0.0
        }
    }

    /// The find bar: a float at the top right of the text area, 8 inside
    /// its top and right edges, in the host's popup look.
    fn declare_bar(&mut self, ui: &mut Ui, find_inputs: &[FindInput]) {
        let look = self.look(ui);
        let area = self.node_rect.or(self.laid);
        let width = area.map_or(look.width, |a| {
            (a.w - 2.0 * look.margin).clamp(1.0, look.width)
        });
        let panel = Style {
            direction: ev_ui::Direction::Row,
            width: Sizing::Fixed(width),
            height: Sizing::Fixed(look.height()),
            gap: look.gap,
            align_cross: Align::Center,
            ..look.panel
        };
        let corner = ev_ui::Anchor::Inside {
            id: self.id,
            x: Align::End,
            y: Align::Start,
            offset: ev_draw::geom::Point::new(-look.margin, look.margin),
        };
        let state = self.doc.find().count_state(self.doc.buf.revision());
        if self.find_count.0 != Some(state) {
            self.find_count.0 = Some(state);
            state.write(&mut self.find_count.1);
        }
        let count = std::mem::take(&mut self.find_count.1);
        let steps = self.doc.find().has_matches(self.doc.buf.revision());
        let float = ui.scoped(BAR);
        let mut icons = [Id::new("none"); 3];
        ui.floating_clipped(BAR, corner, self.id, &panel, |ui| {
            let room = Style::row()
                .width(Sizing::GROW)
                .align(Align::Start, Align::Center);
            ui.container(Id::new("query"), &room, |ui| {
                for input in find_inputs {
                    ui.route_field_input(FIND, input.trigger, input.through);
                }
                let last = find_inputs.last();
                let takes_focus = last.is_some_and(|input| input.through.is_none());
                let returns_to_editor = last.is_some_and(|input| input.through.is_some());
                let requests_focus = std::mem::take(&mut self.want_find_focus);
                if requests_focus && !takes_focus {
                    ui.focus(FIND);
                }
                let r = ui.text_field(FIND, &mut self.find_field, "Find", &look.field);
                if r.changed {
                    let q = self.find_field.text().to_owned();
                    // the later document event already placed the cursor
                    let from = (!returns_to_editor).then(|| self.doc.cursor());
                    self.doc.set_find_query_from(&q, from);
                }
                if r.submitted && !returns_to_editor {
                    let shift = ui.input().modifiers.shift();
                    self.doc.find_step(shift);
                }
                if r.escaped && !takes_focus && !requests_focus {
                    // Esc in the bar returns to the document, the bar stays
                    ui.focus_node(self.full);
                }
            });
            ui.label(Id::new("count"), &count, &look.count, false);
            let buttons = [
                ("previous", "Previous match", "Prev", steps),
                ("next", "Next match", "Next", steps),
                ("close", "Close find", "Close", true),
            ];
            for (at, (id, name, words, enabled)) in buttons.into_iter().enumerate() {
                let (clicked, icon) = find_button(ui, &look, Id::new(id), name, words, enabled);
                icons[at] = icon;
                if clicked {
                    match at {
                        0 => self.doc.find_step(true),
                        1 => self.doc.find_step(false),
                        _ => {
                            self.doc.close_find_bar();
                            ui.focus_node(self.full);
                        }
                    }
                }
            }
        });
        self.find_count.1 = count;
        if look.icon.is_some() {
            self.find_icons = Some(FindIcons {
                float,
                previous: icons[0],
                next: icons[1],
                close: icons[2],
                steps,
            });
        }
    }

    fn declare_notice(&mut self, ui: &mut Ui, caption: TextStyle, border: Paint, fill: Paint) {
        if self.files.footer_notice().is_some() {
            return;
        }
        let buttons: Vec<(&'static str, Control)> = if let Some(d) = self.files.dialog() {
            d.buttons.iter().map(|b| (b.label, b.control)).collect()
        } else {
            self.files.recovery_buttons()
        };
        if self.files.notice.is_empty() && buttons.is_empty() {
            return;
        }
        let style = Style {
            padding: Edges::xy(12.0, 6.0),
            gap: 8.0,
            align_cross: Align::Center,
            fill: Some(fill),
            border: Some((1.0, border)),
            ..Style::row().width(Sizing::GROW)
        };
        let busy = self.files.operation != Operation::Idle;
        let notice = if self.files.operation == Operation::Save
            && self.files.recovery == Recovery::CopyWhileSaving
        {
            "The save outcome is unknown. Reopening did not move the save from its original session."
        } else {
            &self.files.notice
        };
        let mut pressed = None;
        ui.container(NOTICE, &style, |ui| {
            // the words take the room the buttons leave and wrap in it: a
            // long notice (a conflict's advice) must not push them away
            let words = Style::row().width(Sizing::grow_between(0.0, f32::INFINITY));
            ui.container(Id::new("words"), &words, |ui| {
                ui.label(Id::new("text"), notice, &caption, true);
            });
            for (i, (label, control)) in buttons.iter().enumerate() {
                if busy && *control != Control::CopyDraft {
                    continue;
                }
                // keep the copy hit target distinct if a save reply changes the buttons.
                let id = if *control == Control::CopyDraft {
                    Id::new("copy-draft")
                } else {
                    Id::new("b").with(i as u64)
                };
                if notice_button(ui, id, label, false) {
                    pressed = Some((*control, ui.last_click_order(ui.scoped(id))));
                }
            }
        });
        if let Some((c, order)) = pressed {
            self.apply(c);
            if c == Control::CopyDraft
                && let Some(order) = order
                && let Some(text) = self.doc.take_copy()
            {
                ui.clipboard_set_at(&text, order);
            }
            // the question or the notice this button changed is drawn by
            // the next frame, which nothing else would ask for
            ui.request_frame();
            if c == Control::KeepEditing {
                ui.focus(self.id);
            }
        }
    }
}

/// A recovery button of the notice: the secondary look of the window's
/// buttons, which the editor cannot name by role. The theme's hover paint
/// is the quiet fill, and the toolkit's hover and press overlays step it
/// up.
fn notice_button(ui: &mut Ui, id: Id, label: &str, ghost: bool) -> bool {
    let theme = ui.theme().clone();
    let style = Style {
        padding: Edges::xy(12.0, 0.0),
        height: Sizing::Fixed(28.0),
        radius: 6.0,
        align_main: Align::Center,
        align_cross: Align::Center,
        // a ghost button has no fill at rest; the toolkit's hover overlay
        // is its hover
        fill: if ghost { None } else { Some(theme.hover) },
        ..Style::row()
    };
    let text = TextStyle {
        line_height: 18.0,
        ..theme.body
    };
    ui.clickable(id, Role::Button, label, &style, |ui, _| {
        ui.label(Id::new("l"), label, &text, false);
    })
    .clicked()
}

/// A button of the find bar: the look's side and corner, a ghost (the
/// toolkit's hover is its hover), with an icon node for the host to paint
/// or its words. Returns whether it was clicked and its icon's node.
fn find_button(
    ui: &mut Ui,
    look: &FindLook,
    id: Id,
    name: &str,
    words: &str,
    enabled: bool,
) -> (bool, Id) {
    let style = Style {
        width: Sizing::Fixed(look.button),
        height: Sizing::Fixed(look.button),
        radius: look.button_radius,
        align_main: Align::Center,
        align_cross: Align::Center,
        ..Style::row()
    };
    let mut icon = Id::new("none");
    let mut body = |ui: &mut Ui| {
        if let Some(side) = look.icon {
            icon = ui.scoped(Id::new("i"));
            let glyph = Style::row().size(Sizing::Fixed(side), Sizing::Fixed(side));
            ui.container(Id::new("i"), &glyph, |_| {});
        } else {
            ui.label(Id::new("l"), words, &look.count, false);
        }
    };
    let clicked = if enabled {
        ui.clickable(id, Role::Button, name, &style, |ui, _| body(ui))
            .clicked()
    } else {
        ui.group(id, Role::Button, name, &style, |ui| body(ui));
        false
    };
    (clicked, icon)
}

/// Whether `cursor` is the I-beam's to set: the editor's text area.
pub fn text_cursor() -> Cursor {
    Cursor::IBeam
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::buffer::Buffer;
    use crate::highlight::Language;

    /// A shaper whose families are named by id: Plex Mono answers only when
    /// the host "registered" it, as a CoreText shaper does.
    struct Families {
        plex: bool,
    }

    impl Shaper for Families {
        fn font(&self, family: &str, _: u16, _: bool) -> FontId {
            match family {
                "ui-monospace" => FontId(2),
                "IBM Plex Mono" if self.plex => FontId(7),
                _ => FontId(1),
            }
        }
        fn metrics(&self, _: FontId) -> ev_draw::text::FontMetrics {
            ev_draw::text::FixedShaper.metrics(FontId(0))
        }
        fn shape(&self, _: &str, _: &[StyleRun], _: &mut Vec<ev_draw::text::ShapedGlyph>) {}
        fn rasterize(&self, _: ev_draw::atlas::GlyphKey, _: &mut ev_draw::atlas::Bitmap) {}
    }

    #[test]
    fn the_editor_uses_plex_mono_only_when_it_is_registered() {
        assert_eq!(EditorStyle::new(&Families { plex: true }).font, FontId(7));
        assert_eq!(EditorStyle::new(&Families { plex: false }).font, FontId(2));
    }

    #[test]
    fn an_answer_for_lines_out_of_view_does_not_ask_for_a_frame() {
        let text = "fn f() {}\n".repeat(300);
        let b = Buffer::new(&text);
        let mut hl = Highlighter::new(Language::Rust, None).expect("rust");
        hl.update(b.snapshot(), b.revision(), None, 200..260);
        let t = std::time::Instant::now();
        let window = loop {
            if let Some(w) = hl.pending_window() {
                break w;
            }
            assert!(t.elapsed().as_secs() < 10, "the worker never answered");
            std::thread::sleep(Duration::from_millis(2));
        };
        assert_eq!(window, 200..260);
        assert!(!answer_shows(&window, &(0..20)));
        assert!(answer_shows(&window, &(250..270)));
        // nothing laid out yet: the first frame wants it
        assert!(answer_shows(&window, &(0..0)));
    }
}
