//! The local empty session becomes a followed session without replacing its composer.

use std::collections::HashSet;
use std::sync::Arc;

use ev_client::Client;
use ev_gui::{
    App, Context, Entity, EventEmitter, ExternalPaths, FocusHandle, IntoElement, ParentElement,
    Styled, Window, div, prelude::*,
};

use super::SessionView;
use crate::editor::{Editor, EditorEvent};
use crate::images::Prepared;

pub(crate) struct Event(pub EditorEvent);
impl EventEmitter<Event> for SessionView {}

pub(super) struct State {
    pub pending: bool,
    pub frozen: HashSet<u64>,
    pub send: FocusHandle,
    pub defaults: ev_protocol::Settings,
}

#[derive(Clone)]
pub(crate) struct Image {
    pub key: u64,
    pub name: String,
    pub prepared: Arc<Prepared>,
}

pub(crate) use super::canvases::Transfer as Canvas;

pub(crate) struct Origin {
    pub canvases: Vec<Canvas>,
    pub view: Entity<SessionView>,
    pub images: Vec<Image>,
    pub uploaded: Vec<ev_protocol::Attachment>,
}

impl SessionView {
    pub(crate) fn empty(machine: String, client: Client, cx: &mut Context<Self>) -> Self {
        let (_, rx) = async_channel::unbounded();
        let mut view = Self::with_feed(
            machine,
            String::new(),
            client,
            std::rc::Rc::default(),
            rx,
            cx,
        );
        view.initial = Some(State {
            pending: false,
            frozen: HashSet::new(),
            send: cx.focus_handle(),
            defaults: ev_protocol::Settings::default(),
        });
        view.editor.update(cx, |editor, _| {
            editor.set_placeholder("Send a message. Type @ to add context");
        });
        view
    }

    pub(crate) fn composer_editor(&self) -> Entity<Editor> {
        self.editor.clone()
    }

    pub(crate) fn initial_send_focus(&self) -> FocusHandle {
        self.initial.as_ref().expect("empty session").send.clone()
    }

    pub(super) fn initial_label<'a>(&self, value: &'a str, fallback: &'a str) -> &'a str {
        if self.initial.is_some() && value.is_empty() {
            fallback
        } else {
            value
        }
    }

    pub(crate) fn initial_settings(&self) -> ev_protocol::Change {
        let (model, effort) = self.picked();
        ev_protocol::Change {
            provider: self.picked_provider().into(),
            model,
            effort,
        }
    }

    pub(crate) fn initial_has_work(&self, cx: &App) -> bool {
        self.has_local_work(cx) || self.dirty_draft(cx)
    }

    pub(crate) fn retarget_empty(
        &mut self,
        machine: &str,
        client: &Client,
        cx: &mut Context<Self>,
    ) {
        let Some(initial) = &mut self.initial else {
            return;
        };
        if initial.pending
            || (self.machine == machine && self.client.endpoint() == client.endpoint())
        {
            return;
        }
        self.machine = machine.into();
        self.client = client.clone();
        initial.defaults = ev_protocol::Settings::default();
        self.models = ev_client::Models::default();
        self.choice = ev_protocol::Change::default();
        self.picker = None;
        self.refresh_services(cx);
    }

    pub(crate) fn prepare_empty(&mut self, images: &[Image], cx: &mut Context<Self>) {
        let initial = self.initial.as_mut().expect("empty session");
        initial.pending = true;
        initial.frozen = images.iter().map(|image| image.key).collect();
        self.editor.update(cx, |editor, cx| {
            editor.set_text("", cx);
            editor.set_suggesting(false);
        });
        self.notice = Some("Preparing your session; your next draft stays here".into());
        self.panes.box_changed();
        cx.notify();
    }

    pub(crate) fn bind_empty(
        &mut self,
        id: &str,
        client: Client,
        clients: super::Clients,
        origin: &Origin,
        cx: &mut Context<Self>,
    ) {
        let Some(initial) = self.initial.take() else {
            return;
        };
        self.id = id.into();
        self.client = client;
        self.clients = clients;
        self.bind_initial_images(&initial.frozen, &origin.images, &origin.uploaded, cx);
        self.bind_initial_canvases(&origin.canvases);
        self.reviewing = super::reviewing::Reviewing::new(&self.machine, &self.id, cx);
        self.connection = super::Connection::Connecting;
        self.follow_task = Self::follow_session(self.client.clone(), self.id.clone(), cx);
        Self::fetch_verdicts(self.client.clone(), self.id.clone(), cx);
        self.notice = None;
        self.sync_placeholder(cx);
        self.panes.box_changed();
        cx.notify();
    }

    pub(super) fn initial_send(&mut self, queue: bool, cx: &mut Context<Self>) -> bool {
        let event = if queue {
            EditorEvent::Queue
        } else {
            EditorEvent::Send
        };
        self.initial_event(event, cx)
    }

    pub(super) fn initial_event(&mut self, event: EditorEvent, cx: &mut Context<Self>) -> bool {
        let Some(initial) = &self.initial else {
            return false;
        };
        if matches!(
            event,
            EditorEvent::Send
                | EditorEvent::Queue
                | EditorEvent::Move(_)
                | EditorEvent::Complete
                | EditorEvent::Interrupt
        ) {
            if !initial.pending {
                cx.emit(Event(event));
            }
            return true;
        }
        false
    }

    pub(super) fn empty_surface(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ev_gui::AnyElement {
        let view = cx.entity();
        let composer = self.composer(&view, window, cx);
        let body = if let Some(draft) = &self.draft {
            draft.split(div().into_any_element(), cx)
        } else {
            composer
        };
        div()
            .w_full()
            .min_w_0()
            .on_drop(cx.listener(|view, paths: &ExternalPaths, _, cx| {
                view.attach_paths(paths.paths(), cx);
            }))
            .children(self.preview_overlay(window, &view, cx))
            .children(self.canvas_overlay(window, cx))
            .child(body)
            .into_any_element()
    }
}
