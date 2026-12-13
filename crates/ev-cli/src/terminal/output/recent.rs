//! Local lookup by the process ID printed in a tool row.
use super::{Status, Tail, command_preview};
use crate::terminal::compact::{Outcome, Tools};
use ev_protocol::{ShellEnd, ShellLifetime, State, ToolCall};
use std::collections::VecDeque;

// Each tail is capped at 64 KiB, so the whole index holds at most 512 KiB.
const LIMIT: usize = 8;

pub(in crate::terminal) fn process_id(id: &str) -> bool {
    id.strip_prefix("sh").is_some_and(|n| {
        n.len() <= 20 && n.bytes().all(|b| b.is_ascii_digit()) && n.parse::<u64>().is_ok()
    })
}

pub(in crate::terminal) enum Source {
    Run,
    Poll(String),
    Stop(String),
}

impl Source {
    pub(in crate::terminal) fn new(call: &ToolCall) -> Option<Self> {
        if call.name != "shell" {
            return None;
        }
        let args = &call.arguments;
        let target = || {
            args["id"]
                .as_str()
                .filter(|id| process_id(id))
                .map(str::to_owned)
        };
        match args
            .get("action")
            .map_or(Some("run"), serde_json::Value::as_str)?
        {
            "" | "run" if !args["command"].as_str()?.is_empty() => Some(Self::Run),
            "poll" => target().map(Self::Poll),
            "stop" => target().map(Self::Stop),
            _ => None,
        }
    }
}

struct Entry {
    id: String,
    tail: Tail,
    status: Status,
}

#[derive(Default)]
pub(in crate::terminal) struct Recent(VecDeque<Entry>);

impl Recent {
    // offer only ids retained here. a new poll can change this list while
    // someone is typing, so never fill in a process id on their behalf.
    pub(in crate::terminal) fn hint(&self, draft: &str, columns: usize) -> Option<String> {
        let budget = columns.saturating_sub(3);
        let fit = |choices: &[&str]| {
            Some(
                choices
                    .iter()
                    .copied()
                    .find(|line| super::feed::cells(line) <= budget)
                    .unwrap_or_default()
                    .to_owned(),
            )
        };
        if draft == "/output" {
            return fit(&[
                "Enter last direct output  ·  Space recent IDs",
                "Enter direct  ·  Space IDs",
                "Space recent IDs",
                "Space IDs",
            ]);
        }
        let mut args = draft
            .strip_prefix("/output")?
            .strip_prefix(char::is_whitespace)?
            .split_whitespace();
        let prefix = args.next().unwrap_or("");
        if args.next().is_some() || !matches!(prefix, "" | "s" | "sh") && !process_id(prefix) {
            return fit(&["/output [shID]", "/output"]);
        }
        if self.0.iter().any(|e| e.id == prefix) {
            return fit(&[
                &format!("Enter show {prefix}  ·  Ctrl-C clear"),
                &format!("Enter show {prefix}"),
                "Enter show",
                "Enter",
            ]);
        }
        let mut ids = self
            .0
            .iter()
            .rev()
            .filter(|e| e.id.starts_with(prefix))
            .peekable();
        let Some(first) = ids.peek() else {
            return if process_id(prefix) {
                fit(&[
                    &format!("No recent output for {prefix}"),
                    "No recent output",
                    "No output",
                ])
            } else {
                fit(&["No recent process IDs", "No IDs"])
            };
        };
        if first.id.len() + "Recent  ".len() > budget {
            return fit(&[&first.id, "/output shID", "/output"]);
        }
        let mut hint = String::from("Recent");
        for entry in ids {
            if hint.len() + 2 + entry.id.len() > budget {
                break;
            }
            hint.push_str("  ");
            hint.push_str(&entry.id);
        }
        Some(hint)
    }

    pub(in crate::terminal) fn record<'a>(
        &mut self,
        tools: &Tools,
        parent: &str,
        result: &Outcome<'a>,
        state: &State,
    ) -> Option<&'a str> {
        if result.skipped || result.interrupted {
            return None;
        }
        let facts = result.facts.and_then(|f| f.shell.as_ref())?;
        let source = tools.shell_source(parent, result.id)?;
        let value = result.shell_value()?;
        let (id, body) = super::feed::shell_body(value)?;
        let exit = value["exit_code"].as_i64();
        if !process_id(id)
            || id != facts.id
            || (!value["exit_code"].is_null() && exit.is_none())
            || exit.zip(facts.exit_code).is_some_and(|(a, b)| a != b)
        {
            return None;
        }
        let exit = exit.or(facts.exit_code);
        let status = match (value["running"] == true, exit) {
            (true, None) if !result.failed => Status::Running,
            (false, Some(code)) if matches!(source, Source::Stop(_)) && !result.failed => {
                Status::StopRequested(Some(code))
            }
            (false, Some(code)) => Status::Exited(code),
            _ => return None,
        };
        let index = self.0.iter().position(|entry| entry.id == id);
        match source {
            Source::Run => {
                if index.is_some()
                    || state
                        .shell_processes
                        .get(id)
                        .is_some_and(|p| p.call_id != result.id)
                {
                    return None;
                }
            }
            Source::Poll(target) | Source::Stop(target) if id != target => return None,
            _ => {}
        }
        let mut entry = index
            .and_then(|i| self.0.remove(i))
            .unwrap_or_else(|| Entry {
                id: id.to_owned(),
                tail: Tail {
                    missing_start: !matches!(source, Source::Run),
                    ..Tail::default()
                },
                status,
            });
        if self.0.len() == LIMIT {
            self.0.pop_front();
        }
        if matches!(entry.status, Status::Running) {
            entry.status = status;
        }
        entry.tail.owner_cut |= facts.truncated || value["truncated"] == true;
        entry.tail.append(body);
        self.0.push_back(entry);
        Some(&facts.id)
    }

    pub(super) fn display(&mut self, id: &str, state: &State, live: bool) -> String {
        let Some(entry) = self.0.iter_mut().find(|entry| entry.id == id) else {
            let scope = if live {
                "this session"
            } else {
                "the history received so far"
            };
            let mut text = format!("No recent output for {id} in {scope}.");
            if !self.0.is_empty() {
                let ids = self
                    .0
                    .iter()
                    .rev()
                    .map(|e| e.id.as_str())
                    .collect::<Vec<_>>();
                text.push_str("\nAvailable IDs: ");
                text.push_str(&ids.join(", "));
            }
            return text;
        };
        let process = state.shell_processes.get(id);
        let command = process
            .map(|p| command_preview(&p.command))
            .unwrap_or_default();
        let status = process.and_then(final_status).unwrap_or(entry.status);
        let mut title = format!("Shell output {id}");
        if matches!(entry.status, Status::Running)
            && matches!(status, Status::Exited(_) | Status::StopRequested(Some(_)))
        {
            title.push_str(" (last observation before exit)");
        }
        entry.tail.display(&title, status, &command, live)
    }
}

// A process can exit after yielding, before another poll reaches the journal.
fn final_status(process: &ShellLifetime) -> Option<Status> {
    match process.end.as_ref()? {
        ShellEnd::TrackingLost { .. } => Some(Status::TrackingLost),
        ShellEnd::Exited {
            exit_code, time, ..
        } => {
            if process.stop_requests.iter().any(|stop| stop.time <= *time) {
                Some(Status::StopRequested(Some(*exit_code)))
            } else {
                Some(Status::Exited(*exit_code))
            }
        }
    }
}

#[cfg(test)]
mod tests;
