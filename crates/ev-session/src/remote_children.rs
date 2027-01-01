//! What a session asks of its children and peers on other machines.
use crate::{ErrorCode, Result, SessionError};
use ev_protocol::{
    Input,
    peer::{Mail, MailReceipt, PeerList, PeerPage},
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

mod observation;
mod pool;
pub use observation::{ObservationEvidence, RetiredObservation};
pub use pool::RemotePool;
#[cfg(test)]
pub(crate) use pool::tests;

const CALL_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteHandle {
    pub machine: String,
    pub session: String,
    pub client: String,
}
/// The client identity a parent holds on a remote child session.
pub(crate) fn parent_client(session: &str) -> String {
    format!("ev-parent-{session}")
}

/// Claims outbound mutations through the parent before sending them.
/// A declined claim returns no handle. A claim error prevents the send and propagates.
pub type PreparedLaunch<'a> =
    Box<dyn FnOnce(&AtomicBool, &dyn Fn() -> Result<bool>) -> Result<Option<RemoteHandle>> + 'a>;

/// Runs a short operation under the parent owner lock, if still current.
#[doc(hidden)]
pub type ObservationFence<'a> = dyn Fn(&mut dyn FnMut()) -> bool + 'a;

pub trait RemoteChildren: Send + Sync {
    /// Account-trusted validated tree coordination; unavailable on older servers.
    fn coordinate(
        &self,
        _machine: &str,
        _session: &str,
        _request: &ev_protocol::coordination::CoordinationRequest,
        _timeout: Duration,
        _cancel: &AtomicBool,
    ) -> Result<ev_protocol::coordination::CoordinationResponse> {
        Err(peers_unavailable())
    }
    fn models(&self, machine: &str, cancel: &AtomicBool) -> Result<Value>;
    fn launch(
        &self,
        machine: &str,
        description: Value,
        input: Input,
        cancel: &AtomicBool,
    ) -> Result<RemoteHandle>;
    /// Resolves and validates a launch without creating a child or sending input.
    fn prepare_launch(
        &self,
        machine: &str,
        description: Value,
        input: Input,
        _cancel: &AtomicBool,
    ) -> Result<PreparedLaunch<'_>> {
        let machine = machine.to_owned();
        Ok(Box::new(move |cancel, claim| {
            if !claim()? {
                return Ok(None);
            }
            self.launch(&machine, description, input, cancel).map(Some)
        }))
    }
    fn observe(&self, handle: &RemoteHandle, cancel: &AtomicBool) -> Result<Value>;
    /// Follow an exact existing task after its parent fenced new launches.
    fn observe_stopped(
        &self,
        _handle: &RemoteHandle,
        _parent: &Value,
        _input: &Input,
        _finish_stop: bool,
        _cancel: &AtomicBool,
    ) -> Result<Value> {
        Err(peers_unavailable())
    }
    #[doc(hidden)]
    fn observe_bound(
        &self,
        handle: &RemoteHandle,
        parent: &Value,
        input: &Input,
        stopped: bool,
        cancel: &AtomicBool,
        _fence: &ObservationFence<'_>,
    ) -> Option<ObservationEvidence> {
        let result = if stopped {
            self.observe_stopped(handle, parent, input, false, cancel)
        } else {
            self.observe(handle, cancel)
        };
        Some(ObservationEvidence {
            result,
            revision: None,
            client: None,
        })
    }
    #[cfg(test)]
    fn interrupt_fixture(
        &self,
        _handle: &RemoteHandle,
        _cancel: &AtomicBool,
        _fence: &ObservationFence<'_>,
    ) -> Result<bool> {
        Ok(false)
    }
    /// What the child's delegated task reported, whole, read from the
    /// child's journal: `None` until the task ends. An observation holds
    /// at most 64 KiB of it.
    fn report(&self, _handle: &RemoteHandle, _cancel: &AtomicBool) -> Result<Option<String>> {
        Err(peers_unavailable())
    }
    /// Bind the durable Stop target and return any replay displaced by the binding.
    #[doc(hidden)]
    fn bind_stop_task(
        &self,
        _handle: &RemoteHandle,
        _parent: &Value,
        _input: &Input,
    ) -> Result<Option<RetiredObservation>> {
        Ok(None)
    }
    /// Send the child the stop request, as steering input for the turn
    /// of its task. False, with nothing sent, when that turn does not
    /// run: the request would start one. Unavailable where the transport
    /// cannot send it; the caller interrupts instead.
    fn request_stop(&self, _handle: &RemoteHandle, _cancel: &AtomicBool) -> Result<bool> {
        Err(peers_unavailable())
    }
    fn request_stop_fenced(
        &self,
        handle: &RemoteHandle,
        cancel: &AtomicBool,
        fence: &ObservationFence<'_>,
    ) -> Result<bool> {
        under_fence(fence, || check(cancel))?;
        self.request_stop(handle, cancel)
    }
    /// Interrupt the turn of the child's task, if it still runs; a later
    /// turn is left alone. Its end withdraws a stop request it did not
    /// read.
    fn stop(&self, handle: &RemoteHandle, cancel: &AtomicBool) -> Result<()>;
    fn stop_before(
        &self,
        handle: &RemoteHandle,
        cancel: &AtomicBool,
        deadline: std::time::Instant,
    ) -> Result<()> {
        remaining(Some(deadline))?;
        self.stop(handle, cancel)
    }
    #[doc(hidden)]
    fn stop_fenced(
        &self,
        handle: &RemoteHandle,
        cancel: &AtomicBool,
        deadline: Option<std::time::Instant>,
        fence: &ObservationFence<'_>,
    ) -> Result<()> {
        under_fence(fence, || check(cancel))?;
        match deadline {
            Some(deadline) => self.stop_before(handle, cancel, deadline),
            None => self.stop(handle, cancel),
        }
    }
    fn machines(&self, cancel: &AtomicBool) -> Result<Value>;
    /// Passive session summaries of one machine; never loads or wakes them.
    fn peer_list(
        &self,
        _machine: &str,
        _after: u64,
        _limit: usize,
        _cancel: &AtomicBool,
    ) -> Result<PeerList> {
        Err(peers_unavailable())
    }
    /// One session's passive summary and public records.
    fn peer_page(
        &self,
        _machine: &str,
        _session: &str,
        _after: u64,
        _limit: usize,
        _cancel: &AtomicBool,
    ) -> Result<PeerPage> {
        Err(peers_unavailable())
    }
    /// Delivers one recipient's mail without waking or claiming it.
    fn send_mail(&self, _machine: &str, _mail: &Mail, _cancel: &AtomicBool) -> Result<MailReceipt> {
        Err(peers_unavailable())
    }
}
fn unfenced(action: &mut dyn FnMut()) -> bool {
    action();
    true
}

fn under_fence<T>(fence: &ObservationFence<'_>, action: impl FnOnce() -> Result<T>) -> Result<T> {
    let mut action = Some(action);
    let mut result = None;
    if fence(&mut || {
        let action = action.take().expect("observation fence executed twice");
        result = Some(action());
    }) {
        result.expect("observation fence did not execute the action")
    } else {
        Err(SessionError::unavailable(
            "remote child observation was superseded",
        ))
    }
}

fn peers_unavailable() -> SessionError {
    SessionError::unavailable("remote session coordination is unavailable on this server")
}

fn remaining(deadline: Option<std::time::Instant>) -> Result<Duration> {
    let now = std::time::Instant::now();
    match deadline {
        None => Ok(CALL_TIMEOUT),
        Some(deadline) if deadline > now => Ok((deadline - now).min(CALL_TIMEOUT)),
        Some(_) => Err(SessionError::unavailable("child stop deadline elapsed")),
    }
}

fn check(cancel: &AtomicBool) -> Result<()> {
    if cancel.load(Ordering::Acquire) {
        Err(SessionError::unavailable(
            "remote child operation cancelled",
        ))
    } else {
        Ok(())
    }
}
fn task_id(session: &str) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(format!("{session}/task")))[..32].into()
}

fn remote_error(error: &ev_client::Error) -> SessionError {
    let code = match error.code() {
        Some("not_found") => ErrorCode::NotFound,
        Some("conflict" | "not_controller" | "cursor") => ErrorCode::Conflict,
        Some("unauthorized" | "forbidden") => ErrorCode::Forbidden,
        Some("closed") => ErrorCode::Closed,
        _ => ErrorCode::Unavailable,
    };
    SessionError::new(code, format!("remote child: {error}"))
}
