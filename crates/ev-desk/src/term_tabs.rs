//! Terminal tabs: a shell the server owns, in a tab beside its session.
//!
//! A terminal tab is not a session tab: it has no follow, no feed and no
//! composer, so a frame that shows a session pays nothing for it. The
//! session tabs stay in [`Tabs`](crate::tabs::Tabs); a terminal is a
//! [`View`](crate::views::View) of its session, and at most one view is
//! on screen: [`Views::shown`].
//!
//! Each tab holds the data plane's [`TerminalHandle`], the last snapshot
//! it took from the handle's slot, and a [`GridView`] that draws it. The
//! shell's bytes are parsed on the hub's runtime; the window only takes a
//! snapshot when the slot's generation moved, and a terminal that is not
//! on screen has its slot unwatched, so it wakes nobody.
//!
//! Closing is the one act that needs a live handle after the tab is
//! gone: dropping a handle detaches (the shell keeps running) and
//! cancels a close that is in flight. A closed tab therefore moves to
//! `closing` until the server answered: `Closed` for good, or
//! `CloseUncertain`, which puts the tab back in the strip, not shown,
//! with its terminal id, so closing again retries the same terminal.
//! While a close is in flight the id is still on the saved list
//! ([`Views::term_ids`]).

use std::sync::Arc;

use ev_draw::color::{Paint, Rgba};
use ev_host::{KeyEvent, Modifiers};
use ev_live::terminal::{
    KeyName, Mods, Size, Status, TerminalHandle, TerminalOptions, TerminalSnap,
};
use ev_live::{Hub, SessionKey};
use ev_ui::grid::{GridEvent, GridStyle, GridView};
use ev_ui::{Align, Context, Edges, Id, PaintCx, Sizing, Style, Ui};

use crate::chrome::controls::text_button;
use crate::keys::Keys;
use crate::shortcuts::{Chord, Key as ChordKey, Modifiers as ChordModifiers};
use crate::term_lines::{TermLines, grid_colors};
use crate::theme::{MONO_FAMILY, Styles, Type, role, slots, space};
use crate::views::{Body, View, Views};

/// The words of a shell that died on a signal.
const SIGNAL: &str = "exited on a signal";
const VIEWPORT: Id = Id::new("viewport");
const GRID: Id = Id::new("grid");
const STATUS: Id = Id::new("status");
const SCROLLBACK: Id = Id::new("scrollback");

/// The terminal uses the mono view role, with the grid's intrinsic minimum
/// and device rounding.
fn style(cx: &Context) -> GridStyle {
    let ty = Type::MONO_VIEW;
    let font = cx.shaper.font(MONO_FAMILY, ty.weight, false);
    let metrics = cx.shaper.metrics(font);
    let font_height = (metrics.ascent + metrics.descent) * ty.size;
    GridStyle {
        family: MONO_FAMILY.to_owned(),
        size: ty.size,
        // GridStyle expresses line height relative to the font's metrics.
        line_height: ty.line / font_height.max(1.0),
    }
}

/// One open terminal.
pub struct TermTab {
    /// Names the tab for good, as a session tab's serial does.
    pub serial: u64,
    /// The session the shell belongs to; its server owns the shell.
    pub session: SessionKey,
    handle: TerminalHandle,
    snap: Arc<TerminalSnap>,
    seen: u64,
    view: GridView,
    /// The size in cells the data plane last took from this tab.
    told: Told,
    /// What the status line says besides the detail, built when the
    /// snapshot changes.
    note: Option<Arc<str>>,
    /// Why this tab's last input was refused before it left the viewer.
    refused: Option<Arc<str>>,
    /// The grid takes the keyboard when the tab is next declared.
    focus: bool,
    /// The grid had the keyboard in the last frame.
    focused: bool,
    /// The snapshot's `style_revision` the grid's colors were set for.
    colors_for: u64,
}

impl TermTab {
    pub(crate) fn request_focus(&mut self) {
        self.focus = true;
    }
    /// The title of the strip: the program's, or the directory's name.
    pub fn label(&self) -> &str {
        &self.snap.title
    }

    /// What the status line says besides where the shell runs.
    pub fn note(&self) -> Option<&str> {
        self.refused.as_ref().or(self.note.as_ref()).map(|n| &**n)
    }

    /// The terminal's id on its server.
    pub fn id(&self) -> &Arc<str> {
        self.handle.id()
    }

    /// How many snapshots the data plane has published for the tab, taken
    /// or not: a hidden terminal's output moves it with no wake.
    pub fn published(&self) -> u64 {
        self.handle.slot().generation()
    }

    /// Sends text to the shell, as the grid sends what an input method
    /// commits.
    ///
    /// # Errors
    /// The data plane did not take it.
    pub fn send_text(&self, text: &str) -> Result<(), ev_live::terminal::InputRefused> {
        self.handle.text(text)
    }

    /// Whether the window watches the tab's slot, which is what lets a
    /// publish wake it.
    pub fn watched(&self) -> bool {
        self.handle.slot().is_watched()
    }

    /// The last snapshot taken.
    pub fn snapshot(&self) -> &Arc<TerminalSnap> {
        &self.snap
    }

    /// The grid, for tests that read its counters.
    pub fn view(&self) -> &GridView {
        &self.view
    }

    /// Whether the grid had the keyboard in the last frame.
    pub fn focused(&self) -> bool {
        self.focused
    }

    fn take(&mut self) {
        let generation = self.handle.slot().generation();
        if generation == self.seen {
            return;
        }
        self.seen = generation;
        let next = self.handle.slot().load();
        if next.status != self.snap.status {
            // a refused input is old news once the terminal is in another
            // state: the new state is what the line must say
            self.refused = None;
        }
        self.snap = next;
        if self.colors_for != self.snap.style_revision {
            self.colors_for = self.snap.style_revision;
            self.view.set_colors(grid_colors(&self.snap));
        }
        self.note = note_of(&self.snap);
    }
}

/// What the status line says of a snapshot besides where it runs.
fn note_of(snap: &TerminalSnap) -> Option<Arc<str>> {
    match &snap.status {
        Status::Lost(why) => Some(Arc::clone(why)),
        Status::Exited => Some(SIGNAL.into()),
        Status::CloseUncertain(why) => Some(format!("close uncertain: {why}").into()),
        Status::Connecting | Status::Live | Status::Closed => snap
            .input_error
            .clone()
            .or_else(|| snap.internal_error.clone()),
    }
}

/// What a tab does after a snapshot, for the application to act on.
#[derive(Default)]
pub struct Changed {
    /// Terminals whose close the server answered with a failure: the
    /// tab is back in the strip. The id and the server's words.
    pub uncertain: Vec<(Arc<str>, Arc<str>)>,
    /// A tab ended or came back: the saved list changed.
    pub ids: bool,
}

impl Views {
    /// The `(session, id)` of every terminal the workbench keeps: the
    /// open tabs and those whose close the server has not answered.
    pub fn term_ids(&self) -> impl Iterator<Item = (&SessionKey, &Arc<str>)> {
        self.term_iter()
            .chain(&self.term_closing)
            .map(|tab| (&tab.session, tab.handle.id()))
    }

    /// How many closes the window asked of the terminals it holds.
    pub fn term_closes_asked(&self) -> u64 {
        self.term_iter()
            .chain(&self.term_closing)
            .map(|t| t.handle.closes_asked())
            .sum()
    }

    /// Opens a terminal of `session`: a new shell when `id` is `None`,
    /// otherwise the terminal `id` the server already has, which is only
    /// looked at and never replaced. The view is not shown.
    pub fn open_term(
        &mut self,
        hub: &Hub,
        cx: &Context,
        session: &SessionKey,
        id: Option<&str>,
        dark: bool,
    ) -> u64 {
        let options = TerminalOptions {
            dark,
            ..TerminalOptions::default()
        };
        let handle = match id {
            Some(id) => hub.attach_terminal(session, id, options),
            None => hub.open_terminal(session, options),
        };
        let serial = self.next_serial();
        // one read of the pair, as a feed tab opens (`Slot::load_with_generation`)
        let (snap, seen) = handle.slot().load_with_generation();
        let mut tab = TermTab {
            serial,
            session: session.clone(),
            handle,
            note: note_of(&snap),
            colors_for: snap.style_revision,
            snap,
            seen,
            view: GridView::from_context(GRID, cx, style(cx)),
            told: Told::default(),
            refused: None,
            focus: false,
            focused: false,
        };
        tab.view.set_colors(grid_colors(&tab.snap));
        self.list.push(View {
            serial,
            owner: session.clone(),
            body: Body::Terminal(Box::new(tab)),
        });
        serial
    }

    /// Whether the terminal that was on screen went since the last call.
    pub fn take_left_shown(&mut self) -> bool {
        std::mem::take(&mut self.left_shown)
    }

    /// Shows the terminal `serial` and gives its grid the keyboard.
    pub fn show_term(&mut self, serial: u64) {
        if let Some(tab) = self.term_mut(serial) {
            tab.request_focus();
        }
    }

    /// Closes the terminal `serial`: it leaves the strip now and the
    /// shell ends in the background. A view that was not shown stays
    /// unshown.
    ///
    /// # Errors
    /// The data plane refused the close (its queue is full or its task is
    /// over): nothing was sent, so the tab stays where it is, says why,
    /// and closing again retries.
    pub fn close_term(&mut self, serial: u64) -> Result<(), ev_live::terminal::InputRefused> {
        let Some(at) = self.term_at(serial) else {
            return Ok(());
        };
        // the close is queued before the tab leaves: a refused close must
        // not leave a shell running with no tab and no retry
        let Body::Terminal(tab) = &mut self.list[at].body else {
            return Ok(());
        };
        if let Err(why) = tab.handle.close() {
            tab.refused = Some(format!("could not close the terminal: {why}; try again").into());
            return Err(why);
        }
        self.retire_term(at);
        Ok(())
    }

    /// Where in the list the terminal `serial` is.
    fn term_at(&self, serial: u64) -> Option<usize> {
        self.list
            .iter()
            .position(|view| view.serial == serial && matches!(view.body, Body::Terminal(_)))
    }

    /// Moves the terminal at `at` to the closes in flight.
    fn retire_term(&mut self, at: usize) {
        let View { serial, body, .. } = self.list.remove(at);
        let Body::Terminal(tab) = body else {
            return;
        };
        if self.shown == Some(serial) {
            self.shown = None;
            self.left_shown = true;
        }
        // the answer of the close wakes the window; the data plane stops
        // publishing the output of a terminal while its close is in flight
        tab.handle.slot().watch(true);
        self.term_closing.push(*tab);
    }

    /// Tells every terminal the viewer's appearance.
    pub fn set_term_dark(&self, dark: bool) {
        for tab in self.term_iter().chain(&self.term_closing) {
            let _ = tab.handle.set_dark(dark);
        }
    }

    /// Whether a slot the window watches has a snapshot to take: the
    /// shown terminal, or one whose close is in flight.
    pub fn terms_want_frame(&self) -> bool {
        self.term_iter()
            .any(|tab| tab.watched() && tab.handle.slot().generation() != tab.seen)
            || self
                .term_closing
                .iter()
                .any(|tab| tab.handle.slot().generation() != tab.seen)
    }

    /// Watches the slot of the terminal on screen and of closing ones,
    /// and no other: a hidden terminal costs the window nothing.
    pub fn sync_term_watches(&self, visible: impl Fn(u64) -> bool) {
        for tab in self.term_iter() {
            // `Slot::watch(true)` wakes the window each time: only a change
            // is told, or an idle shown terminal wakes it every frame
            let want = visible(tab.serial);
            if tab.handle.slot().is_watched() != want {
                tab.handle.slot().watch(want);
            }
        }
    }

    /// Takes the snapshots that changed. A shell that ended with a status
    /// leaves the strip; a close the server answered ends the tab or puts
    /// it back.
    pub fn sync_terms(&mut self) -> Changed {
        let mut changed = Changed::default();
        let mut at = 0;
        while let Some(view) = self.list.get_mut(at) {
            if let Body::Terminal(tab) = &mut view.body {
                tab.take();
                if tab.snap.status == Status::Closed {
                    // the data plane is already closing it; asking again
                    // could land after the task's last poll
                    self.retire_term(at);
                    changed.ids = true;
                    // removal advanced the next view to this index
                    continue;
                }
            }
            at += 1;
        }
        let mut at = 0;
        while at < self.term_closing.len() {
            self.term_closing[at].take();
            let tab = &self.term_closing[at];
            // a snapshot from before the task took the close says nothing
            // (a close queued just as the task ended is never taken: an
            // over task settles it)
            let settled = !tab.snap.closing
                && (tab.snap.close_acks >= tab.handle.closes_asked() || tab.handle.is_over())
                && matches!(tab.snap.status, Status::Closed | Status::CloseUncertain(_));
            if !settled {
                at += 1;
                continue;
            }
            let mut tab = self.term_closing.remove(at);
            changed.ids = true;
            if let Status::CloseUncertain(why) = &tab.snap.status {
                changed
                    .uncertain
                    .push((Arc::clone(tab.handle.id()), Arc::clone(why)));
                tab.focus = false;
                tab.handle.slot().watch(false);
                self.list.push(View {
                    serial: tab.serial,
                    owner: tab.session.clone(),
                    body: Body::Terminal(Box::new(tab)),
                });
            }
        }
        changed
    }

    /// The sessions that have terminals, open or closing.
    pub fn term_sessions(&self) -> impl Iterator<Item = &SessionKey> {
        self.term_iter()
            .chain(&self.term_closing)
            .map(|tab| &tab.session)
    }

    /// Forgets the terminals of the sessions `keep` refuses, without
    /// closing them: the server closed them with their session (archived
    /// or deleted). Returns whether any went.
    pub fn retain_term_sessions(&mut self, mut keep: impl FnMut(&SessionKey) -> bool) -> bool {
        let before = self.term_iter().count() + self.term_closing.len();
        self.list
            .retain(|view| !matches!(view.body, Body::Terminal(_)) || keep(&view.owner));
        self.term_closing.retain(|tab| keep(&tab.session));
        if self.shown.is_some_and(|serial| self.get(serial).is_none()) {
            self.shown = None;
        }
        self.term_iter().count() + self.term_closing.len() != before
    }

    /// Releases every terminal: they detach and the shells keep running.
    pub fn detach_terms(&mut self) {
        if self.term_shown() {
            self.shown = None;
        }
        self.list
            .retain(|view| !matches!(view.body, Body::Terminal(_)));
        self.term_closing.clear();
    }

    /// Declares the page of the terminal on screen: the grid, then the
    /// status line. Returns what the reader did: `reconnect` was clicked.
    pub fn declare_term(&mut self, ui: &mut Ui, styles: &Styles, keys: &Keys, serial: u64) -> Page {
        let mut page = Page::default();
        let Some(tab) = self.term_mut(serial) else {
            return page;
        };
        // use the window ground while there is no terminal screen yet;
        // once one arrives, fill the pane with the grid's resolved ground
        let ground = if tab.snap.is_empty() && tab.snap.colors.is_none() {
            Paint::indexed(role::BG)
        } else {
            Paint::Literal(Rgba::hex(tab.view.colors().background << 8 | 0xff))
        };
        let column = Style::column().grow().fill(ground);
        let viewport = Style::column().grow().padding(Edges {
            left: space::S12,
            top: space::S8,
            ..Edges::default()
        });
        let shortcut_available = keys.keymap().holder(&BROWSE_CHORD).is_none();
        let toggle: fn(&KeyEvent) -> bool = if shortcut_available {
            browse_shortcut
        } else {
            |_| false
        };
        ui.scope(Id::new("term").with(tab.serial), |ui| {
            ui.container(Id::new("page"), &column, |ui| {
                let grid = Id::within(ui.scoped(VIEWPORT), GRID);
                let button = Id::within(ui.scoped(STATUS), SCROLLBACK);
                ui.container(VIEWPORT, &viewport, |ui| {
                    if std::mem::take(&mut tab.focus) {
                        ui.focus(GRID);
                    }
                    let lines = TermLines(&tab.snap);
                    let response = tab.view.declare_with_scrollback(ui, &lines, toggle, button);
                    tab.focused = response.focused;
                    tab.pump(&response);
                });
                page.reconnect = status_line(ui, styles, tab, shortcut_available, grid);
            });
        });
        page
    }

    /// Paints the grid of the terminal on screen.
    pub fn paint_term(&mut self, cx: &mut PaintCx, serial: u64) -> bool {
        let Some(tab) = self.term_mut(serial) else {
            return false;
        };
        let lines = TermLines(&tab.snap);
        tab.view.paint(cx, &lines);
        true
    }

    /// The terminal on screen asks to attach again.
    pub fn reconnect_term(&mut self, serial: u64) {
        if let Some(tab) = self.term_mut(serial) {
            // the click took the keyboard from the grid: it goes back
            tab.focus = true;
            let _ = tab.handle.reconnect();
        }
    }
}

const BROWSE_CHORD: Chord = Chord {
    modifiers: ChordModifiers {
        cmd: true,
        shift: true,
        ..ChordModifiers::NONE
    },
    key: ChordKey::Char('y'),
};

fn browse_shortcut(key: &KeyEvent) -> bool {
    key.modifiers == (Modifiers::META | Modifiers::SHIFT)
        && key
            .key
            .base_char()
            .is_some_and(|c| c.eq_ignore_ascii_case(&'y'))
}

impl TermTab {
    /// Sends what the grid took and the size it has now.
    fn pump(&mut self, response: &ev_ui::grid::GridResponse) {
        for event in self.view.take_events() {
            let sent = match event {
                GridEvent::Key {
                    name,
                    text,
                    modifiers,
                } => self.handle.key(KeyName { name, text }, Mods(modifiers)),
                GridEvent::Text(text) => self.handle.text(&text),
                GridEvent::Paste(text) => self.handle.paste(&text),
            };
            self.refused = sent.err().map(|why| why.to_string().into());
        }
        if response.cols > 0 {
            let (cell_width, cell_height) = self.view.metrics().map_or((0, 0), |m| {
                (device(m.cell_w, m.scale), device(m.line_h, m.scale))
            });
            let size = Size {
                cols: response.cols,
                rows: response.rows,
                cell_width,
                cell_height,
            };
            let handle = &self.handle;
            self.told.offer(size, || handle.resize(size));
        }
    }
}

/// The size the data plane last took from a tab, cell pixels included:
/// the same grid on a display of another scale still changes what the
/// shell reports to `CSI 16t`. A size counts as told only once it was
/// taken: a refused one is offered again by the next frame, or the shell
/// would keep its old size.
#[derive(Default)]
struct Told(Option<Size>);

impl Told {
    /// Offers `size` through `send` unless it was already taken.
    fn offer(
        &mut self,
        size: Size,
        send: impl FnOnce() -> Result<(), ev_live::terminal::InputRefused>,
    ) {
        if self.0 != Some(size) && send().is_ok() {
            self.0 = Some(size);
        }
    }
}

/// A length in points as whole device pixels, for the server.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // clamped
fn device(points: f32, scale: f32) -> u16 {
    (points * scale).round().clamp(0.0, 512.0) as u16
}

/// What the reader did on the page.
#[derive(Default)]
pub struct Page {
    pub reconnect: bool,
}

/// The bottom line: where the shell runs, and how it fared. Returns
/// whether Reconnect was clicked.
fn status_line(
    ui: &mut Ui,
    styles: &Styles,
    tab: &TermTab,
    shortcut_available: bool,
    grid: Id,
) -> bool {
    // the old status line: 11 points of faint mono on a 24 point row under
    // a hairline (`terminal_status`)
    let faint = ev_draw::text::TextStyle {
        size: 11.0,
        line_height: 16.0,
        ..styles.mono_dim
    };
    let hairline = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(1.0))
        .fill(ui.theme().border);
    ui.container(Id::new("hairline"), &hairline, |_| {});
    let line = Style::row()
        .size(Sizing::GROW, Sizing::Fixed(24.0))
        .padding(Edges::xy(12.0, 0.0))
        .gap(8.0)
        .align(Align::Start, Align::Center);
    let mut reconnect = false;
    ui.container(STATUS, &line, |ui| {
        let (browse, ink) = if tab.view.browsing_scrollback() {
            ("Scrollback · Esc to return live", styles.mono.paint)
        } else if shortcut_available {
            ("Browse Scrollback ⌘⇧Y", faint.paint)
        } else {
            ("Browse Scrollback", faint.paint)
        };
        text_button(
            ui,
            SCROLLBACK,
            browse,
            &ev_draw::text::TextStyle {
                paint: ink,
                ..faint
            },
            Edges::xy(4.0, 2.0),
            true,
        );
        ui.pointer_focus(SCROLLBACK, grid);
        ui.label_truncated(Id::new("detail"), &tab.snap.detail, &faint);
        let note = tab.refused.as_ref().or(tab.note.as_ref());
        if let Some(note) = note {
            let danger = ev_draw::text::TextStyle {
                paint: ev_draw::color::Paint::indexed(slots::FAILED),
                ..faint
            };
            ui.label_truncated(Id::new("note"), note, &danger);
        }
        if matches!(tab.snap.status, Status::Lost(_)) {
            reconnect = text_button(
                ui,
                Id::new("reconnect"),
                "Reconnect",
                &styles.control,
                Edges::xy(8.0, 2.0),
                true,
            );
        }
    });
    reconnect
}

#[cfg(test)]
mod tests {
    use ev_live::terminal::{InputRefused, Size};

    use super::Told;

    /// Offers `size` and says how many times the data plane was asked.
    fn offer(told: &mut Told, size: Size, answer: Result<(), InputRefused>) -> u32 {
        let mut asked = 0;
        told.offer(size, || {
            asked += 1;
            answer
        });
        asked
    }

    #[test]
    fn a_refused_size_is_offered_again_and_a_taken_one_is_not() {
        let mut told = Told::default();
        let size = |cols, rows, cell_width, cell_height| Size {
            cols,
            rows,
            cell_width,
            cell_height,
        };
        // the first offer is refused (the queue is full)
        assert_eq!(
            offer(&mut told, size(90, 30, 8, 16), Err(InputRefused::Full)),
            1
        );
        // so the next frame offers the same size again; it is taken
        assert_eq!(offer(&mut told, size(90, 30, 8, 16), Ok(())), 1);
        // and a taken size is not offered a third time
        assert_eq!(offer(&mut told, size(90, 30, 8, 16), Ok(())), 0);
        // a new size is offered
        assert_eq!(offer(&mut told, size(91, 30, 8, 16), Ok(())), 1);
        // the same grid with other cell pixels is offered too
        assert_eq!(offer(&mut told, size(91, 30, 16, 32), Ok(())), 1);
        assert_eq!(offer(&mut told, size(91, 30, 16, 32), Ok(())), 0);
    }
}
