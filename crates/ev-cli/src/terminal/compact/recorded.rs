//! The saved transcript uses structured evidence only. Never preview a tool
//! payload, an approval proposal or the raw text of a failure here.

use ev_protocol::{ToolCallItem, Transcript};

use super::{Outcome, Summary, row, verb};
use crate::show::Tool;

pub(in crate::terminal) fn recorded_row(
    tool: &ToolCallItem,
    transcript: &Transcript,
    ended: bool,
    width: usize,
) -> String {
    let call = Tool::new(tool, ended, transcript);
    let result = Outcome {
        failed: call.status == "failed",
        interrupted: call.status == "interrupted",
        skipped: call.status == "skipped",
        facts: tool.result.as_ref().and_then(|r| r.facts.as_deref()),
        run: tool.result.as_ref().and_then(|r| r.run.as_ref()),
        ..Default::default()
    };
    let mut summary = Summary::new(&result, String::new());
    if call.status == "running" {
        summary.status = "running".into();
    } else if let Some(exit) = call.exit_code {
        summary.status = format!("exit {exit}");
    }
    if let Some(facts) = result.facts {
        summary.work_facts(facts, &result);
    }
    let action = tool.call.arguments["action"].as_str().unwrap_or_default();
    let mut text = row(verb(&tool.call.name, action), &summary, width);
    text.truncate(text.trim_end().len());
    text
}
