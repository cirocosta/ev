//! Terminal tabs: a shell the server owns, in a tab beside its session.
//!
//! A terminal tab is not a session tab: it has no follow, no feed and no
//! composer, so a frame that shows a session pays nothing for it. The
//! session tabs stay in [`Tabs`](crate::tabs::Tabs); the terminal tabs
//! are listed after them in the strip, and at most one of all of them is
//! on screen: [`TermTabs::shown`], a terminal's serial, or none when a
//! session tab is.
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
//! ([`TermTabs::ids`]).

use std::sync::Arc;

use ev_draw::color::{Paint, Rgba};
use ev_live::terminal::{
    KeyName, Mods, Size, Status, TerminalHandle, TerminalOptions, TerminalSnap,
};
use ev_live::{Hub, SessionKey};
use ev_ui::grid::{GridEvent, GridStyle, GridView};
use ev_ui::{Align, Context, Edges, Id, PaintCx, Sizing, Style, Ui};

use crate::chrome::controls::text_button;
use crate::term_lines::{TermLines, grid_colors};
use crate::theme::{MONO_FAMILY, Styles, slots};

/// The words of a shell that died on a signal.
const SIGNAL: &str = "exited on a signal";

/// The grid's font: 13 points on an 18 point line, as the old viewer
/// set it.
fn style() -> GridStyle {
    GridStyle {
        family: MONO_FAMILY.to_owned(),
        size: 13.0,
        line_height: 18.0 / 13.0,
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

/// The open terminals and which one shows.
#[derive(Default)]
pub struct TermTabs {
    list: Vec<TermTab>,
    serial: u64,
    /// The serial of the tab on screen, if a terminal is.
    pub shown: Option<u64>,
    /// Tabs gone from the strip whose close the server has not answered.
    closing: Vec<TermTab>,
    /// The tab on screen went (closed, or its shell ended) since the
    /// window last asked: [`TermTabs::take_left_shown`].
    left_shown: bool,
}

impl TermTabs {
    /// How many terminal tabs are open.
    pub fn len(&self) -> usize {
        self.list.len()
    }

    /// Whether none is open.
    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// The tabs, left to right.
    pub fn iter(&self) -> impl Iterator<Item = &TermTab> {
        self.list.iter()
    }

    /// The tab with `serial`.
    pub fn get(&self, serial: u64) -> Option<&TermTab> {
        self.list.iter().find(|tab| tab.serial == serial)
    }

    fn get_mut(&mut self, serial: u64) -> Option<&mut TermTab> {
        self.list.iter_mut().find(|tab| tab.serial == serial)
    }

    /// The tab on screen.
    pub fn shown_tab(&self) -> Option<&TermTab> {
        self.get(self.shown?)
    }

    /// The tab on screen, to change.
    pub fn shown_tab_mut(&mut self) -> Option<&mut TermTab> {
        let serial = self.shown?;
        self.get_mut(serial)
    }

    /// Whether the keyboard is in the terminal on screen.
    pub fn grid_focused(&self) -> bool {
        self.shown_tab().is_some_and(|tab| tab.focused)
    }

    /// The terminals of `session` that are open, oldest first.
    pub fn of<'a>(&'a self, session: &'a SessionKey) -> impl Iterator<Item = &'a TermTab> {
        self.list.iter().filter(move |tab| tab.session == *session)
    }

    /// The `(session, id)` of every terminal the workbench keeps: the
    /// open tabs and those whose close the server has not answered.
    pub fn ids(&self) -> impl Iterator<Item = (&SessionKey, &Arc<str>)> {
        self.list
            .iter()
            .chain(&self.closing)
            .map(|tab| (&tab.session, tab.handle.id()))
    }

    /// The index in the list of the tab on screen.
    pub fn shown_index(&self) -> Option<usize> {
        let shown = self.shown?;
        self.list.iter().position(|tab| tab.serial == shown)
    }

    /// How many closes the window asked of the terminals it holds.
    pub fn closes_asked(&self) -> u64 {
        self.list
            .iter()
            .chain(&self.closing)
            .map(|t| t.handle.closes_asked())
            .sum()
    }

    /// Terminals whose close is in flight.
    pub fn closing(&self) -> usize {
        self.closing.len()
    }

    /// Opens a terminal of `session`: a new shell when `id` is `None`,
    /// otherwise the terminal `id` the server already has, which is only
    /// looked at and never replaced. The tab is not shown.
    pub fn open(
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
        self.serial += 1;
        let snap = handle.slot().load();
        let seen = handle.slot().generation();
        let mut tab = TermTab {
            serial: self.serial,
            session: session.clone(),
            handle,
            note: note_of(&snap),
            colors_for: snap.style_revision,
            snap,
            seen,
            view: GridView::from_context(Id::new("grid"), cx, style()),
            told: Told::default(),
            refused: None,
            focus: false,
            focused: false,
        };
        tab.view.set_colors(grid_colors(&tab.snap));
        self.list.push(tab);
        self.serial
    }

    /// Whether the tab that was on screen went since the last call.
    pub fn take_left_shown(&mut self) -> bool {
        std::mem::take(&mut self.left_shown)
    }

    /// Shows the tab `serial` and gives its grid the keyboard.
    pub fn show(&mut self, serial: u64) {
        if let Some(tab) = self.get_mut(serial) {
            tab.focus = true;
            self.shown = Some(serial);
        }
    }

    /// Closes the tab `serial`: it leaves the strip now and the shell
    /// ends in the background. A tab that was not shown stays unshown.
    ///
    /// # Errors
    /// The data plane refused the close (its queue is full or its task is
    /// over): nothing was sent, so the tab stays where it is, says why,
    /// and closing again retries.
    pub fn close(&mut self, serial: u64) -> Result<(), ev_live::terminal::InputRefused> {
        let Some(at) = self.list.iter().position(|tab| tab.serial == serial) else {
            return Ok(());
        };
        // the close is queued before the tab leaves: a refused close must
        // not leave a shell running with no tab and no retry
        if let Err(why) = self.list[at].handle.close() {
            self.list[at].refused =
                Some(format!("could not close the terminal: {why}; try again").into());
            return Err(why);
        }
        self.retire(at);
        Ok(())
    }

    /// Moves the tab at `at` to the closes in flight.
    fn retire(&mut self, at: usize) {
        let tab = self.list.remove(at);
        let serial = tab.serial;
        if self.shown == Some(serial) {
            self.shown = None;
            self.left_shown = true;
        }
        // the answer of the close wakes the window; the data plane stops
        // publishing the output of a terminal while its close is in flight
        tab.handle.slot().watch(true);
        self.closing.push(tab);
    }

    /// Tells every terminal the viewer's appearance.
    pub fn set_dark(&self, dark: bool) {
        for tab in self.list.iter().chain(&self.closing) {
            let _ = tab.handle.set_dark(dark);
        }
    }

    /// Whether a slot the window watches has a snapshot to take: the
    /// shown terminal, or one whose close is in flight.
    pub fn wants_frame(&self) -> bool {
        self.shown_tab()
            .is_some_and(|tab| tab.handle.slot().generation() != tab.seen)
            || self
                .closing
                .iter()
                .any(|tab| tab.handle.slot().generation() != tab.seen)
    }

    /// Watches the slot of the tab on screen and of closing tabs, and no
    /// other: a hidden terminal costs the window nothing.
    pub fn sync_watches(&self) {
        for tab in &self.list {
            // `Slot::watch(true)` wakes the window each time: only a change
            // is told, or an idle shown terminal wakes it every frame
            let want = self.shown == Some(tab.serial);
            if tab.handle.slot().is_watched() != want {
                tab.handle.slot().watch(want);
            }
        }
    }

    /// Takes the snapshots that changed. A shell that ended with a status
    /// leaves the strip; a close the server answered ends the tab or puts
    /// it back.
    pub fn sync(&mut self) -> Changed {
        let mut changed = Changed::default();
        for tab in &mut self.list {
            tab.take();
        }
        // a shell that returned a status (or a close the reader asked for
        // elsewhere) is `Closed`: the tab goes, the release continues
        let ended: Vec<u64> = self
            .list
            .iter()
            .filter(|tab| tab.snap.status == Status::Closed)
            .map(|tab| tab.serial)
            .collect();
        for serial in ended {
            // the data plane is closing it already (the shell returned a
            // status, or the reader closed it): asking again could land
            // after its task's last poll and never be answered
            if let Some(at) = self.list.iter().position(|tab| tab.serial == serial) {
                self.retire(at);
            }
            changed.ids = true;
        }
        let mut at = 0;
        while at < self.closing.len() {
            self.closing[at].take();
            let tab = &self.closing[at];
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
            let mut tab = self.closing.remove(at);
            changed.ids = true;
            if let Status::CloseUncertain(why) = &tab.snap.status {
                changed
                    .uncertain
                    .push((Arc::clone(tab.handle.id()), Arc::clone(why)));
                tab.focus = false;
                tab.handle.slot().watch(false);
                self.list.push(tab);
            }
        }
        changed
    }

    /// The sessions that have terminals, open or closing.
    pub fn sessions(&self) -> impl Iterator<Item = &SessionKey> {
        self.list
            .iter()
            .chain(&self.closing)
            .map(|tab| &tab.session)
    }

    /// Forgets the terminals of the sessions `keep` refuses, without
    /// closing them: the server closed them with their session (archived
    /// or deleted). Returns whether any went.
    pub fn retain_sessions(&mut self, mut keep: impl FnMut(&SessionKey) -> bool) -> bool {
        let before = self.list.len() + self.closing.len();
        self.list.retain(|tab| keep(&tab.session));
        self.closing.retain(|tab| keep(&tab.session));
        if self
            .shown
            .is_some_and(|serial| !self.list.iter().any(|tab| tab.serial == serial))
        {
            self.shown = None;
        }
        self.list.len() + self.closing.len() != before
    }

    /// Releases every terminal: they detach and the shells keep running.
    pub fn detach_all(&mut self) {
        self.shown = None;
        self.list.clear();
        self.closing.clear();
    }

    /// Declares the page of the tab on screen: the grid, then the status
    /// line. Returns what the reader did: `reconnect` was clicked.
    pub fn declare(&mut self, ui: &mut Ui, styles: &Styles) -> Page {
        let mut page = Page::default();
        let Some(tab) = self.shown_tab_mut() else {
            return page;
        };
        // the pane is the server's background, which follows the viewer's
        // appearance
        let ground = grid_colors(&tab.snap).background;
        let column = Style::column()
            .grow()
            .fill(Paint::Literal(Rgba::hex(ground << 8 | 0xff)));
        ui.scope(Id::new("term").with(tab.serial), |ui| {
            ui.container(Id::new("page"), &column, |ui| {
                if std::mem::take(&mut tab.focus) {
                    ui.focus(Id::new("grid"));
                }
                let lines = TermLines(&tab.snap);
                let response = tab.view.declare(ui, &lines);
                tab.focused = response.focused;
                tab.pump(&response);
                page.reconnect = status_line(ui, styles, tab);
            });
        });
        page
    }

    /// Paints the grid of the tab on screen.
    pub fn paint(&mut self, cx: &mut PaintCx) -> bool {
        let Some(tab) = self.shown_tab_mut() else {
            return false;
        };
        let lines = TermLines(&tab.snap);
        tab.view.paint(cx, &lines);
        true
    }

    /// The tab on screen asks to attach again.
    pub fn reconnect(&mut self) {
        if let Some(tab) = self.shown_tab_mut() {
            // the click took the keyboard from the grid: it goes back
            tab.focus = true;
            let _ = tab.handle.reconnect();
        }
    }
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
        let size = (response.cols, response.rows);
        if size.0 > 0 {
            let (cell_width, cell_height) = self.view.metrics().map_or((0, 0), |m| {
                (device(m.cell_w, m.scale), device(m.line_h, m.scale))
            });
            let handle = &self.handle;
            self.told.offer(size, || {
                handle.resize(Size {
                    cols: size.0,
                    rows: size.1,
                    cell_width,
                    cell_height,
                })
            });
        }
    }
}

/// The grid size the data plane last took from a tab. A size counts as
/// told only once it was taken: a refused one is offered again by the
/// next frame, or the shell would keep its old size.
#[derive(Default)]
struct Told(Option<(u16, u16)>);

impl Told {
    /// Offers `size` through `send` unless it was already taken.
    fn offer(
        &mut self,
        size: (u16, u16),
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
fn status_line(ui: &mut Ui, styles: &Styles, tab: &TermTab) -> bool {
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
    ui.container(Id::new("status"), &line, |ui| {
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
    use ev_live::terminal::InputRefused;

    use super::Told;

    /// Offers `size` and says how many times the data plane was asked.
    fn offer(told: &mut Told, size: (u16, u16), answer: Result<(), InputRefused>) -> u32 {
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
        // the first offer is refused (the queue is full)
        assert_eq!(offer(&mut told, (90, 30), Err(InputRefused::Full)), 1);
        // so the next frame offers the same size again; it is taken
        assert_eq!(offer(&mut told, (90, 30), Ok(())), 1);
        // and a taken size is not offered a third time
        assert_eq!(offer(&mut told, (90, 30), Ok(())), 0);
        // a new size is offered
        assert_eq!(offer(&mut told, (91, 30), Ok(())), 1);
    }
}
