//! Runs a code-mode program on the turn's thread. Each nested call is
//! journaled before its approval or execution, and its result is journaled
//! before the program continues. Nested results enter model context only
//! through what the program returns and a failure's reason.

#[cfg(test)]
mod attachment_tests;
mod coordinator;
#[cfg(test)]
mod owner_tests;

use crate::journal::AppendClass;
use crate::{
    Arc, AtomicBool, Ordering, Result, Session, SessionError, Settings, json, lock, new_id,
};
use ev_protocol::model::{Attachment, ToolCall, ToolSpec};
use ev_tools::codemode::{self, Data, DeferredCall, Limits, Program, Reply, ResolvedReply};
use ev_tools::{ToolResult, ToolSet};
use std::fmt::Write as _;
use std::time::Instant;

/// The outer result carries at most this many nested attachments and bytes.
const MAX_ATTACHMENTS: usize = 32;
const MAX_ATTACHMENT_BYTES: i64 = 8 << 20;

/// Parts of one ledger line keep at most these bytes: 250 per line, and the
/// call budget allows 32 lines, so a failure message grows by at most 8 KiB.
const LEDGER_TOOL: usize = 40;
const LEDGER_ACTION: usize = 16;
const LEDGER_TARGET: usize = 64;
const LEDGER_REASON: usize = 100;

/// Names one finished nested call, so recovery needs no arithmetic. A program
/// can compute arguments from data the model never saw, so a line repeats only
/// locations and handles, and values that its source spells out. Only a
/// failure's reason comes from the result.
fn ledger_line(call: &ToolCall, result: &ToolResult, source: &str) -> String {
    let one_line = |text: &str| -> String {
        text.chars()
            .map(|c| if c.is_control() { '?' } else { c })
            .collect()
    };
    let name = &call.name[..call.name.floor_char_boundary(LEDGER_TOOL)];
    let exit = result
        .facts
        .as_ref()
        .and_then(|facts| facts.shell.as_ref()?.exit_code)
        .filter(|code| *code != 0);
    let status = match exit {
        _ if result.failed => "failed".to_owned(),
        Some(code) => format!("exit {code}"),
        None => "completed".to_owned(),
    };
    let mut line = format!("{status} {}", one_line(name));
    let shown = |key: &&str| {
        let value = call.arguments.get(*key)?.as_str()?;
        let known = matches!(*key, "path" | "id" | "ref") || source.contains(value);
        (!value.is_empty()).then_some(if known { value } else { "(computed)" })
    };
    if let Some(action) = shown(&"action") {
        let end = action.floor_char_boundary(LEDGER_ACTION);
        let _ = write!(line, " {}", one_line(&action[..end]));
    }
    let target = [
        "path", "id", "ref", "command", "url", "query", "pattern", "selector",
    ]
    .iter()
    .find_map(shown);
    if let Some(target) = target {
        // paths often share a long prefix; their ends tell them apart.
        let start = target.ceil_char_boundary(target.len().saturating_sub(LEDGER_TARGET));
        let cut = if start > 0 { "..." } else { "" };
        let _ = write!(line, " {cut}{}", one_line(&target[start..]));
    }
    if result.failed {
        let failure = result.text.as_str();
        let reason = failure.strip_prefix("error: ").unwrap_or(failure);
        // the line names the path already, and a long one would spend the reason.
        let reason = call
            .arguments
            .get("path")
            .and_then(|path| reason.strip_prefix(path.as_str()?)?.strip_prefix(": "))
            .unwrap_or(reason);
        let reason = reason.lines().next().unwrap_or_default();
        let end = reason.floor_char_boundary(LEDGER_REASON);
        let cut = if end < reason.len() { "..." } else { "" };
        let _ = write!(line, ": {}{cut}", one_line(&reason[..end]));
    }
    line
}

impl Session {
    /// Runs the program and records its outer result with its timing.
    pub(super) fn codemode(
        self: &Arc<Self>,
        tools: &ToolSet,
        outer: &ToolCall,
        offered: &[ToolSpec],
        settings: &Settings,
        cancel: &AtomicBool,
    ) -> Result<()> {
        let start = chrono::Utc::now();
        let clock = Instant::now();
        let ToolResult {
            text,
            failed,
            facts,
            attachments,
            data: _,
        } = self.program(tools, outer, offered, settings, cancel)?;
        self.record(json!({"role":"tool","tool_call_id":outer.id,"text":text,"failed":failed,"facts":facts,"attachments":attachments,"run":{"start":start,"duration_ms":clock.elapsed().as_millis()}}))
    }

    fn program(
        self: &Arc<Self>,
        tools: &ToolSet,
        outer: &ToolCall,
        offered: &[ToolSpec],
        settings: &Settings,
        cancel: &AtomicBool,
    ) -> Result<ToolResult> {
        let mut host = Host::new(self, tools, &outer.id, offered, settings, cancel);
        let outcome = codemode::arguments(&outer.arguments)
            .map_err(codemode::Error::from)
            .and_then(|arguments| {
                host.attachments.policy = arguments.attachments;
                host.source = arguments.source;
                Program::compile(arguments.source, &Limits::default())
            })
            .and_then(|program| program.run(&mut host, cancel));
        if let Some(fatal) = host.fatal.take() {
            return Err(fatal);
        }
        let mut result = match outcome {
            // not a lower program limit: failing here would come after the
            // program's effects, and the model might run them again.
            Ok(value) => ToolResult::text(ev_tools::cap_at(&value, ev_tools::MAX_OUTPUT)),
            Err(error) => ToolResult::failure(format!(
                "{}\n{}",
                ev_tools::cap_at(&error.to_string(), 4096),
                host.status()
            )),
        };
        if result.failed {
            for line in &host.ledger {
                result.text.push('\n');
                result.text.push_str(line);
            }
        }
        host.attachments.notices(&mut result.text);
        result.attachments = host.attachments.items;
        Ok(result)
    }
}

#[derive(Default)]
struct Attachments {
    policy: codemode::AttachmentPolicy,
    items: Vec<Attachment>,
    bytes: i64,
    dropped: usize,
    suppressed: usize,
}
impl Attachments {
    fn keep(&mut self, attachments: Vec<Attachment>) {
        use codemode::AttachmentPolicy;
        for attachment in attachments {
            match self.policy {
                AttachmentPolicy::None => {
                    self.suppressed += 1;
                    continue;
                }
                AttachmentPolicy::Last => {
                    // clear before validation: an older image must not masquerade as the latest.
                    self.suppressed += self.items.len();
                    self.items.clear();
                    self.bytes = 0;
                }
                AttachmentPolicy::All => {}
            }
            if attachment.size < 0
                || self.items.len() >= MAX_ATTACHMENTS
                || attachment.size > MAX_ATTACHMENT_BYTES - self.bytes
            {
                self.dropped += 1;
                continue;
            }
            self.bytes += attachment.size;
            self.items.push(attachment);
        }
    }
    fn notices(&self, text: &mut String) {
        if self.dropped > 0 {
            let _ = write!(
                text,
                "\n\n[ev: omitted {} attachments; a program returns at most {MAX_ATTACHMENTS} attachments and {MAX_ATTACHMENT_BYTES} bytes]",
                self.dropped
            );
        }
        if self.suppressed > 0 {
            let policy = if self.policy == codemode::AttachmentPolicy::None {
                "none"
            } else {
                "last"
            };
            let _ = write!(
                text,
                "\n\n[ev: attachments={policy}; intentionally suppressed {} attachments from successful nested results; nested evidence remains stored]",
                self.suppressed
            );
        }
        if self.policy == codemode::AttachmentPolicy::Last
            && (self.suppressed > 0 || self.dropped > 0)
        {
            text.push_str("\n[ev: last selects the last attachment from successful nested results if within bounds; no older attachment is substituted]");
        }
    }
}

struct Host<'a> {
    session: &'a Arc<Session>,
    tools: &'a ToolSet,
    parent: &'a str,
    offered: &'a [ToolSpec],
    settings: &'a Settings,
    cancel: &'a AtomicBool,
    /// The program's text, which the model wrote and so has already seen.
    source: &'a str,
    started: usize,
    completed: usize,
    /// Whether a call other than a pure read reached execution. Approval's
    /// effect is too narrow: a shell poll consumes output, and a selection
    /// changes the next request's tools.
    effects: bool,
    /// The tool that stopped the program, if a call did.
    stopped: Option<String>,
    /// One line per recorded nested result, in completion order.
    ledger: Vec<String>,
    /// A journal failure; the turn cannot continue.
    fatal: Option<SessionError>,
    attachments: Attachments,
    stage: u32,
}

impl Host<'_> {
    /// Reports progress, never nested outputs or evaluator values.
    fn status(&self) -> String {
        let mut status = format!(
            "codemode failed: started={} completed={}",
            self.started, self.completed
        );
        if let Some(tool) = &self.stopped {
            let _ = write!(
                status,
                "; stopped at tool {:?}",
                ev_tools::cap_at(tool, 128)
            );
        }
        if self.started > 0 && self.completed == self.started && self.stopped.is_none() {
            status.push_str(
                "; all started nested tool calls have recorded results; the codemode program failed",
            );
        }
        if self.started == 0 {
            status.push_str("; no nested tools were started");
        } else if self.effects {
            status.push_str("; earlier effects may remain, so do not rerun the whole program blindly. Check what the started calls changed before retrying.");
        } else {
            status.push_str("; no started call could have had an effect, so there is nothing to check before rerunning");
        }
        status
    }

    fn append(
        &mut self,
        kind: &str,
        key: &str,
        payload: serde_json::Value,
    ) -> std::result::Result<(), String> {
        let mut owner = lock(&self.session.inner);
        self.session
            .append(&mut owner, kind, key, payload, AppendClass::Normal)
            .map_err(|error| {
                let message = error.to_string();
                self.fatal.get_or_insert(error);
                message
            })
    }

    fn admit(&mut self, name: &str) -> std::result::Result<(), String> {
        if self.cancel.load(Ordering::Acquire) {
            return Err("cancelled".into());
        }
        // ordinary calls verify the workspace before each call; so does each nested one.
        if let Err(error) = self.session.verify_workspace() {
            let message = error.to_string();
            self.fatal.get_or_insert(error);
            return Err(message);
        }
        if self.session.pending_steer() {
            return Err(
                "stopped because new user input is waiting; read it before continuing".into(),
            );
        }
        if codemode::FORBIDDEN.contains(&name) {
            return Err(format!(
                "code mode cannot call {name}; call {name} directly instead, outside code mode"
            ));
        }
        if !self.offered.iter().any(|tool| tool.name == name) {
            if name.starts_with("mcp__") {
                return Err(format!(
                    "MCP tool {name:?} is not offered: select it with mcp_select_tool, then call it from a later response. A selection takes effect on the next model request, not in the program that made it"
                ));
            }
            return Err(format!(
                "unknown or unavailable tool {name:?}; call only offered tools"
            ));
        }
        Ok(())
    }
}

impl codemode::Host for Host<'_> {
    fn resolve(
        &mut self,
        calls: &[DeferredCall],
        max_reply_bytes: usize,
    ) -> std::result::Result<Vec<ResolvedReply>, String> {
        if calls.is_empty() {
            return Ok(Vec::new());
        }
        if calls.len() > 32 || self.stage >= 32 {
            return Err("program exceeds deferred read limits".into());
        }
        let demand = coordinator::Demand::new(self.stage, max_reply_bytes);
        let mut identities = std::collections::BTreeSet::new();
        let mut requests = Vec::with_capacity(calls.len());
        // validate the whole batch before admission or execution of its prefix.
        for deferred in calls {
            if deferred.recipe >= 32 || !identities.insert(deferred.recipe) {
                return Err("invalid or duplicate deferred recipe identity".into());
            }
            if deferred.arguments.len() > 64 << 10 {
                return Err("deferred arguments exceed 65536 bytes".into());
            }
            self.admit(&deferred.name)?;
            let call = ToolCall {
                id: new_id(),
                name: deferred.name.clone(),
                arguments: serde_json::from_str(&deferred.arguments).map_err(|e| e.to_string())?,
            };
            let prepared = self.tools.prepare_read(&call).map_err(|e| e.to_string())?;
            requests.push(coordinator::Request {
                recipe: deferred.recipe,
                call,
                work: Box::new(move |cancel| prepared.execute(cancel)),
            });
        }
        requests.sort_by_key(|request| request.recipe);
        self.resolve_prepared(requests, demand)
    }

    fn call(&mut self, name: &str, arguments: &str) -> std::result::Result<Reply, String> {
        self.nested(name, arguments, false)?
    }

    fn try_call(
        &mut self,
        name: &str,
        arguments: &str,
    ) -> std::result::Result<std::result::Result<Reply, String>, String> {
        self.nested(name, arguments, true)
    }
}

impl<'a> Host<'a> {
    fn new(
        session: &'a Arc<Session>,
        tools: &'a ToolSet,
        parent: &'a str,
        offered: &'a [ToolSpec],
        settings: &'a Settings,
        cancel: &'a AtomicBool,
    ) -> Self {
        Self {
            session,
            tools,
            parent,
            offered,
            settings,
            cancel,
            source: "",
            started: 0,
            completed: 0,
            effects: false,
            stopped: None,
            ledger: Vec::new(),
            fatal: None,
            attachments: Attachments::default(),
            stage: 0,
        }
    }

    /// Runs one journaled call. The outer error stops the program; `tolerant`
    /// makes a tool failure the inner error, unless the user declined or the
    /// turn was cancelled, which only a stop may answer.
    fn nested(
        &mut self,
        name: &str,
        arguments: &str,
        tolerant: bool,
    ) -> std::result::Result<std::result::Result<Reply, String>, String> {
        self.stopped = Some(name.into());
        if tolerant && !self.tools.failure_is_definite(name) {
            return Err(format!(
                "try-call supports only local edit_file, write_file, read_file, glob_files and grep_files, not {name:?} here, because its failure could leave effects unknown; use call"
            ));
        }
        self.admit(name)?;
        let call = ToolCall {
            id: new_id(),
            name: name.into(),
            arguments: serde_json::from_str(arguments).map_err(|e| e.to_string())?,
        };
        self.append(
            "codemode.call",
            "codemode_call",
            json!({"parent":self.parent,"call":call}),
        )?;
        self.started += 1;
        let start = chrono::Utc::now();
        let clock = Instant::now();
        let mut publication = None;
        let mut declined = false;
        let (result, data) = match self.tools.effect(&call) {
            Err(error) => (ToolResult::failure(error), Data::FromText),
            Ok(effect) => {
                let allowed = effect.is_none()
                    || self.settings.permissions == "full-access"
                    || match self.session.approve(
                        &call,
                        effect.as_deref().unwrap_or_default(),
                        self.cancel,
                    ) {
                        Ok(allowed) => allowed,
                        Err(error) => {
                            let message = error.to_string();
                            self.fatal.get_or_insert(error);
                            return Err(message);
                        }
                    };
                if allowed {
                    // set before execution: a failed or cancelled call may still have acted.
                    self.effects |= !ev_protocol::READ_ONLY_TOOLS.contains(&name);
                    if self.tools.local_file_mutation(&call) {
                        publication = Some(ev_tools::files::coordination::publication());
                    }
                    self.tools.execute_structured(&call, self.cancel)
                } else {
                    declined = true;
                    (ToolResult::failure(super::DECLINED), Data::FromText)
                }
            }
        };
        let line = ledger_line(&call, &result, self.source);
        let ToolResult {
            text,
            failed,
            facts,
            attachments,
            data: _,
        } = result;
        self.append(
            "codemode.result",
            "codemode_result",
            json!({"parent":self.parent,"call":call.id,"text":text,"failed":failed,"facts":facts,"attachments":attachments,"run":{"start":start,"duration_ms":clock.elapsed().as_millis()}}),
        )?;
        drop(publication);
        self.ledger.push(line);
        if failed {
            let failure = ev_tools::cap_at(&text, 2048);
            // cancellation can be why the tool failed, so check after it ran.
            if !tolerant || declined || self.cancel.load(Ordering::Acquire) {
                return Err(format!("{name} failed: {failure}"));
            }
            self.stopped = None;
            return Ok(Err(failure));
        }
        self.completed += 1;
        self.attachments.keep(attachments);
        self.stopped = None;
        Ok(Ok(Reply { text, data }))
    }

    fn resolve_prepared(
        &mut self,
        requests: Vec<coordinator::Request>,
        demand: coordinator::Demand,
    ) -> std::result::Result<Vec<ResolvedReply>, String> {
        let budget = self.session.config.read_budget.clone();
        self.stage += 1;
        let result = coordinator::run(self, &budget, requests, demand);
        if self.fatal.is_some() {
            // disk headroom may accept compact finalization even if a normal
            // result was refused; a broken journal remains explicitly open.
            let mut owner = lock(&self.session.inner);
            for (call, parent) in owner.state.open_nested_calls() {
                if parent == self.parent
                    && let Err(error) = self.session.append(
                        &mut owner,
                        "codemode.result",
                        "codemode_result",
                        json!({"parent":parent,"call":call.id,"failed":true,"interrupted":true,"text":"read result could not be durably recorded; outcome unknown"}),
                        AppendClass::Finalization,
                    ) {
                        self.fatal.get_or_insert(error);
                        break;
                }
            }
        }
        result
    }
}

impl coordinator::Owner for Host<'_> {
    fn check(&mut self) -> std::result::Result<(), String> {
        if self.cancel.load(Ordering::Acquire) {
            return Err("cancelled".into());
        }
        if self.session.pending_steer() {
            return Err(
                "stopped because new user input is waiting; read it before continuing".into(),
            );
        }
        Ok(())
    }

    fn admit(&mut self, admission: &coordinator::Admission) -> std::result::Result<(), String> {
        self.stopped = Some(admission.call.name.clone());
        Host::admit(self, &admission.call.name)?;
        self.append(
            "codemode.call",
            "codemode_call",
            json!({"parent":self.parent,"call":admission.call,"deferred":admission.deferred}),
        )?;
        self.started += 1;
        Ok(())
    }

    fn complete(
        &mut self,
        admission: &coordinator::Admission,
        observation: &mut coordinator::Observation,
    ) -> std::result::Result<(), String> {
        let result = &observation.result;
        self.append(
            "codemode.result",
            "codemode_result",
            json!({"parent":self.parent,"call":admission.call.id,"text":result.text,"failed":result.failed,"facts":result.facts,"attachments":result.attachments,"run":observation.run,"execution":observation.execution,"interrupted":observation.interrupted}),
        )?;
        self.ledger
            .push(ledger_line(&admission.call, result, self.source));
        if !observation.result.failed {
            self.completed += 1;
            self.attachments
                .keep(std::mem::take(&mut observation.result.attachments));
        }
        self.stopped = None;
        Ok(())
    }
}
