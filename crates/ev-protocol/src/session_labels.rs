//! Session organization, separate from execution and from automatic titles.
use serde::{Deserialize, Serialize};

pub const CAPABILITY: &str = "session-labels-v1";
pub const EVENT: &str = "labels.set";
pub const PAYLOAD: &str = "labels_set";

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Label {
    pub id: String,
    pub name: String,
}

pub fn valid_id(id: &str) -> bool {
    crate::is_lower_hex(id.strip_prefix("project:").unwrap_or(id), 32)
}

pub fn canonicalize(labels: &mut [Label]) -> Result<(), &'static str> {
    check_values(labels)?;
    labels.sort_unstable_by(|a, b| a.id.cmp(&b.id));
    check_order(labels)
}

fn check_values(labels: &[Label]) -> Result<(), &'static str> {
    if labels.len() > 32 {
        return Err("a session may have at most 32 labels");
    }
    if labels.iter().any(|label| {
        !valid_id(&label.id)
            || label.name.trim().is_empty()
            || label.name.len() > 256
            || label.name.chars().any(char::is_control)
    }) {
        return Err("labels require a valid id and a nonblank name of at most 256 bytes");
    }
    Ok(())
}

fn check_order(labels: &[Label]) -> Result<(), &'static str> {
    if labels.windows(2).any(|pair| pair[0].id >= pair[1].id) {
        return Err("labels must have distinct ids in canonical order");
    }
    Ok(())
}

pub(crate) fn check_set(labels: &[Label]) -> Result<(), &'static str> {
    check_values(labels)?;
    check_order(labels)
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SetLabels {
    pub request_id: String,
    pub expected_incarnation: String,
    pub expected_revision: u64,
    pub labels: Vec<Label>,
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Receipt {
    pub request_id: String,
    pub revision: u64,
    pub current_revision: u64,
    pub labels: Vec<Label>,
}
