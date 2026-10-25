//! Runs a code-mode program on the turn's thread. Each nested call is
//! journaled before its approval or execution, and its result is journaled
//! before the program continues. Nested results never enter model context.

use crate::journal::AppendClass;
use crate::{
    Arc, AtomicBool, Ordering, Result, Session, SessionError, Settings, json, lock, new_id,
};
use ev_protocol::model::{Attachment, ToolCall, ToolSpec};
use ev_tools::codemode::{self, Data, Limits, Program, Reply};
use ev_tools::{ToolResult, ToolSet};
use std::fmt::Write as _;
use std::time::Instant;

/// The outer result carries at most this many nested attachments and bytes.
const MAX_ATTACHMENTS: usize = 32;
const MAX_ATTACHMENT_BYTES: i64 = 8 << 20;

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
        let mut host = Host {
            session: self,
            tools,
            parent: &outer.id,
            offered,
            settings,
            cancel,
            started: 0,
            completed: 0,
            stopped: None,
            fatal: None,
            attachments: Vec::new(),
            attachment_bytes: 0,
            dropped: 0,
        };
        let outcome = codemode::source(&outer.arguments)
            .map_err(codemode::Error::from)
            .and_then(|source| Program::compile(source, &Limits::default()))
            .and_then(|program| program.run(&mut host, cancel));
        if let Some(fatal) = host.fatal.take() {
            return Err(fatal);
        }
        let mut result = match outcome {
            Ok(value) => ToolResult::text(value),
            Err(error) => ToolResult::failure(format!(
                "{}\n{}",
                ev_tools::cap_at(&error.to_string(), 4096),
                host.status()
            )),
        };
        if host.dropped > 0 {
            let _ = write!(
                result.text,
                "\n\n[ev: omitted {} attachments; a program returns at most {MAX_ATTACHMENTS} attachments and {MAX_ATTACHMENT_BYTES} bytes]",
                host.dropped
            );
        }
        result.attachments = host.attachments;
        Ok(result)
    }
}

struct Host<'a> {
    session: &'a Arc<Session>,
    tools: &'a ToolSet,
    parent: &'a str,
    offered: &'a [ToolSpec],
    settings: &'a Settings,
    cancel: &'a AtomicBool,
    started: usize,
    completed: usize,
    /// The tool that stopped the program, if a call did.
    stopped: Option<String>,
    /// A journal failure; the turn cannot continue.
    fatal: Option<SessionError>,
    attachments: Vec<Attachment>,
    attachment_bytes: i64,
    dropped: usize,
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
        if self.started == 0 {
            status.push_str("; no nested tools were started");
        } else {
            status.push_str("; earlier effects remain, so do not rerun the whole program blindly. Check what the started calls changed before retrying.");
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
                self.fatal = Some(error);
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
            self.fatal = Some(error);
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
            return Err(format!(
                "unknown or unavailable tool {name:?}; call only offered tools"
            ));
        }
        Ok(())
    }

    fn keep(&mut self, attachments: Vec<Attachment>) {
        for attachment in attachments {
            if attachment.size < 0
                || self.attachments.len() >= MAX_ATTACHMENTS
                || attachment.size > MAX_ATTACHMENT_BYTES - self.attachment_bytes
            {
                self.dropped += 1;
                continue;
            }
            self.attachment_bytes += attachment.size;
            self.attachments.push(attachment);
        }
    }
}

impl codemode::Host for Host<'_> {
    fn call(&mut self, name: &str, arguments: &str) -> std::result::Result<Reply, String> {
        self.stopped = Some(name.into());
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
                            self.fatal = Some(error);
                            return Err(message);
                        }
                    };
                if allowed {
                    self.tools.execute_structured(&call, self.cancel)
                } else {
                    (ToolResult::failure(super::DECLINED), Data::FromText)
                }
            }
        };
        let ToolResult {
            text,
            failed,
            facts,
            attachments,
        } = result;
        self.append(
            "codemode.result",
            "codemode_result",
            json!({"parent":self.parent,"call":call.id,"text":text,"failed":failed,"facts":facts,"attachments":attachments,"run":{"start":start,"duration_ms":clock.elapsed().as_millis()}}),
        )?;
        if failed {
            return Err(format!("{name} failed: {}", ev_tools::cap_at(&text, 2048)));
        }
        self.completed += 1;
        self.keep(attachments);
        self.stopped = None;
        Ok(Reply { text, data })
    }
}
