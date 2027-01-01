//! Planning mode: the saved plan, its proposal and the request to implement
//! it.
use serde::{Deserialize, Serialize};

/// A controller changes the session mode without starting a turn.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Planning {
    pub enabled: bool,
    #[serde(default)]
    pub client: String,
}

/// The known document remains accessible after leaving planning mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanningState {
    pub enabled: bool,
    pub path: String,
    pub proposal: Option<PlanProposal>,
}

/// The saved revision explicitly presented by the native planning loop.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "serde_json::Value")]
pub struct PlanProposal {
    pub version: String,
}

/// Immutable evidence of the saved plan the user requested to implement.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "serde_json::Value")]
pub struct PlanImplementation {
    pub version: String,
    pub content: String,
    /// audited execution intent; false or omitted only for historical handoffs.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub goal: bool,
}

impl TryFrom<serde_json::Value> for PlanProposal {
    type Error = String;
    fn try_from(value: serde_json::Value) -> Result<Self, String> {
        let object = value
            .as_object()
            .filter(|o| o.len() == 1)
            .ok_or("proposal must be an object containing only version")?;
        Ok(Self {
            version: object
                .get("version")
                .and_then(serde_json::Value::as_str)
                .ok_or("proposal version must be a string")?
                .into(),
        })
    }
}

impl TryFrom<serde_json::Value> for PlanImplementation {
    type Error = String;
    fn try_from(value: serde_json::Value) -> Result<Self, String> {
        let object = value
            .as_object()
            .filter(|o| {
                o.keys()
                    .all(|key| matches!(key.as_str(), "version" | "content" | "goal"))
            })
            .ok_or(
                "implementation must be an object containing version, content, and optionally goal",
            )?;
        let goal = object.get("goal").map_or(Ok(false), |value| {
            value
                .as_bool()
                .ok_or("implementation goal must be a boolean")
        })?;
        Ok(Self {
            goal,
            version: object
                .get("version")
                .and_then(serde_json::Value::as_str)
                .ok_or("implementation version must be a string")?
                .into(),
            content: object
                .get("content")
                .and_then(serde_json::Value::as_str)
                .ok_or("implementation content must be a string")?
                .into(),
        })
    }
}

pub const MAX_PLAN_BYTES: usize = 256 * 1024;

pub const IMPLEMENT_PLAN_TEXT: &str = "Implement the saved plan.";
