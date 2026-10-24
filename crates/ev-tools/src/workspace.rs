//! Session-bound workspace tool contracts. No host, URL, or catalog mutations.
use ev_protocol::model::ToolSpec;
use serde::Deserialize;
use serde_json::json;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attach {
    pub source: String,
    pub source_revision: u64,
    pub destination: String,
    #[serde(default)]
    pub branch: Option<String>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Operation {
    pub operation: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Empty {}

pub fn specs() -> Vec<ToolSpec> {
    vec![
        crate::spec(
            "git_sources_list",
            "List configured Git sources on this session's executing server. Unconfigured endpoints require administrator CLI configuration, not shell clone bypasses.",
            json!({}),
            &[],
        ),
        crate::spec(
            "workspace_inspect",
            "Inspect this session's owned workspace, operation and retained allocations without starting work. The root remains cwd; attachment storage is not an OS sandbox.",
            json!({}),
            &[],
        ),
        crate::spec(
            "volume_attach",
            "Attach one configured isolated writable Git source below this session's owned root. Pass the discovered source revision and an absent root-level destination (one name, no slash). Accepted/provisioning is not ready: observe before dependent commands. Failed/canceled reservations occupy the only slot; no replacement or deletion. Denial has no acquisition effects.",
            json!({"source":{"type":"string"},"source_revision":{"type":"integer","minimum":1},"destination":{"type":"string"},"branch":{"type":"string"}}),
            &["source", "source_revision", "destination"],
        ),
        crate::spec(
            "volume_operation_get",
            "Observe an existing operation in this session without starting or retrying acquisition. Client disconnect and tool completion do not cancel accepted work. Report ready only when the recorded phase is ready.",
            json!({"operation":{"type":"string"}}),
            &["operation"],
        ),
    ]
}
