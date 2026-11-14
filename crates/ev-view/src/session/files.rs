//! Native editor lifecycle, retaining the originating server and session.
use super::{Key, SessionView};
use crate::{
    cards,
    file_editor::{FileEditor, FileEditorEvent},
    file_preview::FilePreview,
    theme,
};
use ev_client::Client;
use ev_gui::{
    AnyElement, Context, Div, Entity, IntoElement, ParentElement, Stateful, Subscription, Window,
    div, prelude::*,
};
use ev_protocol::FileContent;

#[derive(Clone)]
pub(crate) struct Target {
    pub(crate) machine: String,
    pub(crate) session: String,
    pub(crate) client: Client,
    pub(crate) skill: Option<String>,
    pub(crate) path: String,
    pub(crate) cwd: String,
    pub(crate) line: usize,
}

impl Target {
    fn read(&self) -> Result<FileContent, ev_client::Error> {
        match &self.skill {
            Some(skill) => self.client.skill_file(&self.session, skill, &self.path),
            None => self.client.file(&self.session, &self.path),
        }
    }

    pub(crate) fn absolute_path(&self) -> Option<String> {
        if self.path.starts_with('/') {
            return Some(self.path.clone());
        }
        let dir = self.skill_dir().unwrap_or(&self.cwd);
        dir.starts_with('/')
            .then(|| format!("{}/{}", dir.trim_end_matches('/'), self.path))
    }

    /// Whether both name files of the same root: one session's workspace,
    /// or one of its skills.
    pub(crate) fn same_root(&self, other: &Target) -> bool {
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
            cwd: "/remote/workspace".into(),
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

struct HeadRefresh {
    identity: (u64, ev_gui::EntityId),
    again: bool,
}

#[derive(Default, PartialEq, Eq)]
enum Recovery {
    #[default]
    Unavailable,
    Available,
    Control,
}

#[derive(Default)]
pub(super) struct Files {
    target: Option<Target>,
    pending: Option<Target>,
    pending_mode: Mode,
    pub visible: bool,
    preview: bool,
    rendered: Option<Entity<FilePreview>>,
    editor: Option<Entity<FileEditor>>,
    version: String,
    generation: u64,
    head_refresh: Option<HeadRefresh>,
    operation: Operation,
    access: Access,
    pub(super) focus: bool,
    focus_scope: Option<ev_gui::FocusHandle>,
    notice: String,
    recovery: Recovery,
    discard: Option<Discard>,
    subscription: Option<Subscription>,
    presentation_subscription: Option<Subscription>,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct FileTab {
    pub machine: String,
    pub session: String,
    pub path: String,
    pub dirty: bool,
    pub absolute_path: Option<String>,
}

impl FileTab {
    /// Whether both name one file, however unsaved either copy is.
    pub(crate) fn same_file(&self, other: &Self) -> bool {
        self.machine == other.machine
            && self.session == other.session
            && self.path == other.path
            && self.absolute_path == other.absolute_path
    }
}

impl SessionView {
    pub(crate) fn file_tab(&self, cx: &ev_gui::App) -> Option<FileTab> {
        if !self.files.visible {
            return None;
        }
        let target = self.files.pending.as_ref().or(self.files.target.as_ref())?;
        Some(FileTab {
            machine: target.machine.clone(),
            session: target.session.clone(),
            path: target.path.clone(),
            absolute_path: target.absolute_path(),
            dirty: self.dirty_file(cx),
        })
    }

    pub(crate) fn close_file_view(&mut self, cx: &mut Context<Self>) -> bool {
        if !self.files.visible {
            return false;
        }
        self.finish_file(Discard::Close, false, cx);
        true
    }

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
        self.files.recovery = if self.files.operation == Operation::Idle {
            Recovery::Unavailable
        } else {
            Recovery::Available
        };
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

    pub fn file_blocks_close(&self, cx: &ev_gui::App) -> bool {
        self.dirty_file(cx) || self.dirty_draft(cx) || self.files.operation == Operation::Save
    }

    pub(super) fn plan_editor_uncertain(&self) -> bool {
        !self.files.notice.is_empty() && self.files.recovery != Recovery::Unavailable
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

    pub fn dirty_file(&self, cx: &ev_gui::App) -> bool {
        self.files
            .editor
            .as_ref()
            .is_some_and(|e| e.read(cx).dirty() || e.read(cx).composing())
    }

    /// Opens a file of the workspace by its relative path, as Cmd-P does.
    pub fn open_workspace_file(&mut self, path: &str, cx: &mut Context<Self>) {
        self.open_file(Key::top(0, 0), path, 1, cx);
    }

    /// Resolve on the owning server, then use the explorer's normal file path.
    pub(crate) fn open_session_journal(&mut self, cx: &mut Context<Self>) {
        if self.showcase.offline() {
            return;
        }
        if self.transcript.state.session.pod.is_some() {
            self.notice =
                Some("The session journal is on the host, outside this pod's file explorer".into());
            cx.notify();
            return;
        }
        let client = self.client.clone();
        let id = self.id.clone();
        cx.spawn(async move |this, cx| {
            let result =
                cx.background_executor()
                    .spawn(async move {
                        let info = client.info().map_err(|e| e.to_string())?;
                        if !info.sessions_directory.starts_with('/') {
                            return Err("The server did not report its session journal directory"
                                .to_string());
                        }
                        Ok(format!(
                            "{}/{id}.jsonl",
                            info.sessions_directory.trim_end_matches('/')
                        ))
                    })
                    .await;
            let _ = this.update(cx, |view, cx| match result {
                Ok(path) => view.open_workspace_file(&path, cx),
                Err(error) => {
                    view.notice = Some(error);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// The client of the session's server.
    pub fn client(&self) -> ev_client::Client {
        self.client.clone()
    }

    pub(crate) fn open_file(&mut self, key: Key, path: &str, line: usize, cx: &mut Context<Self>) {
        self.open_file_from(key, path, line, &OpenFrom::Workspace, cx);
    }

    pub(crate) fn open_card_file(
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
        if self.showcase.offline() {
            return;
        }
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
                cwd,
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
        if self
            .files
            .target
            .as_ref()
            .is_some_and(|t| t.same_root(&target) && t.path == target.path)
            && self.files.operation == Operation::Idle
            && self.files.editor.is_some()
        {
            self.enter_file(cx);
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
            self.files.recovery = Recovery::Unavailable;
            self.set_file_preview(preview, cx);
            return;
        }
        if self.files.operation != Operation::Idle || self.dirty_file(cx) {
            self.files.notice =
                "Save or explicitly discard the open draft before opening another file".into();
            cx.notify();
            return;
        }
        self.enter_file(cx);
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
                .spawn(async move { target.read() })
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
                        view.files.recovery = Recovery::Available;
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

    /// Refresh only derived Git data; never replace a draft or its save token.
    pub(super) fn refresh_file_git_head(&mut self, cx: &mut Context<Self>) {
        let (Some(target), Some(editor)) = (self.files.target.clone(), self.files.editor.clone())
        else {
            return;
        };
        if let Some(refresh) = &mut self.files.head_refresh {
            refresh.again = true;
            return;
        }
        let generation = self.files.generation;
        let identity = (generation, editor.entity_id());
        self.files.head_refresh = Some(HeadRefresh {
            identity,
            again: false,
        });
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { target.read() })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view
                    .files
                    .head_refresh
                    .as_ref()
                    .is_none_or(|refresh| refresh.identity != identity)
                {
                    return;
                }
                let again = view.files.head_refresh.take().unwrap().again;
                if view.files.generation == generation
                    && view.files.editor.as_ref() == Some(&editor)
                {
                    // a transport failure is not evidence of an empty HEAD.
                    if let Ok(file) = result {
                        editor.update(cx, |editor, cx| editor.set_git_head(file.git_head, cx));
                    }
                }
                if again {
                    view.refresh_file_git_head(cx);
                }
            });
        })
        .detach();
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
            editor.set_git_head(file.git_head, cx);
            editor
        });
        self.files.subscription = Some(cx.subscribe(&editor, |view, _, event, cx| match event {
            FileEditorEvent::Save => view.save_file(cx),
            FileEditorEvent::Quit => {
                if view.dirty_file(cx) {
                    view.files.notice = "Unsaved changes. Use :w to save or :q! to discard.".into();
                    cx.notify();
                } else {
                    view.finish_file(Discard::Close, false, cx);
                }
            }
            FileEditorEvent::SaveAndQuit => view.save_and_close_file(cx),
            FileEditorEvent::ForceQuit => view.finish_file(Discard::Close, true, cx),
            FileEditorEvent::Changed => {
                if view.files.discard.take().is_some() {
                    cx.notify();
                }
                view.files.rendered = None;
            }
        }));
        let mut dirty = editor.read(cx).dirty() || editor.read(cx).composing();
        self.files.presentation_subscription = Some(cx.observe(&editor, move |_, editor, cx| {
            let editor = editor.read(cx);
            let next = editor.dirty() || editor.composing();
            if next != dirty {
                dirty = next;
                cx.notify();
            }
        }));
        self.files.editor = Some(editor);
        self.files.rendered = None;
        self.prepare_preview(cx);
        self.files.version = file.version;
        self.files.notice.clear();
        self.files.recovery = Recovery::Unavailable;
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
            self.files.rendered = Some(cx.new(|cx| {
                FilePreview::with_origin(
                    text,
                    origin,
                    || {
                        let path = crate::settings::store::path()?;
                        crate::settings::store::preview_limits(&path)
                    },
                    cx,
                )
            }));
        }
    }

    pub(super) fn find_file(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if !self.files.visible {
            return false;
        }
        if self.files.preview {
            if let Some(preview) = &self.files.rendered
                && preview.read(cx).find_is_focused(window, cx)
            {
                preview.update(cx, |preview, cx| preview.open_find(window, cx));
                return true;
            }
        } else if let Some(editor) = &self.files.editor
            && editor.read(cx).find_is_focused(window, cx)
        {
            editor.update(cx, |editor, cx| editor.open_find(window, cx));
            return true;
        }
        false
    }

    /// The Preview and Edit control, for a Markdown file on screen.
    pub(crate) fn toggle_file_preview(&mut self, cx: &mut Context<Self>) {
        if self.files.visible
            && self
                .files
                .target
                .as_ref()
                .is_some_and(|t| markdown_file(&t.path))
        {
            self.set_file_preview(!self.files.preview, cx);
        }
    }

    fn set_file_preview(&mut self, preview: bool, cx: &mut Context<Self>) {
        let state = if self.files.preview {
            self.files
                .rendered
                .as_ref()
                .map(|view| view.read(cx).find_state())
        } else {
            self.files
                .editor
                .as_ref()
                .map(|editor| editor.read(cx).find_state())
        };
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
        if let Some(state) = state {
            if self.files.preview {
                if let Some(view) = &self.files.rendered {
                    view.update(cx, |view, cx| view.set_find_state(state, cx));
                }
            } else if let Some(editor) = &self.files.editor {
                editor.update(cx, |editor, cx| editor.set_find_state(state, cx));
            }
        }
        self.files.focus = true;
        cx.notify();
    }

    fn enter_file(&mut self, cx: &mut Context<Self>) {
        self.files.visible = true;
        if !self.presentation.managed {
            self.close_changes(cx);
        }
        cx.emit(super::PresentFile);
    }

    pub(super) fn resume_file(&mut self, cx: &mut Context<Self>) {
        if self.has_file() {
            self.enter_file(cx);
            self.files.focus = true;
            cx.notify();
        }
    }

    fn focus_after_file(&self, window: &mut Window, cx: &ev_gui::App) {
        if !self.files.visible {
            if let Some(tab) = self
                .changing
                .tab
                .as_ref()
                .filter(|_| self.changes_in_feed())
            {
                tab.read(cx).focus.focus(window);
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
                view.files.recovery = if result.is_err() {
                    Recovery::Control
                } else {
                    Recovery::Unavailable
                };
                view.files.notice = match result {
                    Ok(()) => "Control claimed. Your draft is kept; save when ready.".into(),
                    Err(error) => error.to_string(),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn save_file(&mut self, cx: &mut Context<Self>) {
        self.write_file(false, cx);
    }

    fn save_and_close_file(&mut self, cx: &mut Context<Self>) {
        if self.dirty_file(cx) {
            self.write_file(true, cx);
        } else {
            self.finish_file(Discard::Close, false, cx);
        }
    }

    fn write_file(&mut self, close: bool, cx: &mut Context<Self>) {
        if self.files.access == Access::Deleting || self.files.operation != Operation::Idle {
            return;
        }
        let (Some(target), Some(editor)) = (self.files.target.clone(), self.files.editor.clone())
        else {
            return;
        };
        if editor.read(cx).composing() {
            self.files.notice = "Finish text composition before saving the file.".into();
            cx.notify();
            return;
        }
        let snapshot = editor.read(cx).text().to_owned();
        let file = FileContent {
            git_head: None,
            path: target.path.clone(),
            content: snapshot.clone(),
            version: self.files.version.clone(),
        };
        let closing_focus = self.files.focus_scope.clone();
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
                        editor.update(cx, |editor, cx| editor.saved(snapshot, cx));
                        view.file_saved(file, close, closing_focus, cx);
                        view.refresh_plan(cx);
                    }
                    Err(error) => {
                        view.file_save_failed(error.code(), &error.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn file_save_failed(&mut self, code: Option<&str>, error: &str) {
        self.files.recovery = if code == Some("not_controller") {
            Recovery::Control
        } else {
            Recovery::Available
        };
        let advice = match code {
            Some("not_controller") => "Your draft is kept. Take control before saving again.",
            Some("conflict" | "file_conflict") => {
                "The save conflicted with another change or operation. Your draft is kept. Check the disk version; copy the draft before reloading and reconciling."
            }
            Some("saved_uncertain") => {
                "The file was replaced, but confirmation failed. Your draft is kept. Copy it and verify the disk version before retrying; do not blindly save again."
            }
            None => {
                "The save outcome is unknown. Your draft is kept. Copy it and verify the disk version before retrying."
            }
            _ => {
                "Your draft is kept. Resolve the error before retrying, or copy the draft before reloading."
            }
        };
        self.files.notice = format!("{}: {error}. {advice}", code.unwrap_or("save failed"));
    }

    fn file_saved(
        &mut self,
        file: FileContent,
        close: bool,
        closing_focus: Option<ev_gui::FocusHandle>,
        cx: &mut Context<Self>,
    ) {
        self.files.version = file.version;
        self.files.recovery = Recovery::Unavailable;
        self.files.notice = "File saved".into();
        self.fetch_nets(cx);
        self.refresh_visible_explorer(cx);
        if !close {
            return;
        }
        if self.dirty_file(cx) {
            self.files.notice =
                "Saved, but newer edits remain unsaved. Save again before closing.".into();
            return;
        }
        let visible = self.files.visible;
        self.finish_file(Discard::Close, false, cx);
        if visible && !self.presentation.managed {
            self.refocus = closing_focus.map_or(
                super::naming::Refocus::Kept,
                super::naming::Refocus::IfFocused,
            );
        }
    }

    fn finish_file(&mut self, action: Discard, explicit: bool, cx: &mut Context<Self>) {
        let cancel_load =
            matches!(action, Discard::Close) && self.files.operation == Operation::Load;
        if self.files.access == Access::Deleting
            || (self.files.operation != Operation::Idle && !cancel_load)
        {
            self.files.notice =
                "File operation in progress. Wait for it to finish before closing or reloading."
                    .into();
            cx.notify();
            return;
        }
        if self.dirty_file(cx) && !explicit {
            self.files.discard = Some(action);
            self.files.notice = match action {
                Discard::Close => {
                    "Unsaved changes. Save before closing, discard the draft, or cancel."
                }
                Discard::Reload => "Unsaved changes. Discard the draft to reload, or cancel.",
            }
            .into();
        } else {
            self.files.discard = None;
            match action {
                Discard::Close => {
                    if self.files.visible && !self.presentation.managed {
                        self.close_changes(cx);
                        self.refocus = super::naming::Refocus::Box;
                    }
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

    fn file_feedback(&self, cx: &mut Context<Self>) -> ev_gui::Div {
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
        if self.files.recovery != Recovery::Unavailable
            && self.files.discard.is_none()
            && self.files.operation == Operation::Idle
        {
            feedback = feedback.child(
                div()
                    .flex()
                    .gap_2()
                    .pb_2()
                    .child(
                        file_button("file-reload", "Reload from disk", false).on_click(
                            cx.listener(|v, _, _, cx| v.finish_file(Discard::Reload, false, cx)),
                        ),
                    )
                    .child(
                        file_button("file-copy-draft", "Copy draft", false).on_click(cx.listener(
                            |v, _, _, cx| {
                                if let Some(editor) = &v.files.editor {
                                    cx.write_to_clipboard(ev_gui::ClipboardItem::new_string(
                                        editor.read(cx).text().to_owned(),
                                    ));
                                }
                            },
                        )),
                    )
                    .when(self.files.recovery == Recovery::Control, |row| {
                        row.child(
                            file_button("file-claim", "Take control to save", false)
                                .on_click(cx.listener(|v, _, _, cx| v.claim_file_control(cx))),
                        )
                    }),
            );
        }
        if let Some(action) = self.files.discard {
            feedback = feedback.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .pb_2()
                    .when(matches!(action, Discard::Close), |row| {
                        row.child(
                            file_button("file-save-close", "Save", true)
                                .on_click(cx.listener(|v, _, _, cx| v.save_and_close_file(cx))),
                        )
                    })
                    .child(
                        file_button("file-keep", "Cancel", false).on_click(cx.listener(
                            |v, _, _, cx| {
                                v.files.discard = None;
                                v.files.notice.clear();
                                v.files.recovery = Recovery::Unavailable;
                                v.files.focus = true;
                                cx.notify();
                            },
                        )),
                    )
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
        self.focus_file(window, cx);
        self.files.pending.as_ref().or(self.files.target.as_ref())?;
        let focus_scope = self
            .files
            .focus_scope
            .get_or_insert_with(|| cx.focus_handle())
            .clone();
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
                .key_context("FilePreviewSave")
                .on_action(
                    cx.listener(|view, _: &crate::file_editor::Save, window, cx| {
                        // descendant controls, including expanded diagrams, keep their own keys.
                        if view
                            .files
                            .rendered
                            .as_ref()
                            .is_some_and(|preview| preview.read(cx).is_focused(window))
                        {
                            view.save_file(cx);
                        } else {
                            cx.propagate();
                        }
                    }),
                )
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
                .track_focus(&focus_scope)
                .debug_selector(|| "file-pane".into())
                .when(self.presentation.managed, ev_gui::Styled::size_full)
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .min_w_0()
                .bg(theme::ground())
                .child(feedback)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .pt_2()
                        .child(content),
                )
                .into_any_element(),
        )
    }

    fn focus_file(&mut self, window: &mut Window, cx: &Context<Self>) {
        if !self.files.focus || !self.file_focused() {
            return;
        }
        self.focus_open_file(window, cx);
        self.files.focus = false;
    }

    pub(super) fn focus_open_file(&self, window: &mut Window, cx: &ev_gui::App) {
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
        .focusable()
        .tab_index(0)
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

#[cfg(any(test, feature = "perf"))]
impl SessionView {
    /// Shows `content` as the file at `path`, as if the server sent it.
    pub(crate) fn show_file(&mut self, path: &str, content: String, cx: &mut Context<Self>) {
        self.show_file_with_git_head(path, content, None, cx);
    }

    /// A deterministic screenshot fixture including the server's Git baseline.
    pub(crate) fn show_file_with_git_head(
        &mut self,
        path: &str,
        content: String,
        git_head: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.files.target = Some(Target {
            machine: self.machine.clone(),
            session: self.id.clone(),
            client: self.client.clone(),
            skill: None,
            path: path.into(),
            cwd: self.transcript.state.session.cwd.clone(),
            line: 1,
        });
        self.enter_file(cx);
        self.loaded_file(
            FileContent {
                git_head,
                path: path.into(),
                content,
                version: "v1".into(),
            },
            1,
            cx,
        );
        cx.notify();
    }

    /// The open file's editor.
    pub(crate) fn file_editor(&self) -> Option<Entity<FileEditor>> {
        self.files.editor.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    mod closing;
    mod saving;

    #[ev_gui::test]
    fn file_tab_origin_paths_and_pending_identity(cx: &mut ev_gui::TestAppContext) {
        let view = view(cx);
        view.update(cx, |view, cx| {
            let tab = view.file_tab(cx).unwrap();
            assert_eq!(tab.absolute_path.as_deref(), Some("/workspace/a.rs"));
            let mut target = view.files.target.clone().unwrap();
            target.machine = "remote".into();
            target.session = "child".into();
            target.cwd = "/remote/repo".into();
            target.path = "nested/test.rs".into();
            view.files.pending = Some(target.clone());
            assert_eq!(
                view.file_tab(cx).unwrap().absolute_path.as_deref(),
                Some("/remote/repo/nested/test.rs")
            );
            target.skill = Some("/remote/skills/example/SKILL.md".into());
            target.path = "assets/test.rs".into();
            view.files.pending = Some(target);
            assert_eq!(
                view.file_tab(cx).unwrap().absolute_path.as_deref(),
                Some("/remote/skills/example/assets/test.rs")
            );
            view.files.pending = None;
            assert_eq!(view.file_tab(cx).unwrap(), tab);
            view.files.target.as_mut().unwrap().cwd.clear();
            assert!(view.file_tab(cx).unwrap().absolute_path.is_none());
        });
    }

    fn view(cx: &mut ev_gui::TestAppContext) -> Entity<SessionView> {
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
                cwd: "/workspace".into(),
                line: 1,
            });
            view.files.visible = true;
            view.loaded_file(
                FileContent {
                    git_head: None,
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

    fn emit_file(
        view: &Entity<SessionView>,
        event: FileEditorEvent,
        cx: &mut ev_gui::TestAppContext,
    ) {
        let editor = view.read_with(cx, |v, _| v.files.editor.clone().unwrap());
        editor.update(cx, |_, cx| cx.emit(event));
        cx.run_until_parked();
    }

    #[ev_gui::test]
    fn find_query_transfers_between_file_modes(cx: &mut ev_gui::TestAppContext) {
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.files.target.as_mut().unwrap().path = "draft.md".into();
            view.files
                .editor
                .as_ref()
                .unwrap()
                .update(cx, |editor, cx| {
                    editor.set_find_state(
                        ev_view_editor::find::State {
                            query: "draft".into(),
                            visible: true,
                        },
                        cx,
                    );
                });
            view.set_file_preview(true, cx);
            assert_eq!(
                view.files
                    .rendered
                    .as_ref()
                    .unwrap()
                    .read(cx)
                    .find_state()
                    .query,
                "draft"
            );
        });
        cx.run_until_parked();
        view.update(cx, |view, cx| {
            view.files
                .rendered
                .as_ref()
                .unwrap()
                .update(cx, |preview, cx| {
                    preview.set_find_state(
                        ev_view_editor::find::State {
                            query: "missing".into(),
                            visible: true,
                        },
                        cx,
                    );
                });
            view.set_file_preview(false, cx);
            assert_eq!(
                view.files.editor.as_ref().unwrap().read(cx).find_state(),
                ev_view_editor::find::State {
                    query: "missing".into(),
                    visible: true
                }
            );
        });
    }

    #[test]
    fn head_refresh_preserves_dirty_draft_version_and_origin() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        let (client, worker) = server(&FileContent {
            path: "a.rs".into(),
            content: "external disk".into(),
            version: "external-v".into(),
            git_head: Some("new committed HEAD".into()),
        });
        view.update(&mut cx, |v, cx| {
            let target = v.files.target.as_mut().unwrap();
            target.client = client;
            target.machine = "remote".into();
            target.session = "origin".into();
            v.exploring.files = false;
            v.refresh_visible_explorer(cx);
        });
        cx.run_until_parked();
        assert!(
            worker
                .join()
                .unwrap()
                .starts_with("GET /v1/sessions/origin/file?path=a.rs")
        );
        view.read_with(&cx, |v, cx| {
            let editor = v.files.editor.as_ref().unwrap().read(cx);
            assert_eq!(editor.text(), "draft");
            assert_eq!(editor.git_head(), Some("new committed HEAD"));
            assert!(editor.dirty());
            assert_eq!(v.files.version, "v1");
        });
    }

    #[test]
    fn stale_head_refresh_cannot_overwrite_a_new_origin_or_buffer() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        let (client, worker) = server(&FileContent {
            path: "a.rs".into(),
            content: "stale".into(),
            version: "stale".into(),
            git_head: Some("stale HEAD".into()),
        });
        view.update(&mut cx, |v, cx| {
            v.files.target.as_mut().unwrap().client = client;
            v.refresh_file_git_head(cx);
            v.files.generation += 1;
            v.files
                .editor
                .as_ref()
                .unwrap()
                .update(cx, |e, cx| e.set_git_head(Some("current HEAD".into()), cx));
        });
        cx.run_until_parked();
        worker.join().unwrap();
        view.read_with(&cx, |v, cx| {
            let editor = v.files.editor.as_ref().unwrap().read(cx);
            assert_eq!(editor.git_head(), Some("current HEAD"));
            assert_eq!(editor.text(), "draft");
            assert!(editor.dirty());
        });
    }

    #[test]
    fn blocked_open_does_not_change_presentation() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        view.update(&mut cx, |view, cx| {
            view.files.visible = false;
            view.open_changes(cx);
            let mut target = view.files.target.clone().unwrap();
            target.path = "other.rs".into();
            view.open_target(target, &OpenFrom::Workspace, false, cx);
            assert!(!view.files.visible);
            assert!(view.changing.open());
            assert!(view.dirty_file(cx));
        });
    }

    #[test]
    fn vim_quit_refuses_dirty_and_force_quit_returns_to_conversation() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        emit_file(&view, FileEditorEvent::Quit, &mut cx);
        view.read_with(&cx, |v, cx| {
            assert!(v.files.visible);
            assert!(v.dirty_file(cx));
            assert!(v.files.notice.contains("Unsaved"));
            assert!(v.files.discard.is_none());
        });
        emit_file(&view, FileEditorEvent::ForceQuit, &mut cx);
        view.read_with(&cx, |v, _| {
            assert!(!v.files.visible);
            assert!(!v.changing.open());
            assert!(v.files.editor.is_none());
        });
    }

    #[test]
    fn vim_clean_quit_returns_even_when_opened_from_changes() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        view.update(&mut cx, |v, cx| {
            v.close_changes(cx);
            v.files
                .editor
                .as_ref()
                .unwrap()
                .update(cx, |e, cx| e.saved("draft".into(), cx));
        });
        emit_file(&view, FileEditorEvent::Quit, &mut cx);
        view.read_with(&cx, |v, _| {
            assert!(!v.files.visible);
            assert!(!v.changing.open());
        });
    }

    #[test]
    fn vim_save_quit_closes_only_the_saved_buffer() {
        for typing in [false, true] {
            let mut cx = ev_gui::TestAppContext::single();
            let view = view(&mut cx);
            let (client, worker) = server(&FileContent {
                git_head: None,
                path: "a.rs".into(),
                content: "draft".into(),
                version: "v2".into(),
            });
            view.update(&mut cx, |v, _| {
                v.files.target.as_mut().unwrap().client = client;
            });
            let editor = view.read_with(&cx, |v, _| v.files.editor.clone().unwrap());
            editor.update(&mut cx, |_, cx| cx.emit(FileEditorEvent::SaveAndQuit));
            if typing {
                editor.update(&mut cx, |e, cx| e.replace("newer typing".into(), 1, cx));
            }
            cx.run_until_parked();
            worker.join().unwrap();
            view.read_with(&cx, |v, cx| {
                assert_eq!(v.files.visible, typing);
                assert_eq!(v.dirty_file(cx), typing);
                if typing {
                    assert!(v.files.notice.contains("newer"));
                }
            });
        }
    }

    #[test]
    fn failed_save_quit_keeps_editor_and_does_not_arm_later_saves() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        emit_file(&view, FileEditorEvent::SaveAndQuit, &mut cx);
        view.read_with(&cx, |v, cx| {
            assert!(v.files.visible);
            assert!(v.dirty_file(cx));
            assert!(v.files.notice.contains("save failed"));
        });
        let (client, worker) = server(&FileContent {
            git_head: None,
            path: "a.rs".into(),
            content: "draft".into(),
            version: "v2".into(),
        });
        view.update(&mut cx, |v, cx| {
            v.files.target.as_mut().unwrap().client = client;
            v.save_file(cx);
        });
        cx.run_until_parked();
        worker.join().unwrap();
        view.read_with(&cx, |v, cx| {
            assert!(v.files.visible);
            assert!(!v.dirty_file(cx));
        });
    }

    #[ev_gui::test]
    fn loaded_read_file_location_navigates_again(cx: &mut ev_gui::TestAppContext) {
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.files.target.as_mut().unwrap().path = "README.md".into();
            view.loaded_file(
                FileContent {
                    git_head: None,
                    path: "README.md".into(),
                    content: "one\ntwo\nthree\n".into(),
                    version: "v1".into(),
                },
                1,
                cx,
            );
            let editor = view.files.editor.clone().unwrap();
            view.open_card_file(Key::top(0, 0), "README.md", 2, cx);
            assert_eq!(view.files.target.as_ref().unwrap().line, 2);
            assert_eq!(editor.read(cx).cursor_line(), 2);
            view.files.visible = false;
            view.open_card_file(Key::top(0, 0), "README.md", 3, cx);
            assert_eq!(view.files.target.as_ref().unwrap().line, 3);
            assert_eq!(editor.read(cx).cursor_line(), 3);
            assert_eq!(view.files.editor.as_ref(), Some(&editor));
            assert!(!view.files.preview);
        });
    }

    #[ev_gui::test]
    fn refresh_retargets_dirty_file(cx: &mut ev_gui::TestAppContext) {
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
        let mut cx = ev_gui::TestAppContext::single();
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
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        let (client, worker) = server(&FileContent {
            git_head: None,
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
                .starts_with("PUT /v1/sessions/session/file")
        );
        view.read_with(&cx, |v, cx| {
            assert!(v.dirty_file(cx));
            assert_eq!(v.files.version, "v1");
            assert!(v.files.notice.contains("may have completed"));
            assert!(v.files.operation == Operation::Idle);
        });
    }

    fn server(file: &FileContent) -> (Client, std::thread::JoinHandle<String>) {
        server_reads(file, 1)
    }

    fn server_reads(file: &FileContent, count: usize) -> (Client, std::thread::JoinHandle<String>) {
        server_responses(vec![serde_json::to_string(file).unwrap(); count])
    }

    fn server_responses(responses: Vec<String>) -> (Client, std::thread::JoinHandle<String>) {
        use std::io::{BufRead, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let worker = std::thread::spawn(move || {
            let mut requests = String::new();
            for response in responses {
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
                requests.push_str(&request);
            }
            requests
        });
        (client, worker)
    }

    #[test]
    fn skill_navigation_refuses_dirty_and_inflight_drafts_without_switching_scope() {
        let mut cx = ev_gui::TestAppContext::single();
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
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        let location = "/installed/a skill/SKILL.md";
        let file = FileContent {
            git_head: None,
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
            "PUT /v1/sessions/delegated/skill/file?skill=%2Finstalled%2Fa%20skill%2FSKILL.md HTTP/1.1"
        ));
    }

    #[test]
    fn explorer_file_uses_retained_skill_origin_after_delegation_disappears() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        let file = FileContent {
            git_head: None,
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

    #[test]
    fn planning_probe_preserves_dirty_editor_target_and_operation() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        let file = FileContent {
            git_head: None,
            path: ".ev.local/plans/session.md".into(),
            content: "# Draft".into(),
            version: "plan-v1".into(),
        };
        let (client, worker) = server(&file);
        let generation = view.update(&mut cx, |v, cx| {
            assert!(v.dirty_file(cx));
            v.client = client;
            v.transcript.state.planning = Some(ev_protocol::PlanningState {
                proposal: None,
                enabled: false,
                path: file.path.clone(),
            });
            v.files.operation = Operation::Save;
            let generation = v.files.generation;
            v.refresh_plan(cx);
            generation
        });
        cx.run_until_parked();
        assert!(
            worker
                .join()
                .unwrap()
                .contains("/file?path=.ev.local%2Fplans%2Fsession.md")
        );
        view.read_with(&cx, |v, cx| {
            assert_eq!(v.files.generation, generation);
            assert!(v.files.operation == Operation::Save);
            assert_eq!(v.files.target.as_ref().unwrap().path, "a.rs");
            assert_eq!(v.files.editor.as_ref().unwrap().read(cx).text(), "draft");
            assert_eq!(v.files.version, "v1");
            assert!(v.dirty_file(cx));
        });
    }

    #[ev_gui::test]
    fn inspector_plan_draft_opens_editor_after_planning_ends_with_a_goal(
        cx: &mut ev_gui::TestAppContext,
    ) {
        let path = ".ev.local/plans/session.md";
        let file = FileContent {
            git_head: None,
            path: path.into(),
            content: "# Draft".into(),
            version: "v2".into(),
        };
        let (client, worker) = server_reads(&file, 2);
        let (view, cx) = cx.add_window_view(move |_, cx| {
            let mut view = crate::session::closed_view("machine", "session", cx);
            view.client = client;
            let events = [
                serde_json::json!({"type":"session","session":{"id":"session","cwd":"/work"}}),
                serde_json::json!({"type":"planning","planning":{"enabled":true,"client":"viewer"}}),
                serde_json::json!({"type":"planning","planning":{"enabled":false,"client":"viewer"}}),
                serde_json::json!({"type":"live"}),
            ].into_iter().enumerate().map(|(index, mut value)| {
                value["seq"] = (index as u64 + 1).into();
                value["time"] = "2026-10-18T12:00:00Z".into();
                crate::feed::Followed::Signal(ev_client::Signal::Event(Box::new(serde_json::from_value(value).unwrap())))
            }).collect();
            view.apply(events, cx);
            assert!(view.transcript.state.plan.is_none());
            view.transcript.state.goal = Some(ev_protocol::Goal::set(&ev_protocol::GoalChange {
                objective: "Implement the draft".into(), ..Default::default()
            }, 10));
            view
        });
        cx.simulate_resize(ev_gui::size(ev_gui::px(900.), ev_gui::px(800.)));
        cx.run_until_parked();
        cx.update(|window, cx| window.draw(cx).clear());
        let link = cx
            .debug_bounds("inspector-plan-draft")
            .expect("the inspector exposes its known draft without progress steps");
        cx.simulate_click(link.center(), ev_gui::Modifiers::default());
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
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        let path = ".ev.local/plans/session.md";
        let file = FileContent {
            git_head: None,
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
                proposal: None,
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
        let mut cx = ev_gui::TestAppContext::single();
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
    fn session_journal_reports_pod_explorer_boundary() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        view.update(&mut cx, |v, cx| {
            v.transcript.state.session.pod = Some(ev_protocol::SessionPod::default());
            v.open_session_journal(cx);
            assert!(v.notice.as_deref().unwrap().contains("outside this pod"));
            assert!(v.files.pending.is_none());
            assert!(v.dirty_file(cx));
        });
    }

    #[test]
    fn session_journal_resolution_failure_is_visible_without_a_file() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        let (client, worker) = server_responses(vec![serde_json::json!({"api":4}).to_string()]);
        view.update(&mut cx, |v, cx| {
            v.client = client;
            v.files.visible = false;
            v.open_session_journal(cx);
        });
        cx.run_until_parked();
        assert!(worker.join().unwrap().starts_with("GET /v1/info HTTP/1.1"));
        view.read_with(&cx, |v, cx| {
            assert!(v.notice.as_deref().unwrap().contains("did not report"));
            assert!(v.dirty_file(cx));
        });
    }

    #[test]
    fn session_journal_preserves_dirty_draft() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        let (client, worker) = server_responses(vec![
            serde_json::json!({
                "api":4,"sessions_directory":"/custom/sessions"
            })
            .to_string(),
        ]);
        view.update(&mut cx, |v, cx| {
            v.client = client;
            v.open_session_journal(cx);
        });
        cx.run_until_parked();
        worker.join().unwrap();
        view.read_with(&cx, |v, cx| {
            assert!(v.dirty_file(cx));
            assert_eq!(v.files.editor.as_ref().unwrap().read(cx).text(), "draft");
            assert!(v.files.pending.is_none());
            assert!(v.files.notice.contains("Save or explicitly discard"));
        });
    }

    #[test]
    fn session_journal_opens_as_regular_remote_file() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        let path = "/custom state/sessions/session.jsonl";
        let file = FileContent {
            git_head: None,
            path: path.into(),
            content: "{\"type\":\"session\"}\n".into(),
            version: "journal-version".into(),
        };
        let (client, worker) = server_responses(vec![
            serde_json::json!({"api":4,"sessions_directory":"/custom state/sessions"}).to_string(),
            serde_json::to_string(&file).unwrap(),
        ]);
        view.update(&mut cx, |v, cx| {
            v.client = client;
            v.machine = "remote".into();
            v.transcript.state.session.cwd = "/workspace".into();
            v.files
                .editor
                .as_ref()
                .unwrap()
                .update(cx, |e, cx| e.saved("draft".into(), cx));
            v.open_session_journal(cx);
        });
        cx.run_until_parked();
        let requests = worker.join().unwrap();
        assert!(requests.starts_with("GET /v1/info HTTP/1.1"));
        assert!(requests.contains("GET /v1/sessions/session/file?path=%2Fcustom%20state%2Fsessions%2Fsession.jsonl HTTP/1.1"));
        view.read_with(&cx, |v, cx| {
            let target = v.files.target.as_ref().unwrap();
            assert_eq!(target.machine, "remote");
            assert_eq!(target.path, path);
            assert!(v.files.visible);
            assert!(!v.files.preview);
            assert_eq!(
                v.files.editor.as_ref().unwrap().read(cx).text(),
                file.content
            );
            assert!(!v.dirty_file(cx));
        });
    }

    #[test]
    fn asynchronous_open_uses_session_relative_request() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        let file = FileContent {
            git_head: None,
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
    fn outside_file_load_and_save_keep_origin_and_absolute_path() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        let file = FileContent {
            git_head: None,
            path: "/outside/a b.rs".into(),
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
            v.open_file(Key::child((2, 3), 0, 0), "/outside/a b.rs", 1, cx);
        });
        cx.run_until_parked();
        assert!(worker.join().unwrap().starts_with(
            "GET /v1/sessions/child-session/file?path=%2Foutside%2Fa%20b.rs HTTP/1.1"
        ));
        let (client, worker) = server(&file);
        view.update(&mut cx, |v, cx| {
            let target = v.files.target.as_mut().unwrap();
            assert_eq!(target.machine, "remote-machine");
            assert_eq!(target.session, "child-session");
            assert_eq!(target.path, "/outside/a b.rs");
            target.client = client;
            v.files
                .editor
                .as_ref()
                .unwrap()
                .update(cx, |e, cx| e.replace("edited".into(), 1, cx));
            v.save_file(cx);
        });
        cx.run_until_parked();
        let request = worker.join().unwrap();
        assert!(request.starts_with("PUT /v1/sessions/child-session/file HTTP/1.1"));
        assert!(request.contains("\"path\":\"/outside/a b.rs\""));
        assert!(request.contains("\"version\":\"remote-v\""));
        assert!(request.contains("\"content\":\"edited\""));
    }

    #[test]
    fn child_file_reference_keeps_remote_machine_and_session_authority() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        let file = FileContent {
            git_head: Some("remote HEAD".into()),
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
        view.read_with(&cx, |v, cx| {
            let editor = v.files.editor.as_ref().unwrap().read(cx);
            assert_eq!(editor.git_head(), Some("remote HEAD"));
            let target = v.files.target.as_ref().unwrap();
            assert_eq!(target.machine, "remote-machine");
            assert_eq!(target.session, "child-session");
            assert_eq!(
                v.file_tab(cx).unwrap().absolute_path.as_deref(),
                Some("/remote/a.rs")
            );
            assert_eq!(v.files.version, "remote-v");
        });
    }

    #[test]
    fn saved_snapshot_advances_baseline_without_replacing_concurrent_typing() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        let file = FileContent {
            git_head: None,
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
        assert!(request.starts_with("PUT /v1/sessions/session/file HTTP/1.1"));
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
        let mut cx = ev_gui::TestAppContext::single();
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
        let mut cx = ev_gui::TestAppContext::single();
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
        let mut cx = ev_gui::TestAppContext::single();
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
        let mut cx = ev_gui::TestAppContext::single();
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
        let mut cx = ev_gui::TestAppContext::single();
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
    fn closing_a_file_returns_to_conversation_from_changes() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        view.update(&mut cx, |v, cx| {
            v.files.visible = false;
            v.open_changes(cx);
            v.resume_file(cx);
            assert!(!v.changing.open());
            v.finish_file(Discard::Close, true, cx);
            assert!(!v.changing.open());
        });
    }

    #[test]
    fn leaving_changes_for_a_file_stops_following_what_only_it_wanted() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        view.update(&mut cx, |v, cx| {
            v.files.visible = false;
            let _hold = v.stage_inline_child(cx);
            v.resume_file(cx);
            assert!(v.children.is_empty());
            let _hold = v.stage_inline_child(cx);
            v.finish_file(Discard::Close, true, cx);
            assert!(v.children.is_empty());
        });
    }

    #[test]
    fn markdown_open_intent_switches_modes_without_replacing_a_dirty_editor() {
        let mut cx = ev_gui::TestAppContext::single();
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
        let mut cx = ev_gui::TestAppContext::single();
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
            v.open_card_file(Key::top(0, 0), "README.md", 3, cx);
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
            v.open_card_file(Key::top(0, 0), "README.md", 2, cx);
            assert_eq!(v.files.target.as_ref().unwrap().line, 2);
        });
    }

    #[test]
    fn changed_file_preserves_dirty_replacement_and_inflight_protections() {
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        view.update(&mut cx, |v, cx| {
            let editor = v.files.editor.clone().unwrap();
            v.open_card_file(Key::top(0, 0), "other.md", 3, cx);
            assert!(v.files.pending.is_none());
            assert_eq!(v.files.target.as_ref().unwrap().path, "a.rs");
            assert_ne!(v.files.notice, "");
            for operation in [Operation::Load, Operation::Save, Operation::Claim] {
                v.files.operation = operation;
                v.open_card_file(Key::top(0, 0), "a.rs", 3, cx);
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
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        let file = FileContent {
            git_head: None,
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
            v.open_card_file(Key::child((2, 3), 0, 0), "/remote/docs/change.md", 3, cx);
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
        let mut cx = ev_gui::TestAppContext::single();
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
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        let file = FileContent {
            git_head: None,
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
            let mut cx = ev_gui::TestAppContext::single();
            let view = view(&mut cx);
            let file = FileContent {
                git_head: None,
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
        let mut cx = ev_gui::TestAppContext::single();
        let view = view(&mut cx);
        let file = FileContent {
            git_head: None,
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
        let mut cx = ev_gui::TestAppContext::single();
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

    impl ev_gui::Render for FileSession {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }

    #[ev_gui::test]
    fn managed_markdown_preview_paints_its_document(cx: &mut ev_gui::TestAppContext) {
        struct FileSurface(Entity<SessionView>);
        impl ev_gui::Render for FileSurface {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.read(cx).file_surface())
            }
        }
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.workbench_mode(false, cx);
            view.set_file_focused(true, cx);
            view.files.target.as_mut().unwrap().path = "README.md".into();
            view.files.editor.as_ref().unwrap().update(cx, |editor, cx| {
                editor.replace(
                    format!("# Recipe matching\n\nDraft contract.\n\n```mermaid\nflowchart LR\n  A[Source] --> B[Consumer]\n```\n\n{}", "More detail.\n\n".repeat(100)),
                    1,
                    cx,
                );
            });
        });
        let (_, cx) = cx.add_window_view(|_, _| FileSurface(view.clone()));
        cx.run_until_parked();
        view.update(cx, SessionView::toggle_file_preview);
        cx.run_until_parked();
        for _ in 0..2 {
            cx.update(|window, cx| window.draw(cx).clear());
            let pane = cx.debug_bounds("file-pane").unwrap();
            let block = cx
                .debug_bounds("preview-block-0")
                .expect("nonempty draft must paint");
            assert!(block.size.height > ev_gui::px(0.));
            assert!(block.top() >= pane.top() && block.bottom() <= pane.bottom());
        }
    }

    #[ev_gui::test]
    fn managed_file_completion_does_not_steal_newer_surface_focus(cx: &mut ev_gui::TestAppContext) {
        struct FileSurface(Entity<SessionView>);
        impl ev_gui::Render for FileSurface {
            fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(self.0.read(cx).file_surface())
            }
        }
        let view = view(cx);
        view.update(cx, |view, cx| {
            view.workbench_mode(false, cx);
            view.set_file_focused(true, cx);
        });
        let (_, cx) = cx.add_window_view(|_, _| FileSurface(view.clone()));
        cx.run_until_parked();
        let other = cx.update(|_, cx| cx.focus_handle());
        view.update(cx, |view, cx| {
            view.set_file_focused(false, cx);
            // apply a successful load after the reader has selected another surface.
            view.loaded_file(
                FileContent {
                    path: "a.rs".into(),
                    content: "loaded".into(),
                    version: "v2".into(),
                    git_head: None,
                },
                4,
                cx,
            );
        });
        cx.update(|window, _| other.focus(window));
        cx.run_until_parked();
        cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear();
            assert!(other.is_focused(window));
        });
        view.update(cx, |view, cx| view.set_file_focused(true, cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            assert!(!other.is_focused(window));
            let editor = view.read(cx).file_editor().unwrap();
            assert!(ev_gui::Focusable::focus_handle(editor.read(cx), cx).is_focused(window));
            assert_eq!(editor.read(cx).text(), "loaded");
        });
    }

    #[ev_gui::test]
    fn file_center_hides_composer_and_navigation_preserves_the_draft(
        cx: &mut ev_gui::TestAppContext,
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
        view.update(cx, |v, cx| {
            assert!(v.close_overlay(cx));
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("session-composer").is_some());
        view.read_with(cx, |v, cx| {
            assert!(!v.files.visible);
            assert!(v.dirty_file(cx));
        });
        let resume = cx.debug_bounds("file-resume").unwrap().center();
        cx.simulate_click(resume, ev_gui::Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("file-pane").is_some());
        view.read_with(cx, |v, cx| {
            assert!(v.files.visible);
            assert!(v.dirty_file(cx));
        });
    }

    #[ev_gui::test]
    fn preview_edit_and_narrow_controls_retain_the_live_draft(cx: &mut ev_gui::TestAppContext) {
        cx.update(|cx| cx.bind_keys(crate::file_editor::bindings()));
        let view = view(cx);
        view.update(cx, |v, cx| {
            v.surface_mode(true, true, cx);
            let target = v.files.target.as_mut().unwrap();
            target.path = format!(
                "{}/{}.MD",
                "long-directory/".repeat(20),
                "long-filename".repeat(20)
            );
            target.machine = "a-long-remote-machine-name".into();
            target.session = "1234567890abcdef1234567890abcdef".into();
        });
        let (_, cx) = cx.add_window_view(|_, _| FileSession(view.clone()));
        for width in [1000., 680., 480., 360., 240.] {
            cx.simulate_resize(ev_gui::size(ev_gui::px(width), ev_gui::px(500.)));
            cx.run_until_parked();
            let pane = cx.debug_bounds("file-pane").unwrap();
            // the editor's status bar spans the pane under the text.
            let footer = view.read_with(cx, |v, cx| {
                v.files.editor.as_ref().unwrap().read(cx).footer_bounds()
            });
            assert_eq!(
                footer.size.width,
                pane.size.width,
                "pane {pane:?}; footer {footer:?}; wrapper {:?}; launcher {:?}",
                cx.debug_bounds("footer-wrapper"),
                cx.debug_bounds("open-document-find")
            );
            assert_eq!(footer.bottom(), pane.bottom());
            for control in [
                "file-header",
                "file-back",
                "file-more",
                "file-close",
                "file-mode",
                "file-save",
            ] {
                assert!(
                    cx.debug_bounds(control).is_none(),
                    "removed toolbar control {control}"
                );
            }
        }
        cx.simulate_resize(ev_gui::size(ev_gui::px(1000.), ev_gui::px(500.)));
        cx.run_until_parked();
        view.update(cx, SessionView::toggle_file_preview);
        cx.run_until_parked();
        let first = view.read_with(cx, |v, _| {
            assert!(v.files.preview);
            v.files.rendered.as_ref().unwrap().entity_id()
        });
        view.update(cx, SessionView::toggle_file_preview);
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
        view.update(cx, SessionView::toggle_file_preview);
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

    #[ev_gui::test]
    fn command_shift_v_toggles_markdown_preview_like_its_control(cx: &mut ev_gui::TestAppContext) {
        let shortcuts = crate::shortcuts::bindings(&std::collections::BTreeMap::default());
        cx.update(|cx| cx.bind_keys(shortcuts));
        let view = view(cx);
        view.update(cx, |v, cx| {
            v.surface_mode(true, true, cx);
            v.files.target.as_mut().unwrap().path = "docs/README.md".into();
        });
        let (_, cx) = cx.add_window_view(|_, _| FileSession(view.clone()));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let editor = view.read(cx).files.editor.clone().unwrap();
            editor.read(cx).focus(window, cx);
        });
        cx.simulate_keystrokes("cmd-shift-v");
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(v.files.preview));
        // preview takes the focus; the same keys return to the editor.
        cx.simulate_keystrokes("cmd-shift-v");
        cx.run_until_parked();
        view.read_with(cx, |v, cx| {
            assert!(!v.files.preview);
            assert_eq!(v.files.editor.as_ref().unwrap().read(cx).text(), "draft");
        });
        // only Markdown has a preview.
        view.update(cx, |v, _| {
            v.files.target.as_mut().unwrap().path = "src/main.rs".into();
        });
        cx.simulate_keystrokes("cmd-shift-v");
        cx.run_until_parked();
        view.read_with(cx, |v, _| assert!(!v.files.preview));
    }

    #[ev_gui::test]
    fn preview_keeps_unsaved_file_identity_without_the_editor(cx: &mut ev_gui::TestAppContext) {
        let view = view(cx);
        view.update(cx, |v, cx| {
            v.files.target.as_mut().unwrap().path = "docs/README.md".into();
            v.set_file_preview(true, cx);
        });
        let (_, cx) = cx.add_window_view(|_, _| FileSession(view.clone()));
        cx.run_until_parked();
        view.read_with(cx, |v, cx| assert!(v.file_tab(cx).unwrap().dirty));
        view.read_with(cx, |v, _| assert!(v.files.preview));
    }

    #[ev_gui::test]
    fn first_edit_shows_modified_without_a_session_notify(cx: &mut ev_gui::TestAppContext) {
        let view = view(cx);
        view.update(cx, |v, cx| {
            let editor = v.files.editor.clone().unwrap();
            editor.update(cx, |editor, cx| editor.saved("draft".into(), cx));
        });
        let (_, cx) = cx.add_window_view(|_, _| FileSession(view.clone()));
        cx.run_until_parked();
        view.read_with(cx, |v, cx| assert!(!v.file_tab(cx).unwrap().dirty));
        let focus = view.read_with(cx, |v, _| v.files.editor.clone().unwrap());
        cx.update(|window, cx| focus.read(cx).focus(window, cx));
        cx.simulate_keystrokes("i");
        cx.simulate_input("x");
        cx.run_until_parked();
        view.read_with(cx, |v, cx| assert!(v.file_tab(cx).unwrap().dirty));
    }

    #[test]
    fn failed_async_save_retains_draft_and_version() {
        let mut cx = ev_gui::TestAppContext::single();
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
