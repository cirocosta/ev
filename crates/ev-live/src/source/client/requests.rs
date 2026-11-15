//! Commands: one call to the session's machine.
//!
//! Contract: `Ok` means the server accepted the command and nothing more;
//! what it did shows in the events of the follow. The server answers
//! `not_controller` when another client controls the session. That is
//! reported as [`RequestError::NotController`] and nothing else happens:
//! the command is not sent again and control is not claimed, because
//! taking a session from another client needs the user's confirmation.
//! Only a `Claim` command takes control (the control claim is the one
//! command the server does not check), and the user's confirmed second
//! step is a `Claim` followed by the command again. Only a submit is sent
//! again after a transport error, by the client, because its input id
//! makes a second delivery harmless; a decision, an answer or an
//! interrupt that is lost in transit is reported, not repeated.

use std::sync::Arc;
use std::time::Duration;

use ev_client::{Error, Transport};
use ev_protocol::{Answer, Decision, Input};

use super::Inner;
use crate::directory::SessionKey;
use crate::request::{Command, RequestError};

/// How long a request waits for discovery to name its machine.
const KNOWN_WITHIN: Duration = Duration::from_secs(10);

pub(super) async fn run(
    inner: Arc<Inner>,
    session: SessionKey,
    command: Command,
) -> Result<(), RequestError> {
    let known = inner.registry.transport(&session.machine);
    let transport = if let Some(transport) = known {
        transport
    } else {
        // a machine the first discovery has not named yet.
        let _ = tokio::time::timeout(KNOWN_WITHIN, inner.discover(Duration::from_secs(2))).await;
        inner.registry.transport(&session.machine).ok_or_else(|| {
            RequestError::new(&format!("machine {} is not known", session.machine))
        })?
    };
    let result = send(&transport, &session.id, &command).await;
    // the command may have changed the session's summary.
    inner.wake_listings();
    result.map_err(|error| {
        if error.code() == Some("not_controller") {
            // the refusal does not name the client; the hub does.
            RequestError::NotController {
                controller: "".into(),
            }
        } else {
            RequestError::new(&message(&error))
        }
    })
}

async fn send(transport: &Transport, session: &str, command: &Command) -> Result<(), Error> {
    match command {
        Command::Submit { text, id, mode } => {
            let input = Input {
                id: id.clone(),
                text: text.clone(),
                mode: mode.name().into(),
                ..Input::default()
            };
            transport.submit(session, &input).await
        }
        Command::Decide {
            approval,
            approved,
            reason,
        } => {
            let decision = Decision {
                approval: approval.clone(),
                approved: *approved,
                reason: reason.clone(),
            };
            transport.decide(session, &decision).await
        }
        Command::Answer { question, answers } => {
            let answer = Answer {
                question: question.clone(),
                answers: answers.clone(),
                reason: String::new(),
            };
            transport.answer(session, &answer).await
        }
        Command::Discard { input } => transport.discard(session, input).await,
        Command::Configure {
            provider,
            model,
            effort,
        } => {
            let change = ev_protocol::Change {
                provider: provider.clone(),
                model: model.clone(),
                effort: effort.clone(),
            };
            transport.configure(session, &change).await
        }
        Command::Interrupt { turn } => transport.interrupt(session, turn).await,
        Command::Claim => transport.claim(session).await,
    }
}

/// What the server said, without the status the client appends.
fn message(error: &Error) -> String {
    match error {
        Error::Refused { text, .. } if !text.is_empty() => text.clone(),
        other => other.to_string(),
    }
}

/// The bytes of a blob the session keeps. `ev-client`'s call blocks, so it
/// runs on the blocking pool and the runtime's workers stay free. The
/// blob is shared, not copied, from here on.
pub(super) async fn blob(
    inner: Arc<Inner>,
    session: SessionKey,
    reference: Arc<str>,
) -> Result<Arc<[u8]>, RequestError> {
    // both go into a URL path: only the characters of an id and of a hash
    let plain = |text: &str| {
        !text.is_empty()
            && text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    if !plain(&session.id) || !plain(&reference) {
        return Err(RequestError::new("that is not a blob reference"));
    }
    let mut known = inner.registry.client(&session.machine);
    if known.is_none() {
        // a machine the first discovery has not named yet
        let _ = tokio::time::timeout(KNOWN_WITHIN, inner.discover(Duration::from_secs(2))).await;
        known = inner.registry.client(&session.machine);
    }
    let client = known
        .ok_or_else(|| RequestError::new(&format!("machine {} is not known", session.machine)))?;
    let id = session.id.to_string();
    let bytes = tokio::task::spawn_blocking(move || client.blob(&id, &reference))
        .await
        .map_err(|_| RequestError::new("the blob load was cancelled"))?
        .map_err(|error| RequestError::new(&message(&error)))?;
    Ok(Arc::from(bytes))
}

/// The models and efforts the server of `machine` offers.
pub(super) async fn models(
    inner: Arc<Inner>,
    machine: Arc<str>,
) -> Result<ev_client::Models, RequestError> {
    let known = inner.registry.transport(&machine);
    let transport = if let Some(transport) = known {
        transport
    } else {
        let _ = tokio::time::timeout(KNOWN_WITHIN, inner.discover(Duration::from_secs(2))).await;
        inner
            .registry
            .transport(&machine)
            .ok_or_else(|| RequestError::new(&format!("machine {machine} is not known")))?
    };
    transport
        .models()
        .await
        .map_err(|error| RequestError::new(&message(&error)))
}
