//! Machine-owned provider configuration shared by server and clients.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// The realtime model for Codex subscription calls.
pub const CODEX_REALTIME_MODEL: &str = "gpt-live-1.1-codex";

/// The id of the connection that settings naming `provider` select.
pub fn connection_id(provider: &str) -> &str {
    if provider.is_empty() {
        "codex"
    } else {
        provider
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Connection {
    pub id: String,
    pub name: String,
    pub adapter: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub base_url: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<String>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Assignment {
    pub connection: String,
    pub model: String,
    pub effort: String,
    pub enabled: bool,
    pub budget: i64,
    pub voice: String,
}
/// Work always has an assignment; it has no opt-in switch.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct WorkAssignment {
    pub connection: String,
    pub model: String,
    pub effort: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Defaults {
    pub work: WorkAssignment,
    pub background: Assignment,
    pub decisions: Assignment,
    pub realtime: Assignment,
    pub dictation: Assignment,
}
impl Defaults {
    pub fn named_roles(&self) -> [(&str, &Assignment); 4] {
        [
            ("background", &self.background),
            ("decisions", &self.decisions),
            ("realtime", &self.realtime),
            ("dictation", &self.dictation),
        ]
    }
    pub fn role(&self, name: &str) -> Option<&Assignment> {
        self.named_roles()
            .into_iter()
            .find(|(n, _)| *n == name)
            .map(|(_, a)| a)
    }
    pub fn roles(&self) -> [&Assignment; 4] {
        [
            &self.background,
            &self.decisions,
            &self.realtime,
            &self.dictation,
        ]
    }
    pub fn roles_mut(&mut self) -> [&mut Assignment; 4] {
        [
            &mut self.background,
            &mut self.decisions,
            &mut self.realtime,
            &mut self.dictation,
        ]
    }
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub connections: Vec<Connection>,
    pub defaults: Defaults,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
    pub adapter: String,
    pub capabilities: Vec<String>,
    pub models: Vec<String>,
    /// The model this connection resolves when the assignment leaves it blank.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_model: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub model_efforts: BTreeMap<String, Vec<String>>,
    pub auth_configured: bool,
    pub auth_source: String,
    pub problem: String,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AdapterInfo {
    pub id: String,
    pub name: String,
    pub capabilities: Vec<String>,
    pub auth: String,
    pub models: Vec<String>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Snapshot {
    pub revision: String,
    pub config: Config,
    pub effective: Defaults,
    pub providers: Vec<ProviderInfo>,
    pub adapters: Vec<AdapterInfo>,
    pub overrides: Vec<String>,
    /// The model to assign when selecting Codex for an unassigned realtime role.
    pub codex_realtime_model: String,
    pub can_manage: bool,
    pub can_set_defaults: bool,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AuthSource {
    #[serde(rename = "key")]
    Key,
    #[serde(rename = "auto")]
    Auto,
    #[serde(rename = "logged-out")]
    LoggedOut,
}
