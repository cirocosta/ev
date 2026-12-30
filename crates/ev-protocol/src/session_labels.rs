//! Session organization, separate from execution and from automatic titles.
use serde::{Deserialize, Serialize};
use std::fmt;

pub const CAPABILITY: &str = "session-labels-v2";
pub const EVENT: &str = "labels.set";
pub const PAYLOAD: &str = "labels_set";

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Label {
    pub key: String,
    pub value: String,
}

impl Label {
    pub fn parse(pair: &str) -> Result<Self, &'static str> {
        let (key, value) = pair.split_once('=').ok_or("label must be key=value")?;
        check_pair(key, value)?;
        Ok(Self {
            key: key.to_owned(),
            value: value.to_owned(),
        })
    }
}

impl fmt::Display for Label {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}={}", self.key, self.value)
    }
}

fn check_pair(key: &str, value: &str) -> Result<(), &'static str> {
    if key.len() > 128
        || !key
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        || key
            .bytes()
            .any(|b| !b.is_ascii_alphanumeric() && !b"._-/".contains(&b))
    {
        return Err(
            "label keys must start with a letter or digit and use at most 128 ASCII letters, digits, dots, underscores, hyphens or slashes",
        );
    }
    if value.is_empty()
        || value.len() > 256
        || value.trim() != value
        || value.contains(',')
        || value.chars().any(char::is_control)
    {
        return Err(
            "label values must be 1 to 256 bytes without surrounding whitespace, controls or commas",
        );
    }
    Ok(())
}

pub fn canonicalize(labels: &mut [Label]) -> Result<(), &'static str> {
    check_values(labels)?;
    labels.sort_unstable();
    check_order(labels)
}

fn check_values(labels: &[Label]) -> Result<(), &'static str> {
    if labels.len() > 32 {
        return Err("at most 32 labels are allowed");
    }
    for label in labels {
        check_pair(&label.key, &label.value)?;
    }
    Ok(())
}

fn check_order(labels: &[Label]) -> Result<(), &'static str> {
    if labels.windows(2).any(|pair| pair[0].key >= pair[1].key) {
        return Err("labels must have distinct keys in canonical order");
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
