//! Native editor lifecycle, retaining the originating server and session.
use super::{Key, SessionView};
use crate::{
    cards,
    file_editor::{FileEditor, FileEditorEvent},
    theme,
};
use ev_client::Client;
use ev_protocol::FileContent;
use gpui::{
    AnyElement, ClipboardItem, Context, Entity, IntoElement, ParentElement, Subscription, Window,
    div, prelude::*,
};

#[derive(Clone)]
pub(super) struct Target {
    machine: String,
    session: String,
    client: Client,
    path: String,
    line: usize,
}

#[derive(Clone, Copy)]
enum Discard {
    Close,
    Reload,
}

#[derive(Default, PartialEq, Eq)]
enum Operation {
    #[default]
    Idle,
    Load,
    Save,
    Claim,
}

#[derive(Default)]
pub(super) struct Files {
    target: Option<Target>,
    pub visible: bool,
    editor: Option<Entity<FileEditor>>,
    version: String,
    generation: u64,
    operation: Operation,
    focus: bool,
    notice: String,
    discard: Option<Discard>,
    subscription: Option<Subscription>,
}

impl SessionView {
    #[cfg(test)]
    pub(crate) fn stage_file_draft(&mut self, cx: &mut Context<Self>) {
        let editor = cx.new(|cx| FileEditor::new("draft".into(), 1, cx));
        editor.update(cx, |editor, cx| editor.saved("original".into(), cx));
        self.files.editor = Some(editor);
    }

    pub fn file_blocks_close(&self, cx: &gpui::App) -> bool {
        self.dirty_file(cx) || self.files.operation == Operation::Save
    }

    pub fn dirty_file(&self, cx: &gpui::App) -> bool {
        self.files
            .editor
            .as_ref()
            .is_some_and(|e| e.read(cx).dirty())
    }

    pub(super) fn open_file(&mut self, key: Key, path: &str, line: usize, cx: &mut Context<Self>) {
        self.files.visible = true;
        if self.files.operation != Operation::Idle || self.dirty_file(cx) {
            self.files.notice =
                "Save or explicitly discard the open draft before opening another file".into();
            cx.notify();
            return;
        }
        let (machine, session, cwd) = match key.call.and_then(|k| self.children.get(&k)) {
            Some(child) => (
                child.machine.clone(),
                child.session.clone(),
                child.transcript.state.session.cwd.clone(),
            ),
            None if key.call.is_none() => (
                self.machine.clone(),
                self.id.clone(),
                self.transcript.state.session.cwd.clone(),
            ),
            None => return,
        };
        let client = if machine == self.machine {
            Some(self.client.clone())
        } else {
            self.clients.borrow().get(&machine).cloned()
        };
        let Some(client) = client else { return };
        let path = crate::changes::relative(path, &cwd);
        self.files.target = Some(Target {
            machine,
            session,
            client,
            path,
            line,
        });
        self.files.editor = None;
        self.files.subscription = None;
        self.files.version.clear();
        self.files.discard = None;
        self.load_file(cx);
    }

    fn load_file(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.files.target.clone() else {
            return;
        };
        self.files.generation += 1;
        let generation = self.files.generation;
        self.files.operation = Operation::Load;
        self.files.notice = "Loading file...".into();
        cx.spawn(async move |this, cx| {
            let line = target.line;
            let result = cx
                .background_executor()
                .spawn(async move { target.client.file(&target.session, &target.path) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.files.generation != generation {
                    return;
                }
                view.files.operation = Operation::Idle;
                match result {
                    Ok(file) => view.loaded_file(file, line, cx),
                    Err(error) => view.files.notice = error.to_string(),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn loaded_file(&mut self, file: FileContent, line: usize, cx: &mut Context<Self>) {
        let editor = cx.new(|cx| FileEditor::new(file.content, line, cx));
        self.files.subscription = Some(cx.subscribe(&editor, |view, _, event, cx| match event {
            FileEditorEvent::Save => view.save_file(cx),
            FileEditorEvent::Changed => {
                view.files.discard = None;
                cx.notify();
            }
        }));
        self.files.editor = Some(editor);
        self.files.version = file.version;
        self.files.notice.clear();
        self.files.focus = true;
    }

    fn claim_file_control(&mut self, cx: &mut Context<Self>) {
        if self.files.operation != Operation::Idle {
            return;
        }
        let Some(target) = self.files.target.clone() else {
            return;
        };
        self.files.operation = Operation::Claim;
        let generation = self.files.generation;
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { target.client.claim(&target.session) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.files.generation != generation {
                    return;
                }
                view.files.operation = Operation::Idle;
                view.files.notice = match result {
                    Ok(()) => "Control claimed. Save when the session is idle.".into(),
                    Err(error) => error.to_string(),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn save_file(&mut self, cx: &mut Context<Self>) {
        if self.files.operation != Operation::Idle {
            return;
        }
        let (Some(target), Some(editor)) = (self.files.target.clone(), self.files.editor.clone())
        else {
            return;
        };
        let snapshot = editor.read(cx).text().to_owned();
        let file = FileContent {
            path: target.path,
            content: snapshot.clone(),
            version: self.files.version.clone(),
        };
        let generation = self.files.generation;
        self.files.operation = Operation::Save;
        self.files.discard = None;
        self.files.notice = "Saving...".into();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { target.client.save_file(&target.session, &file) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.files.generation != generation {
                    return;
                }
                view.files.operation = Operation::Idle;
                match result {
                    Ok(file) => {
                        view.files.version = file.version;
                        editor.update(cx, |editor, cx| editor.saved(snapshot, cx));
                        view.files.notice = "File saved".into();
                        view.fetch_nets(cx);
                    }
                    Err(error) => {
                        view.files.notice = format!(
                            "{}: {error}. Copy Draft before reloading to recover your text.",
                            error.code().unwrap_or("save failed")
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn finish_file(&mut self, action: Discard, explicit: bool, cx: &mut Context<Self>) {
        if self.files.operation != Operation::Idle {
            return;
        }
        if self.dirty_file(cx) && !explicit {
            self.files.discard = Some(action);
            self.files.notice =
                "Unsaved changes. Choose Discard Draft to continue, or keep editing.".into();
        } else {
            self.files.discard = None;
            match action {
                Discard::Close => {
                    self.files = Files {
                        generation: self.files.generation + 1,
                        ..Files::default()
                    };
                }
                Discard::Reload => self.load_file(cx),
            }
        }
        cx.notify();
    }

    /// The file's path, then where it lives, then whether it is saved.
    fn file_title(&self, target: &Target, cx: &Context<Self>) -> gpui::Div {
        // the path leads; the machine follows, and a child session's
        // short id only when the file is not this session's.
        let mut origin = format!("on {}", target.machine);
        if target.session != self.id {
            origin.push_str(" · ");
            origin.push_str(super::short(&target.session));
        }
        if self.dirty_file(cx) {
            origin.push_str(" · unsaved");
        }
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_baseline()
            .gap_2()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .text_sm()
                    .text_color(theme::text())
                    .child(target.path.clone()),
            )
            .child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(theme::faint())
                    .child(origin),
            )
    }

    pub(super) fn file_pane(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.files.visible {
            return None;
        }
        let target = self.files.target.as_ref()?;
        let title = self.file_title(target, cx);
        if self.files.focus {
            if let Some(editor) = &self.files.editor {
                editor.read(cx).focus(window, cx);
            }
            self.files.focus = false;
        }
        let button = |id, label| {
            cards::clickable(id)
                .px_2()
                .py_0p5()
                .rounded_md()
                .text_xs()
                .text_color(theme::muted())
                .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
                .child(label)
        };
        let mut header = div()
            .flex()
            .gap_1()
            .flex_shrink_0()
            .items_center()
            .py_1()
            .child(title);
        header = header.child(button("file-back", "Back to Session").on_click(cx.listener(
            |v, _, window, cx| {
                v.files.visible = false;
                v.focus_box(window, cx);
                cx.notify();
            },
        )));
        if self.files.operation == Operation::Idle {
            header =
                header
                    .child(
                        button("file-claim", "Take Control")
                            .on_click(cx.listener(|v, _, _, cx| v.claim_file_control(cx))),
                    )
                    .child(
                        button("file-save", "Save")
                            .on_click(cx.listener(|v, _, _, cx| v.save_file(cx))),
                    )
                    .child(button("file-reload", "Reload").on_click(
                        cx.listener(|v, _, _, cx| v.finish_file(Discard::Reload, false, cx)),
                    ))
                    .child(button("file-close", "Close").on_click(
                        cx.listener(|v, _, _, cx| v.finish_file(Discard::Close, false, cx)),
                    ));
        }
        header = header.child(button("file-copy", "Copy Draft").on_click(cx.listener(
            |v, _, _, cx| {
                if let Some(editor) = &v.files.editor {
                    cx.write_to_clipboard(ClipboardItem::new_string(
                        editor.read(cx).text().to_owned(),
                    ));
                }
            },
        )));
        if let Some(action) = self.files.discard {
            header = header.child(
                button("file-discard", "Discard Draft")
                    .on_click(cx.listener(move |v, _, _, cx| v.finish_file(action, true, cx))),
            );
        }
        Some(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .px_6()
                .bg(theme::ground())
                .child(header)
                .child(
                    div()
                        .w_full()
                        .pb_1()
                        .text_xs()
                        .text_color(theme::muted())
                        .child(self.files.notice.clone()),
                )
                .children(
                    (self.files.operation != Operation::Load)
                        .then(|| self.files.editor.clone())
                        .flatten()
                        .map(|editor| div().flex_1().min_h_0().overflow_hidden().child(editor)),
                )
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(cx: &mut gpui::TestAppContext) -> Entity<SessionView> {
        cx.new(|cx| {
            let (tx, rx) = async_channel::unbounded();
            std::mem::forget(tx);
            let client = Client::new(
                ev_client::Endpoint::Socket("/nonexistent/editor-test.sock".into()),
                "test",
            );
            let mut view = SessionView::with_feed(
                "machine".into(),
                "session".into(),
                client.clone(),
                crate::subagent::Clients::default(),
                rx,
                cx,
            );
            view.files.target = Some(Target {
                machine: "machine".into(),
                session: "session".into(),
                client,
                path: "a.rs".into(),
                line: 1,
            });
            view.files.visible = true;
            view.loaded_file(
                FileContent {
                    path: "a.rs".into(),
                    content: "draft".into(),
                    version: "v1".into(),
                },
                1,
                cx,
            );
            view.files
                .editor
                .as_ref()
                .unwrap()
                .update(cx, |editor, cx| editor.saved("original".into(), cx));
            view
        })
    }

    fn server(file: &FileContent) -> (Client, std::thread::JoinHandle<String>) {
        use std::io::{BufRead, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let response = serde_json::to_string(file).unwrap();
        let worker = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
            let mut request = String::new();
            let mut length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.strip_prefix("Content-Length: ") {
                    length = value.trim().parse().unwrap();
                }
                request.push_str(&line);
            }
            let mut body = vec![0; length];
            reader.read_exact(&mut body).unwrap();
            request.push_str(&String::from_utf8(body).unwrap());
            write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response.len(),
                response
            )
            .unwrap();
            request
        });
        (client, worker)
    }

    #[test]
    fn asynchronous_open_uses_session_relative_request() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        let file = FileContent {
            path: "/w/a b.rs".into(),
            content: "loaded".into(),
            version: "v2".into(),
        };
        let (client, worker) = server(&file);
        view.update(&mut cx, |v, cx| {
            v.client = client;
            v.transcript.state.session.cwd = "/w".into();
            v.files
                .editor
                .as_ref()
                .unwrap()
                .update(cx, |e, cx| e.saved("draft".into(), cx));
            v.open_file(Key::top(0, 0), "/w/a b.rs", 4, cx);
        });
        cx.run_until_parked();
        assert!(
            worker
                .join()
                .unwrap()
                .starts_with("GET /v1/sessions/session/file?path=a%20b.rs HTTP/1.1")
        );
        view.read_with(&cx, |v, cx| {
            assert_eq!(v.files.version, "v2");
            assert_eq!(v.files.editor.as_ref().unwrap().read(cx).text(), "loaded");
            assert!(!v.dirty_file(cx));
        });
    }

    #[test]
    fn child_file_reference_keeps_remote_machine_and_session_authority() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        let file = FileContent {
            path: "/remote/a.rs".into(),
            content: "remote".into(),
            version: "remote-v".into(),
        };
        let (client, worker) = server(&file);
        view.update(&mut cx, |v, cx| {
            v.clients
                .borrow_mut()
                .insert("remote-machine".into(), client);
            let mut child =
                crate::subagent::Child::new("remote-machine".into(), "child-session".into());
            child.transcript.state.session.cwd = "/remote".into();
            v.children.insert((2, 3), child);
            v.files
                .editor
                .as_ref()
                .unwrap()
                .update(cx, |e, cx| e.saved("draft".into(), cx));
            v.open_file(Key::child((2, 3), 0, 0), "a.rs", 1, cx);
        });
        cx.run_until_parked();
        assert!(
            worker
                .join()
                .unwrap()
                .starts_with("GET /v1/sessions/child-session/file?path=a.rs HTTP/1.1")
        );
        view.read_with(&cx, |v, _| {
            let target = v.files.target.as_ref().unwrap();
            assert_eq!(target.machine, "remote-machine");
            assert_eq!(target.session, "child-session");
            assert_eq!(v.files.version, "remote-v");
        });
    }

    #[test]
    fn saved_snapshot_advances_baseline_without_replacing_concurrent_typing() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        let file = FileContent {
            path: "a.rs".into(),
            content: "draft".into(),
            version: "v2".into(),
        };
        let (client, worker) = server(&file);
        view.update(&mut cx, |v, cx| {
            v.files.target.as_mut().unwrap().client = client;
            v.save_file(cx);
            v.files
                .editor
                .as_ref()
                .unwrap()
                .update(cx, |e, cx| e.replace("original".into(), 1, cx));
            assert!(!v.dirty_file(cx));
            assert!(v.file_blocks_close(cx));
            v.files
                .editor
                .as_ref()
                .unwrap()
                .update(cx, |e, cx| e.replace("later typing".into(), 1, cx));
        });
        cx.run_until_parked();
        let request = worker.join().unwrap();
        assert!(request.starts_with("POST /v1/sessions/session/file HTTP/1.1"));
        assert!(request.contains("\"content\":\"draft\""));
        assert!(request.contains("\"version\":\"v1\""));
        view.update(&mut cx, |v, cx| {
            assert_eq!(v.files.version, "v2");
            assert_eq!(
                v.files.editor.as_ref().unwrap().read(cx).text(),
                "later typing"
            );
            assert!(v.dirty_file(cx));
            v.files
                .editor
                .as_ref()
                .unwrap()
                .update(cx, |e, cx| e.replace("draft".into(), 1, cx));
            assert!(!v.dirty_file(cx));
        });
    }

    #[test]
    fn stale_load_failure_does_not_replace_a_new_target() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        view.update(&mut cx, |v, cx| {
            v.load_file(cx);
            v.files = Files {
                generation: v.files.generation + 1,
                ..Files::default()
            };
        });
        cx.run_until_parked();
        view.read_with(&cx, |v, _| {
            assert!(v.files.target.is_none());
            assert_eq!(v.files.notice, "");
        });
    }

    #[test]
    fn dirty_close_and_replacement_require_explicit_discard() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        view.update(&mut cx, |v, cx| {
            assert!(v.dirty_file(cx));
            v.open_file(Key::top(0, 0), "other.rs", 1, cx);
            assert_eq!(v.files.target.as_ref().unwrap().path, "a.rs");
            v.finish_file(Discard::Close, false, cx);
            assert!(v.files.discard.is_some());
            assert!(v.dirty_file(cx));
            v.finish_file(Discard::Close, true, cx);
            assert!(v.files.editor.is_none());
            assert!(!v.dirty_file(cx));
        });
    }

    #[test]
    fn hidden_draft_still_vetoes_close_and_inflight_reload_cannot_discard_it() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        view.update(&mut cx, |v, cx| {
            v.files.visible = false;
            assert!(v.dirty_file(cx));
            v.files.operation = Operation::Save;
            v.finish_file(Discard::Reload, true, cx);
            v.finish_file(Discard::Close, true, cx);
            assert!(v.dirty_file(cx));
            assert_eq!(v.files.version, "v1");
        });
    }

    #[test]
    fn failed_async_save_retains_draft_and_version() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        view.update(&mut cx, SessionView::save_file);
        cx.run_until_parked();
        view.read_with(&cx, |v, cx| {
            assert!(v.files.operation == Operation::Idle);
            assert!(v.dirty_file(cx));
            assert_eq!(v.files.version, "v1");
            assert!(v.files.notice.contains("save failed"));
            assert_eq!(v.files.editor.as_ref().unwrap().read(cx).text(), "draft");
        });
    }
}
