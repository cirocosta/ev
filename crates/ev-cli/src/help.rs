//! Offline help for an invocation the command parser recognized as a help request.
use std::io::{self, Write as _};

use crate::{Result, USAGE};

const OVERVIEW: &str = include_str!("help-overview.txt");

pub(super) fn print(args: &[String]) -> Result<()> {
    let mut out = io::stdout().lock();
    if let [help, topic] = args
        && help == "help"
    {
        match topic.as_str() {
            "--all" => return Ok(out.write_all(USAGE.as_bytes())?),
            "flags" => {
                for line in USAGE.lines().skip_while(|line| *line != "Session flags:") {
                    writeln!(out, "{line}")?;
                }
                return Ok(());
            }
            _ => {}
        }
    }
    let first = args.first().map(String::as_str);
    let topic = match first {
        Some("help" | "--help" | "-h") => args.get(1).map(String::as_str),
        Some("version") => None,
        _ => first,
    };
    let lines: Vec<_> = USAGE
        .lines()
        .filter(|line| {
            line.strip_prefix("  ev ")
                .and_then(|usage| usage.split_ascii_whitespace().next())
                .is_some_and(|name| Some(name) == topic && !name.starts_with('['))
        })
        .collect();
    if lines.is_empty() {
        out.write_all(OVERVIEW.as_bytes())?;
        return Ok(());
    }
    writeln!(out, "Usage:")?;
    for line in lines {
        if let Some((syntax, note)) = line.trim_start().split_once("  ") {
            writeln!(out, "  {syntax}\n    {note}")?;
        } else {
            writeln!(out, "{line}")?;
        }
    }
    if matches!(topic, Some("ask" | "assistant" | "decide" | "resume")) {
        writeln!(out, "\nSee ev help flags for session flags.")?;
    }
    let examples = match topic {
        Some("wait") => "  ev wait --timeout 60 --json last",
        Some("interrupt") => "  ev interrupt last",
        Some("steer") => {
            "  ev steer last \"also check the tests\"\n  ev steer --remote xps ID \"include the build log\""
        }
        Some("show") => {
            "  ev show --answer last\n  ev show --transcript --last 3 --json last\n  ev show --input-status INPUT SESSION"
        }
        Some("ask") => {
            "  ev ask --json \"explain this repository\"\n  ev ask --id last \"summarize the changes\"\n  git diff --stat | ev ask --stdin \"summarize this diff\"\n  ev ask --plan -- \"add a --dry-run flag\""
        }
        Some("sessions") => {
            "  ev sessions --last 5\n  ev sessions --status running\n  ev sessions --json last\n  ev sessions --search \"release notes\""
        }
        Some("resume") => "  ev resume last",
        Some("assistant") => {
            "  ev assistant\n  ev assistant --remote xps \"what is using the disk?\"\n  ev show --answer assistant\n  ev sessions --json assistant"
        }
        Some("assistants") => "  ev assistants --json\n  ev show --answer SESSION_ID",
        Some("schedules") => {
            "  ev schedules list --kind timer\n  ev schedules target SESSION_ID\n  ev schedules show SCHEDULE_ID"
        }
        Some("top") => "  ev top --once",
        Some("volumes") => {
            "  ev volumes\n  ev volumes show HANDLE\n  ev volumes export HANDLE > work.tar"
        }
        Some("lisp") => {
            "  ev lisp run -e '(map x [1 2 3] (* x x))'\n  ev lisp tools read_file\n  ev lisp check -f program.lisp\n  ev lisp debug -e '(+ 20 22)' -ex continue -ex reverse-step"
        }
        _ => return Ok(()),
    };
    writeln!(out, "\nExamples:\n{examples}")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_documented_command_can_be_asked_about() {
        let named = USAGE
            .lines()
            .filter_map(|line| line.strip_prefix("  ev ")?.split_ascii_whitespace().next())
            .filter(|name| !name.starts_with(['[', '-']));
        for name in named {
            // else `ev help NAME WORD` becomes a prompt, and a paid turn.
            assert!(crate::app::COMMANDS.contains(&name), "{name}");
        }
    }
}
