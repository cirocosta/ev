//! Server-owned shells. Entity/window teardown detaches; only explicit tab close terminates.
use ev_protocol::terminal as wire;
use std::{collections::HashSet, path::PathBuf, rc::Rc};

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
            .focused
            .as_ref()
            .map(Surface::owner)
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

    /// Tells every terminal the viewer's appearance; each one that holds its
    /// input passes a change on to the server.
    pub fn follow_appearance(&mut self, cx: &mut Context<Self>) {
        let dark = theme::is_dark();
        for terminal in self.terminals.values() {
            terminal.update(cx, |terminal, cx| terminal.set_dark(dark, cx));
        }
    }

    fn start_terminal(&mut self, owner: &Key, cx: &mut Context<Self>) {
        let id = ev_client::new_input_id();
        if !self.bind_terminal(owner, &id, true, cx) {
            return;
        }
        let surface = self.workbench.open_terminal(owner, id);
        self.activate_surface(&surface, cx);
    }

    /// A shell that returned a status is finished: its tab closes at once
    /// and the server's record of it is released behind it. One that died on
    /// a signal keeps its last grid for the reader.
    pub(super) fn terminal_ended(
        &mut self,
        surface: &Surface,
        ending: Option<ev_view_terminal::Ending>,
        cx: &mut Context<Self>,
    ) {
        // EOF can return the last command's status, including 130 after Ctrl-C.
        if !matches!(ending, Some(ev_view_terminal::Ending::Code(_))) {
            cx.notify();
            return;
        }
        if let Surface::Terminal { owner, id } = surface
            && let Some(client) = self.client_for(&owner.0)
        {
            // the shell is already gone, so nothing waits on this answer; a
            // lost request leaves one exited record until the server restarts.
            let id = id.clone();
            cx.background_executor()
                .spawn(async move {
                    let _ = client.close_terminal(&id);
                })
                .detach();
        }
        self.finish_terminal_close(surface, cx);
    }

    /// Attach persisted identity without ever invoking create as a fallback.
    pub(super) fn bind_restored_terminals(&mut self, cx: &mut Context<Self>) {
        let terminals: Vec<_> = self
            .workbench
            .columns
            .iter()
            .flat_map(|c| &c.tabs)
            .filter_map(|s| match s {
                Surface::Terminal { owner, id } => Some((owner.clone(), id.clone())),
                _ => None,
            })
            .collect();
        for (owner, id) in terminals {
            if !self.terminals.contains_key(&id) && self.client_for(&owner.0).is_some() {
                self.bind_terminal(&owner, &id, false, cx);
            }
        }
    }

    fn bind_terminal(
        &mut self,
        owner: &Key,
        id: &str,
        create: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(client) = self.client_for(&owner.0) else {
            self.report(
                "failed",
                "Terminal unavailable",
                "The session server is not connected; no local shell was started.",
                cx,
            );
            return false;
        };
        let origin = ev_view_terminal::Origin {
            session_machine: owner.0.clone(),
            directory: PathBuf::new(),
        };
        // the shell may ask for its colors before the first state arrives.
        let dark = theme::is_dark();
        let entity = cx.new(|cx| PaneTerminal::remote(cx, origin, START, Metrics::default()));
        let map_id = id.to_owned();
        let id = map_id.clone();
        let session = owner.1.clone();
        let root = cx.weak_entity();
        let surface = Surface::Terminal {
            owner: owner.clone(),
            id: map_id.clone(),
        };
        let task = entity.update(cx, |_, cx| {
            cx.spawn(async move |terminal, cx| {
                let connected = cx
                    .background_executor()
                    .spawn(async move {
                        let info = if create {
                            client.create_terminal(
                                &wire::Create {
                                    id: id.clone(),
                                    session,
                                    size: wire_size(START, (0, 0)),
                                },
                                appearance(dark),
                            )?
                        } else {
                            client.terminal_info(&id)?
                        };
                        let connection = client.attach_terminal(&id, appearance(dark))?;
                        Ok::<_, ev_client::Error>((info, connection))
                    })
                    .await;
                let (info, connection) = match connected {
                    Ok(connected) => connected,
                    Err(error) => {
                        let _ = terminal
                            .update(cx, |terminal, cx| terminal.failed(error.to_string(), cx));
                        return;
                    }
                };
                let _ = terminal.update(cx, |terminal, cx| {
                    terminal.set_directory(PathBuf::from(info.cwd), cx);
                });
                let input = connection.input.clone();
                // the first state is what makes the terminal take input.
                let mut sink: Option<ev_view_terminal::InputSink> = Some(Rc::new(move |intent| {
                    input.send(wire_input(intent)).map_err(|e| e.to_string())
                }));
                while let Ok(frame) = connection.frames.recv().await {
                    let exited = matches!(frame, Ok(wire::Frame::Exit { .. }));
                    if terminal
                        .update(cx, |terminal, cx| match frame {
                            Ok(wire::Frame::State(state)) => {
                                if let Some(sink) = sink.take() {
                                    terminal.set_input(sink);
                                }
                                let title = state.title.clone();
                                terminal.apply_remote(presentation(state), title, cx);
                            }
                            Ok(wire::Frame::Exit { code }) => terminal.ended(code, cx),
                            Ok(wire::Frame::Error(error)) | Err(error) => {
                                terminal.failed(error, cx);
                            }
                        })
                        .is_err()
                    {
                        return;
                    }
                    if exited {
                        let ending = terminal.read_with(cx, |terminal, _| terminal.exit());
                        let _ = root.update(cx, |root, cx| {
                            root.terminal_ended(&surface, ending.ok().flatten(), cx);
                        });
                    }
                }
                // connection lives with this task; dropping the entity cancels it.
            })
        });
        let focused = self.page.is_none() && self.workbench.focused.as_ref().is_some_and(|surface|
            matches!(surface, Surface::Terminal { owner: key, id } if key == owner && id == &map_id));
        entity.update(cx, |terminal, _| {
            terminal.attached_dark(dark);
            terminal.set_task(task);
            if focused {
                terminal.request_focus();
            }
        });
        self.terminals.insert(map_id, entity);
        cx.notify();
        true
    }

    pub(super) fn close_remote_terminal(&mut self, owner: &Key, id: &str, cx: &mut Context<Self>) {
        let Some(client) = self.client_for(&owner.0) else {
            self.report(
                "failed",
                "Terminal close failed",
                format!("Server unavailable; terminal {id} may still be running."),
                cx,
            );
            return;
        };
        let id = id.to_owned();
        let surface = Surface::Terminal {
            owner: owner.clone(),
            id: id.clone(),
        };
        let identity = (owner.clone(), id.clone());
        if !self.closing_terminals.insert(identity.clone()) {
            return;
        }
        // keep its connection alive until deletion settles; failure can restore
        // the same pane without creating another shell or changing focus.
        let terminal = self.terminals.get(&id).cloned();
        // The tab goes first and the request follows. Nothing the reader sees
        // waits on the server's answer, and that answer can take a while: the
        // server joins the shell's owner thread before replying, which runs the
        // kill escalation and waits out a shell that is still writing output.
        self.finish_terminal_close(&surface, cx);
        cx.spawn(async move |root, cx| {
            let close_id = id.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    match client.close_terminal(&close_id) {
                        // deleting a terminal is idempotent, so one retry covers
                        // a dropped connection or a transient server failure
                        Err(error) if error.transient() => client.close_terminal(&close_id),
                        other => other,
                    }
                })
                .await;
            let _ = root.update(cx, |root, cx| {
                // archiving or deleting the owner cancels recovery too.
                if !root.closing_terminals.remove(&identity) {
                    return;
                }
                if let Err(error) = result {
                    root.workbench.ensure(&surface);
                    if let Some(terminal) = terminal {
                        root.terminals.insert(id.clone(), terminal);
                    }
                    root.report(
                        "failed",
                        "Terminal close uncertain",
                        format!("{id}: {error}; the tab was restored in the background. Close it again to retry."),
                        cx,
                    );
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Forget unmounted presentations. This only detaches their connections.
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
        // explicit close has its own HTTP path; entity drop must never close.
        self.terminals.retain(|id, _| live.contains(id));
    }

    /// the body of a terminal tab.
    #[allow(clippy::too_many_lines)] // keep pane focus, input and action wiring together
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
        let note = terminal
            .read(cx)
            .failure()
            .or(terminal.read(cx).input_error())
            .or(terminal.read(cx).internal_error())
            .cloned()
            .or_else(|| {
                terminal.read(cx).exit().map(|ending| match ending {
                    ev_view_terminal::Ending::Code(code) => format!("exited with {code}"),
                    ev_view_terminal::Ending::Signal => "exited on a signal".to_owned(),
                })
            });
        let failed = terminal.read(cx).failure().is_some();
        let reconnect_owner = owner.clone();
        let reconnect_id = id.to_owned();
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
                            if terminal
                                .update(cx, |terminal, cx| terminal.key(&event.keystroke, cx))
                            {
                                window.prevent_default();
                                cx.stop_propagation();
                            }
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
            .child(terminal_status(detail, note).when(failed, |status| {
                status.child(
                    div()
                        .id("terminal-reconnect")
                        .cursor_pointer()
                        .child("Reconnect")
                        .on_click(cx.listener(move |root, _, _, cx| {
                            root.bind_terminal(&reconnect_owner, &reconnect_id, false, cx);
                        })),
                )
            }))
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

fn wire_size(size: Size, cell: (u16, u16)) -> wire::Size {
    wire::Size {
        cols: u16::try_from(size.cols).unwrap_or(wire::MAX_COLS),
        rows: u16::try_from(size.rows).unwrap_or(wire::MAX_LINES),
        cell_width: cell.0.min(512),
        cell_height: cell.1.min(512),
    }
}
fn wire_input(intent: ev_view_terminal::Intent) -> wire::Input {
    match intent {
        ev_view_terminal::Intent::Key {
            name,
            text,
            modifiers,
        } => wire::Input::Key(wire::Key {
            name,
            text,
            modifiers,
        }),
        ev_view_terminal::Intent::Text(t) => wire::Input::Text(t),
        ev_view_terminal::Intent::Paste(t) => wire::Input::Paste(t),
        ev_view_terminal::Intent::Resize(size, cell) => wire::Input::Resize(wire_size(size, cell)),
        ev_view_terminal::Intent::Resync => wire::Input::Resync,
        ev_view_terminal::Intent::Appearance { dark } => wire::Input::Appearance(appearance(dark)),
    }
}
fn appearance(dark: bool) -> wire::Appearance {
    if dark {
        wire::Appearance::Dark
    } else {
        wire::Appearance::Light
    }
}
fn presentation(state: wire::State) -> ev_view_terminal::screen::Update {
    use ev_view_terminal::screen as view;
    view::Update {
        epoch: state.epoch,
        revision: state.revision,
        base: state.base,
        size: Size::new(usize::from(state.size.cols), usize::from(state.size.rows)),
        history_drop: state.history_drop as usize,
        history_add: state.history_add,
        live: state.live,
        rows: state
            .rows
            .into_iter()
            .map(|r| view::RemoteRow {
                id: r.id,
                version: r.version,
                width: usize::from(r.width),
                copy_width: usize::from(r.copy_width),
                continues: r.continues,
                spacer: r.spacer,
                runs: r
                    .runs
                    .into_iter()
                    .map(|r| view::RemoteRun {
                        x: usize::from(r.x),
                        width: usize::from(r.width),
                        text: r.text,
                        glyphs: r
                            .glyphs
                            .into_iter()
                            .map(|g| (g.end as usize, usize::from(g.width)))
                            .collect(),
                        fg: r.fg,
                        bg: r.bg,
                        flags: r.flags,
                    })
                    .collect(),
            })
            .collect(),
        cursor: match state.cursor.shape {
            0 => None,
            shape => Some(view::Cursor {
                line: usize::from(state.cursor.row),
                column: usize::from(state.cursor.col),
                shape: match shape {
                    2 => view::CursorShape::Underline,
                    3 => view::CursorShape::Beam,
                    _ => view::CursorShape::Block,
                },
            }),
        },
        colors: state.colors,
        reverse: state.reverse,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{attention::Seen, root::fixture};
    use ev_gui::TestAppContext;
    /// A real server's terminal through the client into the viewer's own
    /// replica: every state the owner sends must be one the replica accepts,
    /// whatever a login shell and its programs print. Start a scratch server
    /// as CONTRIBUTING describes, create a session in it, then run with
    /// `EV_STATE` set to its state directory and `EV_TERMINAL_LIVE` to the
    /// session id.
    #[test]
    #[ignore = "needs a scratch server: set EV_STATE and EV_TERMINAL_LIVE=<session id>"]
    #[allow(clippy::too_many_lines)] // one terminal's life, in order
    fn live_terminal_states_are_all_accepted_by_the_replica() {
        use ev_view_terminal::screen::Screen;
        use std::time::{Duration, Instant};
        struct Live {
            connection: ev_client::TerminalConnection,
            frames: std::sync::mpsc::Receiver<Result<wire::Frame, String>>,
            screen: Screen,
            states: usize,
            bytes: usize,
            exit: Option<ev_view_terminal::Ending>,
        }
        impl Live {
            fn attach(client: &ev_client::Client, id: &str, size: Size) -> Self {
                let connection = client.attach_terminal(id, wire::Appearance::Dark).unwrap();
                // a plain channel has the timeout the frame channel lacks.
                let (send, frames) = std::sync::mpsc::channel();
                let source = connection.frames.clone();
                std::thread::spawn(move || {
                    while let Ok(frame) = source.recv_blocking() {
                        if send.send(frame).is_err() {
                            break;
                        }
                    }
                });
                Self {
                    connection,
                    frames,
                    screen: Screen::new(size),
                    states: 0,
                    bytes: 0,
                    exit: None,
                }
            }
            fn text(&self) -> String {
                let rows = self.screen.snapshot().rows;
                rows.iter()
                    .map(|row| row.runs.iter().map(|run| run.text.as_str()).collect())
                    .collect::<Vec<String>>()
                    .join("\n")
            }
            fn history(&self) -> usize {
                self.screen.scroll(i32::MAX);
                let rows = self.screen.display_offset();
                self.screen.scroll_to_bottom();
                rows
            }
            /// Applies frames until `done` holds; panics on a rejected state.
            fn until(&mut self, what: &str, mut done: impl FnMut(&Self) -> bool) -> Duration {
                let start = Instant::now();
                while !done(self) {
                    let left = Duration::from_secs(20)
                        .checked_sub(start.elapsed())
                        .unwrap_or_else(|| {
                            panic!("timed out waiting for {what}:\n{}", self.text())
                        });
                    match self.frames.recv_timeout(left) {
                        Ok(Ok(wire::Frame::State(state))) => {
                            self.states += 1;
                            self.bytes += wire::Frame::State(state.clone()).encode().unwrap().len();
                            let revision = (state.base, state.revision);
                            assert!(
                                self.screen.apply(presentation(state)),
                                "the replica rejected state {revision:?} while waiting for {what}"
                            );
                        }
                        Ok(Ok(wire::Frame::Exit { code })) => {
                            self.exit = Some(code.map_or(
                                ev_view_terminal::Ending::Signal,
                                ev_view_terminal::Ending::Code,
                            ));
                        }
                        Ok(Ok(wire::Frame::Error(error)) | Err(error)) => panic!("{what}: {error}"),
                        Err(error) => {
                            panic!("{error} while waiting for {what}:\n{}", self.text())
                        }
                    }
                }
                start.elapsed()
            }
            fn send(&self, text: &str) {
                self.connection
                    .input
                    .send(wire::Input::Text(text.into()))
                    .unwrap();
            }
        }
        let session = std::env::var("EV_TERMINAL_LIVE").expect("EV_TERMINAL_LIVE=<session id>");
        let state = std::env::var("EV_STATE").expect("EV_STATE=<scratch state directory>");
        let client = ev_client::Client::new(
            ev_client::Endpoint::Socket(PathBuf::from(state).join("ev.sock")),
            "terminal-live",
        );
        let id = ev_client::new_input_id();
        let size = Size::new(120, 40);
        let info = client
            .create_terminal(
                &wire::Create {
                    id: id.clone(),
                    session,
                    size: wire_size(size, (8, 18)),
                },
                wire::Appearance::Dark,
            )
            .unwrap();
        let mut live = Live::attach(&client, &id, size);
        live.until("the first screen", |live| live.states > 0);
        live.send("printf 'LIVE-%s\\n' ok\n");
        let echo = live.until("an echo", |live| live.text().contains("LIVE-ok"));
        // more lines than the scrollback holds, far faster than they can be read.
        live.send("seq 1 30000\n");
        let flood = live.until("the end of a flood", |live| {
            live.text().lines().any(|line| line.trim() == "30000")
        });
        let backlog = live.until("the scrollback after a flood", |live| {
            live.history() >= 4000
        });
        let (states, bytes) = (live.states, live.bytes);
        live.send("printf '\\033[?1049hALT-%s' SCREEN; sleep 0.3; printf '\\033[?1049l'; echo BACK-$((1+1))\n");
        live.until("the alternate screen", |live| {
            live.text().contains("ALT-SCREEN")
        });
        assert_eq!(live.history(), 0, "the alternate screen has no scrollback");
        live.until("the main screen again", |live| {
            live.text().contains("BACK-2")
        });
        live.until("the scrollback after the alternate screen", |live| {
            live.history() >= 4000
        });
        let smaller = Size::new(100, 30);
        live.connection
            .input
            .send(wire::Input::Resize(wire_size(smaller, (8, 18))))
            .unwrap();
        live.until("a resize", |live| live.screen.size() == smaller);
        live.send("echo RESIZED-$((2+2))\n");
        live.until("output after a resize", |live| {
            live.text().contains("RESIZED-4")
        });
        live.until("the scrollback after a resize", |live| {
            live.history() >= 4000
        });
        // a second viewer of the same shell starts from nothing.
        drop(live);
        let mut live = Live::attach(&client, &id, smaller);
        let first = live.until("a reattached screen", |live| {
            live.text().contains("RESIZED-4")
        });
        let complete = live.until("a reattached scrollback", |live| live.history() >= 4000);
        live.send("exit\n");
        live.until("the shell's exit", |live| live.exit.is_some());
        assert_eq!(live.exit, Some(ev_view_terminal::Ending::Code(0)));
        client.close_terminal(&id).unwrap();
        assert!(
            client.terminal_info(&id).is_err(),
            "closed terminals are gone"
        );
        println!(
            "terminal-live in {}: echo={echo:?} flood={flood:?} backlog={backlog:?} ({states} states, {bytes} bytes); reattach first={first:?} complete={complete:?}",
            info.cwd
        );
    }
    #[ev_gui::test]
    fn disconnected_new_terminal_does_not_leave_a_phantom_tab(cx: &mut TestAppContext) {
        let root = cx.new(|cx| fixture::root(Seen::new(fixture::at(150)), cx));
        root.update(cx, |root, cx| {
            let owner = ("mac".into(), format!("{:032x}", 5));
            root.selected = Some(owner.clone());
            root.new_terminal(cx);
            assert_eq!(
                root.workbench.columns,
                [] as [super::super::workbench::Column; 0]
            );
            assert!(root.terminals.is_empty());
            root.take_listing(
                Ok(fixture::listing(std::iter::once(fixture::session(5)))),
                cx,
            );
            assert!(
                root.terminals.is_empty(),
                "late client must not reattach a never-created ID"
            );
        });
    }
    #[ev_gui::test]
    fn a_new_terminal_names_the_viewer_appearance_on_create_and_attach(cx: &mut TestAppContext) {
        use std::io::{BufRead as _, Read as _, Write as _};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ev.sock");
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let (heard, requests) = std::sync::mpsc::channel();
        // a server that answers the creation and refuses the upgrade: only
        // what the viewer asks for matters here.
        std::thread::spawn(move || {
            for stream in listener.incoming().take(2) {
                let mut stream = stream.unwrap();
                let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let mut length = 0;
                loop {
                    let mut header = String::new();
                    reader.read_line(&mut header).unwrap();
                    if header.trim().is_empty() {
                        break;
                    }
                    if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:")
                    {
                        length = value.trim().parse().unwrap();
                    }
                }
                reader.read_exact(&mut vec![0; length]).unwrap();
                heard.send(line).unwrap();
                let body = r#"{"id":"x","session":"y","cwd":"/fixture","exited":false}"#;
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        let root = cx.new(|cx| fixture::root(Seen::new(fixture::at(150)), cx));
        root.update(cx, |root, cx| {
            root.clients.borrow_mut().insert(
                "mac".into(),
                ev_client::Client::new(ev_client::Endpoint::Socket(path), "terminal-test"),
            );
            root.selected = Some(("mac".into(), format!("{:032x}", 5)));
            theme::set_dark(false);
            root.new_terminal(cx);
        });
        cx.run_until_parked();
        theme::set_dark(true);
        let timeout = std::time::Duration::from_secs(5);
        let create = requests.recv_timeout(timeout).unwrap();
        let attach = requests.recv_timeout(timeout).unwrap();
        assert!(
            create.starts_with("POST /v1/terminals?appearance=light "),
            "{create}"
        );
        assert!(attach.starts_with("GET /v1/terminals/"), "{attach}");
        assert!(attach.contains("/attach?appearance=light "), "{attach}");
    }
    #[ev_gui::test]
    fn a_theme_change_reaches_the_server_of_a_terminal_it_controls(cx: &mut TestAppContext) {
        let sent = Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = sent.clone();
        let root = cx.new(|cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            let terminal = cx.new(|cx| {
                let mut terminal = PaneTerminal::remote(
                    cx,
                    ev_view_terminal::Origin {
                        session_machine: "fixture".into(),
                        directory: "/fixture".into(),
                    },
                    START,
                    Metrics::default(),
                );
                terminal.attached_dark(true);
                terminal.set_input(Rc::new(move |intent| {
                    sink.borrow_mut().push(wire_input(intent));
                    Ok(())
                }));
                terminal
            });
            root.terminals.insert("f".repeat(32), terminal);
            root
        });
        root.update(cx, |root, cx| {
            theme::set_dark(false);
            root.follow_appearance(cx);
            // the window reports one change more than once.
            root.follow_appearance(cx);
            theme::set_dark(true);
        });
        assert_eq!(
            *sent.borrow(),
            [wire::Input::Appearance(wire::Appearance::Light)]
        );
    }
    #[ev_gui::test]
    fn printable_keys_use_native_context_and_composition_commits_once(cx: &mut TestAppContext) {
        use ev_gui::EntityInputHandler as _;
        let sent = Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = sent.clone();
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing(std::iter::once(fixture::session(5))));
            let owner = ("mac".into(), format!("{:032x}", 5));
            let id = "f".repeat(32);
            let terminal = cx.new(|cx| {
                PaneTerminal::remote(
                    cx,
                    ev_view_terminal::Origin {
                        session_machine: "fixture".into(),
                        directory: "/fixture".into(),
                    },
                    START,
                    Metrics::default(),
                )
            });
            terminal.update(cx, |terminal, _| {
                terminal.set_input(Rc::new(move |intent| {
                    match intent {
                        ev_view_terminal::Intent::Text(text) => {
                            sink.borrow_mut().push(format!("text:{text}"));
                        }
                        ev_view_terminal::Intent::Key { name, .. } if !name.is_empty() => {
                            sink.borrow_mut().push(format!("key:{name}"));
                        }
                        _ => {}
                    }
                    Ok(())
                }));
            });
            root.terminals.insert(id.clone(), terminal);
            let surface = root.workbench.open_terminal(&owner, id);
            root.activate_surface(&surface, cx);
            root
        });
        cx.run_until_parked();
        cx.simulate_input("a");
        assert_eq!(
            *sent.borrow(),
            vec!["text:a"],
            "printable key bypassed native input context or committed twice"
        );
        let terminal = root.read_with(cx, |root, _| root.focused_terminal().unwrap());
        cx.update(|window, cx| {
            terminal.update(cx, |terminal, cx| {
                terminal.replace_and_mark_text_in_range(None, "に", Some(1..1), window, cx);
                assert_eq!(terminal.marked_text_range(window, cx), Some(0..1));
                assert_eq!(
                    terminal
                        .selected_text_range(false, window, cx)
                        .unwrap()
                        .range,
                    1..1
                );
                assert_eq!(
                    terminal
                        .text_for_range(0..1, &mut None, window, cx)
                        .as_deref(),
                    Some("に")
                );
                assert_eq!(
                    *sent.borrow(),
                    vec!["text:a"],
                    "marked preview leaked to PTY"
                );
                terminal.replace_text_in_range(None, "日本👩‍💻", window, cx);
                terminal.unmark_text(window, cx);
                assert!(terminal.marked_text_range(window, cx).is_none());
            });
        });
        assert_eq!(*sent.borrow(), vec!["text:a", "text:日本👩‍💻"]);
        cx.simulate_keystrokes("ctrl-c alt-x up");
        assert_eq!(&sent.borrow()[2..], ["key:c", "key:x", "key:up"]);
    }
    #[ev_gui::test]
    fn ime_partial_utf16_replacement_keeps_surrounding_text(cx: &mut TestAppContext) {
        use ev_gui::EntityInputHandler as _;
        let sent = Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = sent.clone();
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            let owner = ("mac".into(), format!("{:032x}", 5));
            let id = "b".repeat(32);
            let terminal = cx.new(|cx| {
                PaneTerminal::remote(
                    cx,
                    ev_view_terminal::Origin {
                        session_machine: "fixture".into(),
                        directory: "/fixture".into(),
                    },
                    START,
                    Metrics::default(),
                )
            });
            terminal.update(cx, |terminal, _| {
                terminal.set_input(Rc::new(move |intent| {
                    if let ev_view_terminal::Intent::Text(text) = intent {
                        sink.borrow_mut().push(text);
                    }
                    Ok(())
                }));
            });
            root.terminals.insert(id.clone(), terminal);
            let surface = root.workbench.open_terminal(&owner, id);
            root.activate_surface(&surface, cx);
            root
        });
        let terminal = root.read_with(cx, |root, _| root.focused_terminal().unwrap());
        cx.update(|window, cx| {
            terminal.update(cx, |terminal, cx| {
                terminal.replace_and_mark_text_in_range(None, "a😀c", Some(4..4), window, cx);
                terminal.replace_text_in_range(Some(1..3), "界", window, cx);
                assert_eq!(*sent.borrow(), vec!["a界c"]);
                terminal.replace_and_mark_text_in_range(None, "a😀c", Some(4..4), window, cx);
                terminal.replace_and_mark_text_in_range(Some(1..3), "👩‍💻", Some(5..5), window, cx);
                assert_eq!(
                    terminal
                        .selected_text_range(false, window, cx)
                        .unwrap()
                        .range,
                    6..6
                );
                terminal.replace_text_in_range(Some(1..6), "XY", window, cx);
                assert_eq!(*sent.borrow(), vec!["a界c", "aXYc"]);
            });
        });
    }
    #[ev_gui::test]
    fn reconnect_focuses_replacement_but_does_not_steal_navigation(cx: &mut TestAppContext) {
        let (root, cx) = cx.add_window_view(|_, cx| {
            let mut root = fixture::root(Seen::new(fixture::at(150)), cx);
            root.machines = Ok(fixture::listing((5..7).map(fixture::session)));
            let owner = ("mac".into(), format!("{:032x}", 5));
            let id = "a".repeat(32);
            root.bind_terminal(&owner, &id, false, cx);
            let surface = root.workbench.open_terminal(&owner, id);
            root.activate_surface(&surface, cx);
            root
        });
        cx.run_until_parked();
        let sent = Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = sent.clone();
        root.update(cx, |root, cx| {
            let Surface::Terminal { owner, id } = root.workbench.focused.clone().unwrap() else {
                panic!()
            };
            root.bind_terminal(&owner, &id, false, cx);
            root.terminals[&id].update(cx, |terminal, _| {
                terminal.set_task(ev_gui::Task::ready(()));
                terminal.set_input(Rc::new(move |intent| {
                    if let ev_view_terminal::Intent::Text(text) = intent {
                        sink.borrow_mut().push(text);
                    }
                    Ok(())
                }));
            });
        });
        cx.run_until_parked();
        cx.simulate_input("z");
        assert_eq!(*sent.borrow(), vec!["z"], "reconnect required a click");
        root.update(cx, |root, cx| {
            let owner = ("mac".into(), format!("{:032x}", 5));
            let other = ("mac".into(), format!("{:032x}", 6));
            root.select_tab(&other, cx);
            root.bind_terminal(&owner, &"a".repeat(32), false, cx);
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            root.read_with(cx, |root, cx| {
                assert!(
                    !root.terminals[&"a".repeat(32)]
                        .read(cx)
                        .focus()
                        .is_focused(window)
                );
                assert_eq!(
                    root.selected.as_ref(),
                    Some(&("mac".into(), format!("{:032x}", 6)))
                );
            });
        });
    }
}
