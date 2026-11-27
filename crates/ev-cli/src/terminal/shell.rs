//! A direct shell request has its own receipt and never enters the model input queue.
use std::sync::{Arc, Weak};

use ev_protocol::command::{Command, MAX_SHELL_COMMAND_BYTES, ShellCommand};

use super::{Failure, Lane, Reconnect, Recovery, Ui, requests::no_session};
use crate::{Error, Result};

pub(super) fn command(line: &str) -> Option<&str> {
    let tail = line.strip_prefix("/shell")?;
    if tail.is_empty() {
        return Some("");
    }
    tail.strip_prefix(char::is_whitespace)
}

pub(super) struct Attempt {
    request: ShellCommand,
    // dropping the ticket also cancels a job still waiting in the worker lane.
    ticket: Option<Arc<()>>,
    receipt: Option<u64>,
    uncertain: bool,
}

impl Ui<'_> {
    pub(super) fn shell_control(&mut self, confirmed: bool) {
        if self.shell_control != confirmed {
            self.shell_control = confirmed;
            self.painted_prompt.shell_changed();
        }
        if !confirmed && let Some(attempt) = &mut self.shell {
            attempt.ticket = None;
            attempt.uncertain = true;
            let id = attempt.request.id.clone();
            self.settle_recovery(|r| matches!(r, Recovery::Shell(i) if *i == id), false);
        }
    }

    pub(super) fn shell_line(&mut self, text: &str, enter: bool) -> Result<()> {
        if !enter {
            return self.print("ev: Enter runs a shell command; draft kept");
        }
        if !self.live || self.transition || self.reconnect != Reconnect::None {
            return self.print("ev: waiting for the session connection; draft kept");
        }
        if !self.shell_control || self.controller != self.client.id() {
            return self.print(&format!(
                "ev: shell needs confirmed control; /resume {} takes control; draft kept",
                self.session.id
            ));
        }
        if self.closed
            || !self.turn.is_empty()
            || !self.state.queue().is_empty()
            || !self.unconfirmed.is_empty()
            || self.implementation_pending
        {
            return self.print(
                "ev: wait for the session to be idle before running a shell command; draft kept",
            );
        }
        if text.trim().is_empty() || text.len() > MAX_SHELL_COMMAND_BYTES || text.contains('\0') {
            return self.print(
                "ev: /shell requires a nonempty command of at most 64 KiB without NUL; draft kept",
            );
        }
        let request = if let Some(attempt) = &self.shell {
            if attempt.ticket.is_some() {
                return self.print("ev: shell request pending; draft kept");
            }
            if attempt.request.command != text {
                return self.print("ev: resolve the previous /shell command first; Up recalls it");
            }
            attempt.request.clone()
        } else {
            ShellCommand {
                id: ev_client::new_input_id(),
                command: text.to_owned(),
            }
        };
        let ticket = Arc::new(());
        let pending = Arc::downgrade(&ticket);
        let send = Command::Shell(request.clone());
        if self
            .schedule(
                Lane::Normal,
                Failure::Shell(pending.clone()),
                move |client, id| {
                    if pending.upgrade().is_none() {
                        return Ok(None);
                    }
                    no_session(client.command(&id, &send))
                },
            )
            .is_err()
        {
            return self
                .print("ev: request queue is full; shell command was not submitted; draft kept");
        }
        self.remember(&self.draft.to_string());
        self.draft.recovery = Some(Recovery::Shell(request.id.clone()));
        let attempt = self.shell.get_or_insert(Attempt {
            request,
            ticket: None,
            receipt: None,
            uncertain: false,
        });
        attempt.ticket = Some(ticket);
        self.painted_prompt.shell_changed();
        Ok(())
    }

    fn retire_shell(&mut self, accepted: bool) {
        if let Some(attempt) = self.shell.take() {
            self.settle_recovery(
                |r| matches!(r, Recovery::Shell(id) if *id == attempt.request.id),
                accepted,
            );
            self.painted_prompt.shell_changed();
        }
    }

    pub(super) fn forget_shell(&mut self) {
        self.retire_shell(false);
    }

    pub(super) fn shell_finished(
        &mut self,
        ticket: &Weak<()>,
        error: Option<&Error>,
    ) -> Result<()> {
        let Some(attempt) = self.shell.as_mut().filter(|a| {
            a.ticket
                .as_ref()
                .is_some_and(|t| ticket.ptr_eq(&Arc::downgrade(t)))
        }) else {
            return Ok(());
        };
        attempt.ticket = None;
        let Some(error) = error else {
            self.retire_shell(true);
            return Ok(());
        };
        if matches!(error, Error::Client(ev_client::Error::Refused { text, .. }) if text == ev_protocol::HUMAN_SHELL_UNSTARTED)
            || !attempt.uncertain && super::definitive_refusal(error)
        {
            self.retire_shell(false);
            if matches!(error, Error::Client(e) if e.code() == Some("not_controller")) {
                self.observe_controller("");
            }
            return self.print(&format!("ev: shell request refused: {error}; draft kept"));
        }
        attempt.uncertain = true;
        if matches!(error, Error::Client(e) if e.code() == Some("not_controller")) {
            self.observe_controller("");
        }
        self.painted_prompt.shell_changed();
        self.print(&format!("ev: shell request unconfirmed: {error}; press Enter on the same /shell command to retry it"))
    }

    pub(super) fn shell_event(&mut self, event: &ev_protocol::Event) {
        use ev_protocol::{TYPE_DISCARD, TYPE_INPUT, TYPE_MESSAGE, TYPE_TURN_END, TYPE_TURN_START};
        if matches!(
            event.kind.as_str(),
            TYPE_INPUT | TYPE_DISCARD | TYPE_TURN_START | TYPE_TURN_END
        ) {
            self.painted_prompt.shell_changed();
        }
        let Some(attempt) = &mut self.shell else {
            return;
        };
        match event.kind.as_str() {
            TYPE_INPUT
                if event.input.as_ref().is_some_and(|input| {
                    input.id == attempt.request.id
                        && input.from == ev_protocol::INPUT_FROM_HUMAN_SHELL
                        && input.text == attempt.request.command
                }) =>
            {
                attempt.receipt = Some(event.seq)
            }
            TYPE_DISCARD
                if attempt.receipt.is_some()
                    && event.discard.as_ref().is_some_and(|d| {
                        d.input == attempt.request.id
                            && d.reason == ev_protocol::HUMAN_SHELL_UNSTARTED
                    }) =>
            {
                self.retire_shell(false);
            }
            TYPE_MESSAGE
                if attempt
                    .receipt
                    .is_some_and(|seq| event.seq.checked_sub(3) == Some(seq))
                    && event.message.as_ref().is_some_and(|m| {
                        m.human_shell
                            && m.role == "assistant"
                            && m.tool_calls.first().is_some_and(|c| {
                                c.name == "shell"
                                    && c.id.strip_prefix("human-shell-")
                                        == Some(&attempt.request.id)
                                    && c.arguments["command"].as_str()
                                        == Some(&attempt.request.command)
                            })
                    }) =>
            {
                self.retire_shell(true);
            }
            _ => {}
        }
    }

    pub(super) fn reset_shell_proof(&mut self) {
        self.shell_control(false);
        if let Some(attempt) = &mut self.shell {
            attempt.receipt = None;
        }
    }
}
