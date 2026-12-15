//! Prefer recorded outcomes to runner banners in direct shell previews.
use super::{Call, Outcome, Summary, append, feed, narrow_status, one_line, output, row};
use ev_protocol::{TestCase, TestTotals, ToolCall};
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
        // pytest accepts -s in short option groups such as -xvs.
        if runner == "pytest"
            && flag.starts_with('-')
            && !flag.starts_with("--")
            && flag.contains('s')
        {
            return None;
        }
        if matches!(
            flag,
            "--nocapture"
                | "--no-capture"
                | "--show-output"
                | "--show-capture"
                | "--capture"
                | "-bench"
                | "--bench"
                | "-test.bench"
                | "--test.bench"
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

pub(super) fn consistent(totals: TestTotals) -> bool {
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
    let exit = shell.exit_code?;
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
        || value["exit_code"].as_i64()? != exit
        || exit < 0
        || (exit == 0) != (totals.failed == 0)
    {
        return None;
    }
    let mut summary = Summary::new(result, call.detail());
    summary.duration = (shell.duration_ms >= 0).then_some(shell.duration_ms);
    let mut failure = None;
    if totals.failed == 0 {
        summary.status = format!("{} passed", totals.passed);
    } else {
        let case = result.failed_case()?;
        if case.message.is_empty() && case.location.is_empty() {
            return None;
        }
        failure = Some(failure_excerpt(
            case,
            &summary.reason,
            width.saturating_sub(5),
        ));
        summary.reason.clear();
        summary.attention = true;
        summary.status = format!(
            "exit {exit} | {} failed, {} passed",
            totals.failed, totals.passed
        );
    }
    if totals.skipped > 0 {
        let _ = write!(summary.status, ", {} skipped", totals.skipped);
    }
    append(&mut summary.status, &format!("/output {id}"));
    let mut text = heading(summary, width);
    if let Some(excerpt) = failure.filter(|s| !s.is_empty()) {
        text.push('\n');
        text.push_str(&feed::output(&excerpt, false));
    }
    Some(text)
}

// Keep the command at the top even when its outcome needs a separate line.
fn heading(mut summary: Summary, width: usize) -> String {
    let fixed = feed::cells("· run   []") + feed::cells(&summary.detail);
    if fixed + summary.status.len() < width {
        return row("run", &summary, width);
    }
    let status = std::mem::take(&mut summary.status);
    let mut details = status.as_str();
    if summary.attention
        && let Some((exit, counts)) = status.split_once(" | ")
        && fixed + exit.len() < width
    {
        summary.status.push_str(exit);
        details = counts;
    }
    let mut text = row("run", &summary, width);
    let room = width.saturating_sub(3);
    for line in narrow_status("", details, room).trim_start().lines() {
        for r in feed::wrap(line, room) {
            let _ = write!(text, "\n  {}", &line[r]);
        }
    }
    text
}

fn failure_excerpt(case: &TestCase, name: &str, width: usize) -> String {
    let location = one_line(&case.location);
    let mut heading = name.to_owned();
    if !location.is_empty() {
        heading.push_str(if feed::cells(name) + 2 + feed::cells(&location) <= width {
            "  "
        } else {
            "\n"
        });
        heading.push_str(&location);
    }
    let mut text = excerpt(&heading, width, 2);
    // Go's first failure line often includes the separately recorded location.
    let message = case
        .message
        .strip_prefix(&case.location)
        .filter(|_| !case.location.is_empty())
        .and_then(|s| s.strip_prefix(':'))
        .map_or(case.message.as_str(), str::trim_start);
    if !message.is_empty() {
        text.push('\n');
        text.push_str(&excerpt(message, width, 3));
    }
    text
}

// Leave space for each side of an assertion even if its first line wraps.
fn excerpt(text: &str, width: usize, lines: usize) -> String {
    let preview = feed::bounded_preview(text, width.saturating_mul(2), lines, 4096, "…");
    let mut rows = Vec::new();
    for line in preview.lines() {
        for range in feed::wrap_line(line, width, feed::Wrap::Log) {
            rows.push(&line[range]);
        }
    }
    rows.join("\n")
}
