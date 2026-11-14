//! One session's follow: route it to its machine, stream, and map what
//! the client reports to signals.

use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::Duration;

use ev_client::Transport;
use ev_protocol::Jitter;
use tokio::sync::mpsc::Sender;
use tokio::time::{Instant, sleep};
use tokio_util::sync::CancellationToken;

use super::Inner;
use crate::directory::SessionKey;
use crate::source::{Batch, Signal};

/// How long a follow waits for a machine that is not known before it
/// says so.
const UNKNOWN_AFTER: Duration = Duration::from_secs(10);
/// How often a follow of an unknown machine asks discovery again, at
/// most.
const ASK_EVERY: Duration = Duration::from_secs(2);
/// The wait before a follow tries again after the server refused it for
/// a reason a retry may not mend; the hub learns of it as `Lost`.
const REFUSED_WAIT: Duration = Duration::from_secs(5);

impl Inner {
    /// The transport of `machine`, once the local server's discovery
    /// names it. `None` when `cancel` fires first or `out` is closed.
    /// After `UNKNOWN_AFTER` the folder is told once, through `out`, and
    /// the wait goes on.
    pub(super) async fn route(
        &self,
        machine: &str,
        cancel: &CancellationToken,
        out: &Sender<Batch>,
    ) -> Option<Transport> {
        let mut changes = self.registry.subscribe();
        let started = Instant::now();
        let mut said = false;
        loop {
            if let Some(transport) = self.registry.transport(machine) {
                return Some(transport);
            }
            tokio::select! {
                () = cancel.cancelled() => return None,
                _ = self.discover(ASK_EVERY) => {}
            }
            if let Some(transport) = self.registry.transport(machine) {
                return Some(transport);
            }
            if !said && started.elapsed() >= UNKNOWN_AFTER {
                said = true;
                let lost = Signal::Lost(format!("machine {machine} is not known").into());
                let sent = tokio::select! {
                    () = cancel.cancelled() => false,
                    sent = out.send(Batch::now(vec![lost])) => sent.is_ok(),
                };
                if !sent {
                    return None;
                }
            }
            tokio::select! {
                () = cancel.cancelled() => return None,
                _ = changes.changed() => {}
                () = sleep(ASK_EVERY) => {}
            }
        }
    }
}

/// Follows `session` until cancelled, its `close` event, a missing
/// session, or the receiver of `out` is gone.
pub(super) async fn run(
    inner: Arc<Inner>,
    session: SessionKey,
    after: u64,
    cancel: CancellationToken,
    out: Sender<Batch>,
) {
    let Some(transport) = inner.route(&session.machine, &cancel, &out).await else {
        return;
    };
    // the last persisted sequence delivered, to resume after a refusal.
    let mut seq = after;
    let mut jitter = Jitter::new();
    loop {
        let result = transport
            .follow_batches(&session.id, seq, cancel.clone(), |signals| {
                for signal in &signals {
                    match signal {
                        ev_client::Signal::Event(event) if event.seq > 0 => seq = event.seq,
                        ev_client::Signal::Unreadable(at, _) => seq = *at,
                        ev_client::Signal::Reset => seq = 0,
                        _ => {}
                    }
                }
                let batch = Batch::now(signals.into_iter().map(Signal::from).collect());
                let (out, cancel) = (&out, &cancel);
                async move {
                    // awaiting a full channel is the back-pressure.
                    let sent = tokio::select! {
                        () = cancel.cancelled() => false,
                        sent = out.send(batch) => sent.is_ok(),
                    };
                    if sent {
                        ControlFlow::Continue(())
                    } else {
                        ControlFlow::Break(())
                    }
                }
            })
            .await;
        let error = match result {
            Ok(()) => return,
            Err(error) => error,
        };
        if error.code() == Some("not_found") {
            // the hub's supervisor starts the follow again.
            say(&out, &cancel, Signal::Missing).await;
            return;
        }
        // another refusal: report it and ask again after a wait.
        if !say(&out, &cancel, Signal::Lost(error.to_string().into())).await {
            return;
        }
        tokio::select! {
            () = cancel.cancelled() => return,
            () = sleep(jitter.at_least(REFUSED_WAIT)) => {}
        }
    }
}

/// Sends one signal; whether it went.
async fn say(out: &Sender<Batch>, cancel: &CancellationToken, signal: Signal) -> bool {
    tokio::select! {
        () = cancel.cancelled() => false,
        sent = out.send(Batch::now(vec![signal])) => sent.is_ok(),
    }
}
