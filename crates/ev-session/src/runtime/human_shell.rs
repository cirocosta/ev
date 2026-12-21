//! A literal controller command, owned by the same session as model tools.
use super::{WorkerCompletion, refuses, tool_message};
use crate::journal::AppendClass;
use crate::{
    Arc, AtomicBool, Inner, Ordering, Result, Session, SessionError, Value, json, lock, new_id,
    text, timing,
};
use ev_protocol::model::{ToolCall, Usage};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    thread,
};

const OBSERVE_MS: u64 = 500;

impl Session {
    pub fn submit_shell(
        self: &Arc<Self>,
        client: &str,
        shell: ev_protocol::command::ShellCommand,
    ) -> Result<()> {
        crate::validate_id(&shell.id)?;
        if shell.command.trim().is_empty()
            || shell.command.len() > ev_protocol::command::MAX_SHELL_COMMAND_BYTES
            || shell.command.contains('\0')
        {
            return Err(SessionError::invalid(
                "choose a nonempty shell command of at most 64 KiB without NUL",
            ));
        }
        if client == crate::remote_children::parent_client(&self.id()) {
            return Err(SessionError::invalid(
                "a remote parent cannot run a direct shell command",
            ));
        }
        let mut owner = lock(&self.inner);
        crate::input::check_incarnation(
            &owner,
            shell.expected_incarnation.as_deref(),
            "session_incarnation_mismatch",
        )?;
        self.action(&owner, client)?;
        if owner.broken.is_some() {
            self.repair_storage(&mut owner)?;
        }
        if let Some(seq) = owner.state.view.input_source(&shell.id) {
            let index = usize::try_from(seq - 1).unwrap_or(usize::MAX);
            let mut records = owner.journal.records(index);
            let receipt = records.next().unwrap_or_default();
            if text(&receipt["input"], "from") != ev_protocol::INPUT_FROM_HUMAN_SHELL
                || text(&receipt["input"], "text") != shell.command
            {
                return Err(SessionError::conflict(
                    "this input id already names a different request",
                ));
            }
            // the worker cannot start until the entire opening is written
            let call_id = format!("human-shell-{}", shell.id);
            if !records.nth(2).is_some_and(|event| {
                let message = &event["message"];
                message["human_shell"] == true && message["tool_calls"][0]["id"] == call_id
            }) {
                return Err(SessionError::conflict(ev_protocol::HUMAN_SHELL_UNSTARTED));
            }
            return Ok(());
        }
        Self::check_human_shell_ready(&owner)?;
        let id = shell.id;
        let turn = new_id();
        let call = ToolCall {
            id: format!("human-shell-{id}"),
            name: "shell".into(),
            arguments: json!({"action":"run","command":shell.command,"yield_ms":OBSERVE_MS}),
        };
        // Receipt first: an uncertain group repaired later never qualifies for
        // the ordinary model-turn restart. Only this successful append starts work.
        let opened = self.append_group(&mut owner, vec![
            ("input","input",json!({
                "id":id,"text":shell.command,"mode":"queue","from":ev_protocol::INPUT_FROM_HUMAN_SHELL
            })),
            ("turn.start","turn_start",json!({"id":turn,"human_shell":true})),
            ("discard","discard",json!({"input":id,"reason":ev_protocol::HUMAN_SHELL_CONSUMED})),
            ("message","message",human_call(&call)),
        ], AppendClass::Normal);
        if let Err(error) = opened {
            // A capacity or protocol failure may commit just an admitted
            // prefix. Retire it without ever spawning, like ordinary opens.
            if owner.broken.is_none() {
                if owner.state.queue().iter().any(|input| input.id == id) {
                    let _ = self.append(
                        &mut owner,
                        "discard",
                        "discard",
                        json!({"input":id,"reason":ev_protocol::HUMAN_SHELL_UNSTARTED}),
                        AppendClass::Finalization,
                    );
                }
                if owner.broken.is_none() && owner.state.turn.as_deref() == Some(turn.as_str()) {
                    let _ = self.end_turn(
                        &mut owner,
                        Usage::default(),
                        Some(&error.to_string()),
                        false,
                    );
                }
            }
            return Err(error);
        }
        self.run_human_shell(&mut owner, turn, call)
    }

    pub(crate) fn check_human_shell_ready(owner: &Inner) -> Result<()> {
        if owner.state.turn.is_some()
            || owner.cancel.is_some()
            || owner.saving
            || owner.state.workspace_pending()
            || owner.forwarding
            || !owner.state.queue().is_empty()
            || Self::has_delegation_result(owner)
            || owner.state.view.compaction_paused.is_some()
            || owner
                .state
                .view
                .goal
                .as_ref()
                .is_some_and(|goal| goal.status == "working")
        {
            return Err(SessionError::conflict(
                "wait for the session to be idle before running a shell command",
            ));
        }
        if owner
            .state
            .view
            .planning
            .as_ref()
            .is_some_and(|plan| plan.enabled)
        {
            return Err(SessionError::conflict(
                "turn off Plan mode before running a shell command",
            ));
        }
        if let Some(reason) = refuses(&owner.state.view.session.settings) {
            return Err(SessionError::conflict(reason));
        }
        if owner.state.has_pod() {
            return Err(SessionError::conflict(
                "direct shell commands are not supported in pod sessions",
            ));
        }
        Ok(())
    }

    fn run_human_shell(
        self: &Arc<Self>,
        owner: &mut Inner,
        id: String,
        call: ToolCall,
    ) -> Result<()> {
        let cancel = Arc::new(AtomicBool::new(false));
        owner.cancel = Some(cancel.clone());
        let session = self.clone();
        let spawned = thread::Builder::new()
            .name("ev-human-shell".into())
            .spawn(move || {
                let clock = timing::install(session.timing.clone());
                let _completion = WorkerCompletion {
                    session: session.clone(),
                    cancel: cancel.clone(),
                };
                let outcome = catch_unwind(AssertUnwindSafe(|| {
                    session.observe_human_shell(&call, &cancel)
                }));
                let error = match outcome {
                    Ok(Ok(())) => None,
                    Ok(Err(error)) => Some(error.to_string()),
                    Err(_) => Some("internal error: shell command worker panicked".into()),
                };
                let mut owner = lock(&session.inner);
                session.finish_worker_locked(
                    &mut owner,
                    &id,
                    &cancel,
                    Usage::default(),
                    error.as_deref(),
                );
                owner.cancel = None;
                session.changed.notify_all();
                drop(clock);
                // archive replay must not revive a failed worker handoff.
                if owner.broken.is_none() {
                    session.start_turn_locked(&mut owner);
                }
            });
        if let Err(error) = spawned {
            owner.cancel = None;
            // Acceptance is durable; do not ask the client to run another command.
            self.end_turn(owner, Usage::default(), Some(&error.to_string()), false)?;
        }
        Ok(())
    }

    fn observe_human_shell(self: &Arc<Self>, call: &ToolCall, cancel: &AtomicBool) -> Result<()> {
        self.verify_workspace()?;
        let tools = self.toolset();
        let result = tools.execute(call, cancel);
        let running = result
            .facts
            .as_ref()
            .and_then(|facts| facts.shell.as_ref())
            .and_then(|shell| shell.background.then(|| shell.id.clone()));
        if let Err(error) = self.record(human_result(call, result)) {
            if let Some(id) = &running {
                tools.abort_local_shell(id);
            }
            return Err(error);
        }
        let Some(id) = running else {
            return Ok(());
        };
        loop {
            let stopped = cancel.load(Ordering::Acquire);
            let observe = shell_control(if stopped { "stop" } else { "poll" }, &id);
            // Interrupt ends the wait, not the child. Signal only its own handle.
            let control_cancel = AtomicBool::new(false);
            let result = tools.execute(&observe, if stopped { &control_cancel } else { cancel });
            if !stopped && result.failed && cancel.load(Ordering::Acquire) {
                continue;
            }
            if result.failed
                && result
                    .facts
                    .as_ref()
                    .and_then(|facts| facts.shell.as_ref())
                    .is_none()
            {
                tools.abort_local_shell(&id);
            }
            let more = result
                .facts
                .as_ref()
                .and_then(|facts| facts.shell.as_ref())
                .is_some_and(|shell| shell.background);
            let output = result
                .facts
                .as_ref()
                .and_then(|facts| facts.shell.as_ref())
                .is_some_and(|shell| shell.output_bytes > 0);
            if output || !more || stopped || result.failed {
                let recorded = self.append_group(
                    &mut lock(&self.inner),
                    vec![
                        ("message", "message", human_call(&observe)),
                        ("message", "message", human_result(&observe, result)),
                    ],
                    AppendClass::Normal,
                );
                if recorded.is_err() && more && !stopped {
                    tools.abort_local_shell(&id);
                }
                recorded?;
            }
            if stopped || !more {
                return Ok(());
            }
        }
    }
}

fn human_call(call: &ToolCall) -> Value {
    json!({"role":"assistant","human_shell":true,"tool_calls":[call]})
}

fn human_result(call: &ToolCall, result: ev_tools::ToolResult) -> Value {
    let mut message = tool_message(call, result);
    message["human_shell"] = true.into();
    message
}

fn shell_control(action: &str, id: &str) -> ToolCall {
    ToolCall {
        id: format!("human-shell-{}", new_id()),
        name: "shell".into(),
        arguments: if action == "stop" {
            json!({"action":"stop","id":id,"force":true})
        } else {
            json!({"action":"poll","id":id,"yield_ms":OBSERVE_MS})
        },
    }
}
