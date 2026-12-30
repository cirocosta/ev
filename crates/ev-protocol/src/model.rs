//! Provider-neutral conversation values retained in the durable event log.
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;
use std::sync::Arc;

/// A trusted Codex configuration update projected from the session journal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ReasoningEffort {
    Low,
    Medium,
    High,
    XHigh,
    Max,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Message {
    #[serde(default, deserialize_with = "deserialize_default")]
    pub role: String,
    #[serde(
        default,
        deserialize_with = "deserialize_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub phase: String,
    #[serde(
        default,
        deserialize_with = "deserialize_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub text: String,
    #[serde(
        default,
        deserialize_with = "deserialize_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub tool_calls: Vec<ToolCall>,
    #[serde(
        default,
        deserialize_with = "deserialize_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub tool_call_id: String,
    #[serde(
        default,
        deserialize_with = "deserialize_default",
        skip_serializing_if = "Option::is_none"
    )]
    pub replay: Option<Replay>,
    #[serde(
        default,
        deserialize_with = "deserialize_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub attachments: Vec<Attachment>,
    /// The journal matched these attachments to a delivered human input.
    #[serde(skip)]
    pub human_attachments: bool,
    /// A configuration update emitted immediately after this message.
    #[serde(skip)]
    pub reasoning_effort: Option<ReasoningEffort>,
}

impl Message {
    /// A text-only user message, possibly carrying phase or effort metadata.
    pub fn is_plain_user_text(&self) -> bool {
        self.plain_user_metadata().is_some()
    }

    // list every field so a new one must be considered before sharing
    // two decoded messages with the same text.
    pub(crate) fn plain_user_metadata(&self) -> Option<(&str, Option<ReasoningEffort>)> {
        let Self {
            role,
            phase,
            text: _,
            tool_calls,
            tool_call_id,
            replay,
            attachments,
            human_attachments: _,
            reasoning_effort,
        } = self;
        (role == "user"
            && replay.is_none()
            && tool_calls.is_empty()
            && tool_call_id.is_empty()
            && attachments.is_empty())
        .then_some((phase, *reasoning_effort))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolCall {
    #[serde(default, deserialize_with = "deserialize_default")]
    pub id: String,
    #[serde(default, deserialize_with = "deserialize_default")]
    pub name: String,
    #[serde(default, deserialize_with = "deserialize_default")]
    pub arguments: Value,
}
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Replay {
    #[serde(
        default,
        deserialize_with = "deserialize_default",
        skip_serializing_if = "String::is_empty"
    )]
    pub provider: String,
    #[serde(default, deserialize_with = "deserialize_default")]
    pub model: String,
    #[serde(default, deserialize_with = "deserialize_default")]
    pub items: Vec<Value>,
    /// Exact argument text keyed by call ID for partial replay.
    #[serde(
        default,
        deserialize_with = "deserialize_default",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub argument_overrides: Vec<(String, String)>,
}
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Attachment {
    #[serde(default, deserialize_with = "deserialize_default")]
    pub r#ref: String,
    #[serde(default, deserialize_with = "deserialize_default")]
    pub name: String,
    #[serde(default, deserialize_with = "deserialize_default")]
    pub mime: String,
    #[serde(default, deserialize_with = "deserialize_default")]
    pub size: i64,
    #[serde(default, deserialize_with = "deserialize_default")]
    pub width: i64,
    #[serde(default, deserialize_with = "deserialize_default")]
    pub height: i64,
}
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ToolSpec {
    #[serde(default, deserialize_with = "deserialize_default")]
    pub name: String,
    #[serde(default, deserialize_with = "deserialize_default")]
    pub description: String,
    /// Shared, since every model call sends every tool's schema.
    #[serde(default, deserialize_with = "deserialize_default")]
    pub parameters: Arc<Value>,
}
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Usage {
    #[serde(default, deserialize_with = "deserialize_default")]
    pub input_tokens: i64,
    #[serde(default, deserialize_with = "deserialize_default")]
    pub output_tokens: i64,
    #[serde(
        default,
        deserialize_with = "deserialize_default",
        skip_serializing_if = "is_zero"
    )]
    pub cached_input_tokens: i64,
    /// Input tokens the provider wrote to its prompt cache, when it says.
    #[serde(
        default,
        deserialize_with = "deserialize_default",
        skip_serializing_if = "is_zero"
    )]
    pub cache_write_tokens: i64,
    #[serde(
        default,
        deserialize_with = "deserialize_default",
        skip_serializing_if = "is_zero"
    )]
    pub reasoning_tokens: i64,
    #[serde(
        default,
        deserialize_with = "deserialize_default",
        skip_serializing_if = "is_zero_float"
    )]
    pub cost_usd: f64,
}
#[allow(clippy::trivially_copy_pass_by_ref)] // serde predicates receive references.
fn is_zero(value: &i64) -> bool {
    *value == 0
}
#[allow(clippy::trivially_copy_pass_by_ref)] // serde predicates receive references.
fn is_zero_float(value: &f64) -> bool {
    *value == 0.0
}
impl Usage {
    pub fn add(&mut self, other: Self) {
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cached_input_tokens += other.cached_input_tokens;
        self.cache_write_tokens += other.cache_write_tokens;
        self.reasoning_tokens += other.reasoning_tokens;
        self.cost_usd += other.cost_usd;
    }
}

/// Whether a provider's answer carried its prompt cache counts. `Usage`
/// holds a count the answer left out as zero; this tells the two apart.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CacheReported {
    /// The answer counted the input read from the cache.
    pub read: bool,
    /// The answer counted the input written to the cache.
    pub write: bool,
}

/// How a request marked its prompt cache breakpoints; a mode from a
/// newer server reads as `Other`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Breakpoints {
    /// The connection asks for none: its provider caches without them,
    /// or not at all.
    Unmarked,
    /// The request marked them.
    Marked,
    /// The connection asks for them and its endpoint refused them, so
    /// the request went without.
    Refused,
    #[serde(other)]
    Other,
}

pub(crate) fn deserialize_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}
