//! Prefer recorded outcomes to runner banners in direct shell previews.
use super::{Call, Outcome, Summary, append, output, row};
use ev_protocol::{TestTotals, ToolCall};
use std::fmt::Write as _;

// The server recognizes runners even inside pipelines and command lists.
// Only replace a preview when the runner is the entire command. Inspect
// the original before whitespace folding or clipping the command hint.
pub(super) fn runner(call: &ToolCall) -> Option<&'static str> {
    if call.name != "shell" {
        return None;
    }
    let command = call.arguments["command"].as_str()?;
    if command.len() > 8192
        || !command
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" -_./=,@:%+".contains(&b))
    {
        return None;
    }
    let mut words = command.split_ascii_whitespace();
    let runner = match words.next()? {
        "cargo" if words.next()? == "test" => "cargo",
        "go" if words.next()? == "test" => "go",
        "pytest" | "py.test" => "pytest",
        "python" | "python3" if words.next()? == "-m" && words.next()? == "pytest" => "pytest",
        "uv" if words.next()? == "run" && words.next()? == "pytest" => "pytest",
        "jest" => "jest",
        "vitest" => "vitest",
        _ => return None,
    };
    for word in words {
        let flag = word.split_once('=').map_or(word, |(flag, _)| flag);
        if matches!(
            flag,
            "--nocapture"
                | "--no-capture"
                | "--show-output"
                | "--capture"
                | "-s"
                | "--list"
                | "--collect-only"
                | "--format"
                | "--message-format"
                | "--json"
                | "-json"
                | "--reporter"
                | "--help"
        ) {
            return None;
        }
    }
    Some(runner)
}

fn consistent(totals: TestTotals) -> bool {
    totals.tests > 0
        && totals
            .passed
            .checked_add(totals.failed)
            .and_then(|n| n.checked_add(totals.skipped))
            == Some(totals.tests)
}

pub(super) fn render(call: &Call, result: &Outcome<'_>, width: usize) -> Option<String> {
    let id = result.lookup?;
    let runner = call.test_runner?;
    if !matches!(call.shell, Some(output::Source::Run))
        || !call.unique
        || call.declined
        || result.failed
        || result.skipped
        || result.interrupted
    {
        return None;
    }
    let facts = result.facts?;
    let tests = facts.tests.as_ref()?;
    let totals = tests.totals;
    let shell = facts.shell.as_ref()?;
    let value = result.shell_value()?;
    if tests.runner != runner
        || !consistent(totals)
        || shell.background
        || shell.truncated
        || shell.id != id
        || value["id"] != id
        || value["running"] != false
        || value["truncated"] == true
        || !value["warning"].is_null()
        || !value["error"].is_null()
        || value["output"].as_str()?.len() as u64 != shell.output_bytes
        || shell.output_bytes == 0
        || shell.exit_code? != 0
        || value["exit_code"] != 0
        || totals.failed != 0
    {
        return None;
    }
    let mut summary = Summary::new(result, call.detail());
    summary.duration = (shell.duration_ms >= 0).then_some(shell.duration_ms);
    summary.status = format!("{} passed", totals.passed);
    if totals.skipped > 0 {
        let _ = write!(summary.status, ", {} skipped", totals.skipped);
    }
    append(&mut summary.status, &format!("/output {id}"));
    Some(row("run", &summary, width))
}
