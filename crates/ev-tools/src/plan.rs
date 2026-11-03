//! The `plan` tool: a task plan the session records as a fact.
use crate::{Result, ToolError, ToolResult};
use ev_protocol::Facts;
use serde::Deserialize;
use std::fmt::Write as _;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PlanArgs {
    title: String,
    #[serde(default)]
    goal: String,
    steps: Vec<PlanStep>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlanStep {
    text: String,
    status: String,
}
pub(crate) fn plan(mut a: PlanArgs) -> Result<ToolResult> {
    a.title = a.title.trim().into();
    a.goal = a.goal.trim().into();
    if a.title.is_empty() || a.steps.is_empty() || a.steps.len() > 30 {
        return Err(ToolError("plan needs a title and 1 to 30 steps".into()));
    }
    if a.title.chars().count() > 500 || a.goal.chars().count() > 500 {
        return Err(ToolError(
            "title and goal have at most 500 characters".into(),
        ));
    }
    let mut running = 0;
    let mut steps = Vec::new();
    for step in a.steps {
        let text = step.text.trim();
        if text.is_empty() || text.chars().count() > 500 {
            return Err(ToolError("each plan step needs 1 to 500 characters".into()));
        }
        match step.status.as_str() {
            "pending" | "done" => {}
            "in_progress" => running += 1,
            _ => {
                return Err(ToolError(
                    "step status must be pending, in_progress, or done".into(),
                ));
            }
        }
        steps.push(ev_protocol::Step {
            text: text.into(),
            status: step.status,
        });
    }
    if running > 1 {
        return Err(ToolError("at most one step can be in_progress".into()));
    }
    let plan = ev_protocol::Plan {
        title: a.title,
        goal: a.goal,
        steps,
    };
    let mut text = format!(
        "Plan recorded: {} of {} done.",
        plan.done(),
        plan.steps.len()
    );
    if let Some(step) = plan.current() {
        let _ = write!(text, " Current step: {}", step.text);
    }
    Ok(ToolResult {
        text,
        facts: Some(Facts {
            plan: Some(plan),
            ..Facts::default()
        }),
        ..ToolResult::default()
    })
}
