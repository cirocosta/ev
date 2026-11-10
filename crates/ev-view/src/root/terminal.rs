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
                            client.create_terminal(&wire::Create {
                                id: id.clone(),
                                session,
                                size: wire_size(START, (0, 0)),
                            })?
                        } else {
                            client.terminal_info(&id)?
                        };
                        let connection = client.attach_terminal(&id)?;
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
                            Ok(wire::Frame::Ack { .. }) => {}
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
        cx.spawn(async move |root,cx| {
            let close_id=id.clone();
            let result=cx.background_executor().spawn(async move {client.close_terminal(&close_id)}).await;
            let _=root.update(cx,|root,cx|match result {
                Ok(())=>root.finish_terminal_close(&surface,cx),
                Err(error)=>root.report("failed","Terminal close uncertain",format!("{id}: {error}; the tab remains available. Close again to retry this idempotent operation."),cx),
            });
        }).detach();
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
    #[ev_gui::test]
    fn review_disconnected_new_terminal_does_not_leave_a_phantom_tab(cx: &mut TestAppContext) {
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
    fn review_printable_keys_use_native_context_and_composition_commits_once(
        cx: &mut TestAppContext,
    ) {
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
    fn review_ime_partial_utf16_replacement_keeps_surrounding_text(cx: &mut TestAppContext) {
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
    fn review_reconnect_focuses_replacement_but_does_not_steal_navigation(cx: &mut TestAppContext) {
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
