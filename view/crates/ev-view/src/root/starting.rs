//! An editable first prompt while the server prepares a session.

use ev_protocol::Input;
use gpui::Focusable;
use gpui::{App, Context, Entity, EventEmitter, Subscription, Window, div, prelude::*, px};

use crate::editor::{Editor, EditorEvent};
use crate::theme;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Retry,
    Cancel,
}

pub(super) struct Starting {
    pub(super) editor: Entity<Editor>,
    title: String,
    status: String,
    error: Option<String>,
    queued: Option<Input>,
    notice: Option<&'static str>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Action> for Starting {}

impl Starting {
    pub(super) fn new(title: String, cx: &mut Context<Self>) -> Self {
        let editor =
            cx.new(|cx| Editor::new("Write the first message while setup finishes...", cx));
        let subscription = cx.subscribe(&editor, |view, _, event, cx| {
            if matches!(event, EditorEvent::Send | EditorEvent::Queue) {
                view.queue(cx);
            }
        });
        Self {
            editor,
            title,
            status: "Preparing session...".into(),
            error: None,
            queued: None,
            notice: None,
            _subscriptions: vec![subscription],
        }
    }

    pub(super) fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.editor.read(cx).focus_handle(cx).focus(window);
    }

    pub(super) fn status(&mut self, status: &str, cx: &mut Context<Self>) {
        self.status = status.into();
        self.error = None;
        cx.notify();
    }

    pub(super) fn stopped(&mut self, cx: &mut Context<Self>) {
        self.status = "Setup stopped".into();
        cx.notify();
    }

    pub(super) fn fail(&mut self, error: String, cx: &mut Context<Self>) {
        self.error = Some(error);
        cx.notify();
    }

    pub(super) fn take_queued(&mut self) -> Option<Input> {
        self.queued.take()
    }

    pub(super) fn failed(&self) -> bool {
        self.error.is_some()
    }

    pub(super) fn draft(&self, cx: &App) -> String {
        self.editor.read(cx).text().to_owned()
    }

    fn queue(&mut self, cx: &mut Context<Self>) {
        if self.queued.is_some() {
            self.notice = Some(
                "One message is already queued. Your next draft stays here until setup finishes.",
            );
            cx.notify();
            return;
        }
        let text = self.draft(cx);
        if text.trim().is_empty() {
            return;
        }
        self.queued = Some(Input {
            id: ev_client::new_input_id(),
            text,
            mode: ev_protocol::QUEUE.into(),
            review: None,
            attachments: Vec::new(),
            voice: None,
        });
        self.editor.update(cx, |editor, cx| editor.set_text("", cx));
        self.notice = None;
        cx.notify();
    }
}

impl Render for Starting {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(theme::ground())
            .text_color(theme::text())
            .font_family(theme::SANS)
            .text_size(px(theme::TEXT))
            .child(
                div()
                    .p_4()
                    .border_b_1()
                    .border_color(theme::border())
                    .child(self.title.clone()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .child("Session setup")
                    .child(div().text_color(theme::muted()).child(self.status.clone()))
                    .children(
                        self.error
                            .clone()
                            .map(|error| div().text_color(theme::danger()).child(error)),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_3()
                            .children(self.error.as_ref().map(|_| {
                                div()
                                    .id("retry-setup")
                                    .cursor_pointer()
                                    .child("Retry")
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Action::Retry)))
                            }))
                            .child(
                                div()
                                    .id("cancel-setup")
                                    .cursor_pointer()
                                    .child("Cancel")
                                    .on_click(cx.listener(|_, _, _, cx| cx.emit(Action::Cancel))),
                            ),
                    ),
            )
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_4()
                    .children(self.queued.as_ref().map(|input| {
                        div()
                            .text_color(theme::muted())
                            .child(format!("First message queued: {}", input.text))
                    }))
                    .children(
                        self.notice
                            .map(|notice| div().text_color(theme::muted()).child(notice)),
                    )
                    .child(div().text_color(theme::muted()).child(
                        "Text only. Slash commands are queued as text; images are not attached.",
                    ))
                    .child(self.editor.clone())
                    .child(
                        div()
                            .id("queue-first-message")
                            .cursor_pointer()
                            .text_color(theme::link())
                            .child("Queue message")
                            .on_click(cx.listener(|view, _, _, cx| view.queue(cx))),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_prompt_keeps_its_id_and_draft_across_failures() {
        let mut cx = gpui::TestAppContext::single();
        let view = cx.new(|cx| Starting::new("New session".into(), cx));
        view.update(&mut cx, |view, cx| {
            view.editor
                .update(cx, |editor, cx| editor.set_text("/plan first prompt", cx));
            view.queue(cx);
            let id = view.queued.as_ref().unwrap().id.clone();
            assert_ne!(id, "");
            assert_eq!(view.draft(cx), "");
            view.editor
                .update(cx, |editor, cx| editor.set_text("next draft", cx));
            view.fail("Setup failed".into(), cx);
            view.status("Retrying...", cx);
            view.fail("Setup failed again".into(), cx);
            assert_eq!(view.draft(cx), "next draft");
            let input = view.take_queued().unwrap();
            assert_eq!(input.id, id);
            assert_eq!(input.text, "/plan first prompt");
            assert_eq!(input.mode, ev_protocol::QUEUE);
            assert_eq!(input.attachments, [] as [ev_protocol::Attachment; 0]);
        });
    }

    #[test]
    fn stopped_status_keeps_error_queued_input_and_draft() {
        let mut cx = gpui::TestAppContext::single();
        let view = cx.new(|cx| Starting::new("New session".into(), cx));
        view.update(&mut cx, |view, cx| {
            view.editor.update(cx, |e, cx| e.set_text("first", cx));
            view.queue(cx);
            let id = view.queued.as_ref().unwrap().id.clone();
            view.editor.update(cx, |e, cx| e.set_text("next", cx));
            view.fail("Setup cancelled. Your message is retained.".into(), cx);
            view.stopped(cx);
            assert_eq!(view.status, "Setup stopped");
            assert_eq!(
                view.error.as_deref(),
                Some("Setup cancelled. Your message is retained.")
            );
            assert_eq!(view.queued.as_ref().unwrap().id, id);
            assert_eq!(view.draft(cx), "next");
        });
    }

    #[test]
    fn second_queue_keeps_the_next_draft() {
        let mut cx = gpui::TestAppContext::single();
        let view = cx.new(|cx| Starting::new("New session".into(), cx));
        view.update(&mut cx, |view, cx| {
            view.editor
                .update(cx, |editor, cx| editor.set_text("first", cx));
            view.queue(cx);
            let id = view.queued.as_ref().unwrap().id.clone();
            view.editor
                .update(cx, |editor, cx| editor.set_text("second", cx));
            view.queue(cx);
            assert_eq!(view.draft(cx), "second");
            assert!(view.notice.is_some());
            let input = view.take_queued().unwrap();
            assert_eq!(input.text, "first");
            assert_eq!(input.id, id);
        });
    }
}

pub(super) struct Pending {
    pub(super) target: Option<ev_client::ConfiguredProject>,
    pub(super) view: Entity<Starting>,
    pub(super) machine: String,
    pub(super) client: ev_client::Client,
    pub(super) request: Option<ev_client::Create>,
    pub(super) cancelled: bool,
    pub(super) running: bool,
    pub(super) run: u64,
}

impl super::Root {
    pub(super) fn begin_starting(
        &mut self,
        id: &str,
        machine: String,
        client: ev_client::Client,
        request: Option<ev_client::Create>,
        cx: &mut Context<Self>,
    ) {
        let view = cx.new(|cx| Starting::new(format!("New session on {machine}"), cx));
        self.starting.insert(
            id.to_owned(),
            Pending {
                target: None,
                view,
                machine,
                client,
                request,
                cancelled: false,
                running: false,
                run: 0,
            },
        );
        self.show_starting(id, cx);
    }

    pub(super) fn show_starting(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(pending) = self.starting.get(id) else {
            return;
        };
        let view = pending.view.clone();
        let id = id.to_owned();
        let events = vec![
            cx.subscribe(&view, move |root, _, action: &Action, cx| match action {
                Action::Cancel => {
                    if let Some(pending) = root.starting.get_mut(&id) {
                        pending.cancelled = true;
                        pending.view.update(cx, |v, cx| {
                            v.fail("Setup cancelled. Your message is retained.".into(), cx);
                            v.stopped(cx);
                        });
                    }
                    if root.preparing_id.as_ref() == Some(&id)
                        || root
                            .project_attempt
                            .as_ref()
                            .is_some_and(|a| a.request_id() == id)
                    {
                        root.cancel_project(cx);
                    }
                }
                Action::Retry => root.retry_starting(&id, cx),
            }),
        ];
        self.composer_focus = Some(view.entity_id());
        self.show_page(super::Page::Starting(view), events, cx);
    }

    fn retry_starting(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.starting.get(id).is_some_and(|p| p.request.is_some()) {
            self.retry_plain(id, cx);
            return;
        }
        if self
            .project_attempt
            .as_ref()
            .is_some_and(|a| a.request_id() == id)
        {
            self.retry_project_background(cx);
            return;
        }
        let Some(index) = self
            .retained_projects
            .iter()
            .position(|a| a.request_id() == id)
        else {
            self.prepare_project(id, cx);
            return;
        };
        if self.project_attempt.as_ref().is_some_and(|a| a.running)
            || self.project_preparing.is_some()
        {
            return;
        }
        if let Some(a) = self.project_attempt.take() {
            self.retained_projects.push(a);
        }
        self.project_attempt = Some(self.retained_projects.remove(index));
        self.retry_project_background(cx);
    }

    pub(super) fn finish_starting(&mut self, id: &str, session_id: String, cx: &mut Context<Self>) {
        let Some(pending) = self.starting.get(id) else {
            return;
        };
        if pending.cancelled {
            pending.view.update(cx, Starting::stopped);
            return;
        }
        let pending = self.starting.remove(id).unwrap();
        let visible =
            matches!(&self.page, Some(super::Page::Starting(view)) if view == &pending.view);
        let key = (pending.machine.clone(), session_id.clone());
        let view = self
            .retained
            .entry(key)
            .or_insert_with(|| {
                cx.new(|cx| {
                    crate::session::SessionView::new(
                        pending.machine.clone(),
                        session_id.clone(),
                        pending.client.clone(),
                        self.clients.clone(),
                        cx,
                    )
                })
            })
            .clone();
        let (input, draft) = pending
            .view
            .update(cx, |v, cx| (v.take_queued(), v.draft(cx)));
        view.update(cx, |v, cx| v.accept_initial(input, &draft, cx));
        let machine = pending.machine.clone();
        let client = pending.client.clone();
        if visible {
            self.select(machine, session_id, client, cx);
            self.composer_focus = self.session.as_ref().map(Entity::entity_id);
        }
    }

    pub(super) fn start_plain(
        &mut self,
        machine: String,
        client: ev_client::Client,
        request: ev_client::Create,
        cx: &mut Context<Self>,
    ) {
        let id = request.id.clone();
        self.begin_starting(&id, machine, client, Some(request), cx);
        self.retry_plain(&id, cx);
    }

    fn retry_plain(&mut self, id: &str, cx: &mut Context<Self>) {
        let Some(p) = self.starting.get_mut(id) else {
            return;
        };
        if p.running {
            return;
        }
        p.running = true;
        p.cancelled = false;
        let (client, request) = (p.client.clone(), p.request.clone().unwrap());
        p.view
            .update(cx, |v, cx| v.status("Preparing session...", cx));
        let id = id.to_owned();
        cx.spawn(async move |this, cx| {
            // yield to the owner before POST so immediate cancellation can stop it.
            let allowed = this
                .update(cx, |root, _| {
                    root.starting.get(&id).is_some_and(|p| !p.cancelled)
                })
                .unwrap_or(false);
            if !allowed {
                let _ = this.update(cx, |root, _| {
                    if let Some(p) = root.starting.get_mut(&id) {
                        p.running = false;
                    }
                });
                return;
            }
            let result = cx
                .background_executor()
                .spawn(async move { client.create(&request) })
                .await;
            let _ = this.update(cx, |root, cx| {
                let Some(p) = root.starting.get_mut(&id) else {
                    return;
                };
                p.running = false;
                match result {
                    Ok(info) => root.finish_starting(&id, info.id, cx),
                    Err(e) => p.view.update(cx, |v, cx| {
                        v.fail(format!("Could not start session: {e}"), cx);
                    }),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod ownership_tests {
    use super::super::{Root, Seen};
    use super::*;

    #[gpui::test]
    fn pending_composer_focus_is_consumed_only_for_the_visible_view(cx: &mut gpui::TestAppContext) {
        let (_, rx) = async_channel::bounded(1);
        let (root, cx) = cx.add_window_view(|_, cx| {
            Root::with_feed(None, rx, Seen::new(chrono::Utc::now().fixed_offset()), cx)
        });
        cx.update(|window, cx| {
            root.update(cx, |root, cx| {
                let client = ev_client::Client::new(
                    ev_client::Endpoint::Socket("/nonexistent".into()),
                    "test",
                );
                root.begin_starting("a", "mac".into(), client.clone(), None, cx);
                let editor = root.starting["a"].view.read(cx).editor.clone();
                root.focus_pending_composer(window, cx);
                assert!(editor.read(cx).focus_handle(cx).is_focused(window));
                assert!(root.composer_focus.is_none());
                root.finish_starting("a", "created".into(), cx);
                root.focus_pending_composer(window, cx);
                assert!(!editor.read(cx).focus_handle(cx).is_focused(window));
                root.begin_starting("b", "mac".into(), client.clone(), None, cx);
                root.select("mac".into(), "other".into(), client, cx);
                root.focus.focus(window);
                root.focus_pending_composer(window, cx);
                assert!(
                    root.focus.is_focused(window),
                    "stale pending request cannot steal focus"
                );
                root.finish_starting("b", "background".into(), cx);
                root.focus_pending_composer(window, cx);
                assert!(
                    root.focus.is_focused(window),
                    "offpage completion cannot steal focus"
                );
            });
        });
    }

    #[test]
    fn completion_reuses_the_already_selected_session() {
        let mut cx = gpui::TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx
            .new(|cx| Root::with_feed(None, rx, Seen::new(chrono::Utc::now().fixed_offset()), cx));
        root.update(&mut cx, |root, cx| {
            let client =
                ev_client::Client::new(ev_client::Endpoint::Socket("/nonexistent".into()), "test");
            root.begin_starting("pending", "mac".into(), client.clone(), None, cx);
            root.select("mac".into(), "created".into(), client, cx);
            let session = root.session.clone().unwrap();
            root.composer_focus = None;
            root.finish_starting("pending", "created".into(), cx);
            assert_eq!(root.retained[&("mac".into(), "created".into())], session);
            assert_eq!(root.session.as_ref(), Some(&session));
            assert!(root.composer_focus.is_none());
            session.update(cx, |view, cx| view.use_next("existing draft", cx));
            root.begin_starting(
                "retry",
                "mac".into(),
                ev_client::Client::new(ev_client::Endpoint::Socket("/nonexistent".into()), "test"),
                None,
                cx,
            );
            root.show_starting("retry", cx);
            root.finish_starting("retry", "created".into(), cx);
            assert_eq!(root.session.as_ref(), Some(&session));
            assert_eq!(root.composer_focus, Some(session.entity_id()));
        });
    }

    #[test]
    fn pending_focus_tracks_only_visible_setup_transitions() {
        let mut cx = gpui::TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx
            .new(|cx| Root::with_feed(None, rx, Seen::new(chrono::Utc::now().fixed_offset()), cx));
        root.update(&mut cx, |root, cx| {
            let client =
                ev_client::Client::new(ev_client::Endpoint::Socket("/nonexistent".into()), "test");
            root.begin_starting("a", "mac".into(), client.clone(), None, cx);
            let setup = root.starting["a"].view.entity_id();
            assert_eq!(root.composer_focus, Some(setup), "immediate /new composer");
            root.composer_focus = None;
            root.show_starting("a", cx);
            assert_eq!(root.composer_focus, Some(setup), "sidebar reopen");
            root.finish_starting("a", "created".into(), cx);
            assert_eq!(
                root.composer_focus,
                Some(root.session.as_ref().unwrap().entity_id()),
                "visible completion"
            );
            root.begin_starting("b", "mac".into(), client.clone(), None, cx);
            root.select("mac".into(), "other".into(), client, cx);
            root.composer_focus = None;
            root.finish_starting("b", "background".into(), cx);
            assert!(
                root.composer_focus.is_none(),
                "background completion must not request focus"
            );
        });
    }

    #[test]
    fn completed_setup_retires_and_clean_session_is_evicted() {
        let mut cx = gpui::TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx
            .new(|cx| Root::with_feed(None, rx, Seen::new(chrono::Utc::now().fixed_offset()), cx));
        root.update(&mut cx, |root, cx| {
            let client =
                ev_client::Client::new(ev_client::Endpoint::Socket("/nonexistent".into()), "test");
            root.begin_starting("pending", "mac".into(), client.clone(), None, cx);
            root.finish_starting("pending", "created".into(), cx);
            assert!(
                root.starting.is_empty(),
                "completed setup must not duplicate the session row"
            );
            root.select("mac".into(), "other".into(), client, cx);
            assert!(
                !root
                    .retained
                    .contains_key(&("mac".into(), "created".into())),
                "clean session must release its streams"
            );
        });
    }

    #[test]
    fn offpage_completion_keeps_navigation_and_transfers_draft_once() {
        let mut cx = gpui::TestAppContext::single();
        let (_, rx) = async_channel::bounded(1);
        let root = cx
            .new(|cx| Root::with_feed(None, rx, Seen::new(chrono::Utc::now().fixed_offset()), cx));
        root.update(&mut cx, |root, cx| {
            let client =
                ev_client::Client::new(ev_client::Endpoint::Socket("/nonexistent".into()), "test");
            root.begin_starting("pending", "mac".into(), client.clone(), None, cx);
            let pending = root.starting["pending"].view.clone();
            pending.update(cx, |v, cx| {
                v.editor.update(cx, |e, cx| e.set_text("unsent draft", cx));
            });
            root.select("mac".into(), "other".into(), client.clone(), cx);
            root.finish_starting("pending", "created".into(), cx);
            assert_eq!(root.selected, Some(("mac".into(), "other".into())));
            assert!(root.starting.is_empty());
            let key = ("mac".into(), "created".into());
            let session = root.retained[&key].clone();
            root.finish_starting("pending", "created".into(), cx);
            assert_eq!(root.retained[&key], session);
            root.select("mac".into(), "third".into(), client.clone(), cx);
            assert_eq!(
                root.retained[&key], session,
                "unsent draft survives navigation"
            );
            root.select("mac".into(), "created".into(), client, cx);
            assert_eq!(root.selected, Some(("mac".into(), "created".into())));
            assert_eq!(root.session.as_ref(), Some(&session));
        });
    }
}
