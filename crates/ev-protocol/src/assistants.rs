//! Assistant identities and manual catalog requests.
use crate::session_labels::Label;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct NamedAssistantId(String);

impl NamedAssistantId {
    pub fn as_str(&self) -> &str {
        &self.0
    }
}
impl TryFrom<String> for NamedAssistantId {
    type Error = &'static str;

    fn try_from(id: String) -> Result<Self, Self::Error> {
        if id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
            Ok(Self(id))
        } else {
            Err("assistant ID must be 32 lowercase hexadecimal characters")
        }
    }
}
impl From<NamedAssistantId> for String {
    fn from(id: NamedAssistantId) -> Self {
        id.0
    }
}
impl fmt::Display for NamedAssistantId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub enum AssistantId {
    #[default]
    Default,
    Named(NamedAssistantId),
}
impl AssistantId {
    pub fn is_default(&self) -> bool {
        *self == Self::Default
    }

    // On chapter headers only omission means Default. Null, an explicit
    // "default", and malformed names must not grant standing authority.
    pub(crate) fn read_owner<'de, D: Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        NamedAssistantId::deserialize(de).map(Self::Named)
    }

    pub(crate) fn write_owner<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Named(id) => id.serialize(ser),
            Self::Default => Err(serde::ser::Error::custom("Default owner must be omitted")),
        }
    }
}

pub const MAX_ASSISTANT_INSTRUCTIONS: usize = 64 << 10;

/// A profile's current labels, or their replacement at the observed revision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssistantLabels {
    pub revision: String,
    pub labels: Vec<Label>,
}

/// The primary profile exists even before the first chapter is opened.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AssistantCatalog<Entry> {
    /// Null when the server cannot read the primary label file.
    pub primary: Option<AssistantLabels>,
    pub named: Vec<Entry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssistantConfig {
    pub id: NamedAssistantId,
    pub name: String,
    pub project: Option<String>,
    pub instructions: String,
    pub labels: Vec<Label>,
    pub revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateAssistant {
    pub id: NamedAssistantId,
    pub name: String,
    pub project: Option<String>,
    #[serde(default)]
    pub instructions: String,
    // keep the same create receipt for profiles created before labels.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub labels: Vec<Label>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RenameAssistant {
    pub revision: String,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveAssistantInstructions {
    pub revision: String,
    pub instructions: String,
}
