//! Native editor lifecycle, retaining the originating server and session.
use super::{Key, SessionView};
use crate::{
    cards,
    file_editor::{FileEditor, FileEditorEvent},
    file_preview::FilePreview,
    icons::{self, Icon},
    theme,
};
use ev_client::Client;
use ev_protocol::FileContent;
use gpui::{
    AnyElement, ClipboardItem, Context, Div, Entity, IntoElement, ParentElement, Stateful,
    Subscription, Window, div, prelude::*,
};

#[derive(Clone)]
pub(super) struct Target {
    pub(super) machine: String,
    pub(super) session: String,
    pub(super) client: Client,
    pub(super) skill: Option<String>,
    path: String,
    line: usize,
}

impl Target {
    /// Whether both name files of the same root: one session's workspace,
    /// or one of its skills.
    pub(super) fn same_root(&self, other: &Target) -> bool {
        self.machine == other.machine && self.session == other.session && self.skill == other.skill
    }

    pub(super) fn refresh_client(&mut self, machine: &str, client: &Client) -> bool {
        if self.machine != machine || self.client.endpoint() == client.endpoint() {
            return false;
        }
        self.client = Client::new(client.endpoint().clone(), self.client.id());
        true
    }

    /// The folder of the skill whose files this names, if any.
    pub(super) fn skill_dir(&self) -> Option<&str> {
        let (dir, _) = self.skill.as_deref()?.rsplit_once('/')?;
        Some(dir)
    }
}

#[cfg(test)]
impl Target {
    pub(super) fn for_explorer_test(view: &SessionView) -> Self {
        Self {
            machine: "remote".into(),
            session: "delegated".into(),
            client: view.client.clone(),
            skill: Some("/skills/test/SKILL.md".into()),
            path: "SKILL.md".into(),
            line: 1,
        }
    }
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

#[derive(Default, PartialEq, Eq)]
enum Access {
    #[default]
    Editable,
    Deleting,
}

#[derive(Clone, Copy, Default)]
enum Mode {
    #[default]
    Edit,
    Preview,
}

#[derive(Clone)]
enum OpenFrom {
    Workspace,
    Change,
    Reference,
    Skill(String),
}

#[derive(Default)]
enum ReturnTo {
    #[default]
    Conversation,
    Changes,
}

#[derive(Default)]
pub(super) struct Files {
    target: Option<Target>,
    pending: Option<Target>,
    pending_mode: Mode,
    return_to: ReturnTo,
    pub visible: bool,
    preview: bool,
    rendered: Option<Entity<FilePreview>>,
    editor: Option<Entity<FileEditor>>,
    version: String,
    generation: u64,
    operation: Operation,
    access: Access,
    focus: bool,
    notice: String,
    discard: Option<Discard>,
    subscription: Option<Subscription>,
}

impl SessionView {
    pub(super) fn refresh_file_client(
        &mut self,
        machine: &str,
        client: &Client,
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        for target in self
            .files
            .target
            .iter_mut()
            .chain(self.files.pending.iter_mut())
        {
            changed |= target.refresh_client(machine, client);
        }
        if !changed {
            return;
        }
        // a response from the previous endpoint must not settle this draft.
        self.files.generation += 1;
        self.files.notice = match self.files.operation {
            Operation::Save => "Connection changed during save; it may have completed. Kept the draft; verify the remote file before saving again.".into(),
            Operation::Load => "Connection changed while loading. Kept the draft; reload to retry.".into(),
            Operation::Claim => "Connection changed while claiming control; check control before saving.".into(),
            Operation::Idle => String::new(),
        };
        self.files.operation = Operation::Idle;
        self.files.rendered = None;
        self.prepare_preview(cx);
        cx.notify();
    }

    fn sync_skill_explorer(&mut self, cx: &mut Context<Self>) {
        let target = self.files.target.clone().filter(|t| t.skill.is_some());
        if target.is_some() {
            self.exploring.files = true;
            if !crate::layout::Panes::of(cx).inspector_open {
                crate::layout::Panes::toggle(cx);
            }
        }
        self.set_explorer_origin(target.clone(), cx);
        if let Some(target) = target {
            self.reveal_explorer_file(&target.path, cx);
        }
    }

    pub(super) fn active_file_path(&self) -> Option<&str> {
        self.files
            .target
            .as_ref()
            .filter(|target| self.explorer_matches(target))
            .map(|target| target.path.as_str())
    }

    #[cfg(test)]
    pub(crate) fn stage_file_draft(&mut self, cx: &mut Context<Self>) {
        let editor = cx.new(|cx| FileEditor::new("draft".into(), 1, cx));
        editor.update(cx, |editor, cx| editor.saved("original".into(), cx));
        self.files.editor = Some(editor);
    }

    pub fn file_blocks_close(&self, cx: &gpui::App) -> bool {
        self.dirty_file(cx) || self.dirty_draft(cx) || self.files.operation == Operation::Save
    }

    pub(crate) fn file_save_pending(&self) -> bool {
        self.files.operation == Operation::Save
    }

    pub(crate) fn set_file_deleting(&mut self, deleting: bool, cx: &mut Context<Self>) {
        self.files.access = if deleting {
            Access::Deleting
        } else {
            Access::Editable
        };
        self.files.focus = false;
        self.editor
            .update(cx, |editor, cx| editor.set_enabled(!deleting, cx));
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn stage_file_save(&mut self) {
        self.files.operation = Operation::Save;
    }

    pub fn dirty_file(&self, cx: &gpui::App) -> bool {
        self.files
            .editor
            .as_ref()
            .is_some_and(|e| e.read(cx).dirty())
    }

    /// Opens a file of the workspace by its relative path, as Cmd-P does.
    pub fn open_workspace_file(&mut self, path: &str, cx: &mut Context<Self>) {
        self.open_file(Key::top(0, 0), path, 1, cx);
    }

    /// The client of the session's server.
    pub fn client(&self) -> ev_client::Client {
        self.client.clone()
    }

    pub(crate) fn open_file(&mut self, key: Key, path: &str, line: usize, cx: &mut Context<Self>) {
        self.open_file_from(key, path, line, &OpenFrom::Workspace, cx);
    }

    pub(crate) fn open_read_file(
        &mut self,
        key: Key,
        path: &str,
        line: usize,
        cx: &mut Context<Self>,
    ) {
        self.open_file_from(key, path, line, &OpenFrom::Change, cx);
    }

    pub(crate) fn open_changed_file(
        &mut self,
        key: Key,
        path: &str,
        line: usize,
        cx: &mut Context<Self>,
    ) {
        self.open_file_from(key, path, line, &OpenFrom::Change, cx);
    }

    pub(super) fn open_file_link(
        &mut self,
        key: Key,
        path: &str,
        line: usize,
        cx: &mut Context<Self>,
    ) {
        self.open_file_from(key, path, line, &OpenFrom::Reference, cx);
    }

    pub(crate) fn open_skill_file(
        &mut self,
        key: Key,
        location: &str,
        resource: &str,
        cx: &mut Context<Self>,
    ) {
        let path = if resource.is_empty() {
            location.rsplit('/').next().unwrap_or("SKILL.md")
        } else {
            resource
        };
        self.open_file_from(key, path, 1, &OpenFrom::Skill(location.to_owned()), cx);
    }

    fn open_file_from(
        &mut self,
        key: Key,
        path: &str,
        line: usize,
        from: &OpenFrom,
        cx: &mut Context<Self>,
    ) {
        let skill = match from {
            OpenFrom::Skill(location) => Some(location.clone()),
            _ => None,
        };
        let preview = matches!(from, OpenFrom::Reference) && markdown_file(path);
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
        let path = if skill.is_some() {
            path.to_owned()
        } else {
            crate::changes::relative(path, &cwd)
        };
        self.open_target(
            Target {
                machine,
                session,
                client,
                skill,
                path,
                line,
            },
            from,
            preview,
            cx,
        );
    }

    pub(super) fn open_explorer_file(
        &mut self,
        mut target: Target,
        path: String,
        cx: &mut Context<Self>,
    ) {
        target.path = path;
        target.line = 1;
        self.open_target(target, &OpenFrom::Workspace, false, cx);
    }

    fn open_target(
        &mut self,
        target: Target,
        from: &OpenFrom,
        preview: bool,
        cx: &mut Context<Self>,
    ) {
        if self.files.access == Access::Deleting {
            return;
        }
        self.enter_file();
        if self
            .files
            .target
            .as_ref()
            .is_some_and(|t| t.same_root(&target) && t.path == target.path)
            && self.files.operation == Operation::Idle
            && self.files.editor.is_some()
        {
            let line = target.line;
            if matches!(from, OpenFrom::Reference | OpenFrom::Change) {
                self.files.target.as_mut().unwrap().line = line;
                self.files
                    .editor
                    .as_ref()
                    .unwrap()
                    .update(cx, |editor, cx| {
                        editor.navigate(line, cx);
                    });
            }
            self.sync_skill_explorer(cx);
            self.files.notice.clear();
            self.set_file_preview(preview, cx);
            return;
        }
        if self.files.operation != Operation::Idle || self.dirty_file(cx) {
            self.files.notice =
                "Save or explicitly discard the open draft before opening another file".into();
            cx.notify();
            return;
        }
        self.files.pending = Some(target);
        self.files.pending_mode = if preview { Mode::Preview } else { Mode::Edit };
        self.files.discard = None;
        self.load_file(cx);
    }

    fn load_file(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self
            .files
            .pending
            .clone()
            .or_else(|| self.files.target.clone())
        else {
            return;
        };
        self.files.generation += 1;
        let generation = self.files.generation;
        let original = self
            .files
            .editor
            .as_ref()
            .map(|e| e.read(cx).text().to_owned());
        self.files.operation = Operation::Load;
        self.files.notice = "Loading file...".into();
        cx.spawn(async move |this, cx| {
            let line = target.line;
            let path = target.path.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    match &target.skill {
                        Some(skill) => {
                            target
                                .client
                                .skill_file(&target.session, skill, &target.path)
                        }
                        None => target.client.file(&target.session, &target.path),
                    }
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.files.generation != generation {
                    return;
                }
                view.files.operation = Operation::Idle;
                let current = view.files.editor.as_ref().map(|e| e.read(cx).text());
                if result.is_ok() && current != original.as_deref() {
                    view.files.pending = None;
                    view.files.notice =
                        "The draft changed while opening a file; kept the current draft.".into();
                    cx.notify();
                    return;
                }
                match result {
                    Ok(file) => {
                        if let Some(target) = view.files.pending.take() {
                            view.files.target = Some(target);
                            view.files.preview = matches!(view.files.pending_mode, Mode::Preview);
                        }
                        view.loaded_file(file, line, cx);
                        view.sync_skill_explorer(cx);
                    }
                    Err(error) => {
                        if view.files.editor.is_none() {
                            view.files.preview = matches!(view.files.pending_mode, Mode::Preview);
                            view.files.target = view
                                .files
                                .pending
                                .take()
                                .or_else(|| view.files.target.take());
                        } else {
                            view.files.pending = None;
                        }
                        view.files.notice = format!(
                            "Could not open {path}: {error}. Reload to retry the displayed file."
                        );
                        if view.transcript.state.planning.as_ref().is_some_and(|p| p.path == path) {
                            view.files.notice.push_str(" If the draft does not exist yet, return to chat and send a prompt in Plan mode to create it.");
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn loaded_file(&mut self, file: FileContent, line: usize, cx: &mut Context<Self>) {
        let path = self
            .files
            .target
            .as_ref()
            .map_or("", |target| target.path.as_str());
        let editor = cx.new(|cx| {
            let mut editor = FileEditor::new(file.content, line, cx);
            editor.set_path(path, cx);
            editor
        });
        self.files.subscription = Some(cx.subscribe(&editor, |view, _, event, cx| match event {
            FileEditorEvent::Save => view.save_file(cx),
            FileEditorEvent::Quit | FileEditorEvent::SaveAndQuit | FileEditorEvent::ForceQuit => {
                view.files.notice = "Vim quit commands are only supported in the draft editor. Use the file controls to save or close.".into();
                cx.notify();
            }
            FileEditorEvent::Changed => {
                view.files.discard = None;
                view.files.rendered = None;
                // the file's header is the session view's own: draw it
                // again through the bar, and reuse the other panes.
                let bar = view.panes.bar_id();
                let app: &mut gpui::App = cx;
                app.notify(bar);
            }
        }));
        self.files.editor = Some(editor);
        self.files.rendered = None;
        self.prepare_preview(cx);
        self.files.version = file.version;
        self.files.notice.clear();
        self.files.focus = true;
    }

    fn prepare_preview(&mut self, cx: &mut Context<Self>) {
        if self.files.preview
            && self.files.rendered.is_none()
            && let Some(editor) = &self.files.editor
        {
            let text = editor.read(cx).text().to_owned();
            let origin = self
                .files
                .target
                .as_ref()
                .map(|target| crate::file_preview::Origin {
                    client: target.client.clone(),
                    session: target.session.clone(),
                    skill: target.skill.clone(),
                    path: target.path.clone(),
                });
            self.files.rendered = Some(cx.new(|cx| FilePreview::with_origin(text, origin, cx)));
        }
    }

    fn set_file_preview(&mut self, preview: bool, cx: &mut Context<Self>) {
        self.files.preview = preview
            && self
                .files
                .target
                .as_ref()
                .is_some_and(|t| markdown_file(&t.path));
        if !self.files.preview {
            self.files.rendered = None;
        }
        self.prepare_preview(cx);
        self.files.focus = true;
        cx.notify();
    }

    pub(super) fn show_conversation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.files.visible = false;
        self.changing.open = false;
        self.focus_box(window, cx);
        cx.notify();
    }

    fn enter_file(&mut self) {
        if !self.files.visible {
            self.files.return_to = if self.changing.open {
                ReturnTo::Changes
            } else {
                ReturnTo::Conversation
            };
        }
        self.files.visible = true;
        self.changing.open = false;
    }

    pub(super) fn resume_file(&mut self, cx: &mut Context<Self>) {
        if self.has_file() {
            self.enter_file();
            self.files.focus = true;
            cx.notify();
        }
    }

    fn focus_after_file(&self, window: &mut Window, cx: &gpui::App) {
        if !self.files.visible {
            if self.changing.open {
                self.changing.focus.focus(window);
            } else {
                self.focus_box(window, cx);
            }
        }
    }

    pub(super) fn has_file(&self) -> bool {
        self.files.target.is_some() || self.files.pending.is_some()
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
        if self.files.access == Access::Deleting || self.files.operation != Operation::Idle {
            return;
        }
        let (Some(target), Some(editor)) = (self.files.target.clone(), self.files.editor.clone())
        else {
            return;
        };
        let snapshot = editor.read(cx).text().to_owned();
        let file = FileContent {
            path: target.path.clone(),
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
                .spawn(async move {
                    match &target.skill {
                        Some(skill) => target.client.save_skill_file(&target.session, skill, &file),
                        None => target.client.save_file(&target.session, &file),
                    }
                })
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
                        view.refresh_visible_explorer(cx);
                    }
                    Err(error) => {
                        view.files.notice = format!(
                            "{}: {error}. Copy the draft before reloading to recover your text.",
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
        if self.files.access == Access::Deleting || self.files.operation != Operation::Idle {
            return;
        }
        if self.dirty_file(cx) && !explicit {
            self.files.discard = Some(action);
            self.files.notice =
                "Unsaved changes. Choose Discard draft to continue, or keep editing.".into();
        } else {
            self.files.discard = None;
            match action {
                Discard::Close => {
                    self.changing.open = matches!(self.files.return_to, ReturnTo::Changes);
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

    fn file_title(&self, target: &Target, cx: &Context<Self>) -> gpui::Div {
        let mut origin = format!("on {}", target.machine);
        if target.session != self.id {
            origin.push_str(" / ");
            origin.push_str(super::short(&target.session));
        }
        let path = match target.skill_dir() {
            Some(dir) => format!("{dir}/{}", target.path),
            None => target.path.clone(),
        };
        let cwd = if target.machine == self.machine && target.session == self.id {
            self.transcript.state.session.cwd.as_str()
        } else {
            self.children
                .values()
                .find(|child| child.machine == target.machine && child.session == target.session)
                .map_or("", |child| child.transcript.state.session.cwd.as_str())
        };
        let path = crate::inspector::workspace_path(&path, cwd);
        let location = format!("{path}\n{origin}");
        // the name leads; its directory, unless the root, follows the origin.
        let (directory, name) = path.rsplit_once('/').unwrap_or(("", &path));
        if !matches!(directory, "" | ".") {
            origin.push_str(" / ");
            origin.push_str(directory);
        }
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_0p5()
            .child(
                // a row gives truncated text a definite available width.
                div()
                    .flex()
                    .items_center()
                    .min_w_0()
                    .gap_2()
                    .child(
                        div()
                            .debug_selector(|| "file-name".into())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme::text())
                            .child(name.to_owned()),
                    )
                    .when(self.dirty_file(cx), |row| {
                        row.child(
                            div()
                                .debug_selector(|| "file-modified".into())
                                .flex_none()
                                .text_xs()
                                .text_color(theme::accent())
                                .child("Modified"),
                        )
                    }),
            )
            .child(
                div().flex().min_w_0().child(
                    div()
                        .id("file-location")
                        .debug_selector(|| "file-location".into())
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_xs()
                        .text_color(theme::muted())
                        .tooltip(move |_, cx| {
                            cx.new(|_| super::exploring::Hint(location.clone())).into()
                        })
                        .child(origin),
                ),
            )
    }

    fn file_actions(&self, cx: &mut Context<Self>) -> gpui::Div {
        let idle = self.files.operation == Operation::Idle;
        let markdown = self
            .files
            .target
            .as_ref()
            .is_some_and(|t| markdown_file(&t.path));
        let mut actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_1()
            .px_3()
            .pb_2()
            .child(
                file_button("file-back", "Conversation", false)
                    .on_click(cx.listener(|v, _, window, cx| v.show_conversation(window, cx))),
            );
        if markdown && self.files.editor.is_some() {
            actions = actions.child(
                div()
                    .flex()
                    .items_center()
                    .rounded_md()
                    .bg(theme::panel())
                    .p_0p5()
                    .child(
                        file_button("file-edit", "Edit", !self.files.preview)
                            .on_click(cx.listener(|v, _, _, cx| v.set_file_preview(false, cx))),
                    )
                    .child(
                        file_button("file-preview", "Preview", self.files.preview)
                            .on_click(cx.listener(|v, _, _, cx| v.set_file_preview(true, cx))),
                    ),
            );
        }
        actions = actions.child(div().flex_1());
        if idle {
            if self.files.editor.is_some() {
                actions = actions.child(
                    file_button("file-save", "Save", self.dirty_file(cx))
                        .on_click(cx.listener(|v, _, _, cx| v.save_file(cx))),
                );
            }
            actions = actions
                .child(
                    file_icon("file-claim", Icon::ShieldCheck, "Take control to save")
                        .on_click(cx.listener(|v, _, _, cx| v.claim_file_control(cx))),
                )
                .child(
                    file_icon("file-reload", Icon::RotateCw, "Reload from disk").on_click(
                        cx.listener(|v, _, _, cx| v.finish_file(Discard::Reload, false, cx)),
                    ),
                );
        }
        if self.files.editor.is_some() {
            actions = actions.child(file_icon("file-copy", Icon::Copy, "Copy draft").on_click(
                cx.listener(|v, _, _, cx| {
                    if let Some(editor) = &v.files.editor {
                        cx.write_to_clipboard(ClipboardItem::new_string(
                            editor.read(cx).text().to_owned(),
                        ));
                    }
                }),
            ));
        }
        actions
    }

    fn file_feedback(&self, cx: &mut Context<Self>) -> gpui::Div {
        let mut feedback = div().flex().flex_col().gap_1().flex_none().px_4();
        if !self.files.notice.is_empty() {
            feedback = feedback.child(
                div()
                    .pb_2()
                    .text_xs()
                    .text_color(theme::muted())
                    .child(self.files.notice.clone()),
            );
        }
        if let Some(action) = self.files.discard {
            feedback =
                feedback.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .pb_2()
                        .child(file_button("file-keep", "Keep editing", false).on_click(
                            cx.listener(|v, _, _, cx| {
                                v.files.discard = None;
                                v.files.notice.clear();
                                v.files.focus = true;
                                cx.notify();
                            }),
                        ))
                        .child(
                            file_button("file-discard", "Discard draft", false)
                                .text_color(theme::danger())
                                .on_click(cx.listener(move |v, _, window, cx| {
                                    v.finish_file(action, true, cx);
                                    v.focus_after_file(window, cx);
                                })),
                        ),
                );
        }
        feedback
    }

    pub(super) fn file_pane(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.files.visible {
            return None;
        }
        // detach the editor from input without discarding its text.
        if self.files.access == Access::Deleting {
            return Some(
                div()
                    .flex_1()
                    .p_4()
                    .text_color(theme::muted())
                    .child("Deleting session; file draft is kept until deletion succeeds.")
                    .into_any_element(),
            );
        }
        let target = self.files.pending.as_ref().or(self.files.target.as_ref())?;
        let title = self.file_title(target, cx);
        self.focus_file(window, cx);
        let header = div()
            .flex()
            .flex_none()
            .items_center()
            .gap_2()
            .px_4()
            .py_2()
            .child(icons::icon(Icon::FileText, 15., theme::muted()))
            .child(title)
            .child(
                file_icon("file-close", Icon::X, "Close file").on_click(cx.listener(
                    |v, _, window, cx| {
                        v.finish_file(Discard::Close, false, cx);
                        v.focus_after_file(window, cx);
                    },
                )),
            );
        let actions = self.file_actions(cx);
        let feedback = self.file_feedback(cx);
        let content = if self.files.operation == Operation::Load {
            div()
                .flex_1()
                .px_4()
                .text_sm()
                .text_color(theme::faint())
                .child("Loading file...")
                .into_any_element()
        } else if self.files.preview {
            div()
                .flex_1()
                .min_h_0()
                .px_4()
                .children(self.files.rendered.clone())
                .into_any_element()
        } else {
            div()
                .flex_1()
                .min_h_0()
                .overflow_hidden()
                .children(self.files.editor.clone())
                .into_any_element()
        };
        Some(
            div()
                .id("file-pane")
                .debug_selector(|| "file-pane".into())
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .bg(theme::ground())
                .child(header)
                .child(actions)
                .child(feedback)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .border_t_1()
                        .border_color(theme::border())
                        .pt_2()
                        .child(content),
                )
                .into_any_element(),
        )
    }

    fn focus_file(&mut self, window: &mut Window, cx: &Context<Self>) {
        if !self.files.focus {
            return;
        }
        self.focus_open_file(window, cx);
        self.files.focus = false;
    }

    pub(super) fn focus_open_file(&self, window: &mut Window, cx: &gpui::App) {
        if self.files.preview {
            if let Some(preview) = &self.files.rendered {
                preview.read(cx).focus(window, cx);
            }
        } else if let Some(editor) = &self.files.editor {
            editor.read(cx).focus(window, cx);
        }
    }
}

fn markdown_file(path: &str) -> bool {
    path.rsplit('.').next().is_some_and(|extension| {
        extension.eq_ignore_ascii_case("md") || extension.eq_ignore_ascii_case("markdown")
    })
}

fn file_button(id: &'static str, label: &'static str, active: bool) -> Stateful<Div> {
    cards::clickable(id)
        .px_2()
        .py_1()
        .rounded_md()
        .text_xs()
        .debug_selector(move || id.into())
        .text_color(if active {
            theme::text()
        } else {
            theme::muted()
        })
        .when(active, |b| b.bg(theme::hover()))
        .hover(|b| b.bg(theme::hover()).text_color(theme::text()))
        .child(label)
}

fn file_icon(id: &'static str, icon: Icon, label: &'static str) -> Stateful<Div> {
    cards::icon_button(id, icon, theme::muted())
        .debug_selector(move || id.into())
        .tooltip(move |_, cx| cx.new(|_| cards::Tip(label)).into())
}

#[cfg(feature = "perf")]
impl SessionView {
    /// Shows `content` as the file at `path`, as if the server sent it.
    pub(super) fn show_file(&mut self, path: &str, content: String, cx: &mut Context<Self>) {
        self.files.target = Some(Target {
            machine: self.machine.clone(),
            session: self.id.clone(),
            client: self.client.clone(),
            skill: None,
            path: path.into(),
            line: 1,
        });
        self.files.visible = true;
        self.loaded_file(
            FileContent {
                path: path.into(),
                content,
                version: "v1".into(),
            },
            1,
            cx,
        );
    }

    /// The open file's editor.
    pub(super) fn file_editor(&self) -> Option<Entity<FileEditor>> {
        self.files.editor.clone()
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
                skill: None,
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

    #[gpui::test]
    fn loaded_read_file_location_navigates_again(cx: &mut gpui::TestAppContext) {
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.files.target.as_mut().unwrap().path = "README.md".into();
            view.loaded_file(
                FileContent {
                    path: "README.md".into(),
                    content: "one\ntwo\nthree\n".into(),
                    version: "v1".into(),
                },
                1,
                cx,
            );
            let editor = view.files.editor.clone().unwrap();
            view.open_read_file(Key::top(0, 0), "README.md", 2, cx);
            assert_eq!(view.files.target.as_ref().unwrap().line, 2);
            assert_eq!(editor.read(cx).cursor_line(), 2);
            view.files.visible = false;
            view.open_read_file(Key::top(0, 0), "README.md", 3, cx);
            assert_eq!(view.files.target.as_ref().unwrap().line, 3);
            assert_eq!(editor.read(cx).cursor_line(), 3);
            assert_eq!(view.files.editor.as_ref(), Some(&editor));
            assert!(!view.files.preview);
        });
    }

    #[gpui::test]
    fn refresh_retargets_dirty_file(cx: &mut gpui::TestAppContext) {
        let view = view(cx);
        view.update(cx, |view, cx| {
            assert!(view.dirty_file(cx));
            let editor = view.files.editor.clone().unwrap();
            let replacement = Client::new(
                ev_client::Endpoint::Socket("/nonexistent/reconnected/s".into()),
                "discovery",
            );
            view.refresh_client(&replacement, cx);
            assert_eq!(view.client.endpoint(), replacement.endpoint());
            assert_eq!(view.files.editor.as_ref(), Some(&editor));
            assert!(view.dirty_file(cx));
            assert_eq!(editor.read(cx).text(), "draft");
            assert_eq!(view.files.version, "v1");
            assert_eq!(view.client.id(), "test");
            assert_eq!(view.files.target.as_ref().unwrap().client.id(), "test");
            assert_eq!(
                view.files.target.as_ref().unwrap().client.endpoint(),
                replacement.endpoint(),
                "dirty file save/claim/reload must use refreshed endpoint"
            );
        });
    }

    #[test]
    fn reconnect_retargets_remote_pending_files_without_switching_the_parent() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        view.update(&mut cx, |v, cx| {
            let local = v.client.endpoint().clone();
            let mut target = v.files.target.clone().unwrap();
            target.machine = "remote".into();
            target.session = "child".into();
            target.skill = Some("/skills/SKILL.md".into());
            v.files.target = Some(target.clone());
            target.path = "next.md".into();
            v.files.pending = Some(target);
            let replacement = Client::new(
                ev_client::Endpoint::Socket("/nonexistent/new-remote/s".into()),
                "discovery",
            );
            v.refresh_machine_client("remote", &replacement, cx);
            assert_eq!(v.client.endpoint(), &local);
            for target in v.files.target.iter().chain(v.files.pending.iter()) {
                assert_eq!(target.client.endpoint(), replacement.endpoint());
                assert_eq!(target.client.id(), "test");
                assert_eq!(target.session, "child");
                assert_eq!(target.skill.as_deref(), Some("/skills/SKILL.md"));
            }
            assert!(v.dirty_file(cx));
            let generation = v.files.generation;
            v.refresh_machine_client("remote", &replacement, cx);
            assert_eq!(
                v.files.generation, generation,
                "unchanged clients do not invalidate work"
            );
        });
    }

    #[test]
    fn reconnect_does_not_let_an_old_save_response_settle_the_draft() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        let (client, worker) = server(&FileContent {
            path: "a.rs".into(),
            content: "draft".into(),
            version: "old-endpoint-response".into(),
        });
        view.update(&mut cx, |v, cx| {
            v.files.target.as_mut().unwrap().client = client;
            v.save_file(cx);
            // the old callback cannot run on the UI owner until this update ends.
            let replacement = Client::new(
                ev_client::Endpoint::Socket("/nonexistent/new/s".into()),
                "discovery",
            );
            v.refresh_client(&replacement, cx);
            assert!(v.files.operation == Operation::Idle);
        });
        cx.run_until_parked();
        assert!(
            worker
                .join()
                .unwrap()
                .starts_with("POST /v1/sessions/session/file")
        );
        view.read_with(&cx, |v, cx| {
            assert!(v.dirty_file(cx));
            assert_eq!(v.files.version, "v1");
            assert!(v.files.notice.contains("may have completed"));
            assert!(v.files.operation == Operation::Idle);
        });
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
    fn skill_navigation_refuses_dirty_and_inflight_drafts_without_switching_scope() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        view.update(&mut cx, |v, cx| {
            let original = v.files.target.clone().unwrap();
            v.open_skill_file(Key::top(0, 0), "/skills/test/SKILL.md", "", cx);
            assert!(v.explorer_matches(&original));
            assert!(v.files.pending.is_none());
            assert!(v.dirty_file(cx));
            v.files
                .editor
                .as_ref()
                .unwrap()
                .update(cx, |e, cx| e.saved("draft".into(), cx));
            v.files.operation = Operation::Save;
            v.open_skill_file(Key::top(0, 0), "/skills/test/SKILL.md", "", cx);
            assert!(v.explorer_matches(&original));
            assert!(v.files.pending.is_none());
        });
    }

    #[test]
    fn skill_resource_origin_survives_explorer_navigation_scope_reset_and_save() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        let location = "/installed/a skill/SKILL.md";
        let file = FileContent {
            path: "docs/help.md".into(),
            content: "resource".into(),
            version: "skill-v".into(),
        };
        let (client, worker) = server(&file);
        view.update(&mut cx, |v, cx| {
            v.clients.borrow_mut().insert("remote".into(), client);
            v.children.insert(
                (2, 3),
                crate::subagent::Child::new("remote".into(), "delegated".into()),
            );
            v.files
                .editor
                .as_ref()
                .unwrap()
                .update(cx, |e, cx| e.saved("draft".into(), cx));
            let mut panes = crate::layout::Panes::of(cx);
            panes.inspector_open = false;
            cx.set_global(panes);
            v.open_skill_file(Key::child((2, 3), 0, 0), location, "docs/help.md", cx);
        });
        cx.run_until_parked();
        assert!(worker.join().unwrap().starts_with("GET /v1/sessions/delegated/skill/file?skill=%2Finstalled%2Fa%20skill%2FSKILL.md&path=docs%2Fhelp.md HTTP/1.1"));
        let (client, worker) = server(&file);
        view.update(&mut cx, |v, cx| {
            let target = v.files.target.clone().unwrap();
            assert_eq!(target.machine, "remote");
            assert_eq!(target.session, "delegated");
            assert_eq!(target.skill.as_deref(), Some(location));
            assert!(v.explorer_matches(&target));
            assert!(crate::layout::Panes::inspector_width(cx) > 0.);
            assert!(!v.files.preview);
            // a workspace action must not change the retained editor's save authority.
            v.set_explorer_origin(None, cx);
            assert!(!v.explorer_matches(&target));
            v.files.target.as_mut().unwrap().client = client;
            v.save_file(cx);
        });
        cx.run_until_parked();
        assert!(worker.join().unwrap().starts_with(
            "POST /v1/sessions/delegated/skill/file?skill=%2Finstalled%2Fa%20skill%2FSKILL.md HTTP/1.1"
        ));
    }

    #[test]
    fn explorer_file_uses_retained_skill_origin_after_delegation_disappears() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        let file = FileContent {
            path: "resource.txt".into(),
            content: "retained".into(),
            version: "v2".into(),
        };
        let (client, worker) = server(&file);
        view.update(&mut cx, |v, cx| {
            let mut origin = Target::for_explorer_test(v);
            origin.client = client;
            v.files
                .editor
                .as_ref()
                .unwrap()
                .update(cx, |e, cx| e.saved("draft".into(), cx));
            v.children.clear();
            v.clients.borrow_mut().clear();
            v.open_explorer_file(origin, "resource.txt".into(), cx);
        });
        cx.run_until_parked();
        assert!(worker.join().unwrap().starts_with("GET /v1/sessions/delegated/skill/file?skill=%2Fskills%2Ftest%2FSKILL.md&path=resource.txt HTTP/1.1"));
        view.read_with(&cx, |v, _| {
            assert_eq!(v.files.target.as_ref().unwrap().machine, "remote");
            assert_eq!(v.files.version, "v2");
        });
    }

    #[gpui::test]
    fn planning_document_chip_routes_click_to_workspace_editor(cx: &mut gpui::TestAppContext) {
        let path = ".ev.local/plans/session.md";
        let file = FileContent {
            path: path.into(),
            content: "# Draft".into(),
            version: "v2".into(),
        };
        let (client, worker) = server(&file);
        let (view, cx) = cx.add_window_view(move |_, cx| {
            let (_tx, rx) = async_channel::unbounded();
            let mut view = SessionView::with_feed("machine".into(), "session".into(), crate::bench_client(),
                crate::subagent::Clients::default(), rx, cx);
            let events = [
                serde_json::json!({"type":"session","session":{"id":"session","cwd":"/work"}}),
                serde_json::json!({"type":"planning","planning":{"enabled":true,"client":"viewer"}}),
            ].into_iter().enumerate().map(|(index, mut value)| {
                value["seq"] = (index as u64 + 1).into();
                value["time"] = "2026-10-18T12:00:00Z".into();
                crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(serde_json::from_value(value).unwrap())))
            }).collect();
            view.apply(events, cx);
            view
        });
        cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(800.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        view.update(cx, |v, _| v.client = client);
        let link = cx
            .debug_bounds("planning-document")
            .expect("Plan mode exposes its known path");
        cx.simulate_click(link.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(worker.join().unwrap().starts_with(
            "GET /v1/sessions/session/file?path=.ev.local%2Fplans%2Fsession.md HTTP/1.1"
        ));
        view.read_with(cx, |v, _| {
            assert!(v.files.visible);
            assert!(!v.files.preview);
            assert!(v.files.editor.is_some());
        });
    }

    #[test]
    fn planning_document_opens_session_workspace_in_native_edit_mode_after_exit() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        let path = ".ev.local/plans/session.md";
        let file = FileContent {
            path: path.into(),
            content: "# Draft".into(),
            version: "v2".into(),
        };
        let (client, worker) = server(&file);
        view.update(&mut cx, |v, cx| {
            v.files
                .editor
                .as_ref()
                .unwrap()
                .update(cx, |e, cx| e.saved("draft".into(), cx));
            v.client = client;
            v.transcript.state.planning = Some(ev_protocol::PlanningState {
                enabled: false,
                path: path.into(),
            });
            v.open_plan(cx);
        });
        cx.run_until_parked();
        assert!(worker.join().unwrap().starts_with(
            "GET /v1/sessions/session/file?path=.ev.local%2Fplans%2Fsession.md HTTP/1.1"
        ));
        view.read_with(&cx, |v, _| {
            let target = v.files.target.as_ref().unwrap();
            assert_eq!(target.session, "session");
            assert_eq!(target.path, path);
            assert!(target.skill.is_none());
            assert!(v.files.visible);
            assert!(
                !v.files.preview,
                "known plan is an editable workspace file, not a reference"
            );
            assert!(v.files.editor.is_some());
        });
    }

    #[test]
    fn empty_skill_resource_opens_catalog_basename_in_edit_mode() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        view.update(&mut cx, |v, cx| {
            v.files
                .editor
                .as_ref()
                .unwrap()
                .update(cx, |e, cx| e.saved("draft".into(), cx));
            v.open_skill_file(Key::top(0, 0), "/installed/test/SKILL.md", "", cx);
            let target = v.files.pending.as_ref().unwrap();
            assert_eq!(target.path, "SKILL.md");
            assert!(matches!(v.files.pending_mode, Mode::Edit));
        });
        cx.run_until_parked();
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
    fn deletion_keeps_draft_and_blocks_file_mutations() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        view.update(&mut cx, |v, cx| {
            v.set_file_deleting(true, cx);
            v.save_file(cx);
            assert!(!v.file_save_pending());
            v.finish_file(Discard::Close, true, cx);
            v.open_file(Key::top(0, 0), "other.rs", 1, cx);
            assert_eq!(v.files.target.as_ref().unwrap().path, "a.rs");
            assert!(v.dirty_file(cx));
            v.set_file_deleting(false, cx);
            v.finish_file(Discard::Close, true, cx);
            assert!(!v.dirty_file(cx));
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
    fn opening_the_same_dirty_file_resumes_without_reload_or_warning() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        view.update(&mut cx, |v, cx| {
            let editor = v.files.editor.clone().unwrap();
            v.files.visible = false;
            v.open_file(Key::top(0, 0), "a.rs", 1, cx);
            assert!(v.files.visible);
            assert_eq!(
                v.files.editor.as_ref().unwrap().entity_id(),
                editor.entity_id()
            );
            assert!(v.files.notice.is_empty(), "{}", v.files.notice);
            assert!(v.files.operation == Operation::Idle);
            assert!(v.dirty_file(cx));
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
    fn closing_a_file_restores_changes_but_conversation_is_an_explicit_choice() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        view.update(&mut cx, |v, cx| {
            v.files.visible = false;
            v.changing.open = true;
            v.changing.selected = 3;
            v.resume_file(cx);
            assert!(!v.changing.open);
            v.finish_file(Discard::Close, true, cx);
            assert!(v.changing.open);
            assert_eq!(v.changing.selected, 3);
        });
    }

    #[test]
    fn markdown_open_intent_switches_modes_without_replacing_a_dirty_editor() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        view.update(&mut cx, |v, cx| {
            v.files.target.as_mut().unwrap().path = "README.MD".into();
            let editor = v.files.editor.clone().unwrap();
            v.open_file_link(Key::top(0, 0), "README.MD", 20, cx);
            assert!(v.files.preview);
            assert!(v.files.rendered.is_some());
            assert!(v.dirty_file(cx));
            v.open_file(Key::top(0, 0), "README.MD", 1, cx);
            assert!(!v.files.preview);
            assert_eq!(
                v.files.editor.as_ref().unwrap().entity_id(),
                editor.entity_id()
            );
            assert_eq!(editor.read(cx).text(), "draft");
            assert!(v.dirty_file(cx));
            assert!(v.files.operation == Operation::Idle);
        });
    }

    #[test]
    fn changed_file_resumes_dirty_markdown_in_edit_mode_at_requested_line() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        view.update(&mut cx, |v, cx| {
            v.files.target.as_mut().unwrap().path = "README.md".into();
            let editor = v.files.editor.clone().unwrap();
            editor.update(cx, |e, cx| {
                e.replace("# Draft\nsecond\nthird".into(), 1, cx);
                e.saved("# Original".into(), cx);
            });
            assert!(v.dirty_file(cx));
            v.open_file_link(Key::top(0, 0), "README.md", 1, cx);
            assert!(v.files.preview);
            v.files.visible = false;
            v.open_changed_file(Key::top(0, 0), "README.md", 3, cx);
            assert_eq!(v.files.target.as_ref().unwrap().line, 3);
            assert!(v.files.visible);
            assert!(!v.files.preview);
            assert!(v.files.rendered.is_none());
            assert_eq!(
                v.files.editor.as_ref().unwrap().entity_id(),
                editor.entity_id()
            );
            assert_eq!(editor.read(cx).text(), "# Draft\nsecond\nthird");
            assert!(v.dirty_file(cx));
            assert!(v.files.operation == Operation::Idle);
            assert_eq!(v.files.notice, "");
            v.open_changed_file(Key::top(0, 0), "README.md", 2, cx);
            assert_eq!(v.files.target.as_ref().unwrap().line, 2);
        });
    }

    #[test]
    fn changed_file_preserves_dirty_replacement_and_inflight_protections() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        view.update(&mut cx, |v, cx| {
            let editor = v.files.editor.clone().unwrap();
            v.open_changed_file(Key::top(0, 0), "other.md", 3, cx);
            assert!(v.files.pending.is_none());
            assert_eq!(v.files.target.as_ref().unwrap().path, "a.rs");
            assert_ne!(v.files.notice, "");
            for operation in [Operation::Load, Operation::Save, Operation::Claim] {
                v.files.operation = operation;
                v.open_changed_file(Key::top(0, 0), "a.rs", 3, cx);
                assert_eq!(v.files.target.as_ref().unwrap().line, 1);
                assert!(v.files.pending.is_none());
                assert!(v.files.operation != Operation::Idle);
            }
            assert_eq!(
                v.files.editor.as_ref().unwrap().entity_id(),
                editor.entity_id()
            );
            assert_eq!(editor.read(cx).text(), "draft");
            assert!(v.dirty_file(cx));
        });
    }

    #[test]
    fn changed_file_async_child_open_retains_remote_origin_and_edit_intent() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        let file = FileContent {
            path: "docs/change.md".into(),
            content: "# Remote\nsecond\nthird".into(),
            version: "child-v".into(),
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
            v.open_changed_file(Key::child((2, 3), 0, 0), "/remote/docs/change.md", 3, cx);
            assert!(matches!(v.files.pending_mode, Mode::Edit));
        });
        cx.run_until_parked();
        assert!(
            worker
                .join()
                .unwrap()
                .starts_with("GET /v1/sessions/child-session/file?path=docs%2Fchange.md HTTP/1.1")
        );
        view.read_with(&cx, |v, cx| {
            let target = v.files.target.as_ref().unwrap();
            assert_eq!(target.machine, "remote-machine");
            assert_eq!(target.session, "child-session");
            assert_eq!(target.path, "docs/change.md");
            assert_eq!(target.line, 3);
            assert!(target.skill.is_none());
            assert!(!v.files.preview);
            assert_eq!(v.files.version, "child-v");
            assert_eq!(
                v.files.editor.as_ref().unwrap().read(cx).text(),
                "# Remote\nsecond\nthird"
            );
        });
    }

    #[test]
    fn same_file_references_retain_the_editor_and_update_the_requested_line() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        view.update(&mut cx, |v, cx| {
            let editor = v.files.editor.clone().unwrap();
            v.open_file_link(Key::top(0, 0), "a.rs", 2, cx);
            assert_eq!(v.files.target.as_ref().unwrap().line, 2);
            v.open_file_link(Key::top(0, 0), "a.rs", 10, cx);
            assert_eq!(v.files.target.as_ref().unwrap().line, 10);
            assert_eq!(
                v.files.editor.as_ref().unwrap().entity_id(),
                editor.entity_id()
            );
            assert_eq!(editor.read(cx).text(), "draft");
            assert!(v.dirty_file(cx));
        });
    }

    #[test]
    fn retrying_an_initial_markdown_reference_keeps_preview_intent() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        let file = FileContent {
            path: "note.md".into(),
            content: "# Note".into(),
            version: "v2".into(),
        };
        view.update(&mut cx, |v, cx| {
            v.files = Files::default();
            v.open_file_link(Key::top(0, 0), "note.md", 1, cx);
        });
        cx.run_until_parked();
        let (working, second) = server(&file);
        view.update(&mut cx, |v, cx| {
            assert!(v.files.editor.is_none());
            v.files.target.as_mut().unwrap().client = working;
            v.load_file(cx);
        });
        cx.run_until_parked();
        second.join().unwrap();
        view.read_with(&cx, |v, _| {
            assert!(v.files.preview);
            assert!(v.files.rendered.is_some());
        });
    }

    #[test]
    fn conversation_markdown_load_enters_preview_but_tree_load_enters_edit() {
        for preview in [true, false] {
            let mut cx = gpui::TestAppContext::single();
            let view = view(&mut cx);
            let file = FileContent {
                path: "note.md".into(),
                content: "# Note".into(),
                version: "v2".into(),
            };
            let (client, worker) = server(&file);
            view.update(&mut cx, |v, cx| {
                v.client = client;
                v.files
                    .editor
                    .as_ref()
                    .unwrap()
                    .update(cx, |e, cx| e.saved("draft".into(), cx));
                if preview {
                    v.open_file_link(Key::top(0, 0), "note.md", 1, cx);
                } else {
                    v.open_file(Key::top(0, 0), "note.md", 1, cx);
                }
            });
            cx.run_until_parked();
            assert!(
                worker
                    .join()
                    .unwrap()
                    .starts_with("GET /v1/sessions/session/file?path=note.md")
            );
            view.read_with(&cx, |v, cx| {
                assert_eq!(v.files.preview, preview);
                assert_eq!(v.files.rendered.is_some(), preview);
                assert_eq!(v.files.editor.as_ref().unwrap().read(cx).text(), "# Note");
            });
        }
    }

    #[test]
    fn typing_during_a_load_keeps_the_previous_buffer_and_authority() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        let file = FileContent {
            path: "other.md".into(),
            content: "# Other".into(),
            version: "v2".into(),
        };
        let (client, worker) = server(&file);
        view.update(&mut cx, |v, cx| {
            v.client = client;
            let editor = v.files.editor.clone().unwrap();
            editor.update(cx, |e, cx| e.saved("draft".into(), cx));
            v.open_file_link(Key::top(0, 0), "other.md", 1, cx);
            editor.update(cx, |e, cx| {
                e.replace("later typing".into(), 1, cx);
                e.saved("draft".into(), cx);
            });
        });
        cx.run_until_parked();
        worker.join().unwrap();
        view.read_with(&cx, |v, cx| {
            assert_eq!(v.files.target.as_ref().unwrap().path, "a.rs");
            assert_eq!(v.files.version, "v1");
            assert_eq!(
                v.files.editor.as_ref().unwrap().read(cx).text(),
                "later typing"
            );
            assert!(!v.files.preview);
            assert!(v.dirty_file(cx));
        });
    }

    #[test]
    fn failed_replacement_keeps_the_previous_buffer_version_and_authority() {
        let mut cx = gpui::TestAppContext::single();
        let view = view(&mut cx);
        view.update(&mut cx, |v, cx| {
            v.files
                .editor
                .as_ref()
                .unwrap()
                .update(cx, |e, cx| e.saved("draft".into(), cx));
            v.open_file(Key::top(0, 0), "missing.md", 1, cx);
        });
        cx.run_until_parked();
        view.read_with(&cx, |v, cx| {
            assert_eq!(v.files.target.as_ref().unwrap().path, "a.rs");
            assert!(v.files.pending.is_none());
            assert_eq!(v.files.version, "v1");
            assert_eq!(v.files.editor.as_ref().unwrap().read(cx).text(), "draft");
            assert!(v.files.notice.contains("Could not open missing.md"));
            assert!(!v.files.preview);
        });
    }

    struct FileSession(Entity<SessionView>);

    impl gpui::Render for FileSession {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    #[gpui::test]
    fn file_center_hides_composer_and_navigation_preserves_the_draft(
        cx: &mut gpui::TestAppContext,
    ) {
        let view = view(cx);
        let (_, cx) = cx.add_window_view(|_, _| FileSession(view.clone()));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        assert!(cx.debug_bounds("file-pane").is_some());
        assert!(cx.debug_bounds("session-composer").is_none());
        view.update(cx, |v, cx| {
            v.editor.update(cx, |e, cx| e.set_text("do not send", cx));
            v.send(false, false, cx);
            assert_eq!(v.sending, [] as [ev_protocol::Input; 0]);
        });
        let back = cx.debug_bounds("file-back").unwrap().center();
        cx.simulate_click(back, gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("session-composer").is_some());
        view.read_with(cx, |v, cx| {
            assert!(!v.files.visible);
            assert!(v.dirty_file(cx));
        });
        let resume = cx.debug_bounds("file-resume").unwrap().center();
        cx.simulate_click(resume, gpui::Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("file-pane").is_some());
        view.read_with(cx, |v, cx| {
            assert!(v.files.visible);
            assert!(v.dirty_file(cx));
        });
    }

    #[gpui::test]
    fn preview_edit_and_narrow_controls_retain_the_live_draft(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| cx.bind_keys(crate::file_editor::bindings()));
        let view = view(cx);
        view.update(cx, |v, _| {
            let target = v.files.target.as_mut().unwrap();
            target.path = format!("{}/README.MD", "long-directory/".repeat(20));
            target.machine = "a-long-remote-machine-name".into();
            target.session = "1234567890abcdef1234567890abcdef".into();
        });
        let (_, cx) = cx.add_window_view(|_, _| FileSession(view.clone()));
        for width in [1000., 680., 480.] {
            cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(500.)));
            cx.run_until_parked();
            let pane = cx.debug_bounds("file-pane").unwrap();
            // the editor's status bar spans the pane under the text.
            let footer = view.read_with(cx, |v, cx| {
                v.files.editor.as_ref().unwrap().read(cx).footer_bounds()
            });
            assert_eq!(footer.size.width, pane.size.width);
            assert_eq!(footer.bottom(), pane.bottom());
            let mut controls: Vec<gpui::Bounds<gpui::Pixels>> = Vec::new();
            for control in [
                "file-back",
                "file-edit",
                "file-preview",
                "file-save",
                "file-claim",
                "file-reload",
                "file-copy",
                "file-close",
                "file-name",
                "file-location",
                "file-modified",
            ] {
                let bounds = cx.debug_bounds(control).unwrap();
                assert!(
                    bounds.left() >= pane.left() && bounds.right() <= pane.right(),
                    "{control}: {bounds:?} outside {pane:?}"
                );
                assert!(bounds.top() >= pane.top() && bounds.bottom() <= pane.bottom());
                assert!(
                    controls.iter().all(|other| !bounds.intersects(other)),
                    "{control}: {bounds:?} overlaps {controls:?}"
                );
                controls.push(bounds);
            }
        }
        let preview = cx.debug_bounds("file-preview").unwrap().center();
        cx.simulate_click(preview, gpui::Modifiers::default());
        cx.run_until_parked();
        let first = view.read_with(cx, |v, _| {
            assert!(v.files.preview);
            v.files.rendered.as_ref().unwrap().entity_id()
        });
        assert!(cx.debug_bounds("file-modified").is_some());
        let edit = cx.debug_bounds("file-edit").unwrap().center();
        cx.simulate_click(edit, gpui::Modifiers::default());
        cx.run_until_parked();
        cx.simulate_keystrokes("i");
        cx.simulate_input("new ");
        cx.simulate_keystrokes("escape");
        view.read_with(cx, |v, cx| {
            assert_eq!(
                v.files.editor.as_ref().unwrap().read(cx).text(),
                "new draft"
            );
            assert!(v.dirty_file(cx));
        });
        cx.simulate_click(preview, gpui::Modifiers::default());
        cx.run_until_parked();
        view.read_with(cx, |v, cx| {
            assert!(v.files.preview);
            assert_ne!(v.files.rendered.as_ref().unwrap().entity_id(), first);
            assert_eq!(
                v.files.editor.as_ref().unwrap().read(cx).text(),
                "new draft"
            );
            assert!(v.dirty_file(cx));
        });
    }

    #[gpui::test]
    fn preview_keeps_unsaved_file_identity_without_the_editor(cx: &mut gpui::TestAppContext) {
        let view = view(cx);
        view.update(cx, |v, cx| {
            v.files.target.as_mut().unwrap().path = "docs/README.md".into();
            v.set_file_preview(true, cx);
        });
        let (_, cx) = cx.add_window_view(|_, _| FileSession(view.clone()));
        cx.run_until_parked();
        assert!(cx.debug_bounds("file-name").is_some());
        assert!(cx.debug_bounds("file-modified").is_some());
        view.read_with(cx, |v, _| assert!(v.files.preview));
    }

    #[gpui::test]
    fn first_edit_shows_modified_without_a_session_notify(cx: &mut gpui::TestAppContext) {
        let view = view(cx);
        view.update(cx, |v, cx| {
            let editor = v.files.editor.clone().unwrap();
            editor.update(cx, |editor, cx| editor.saved("draft".into(), cx));
        });
        let (_, cx) = cx.add_window_view(|_, _| FileSession(view.clone()));
        cx.run_until_parked();
        assert!(cx.debug_bounds("file-modified").is_none());
        let focus = view.read_with(cx, |v, _| v.files.editor.clone().unwrap());
        cx.update(|window, cx| focus.read(cx).focus(window, cx));
        cx.simulate_keystrokes("i");
        cx.simulate_input("x");
        cx.run_until_parked();
        assert!(cx.debug_bounds("file-modified").is_some());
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
