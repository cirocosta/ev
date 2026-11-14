//! Commands: one call to the session's machine.
//!
//! Contract: `Ok` means the server accepted the command and nothing more;
//! what it did shows in the events of the follow. The server answers
//! `not_controller` when another client controls the session: the command
//! then claims control (taking it from that client, as the old viewer's
//! steering does when it knows another client has it) and is sent once
//! more. A claim is never retried after another refusal, and never made
//! for a `Claim` command, which is the claim itself. Only a submit is sent
//! again after a transport error, by the client, because its input id
//! makes a second delivery harmless; a decision, an answer or an
//! interrupt that is lost in transit is reported, not repeated.

use std::sync::Arc;
use std::time::Duration;

use ev_client::{Error, Transport};
use ev_protocol::{Answer, Decision, Input, QUEUE};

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
    let mut result = send(&transport, &session.id, &command).await;
    if let Err(error) = &result
        && error.code() == Some("not_controller")
        && !matches!(command, Command::Claim)
    {
        result = match transport.claim(&session.id).await {
            Ok(()) => send(&transport, &session.id, &command).await,
            Err(error) => Err(error),
        };
    }
    // the command may have changed the session's summary.
    inner.wake_listings();
    result.map_err(|error| RequestError::new(&message(&error)))
}

async fn send(transport: &Transport, session: &str, command: &Command) -> Result<(), Error> {
    match command {
        Command::Submit { text, id } => {
            let input = Input {
                id: id.clone(),
                text: text.clone(),
                // queued behind a running turn: a steer would skip the
                // tool calls it has not started.
                mode: QUEUE.into(),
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
