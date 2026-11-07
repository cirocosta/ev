//! The terminal: a shell the reader drives beside their sessions.
//!
//! A terminal is a surface, so it gets a tab in a column and the focus the
//! workbench already tracks. Its process belongs to the viewer, which is why
//! it dies with the tab, and why the header says so: a session on another
//! machine is not where this shell runs.

use std::{collections::HashSet, path::PathBuf};

use ev_gui::{Context, Focusable as _, IntoElement, ParentElement, Styled, div, prelude::*, px};
use ev_view_terminal::Terminal as PaneTerminal;
use ev_view_terminal::Metrics;
use ev_view_terminal::screen::Size;

use super::{Key, Root, workbench::Surface};
use crate::{icons, theme};

/// the size a terminal starts at, before the pane measures itself.
const START: Size = Size { cols: 80, rows: 24 };

impl Root {
    /// Open the column's terminal, or start one beside the focused session.
    pub(super) fn open_terminal(&mut self, cx: &mut Context<Self>) {
        if !self.leave_archive_review(cx) {
            return;
        }
        // a terminal belongs to a session, because its directory and its
        // machine are the session's, and its tab lives in that column.
        let Some(owner) = self
            .workbench
            .focused_session()
            .or(self.selected.as_ref())
            .cloned()
        else {
            self.report(
                "failed",
                "No session open",
                "Open a session first: a terminal starts in its column.",
                cx,
            );
            return;
        };
        if let Some(surface) = self.terminal_of(&owner) {
            self.activate_surface(&surface, cx);
            return;
        }
        self.start_terminal(&owner, cx);
    }

    /// the terminal already open for `owner`, if any.
    fn terminal_of(&self, owner: &Key) -> Option<Surface> {
        let focused = self.workbench.focused.as_ref();
        let mut found = None;
        for column in &self.workbench.columns {
            for tab in &column.tabs {
                if let Surface::Terminal { owner: key, .. } = tab
                    && key == owner
                {
                    let same_column = column.tabs.iter().any(|tab| Some(tab) == focused);
                    if same_column || found.is_none() {
                        found = Some(tab.clone());
                    }
                }
            }
        }
        found
    }

    fn start_terminal(&mut self, owner: &Key, cx: &mut Context<Self>) {
        let id = format!("terminal-{}", ev_view_terminal::ordinal());
        let origin = ev_view_terminal::Origin {
            machine: owner.0.clone(),
            directory: self.terminal_directory(owner),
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
            ("EV_MACHINE".to_owned(), owner.0.clone()),
            ("EV_SESSION".to_owned(), owner.1.clone()),
        ];
        let entity = cx.new(|cx| PaneTerminal::start(cx, origin, START, Metrics::default(), env));
        self.terminals.insert(id.clone(), entity);
        let surface = self.workbench.open_terminal(owner, id);
        self.tab_reveal = Some(surface.clone());
        self.reveal_focused_column();
        self.activate_surface(&surface, cx);
        self.sync_surface_focus(cx);
        cx.notify();
    }

    /// Where a terminal opens: the session's directory when it is on this
    /// machine, and the home directory otherwise.
    fn terminal_directory(&self, owner: &Key) -> PathBuf {
        let listed = self
            .listed(owner)
            .map(|info| PathBuf::from(&info.cwd))
            .filter(|path| path.is_dir());
        listed
            .or_else(|| std::env::var_os("HOME").map(PathBuf::from))
            .unwrap_or_else(|| PathBuf::from("/"))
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
        let focused = matches!(
            self.workbench.focused.as_ref(),
            Some(Surface::Terminal { id: other, .. }) if other == id
        );
        terminal.update(cx, |terminal, _| terminal.watch(focused));
        let detail = terminal.read(cx).origin().detail();
        let exit = terminal.read(cx).exit();
        let failure = terminal.read(cx).failure().cloned();
        let handle = terminal.focus_handle(cx);

        let note = failure.or_else(|| {
            exit.map(|ending| match ending {
                ev_view_terminal::Ending::Code(code) => format!("exited with {code}"),
                ev_view_terminal::Ending::Signal => "exited on a signal".to_owned(),
            })
        });

        let header = terminal_header(detail, note);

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
            .bg(theme::terminal_ground())
            .child(header)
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

/// The line above a terminal: where it runs, and how its shell ended.
fn terminal_header(detail: String, note: Option<String>) -> ev_gui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .h(px(24.))
        .px_3()
        .border_b_1()
        .border_color(theme::border())
        .font_family(theme::MONO)
        .text_size(px(11.))
        .text_color(theme::faint())
        .child(detail)
        .when_some(note, |header, note| {
            header.child(div().text_color(theme::danger()).child(note))
        })
        .child(div().flex_1())
        .child(icons::icon(icons::Icon::X, 11., theme::faint()))
}
