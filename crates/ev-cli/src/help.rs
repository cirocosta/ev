//! Offline help for an invocation the command parser recognized as a help request.
use std::io::{self, Write as _};

use crate::{Result, USAGE};

const OVERVIEW: &str = "\
ev: a coding agent whose sessions live on a server

Usage:
  ev [flags] [PROMPT]                Start an interactive session
  ev ask \"Explain this repository\"   Print one answer
  ev show --answer last              Read the latest answer
  ev resume last                     Return to the latest session

Commands:
  Sessions   ask  decide  questions  resume  sessions  show  close
  Clients    open  desk  dictate  pair
  Machines   machines  compute  top  pod  vm  volumes
  Server     serve  restart  stop  remote  mcp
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
    let desk_subcommand = match args {
        [command, subcommand, flag] if command == "desk" && super::args::help_flag(flag) => {
            Some(subcommand.as_str())
        }
        _ => None,
    };
    let lines: Vec<_> = USAGE
        .lines()
        .filter(|line| {
            let Some(usage) = line.strip_prefix("  ev ") else {
                return false;
            };
            let syntax = usage.split_once("  ").map_or(usage, |(syntax, _)| syntax);
            let mut words = syntax.split_ascii_whitespace();
            words
                .next()
                .is_some_and(|name| Some(name) == topic && !name.starts_with('['))
                && desk_subcommand.is_none_or(|subcommand| words.any(|word| word == subcommand))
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
    if matches!(topic, Some("ask" | "decide" | "resume")) {
        writeln!(out, "\nSee ev help flags for session flags.")?;
    }
    let examples = match topic {
        Some("show") => "  ev show --answer last\n  ev show --transcript --last 3 --json last",
        Some("ask") => {
            "  ev ask --json \"explain this repository\"\n  ev ask --id last \"summarize the changes\"\n  git diff --stat | ev ask --stdin \"summarize this diff\"\n  ev ask --plan -- \"add a --dry-run flag\""
        }
        Some("sessions") => {
            "  ev sessions --last 5\n  ev sessions --status running\n  ev sessions --search \"release notes\""
        }
        Some("resume") => "  ev resume last",
        Some("top") => "  ev top --once",
        _ => return Ok(()),
    };
    writeln!(out, "\nExamples:\n{examples}")?;
    Ok(())
}
