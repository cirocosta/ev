//! One explicit, non-reconnecting grant for the tab that owns this state.
use std::sync::Arc;

use ev_host::{BrowserCommand, BrowserElementRef, BrowserEventKind, BrowserId, BrowserReply};
use ev_live::{Hub, SessionKey, ViewerBrowserConnection};
use ev_protocol::viewer_browser as wire;
use ev_ui::{Edges, EventCx, Id, Ui};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::chrome::controls;
use crate::theme::{Styles, space};
use crate::wiring::{Inbox, Mail};

#[derive(Default, PartialEq, Eq)]
enum Phase {
    #[default]
    Human,
    Confirm,
    Start,
    Connecting,
    Agent,
    TakeControl,
    Revoking,
}

enum Message {
    Connected(ViewerBrowserConnection),
    Event(wire::ViewerEvent),
    Ended,
}

#[derive(Default)]
pub(super) struct Grant {
    phase: Phase,
    channel: Option<mpsc::Receiver<Message>>,
    worker: Option<tokio_util::sync::DropGuard>,
    connection: Option<ViewerBrowserConnection>,
    pending: Option<wire::Dispatch>,
    notice: &'static str,
}

impl Grant {
    pub(super) fn private(&self) -> bool {
        matches!(self.phase, Phase::Human | Phase::Confirm)
    }

    pub(super) fn controls(&mut self, ui: &mut Ui, styles: &Styles, ready: bool) {
        let (label, enabled) = match self.phase {
            Phase::Human => ("Share with session…", ready),
            Phase::Confirm => ("Cancel", true),
            Phase::Connecting | Phase::Agent => ("Take control", true),
            Phase::Start | Phase::TakeControl | Phase::Revoking => ("Please wait…", false),
        };
        if controls::text_button(
            ui,
            Id::new("control"),
            label,
            &styles.ui,
            Edges::xy(space::S8, space::S4),
            enabled,
        ) {
            self.notice = "";
            self.phase = match self.phase {
                Phase::Human => Phase::Confirm,
                Phase::Confirm => Phase::Human,
                _ => Phase::TakeControl,
            };
            ui.request_frame();
        }
    }

    pub(super) fn disclosure(
        &mut self,
        ui: &mut Ui,
        styles: &Styles,
        title: &str,
        owner: &SessionKey,
    ) {
        if self.phase == Phase::Confirm {
            let text = format!(
                "Share this tab with “{title}” on {}? The session can read text, see screenshots, and interact with your current page.",
                owner.machine
            );
            let layout = ev_ui::Style::column()
                .size(ev_ui::Sizing::GROW, ev_ui::Sizing::FIT)
                .padding(Edges::xy(space::S8, space::S4))
                .gap(space::S8);
            ui.container(Id::new("consent"), &layout, |ui| {
                ui.label(Id::new("disclosure"), &text, &styles.label, true);
                if controls::button(
                    ui,
                    styles,
                    None,
                    Id::new("share"),
                    controls::Button::new(controls::Kind::Primary, "Share this tab"),
                ) {
                    self.phase = Phase::Start;
                    ui.request_frame();
                }
            });
        } else {
            let status = match self.phase {
                Phase::Connecting => "Connecting to session…",
                Phase::Agent => "Session has control",
                Phase::Revoking => "Local control restored. Waiting for session confirmation…",
                _ => self.notice,
            };
            if !status.is_empty() {
                ui.label(Id::new("control-status"), status, &styles.label, true);
            }
        }
    }

    pub(super) fn advance(
        &mut self,
        cx: &mut EventCx,
        id: BrowserId,
        owner: &SessionKey,
        hub: &Hub,
        inbox: &Arc<Inbox>,
        waker: &ev_host::Waker,
    ) {
        if self.phase == Phase::Start {
            if cx
                .browser_command(id, BrowserCommand::ReturnToAgent)
                .is_ok()
            {
                self.connect(owner, hub, inbox.clone(), waker.clone());
            } else {
                self.retire("This page cannot be shared.");
            }
            cx.request_frame();
        } else if self.phase == Phase::TakeControl {
            let _ = cx.browser_command(id, BrowserCommand::TakeControl);
            self.pending = None;
            self.phase = Phase::Revoking;
            if let Some(connection) = &self.connection {
                connection.revoke();
            }
            cx.request_frame();
        }
        while let Some(message) = self.channel.as_mut().and_then(|rx| rx.try_recv().ok()) {
            match message {
                Message::Connected(connection) => {
                    if self.phase == Phase::Revoking {
                        connection.revoke();
                    }
                    self.connection = Some(connection);
                }
                Message::Event(wire::ViewerEvent::Ready { .. }) => {
                    if self.phase == Phase::Connecting {
                        self.phase = Phase::Agent;
                    }
                }
                Message::Event(wire::ViewerEvent::Dispatch(dispatch)) => {
                    if self.phase == Phase::Agent
                        && self
                            .connection
                            .as_ref()
                            .is_some_and(ViewerBrowserConnection::accepts_commands)
                    {
                        self.dispatch(cx, id, dispatch);
                    }
                }
                Message::Event(wire::ViewerEvent::Revoked) => {
                    let _ = cx.browser_command(id, BrowserCommand::TakeControl);
                    self.retire("Session access ended.");
                }
                Message::Ended => {
                    let _ = cx.browser_command(id, BrowserCommand::TakeControl);
                    self.retire("Connection ended. Session revocation could not be confirmed.");
                }
            }
            cx.request_frame();
        }
    }

    fn connect(&mut self, owner: &SessionKey, hub: &Hub, inbox: Arc<Inbox>, waker: ev_host::Waker) {
        let connect = hub.attach_viewer_browser(owner, wire::REVIEW_URL.to_owned());
        let (tx, rx) = mpsc::channel(2);
        let cancel = CancellationToken::new();
        self.worker = Some(cancel.clone().drop_guard());
        self.channel = Some(rx);
        self.phase = Phase::Connecting;
        hub.spawn_owned(move |shutdown| async move {
            let send = |message| async {
                tx.send(message).await.ok()?;
                inbox.push(Mail::BrowserWake, &waker);
                Some(())
            };
            let run = async {
                let connection = connect.await.ok()?;
                let events = connection.events.clone();
                send(Message::Connected(connection)).await?;
                while let Ok(Ok(event)) = events.recv().await {
                    let ended = matches!(event, wire::ViewerEvent::Revoked);
                    send(Message::Event(event)).await?;
                    if ended {
                        break;
                    }
                }
                Some(())
            };
            tokio::select! {
                () = shutdown.cancelled() => (),
                () = cancel.cancelled() => (),
                _ = run => { send(Message::Ended).await; }
            }
        });
    }

    pub(super) fn hidden(&mut self) {
        if self.phase == Phase::Agent
            && let Some(pending) = self.pending.take()
        {
            self.respond(
                pending.ticket,
                wire::Reply::Failed {
                    outcome: wire::Outcome::Unknown,
                },
            );
        }
    }

    pub(super) fn content_stopped(&mut self) {
        if !self.private() {
            self.phase = Phase::TakeControl;
        }
    }

    fn retire(&mut self, notice: &'static str) {
        *self = Self {
            notice,
            ..Self::default()
        };
    }

    fn dispatch(&mut self, cx: &mut EventCx, id: BrowserId, dispatch: wire::Dispatch) {
        let request = dispatch.ticket;
        let target = |r: &wire::ElementRef| BrowserElementRef {
            document: r.document,
            element: r.element,
        };
        let command = match &dispatch.command {
            wire::Command::Screenshot { document } => Some(BrowserCommand::Screenshot {
                request,
                document: *document,
            }),
            wire::Command::Snapshot => Some(BrowserCommand::Snapshot { request }),
            wire::Command::Open { url } if url == wire::REVIEW_URL => {
                Some(BrowserCommand::Snapshot { request })
            }
            wire::Command::Read { r#ref } => Some(BrowserCommand::Read {
                request,
                target: target(r#ref),
            }),
            wire::Command::Wait {
                r#ref,
                text,
                timeout_ms,
            } => Some(BrowserCommand::Wait {
                request,
                target: target(r#ref),
                text: text.clone(),
                timeout_ms: *timeout_ms,
            }),
            wire::Command::Select { r#ref, text } => Some(BrowserCommand::Select {
                request,
                target: target(r#ref),
                text: text.clone(),
            }),
            wire::Command::Scroll {
                document,
                direction,
                amount,
            } => Some(BrowserCommand::Scroll {
                request,
                document: *document,
                direction: match direction {
                    wire::Direction::Up => ev_host::BrowserDirection::Up,
                    wire::Direction::Down => ev_host::BrowserDirection::Down,
                    wire::Direction::Left => ev_host::BrowserDirection::Left,
                    wire::Direction::Right => ev_host::BrowserDirection::Right,
                },
                amount: *amount,
            }),
            wire::Command::Back { document }
            | wire::Command::Forward { document }
            | wire::Command::Reload { document } => Some(BrowserCommand::History {
                request,
                document: *document,
                movement: match dispatch.command {
                    wire::Command::Back { .. } => ev_host::BrowserHistory::Back,
                    wire::Command::Forward { .. } => ev_host::BrowserHistory::Forward,
                    _ => ev_host::BrowserHistory::Reload,
                },
            }),
            wire::Command::Click { r#ref } => Some(BrowserCommand::Click {
                request,
                target: target(r#ref),
            }),
            wire::Command::Fill { r#ref, text } => Some(BrowserCommand::Fill {
                request,
                target: target(r#ref),
                text: text.clone(),
            }),
            _ => None,
        };
        if self.pending.is_none() && command.is_some_and(|c| cx.browser_command(id, c).is_ok()) {
            self.pending = Some(dispatch);
        } else {
            self.respond(
                request,
                wire::Reply::Failed {
                    outcome: wire::Outcome::NotDispatched,
                },
            );
        }
    }

    pub(super) fn event(&mut self, event: &BrowserEventKind) {
        let BrowserEventKind::Reply { request, result } = event else {
            return;
        };
        if self.phase != Phase::Agent || self.pending.as_ref().is_none_or(|p| p.ticket != *request)
        {
            return;
        }
        let dispatch = self
            .pending
            .take()
            .expect("matched pending browser request");
        let reply = match (result, dispatch.command) {
            (Ok(BrowserReply::Screenshot { png, .. }), wire::Command::Screenshot { .. }) => {
                wire::Reply::Screenshot(Arc::clone(png))
            }
            (Ok(BrowserReply::Snapshot(s)), wire::Command::Open { url }) if s.url == url => {
                wire::Reply::Opened {
                    document: s.document,
                }
            }
            (
                Ok(BrowserReply::Opened { document }),
                wire::Command::Back { .. }
                | wire::Command::Forward { .. }
                | wire::Command::Reload { .. },
            ) => wire::Reply::Opened {
                document: *document,
            },
            (Ok(BrowserReply::Opened { document }), wire::Command::Click { .. }) => {
                wire::Reply::Changed {
                    document: *document,
                }
            }
            (Ok(BrowserReply::Snapshot(s)), wire::Command::Snapshot) => wire::Reply::Snapshot {
                document: s.document,
                text: s.text.clone(),
                elements: s
                    .controls
                    .iter()
                    .map(|c| wire::Element {
                        r#ref: wire::ElementRef {
                            document: c.target.document,
                            element: c.target.element,
                        },
                        control: match c.kind {
                            ev_host::BrowserControlKind::Click => wire::Control::Click,
                            ev_host::BrowserControlKind::Fill => wire::Control::Fill,
                            ev_host::BrowserControlKind::Select => wire::Control::Select,
                        },
                        label: c.name.clone(),
                        options: c.options.clone(),
                    })
                    .collect(),
            },
            (
                Ok(BrowserReply::Changed),
                wire::Command::Click { r#ref }
                | wire::Command::Fill { r#ref, .. }
                | wire::Command::Select { r#ref, .. },
            ) => wire::Reply::Changed {
                document: r#ref.document,
            },
            (Ok(BrowserReply::Changed), wire::Command::Scroll { document, .. }) => {
                wire::Reply::Changed { document }
            }
            (
                Ok(BrowserReply::Read { document, text }),
                wire::Command::Read { .. } | wire::Command::Wait { .. },
            ) => wire::Reply::Read {
                document: *document,
                text: text.clone(),
            },
            (Err(ev_host::BrowserError::TimedOut), wire::Command::Wait { .. }) => {
                wire::Reply::Failed {
                    outcome: wire::Outcome::TimedOut,
                }
            }
            _ => wire::Reply::Failed {
                outcome: wire::Outcome::Unknown,
            },
        };
        self.respond(*request, reply);
    }

    fn respond(&mut self, ticket: u64, reply: wire::Reply) {
        if self
            .connection
            .as_ref()
            .is_none_or(|conn| conn.respond(ticket, reply).is_err())
        {
            self.phase = Phase::TakeControl;
        }
    }
}
