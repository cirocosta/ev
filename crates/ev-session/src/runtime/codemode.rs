//! Runs a code-mode program on the turn's thread. Each nested call is
//! journaled before execution, and its result is journaled
//! before the program continues. Nested results enter model context only
//! through what the program returns and a failure's reason.

#[cfg(test)]
mod attachment_tests;
mod coordinator;
#[cfg(test)]
mod owner_tests;

use crate::journal::AppendClass;
use crate::{Arc, AtomicBool, Ordering, Result, Session, SessionError, json, lock, new_id};
use ev_protocol::model::{Attachment, ToolCall, ToolSpec};
use ev_tools::codemode::{
    self, Data, DeferredCall, GraphDriver, GraphNode, Program, Reply, ResolvedReply,
};
use ev_tools::files::coordination::Seen;
use ev_tools::{ToolResult, ToolSet};
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::time::Instant;

/// The outer result carries at most this many nested attachments and bytes.
const MAX_ATTACHMENTS: usize = 32;
const MAX_ATTACHMENT_BYTES: i64 = 8 << 20;

/// Each part of a ledger line keeps at most this many bytes: 256 per line, and
/// the call budget allows 32 lines, so a failure message grows by at most 8 KiB.
const LEDGER_PART: usize = 80;

/// Names one finished nested call, so recovery needs no arithmetic. A program
/// can compute arguments from data the model never saw, so a line repeats only
/// a location or handle. Only a failure's reason comes from the result.
fn ledger_line(call: &ToolCall, result: &ToolResult) -> String {
    let one_line = |text: &str| -> String {
        text.chars()
            .map(|c| if c.is_control() { '?' } else { c })
            .collect()
    };
    let name = &call.name[..call.name.floor_char_boundary(LEDGER_PART)];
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
    // the command's real handle, not an id its arguments merely carry.
    let target = result
        .facts
        .as_ref()
        .and_then(|facts| Some(facts.shell.as_ref()?.id.as_str()))
        .or_else(|| {
            ["operation_id", "path", "id", "ref"]
                .iter()
                .find_map(|key| call.arguments.get(*key)?.as_str().filter(|v| !v.is_empty()))
        });
    if let Some(target) = target {
        // paths often share a long prefix; their ends tell them apart.
        let start = target.ceil_char_boundary(target.len().saturating_sub(LEDGER_PART));
        let cut = if start > 0 { "..." } else { "" };
        let label = if call.name.starts_with("mcp__")
            && call
                .arguments
                .get("operation_id")
                .and_then(serde_json::Value::as_str)
                == Some(target)
        {
            "operation_id="
        } else {
            ""
        };
        let _ = write!(line, " {label}{cut}{}", one_line(&target[start..]));
    }
    if result.failed {
        let failure = result.text.as_str();
        let reason = failure.strip_prefix("error: ").unwrap_or(failure);
        // the line names the path already, and a long one would spend the reason.
        let reason = target
            .and_then(|target| reason.strip_prefix(target)?.strip_prefix(": "))
            .unwrap_or(reason);
        let reason = reason.lines().next().unwrap_or_default();
        let end = reason.floor_char_boundary(LEDGER_PART);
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
        cancel: &AtomicBool,
    ) -> Result<()> {
        let start = chrono::Utc::now();
        let clock = Instant::now();
        let ToolResult {
            text,
            failed,
            facts,
            attachments,
            ..
        } = self.program(tools, outer, offered, cancel)?;
        self.record(json!({"role":"tool","tool_call_id":outer.id,"text":text,"failed":failed,"facts":facts,"attachments":attachments,"run":{"start":start,"duration_ms":clock.elapsed().as_millis()}}))
    }

    /// Runs the program without recording its outer result.
    pub(crate) fn program(
        self: &Arc<Self>,
        tools: &ToolSet,
        outer: &ToolCall,
        offered: &[ToolSpec],
        cancel: &AtomicBool,
    ) -> Result<ToolResult> {
        let mut host = Host::new(self, tools, &outer.id, offered, cancel);
        let outcome = codemode::arguments(&outer.arguments)
            .map_err(codemode::Error::from)
            .and_then(|arguments| {
                host.attachments.policy = arguments.attachments;
                Program::compile(arguments.source, &codemode::limits())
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
    cancel: &'a AtomicBool,
    started: usize,
    completed: usize,
    /// Whether a call other than a pure read reached execution. Approval's
    /// effect is too narrow: a shell poll consumes output, and a selection
    /// changes the next request's tools.
    effects: bool,
    /// One line per recorded nested result, in completion order.
    ledger: Vec<String>,
    /// A journal failure; the turn cannot continue.
    fatal: Option<SessionError>,
    attachments: Attachments,
    /// Hold the original save generation until a resolve delivers the file.
    pending_reads: BTreeMap<u32, Seen>,
    stage: u32,
}

impl Host<'_> {
    /// Reports progress and names each finished call, never nested outputs or
    /// evaluator values.
    fn status(&self) -> String {
        let advice = if self.started == 0 {
            "no nested tools were started"
        } else if self.effects {
            "earlier effects may remain, so do not rerun the whole program blindly. Check what the started calls changed before retrying."
        } else {
            "no started call could have had an effect, so there is nothing to check before rerunning"
        };
        let mut status = format!(
            "codemode failed: started={} completed={}; {advice}",
            self.started, self.completed
        );
        for line in &self.ledger {
            status.push('\n');
            status.push_str(line);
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
        coordinator::Owner::check(self)?;
        // ordinary calls verify the workspace before each call; so does each nested one.
        if let Err(error) = self.session.verify_workspace() {
            let message = error.to_string();
            self.fatal.get_or_insert(error);
            return Err(message);
        }
        if codemode::FORBIDDEN.contains(&name) || matches!(name, "get_goal" | "update_goal") {
            return Err(format!(
                "code mode cannot call {name}; call {name} directly instead, outside code mode"
            ));
        }
        if !self.offered.iter().any(|tool| tool.name == name) {
            if name.starts_with("mcp__") {
                return Err(mcp_not_offered(name));
            }
            return Err(format!(
                "unknown or unavailable tool {name:?}; call only offered tools"
            ));
        }
        Ok(())
    }
}

impl codemode::Host for Host<'_> {
    fn can_defer(&mut self, name: &str, from_call: bool) -> std::result::Result<bool, String> {
        Ok((!from_call || !ev_protocol::deferred_local_read(name))
            && self.offered.iter().any(|tool| tool.name == name)
            && self.tools.can_defer_read(name))
    }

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
        let demand = coordinator::Demand::new(self.stage, max_reply_bytes)
            .with_call_origin(calls.iter().all(|call| call.from_call));
        let mut identities = std::collections::BTreeSet::new();
        let mut requests = Vec::with_capacity(calls.len());
        // validate the whole batch before admission or execution of its prefix.
        for deferred in calls {
            if deferred.recipe >= 32 || !identities.insert(deferred.recipe) {
                return Err("invalid or duplicate deferred recipe identity".into());
            }
            self.admit(&deferred.name)?;
            requests.push(prepare_deferred(self.tools, deferred)?);
        }
        requests.sort_by_key(|request| request.recipe);
        self.resolve_prepared(requests.into(), demand)
    }

    fn resolved_content(&mut self, recipe: u32) {
        if let Some(read) = self.pending_reads.remove(&recipe) {
            read.commit();
        }
    }

    fn resolve_graph(
        &mut self,
        nodes: &[GraphNode],
        max_reply_bytes: usize,
        driver: &mut dyn GraphDriver,
    ) -> std::result::Result<(), String> {
        if nodes.len() > 32 || self.stage >= 32 {
            return Err("program exceeds deferred read limits".into());
        }
        let demand = coordinator::Demand::new(self.stage, max_reply_bytes);
        let tools = self.tools;
        let mut prepare = |call: DeferredCall| {
            if call.from_call
                || !nodes
                    .iter()
                    .any(|node| node.recipe == call.recipe && node.name == call.name)
            {
                return Err("materialized read does not match its graph node".into());
            }
            prepare_deferred(tools, &call)
        };
        let mut ready = Vec::new();
        let mut blocked = Vec::new();
        let mut earlier = 0u32;
        // Preflight all names and concretely available arguments before launch.
        for node in nodes {
            if node.recipe >= 32
                || (earlier >> node.recipe) != 0
                || node
                    .dependencies
                    .iter()
                    .any(|&id| id >= node.recipe || earlier & (1 << id) == 0)
            {
                return Err("invalid deferred graph identity or dependency".into());
            }
            earlier |= 1 << node.recipe;
            self.admit(&node.name)?;
            if !self.tools.can_defer_read(&node.name) {
                return Err(format!("{} cannot be deferred", node.name));
            }
            if node.dependencies.is_empty() {
                ready.push(prepare(driver.materialize(node.recipe)?)?);
            } else {
                blocked.push(node.clone());
            }
        }
        self.resolve_prepared(
            coordinator::Schedule {
                ready,
                graph: Some(coordinator::Graph {
                    blocked,
                    driver,
                    prepare: &mut prepare,
                }),
            },
            demand,
        )?;
        Ok(())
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

fn prepare_deferred(
    tools: &ToolSet,
    deferred: &DeferredCall,
) -> std::result::Result<coordinator::Request, String> {
    if !deferred.from_call && deferred.arguments.len() > codemode::MAX_RECIPE_ARGUMENTS {
        return Err("deferred arguments exceed 65536 bytes".into());
    }
    let call = ToolCall {
        id: new_id(),
        name: deferred.name.clone(),
        arguments: serde_json::from_str(&deferred.arguments).map_err(|e| e.to_string())?,
    };
    let prepared = if deferred.from_call {
        tools.prepare_read_for_call(&call)
    } else {
        tools.prepare_read(&call)
    }
    .map_err(|e| e.to_string())?;
    Ok(coordinator::Request {
        recipe: deferred.recipe,
        call,
        work: Box::new(move |cancel| prepared.execute(cancel)),
    })
}

impl<'a> Host<'a> {
    fn new(
        session: &'a Arc<Session>,
        tools: &'a ToolSet,
        parent: &'a str,
        offered: &'a [ToolSpec],
        cancel: &'a AtomicBool,
    ) -> Self {
        Self {
            session,
            tools,
            parent,
            offered,
            cancel,
            started: 0,
            completed: 0,
            effects: false,
            ledger: Vec::new(),
            fatal: None,
            attachments: Attachments::default(),
            pending_reads: BTreeMap::new(),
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
        let (result, data) = match self.tools.effect(&call) {
            Err(error) => (ToolResult::failure(error), Data::FromText),
            Ok(effect) => {
                // a failed or cancelled call may still have acted.
                self.effects |= if name.starts_with("mcp__") {
                    effect.is_some()
                } else {
                    !ev_protocol::READ_ONLY_TOOLS.contains(&name)
                };
                if self.tools.local_file_mutation(&call) {
                    publication = Some(ev_tools::files::coordination::publication());
                }
                self.tools.execute_structured(&call, self.cancel)
            }
        };
        let line = ledger_line(&call, &result);
        let ToolResult {
            text,
            failed,
            facts,
            attachments,
            ..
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
            if !tolerant || self.cancel.load(Ordering::Acquire) {
                return Err(format!("{name} failed: {failure}"));
            }
            return Ok(Err(failure));
        }
        self.completed += 1;
        self.attachments.keep(attachments);
        Ok(Ok(Reply { text, data }))
    }

    fn resolve_prepared(
        &mut self,
        schedule: coordinator::Schedule<'_>,
        demand: coordinator::Demand,
    ) -> std::result::Result<Vec<ResolvedReply>, String> {
        let config = &self.session.config;
        let local = config.read_budget.clone();
        let remote = config.remote_read_budget.clone();
        self.stage += 1;
        let result = coordinator::run(self, [&local, &remote], schedule, demand);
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
        self.ledger.push(ledger_line(&admission.call, result));
        if !observation.result.failed {
            self.completed += 1;
            if let Some(read) = observation.seen.take() {
                self.pending_reads.insert(admission.recipe, read);
            }
            self.attachments
                .keep(std::mem::take(&mut observation.result.attachments));
        }
        Ok(())
    }
}

/// A reload drops a selection too large to record, and the model cannot see one.
pub(super) fn mcp_not_offered(name: &str) -> String {
    format!(
        "MCP tool {name:?} is not offered: select it with mcp_select_tool, then call it from a later response. A selection takes effect on the next model request, not in the program that made it"
    )
}
