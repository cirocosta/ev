//! Runs the tool calls of a response and records their results.
use super::codemode;
use crate::{
    Arc, AtomicBool, Ordering, Result, Session, Settings, Value,
    journal::AppendClass,
    json, lock, new_id,
    timing::{self, Regime},
};
use ev_protocol::model::{ToolCall, ToolSpec};
use std::{collections::BTreeSet, thread};

/// The message that records a tool call's result.
pub(crate) fn tool_message(call: &ToolCall, result: ev_tools::ToolResult) -> Value {
    let ev_tools::ToolResult {
        text,
        failed,
        facts,
        attachments,
        ..
    } = result;
    json!({"role":"tool","tool_call_id":call.id,"text":Value::String(text),"failed":failed,"facts":facts,"attachments":attachments})
}

/// What a call to a name this request does not offer says: name the tool that
/// means it, so the model corrects itself in one call instead of reading a
/// policy refusal into a typo. The offered tools are in the request already, so
/// the message stays short enough not to weigh on the context.
fn not_offered(name: &str, offered: &[ToolSpec]) -> String {
    let meant = match name {
        "bash" | "exec" | "sh" | "shell_exec" | "run_command" | "terminal" => Some("shell"),
        "read" | "cat" | "Read" => Some("read_file"),
        "write" | "Write" => Some("write_file"),
        "edit" | "patch" | "apply_patch" | "Edit" => Some("edit_file"),
        "grep" | "rg" | "search" => Some("grep_files"),
        "glob" | "find" => Some("glob_files"),
        _ => None,
    }
    .filter(|meant| offered.iter().any(|tool| tool.name == *meant));
    match meant {
        Some(meant) => format!(
            "this tool was not offered for this model request: {name:?} is not a tool here; {meant:?} is the one that does this"
        ),
        None => format!(
            "this tool was not offered for this model request: {name:?} is not one of the tools this request offers; call one of those"
        ),
    }
}

fn is_offered(call: &ToolCall, offered: &[ToolSpec]) -> bool {
    offered.iter().any(|tool| tool.name == call.name)
}

/// How many of the first `calls` can run at once: reads that share nothing.
fn read_group(tools: &ev_tools::ToolSet, calls: &[ToolCall], offered: &[ToolSpec]) -> usize {
    let mut resources = BTreeSet::new();
    calls
        .iter()
        .take(4)
        .take_while(|call| {
            is_offered(call, offered)
                && match tools.read_policy(call) {
                    ev_tools::ReadPolicy::Independent => true,
                    ev_tools::ReadPolicy::Resource(resource) => resources.insert(resource),
                    ev_tools::ReadPolicy::Serial => false,
                }
        })
        .count()
}

/// Run `calls` at once, each on its own thread; results are in their order.
fn execute_together(
    tools: &ev_tools::ToolSet,
    calls: &[ToolCall],
    cancel: &AtomicBool,
) -> Vec<ev_tools::ToolResult> {
    thread::scope(|scope| {
        let handles: Vec<_> = calls
            .iter()
            .map(|call| scope.spawn(move || tools.execute(call, cancel)))
            .collect();
        handles
            .into_iter()
            .map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|_| ev_tools::ToolResult::failure("internal tool panic"))
            })
            .collect()
    })
}

impl Session {
    pub(super) fn calls(
        self: &Arc<Self>,
        tools: &Arc<ev_tools::ToolSet>,
        calls: &[ToolCall],
        (offered, through): (&[ToolSpec], u64),
        settings: &Settings,
        cancel: &AtomicBool,
    ) -> Result<()> {
        let mut rest = calls;
        while let Some((call, after)) = rest.split_first() {
            if cancel.load(Ordering::Acquire) {
                return Ok(());
            }
            self.verify_workspace()?;
            if !is_offered(call, offered) {
                let error = if call.name.starts_with("mcp__") {
                    codemode::mcp_not_offered(&call.name)
                } else {
                    not_offered(&call.name, offered)
                };
                self.record_tool(call, ev_tools::ToolResult::failure(error))?;
                rest = after;
                continue;
            }
            if self.pending_steer() {
                for call in rest {
                    self.record(json!({"role":"tool","tool_call_id":call.id,"text":"skipped because new steering input arrived before this call ran","skipped":true,"failed":true}))?;
                }
                return Ok(());
            }
            let (reads, others) = rest.split_at(read_group(tools, rest, offered));
            if !reads.is_empty() {
                // output consumption can finish while cancellation arrives;
                // retain every observation, in one write for the group.
                let messages = reads
                    .iter()
                    .zip(execute_together(tools, reads, cancel))
                    .map(|(call, result)| ("message", "message", tool_message(call, result)))
                    .collect::<Vec<_>>();
                self.append_group(&mut lock(&self.inner), messages, AppendClass::Normal)?;
                rest = others;
                continue;
            }
            match call.name.as_str() {
                ev_tools::codemode::TOOL => self.codemode(tools, call, offered, cancel)?,
                ev_tools::sessions::UPDATE => self.session_update(call, through, cancel)?,
                _ => self.serial_call(tools, call, offered, settings, cancel)?,
            }
            rest = after;
        }
        Ok(())
    }

    /// Runs one call that cannot share a read group.
    pub(crate) fn serial_call(
        self: &Arc<Self>,
        tools: &Arc<ev_tools::ToolSet>,
        call: &ToolCall,
        offered: &[ev_protocol::model::ToolSpec],
        settings: &Settings,
        cancel: &AtomicBool,
    ) -> Result<()> {
        if call.name == "present_plan" {
            return self.present_plan(call, cancel);
        }
        let mut publication = None;
        let result = if call.name == "ask" {
            let result = self.ask(call, cancel)?;
            if !result.failed {
                self.ask_answered.store(true, Ordering::Relaxed);
            }
            result
        } else if call.name == ev_protocol::async_question::TOOL {
            self.ask_async(call, cancel)?
        } else if matches!(call.name.as_str(), "get_goal" | "update_goal") {
            self.goal_tool(call, cancel)
        } else if call.name == "report_bug" {
            self.bug_tool(call, cancel)
        } else if call.name == "subagent" {
            self.subagent_with_settings(call, cancel, Some(settings))
        } else if ev_tools::sessions::is_session_tool(&call.name) {
            self.session_tool(call, offered, cancel)
        } else {
            if tools.local_file_mutation(call) {
                publication = Some(ev_tools::files::coordination::publication());
            }
            tools.execute(call, cancel)
        };
        let recorded = self.record_tool(call, result);
        drop(publication);
        recorded
    }

    pub(super) fn record_tool(&self, call: &ToolCall, result: ev_tools::ToolResult) -> Result<()> {
        self.record(tool_message(call, result))
    }

    fn ask(&self, call: &ToolCall, cancel: &AtomicBool) -> Result<ev_tools::ToolResult> {
        let typed: Vec<ev_protocol::Query> =
            match serde_json::from_value(call.arguments["questions"].clone()) {
                Ok(queries) => queries,
                Err(error) => return Ok(ev_tools::ToolResult::failure(error.to_string())),
            };
        if let Err(error) = crate::questions::validate_queries(&typed) {
            return Ok(ev_tools::ToolResult::failure(error.to_string()));
        }
        let mut owner = lock(&self.inner);
        if owner.state.view.session.parent.is_some() {
            return Ok(ev_tools::ToolResult::failure(
                "only the root session may ask the user; return the decision to your parent",
            ));
        }
        owner.answer = None;
        self.append(
            &mut owner,
            "question",
            "question",
            json!({"id":new_id(),"call_id":call.id,"questions":typed}),
            AppendClass::Normal,
        )?;
        let human = timing::enter(Regime::Human);
        while owner.answer.is_none() && !cancel.load(Ordering::Acquire) && owner.broken.is_none() {
            owner = self
                .changed
                .wait_timeout(owner, crate::RECHECK)
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .0;
        }
        drop(human);
        match owner.answer.take() {
            Some(answer) => {
                let delegated = answer["delegated"]["session"]
                    .as_str()
                    .filter(|id| ev_protocol::peer::valid_session(id))
                    .map(str::to_owned);
                let answer: ev_protocol::Answer = serde_json::from_value(answer)?;
                let description = crate::questions::describe(&typed, &answer);
                let result = match delegated {
                    Some(session) => format!(
                        "Assistant-authored answer from session {session}, not a human response or tool approval.\n{description}"
                    ),
                    None => description,
                };
                Ok(ev_tools::ToolResult::text(result))
            }
            None => Ok(ev_tools::ToolResult::failure(
                "question interrupted before an answer arrived",
            )),
        }
    }
}
