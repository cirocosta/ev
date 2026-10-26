//! New sessions while their server prepares them: a page where the
//! reader writes the first message at once, and the request behind it,
//! which the reader retries under one ID (a corrected directory takes a
//! new one), or discards. Nothing here deletes what a server made.

use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ev_client::{Client, Create, SessionInfo};
use ev_protocol::Input;
use gpui::{
    App, Context, Entity, EventEmitter, Focusable, Subscription, Window, div, prelude::*, px,
};

use super::{Page, Root};
use crate::cards::{link_button, window_bar};
use crate::composer;
use crate::editor::{Editor, EditorEvent};
use crate::theme;

#[path = "starting_origin.rs"]
mod origin;

/// What a setup does now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    Running,
    /// The session exists; its first message is on its way.
    Sending,
    /// The session exists, out of sight; the draft waits for the reader.
    Ready,
    Failed,
    /// Cancelled by the reader; a retry continues under the same ID.
    Stopped,
}

/// What the page asks of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Action {
    Retry,
    Cancel,
    Discard,
    DraftClosed,
}

/// What a setup asks the server for.
#[derive(Clone)]
pub(super) enum Plan {
    /// A session in a directory.
    Plain(Create),
    Volume {
        create: Create,
        inputs: Vec<ev_protocol::VolumeInput>,
        request: Option<Box<ev_client::VolumeSessionCreate>>,
    },
}

/// A new session on its way, under the ID the server will give it.
pub(super) struct Setup {
    /// The setup's key: the first request's session ID.
    pub(super) id: String,
    pub(super) title: String,
    pub(super) state: State,
    pub(super) view: Entity<Starting>,
    machine: String,
    client: Client,
    plan: Plan,
    /// The session the server made.
    session: Option<String>,
    origin: Option<crate::session::initial::Origin>,
    /// The running attempt's flag; set, it stops the attempt at its next
    /// step.
    cancel: Option<Arc<AtomicBool>>,
}

impl Drop for Setup {
    fn drop(&mut self) {
        if let Some(cancel) = &self.cancel {
            cancel.store(true, Ordering::Relaxed);
        }
    }
}

/// The page of a session in setup: what setup does, and a box for the
/// first message.
pub(super) struct Starting {
    pub(super) editor: Entity<Editor>,
    composer: Option<Entity<crate::session::SessionView>>,
    /// The directory of a plain setup, which the reader may correct
    /// while `path_open`.
    path: Option<Entity<Editor>>,
    /// Whether the request failed before a session existed, so a retry
    /// may go to another directory.
    path_open: bool,
    title: String,
    state: State,
    /// What setup does now, or why it stopped.
    status: String,
    /// The first message, sent with its id once the session exists.
    queued: Option<Input>,
    draft: Option<crate::draft_editor::Surface>,
    focus_composer: bool,
    focus_draft: bool,
    _editors: Vec<Subscription>,
}

impl EventEmitter<Action> for Starting {}

impl Starting {
    fn new(title: String, path: Option<&str>, cx: &mut Context<Self>) -> Self {
        Self::with_composer(title, path, None, cx)
    }

    fn with_composer(
        title: String,
        path: Option<&str>,
        composer: Option<Entity<crate::session::SessionView>>,
        cx: &mut Context<Self>,
    ) -> Self {
        let editor = match &composer {
            Some(view) => view.read(cx).composer_editor(),
            None => cx.new(|cx| Editor::new("Write the first message", cx).composer()),
        };
        let mut subscriptions = Vec::new();
        if composer.is_none() {
            subscriptions.push(cx.subscribe(&editor, |view, _, event, cx| match event {
                EditorEvent::Send | EditorEvent::Queue => view.queue(cx),
                EditorEvent::EditDraft => view.edit_draft(cx),
                _ => {}
            }));
        }
        let path = path.map(|path| {
            let field = cx.new(|cx| {
                let mut field = Editor::new("/path/to/directory or ~/path", cx).single_line();
                field.set_text(path, cx);
                field
            });
            subscriptions.push(cx.subscribe(&field, |_, _, event, cx| {
                if matches!(event, EditorEvent::Send) {
                    cx.emit(Action::Retry);
                }
            }));
            field
        });
        Self {
            editor,
            composer,
            path,
            path_open: false,
            title,
            state: State::Running,
            status: String::new(),
            queued: None,
            draft: None,
            focus_composer: false,
            focus_draft: false,
            _editors: subscriptions,
        }
    }

    /// Focuses the directory while the reader may correct it and has not
    /// begun the first message; else the box.
    pub(super) fn focus(&self, window: &mut Window, cx: &App) {
        if let Some(composer) = &self.composer {
            composer.read(cx).focus_box(window, cx);
            return;
        }
        if let Some(draft) = &self.draft {
            draft.focus(window, cx);
            return;
        }
        let editor = match self.path_field() {
            Some(path) if self.editor.read(cx).text().is_empty() => path,
            _ => &self.editor,
        };
        editor.read(cx).focus_handle(cx).focus(window);
    }

    pub(super) fn editing_draft(&self, cx: &App) -> bool {
        self.draft.is_some()
            || self
                .composer
                .as_ref()
                .is_some_and(|view| view.read(cx).editing_draft())
    }

    pub(super) fn close_draft(&mut self, cx: &mut Context<Self>) -> bool {
        if let Some(composer) = &self.composer {
            return composer.update(cx, crate::session::SessionView::close_draft);
        }
        let Some(draft) = &self.draft else {
            return false;
        };
        draft.close(cx);
        true
    }

    fn edit_draft(&mut self, cx: &mut Context<Self>) {
        if self.draft.is_none() {
            self.draft = crate::draft_editor::Surface::open(&self.editor, cx, |view, cx| {
                view.draft = None;
                view.focus_composer = true;
                cx.emit(Action::DraftClosed);
                cx.notify();
            });
            self.focus_draft = self.draft.is_some();
        }
        cx.notify();
    }

    fn set(&mut self, state: State, status: &str, cx: &mut Context<Self>) {
        self.state = state;
        self.path_open &= state == State::Failed;
        status.clone_into(&mut self.status);
        cx.notify();
    }

    fn path_field(&self) -> Option<&Entity<Editor>> {
        self.path.as_ref().filter(|_| self.path_open)
    }

    /// The directory the reader left in the field, while they may
    /// correct it.
    fn edited_path(&self, cx: &App) -> Option<String> {
        Some(self.path_field()?.read(cx).text().to_owned())
    }

    fn retitle(&mut self, title: &str, cx: &mut Context<Self>) {
        title.clone_into(&mut self.title);
        cx.notify();
    }

    /// Whether quitting would lose what the reader wrote here.
    pub(super) fn holds_text(&self, cx: &App) -> bool {
        self.queued.is_some()
            || !self.editor.read(cx).text().trim().is_empty()
            || self.draft.as_ref().is_some_and(|draft| draft.dirty(cx))
            || self
                .composer
                .as_ref()
                .is_some_and(|view| view.read(cx).initial_has_work(cx))
    }

    /// Hands over the queued message and the draft.
    fn take(&mut self, cx: &mut Context<Self>) -> (Option<Input>, String) {
        if self.composer.is_some() {
            return (self.queued.take(), String::new());
        }
        let draft = self.editor.read(cx).text().to_owned();
        self.editor.update(cx, |e, cx| e.set_text("", cx));
        (self.queued.take(), draft)
    }

    /// Queues what the box holds as the first message; while one waits,
    /// the box keeps the next draft.
    fn queue(&mut self, cx: &mut Context<Self>) {
        let text = self.editor.read(cx).text().trim().to_string();
        if self.queued.is_some() || text.is_empty() {
            return;
        }
        self.queued = Some(Input {
            id: ev_client::new_input_id(),
            text,
            mode: ev_protocol::QUEUE.into(),
            ..Input::default()
        });
        self.editor.update(cx, |e, cx| e.set_text("", cx));
        cx.notify();
    }

    /// Takes the queued message back into the box, above the draft.
    fn edit_queued(&mut self, cx: &mut Context<Self>) {
        let Some(input) = self.queued.take() else {
            return;
        };
        let text = composer::stack(&input.text, self.editor.read(cx).text());
        self.editor.update(cx, |e, cx| e.set_text(&text, cx));
        cx.notify();
    }

    fn actions(&self, cx: &mut Context<Self>) -> gpui::Div {
        let button = |id: &'static str, label: &'static str, action: Action| {
            link_button(id)
                .text_xs()
                .child(label)
                .on_click(cx.listener(move |_, _, _, cx| cx.emit(action)))
        };
        let row = div().flex().items_center().gap_1().mx(px(-4.));
        match self.state {
            State::Running => row.child(button("setup-cancel", "Cancel", Action::Cancel)),
            State::Sending | State::Ready => row,
            State::Failed | State::Stopped => row
                .child(button("setup-retry", "Retry", Action::Retry))
                .child(button("setup-discard", "Discard", Action::Discard)),
        }
    }

    fn queued_row(&self, cx: &mut Context<Self>) -> Option<gpui::Div> {
        let input = self.queued.as_ref()?;
        Some(
            div()
                .flex()
                .items_center()
                .h(px(24.))
                .px_2()
                .text_xs()
                .child(
                    div()
                        .size(px(6.))
                        .flex_none()
                        .rounded_full()
                        .bg(theme::accent()),
                )
                .child(div().ml_2().text_color(theme::muted()).child("Queued"))
                .child(
                    div()
                        .ml_2()
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_color(theme::faint())
                        .child(input.text.lines().next().unwrap_or_default().to_string()),
                )
                .when(
                    self.state != State::Sending && self.composer.is_none(),
                    |row| {
                        row.child(
                            link_button("setup-edit-queued")
                                .child("Edit")
                                .on_click(cx.listener(|view, _, _, cx| view.edit_queued(cx))),
                        )
                    },
                ),
        )
    }
}

impl Render for Starting {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.focus_composer {
            self.focus_composer = false;
            self.editor.read(cx).focus_handle(cx).focus(window);
        }
        if let Some(draft) = &self.draft
            && self.focus_draft
        {
            self.focus_draft = false;
            draft.focus(window, cx);
        }
        let status = div()
            .text_sm()
            .text_color(if self.state == State::Failed {
                theme::danger()
            } else {
                theme::muted()
            })
            .child(self.status.clone());
        let hint = if self.queued.is_some() {
            "It is sent once the session is ready; the box keeps your next draft".to_string()
        } else {
            crate::shortcuts::hints::starting(cx)
        };
        let column = || div().w_full().max_w(px(theme::MEASURE)).flex().flex_col();
        let feed = div()
            .debug_selector(|| "setup-feed".into())
            .flex_1()
            .min_h_0()
            .overflow_hidden()
            .border_t_1()
            .border_color(theme::border())
            .px(px(theme::READING_INSET))
            .pt_8()
            .flex()
            .justify_center()
            .child(
                column()
                    .debug_selector(|| "setup-status-column".into())
                    .gap_1()
                    .child(status)
                    .children(self.path_field().map(|path| {
                        div()
                            .debug_selector(|| "setup-path".into())
                            .pt_2()
                            .pb_1()
                            .child(crate::routines::input(path, 32.))
                    }))
                    .child(self.actions(cx)),
            );
        let body = if let Some(composer) = &self.composer {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(feed)
                .child(composer::center(column().children(self.queued_row(cx))))
                .child(composer.clone())
                .into_any_element()
        } else if let Some(draft) = &self.draft {
            draft.split(feed.into_any_element(), cx)
        } else {
            div()
                .flex_1()
                .min_h_0()
                .flex()
                .flex_col()
                .child(feed)
                .child(composer::center(
                    column()
                        .debug_selector(|| "setup-composer-column".into())
                        .children(self.queued_row(cx))
                        .child(composer::field(&self.editor, window, cx))
                        .child(
                            div()
                                .pt_2()
                                .text_xs()
                                .text_color(theme::faint())
                                .child(hint),
                        ),
                ))
                .into_any_element()
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::ground())
            .text_color(theme::text())
            .child(
                window_bar("setup-bar", cx)
                    .text_sm()
                    .text_color(theme::muted())
                    .child(
                        div()
                            .debug_selector(|| "page-title".into())
                            .child(self.title.clone()),
                    ),
            )
            .child(body)
    }
}

/// The title of a setup of a session in `cwd` on `machine`.
fn plain_title(cwd: &str, machine: &str) -> String {
    format!("New session in {} on {machine}", super::project_name(cwd))
}

/// One attempt, off the window's thread: the plan with what it pinned,
/// and the session or why not.
fn attempt(
    client: &Client,
    plan: Plan,
    cancel: &AtomicBool,
    progress: &async_channel::Sender<String>,
) -> (Plan, Result<SessionInfo, String>) {
    // a cancelled attempt stops before each request it has not sent.
    let stopped = || cancel.load(Ordering::Relaxed);
    match plan {
        Plan::Plain(create) => {
            let created = if stopped() {
                Err(String::new())
            } else {
                client
                    .create(&create)
                    .map_err(|e| format!("Could not start the session: {e}"))
            };
            (Plan::Plain(create), created)
        }
        Plan::Volume {
            create,
            inputs,
            request,
        } => {
            if stopped() {
                return (
                    Plan::Volume {
                        create,
                        inputs,
                        request,
                    },
                    Err(String::new()),
                );
            }
            let request = match request.map_or_else(
                || {
                    client
                        .volume_session_request(inputs.clone())
                        .map(|mut request| {
                            request.id.clone_from(&create.id);
                            request.project_id.clone_from(&create.project_id);
                            if !create.provider.is_empty() {
                                request.settings.provider.clone_from(&create.provider);
                            }
                            if !create.model.is_empty() {
                                request.settings.model.clone_from(&create.model);
                            }
                            if !create.effort.is_empty() {
                                request.settings.effort.clone_from(&create.effort);
                            }
                            Box::new(request)
                        })
                },
                Ok,
            ) {
                Ok(request) => request,
                Err(error) => {
                    return (
                        Plan::Volume {
                            create,
                            inputs,
                            request: None,
                        },
                        Err(error.to_string()),
                    );
                }
            };
            let result = if stopped() {
                Err(String::new())
            } else {
                client
                    .create_volume_session(&request, |message| {
                        if stopped() {
                            return ControlFlow::Break(());
                        }
                        if let Some(message) = message {
                            let _ = progress.try_send(message.to_owned());
                        }
                        ControlFlow::Continue(())
                    })
                    .map_err(|e| format!("Setup failed: {e}"))
            };
            (
                Plan::Volume {
                    create,
                    inputs,
                    request: Some(request),
                },
                result,
            )
        }
    }
}

impl Root {
    /// Shows a new session's page at once, focused, and starts asking
    /// the server for it.
    pub(super) fn start_setup(
        &mut self,
        machine: String,
        client: Client,
        plan: Plan,
        cx: &mut Context<Self>,
    ) {
        self.start_setup_with_input(machine, client, plan, None, cx);
    }

    pub(super) fn start_setup_with_input(
        &mut self,
        machine: String,
        client: Client,
        plan: Plan,
        initial: Option<Input>,
        cx: &mut Context<Self>,
    ) -> bool {
        self.start_setup_with_origin(machine, client, plan, initial, None, cx)
    }

    pub(super) fn start_setup_with_origin(
        &mut self,
        machine: String,
        client: Client,
        plan: Plan,
        initial: Option<Input>,
        origin: Option<crate::session::initial::Origin>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.leave_archive_review(cx) {
            return false;
        }
        let (id, title, path) = match &plan {
            Plan::Plain(create) => (
                create.id.clone(),
                if create.general {
                    format!("New General session on {machine}")
                } else {
                    plain_title(&create.cwd, &machine)
                },
                (!create.general).then_some(create.cwd.as_str()),
            ),
            Plan::Volume { create, .. } => {
                (create.id.clone(), format!("New session on {machine}"), None)
            }
        };
        if let Some(origin) = &origin {
            origin
                .view
                .update(cx, |view, cx| view.prepare_empty(&origin.images, cx));
        }
        let view = cx.new(|cx| {
            let mut view = match &origin {
                Some(origin) => {
                    Starting::with_composer(title.clone(), path, Some(origin.view.clone()), cx)
                }
                None => Starting::new(title.clone(), path, cx),
            };
            view.queued = initial;
            view
        });
        self.setups.push(Setup {
            id: id.clone(),
            title,
            state: State::Running,
            view,
            machine,
            client,
            plan,
            session: None,
            origin,
            cancel: None,
        });
        self.show_setup(&id, cx);
        self.run_setup(&id, cx);
        true
    }

    fn setup(&mut self, id: &str) -> Option<&mut Setup> {
        self.setups.iter_mut().find(|s| s.id == id)
    }

    /// Whether the main pane shows setup `id`.
    pub(super) fn shows_setup(&self, id: &str) -> bool {
        !self.settings.visible && self.retains_setup(id)
    }

    /// Settings can cover a setup page without discarding its return target.
    fn retains_setup(&self, id: &str) -> bool {
        let Some(Page::Starting(page)) = &self.page else {
            return false;
        };
        self.setups.iter().any(|s| s.id == id && s.view == *page)
    }

    pub(super) fn show_setup(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.leave_archive_review(cx) {
            return;
        }
        let replacing_creation = self.shows_setup(id);
        let Some(setup) = self.setup(id) else {
            return;
        };
        // a made session opens, with what the reader wrote for it.
        if setup.session.is_some()
            && setup.origin.is_none()
            && setup.cancel.is_none()
            && setup.view.read(cx).draft.is_none()
        {
            if !replacing_creation || self.settings.visible {
                self.remember_navigation(cx);
            }
            self.hide_settings(cx);
            self.open_setup(id, cx);
            return;
        }
        let view = setup.view.clone();
        let id = id.to_owned();
        let events = vec![cx.subscribe(&view, move |root, _, action: &Action, cx| {
            match action {
                Action::Retry => root.run_setup(&id, cx),
                Action::Cancel => root.cancel_setup(&id, cx),
                Action::Discard => root.discard_setup(&id, cx),
                Action::DraftClosed => {
                    if root
                        .setup(&id)
                        .is_some_and(|s| s.session.is_some() && s.cancel.is_none())
                    {
                        root.send_first(&id, cx);
                    }
                }
            }
        })];
        self.composer_focus = Some(view.entity_id());
        self.show_page(Page::Starting(view), events, cx);
    }

    /// Shows what setup `id` does, on its page and in the sidebar.
    fn set_setup(&mut self, id: &str, state: State, status: &str, cx: &mut Context<Self>) {
        let Some(setup) = self.setup(id) else {
            return;
        };
        setup.state = state;
        setup.view.update(cx, |v, cx| v.set(state, status, cx));
        cx.notify();
    }

    /// Runs one attempt of setup `id`, unless one runs.
    fn run_setup(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(setup) = self.setup(id) else {
            return;
        };
        if setup.cancel.is_some() {
            return;
        }
        if setup.session.is_some() {
            self.send_first(id, cx);
            return;
        }
        if let Err(why) = self.take_path(id, cx) {
            self.set_setup(id, State::Failed, &why, cx);
            return;
        }
        let Some(setup) = self.setup(id) else {
            return;
        };
        let cancel = Arc::new(AtomicBool::new(false));
        setup.cancel = Some(cancel.clone());
        let (client, plan) = (setup.client.clone(), setup.plan.clone());
        self.set_setup(id, State::Running, "Preparing the session", cx);
        let (tx, rx) = async_channel::bounded::<String>(8);
        let (id, flag) = (id.to_owned(), cancel.clone());
        let progress_id = id.clone();
        cx.spawn(async move |this, cx| {
            while let Ok(message) = rx.recv().await {
                let shown = this.update(cx, |root, cx| {
                    // a late message of a stopped attempt says nothing.
                    let current = root
                        .setup(&progress_id)
                        .is_some_and(|s| s.cancel.as_ref().is_some_and(|c| Arc::ptr_eq(c, &flag)));
                    if current && !flag.load(Ordering::Relaxed) {
                        root.set_setup(&progress_id, State::Running, &message, cx);
                    }
                });
                if shown.is_err() {
                    return;
                }
            }
        })
        .detach();
        cx.spawn(async move |this, cx| {
            let (plan, outcome) = cx
                .background_executor()
                .spawn(async move { attempt(&client, plan, &cancel, &tx) })
                .await;
            let _ = this.update(cx, |root, cx| root.setup_done(&id, plan, outcome, cx));
        })
        .detach();
    }

    fn setup_done(
        &mut self,
        id: &str,
        plan: Plan,
        outcome: Result<SessionInfo, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(setup) = self.setup(id) else {
            return;
        };
        setup.plan = plan;
        let cancelled = setup
            .cancel
            .take()
            .is_some_and(|c| c.load(Ordering::Relaxed));
        match outcome {
            // a session made after all stays on the server; a retry,
            // under the same ID, opens it.
            _ if cancelled => self.set_setup(
                id,
                State::Stopped,
                "Setup cancelled. Retry continues with the same session ID",
                cx,
            ),
            Ok(info) => {
                if let Some(setup) = self.setup(id) {
                    setup.session = Some(info.id);
                }
                self.send_first(id, cx);
            }
            Err(why) => {
                self.set_setup(id, State::Failed, &why, cx);
                self.open_path(id, cx);
            }
        }
    }

    /// Lets the reader correct the directory of a plain setup whose
    /// request failed, in place, focused if its page shows.
    fn open_path(&mut self, id: &str, cx: &mut Context<Self>) {
        let shows = self.shows_setup(id);
        let Some(setup) = self.setup(id) else {
            return;
        };
        let view = setup.view.clone();
        let opened = view.update(cx, |v, cx| {
            v.path_open = v.path.is_some();
            cx.notify();
            v.path_open
        });
        if opened && shows {
            self.composer_focus = Some(view.entity_id());
        }
    }

    /// Points a plain setup at the directory the reader corrected. A new
    /// directory takes a new session ID: a session the failed request
    /// made after all must not answer for it.
    fn take_path(&mut self, id: &str, cx: &mut Context<Self>) -> Result<(), String> {
        let shows = self.shows_setup(id);
        let Some(setup) = self.setup(id) else {
            return Ok(());
        };
        let view = setup.view.clone();
        let (Plan::Plain(create), Some(path)) = (&mut setup.plan, view.read(cx).edited_path(cx))
        else {
            return Ok(());
        };
        if path != create.cwd {
            crate::directory_session::check_path(&path)?;
            create.id = ev_client::new_input_id();
            create.cwd = path;
            setup.title = plain_title(&create.cwd, &setup.machine);
            view.update(cx, |v, cx| v.retitle(&setup.title, cx));
        }
        // the field hides while the request runs; the box takes the keys.
        if shows {
            self.composer_focus = Some(view.entity_id());
        }
        Ok(())
    }

    /// Sends the first message of the session setup `id` made, unless its
    /// page shows: there the session opens and its box sends it.
    fn send_first(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.setup(id).is_some_and(|setup| setup.origin.is_some()) {
            self.send_origin(id, cx);
            return;
        }
        let shows = self.shows_setup(id);
        let Some(setup) = self.setup(id) else {
            return;
        };
        if setup.view.read(cx).draft.is_some() {
            self.set_setup(
                id,
                State::Ready,
                "Ready; close the draft editor to continue",
                cx,
            );
            return;
        }
        let queued = setup.view.read(cx).queued.clone();
        let (Some(session), Some(input), false) = (setup.session.clone(), queued, shows) else {
            self.settle(id, cx);
            return;
        };
        setup.cancel = Some(Arc::new(AtomicBool::new(false)));
        let client = setup.client.clone();
        self.set_setup(id, State::Sending, "Sending the first message", cx);
        let id = id.to_owned();
        cx.spawn(async move |this, cx| {
            let sent = cx
                .background_executor()
                .spawn(async move { client.submit(&session, &input) })
                .await;
            let _ = this.update(cx, |root, cx| {
                let Some(setup) = root.setup(&id) else {
                    return;
                };
                setup.cancel = None;
                match sent {
                    Ok(()) => {
                        setup.view.update(cx, |v, _| v.queued = None);
                        root.settle(&id, cx);
                    }
                    Err(e) => {
                        let why = format!("Could not send the first message: {e}");
                        root.set_setup(&id, State::Failed, &why, cx);
                    }
                }
            });
        })
        .detach();
    }

    /// Ends setup `id` once its session exists and nothing is on its way:
    /// the session opens if the page shows; out of sight, a draft waits in
    /// the sidebar, and a setup that holds nothing more leaves it.
    fn settle(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(setup) = self.setups.iter().find(|setup| setup.id == id)
            && let Some(session) = &setup.session
        {
            let key = (setup.machine.clone(), session.clone());
            self.complete_setup_visit(id, &key);
        }
        if self.shows_setup(id) {
            self.open_setup(id, cx);
            return;
        }
        let retained = self.retains_setup(id);
        let Some(setup) = self.setup(id) else {
            return;
        };
        if retained || setup.view.read(cx).draft.is_some() || setup.view.read(cx).holds_text(cx) {
            self.set_setup(id, State::Ready, "Ready; open it to continue", cx);
        } else {
            self.setups.retain(|s| s.id != id);
            cx.notify();
        }
    }

    fn cancel_setup(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(cancel) = self
            .setup(id)
            .filter(|s| s.state == State::Running)
            .and_then(|s| s.cancel.clone())
        else {
            return;
        };
        cancel.store(true, Ordering::Relaxed);
        self.set_setup(id, State::Running, "Cancelling", cx);
    }

    /// Forgets a stopped setup and what the reader wrote on its page.
    /// What the server made stays where it is.
    fn discard_setup(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(at) = self
            .setups
            .iter()
            .position(|s| s.id == id && s.cancel.is_none())
        else {
            return;
        };
        if self.setups[at].origin.is_some() {
            // a listed session may exist even when creation's response was lost.
            if self.setups[at].session.is_none() {
                let setup = &self.setups[at];
                let source = &setup.origin.as_ref().expect("origin").view;
                let session = self.retained.iter().find_map(|((machine, id), view)| {
                    (machine == &setup.machine && view == source).then(|| id.clone())
                });
                self.setups[at].session = session;
            }
            if self.setups[at].session.is_some() {
                // discard the frozen intent, not the live conversation or next draft.
                self.activate_origin(id, cx);
                return;
            }
        }
        if self.shows_setup(id) {
            self.page = None;
            self.page_events = Default::default();
        }
        self.setups.remove(at);
        cx.notify();
    }

    /// Opens the session setup `id` made, with what the reader wrote for
    /// it, and ends the setup.
    fn open_setup(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.leave_archive_review(cx) {
            return;
        }
        let Some(at) = self.setups.iter().position(|s| s.id == id) else {
            return;
        };
        // the active editor owns unsaved text; transfer only after it closes.
        if self.setups[at].view.read(cx).draft.is_some() {
            return;
        }
        let Some(session) = self.setups[at].session.clone() else {
            return;
        };
        let setup = self.setups.remove(at);
        let key = (setup.machine.clone(), session.clone());
        self.complete_setup_visit(id, &key);
        let view = self
            .retained
            .entry(key)
            .or_insert_with(|| {
                cx.new(|cx| {
                    crate::session::SessionView::new(
                        setup.machine.clone(),
                        session.clone(),
                        setup.client.clone(),
                        self.clients.clone(),
                        cx,
                    )
                })
            })
            .clone();
        let (input, draft) = setup.view.update(cx, Starting::take);
        view.update(cx, |v, cx| v.accept_initial(input, &draft, cx));
        self.select(setup.machine.clone(), session, &setup.client, cx);
        self.composer_focus = Some(view.entity_id());
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::super::Seen;
    use super::*;
    use ev_client::ConfiguredProject;
    use gpui::TestAppContext;

    fn root(cx: &mut TestAppContext) -> (Entity<Root>, &mut gpui::VisualTestContext) {
        let (_, rx) = async_channel::bounded(1);
        cx.add_window_view(|_, cx| {
            Root::with_feed(None, rx, Seen::new(chrono::Utc::now().fixed_offset()), cx)
        })
    }

    #[gpui::test]
    fn initial_input_is_queued_before_setup_attempt_and_keeps_its_id(cx: &mut TestAppContext) {
        let (root, cx) = root(cx);
        let first = Input {
            id: "first-frozen-id".into(),
            text: "Inspect the copied inputs".into(),
            mode: ev_protocol::QUEUE.into(),
            ..Input::default()
        };
        root.update(cx, |root, cx| {
            assert!(root.start_setup_with_input(
                "mac".into(),
                nowhere(),
                plain("frozen-create-id"),
                Some(first.clone()),
                cx
            ));
            let setup = &root.setups[0];
            assert_eq!(setup.id, "frozen-create-id");
            assert_eq!(setup.view.read(cx).queued.as_ref(), Some(&first));
            assert!(
                setup.view.read(cx).editor.read(cx).text().is_empty(),
                "initial message is queued, not an unsent editor draft"
            );
        });
    }

    fn nowhere() -> Client {
        Client::new(ev_client::Endpoint::Socket("/nonexistent".into()), "test")
    }

    fn plain(id: &str) -> Plan {
        Plan::Plain(Create {
            id: id.into(),
            cwd: "/w".into(),
            ..Create::default()
        })
    }

    /// Answers `count` requests with `status` and `body`, and returns
    /// what each asked.
    fn server(
        count: usize,
        status: u16,
        body: &'static str,
    ) -> (
        Client,
        std::thread::JoinHandle<Vec<(String, serde_json::Value)>>,
    ) {
        use std::io::{BufRead, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Client::new(
            ev_client::Endpoint::Tcp(listener.local_addr().unwrap().to_string()),
            "test",
        );
        let task = std::thread::spawn(move || {
            let mut seen = Vec::new();
            for _ in 0..count {
                let (mut socket, _) = listener.accept().unwrap();
                let mut reader = std::io::BufReader::new(socket.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let request = line.trim().to_string();
                let mut length = 0;
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some(v) = line.to_lowercase().strip_prefix("content-length:") {
                        length = v.trim().parse().unwrap();
                    }
                }
                let mut bytes = vec![0; length];
                reader.read_exact(&mut bytes).unwrap();
                seen.push((request, serde_json::from_slice(&bytes).unwrap_or_default()));
                write!(
                    socket,
                    "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
            seen
        });
        (client, task)
    }

    fn type_and_queue(root: &Root, id: &str, first: &str, next: &str, cx: &mut App) {
        let view = root
            .setups
            .iter()
            .find(|s| s.id == id)
            .unwrap()
            .view
            .clone();
        view.update(cx, |v, cx| {
            v.editor.update(cx, |e, cx| e.set_text(first, cx));
            v.queue(cx);
            v.editor.update(cx, |e, cx| e.set_text(next, cx));
        });
    }

    #[gpui::test]
    fn draft_editor_uses_the_setup_window_and_restores_focus(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| Starting::new("New session".into(), None, cx));
        view.update(cx, |view, cx| {
            view.editor
                .update(cx, |_, cx| cx.emit(EditorEvent::EditDraft));
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("draft-editor").is_some());
        cx.update(|_, cx| assert_eq!(cx.windows().len(), 1));
        view.update(cx, |view, cx| view.draft.as_ref().unwrap().close(cx));
        cx.run_until_parked();
        cx.update(|window, cx| {
            let view = view.read(cx);
            assert!(view.draft.is_none());
            assert!(view.editor.read(cx).focus_handle(cx).is_focused(window));
        });
    }

    #[gpui::test]
    fn draft_editor_keeps_setup_status_above_it(cx: &mut TestAppContext) {
        let (view, cx) = cx.add_window_view(|_, cx| {
            let mut view = Starting::new("New session".into(), Some("/work"), cx);
            view.set(State::Failed, "Setup failed", cx);
            view.path_open = true;
            view.edit_draft(cx);
            view
        });
        cx.simulate_resize(gpui::size(px(1000.), px(800.)));
        cx.run_until_parked();
        let feed = cx.debug_bounds("setup-feed").unwrap();
        let status = cx.debug_bounds("setup-status-column").unwrap();
        let path = cx.debug_bounds("setup-path").unwrap();
        let draft = cx.debug_bounds("draft-editor").unwrap();
        assert!(feed.size.height > px(0.));
        assert!(status.size.height > px(0.));
        assert!(path.size.height > px(0.));
        assert!(draft.size.height > px(0.));
        assert!(feed.bottom() <= draft.top());
        assert!(status.top() >= feed.top());
        assert!(path.bottom() <= feed.bottom());
        view.update(cx, |view, cx| {
            assert_eq!(view.state, State::Failed);
            assert_eq!(view.edited_path(cx).as_deref(), Some("/work"));
            assert!(view.draft.is_some());
        });
    }

    #[gpui::test]
    fn completion_waits_for_the_active_draft_editor(cx: &mut TestAppContext) {
        let (client, task) = server(1, 200, MADE);
        let (root, cx) = root(cx);
        let page = root.update(cx, |root, cx| {
            root.start_setup("mac".into(), client, plain("made"), cx);
            let page = root.setups[0].view.clone();
            page.update(cx, |view, cx| {
                view.editor
                    .update(cx, |editor, cx| editor.set_text("  message\n\n", cx));
                view.edit_draft(cx);
            });
            page
        });
        cx.run_until_parked();
        task.join().unwrap();
        root.update(cx, |root, cx| {
            assert_eq!(root.setups.len(), 1);
            assert_eq!(root.setups[0].state, State::Ready);
            assert!(root.selected.is_none());
            assert!(root.session.is_none());
            assert!(page.read(cx).draft.is_some());
            root.show_setup("made", cx);
            assert!(root.shows_setup("made"));
            assert!(page.read(cx).draft.is_some());
            page.update(cx, |view, cx| view.draft.as_ref().unwrap().close(cx));
        });
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            assert!(root.setups.is_empty());
            assert_eq!(root.selected, Some(("mac".into(), "made".into())));
            assert_eq!(
                root.session.as_ref().unwrap().read(cx).box_text(cx),
                "  message\n\n"
            );
        });
    }

    #[gpui::test]
    fn setup_status_and_composer_stay_centered(cx: &mut TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, cx| Starting::new("New session".into(), None, cx));
        for width in [1800., 700.] {
            cx.simulate_resize(gpui::size(px(width), px(800.)));
            cx.run_until_parked();
            for selector in ["setup-status-column", "setup-composer-column"] {
                let bounds = cx.debug_bounds(selector).unwrap();
                assert_eq!(
                    bounds.size.width,
                    px(theme::MEASURE.min(width - 2. * theme::READING_INSET))
                );
                assert_eq!(bounds.center().x, px(width / 2.));
            }
        }
    }

    #[test]
    fn queue_keeps_one_message_and_the_next_draft() {
        let mut cx = TestAppContext::single();
        let view = cx.new(|cx| Starting::new("New session".into(), None, cx));
        view.update(&mut cx, |view, cx| {
            view.editor
                .update(cx, |e, cx| e.set_text("/plan first", cx));
            view.queue(cx);
            let id = view.queued.as_ref().unwrap().id.clone();
            view.editor.update(cx, |e, cx| e.set_text("second", cx));
            view.queue(cx);
            assert_eq!(
                view.editor.read(cx).text(),
                "second",
                "a second queue waits"
            );
            assert_eq!(view.queued.as_ref().unwrap().id, id);
            assert_eq!(view.queued.as_ref().unwrap().text, "/plan first");
            assert_eq!(view.queued.as_ref().unwrap().mode, ev_protocol::QUEUE);
            view.edit_queued(cx);
            assert!(view.queued.is_none());
            assert_eq!(view.editor.read(cx).text(), "/plan first\nsecond");
        });
    }

    #[gpui::test]
    fn general_setup_failure_keeps_queued_text_and_has_no_directory_correction(
        cx: &mut TestAppContext,
    ) {
        let (client, task) = server(2, 500, "");
        let (root, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.start_setup(
                "remote".into(),
                client,
                Plan::Plain(Create {
                    id: "general-id".into(),
                    general: true,
                    ..Create::default()
                }),
                cx,
            );
            assert_eq!(root.setups[0].title, "New General session on remote");
            type_and_queue(root, "general-id", "first", "draft", cx);
        });
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            let setup = &root.setups[0];
            assert_eq!(setup.state, State::Failed);
            let view = setup.view.read(cx);
            assert!(view.path.is_none());
            assert!(view.path_field().is_none());
            assert_eq!(view.queued.as_ref().unwrap().text, "first");
            assert_eq!(view.editor.read(cx).text(), "draft");
            root.run_setup("general-id", cx);
        });
        cx.run_until_parked();
        let seen = task.join().unwrap();
        assert_eq!(seen.len(), 2);
        for (request, body) in seen {
            assert_eq!(request, "POST /v1/sessions HTTP/1.1");
            assert_eq!(
                (&body["general"], &body["cwd"]),
                (&serde_json::json!(true), &serde_json::json!(""))
            );
        }
        root.update(cx, |root, cx| {
            let setup = &root.setups[0];
            assert!(matches!(&setup.plan, Plan::Plain(create) if create.general && create.id == "general-id" && create.cwd.is_empty()));
            let view = setup.view.read(cx);
            assert_eq!(view.queued.as_ref().unwrap().text, "first");
            assert_eq!(view.editor.read(cx).text(), "draft");
            assert!(view.path.is_none());
            root.discard_setup("general-id", cx);
        });
    }

    #[gpui::test]
    fn failed_setup_keeps_what_was_written_and_retries_the_same_id(cx: &mut TestAppContext) {
        let (client, task) = server(2, 500, "");
        let (root, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.start_setup("mac".into(), client, plain("same-id"), cx);
            assert!(
                root.shows_setup("same-id"),
                "the page shows before any reply"
            );
            type_and_queue(root, "same-id", "first", "next", cx);
        });
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            let setup = &root.setups[0];
            assert_eq!(setup.state, State::Failed);
            assert!(setup.view.read(cx).holds_text(cx));
            assert!(root.keep_drafts(cx), "quit waits for the message");
            root.run_setup("same-id", cx);
        });
        cx.run_until_parked();
        let seen = task.join().unwrap();
        assert_eq!(seen.len(), 2);
        for (request, body) in seen {
            assert_eq!(request, "POST /v1/sessions HTTP/1.1");
            assert_eq!(body["id"], "same-id");
        }
        root.update(cx, |root, cx| {
            let view = root.setups[0].view.read(cx);
            assert_eq!(view.queued.as_ref().unwrap().text, "first");
            assert_eq!(view.editor.read(cx).text(), "next");
            root.discard_setup("same-id", cx);
            assert!(root.setups.is_empty());
            assert!(root.page.is_none());
            assert!(!root.keep_drafts(cx));
        });
    }

    #[gpui::test]
    fn directory_remote_client_is_pinned_and_never_provisions_a_project(cx: &mut TestAppContext) {
        let (remote, requests) = server(2, 500, "directory missing");
        let (root, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.machines = Ok(super::super::fixture::listing(
                [super::super::fixture::session(5)].into_iter(),
            ));
            if let Ok(machines) = &mut root.machines {
                machines[0].projects = Ok(vec![ConfiguredProject {
                    alias: "configured".into(),
                    repository: "/remote/work".into(),
                    base_branch: "main".into(),
                    repository_key: "repo".into(),
                    endpoint_hash: "hash".into(),
                }]);
            }
            root.show_directory(cx);
            let page = root.directory_session.clone().unwrap();
            page.update(cx, |_, cx| {
                cx.emit(crate::directory_session::Submit {
                    machine: "remote".into(),
                    client: remote,
                    context: None,
                    create: Create {
                        id: "directory-id".into(),
                        cwd: "/remote/work".into(),
                        ..Create::default()
                    },
                });
            });
        });
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            let setup = &root.setups[0];
            assert_eq!(setup.state, State::Failed);
            assert!(setup.title.contains("remote"));
            assert_eq!(setup.title, "New session in remote/work on remote");
            assert!(setup.view.read(cx).status.contains("directory missing"));
            root.machines = Ok(Vec::new());
            root.run_setup("directory-id", cx);
        });
        cx.run_until_parked();
        let requests = requests.join().unwrap();
        assert_eq!(requests.len(), 2);
        for (method, body) in requests {
            assert_eq!(method, "POST /v1/sessions HTTP/1.1");
            assert_eq!(
                body,
                serde_json::json!({"id":"directory-id", "cwd":"/remote/work"})
            );
        }
    }

    fn path_of(root: &Root, cx: &App) -> Option<String> {
        root.setups[0].view.read(cx).edited_path(cx)
    }

    #[gpui::test]
    fn failed_directory_is_corrected_in_place(cx: &mut TestAppContext) {
        let (client, task) = server(3, 400, "missing is not an absolute path of a directory");
        let (root, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.start_setup("mac".into(), client, plain("first-id"), cx);
            assert_eq!(path_of(root, cx), None, "no field while the request runs");
        });
        cx.run_until_parked();
        cx.update(|window, cx| {
            root.update(cx, |root, cx| {
                assert_eq!(root.setups[0].state, State::Failed);
                assert_eq!(path_of(root, cx).as_deref(), Some("/w"));
                root.focus_pending_composer(window, cx);
                let view = root.setups[0].view.read(cx);
                let path = view.path.as_ref().unwrap();
                assert!(path.read(cx).focus_handle(cx).is_focused(window));
                path.clone().update(cx, |e, cx| e.set_text("relative", cx));
                root.run_setup("first-id", cx);
                assert_eq!(root.setups[0].state, State::Failed);
                assert!(root.setups[0].view.read(cx).status.contains("absolute"));
                let path = root.setups[0].view.read(cx).path.clone().unwrap();
                path.update(cx, |e, cx| e.set_text("/w2/fixed", cx));
                root.run_setup("first-id", cx);
                assert_eq!(path_of(root, cx), None, "the field hides while it runs");
                assert_eq!(root.setups[0].title, "New session in w2/fixed on mac");
                root.focus_pending_composer(window, cx);
                let editor = root.setups[0].view.read(cx).editor.clone();
                assert!(editor.read(cx).focus_handle(cx).is_focused(window));
            });
        });
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            assert_eq!(path_of(root, cx).as_deref(), Some("/w2/fixed"));
            root.run_setup("first-id", cx);
        });
        cx.run_until_parked();
        let seen = task.join().unwrap();
        let bodies: Vec<_> = seen
            .iter()
            .map(|(_, b)| (b["id"].clone(), b["cwd"].clone()))
            .collect();
        assert_eq!(bodies[0], ("first-id".into(), "/w".into()));
        assert_eq!(bodies[1].1, "/w2/fixed");
        assert_ne!(bodies[1].0, "first-id", "a new directory takes a new ID");
        assert_eq!(bodies[2], bodies[1], "an unchanged retry keeps the ID");
    }

    #[gpui::test]
    fn failed_directory_leaves_the_first_message_focused(cx: &mut TestAppContext) {
        let (client, task) = server(1, 400, "missing");
        let (root, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.start_setup("mac".into(), client, plain("a"), cx);
            let editor = root.setups[0].view.read(cx).editor.clone();
            editor.update(cx, |e, cx| e.set_text("half a mess", cx));
        });
        cx.run_until_parked();
        task.join().unwrap();
        cx.update(|window, cx| {
            root.update(cx, |root, cx| {
                assert!(path_of(root, cx).is_some());
                root.focus_pending_composer(window, cx);
                let editor = root.setups[0].view.read(cx).editor.clone();
                assert!(editor.read(cx).focus_handle(cx).is_focused(window));
            });
        });
    }

    #[gpui::test]
    fn failed_first_message_keeps_the_directory_fixed(cx: &mut TestAppContext) {
        let (client, task) = server(1, 200, MADE);
        let (root, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.start_setup("mac".into(), client, plain("made"), cx);
            type_and_queue(root, "made", "first", "", cx);
            root.select("mac".into(), "other".into(), &nowhere(), cx);
        });
        cx.run_until_parked();
        task.join().unwrap();
        root.update(cx, |root, cx| {
            // the server is gone when the first message goes.
            assert_eq!(root.setups[0].state, State::Failed);
            assert_eq!(path_of(root, cx), None);
        });
    }

    #[gpui::test]
    fn volume_setup_has_no_directory_to_correct(cx: &mut TestAppContext) {
        let (root, cx) = root(cx);
        root.update(cx, |root, cx| {
            let plan = Plan::Volume {
                create: Create {
                    id: "volume-id".into(),
                    ..Create::default()
                },
                inputs: Vec::new(),
                request: None,
            };
            root.start_setup("mac".into(), nowhere(), plan, cx);
        });
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            assert_eq!(root.setups[0].state, State::Failed);
            assert_eq!(path_of(root, cx), None);
        });
    }

    #[gpui::test]
    fn cancel_before_the_request_sends_nothing(cx: &mut TestAppContext) {
        let (root, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.start_setup("mac".into(), nowhere(), plain("a"), cx);
            root.discard_setup("a", cx);
            assert_eq!(root.setups.len(), 1, "a running setup cannot be discarded");
            root.cancel_setup("a", cx);
        });
        cx.run_until_parked();
        root.update(cx, |root, _| {
            assert_eq!(root.setups[0].state, State::Stopped);
            assert!(root.setups[0].cancel.is_none());
        });
    }

    #[gpui::test]
    fn volume_request_is_pinned_once_resolved(cx: &mut TestAppContext) {
        // defaults resolve once; both provisioning attempts use the frozen request.
        let info = r#"{"api":7,"machine":"host","defaults":{"model":"first"}}"#;
        let (client, task) = server(3, 200, info);
        let (root, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.start_setup(
                "mac".into(),
                client,
                Plan::Volume {
                    create: Create {
                        id: "volume-id".into(),
                        provider: "codex".into(),
                        model: "picked-model".into(),
                        effort: "high".into(),
                        ..Create::default()
                    },
                    inputs: vec![ev_protocol::VolumeInput {
                        name: "src".into(),
                        directory: "/source".into(),
                        ..Default::default()
                    }],
                    request: None,
                },
                cx,
            );
        });
        cx.run_until_parked();
        root.update(cx, |root, cx| {
            assert_eq!(root.setups[0].state, State::Failed);
            root.run_setup(&root.setups[0].id.clone(), cx);
        });
        cx.run_until_parked();
        let seen = task.join().unwrap();
        let id = root.read_with(cx, |root, _| root.setups[0].id.clone());
        assert_eq!(seen[0].0, "GET /v1/info HTTP/1.1");
        for (request, body) in &seen[1..] {
            assert_eq!(request, "POST /v1/volume-sessions HTTP/1.1");
            assert_eq!(body["id"], id.as_str(), "a retry keeps the ID");
            assert_eq!(body["inputs"][0]["directory"], "/source");
            assert_eq!(body["settings"]["provider"], "codex");
            assert_eq!(body["settings"]["model"], "picked-model");
            assert_eq!(body["settings"]["effort"], "high");
        }
    }

    const MADE: &str =
        r#"{"id":"made","cwd":"/w","status":"idle","updated":"2026-10-19T00:00:00Z"}"#;

    #[gpui::test]
    fn completion_on_its_page_opens_the_session(cx: &mut TestAppContext) {
        let (client, task) = server(1, 200, MADE);
        let (root, cx) = root(cx);
        cx.update(|window, cx| {
            root.update(cx, |root, cx| {
                root.start_setup("mac".into(), client, plain("made"), cx);
                let editor = root.setups[0].view.read(cx).editor.clone();
                root.focus_pending_composer(window, cx);
                assert!(editor.read(cx).focus_handle(cx).is_focused(window));
                type_and_queue(root, "made", "first", "next", cx);
            });
        });
        cx.run_until_parked();
        task.join().unwrap();
        cx.update(|window, cx| {
            root.update(cx, |root, cx| {
                assert!(root.setups.is_empty());
                assert_eq!(root.selected, Some(("mac".into(), "made".into())));
                let session = root.session.clone().unwrap();
                root.focus_pending_composer(window, cx);
                assert!(session.read(cx).box_focused(window, cx));
                // the box sends the first message; this server takes no
                // input, so it comes back above the draft.
                assert_eq!(session.read(cx).box_text(cx), "first\nnext");
            });
        });
    }

    #[gpui::test]
    fn completion_out_of_sight_sends_and_keeps_the_draft(cx: &mut TestAppContext) {
        let (client, task) = server(2, 200, MADE);
        let (root, cx) = root(cx);
        let queued = root.update(cx, |root, cx| {
            root.start_setup("mac".into(), client, plain("made"), cx);
            type_and_queue(root, "made", "first", "next", cx);
            root.select("mac".into(), "other".into(), &nowhere(), cx);
            root.setups[0].view.read(cx).queued.clone().unwrap()
        });
        cx.run_until_parked();
        let seen = task.join().unwrap();
        assert_eq!(seen[1].0, "POST /v1/sessions/made/input HTTP/1.1");
        assert_eq!(seen[1].1["id"], queued.id.as_str());
        assert_eq!(seen[1].1["text"], "first");
        root.update(cx, |root, cx| {
            assert_eq!(root.selected, Some(("mac".into(), "other".into())));
            assert_eq!(root.setups[0].state, State::Ready);
            assert!(root.keep_drafts(cx), "the draft still keeps the app open");
            assert!(
                !root.retained.contains_key(&("mac".into(), "made".into())),
                "no hidden view holds a stream"
            );
            root.show_setup("made", cx);
            assert!(root.setups.is_empty());
            assert_eq!(root.selected, Some(("mac".into(), "made".into())));
            let session = root.session.clone().unwrap();
            assert_eq!(session.read(cx).box_text(cx), "next");
        });
    }

    #[gpui::test]
    fn ready_setup_sidebar_navigation_leaves_settings(cx: &mut TestAppContext) {
        let (root, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.start_setup("mac".into(), nowhere(), plain("made"), cx);
            let setup = &mut root.setups[0];
            setup.cancel.take().unwrap().store(true, Ordering::Relaxed);
            setup.session = Some("made".into());
            type_and_queue(root, "made", "", "draft", cx);
            root.set_setup("made", State::Ready, "Ready", cx);
            root.settings.visible = true;
            root.show_setup("made", cx);
            assert!(!root.settings.visible);
            assert!(root.setups.is_empty());
            assert_eq!(root.selected, Some(("mac".into(), "made".into())));
            assert_eq!(
                root.session.as_ref().unwrap().read(cx).box_text(cx),
                "draft"
            );
        });
    }

    #[gpui::test]
    fn pending_completion_keeps_setup_under_settings(cx: &mut TestAppContext) {
        for draft in ["draft", ""] {
            let (client, task) = server(1, 200, MADE);
            let (root, cx) = root(cx);
            let page = root.update(cx, |root, cx| {
                root.start_setup("mac".into(), client, plain("made"), cx);
                type_and_queue(root, "made", "", draft, cx);
                root.settings.visible = true;
                root.setups[0].view.clone()
            });
            cx.run_until_parked();
            task.join().unwrap();
            root.update(cx, |root, cx| {
                assert!(root.settings.visible);
                assert!(root.selected.is_none());
                assert!(root.session.is_none());
                assert!(matches!(&root.page, Some(Page::Starting(view)) if *view == page));
                assert_eq!(root.setups.len(), 1);
                assert_eq!(root.setups[0].state, State::Ready);
                assert_eq!(page.read(cx).editor.read(cx).text(), draft);
                assert!(!root.shows_setup("made"));
                root.hide_settings(cx);
                assert!(root.shows_setup("made"));
                assert_eq!(root.setups.len(), 1, "Back only restores the setup page");
                root.show_setup("made", cx);
                assert!(root.setups.is_empty());
                assert_eq!(root.selected, Some(("mac".into(), "made".into())));
            });
        }
    }

    #[gpui::test]
    fn completion_out_of_sight_with_nothing_written_leaves(cx: &mut TestAppContext) {
        let (client, task) = server(1, 200, MADE);
        let (root, cx) = root(cx);
        root.update(cx, |root, cx| {
            root.start_setup("mac".into(), client, plain("made"), cx);
            root.select("mac".into(), "other".into(), &nowhere(), cx);
        });
        cx.run_until_parked();
        task.join().unwrap();
        root.update(cx, |root, _| {
            assert!(root.setups.is_empty());
            assert_eq!(root.selected, Some(("mac".into(), "other".into())));
        });
    }
}
