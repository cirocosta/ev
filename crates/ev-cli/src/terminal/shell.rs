//! A direct shell request has its own receipt and never enters the model input queue.
use std::sync::{Arc, Weak};

use ev_protocol::command::{Command, MAX_SHELL_COMMAND_BYTES, ShellCommand};
use unicode_width::UnicodeWidthStr as _;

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
    journal_reset: bool,
    incarnation: Option<String>,
}

impl Ui<'_> {
    fn shell_restriction(&self) -> Option<(&'static str, &'static str)> {
        if self.state.session.settings.permissions == ev_protocol::PERMISSIONS_READ_ONLY
            || self.state.session.settings.permissions.is_empty()
                && self.session.permissions == ev_protocol::PERMISSIONS_READ_ONLY
        {
            Some((
                "read-only",
                "ev: this session is read-only; shell command kept in the draft",
            ))
        } else if self.planning {
            Some((
                "Plan mode",
                "ev: turn off Plan mode before running a shell command; draft kept",
            ))
        } else if self.state.session.pod.is_some() || self.session.pod.is_some() {
            Some((
                "pod",
                "ev: direct shell commands are unavailable in pod sessions; draft kept",
            ))
        } else {
            None
        }
    }

    pub(super) fn shell_hint(&self, columns: usize) -> Option<String> {
        if self.transition
            || !self.turn.is_empty()
            || self.approval.is_some()
            || self.question.is_some()
            || command(&self.draft)?.is_empty()
        {
            return None;
        }
        let budget = columns.saturating_sub(3);
        let mut hint = self
            .shell_restriction()
            .map(|(reason, _)| format!("[shell · {reason}]"))
            .filter(|hint| hint.width() <= budget)
            .unwrap_or_else(|| "[shell]".into());
        let position = self
            .draft
            .position_hint(budget.saturating_sub(hint.width() + 2));
        if position.is_empty() {
            for key in ["  Ctrl-C clear", "  ·  //shell sends text"] {
                if hint.width() + key.width() <= budget {
                    hint.push_str(key);
                }
            }
        } else {
            hint.push_str("  ");
            hint.push_str(&position);
        }
        Some(hint)
    }

    pub(super) fn shell_control(&mut self, confirmed: bool) {
        let confirmed = confirmed && !self.passive;
        if self.shell_control != confirmed {
            self.shell_control = confirmed;
            self.painted_prompt.shell_changed();
        }
        if !confirmed && let Some(attempt) = &mut self.shell {
            attempt.ticket = None;
            attempt.uncertain = true;
            // A later journal receipt can still settle the original draft.
        }
    }

    pub(super) fn shell_line(&mut self, spelling: &str, text: &str, enter: bool) -> Result<()> {
        if !enter {
            return self.print("ev: Enter runs a shell command; draft kept");
        }
        if !self.live || self.transition || self.reconnect != Reconnect::None {
            return self.print("ev: waiting for the session connection; draft kept");
        }
        if spelling == "/shell" {
            return self.forget_shell_retry();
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
        if let Some((_, error)) = self.shell_restriction() {
            return self.print(error);
        }
        if text.trim().is_empty() || text.len() > MAX_SHELL_COMMAND_BYTES || text.contains('\0') {
            return self.print(
                "ev: /shell requires a nonempty command of at most 64 KiB without NUL; draft kept",
            );
        }
        let guard = match self.input_guard(None) {
            Ok(guard) => guard,
            Err(error) => return self.print(&format!("ev: {error}; draft kept")),
        };
        let request = if let Some(attempt) = &self.shell {
            if attempt.ticket.is_some() {
                return self.print("ev: shell request pending; draft kept");
            }
            if attempt.journal_reset {
                return self.print("ev: history reset; the previous shell command may already have run. Use bare /shell to forget its retry before submitting a new command");
            }
            if attempt.request.command != text {
                return self.print(
                    "ev: retry the previous /shell command, or use bare /shell to forget its retry",
                );
            }
            attempt.request.clone()
        } else {
            ShellCommand {
                id: ev_client::new_input_id(),
                command: text.to_owned(),
                expected_incarnation: Some(guard),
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
        self.remember(spelling);
        self.draft.recovery = Some(Recovery::Shell(request.id.clone()));
        let attempt = self.shell.get_or_insert(Attempt {
            request,
            ticket: None,
            receipt: None,
            uncertain: false,
            journal_reset: false,
            incarnation: self
                .state
                .session
                .incarnation
                .as_ref()
                .filter(|value| ev_protocol::is_lower_hex(value, 32))
                .cloned(),
        });
        attempt.ticket = Some(ticket);
        self.painted_prompt.shell_changed();
        Ok(())
    }

    fn forget_shell_retry(&mut self) -> Result<()> {
        if self
            .shell
            .as_ref()
            .is_some_and(|attempt| attempt.uncertain && attempt.ticket.is_none())
        {
            self.retire_shell(false);
            self.draft.clear();
            return self
                .print("ev: forgot the local shell retry; the command may already have run");
        }
        self.print("ev: usage: /shell COMMAND; press Enter to run it in this session")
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
            TYPE_INPUT
                | TYPE_DISCARD
                | TYPE_TURN_START
                | TYPE_TURN_END
                | ev_protocol::TYPE_PLANNING
                | ev_protocol::TYPE_SETTINGS
                | ev_protocol::TYPE_SESSION
        ) {
            self.painted_prompt.shell_changed();
        }
        let Some(attempt) = &mut self.shell else {
            return;
        };
        // A rewind can lose a committed suffix even with the same first record.
        // Recognize retained receipts only in the original journal.
        if attempt.journal_reset
            && (attempt.incarnation.is_none()
                || attempt.incarnation != self.state.session.incarnation)
        {
            return;
        }
        match event.kind.as_str() {
            TYPE_INPUT
                if event.input.as_ref().is_some_and(|input| {
                    input.id == attempt.request.id
                        && input.from == ev_protocol::INPUT_FROM_HUMAN_SHELL
                        && input.text == attempt.request.command
                }) =>
            {
                attempt.receipt = Some(event.seq);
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
            attempt.journal_reset = true;
        }
    }
}
