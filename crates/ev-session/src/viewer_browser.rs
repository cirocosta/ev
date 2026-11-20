//! The browser lease orders observation admission with revocation.

use crate::{Result, Session, SessionError, lock, new_id};
use ev_protocol::viewer_browser::{Command, Dispatch, Outcome, Reply};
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
    target: String,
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
        &self.lease.target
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

    fn execute(&self, command: Command, cancelled: &AtomicBool) -> Reply {
        if !command.within_fixture_scope() {
            return Reply::Failed {
                outcome: Outcome::NotDispatched,
            };
        }
        let (send, result) = flume::bounded(1);
        let Some(ticket) = self.begin(&command, cancelled, send) else {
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
        self.admit(ticket, &command, reply, cancelled)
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
            && let Some(reply) = reply.filter(|reply| reply.matches(command))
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
    pub fn attach_viewer_browser(self: &Arc<Self>) -> Result<ViewerBrowserAttachment> {
        // admission shares the same order as session close/delete/shutdown.
        let owner = lock(&self.inner);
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
            target: new_id(),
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

    pub(crate) fn viewer_browser_target(&self) -> Option<String> {
        lock(&self.viewer_browser)
            .as_ref()
            .filter(|active| !active.ended.is_cancelled())
            .map(|active| active.target.clone())
    }

    pub(crate) fn execute_viewer_browser(
        &self,
        target: &str,
        command: Command,
        cancelled: &AtomicBool,
    ) -> Reply {
        let active = lock(&self.viewer_browser)
            .as_ref()
            .filter(|active| active.target == target)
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

    #[test]
    fn screenshot_admission_and_revoke_share_an_order() {
        let cancelled = AtomicBool::new(false);
        for revoke_first in [true, false] {
            let (commands, mut queued) = mpsc::channel(1);
            let lease = Lease {
                target: new_id(),
                commands,
                ended: CancellationToken::new(),
                state: Mutex::default(),
            };
            let command = Command::Screenshot { document: 1 };
            let (respond, _) = flume::bounded(1);
            let ticket = lease.begin(&command, &cancelled, respond).unwrap();
            assert_eq!(queued.try_recv().unwrap().ticket, ticket);
            lock(&lease.state).pending.as_mut().unwrap().dispatched = true;
            // The bytes have reached the owning call but its admission has
            // not run. Revoking here must still discard them.
            if revoke_first {
                lease.revoke();
            }
            let bytes = b"\x89PNG\r\n\x1a\n".to_vec();
            let result = lease.admit(
                ticket,
                &command,
                Some(Reply::Screenshot(bytes.clone())),
                &cancelled,
            );
            if revoke_first {
                assert_eq!(
                    result,
                    Reply::Failed {
                        outcome: Outcome::Unknown
                    }
                );
            } else {
                lease.revoke();
                assert_eq!(result, Reply::Screenshot(bytes));
            }
            let (respond, _) = flume::bounded(1);
            assert!(lease.begin(&command, &cancelled, respond).is_none());
        }
    }
}
