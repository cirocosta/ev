//! The saved transcript uses structured evidence only. Never preview a tool
//! payload, an approval proposal or the raw text of a failure here.

use ev_protocol::{Item, ShellEnd, ToolCallItem, Transcript, Turn};
use std::collections::{HashMap, HashSet};

use super::{Outcome, Summary, append, one_line, output, row, verb};
use crate::show::{Shell, Tool};

pub(in crate::terminal) fn refusals(turn: &Turn) -> HashSet<&str> {
    let mut declined = HashSet::new();
    if !turn
        .items
        .iter()
        .any(|item| matches!(item, Item::Approval { decision: Some(d), .. } if !d.approved))
    {
        return declined;
    }
    // An approval has no parent ID. Decline to guess if a nested and a
    // direct call share an ID, even when only one of them failed.
    let mut calls = HashMap::new();
    for (index, item) in turn.items.iter().enumerate() {
        if let Item::Tool(tool) = item {
            calls
                .entry(tool.call.id.as_str())
                .and_modify(|v| *v = None)
                .or_insert(Some((index, tool)));
        }
    }
    for (index, item) in turn.items.iter().enumerate() {
        if let Item::Approval {
            approval,
            decision: Some(decision),
            decided: Some(when),
            ..
        } = item
            && super::proposal::reader_declined(approval, decision)
            && !approval.call_id.is_empty()
            && let Some(Some((start, tool))) = calls.get(approval.call_id.as_str())
            && *start < index
            && tool.call.name == approval.tool
            && let Some(result) = &tool.result
            && result.time >= *when
            && result.failed
            && !result.interrupted
            && !result.skipped
            && result.facts.is_none()
            && result.run.is_none()
        {
            declined.insert(approval.call_id.as_str());
        }
    }
    declined
}

pub(in crate::terminal) fn recorded_row<'a>(
    first: &'a ToolCallItem,
    remaining: &mut std::slice::Iter<'a, Item>,
    transcript: &Transcript,
    ended: bool,
    declined: bool,
    width: usize,
) -> String {
    let tool = through_polls(first, remaining, transcript);
    let call = Tool::new(tool, ended, transcript);
    let result = Outcome {
        failed: call.status == "failed",
        interrupted: call.status == "interrupted",
        skipped: call.status == "skipped",
        facts: tool.result.as_ref().and_then(|r| r.facts.as_deref()),
        run: tool.result.as_ref().and_then(|r| r.run.as_ref()),
        ..Default::default()
    };
    let action = first.call.arguments["action"].as_str().unwrap_or_default();
    let name = &first.call.name;
    let detail = if name == "shell" && matches!(action, "" | "run") {
        first.call.arguments["command"]
            .as_str()
            .and_then(command_label)
            .unwrap_or_else(|| "shell command".into())
    } else if matches!(call.status, "running" | "skipped" | "interrupted")
        && let Some(output::Source::Poll(id) | output::Source::Stop(id)) =
            output::Source::new(&first.call)
    {
        // This is the requested target. There may be no observation yet.
        id
    } else if let Some(child) = &first.child
        && let Some(delegation) = transcript.delegation_by_call(&first.call.id)
        && delegation.child == child.session
    {
        let mut detail = one_line(crate::terminal::replay::short_child(&child.session));
        append(&mut detail, &one_line(&child.machine));
        detail
    } else {
        String::new()
    };
    let mut summary = Summary::new(&result, detail);
    let mut runner = None;
    if call.status == "running" {
        summary.status = "running".into();
    } else if declined {
        summary.status = "declined".into();
        summary.attention = false;
    } else if name == "shell"
        && matches!(action, "" | "run" | "poll" | "stop")
        && !result.interrupted
        && !result.skipped
    {
        let shell = tool
            .result
            .as_ref()
            .and_then(|r| Shell::at(transcript, r.seq));
        if let Some(shell) = shell {
            summary.recorded_shell(&shell, action, transcript, &result);
            if matches!(action, "" | "run")
                && first.call.id == tool.call.id
                && result.facts.is_some_and(|f| f.tests.is_some())
            {
                runner = super::test_run::runner(&first.call);
            }
        } else if !result.failed {
            summary.attention = true;
            summary.status = "outcome unknown".into();
        }
    } else if let Some(exit) = call.exit_code {
        summary.status = format!("exit {exit}");
    }
    if let Some(facts) = result.facts {
        summary.work_facts(facts, &result, runner);
    }
    let mut text = row(verb(name, action), &summary, width);
    text.truncate(text.trim_end().len());
    text
}

// Only consume an adjacent poll if both the journal and the process index
// agree it is the next observation. Never search ahead across other items.
fn through_polls<'a>(
    first: &'a ToolCallItem,
    remaining: &mut std::slice::Iter<'a, Item>,
    transcript: &Transcript,
) -> &'a ToolCallItem {
    let ordinary = |tool: &ToolCallItem| {
        tool.result
            .as_ref()
            .filter(|r| !r.failed && !r.interrupted && !r.skipped)
            .map(|r| r.seq)
    };
    if !matches!(output::Source::new(&first.call), Some(output::Source::Run)) {
        return first;
    }
    let Some(shell) = ordinary(first).and_then(|seq| Shell::at(transcript, seq)) else {
        return first;
    };
    if shell.process.origin != shell.observation.at || !output::process_id(&shell.process.id) {
        return first;
    }
    let mut last = first;
    let mut previous = shell.observation;
    for next in shell.process.observations.iter().skip(1) {
        // Neither record prints a row in this view. The approval is often
        // recorded between the run and its first observation.
        while matches!(
            remaining.as_slice().first(),
            Some(Item::Approval { .. } | Item::Thinking { .. })
        ) {
            remaining.next();
        }
        let Some(Item::Tool(poll)) = remaining.as_slice().first() else {
            break;
        };
        if previous.running != Some(true)
            || previous.exit_code.is_some()
            || previous.truncated
            || last
                .result
                .as_ref()
                .and_then(|r| r.facts.as_ref())
                .is_some_and(|f| f.tests.is_some())
            || poll.call.name != "shell"
            || poll.call.arguments["action"] != "poll"
            || poll.human_shell != first.human_shell
            || (poll.message_seq == 0) != (first.message_seq == 0)
            || ordinary(poll) != Some(next.seq)
        {
            break;
        }
        remaining.next();
        previous = next;
        last = poll;
    }
    last
}

impl Summary {
    fn recorded_shell(
        &mut self,
        shell: &Shell<'_>,
        action: &str,
        transcript: &Transcript,
        result: &Outcome<'_>,
    ) {
        let observed = shell.observation;
        let measured = shell.exit();
        let mut exit = observed
            .exit_code
            .filter(|_| observed.running != Some(true));
        // A run may have exited without a final poll. A later explicit stop
        // or poll owns its own result, even if another message separates it.
        if exit.is_none()
            && observed.running == Some(true)
            && matches!(action, "" | "run")
            && let Some(end) = &measured
            && !shell.reported_later(transcript, end.code, true)
        {
            exit = Some(end.code);
        }
        let facts = result.facts.and_then(|f| f.shell.as_ref());
        if let Some(code) = exit {
            let matched = measured.filter(|e| e.code == code);
            let requested = matched.as_ref().is_some_and(|e| e.stop_requested);
            self.duration = matched
                .and_then(|e| i64::try_from(e.duration_ms).ok())
                .or_else(|| {
                    facts
                        .filter(|f| f.exit_code == Some(code) && f.duration_ms >= 0)
                        .map(|f| f.duration_ms)
                });
            if code != 0 || action == "stop" || requested {
                self.status = format!("exit {code}");
            }
            if requested {
                append(&mut self.status, "stop requested");
            } else if observed.output_warning && !result.failed && action != "stop" {
                self.output_warning();
            }
            self.attention |= code != 0 && !(code < 0 && (requested || action == "stop"));
        } else if !result.failed {
            let status = match shell.lifetime.and_then(|l| l.end.as_ref()) {
                Some(ShellEnd::TrackingLost { .. }) => "outcome unknown",
                _ if observed.running != Some(true) => "outcome unknown",
                Some(ShellEnd::Exited { .. }) => "yielded",
                None if shell.lifetime.is_some() => "running",
                None => "running when observed",
            };
            self.attention |= status == "outcome unknown";
            self.status = status.into();
        }
        if observed.truncated {
            append(&mut self.status, "output truncated");
            self.attention = true;
        }
        if output::process_id(&shell.process.id) {
            append(&mut self.status, &shell.process.id);
        }
    }
}

// Recognize a small set of literal actions, never arbitrary arguments or
// the first clause of a script. The ellipsis means there were more words.
fn command_label(command: &str) -> Option<String> {
    if command.len() > 8192
        || !command
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b" -_./=,'@:%+".contains(&b))
        || !command.matches('\'').count().is_multiple_of(2)
    {
        return None;
    }
    let mut words = command.split_ascii_whitespace();
    let fields = [
        words.next()?,
        words.next().unwrap_or(""),
        words.next().unwrap_or(""),
    ];
    let count = match fields {
        [
            "gh",
            "pr" | "issue",
            "create" | "edit" | "view" | "list" | "checks" | "merge" | "comment",
        ]
        | ["gh", "search", "issues" | "prs" | "code"]
        | ["uv", "run", "pytest"]
        | ["python" | "python3", "-m", "pytest"] => 3,
        ["gh", "pr" | "issue" | "search" | "api", _]
        | [
            "git",
            "status" | "diff" | "log" | "show" | "add" | "commit" | "push" | "fetch",
            _,
        ]
        | [
            "cargo" | "go",
            "test" | "build" | "check" | "fmt" | "clippy" | "run",
            _,
        ] => 2,
        [
            "git" | "cargo" | "go" | "gh" | "rg" | "rustfmt" | "make" | "ls" | "pwd" | "cat"
            | "pytest" | "py.test" | "vitest" | "jest",
            _,
            _,
        ] => 1,
        _ => return None,
    };
    let mut label = fields[..count].join(" ");
    if fields.get(count).is_some_and(|word| !word.is_empty()) || words.next().is_some() {
        label.push_str(" …");
    }
    Some(label)
}
