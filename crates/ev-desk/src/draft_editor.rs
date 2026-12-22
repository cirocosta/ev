//! The draft editor: the composer's draft in the same `ev-edit` editor as a
//! file tab, replacing the compact editing surface at the bottom of the pane.
//!
//! The old viewer's workflow is the specification
//! (`144c5067:crates/ev-view/src/draft_editor.rs`, `docs/desk.md`
//! "The draft editor"): Ctrl-G opens it, `:w` writes the text back to the
//! composer, Cmd-Enter and `:wq` write it back and close, and nothing is
//! ever sent. `:q` over unsaved edits is refused, `:q!` discards, and the
//! close control asks (`Save changes before closing?`). Closing puts the
//! keyboard back in the composer.
//!
//! One draft editor belongs to one composer ([`Draft`] in
//! `Composer::draft`). It lives with the session's tab, so switching tabs
//! keeps its buffer, cursor, mode and undo. It costs nothing while closed:
//! no host exists. The host's adapter is the composer
//! ([`DraftAdapter`](crate::draft_doc::DraftAdapter)); its requests are
//! served in the frame that made them, and its answers come back as
//! [`Mail::Draft`](crate::wiring::Mail) through the host's ticket path.
//!
//! The editor's size is a fraction of the pane's usable height
//! (the old viewer's 0.5 to start, at least 0.2). The old viewer kept it
//! only while the editor was open; so does this one, and nothing is
//! written to the records.

use std::sync::Arc;

use ev_edit::editor::EditEnv;
use ev_edit::session::Control;
use ev_host::{Cursor, Event, Key, KeyState};
use ev_ui::{Align, Edges, Id, Role, Sizing, Style, Ui};

use crate::app::Desk;
use crate::document::{Answer, Answered, Host, Phase, Poster, Step};
use crate::draft_doc::DraftAdapter;
use crate::icons::FloatMarks;
use crate::theme::Styles;
use crate::wiring::Mail;

/// The containing pane's layout and paint state for an expanded composer.
pub(crate) struct Slot<'a> {
    pub pane_height: f32,
    pub frame: u64,
    pub marks: &'a mut FloatMarks,
}

/// What the split starts at: half of the room (the old viewer's).
pub const FRACTION: f32 = 0.5;
/// The least the editor keeps, and the most (the feed keeps the rest).
pub const FRACTION_RANGE: (f32, f32) = (0.2, 0.9);
/// The height of the divider that resizes, in points (the old viewer's).
const DIVIDER: f32 = 7.0;
/// The words of the opening refused while the box has marked text
/// (`144c5067:crates/ev-view-ui/src/editor.rs:280`).
pub const COMPOSING: &str = "Finish text composition before opening the draft editor.";

/// What the window says when a tab with unsaved draft text is closed.
pub const CLOSE_BLOCKED: &str =
    "Save or explicitly discard the draft editor's text before closing this tab";

/// What the window says when the box is not there to edit
/// (`144c5067:crates/ev-view-ui/src/editor.rs:302`).
pub const UNAVAILABLE: &str = "The original composer is unavailable.";

/// A composer's open draft editor.
pub struct Draft {
    /// The editor and its load and save state.
    pub host: Host<DraftAdapter>,
    /// The editor takes the keyboard when it is next declared.
    focus: bool,
    /// The next frame and compact field if opening after its declaration.
    handoff: Option<(u64, Id)>,
    /// How much of the shared room the editor takes.
    pub fraction: f32,
    /// The editor had the keyboard when it was last declared: it gets it
    /// back when its tab comes back to the screen.
    keyboard: bool,
    /// The count of the frame that declared it last.
    seen: u64,
}

impl Draft {
    /// Answers what the host asked of the composer, from its field.
    fn serve(&mut self, field: &mut ev_ui::TextFieldState) {
        self.host.adapter_mut().serve(field);
    }

    /// Draws the editor, once it holds the draft.
    pub(crate) fn paint(&mut self, cx: &mut ev_ui::PaintCx, frame: u64) {
        if self.seen == frame && *self.host.phase() == Phase::Ready {
            self.host.editor_mut().paint(cx);
        }
    }

    /// apply the divider input before declaring the split's height.
    fn resize(&mut self, ui: &mut Ui, room: f32) {
        ui.scope(Id::new("draft"), |ui| {
            let response = ui.response(Id::new("draft-divider"));
            if response.double_clicked() {
                self.fraction = FRACTION;
            } else if let Some(drag) = response.drag()
                    // a held press that does not move leaves the size alone:
                    // recomputing it each frame would drift by rounding
                    && drag.delta.y != 0.0
                    && room > 0.0
            {
                let wanted = (self.fraction * room - drag.delta.y) / room;
                self.fraction = wanted.clamp(FRACTION_RANGE.0, FRACTION_RANGE.1);
            }
        });
    }

    fn request_close(&mut self, field: &mut ev_ui::TextFieldState) -> Step {
        if *self.host.phase() != Phase::Ready {
            return Step::Close;
        }
        self.host.editor_mut().request_close();
        self.focus = true;
        let step = self.host.pump();
        self.serve(field);
        step
    }

    /// Whether closing now would lose the reader's edits: unsaved text, an
    /// input method's marked text, or a save whose outcome is not known.
    pub fn blocks(&self) -> bool {
        self.host.dirty() || self.host.saving()
    }
}

/// Whether the frame's key presses on the editor ask to save and close:
/// Cmd-Enter, which the editor itself does not know. The press is used up.
fn save_and_close_pressed(ui: &Ui, editor: Id) -> bool {
    let mut pressed = false;
    for e in ui.events() {
        if e.target != Some(editor) || e.consumed() {
            continue;
        }
        if let Event::Key(key) = &e.event
            && key.state == KeyState::Down
            && key.key == Key::Enter
            && key.modifiers.meta()
            && !key.modifiers.ctrl()
            && !key.modifiers.alt()
        {
            e.consume();
            pressed = true;
        }
    }
    pressed
}

impl Desk {
    /// Opens the active session's draft in the editor, or moves the
    /// keyboard to it when it is open. Refused while the box has marked
    /// text of an input method, which opening would cut.
    pub(crate) fn open_draft(&mut self) {
        let Some(tab_index) = self.tabs.active() else {
            return;
        };
        self.open_draft_at(tab_index);
    }

    pub(crate) fn open_draft_at(&mut self, tab_index: usize) {
        if self.tab_leaves(tab_index, Desk::open_draft_at) {
            return;
        }
        if self.covered() {
            return;
        }
        let env = EditEnv::from(&self.cx);
        let (inbox, waker) = (Arc::clone(&self.inbox), self.cx.waker.clone());
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return;
        };
        let serial = tab.serial;
        let snapshot = std::sync::Arc::clone(tab.data.facts());
        // A pending question owns the slot before a new Vim host can take it,
        // including when the reader temporarily chose compact Message mode.
        if snapshot.closed || snapshot.question.is_some() {
            self.notify(UNAVAILABLE.to_owned());
            return;
        }
        let composer = &mut tab.data.composer;
        if let Some(draft) = composer.draft.as_mut() {
            draft.focus = true;
            self.again = true;
            return;
        }
        if composer.field.composition().is_some() {
            self.notify(COMPOSING.to_owned());
            return;
        }
        let post: Poster = Arc::new(move |ticket, answer| {
            inbox.push(Mail::Draft(serial, ticket, answer), &waker);
        });
        let mut host = Host::new(DraftAdapter::default(), Id::new("draft-editor"), env, post);
        host.editor_mut().use_draft_words();
        host.start();
        // the box is local: the load is answered now, so the editor is
        // ready and takes the keyboard in the frame that follows, not two
        // later (keys typed in between would reach the box and make the
        // first save conflict). The ticket path is the same.
        let ticket = host.newest_ticket();
        host.adapter_mut().discard();
        let loaded = crate::draft_doc::snapshot(&composer.field);
        host.answer(ticket, Answer::Loaded(Ok(loaded)));
        composer.draft = Some(Draft {
            host,
            focus: true,
            handoff: composer.field_id.map(|id| (self.draft_frames + 1, id)),
            fraction: FRACTION,
            keyboard: false,
            seen: 0,
        });
        self.again = true;
    }

    /// Opens the editor in the frame whose events hold Ctrl-G for the
    /// box, before the split is declared: the editor then takes the
    /// keyboard in this very frame, and the next key goes to it.
    pub(crate) fn take_edit_key_at(&mut self, tab_index: usize, ui: &Ui) {
        let Some(field) = self
            .tabs
            .get(tab_index)
            .and_then(|tab| tab.data.composer.field_id)
        else {
            return;
        };
        // only open early for Ctrl-G alone. otherwise let the compact
        // field replay its edits, including pastes, before taking its draft.
        let mut input = ui.events().filter(|e| {
            e.target == Some(field)
                && !e.consumed()
                && match &e.event {
                    Event::Text(..) => true,
                    Event::Key(key) => key.state == KeyState::Down,
                    _ => false,
                }
        });
        if let Some(event) = input.next()
            && let Event::Key(key) = &event.event
            && self.keys.composer_action(key) == Some(crate::keys::ComposerAction::Edit)
            && input.next().is_none()
        {
            event.consume();
            self.open_draft_at(tab_index);
        }
    }

    /// Closes the active session's draft editor as the reader asked (Cmd-W
    /// or Cancel): at once when nothing is unsaved, and with the question
    /// `Save changes before closing?` otherwise. Whether there was one.
    pub(crate) fn close_draft(&mut self) -> bool {
        let Some(tab_index) = self.tabs.active() else {
            return false;
        };
        self.close_draft_at(tab_index)
    }

    fn close_draft_at(&mut self, tab_index: usize) -> bool {
        let Some(tab) = self.tabs.get_mut(tab_index) else {
            return false;
        };
        // Don't open an invisible save/discard prompt. A tab close still
        // goes through the dirty draft guard.
        let facts = tab.data.facts();
        if facts.question.is_some() || facts.closed {
            return false;
        }
        let composer = &mut tab.data.composer;
        let Some(draft) = composer.draft.as_mut() else {
            return false;
        };
        self.again = true;
        if draft.request_close(&mut composer.field) == Step::Close {
            composer.draft = None;
            composer.focus();
        }
        true
    }

    /// The first session tab whose draft editor holds what a quit would
    /// lose.
    pub(crate) fn first_blocking_draft(&self) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| tab.data.composer.draft.as_ref().is_some_and(Draft::blocks))
    }

    /// Brings the tab at `at` forward with its draft editor and the
    /// keyboard in it.
    pub(crate) fn show_blocking_draft(&mut self, at: usize) {
        self.activate_tab(at);
        if let Some(composer) = self.tabs.get_mut(at).map(|tab| &mut tab.data.composer)
            && let Some(draft) = composer.draft.as_mut()
        {
            draft.focus = true;
        }
        self.again = true;
    }

    /// An answer of a draft editor's adapter reached the UI thread.
    pub(crate) fn draft_answer(&mut self, serial: u64, ticket: u64, answer: Answer) {
        self.documents_consumed += 1;
        self.again = true;
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.serial == serial) else {
            return;
        };
        let composer = &mut tab.data.composer;
        let Some(draft) = composer.draft.as_mut() else {
            // the editor was closed: nobody asks for this any more
            return;
        };
        let answered = draft.host.answer(ticket, answer);
        // what the answer queued goes out now: a hidden editor is not
        // declared, so nothing else would send it
        let queued = draft.host.pump();
        draft.serve(&mut composer.field);
        if answered == Answered::Applied(Step::Close) || queued == Step::Close {
            composer.draft = None;
            composer.focus();
        }
    }
}

impl Draft {
    /// Drain input already routed to the editor before the answer takes
    /// its place. The native IME loses its owner; keep those words as draft
    /// text, without carrying a marked range into the next IME session.
    pub(crate) fn suspend(
        &mut self,
        ui: &mut Ui,
        field: &mut ev_ui::TextFieldState,
        frame: u64,
    ) -> Step {
        if self.seen + 1 != frame || *self.host.phase() != Phase::Ready {
            return Step::Stay;
        }
        let editor = self.host.editor_mut();
        self.keyboard = ui.focused() == Some(editor.node());
        let input = editor.begin_reload_frame(ui);
        editor.document_mut().finish_composition();
        editor.finish_hidden_frame(input);
        let step = self.host.pump();
        self.serve(field);
        step
    }

    /// Request focus and identify the owner of this frame's editor keys.
    fn keyboard_owner(&mut self, ui: &Ui, focus: &mut bool, frame: u64) -> Id {
        // a question or a hidden tab may have temporarily displaced us
        if self.seen + 1 != frame && self.keyboard {
            self.focus = true;
        }
        self.seen = frame;
        let take_focus = ui.focus_requests_allowed() && *self.host.phase() == Phase::Ready;
        let handoff = self.handoff.take();
        if take_focus && (std::mem::take(focus) || self.focus) {
            self.focus = false;
            self.keyboard = true;
            // a mixed Ctrl-G batch finished in the compact field. the next
            // keys still target it until this first editor frame commits.
            if let Some((next, id)) = handoff
                && frame == next
                && ui.focused() == Some(id)
            {
                self.host.editor_mut().request_focus_from(id);
                return id;
            }
            self.host.editor_mut().request_focus();
        } else {
            self.keyboard = ui.focused() == Some(self.host.editor().node());
        }
        self.host.editor().node()
    }

    /// Declares the editor in place of the compact field. The host and the
    /// field remain owned by the composer, including when neither is shown.
    pub(crate) fn show(
        &mut self,
        ui: &mut Ui,
        styles: &Styles,
        field: &mut ev_ui::TextFieldState,
        focus: &mut bool,
        slot: Slot<'_>,
        answer_focus: Option<bool>,
    ) -> Step {
        let Slot {
            pane_height,
            frame,
            marks,
        } = slot;
        // An answered question supplies a more recent focus owner than the
        // editor's remembered owner from before it appeared.
        if answer_focus.is_some() {
            self.keyboard = false;
        }
        let owner = self.keyboard_owner(ui, focus, frame);
        let room =
            (pane_height - crate::chrome::metrics::TOP - crate::chrome::metrics::BOTTOM).max(0.0);
        let mut cancel = false;
        let mut save_close = false;
        let mut ended = false;
        {
            let t = ui.theme();
            let (surface, background, border, caption) =
                (t.surface, t.background, t.border, t.caption);
            self.resize(ui, room);
            let max = FRACTION_RANGE.1 * room;
            // reserve room for the grip, header, editor padding and mode line
            // before giving the text body one line in a short pane
            let height = (self.fraction * room).max(100.0).min(max);
            let style = Style::column()
                .size(Sizing::GROW, Sizing::Fixed(height))
                .fill(background);
            ui.container(Id::new("draft"), &style, |ui| {
                // the divider: drag up to grow, double click to reset
                let grip = Style::row()
                    .size(Sizing::GROW, Sizing::Fixed(DIVIDER))
                    .align(Align::Center, Align::Center)
                    .cursor(Cursor::ResizeVertical)
                    .fill(surface);
                ui.clickable(
                    Id::new("draft-divider"),
                    Role::None,
                    "Resize Draft Editor",
                    &grip,
                    |ui, _| {
                        let bar = Style::row()
                            .size(Sizing::Fixed(40.0), Sizing::Fixed(2.0))
                            .fill(border);
                        ui.container(Id::new("bar"), &bar, |_| {});
                    },
                );
                let head = Style::row()
                    .size(Sizing::GROW, Sizing::Fixed(32.0))
                    .align(Align::Start, Align::Center)
                    .gap(12.0)
                    .padding(Edges::xy(16.0, 0.0));
                ui.container(Id::new("draft-head"), &head, |ui| {
                    ui.label(Id::new("title"), "Draft", &caption, false);
                    ui.spacer(Sizing::GROW, Sizing::Fixed(0.0));
                    cancel = ui.button(Id::new("cancel"), "Cancel").clicked();
                    save_close = ui.button(Id::new("save-close"), "Save and Close").clicked();
                });
                let body = Style::column().grow();
                ui.container(Id::new("draft-body"), &body, |ui| {
                    if *self.host.phase() != Phase::Ready {
                        ui.label(Id::new("loading"), "Loading draft...", &caption, false);
                        return;
                    }
                    save_close |= save_and_close_pressed(ui, owner);
                    ended = self.host.show_dressed(ui, styles, marks) == Step::Close;
                    if answer_focus == Some(true) && !ended {
                        ui.restore_control(self.host.editor().node(), None);
                    }
                    // after the editor took this frame's keys and text: a
                    // save asked before them would send the text as it was
                    if save_close {
                        self.host.editor_mut().apply(Control::SaveAndClose);
                        ended |= self.host.pump() == Step::Close;
                        // what it says (Saving..., a refusal) shows next frame
                        ui.request_frame();
                    }
                });
            });
        }
        // what the editor asked is carried out now, with the field in reach
        self.serve(field);
        if ended {
            Step::Close
        } else if cancel {
            ui.request_frame();
            self.request_close(field)
        } else {
            Step::Stay
        }
    }
}

impl Desk {
    /// Whether the keyboard was in the draft editor at the end of the last
    /// frame.
    pub fn keyboard_in_draft(&self) -> bool {
        let node = self
            .tabs
            .active_tab()
            .and_then(|tab| tab.data.composer.draft.as_ref())
            .map(|draft| draft.host.editor().node());
        node.is_some() && node == self.focused.at
    }

    /// Whether the keyboard was in the editor of the file on screen at
    /// the end of the last frame.
    pub fn keyboard_in_file(&self) -> bool {
        let node = self
            .file_tabs()
            .shown_tab()
            .map(|tab| tab.host.editor().node());
        node.is_some() && node == self.focused.at
    }

    /// Whether the keyboard was in the feed at the end of the last frame.
    pub fn keyboard_in_feed(&self) -> bool {
        self.focused.feed.is_some() && self.focused.feed == self.focused.at
    }

    /// Whether the keyboard was in the composer's field at the end of the
    /// last frame.
    pub fn keyboard_in_composer(&self) -> bool {
        self.focused.composer.is_some() && self.focused.composer == self.focused.at
    }

    /// Whether the editor on screen asks for a frame.
    pub(crate) fn draft_wants_frame(&self) -> bool {
        self.tabs.iter().any(|tab| {
            self.resource_visible(crate::panes::Resource::Session(tab.serial))
                && tab.data.composer.draft.as_ref().is_some_and(|draft| {
                    draft.seen == self.draft_frames && draft.host.editor().wants_frame()
                })
        })
    }
}

/// What a screenshot shows of a draft editor.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Staged {
    /// The draft as loaded, NORMAL mode.
    Normal,
    /// A line typed in INSERT mode: the editor is dirty.
    Insert,
    /// A save refused because the box changed meanwhile.
    Conflict,
}

impl Desk {
    /// Opens the active session's draft editor on `text` and gives it what
    /// the composer would, without waiting for the next frame: a
    /// screenshot's pose. A conflict is made the real way, by changing the
    /// box and saving, so its words are the adapter's own.
    pub fn stage_draft(&mut self, text: &str, staged: Staged) {
        use ev_edit::doc::Cx;
        if let Some(tab) = self.tabs.active_tab_mut() {
            tab.data.composer.draft = None;
            tab.data.composer.field.set_text(text);
        }
        self.open_draft();
        let Some(tab) = self.tabs.active_tab_mut() else {
            return;
        };
        let composer = &mut tab.data.composer;
        let Some(draft) = composer.draft.as_mut() else {
            return;
        };
        let editor = draft.host.editor_mut();
        if staged != Staged::Normal {
            let cx = Cx::default();
            let key = ev_host::KeyEvent::new(ev_host::KeyState::Down, ev_host::Key::char('o'))
                .with_text("o");
            editor.document_mut().key(&key, &cx);
            let typed = ev_host::TextEvent::Commit("Keep the tests passing.".into());
            editor.document_mut().text_event(&typed, &cx);
        }
        if staged == Staged::Conflict {
            composer.field.insert(" (edited in the box)");
            draft.host.editor_mut().save(false);
            draft.host.pump();
            draft.serve(&mut composer.field);
        }
        self.again = true;
    }
}
