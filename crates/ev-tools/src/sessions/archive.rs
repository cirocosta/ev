//! Exact workspace-preserving archive previews and batch applications.
use crate::{Result, ToolError};
use ev_protocol::{model::ToolSpec, peer::valid_session};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeSet;

pub const ARCHIVE_PREVIEW: &str = "session_archive_preview";
pub const ARCHIVE_APPLY: &str = "session_archive_apply";
const MAX_BATCH: usize = 8;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchivePreview {
    pub sessions: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveFence {
    pub session: String,
    pub incarnation: String,
    pub last_seq: u64,
    pub controller_revision: u64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArchiveApply {
    pub previews: Vec<ArchiveFence>,
}

fn targets<'a>(ids: impl Iterator<Item = &'a str>) -> Result<()> {
    let mut seen = BTreeSet::new();
    for id in ids {
        if !valid_session(id) || !seen.insert(id) || seen.len() > MAX_BATCH {
            return Err(ToolError(
                "supply up to eight distinct full local session IDs".into(),
            ));
        }
    }
    if seen.is_empty() {
        return Err(ToolError("supply at least one target".into()));
    }
    Ok(())
}

pub fn parse_archive_preview(value: &Value) -> Result<ArchivePreview> {
    let request: ArchivePreview = crate::decode(value)?;
    targets(request.sessions.iter().map(String::as_str))?;
    Ok(request)
}

pub fn parse_archive_apply(value: &Value) -> Result<ArchiveApply> {
    let request: ArchiveApply = crate::decode(value)?;
    targets(request.previews.iter().map(|row| row.session.as_str()))?;
    if request
        .previews
        .iter()
        .any(|row| !valid_session(&row.incarnation) || row.last_seq == 0)
    {
        return Err(ToolError(
            "copy the exact incarnation and revision fence from preview".into(),
        ));
    }
    Ok(request)
}

pub(super) fn definitions() -> [ToolSpec; 2] {
    let id = json!({"type":"string","pattern":"^[0-9a-f]{32}$"});
    [
        super::spec(
            ARCHIVE_PREVIEW,
            "Passively preview archive for exact loaded local sessions. Only idle standalone directory sessions with no descendants can qualify. Workspaces are preserved. Preview does not authorize close; use session_read to determine whether work is finished.",
            json!({"sessions":{"type":"array","minItems":1,"maxItems":MAX_BATCH,"items":id}}),
            &["sessions"],
        ),
        super::spec(
            ARCHIVE_APPLY,
            "Close eligible sessions using exact, unchanged session_archive_preview fences, keeping all workspaces. Requires controller approval of the exact batch. Never takes over, forces, cascades or discards work. Use only for work the user wants archived; idle alone does not mean finished. Report each result. Inspect unknown outcomes, do not refresh a fence and retry silently.",
            json!({"previews":{"type":"array","minItems":1,"maxItems":MAX_BATCH,"items":{
                "type":"object","additionalProperties":false,"required":["session","incarnation","last_seq","controller_revision"],
                "properties":{"session":id,"incarnation":id,"last_seq":{"type":"integer","minimum":1},"controller_revision":{"type":"integer","minimum":0}}
            }}}),
            &["previews"],
        ),
    ]
}
