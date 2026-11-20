//! The browser lease orders observation admission with revocation.

use crate::{Result, Session, SessionError, lock, new_id};
use ev_protocol::viewer_browser::{Command, Dispatch, Grant, Outcome, Reply, Version};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const DEADLINE: Duration = Duration::from_secs(15);
const CHECK_CANCEL: Duration = Duration::from_millis(25);

struct Pending {
    ticket: u64,
    dispatched: bool,
    reply: Option<flume::Sender<Reply>>,
}

#[derive(Default)]
struct State {
    next: u64,
    pending: Option<Pending>,
}

pub(crate) struct Lease {
    grant: Grant,
    commands: mpsc::Sender<Dispatch>,
    ended: CancellationToken,
    state: Mutex<State>,
}

/// The exact session and upgraded socket that jointly own the lease.
pub struct ViewerBrowserAttachment {
    session: Arc<Session>,
    lease: Arc<Lease>,
    pub commands: mpsc::Receiver<Dispatch>,
}

impl ViewerBrowserAttachment {
    pub fn target(&self) -> &str {
        &self.lease.grant.target
    }

    pub fn ended(&self) -> impl Future<Output = ()> + use<> {
        self.lease.ended.clone().cancelled_owned()
    }

    /// Fence a queued command before it can reach this socket.
    pub fn dispatching(&self, ticket: u64) -> bool {
        let mut state = lock(&self.lease.state);
        if self.lease.ended.is_cancelled() {
            return false;
        }
        let Some(pending) = state
            .pending
            .as_mut()
            .filter(|pending| pending.ticket == ticket)
        else {
            return false;
        };
        pending.dispatched = true;
        true
    }

    /// Deliver to the owning call for admission. This receives bytes in memory only.
    pub fn reply(&self, ticket: u64, reply: Reply) {
        let mut state = lock(&self.lease.state);
        if self.lease.ended.is_cancelled() {
            return;
        }
        if let Some(pending) = state
            .pending
            .as_mut()
            .filter(|pending| pending.ticket == ticket && pending.dispatched)
            && let Some(reply_to) = pending.reply.take()
        {
            let _ = reply_to.try_send(reply);
        }
    }

    pub fn revoke(&self) {
        self.lease.revoke();
    }
}

impl Drop for ViewerBrowserAttachment {
    fn drop(&mut self) {
        self.revoke();
        lock(&self.session.viewer_browser).take_if(|current| Arc::ptr_eq(current, &self.lease));
    }
}

impl Lease {
    fn revoke(&self) {
        let mut state = lock(&self.state);
        self.ended.cancel();
        if let Some(pending) = &mut state.pending {
            pending.reply.take();
        }
    }

    fn execute(&self, command: &Command, cancelled: &AtomicBool) -> Reply {
        if !command.within_fixture_scope() || !self.grant.version.supports(command) {
            return Reply::Failed {
                outcome: Outcome::NotDispatched,
            };
        }
        let (send, result) = flume::bounded(1);
        let Some(ticket) = self.begin(command, cancelled, send) else {
            return Reply::Failed {
                outcome: Outcome::NotDispatched,
            };
        };
        let deadline = Instant::now() + DEADLINE;
        let reply = loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if cancelled.load(Ordering::Acquire) || remaining.is_zero() {
                self.revoke();
                break None;
            }
            match result.recv_timeout(CHECK_CANCEL.min(remaining)) {
                Ok(reply) => break Some(reply),
                Err(flume::RecvTimeoutError::Disconnected) => break None,
                Err(flume::RecvTimeoutError::Timeout) => (),
            }
        };
        self.admit(ticket, command, reply, cancelled)
    }

    fn begin(
        &self,
        command: &Command,
        cancelled: &AtomicBool,
        send: flume::Sender<Reply>,
    ) -> Option<u64> {
        let mut state = lock(&self.state);
        if self.ended.is_cancelled() || cancelled.load(Ordering::Acquire) || state.pending.is_some()
        {
            return None;
        }
        state.next += 1;
        let ticket = state.next;
        if self
            .commands
            .try_send(Dispatch {
                ticket,
                command: command.clone(),
            })
            .is_err()
        {
            return None;
        }
        state.pending = Some(Pending {
            ticket,
            dispatched: false,
            reply: Some(send),
        });
        Some(ticket)
    }

    fn admit(
        &self,
        ticket: u64,
        command: &Command,
        reply: Option<Reply>,
        cancelled: &AtomicBool,
    ) -> Reply {
        let mut state = lock(&self.state);
        let Some(pending) = state.pending.take_if(|pending| pending.ticket == ticket) else {
            return Reply::Failed {
                outcome: Outcome::NotDispatched,
            };
        };
        // revoke and admission both take this lock. Only accepted data may go
        // on to storage or the tool transcript, and neither holds this lock.
        if !self.ended.is_cancelled()
            && !cancelled.load(Ordering::Acquire)
            && let Some(reply) = reply.filter(|reply| self.grant.version.admits(command, reply))
        {
            return reply;
        }
        if cancelled.load(Ordering::Acquire) {
            self.ended.cancel();
        }
        Reply::Failed {
            outcome: if pending.dispatched {
                Outcome::Unknown
            } else {
                Outcome::NotDispatched
            },
        }
    }
}

impl Session {
    pub fn attach_viewer_browser(
        self: &Arc<Self>,
        client: &str,
        version: Version,
    ) -> Result<ViewerBrowserAttachment> {
        // admission shares the same order as session close/delete/shutdown.
        let owner = lock(&self.inner);
        self.action(&owner, client)?;
        if owner.ending() || owner.state.session["pod"].is_object() {
            return Err(SessionError::conflict(
                "this session cannot grant a viewer browser",
            ));
        }
        let mut active = lock(&self.viewer_browser);
        if active
            .as_ref()
            .is_some_and(|lease| !lease.ended.is_cancelled())
        {
            return Err(SessionError::conflict(
                "this session already has a browser grant",
            ));
        }
        let (send, commands) = mpsc::channel(1);
        let lease = Arc::new(Lease {
            grant: Grant {
                target: new_id(),
                version,
            },
            commands: send,
            ended: CancellationToken::new(),
            state: Mutex::default(),
        });
        *active = Some(lease.clone());
        Ok(ViewerBrowserAttachment {
            session: self.clone(),
            lease,
            commands,
        })
    }

    pub(crate) fn revoke_viewer_browser(&self) {
        if let Some(active) = lock(&self.viewer_browser).take() {
            active.revoke();
        }
    }

    pub(crate) fn viewer_browser_grant(&self) -> Option<Grant> {
        lock(&self.viewer_browser)
            .as_ref()
            .filter(|active| !active.ended.is_cancelled())
            .map(|active| active.grant.clone())
    }

    pub(crate) fn execute_viewer_browser(
        &self,
        target: &str,
        command: &Command,
        cancelled: &AtomicBool,
    ) -> Reply {
        let active = lock(&self.viewer_browser)
            .as_ref()
            .filter(|active| active.grant.target == target)
            .cloned();
        active.map_or(
            Reply::Failed {
                outcome: Outcome::NotDispatched,
            },
            |active| active.execute(command, cancelled),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ev_protocol::model::ToolCall;
    use ev_tools::{ToolExtension, integrations::BrowserTools};
    use serde_json::json;

    fn png(color: [u8; 4]) -> Vec<u8> {
        let raster = image::RgbaImage::from_pixel(1, 1, image::Rgba(color));
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(raster)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        bytes.into_inner()
    }

    #[test]
    fn screenshot_admission_and_revoke_share_an_order() {
        let root = std::env::temp_dir().join(format!("ev-browser-admission-{}", new_id()));
        let manager =
            crate::Manager::open(crate::tests::private_config(root.join("sessions"))).unwrap();
        let session = manager
            .create(
                &new_id(),
                root.to_str().unwrap(),
                Vec::new(),
                crate::Settings {
                    permissions: "ask".into(),
                    ..Default::default()
                },
                None,
            )
            .unwrap();
        let accepted = png([0, 0, 0, 255]);
        let late = png([255, 255, 255, 255]);
        assert_ne!(accepted, late);
        let mut admitted_reference = String::new();
        let cancelled = AtomicBool::new(false);
        for (revoke_first, bytes) in [(false, accepted.clone()), (true, late)] {
            let bytes: Arc<[u8]> = bytes.into();
            let attachment = session
                .attach_viewer_browser("browser-fixture", Version::Current)
                .unwrap();
            let target = attachment.target().to_owned();
            let transport = Mutex::new(attachment);
            // Feed the same session receipt and admission paths as the WebSocket
            // but stop at the exact point between them. The browser adapter and
            // its blob store are production code.
            let tool = BrowserTools::new(
                ev_browser::Config {
                    directory: root.clone(),
                    environment: std::collections::BTreeMap::new(),
                },
                session.blob_store(),
            )
            .with_viewer(
                || None,
                move |target, command, cancelled| {
                    let mut attachment = lock(&transport);
                    assert_eq!(attachment.target(), target);
                    let (respond, received) = flume::bounded(1);
                    let ticket = attachment.lease.begin(command, cancelled, respond).unwrap();
                    assert_eq!(attachment.commands.try_recv().unwrap().ticket, ticket);
                    assert!(attachment.dispatching(ticket));
                    attachment.reply(ticket, Reply::Screenshot(bytes.clone()));
                    let received = received.try_recv().unwrap();
                    if revoke_first {
                        attachment.revoke();
                    }
                    let reply = attachment
                        .lease
                        .admit(ticket, command, Some(received), cancelled);
                    if !revoke_first {
                        attachment.revoke();
                    }
                    reply
                },
            );
            let result = tool.execute(
                &ToolCall {
                    name: "browser".into(), id: "fixture".into(),
                    arguments: json!({"backend":"viewer","target":target,"action":"screenshot","document":1}),
                },
                &cancelled,
            ).unwrap();
            if revoke_first {
                assert!(result.failed);
                assert!(result.text.contains("outcome unknown"));
                assert!(result.attachments.is_empty());
            } else {
                assert!(!result.failed, "{}", result.text);
                admitted_reference.clone_from(&result.attachments[0].r#ref);
            }
            assert_eq!(
                std::fs::read_dir(session.blob_directory()).unwrap().count(),
                1
            );
            assert_eq!(session.blob(&admitted_reference).unwrap(), accepted);
        }
        manager.shutdown().unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }
}
