//! Offline help for an invocation the command parser recognized as a help request.
use std::io::{self, Write as _};

use crate::{Result, USAGE};

const OVERVIEW: &str = "\
ev: a coding agent whose sessions live on a server

Usage:
  ev [flags] [PROMPT]                Start an interactive session
  Without a terminal, use ev ask, a quoted prompt, or ev -- ...
  ev ask \"Explain this repository\"   Print one answer
  ev ask --detach --json \"Review this change\"  Start work in the background
  ev sessions --json last            Inspect the latest session
  ev show --answer last              Read the latest answer
  ev resume last                     Return to the latest session
  ev assistant                       Talk to this machine's assistant

Commands:
  Turns      ask  steer  wait  interrupt  decide
  Sessions   assistant  questions  resume  sessions  show  close
  Clients    open  view  dictate  pair
  Machines   machines  top  volumes
  Server     serve  restart  stop  remote  mcp  schedules
  General    help  version

  ev help COMMAND    Usage for one command
  ev help flags      Session flags and workspace inputs
  ev help --all      Full command and flag reference
";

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
        Some("steer") => "  ev steer last \"also check the tests\"",
        Some("show") => "  ev show --answer last\n  ev show --transcript --last 3 --json last",
        Some("ask") => {
            "  ev ask --json \"explain this repository\"\n  ev ask --id last \"summarize the changes\"\n  git diff --stat | ev ask --stdin \"summarize this diff\"\n  ev ask --plan -- \"add a --dry-run flag\""
        }
        Some("sessions") => {
            "  ev sessions --last 5\n  ev sessions --status running\n  ev sessions --json last\n  ev sessions --search \"release notes\""
        }
        Some("resume") => "  ev resume last",
        Some("assistant") => {
            "  ev assistant\n  ev assistant --remote xps \"what is using the disk?\"\n  ev show --answer assistant"
        }
        Some("top") => "  ev top --once",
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
