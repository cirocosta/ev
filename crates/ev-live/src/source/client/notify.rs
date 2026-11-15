//! The notifications of a machine's server, through its transport: the
//! stream, marking read, and the actions.

use std::ops::ControlFlow;
use std::sync::Arc;
use std::time::Duration;

use ev_client::{Act, Error, NotifySignal, Transport};
use tokio::sync::mpsc::UnboundedSender;

use super::Inner;
use crate::request::RequestError;

/// How long a call waits for discovery to name a machine that is not
/// known yet.
const KNOWN_WITHIN: Duration = Duration::from_secs(10);

pub(super) async fn transport_of(
    inner: &Inner,
    machine: &Arc<str>,
) -> Result<Transport, RequestError> {
    if let Some(transport) = inner.registry.transport(machine) {
        return Ok(transport);
    }
    let _ = tokio::time::timeout(KNOWN_WITHIN, inner.discover(Duration::from_secs(2))).await;
    inner
        .registry
        .transport(machine)
        .ok_or_else(|| RequestError::new(&format!("machine {machine} is not known")))
}

/// The server's words when it gave some, else the error's.
fn failed(error: &Error) -> RequestError {
    // another client's control: the caller decides whether to claim
    if error.code() == Some("not_controller") {
        return RequestError::NotController {
            controller: "".into(),
        };
    }
    match error {
        Error::Refused { text, .. } if !text.is_empty() => RequestError::new(text),
        other => RequestError::new(&other.to_string()),
    }
}

/// One connection of the notification stream, until it ends.
pub(super) async fn watch(
    inner: Arc<Inner>,
    machine: Arc<str>,
    out: UnboundedSender<NotifySignal>,
) -> Result<(), RequestError> {
    let transport = transport_of(&inner, &machine).await?;
    transport
        .follow_notifications(|signal| {
            // a closed receiver is the caller leaving
            if out.send(signal).is_ok() {
                ControlFlow::Continue(())
            } else {
                ControlFlow::Break(())
            }
        })
        .await
        .map_err(|error| failed(&error))
}

pub(super) async fn read(
    inner: Arc<Inner>,
    machine: Arc<str>,
    ids: Vec<String>,
) -> Result<(), RequestError> {
    let transport = transport_of(&inner, &machine).await?;
    transport
        .read_notifications(&ids, false)
        .await
        .map_err(|error| failed(&error))
}

pub(super) async fn act(
    inner: Arc<Inner>,
    machine: Arc<str>,
    act: Act,
) -> Result<(), RequestError> {
    let transport = transport_of(&inner, &machine).await?;
    transport.act(&act).await.map_err(|error| failed(&error))
}
