//! Validate and dispatch guarded session interruption requests.

use crate::{Arc, Ordering, Result, Session, SessionError, check_loaded, input, lock};

impl Session {
    /// Validate the whole request before selecting a single-turn or cascade stop.
    pub fn interrupt_command(
        self: &Arc<Self>,
        client: &str,
        command: &ev_protocol::command::Interrupt,
    ) -> Result<()> {
        let turn = command.expect.as_ref().map(|expect| expect.turn.as_str());
        let last_input = command
            .expect
            .as_ref()
            .and_then(|expect| expect.last_input.as_deref());
        if let Some(id) = last_input
            && (id.trim().is_empty()
                || command.expected_incarnation.is_none()
                || command.take_control
                || command.stop_children.is_some())
        {
            return Err(SessionError::invalid(
                "expect.last_input requires a session guard without takeover or child cancellation",
            ));
        }
        if let Some(confirmation) = &command.stop_children {
            if command.expected_incarnation.is_some() {
                return Err(SessionError::invalid(
                    "expected_incarnation cannot be combined with stop_children",
                ));
            }
            if command.take_control {
                return Err(SessionError::invalid(
                    "take_control cannot be combined with stop_children",
                ));
            }
            return self.interrupt_with_children(client, turn, confirmation);
        }
        if turn == Some("") {
            return Err(SessionError::invalid(
                "expect.turn names a turn; omit expect to interrupt whichever runs",
            ));
        }
        self.interrupt_turn(
            client,
            turn.unwrap_or_default(),
            command.take_control,
            command.expected_incarnation.as_deref(),
            last_input,
        )
    }

    pub fn interrupt(&self, client: &str, turn: &str) -> Result<()> {
        self.interrupt_with_control(client, turn, false)
    }

    pub fn interrupt_with_control(
        &self,
        client: &str,
        turn: &str,
        take_control: bool,
    ) -> Result<()> {
        self.interrupt_turn(client, turn, take_control, None, None)
    }

    fn interrupt_turn(
        &self,
        client: &str,
        turn: &str,
        take_control: bool,
        expected_incarnation: Option<&str>,
        last_input: Option<&str>,
    ) -> Result<()> {
        if expected_incarnation.is_some() && turn.trim().is_empty() {
            return Err(SessionError::invalid(
                "expected_incarnation requires expect.turn",
            ));
        }
        let mut owner = lock(&self.inner);
        input::check_incarnation(&owner, expected_incarnation, "session_incarnation_mismatch")?;
        if last_input.is_some_and(|id| {
            owner.state.human_shell_turn || !owner.state.view.is_last_delivered_input(id)
        }) {
            return Err(SessionError {
                reason: Some("interrupt_input_changed"),
                ..SessionError::conflict(
                    "the last delivered input changed; reload before interrupting",
                )
            });
        }
        if take_control {
            if turn.is_empty() {
                return Err(SessionError::invalid("take_control requires expect.turn"));
            }
        } else {
            self.action(&owner, client)?;
        }
        if !turn.is_empty() && owner.state.turn.as_deref() != Some(turn) {
            return Err(SessionError::conflict(
                "the turn changed; reload before interrupting",
            ));
        }
        if take_control {
            check_loaded(&owner)?;
            Self::admit_action(&owner, client)?;
            let cancel = owner.cancel.as_ref().ok_or_else(|| {
                SessionError::conflict("the named turn can no longer be interrupted")
            })?;
            if cancel.load(Ordering::Acquire) {
                return Ok(());
            }
            if owner.controller != client {
                self.claim_locked(&mut owner, client);
            }
        }
        owner.interrupted = owner.state.turn.is_some();
        if owner.cancel.is_some() {
            self.cancel_work(&owner);
        } else if owner.needs_storage_repair() && owner.state.turn.is_some() {
            // a failed write stopped the worker, and only a repair ends its turn.
            self.repair_storage(&mut owner)?;
        }
        Ok(())
    }
}
