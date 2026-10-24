//! Native tools use the real admitted invocation and session permission owner.
use crate::{Result, Session, SessionError, lock};
use ev_protocol::model::{ToolCall, ToolSpec};
use ev_tools::{ToolExtension, ToolResult};
use serde_json::{Value, json};
use std::sync::{Weak, atomic::AtomicBool};

pub(crate) struct WorkspaceTools(pub Weak<Session>);
impl WorkspaceTools {
    fn run(&self, call: &ToolCall, cancel: &AtomicBool) -> Result<Value> {
        let session = self.0.upgrade().ok_or_else(SessionError::closed)?;
        {
            let owner = lock(&session.inner);
            if owner.state.turn.is_none() || !owner.state.open_calls().contains(call) {
                return Err(SessionError::invalid(
                    "workspace tool requires an active admitted invocation",
                ));
            }
        }
        match call.name.as_str() {
            "git_sources_list" => {
                let _: ev_tools::workspace::Empty = serde_json::from_value(call.arguments.clone())?;
                Ok(json!(
                    session
                        .manager()?
                        .git_sources()?
                        .list()
                        .map_err(|e| SessionError::invalid(e.to_string()))?
                ))
            }
            "workspace_inspect" => {
                let _: ev_tools::workspace::Empty = serde_json::from_value(call.arguments.clone())?;
                Ok(json!(session.attachment_inspect()?))
            }
            "volume_operation_get" => {
                let args: ev_tools::workspace::Operation =
                    serde_json::from_value(call.arguments.clone())?;
                let operation = session
                    .attachment_inspect()?
                    .operation
                    .filter(|op| op.request.operation == args.operation)
                    .ok_or_else(|| {
                        SessionError::invalid("operation not found in this workspace")
                    })?;
                Ok(json!(operation))
            }
            "volume_attach" => {
                let args: ev_tools::workspace::Attach =
                    serde_json::from_value(call.arguments.clone())?;
                // preserve an accepted snapshot across catalog edits/removal.
                // admission still binds this invocation to its own operation ID.
                let recorded = session
                    .attachment_inspect()?
                    .operation
                    .filter(|op| {
                        op.request.source.id == args.source
                            && op.request.source.revision == args.source_revision
                    })
                    .map(|op| op.request.source);
                let source = match recorded {
                    Some(source) => source,
                    None => session
                        .manager()?
                        .git_sources()?
                        .get(&args.source)
                        .map_err(|e| SessionError::invalid(e.to_string()))?,
                };
                if source.revision != args.source_revision {
                    return Err(SessionError::conflict(
                        "stale source revision; refresh git_sources_list and request renewed approval",
                    ));
                }
                let branch = args.branch.unwrap_or_else(|| source.default_branch.clone());
                Ok(json!(session.attachment_attach_tool(
                    call,
                    ev_protocol::AttachRequest {
                        operation: String::new(),
                        server: String::new(),
                        source,
                        branch,
                        destination: args.destination,
                    },
                    cancel
                )?))
            }
            _ => Err(SessionError::invalid("unknown workspace tool")),
        }
    }
}
impl ToolExtension for WorkspaceTools {
    fn specs(&self) -> Vec<ToolSpec> {
        ev_tools::workspace::specs()
    }
    fn effect(&self, call: &ToolCall) -> Option<ev_tools::Result<Option<String>>> {
        // volume_attach performs concrete approval inside the admission owner.
        self.specs()
            .iter()
            .any(|spec| spec.name == call.name)
            .then_some(Ok(None))
    }
    fn execute(&self, call: &ToolCall, cancel: &AtomicBool) -> Option<ToolResult> {
        self.effect(call)?.ok()?;
        Some(match self.run(call, cancel) {
            Ok(value) => ToolResult::text(value.to_string()),
            Err(error) => ToolResult::failure(error),
        })
    }
}
