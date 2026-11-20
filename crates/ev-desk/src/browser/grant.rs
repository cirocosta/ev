//! One explicit, non-reconnecting grant for the notebook that owns this state.
use std::sync::Arc;

use ev_host::{
    BrowserCommand, BrowserElementRef, BrowserError, BrowserEventKind, BrowserId, BrowserReply,
};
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
    pending: Option<(BrowserId, wire::Dispatch)>,
    notice: &'static str,
}

impl Grant {
    pub(super) fn private(&self) -> bool {
        matches!(self.phase, Phase::Human | Phase::Confirm)
    }

    pub(super) fn commands_allowed(&self) -> bool {
        self.phase == Phase::Agent
            && self
                .connection
                .as_ref()
                .is_some_and(ViewerBrowserConnection::accepts_commands)
    }

    pub(super) fn has_pending_reply(&self) -> bool {
        self.pending.is_some()
    }

    pub(super) fn controls(&mut self, ui: &mut Ui, styles: &Styles, ready: bool) -> bool {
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
            let opening_consent = self.phase == Phase::Human;
            self.notice = "";
            self.phase = match self.phase {
                Phase::Human => Phase::Confirm,
                Phase::Confirm => Phase::Human,
                _ => Phase::TakeControl,
            };
            ui.request_frame();
            return opening_consent;
        }
        false
    }

    pub(super) fn disclosure(
        &mut self,
        ui: &mut Ui,
        styles: &Styles,
        title: &str,
        owner: &SessionKey,
        active: bool,
    ) {
        if self.phase == Phase::Confirm && active {
            let text = format!(
                "Share this notebook with “{title}” on {}? The session can read text, take screenshots, and interact with these pages, including your edits. It can also open, switch, and close notebook tabs.",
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
                    controls::Button::new(controls::Kind::Primary, "Share this notebook"),
                ) {
                    self.phase = Phase::Start;
                    ui.request_frame();
                }
            });
        } else {
            let status = match self.phase {
                Phase::Connecting => "Connecting to session…",
                Phase::Agent if active => "Session has control",
                Phase::Agent => "Session has control · inactive tab",
                Phase::Revoking => "Local control restored. Waiting for session confirmation…",
                _ => self.notice,
            };
            super::status_line(ui, styles, Id::new("control-status"), status);
        }
    }

    pub(super) fn advance(
        &mut self,
        cx: &mut EventCx,
        members: &[BrowserId],
        ready: impl FnOnce() -> bool,
        route: (&Hub, &Arc<Inbox>, &ev_host::Waker),
        owner: &SessionKey,
    ) -> Option<wire::Dispatch> {
        if self.phase == Phase::Start {
            if ready()
                && members.iter().all(|&id| {
                    cx.browser_command(id, BrowserCommand::ReturnToAgent)
                        .is_ok()
                })
            {
                let (hub, inbox, waker) = route;
                self.connect(owner, hub, inbox.clone(), waker.clone());
            } else {
                Self::take_control(cx, members);
                self.retire("This notebook cannot be shared.");
            }
            cx.request_frame();
        } else if self.phase == Phase::TakeControl {
            Self::take_control(cx, members);
            self.pending = None;
            self.phase = Phase::Revoking;
            if let Some(connection) = &self.connection {
                connection.revoke();
            }
            cx.request_frame();
        }
        while let Some(message) = self.channel.as_mut().and_then(|rx| rx.try_recv().ok()) {
            cx.request_frame();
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
                    if self.commands_allowed() {
                        return Some(dispatch);
                    }
                }
                Message::Event(wire::ViewerEvent::Revoked) => {
                    Self::take_control(cx, members);
                    self.retire("Session access ended.");
                }
                Message::Ended => {
                    Self::take_control(cx, members);
                    self.retire(if self.phase == Phase::Connecting {
                        "Sharing could not start. You have control."
                    } else {
                        "Connection ended. Session revocation could not be confirmed."
                    });
                }
            }
        }
        None
    }

    fn take_control(cx: &mut EventCx, members: &[BrowserId]) {
        for &id in members {
            let _ = cx.browser_command(id, BrowserCommand::TakeControl);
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

    pub(super) fn suppress_hidden(&mut self, visible: impl FnOnce(BrowserId) -> bool) {
        if self.phase == Phase::Agent
            && let Some((_, pending)) = self.pending.take_if(|(id, _)| !visible(*id))
        {
            self.refuse(pending.ticket, wire::Outcome::Unknown);
        }
    }

    pub(super) fn refuse(&mut self, ticket: u64, outcome: wire::Outcome) {
        self.respond(ticket, wire::Reply::Failed { outcome });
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

    pub(super) fn dispatch(&mut self, cx: &mut EventCx, id: BrowserId, dispatch: wire::Dispatch) {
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
                Some(BrowserCommand::OpenHome { request })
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
        let Some(command) = command.filter(|_| self.pending.is_none()) else {
            self.refuse(request, wire::Outcome::NotDispatched);
            return;
        };
        match cx.browser_command(id, command) {
            Ok(()) => self.pending = Some((id, dispatch)),
            Err(error) => self.refuse(request, Self::dispatch_failure(error)),
        }
    }

    fn dispatch_failure(error: BrowserError) -> wire::Outcome {
        // only preflight rejections prove that WebKit never received the command.
        match error {
            BrowserError::Unsupported
            | BrowserError::InvalidId
            | BrowserError::OriginDenied
            | BrowserError::Limit
            | BrowserError::Missing
            | BrowserError::Hidden
            | BrowserError::Loading
            | BrowserError::Denied
            | BrowserError::Busy
            | BrowserError::Stale
            | BrowserError::InvalidInput => wire::Outcome::NotDispatched,
            _ => wire::Outcome::Unknown,
        }
    }

    pub(super) fn event(&mut self, id: BrowserId, event: &BrowserEventKind) {
        let BrowserEventKind::Reply { request, result } = event else {
            return;
        };
        if self.phase != Phase::Agent
            || self
                .pending
                .as_ref()
                .is_none_or(|(source, p)| *source != id || p.ticket != *request)
        {
            return;
        }
        let (_, dispatch) = self
            .pending
            .take()
            .expect("matched pending browser request");
        self.respond(*request, Self::wire_reply(&dispatch.command, result));
    }

    fn wire_reply(
        command: &wire::Command,
        result: &Result<BrowserReply, BrowserError>,
    ) -> wire::Reply {
        match (result, command) {
            (Ok(BrowserReply::Screenshot { png, .. }), wire::Command::Screenshot { .. }) => {
                wire::Reply::Screenshot(Arc::clone(png))
            }
            (
                Ok(BrowserReply::Opened { document }),
                wire::Command::Open { .. }
                | wire::Command::Back { .. }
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
            (Ok(BrowserReply::Scrolled { moved }), wire::Command::Scroll { document, .. }) => {
                wire::Reply::Scrolled {
                    document: *document,
                    moved: *moved,
                }
            }
            (
                Ok(BrowserReply::Read { document, text }),
                wire::Command::Read { .. } | wire::Command::Wait { .. },
            ) => wire::Reply::Read {
                document: *document,
                text: text.clone(),
            },
            // the observer rejects these references and values before touching the page.
            (
                Err(BrowserError::Stale),
                wire::Command::Read { .. }
                | wire::Command::Wait { .. }
                | wire::Command::Click { .. },
            )
            | (
                Err(BrowserError::Stale | BrowserError::InvalidInput),
                wire::Command::Fill { .. } | wire::Command::Select { .. },
            ) => wire::Reply::Failed {
                outcome: wire::Outcome::NotDispatched,
            },
            (Err(BrowserError::TimedOut), wire::Command::Wait { .. }) => wire::Reply::Failed {
                outcome: wire::Outcome::TimedOut,
            },
            _ => wire::Reply::Failed {
                outcome: wire::Outcome::Unknown,
            },
        }
    }

    pub(super) fn respond(&mut self, ticket: u64, reply: wire::Reply) {
        if self
            .connection
            .as_ref()
            .is_none_or(|conn| conn.respond(ticket, reply).is_err())
        {
            self.phase = Phase::TakeControl;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_host::BrowserError::{ExecutionFailed, InvalidInput, OpenFailed, OutcomeUnknown, Stale};
    use wire::Outcome::{NotDispatched, Unknown};

    #[test]
    fn synchronous_dispatch_failures_preserve_uncertain_effects() {
        for (error, outcome) in [
            (ExecutionFailed, Unknown),
            (OutcomeUnknown, Unknown),
            (OpenFailed, Unknown),
            (Stale, NotDispatched),
            (InvalidInput, NotDispatched),
            (BrowserError::Hidden, NotDispatched),
        ] {
            assert_eq!(Grant::dispatch_failure(error), outcome, "{error:?}");
        }
    }

    #[test]
    fn native_rejections_preserve_known_and_uncertain_outcomes() {
        let target = wire::ElementRef {
            document: 2,
            element: 3,
        };
        let fill = wire::Command::Fill {
            r#ref: target,
            text: "note".into(),
        };
        let select = wire::Command::Select {
            r#ref: target,
            text: "missing".into(),
        };
        let click = wire::Command::Click { r#ref: target };
        for (command, error, outcome) in [
            (fill.clone(), Stale, NotDispatched),
            (select, InvalidInput, NotDispatched),
            (fill, OutcomeUnknown, Unknown),
            (click.clone(), Stale, NotDispatched),
            (click.clone(), OutcomeUnknown, Unknown),
            (click, ExecutionFailed, Unknown),
            (wire::Command::Reload { document: 2 }, OpenFailed, Unknown),
        ] {
            assert_eq!(
                Grant::wire_reply(&command, &Err(error)),
                wire::Reply::Failed { outcome },
                "{error:?}",
            );
        }
    }
}
