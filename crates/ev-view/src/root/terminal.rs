//! The terminal: a shell the reader drives beside their sessions.
//!
//! A terminal is a surface, so it gets a tab in a column and the focus the
//! workbench already tracks. Its shell belongs to the viewer, which is why it
//! dies with the tab, and why the status line says `viewer-local` and names the
//! session's machine beside it: a session on another machine is not where this
//! shell runs.

use std::{collections::HashSet, path::PathBuf};

use ev_gui::{
    App, Context, Focusable as _, IntoElement, ParentElement, Styled, div, prelude::*, px,
};
use ev_view_terminal::{Metrics, Terminal as PaneTerminal, screen::Size};

use super::{Key, Root, workbench::Surface};
use crate::theme;

/// the size a terminal starts at, before the pane measures itself.
const START: Size = Size { cols: 80, rows: 24 };

impl Root {
    /// Show the focused column's terminal, starting one when it has none.
    pub(super) fn open_terminal(&mut self, cx: &mut Context<Self>) {
        if !self.leave_archive_review(cx) {
            return;
        }
        let Some(owner) = self.owner(cx) else {
            return;
        };
        if let Some(surface) = self.terminal_of(&owner, cx) {
            self.activate_surface(&surface, cx);
            return;
        }
        self.start_terminal(&owner, cx);
    }

    /// Another terminal in the same column, whether or not one is open.
    pub(super) fn new_terminal(&mut self, cx: &mut Context<Self>) {
        if !self.leave_archive_review(cx) {
            return;
        }
        if let Some(owner) = self.owner(cx) {
            self.start_terminal(&owner, cx);
        }
    }

    /// The session a terminal belongs to: its directory and its column are
    /// the session's, even though the shell itself runs here.
    fn owner(&mut self, cx: &mut Context<Self>) -> Option<Key> {
        let owner = self
            .workbench
            .focused_session()
            .or(self.selected.as_ref())
            .cloned();
        if owner.is_none() {
            self.report(
                "failed",
                "No session open",
                "Open a session first: a terminal starts in its column.",
                cx,
            );
        }
        owner
    }

    /// a live terminal of `owner` in the focused column.
    fn terminal_of(&self, owner: &Key, cx: &App) -> Option<Surface> {
        let focused = self.workbench.focused.as_ref()?;
        let column = self
            .workbench
            .columns
            .iter()
            .find(|column| column.tabs.iter().any(|tab| tab == focused))?;
        column.tabs.iter().find_map(|tab| match tab {
            // a shell that has exited cannot be typed into, so it is not the
            // one `ctrl-\`` should show.
            Surface::Terminal { owner: key, id } if key == owner => self
                .terminals
                .get(id)
                .filter(|terminal| {
                    let terminal = terminal.read(cx);
                    terminal.exit().is_none() && terminal.failure().is_none()
                })
                .map(|_| tab.clone()),
            _ => None,
        })
    }

    fn start_terminal(&mut self, owner: &Key, cx: &mut Context<Self>) {
        let id = format!("terminal-{}", ev_view_terminal::ordinal());
        let directory = self.terminal_directory(owner);
        let origin = ev_view_terminal::Origin {
            session_machine: owner.0.clone(),
            directory,
        };
        let env = vec![
            ("TERM".to_owned(), "xterm-256color".to_owned()),
            ("COLORTERM".to_owned(), "truecolor".to_owned()),
            ("TERM_PROGRAM".to_owned(), "ev".to_owned()),
            (
                "TERM_PROGRAM_VERSION".to_owned(),
                env!("CARGO_PKG_VERSION").to_owned(),
            ),
            ("EV_TERM".to_owned(), "1".to_owned()),
            ("EV_SESSION".to_owned(), owner.1.clone()),
            // this shell runs on the viewer's machine; the session's machine is
            // context a program may want, never the host it is running on.
            ("EV_SESSION_MACHINE".to_owned(), owner.0.clone()),
        ];
        let entity = cx.new(|cx| PaneTerminal::start(cx, origin, START, Metrics::default(), env));
        let surface = Surface::Terminal {
            owner: owner.clone(),
            id: id.clone(),
        };
        cx.observe(&entity, move |root, terminal, cx| {
            root.terminal_ended(&surface, terminal.read(cx).exit(), cx);
        })
        .detach();
        self.terminals.insert(id.clone(), entity);
        let surface = self.workbench.open_terminal(owner, id);
        self.activate_surface(&surface, cx);
    }

    pub(super) fn terminal_ended(
        &mut self,
        surface: &Surface,
        ending: Option<ev_view_terminal::Ending>,
        cx: &mut Context<Self>,
    ) {
        // EOF can return the last command's status, including 130 after Ctrl-C.
        if matches!(ending, Some(ev_view_terminal::Ending::Code(_))) {
            self.close_surface(surface, cx);
        } else {
            cx.notify();
        }
    }

    /// Where a terminal opens: the session's directory when that session runs
    /// on this machine, and this machine's home directory otherwise.
    fn terminal_directory(&self, owner: &Key) -> PathBuf {
        let here = self
            .local_machine()
            .is_some_and(|machine| machine == owner.0);
        let listed = here
            .then(|| self.listed(owner).map(|info| PathBuf::from(&info.cwd)))
            .flatten()
            .filter(|path| path.is_dir());
        listed
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("/"))
    }

    /// The machine this viewer runs on: the one it reaches over a local socket.
    fn local_machine(&self) -> Option<String> {
        self.clients
            .borrow()
            .iter()
            .find(|(_, client)| matches!(client.endpoint(), ev_client::Endpoint::Socket(_)))
            .map(|(machine, _)| machine.clone())
    }

    /// Forget terminals whose tab is gone, which ends their shells.
    pub(super) fn prune_terminals(&mut self) {
        let live: HashSet<String> = self
            .workbench
            .columns
            .iter()
            .flat_map(|column| column.tabs.iter())
            .filter_map(|surface| match surface {
                Surface::Terminal { id, .. } => Some(id.clone()),
                _ => None,
            })
            .collect();
        // dropping the last handle ends the entity, and with it the shell.
        self.terminals.retain(|id, _| live.contains(id));
    }

    /// the body of a terminal tab.
    pub(super) fn terminal_surface(
        &mut self,
        owner: &Key,
        id: &str,
        cx: &mut Context<Self>,
    ) -> ev_gui::AnyElement {
        let Some(terminal) = self.terminals.get(id).cloned() else {
            return div()
                .p_4()
                .text_color(theme::muted())
                .child(format!("{} has no terminal", owner.1))
                .into_any_element();
        };
        let detail = terminal.read(cx).detail().to_owned();
        let note = terminal.read(cx).failure().cloned().or_else(|| {
            terminal.read(cx).exit().map(|ending| match ending {
                ev_view_terminal::Ending::Code(code) => format!("exited with {code}"),
                ev_view_terminal::Ending::Signal => "exited on a signal".to_owned(),
            })
        });
        let handle = terminal.focus_handle(cx);
        let surface = Surface::Terminal {
            owner: owner.clone(),
            id: id.to_owned(),
        };
        let select = surface.clone();

        div()
            .id(ev_gui::ElementId::Name(
                format!("terminal-pane-{id}").into(),
            ))
            .debug_selector({
                let id = id.to_owned();
                move || format!("terminal-{id}")
            })
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(theme::panel())
            .capture_any_mouse_down(cx.listener(move |root, _, window, cx| {
                root.select_surface(&select, window, cx);
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .overflow_hidden()
                    .font_family(theme::MONO)
                    .text_size(px(13.))
                    .line_height(px(18.))
                    .cursor(ev_gui::CursorStyle::IBeam)
                    .track_focus(&handle)
                    .key_context("Terminal")
                    .on_key_down(cx.listener(
                        move |root, event: &ev_gui::KeyDownEvent, window, cx| {
                            let Some(Surface::Terminal { id, .. }) = root.workbench.focused.clone()
                            else {
                                return;
                            };
                            let Some(terminal) = root.terminals.get(&id).cloned() else {
                                return;
                            };
                            terminal.update(cx, |terminal, cx| terminal.key(&event.keystroke, cx));
                            window.prevent_default();
                            cx.stop_propagation();
                        },
                    ))
                    .on_action(
                        cx.listener(|root, _: &ev_view_terminal::actions::Copy, _, cx| {
                            if let Some(terminal) = root.focused_terminal() {
                                terminal.update(cx, |terminal, cx| {
                                    terminal.copy(cx);
                                });
                            }
                        }),
                    )
                    .on_action(
                        cx.listener(|root, _: &ev_view_terminal::actions::Paste, _, cx| {
                            if let Some(terminal) = root.focused_terminal() {
                                terminal.update(cx, PaneTerminal::paste);
                            }
                        }),
                    )
                    .child(ev_view_terminal::element::TerminalElement {
                        terminal: terminal.clone(),
                    }),
            )
            .child(terminal_status(detail, note))
            .into_any_element()
    }

    /// the terminal of the focused tab, if it is one.
    pub(super) fn focused_terminal(&self) -> Option<ev_gui::Entity<PaneTerminal>> {
        let Some(Surface::Terminal { id, .. }) = self.workbench.focused.as_ref() else {
            return None;
        };
        self.terminals.get(id).cloned()
    }
}

/// The bottom status line: where it runs, and how its shell ended.
fn terminal_status(detail: String, note: Option<String>) -> ev_gui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .h(px(24.))
        .px_3()
        .border_t_1()
        .border_color(theme::border())
        .font_family(theme::MONO)
        .text_size(px(11.))
        .text_color(theme::faint())
        .child(detail)
        .when_some(note, |header, note| {
            header.child(div().text_color(theme::danger()).child(note))
        })
}
