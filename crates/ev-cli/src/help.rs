//! Offline help for an invocation the command parser recognized as a help request.
use std::io::{self, Write as _};

use crate::{Result, USAGE};

pub(super) fn print(args: &[String]) -> Result<()> {
    let mut out = io::stdout().lock();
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
        out.write_all(USAGE.as_bytes())?;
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
        writeln!(out, "\nSee ev --help for session flags.")?;
    }
    let examples = match topic {
        Some("show") => "  ev show --answer last\n  ev show --transcript --json last",
        Some("ask") => {
            "  ev ask --json \"explain this repository\"\n  ev ask --id last \"summarize the changes\"\n  git diff --stat | ev ask --stdin \"summarize this diff\""
        }
        Some("sessions") => "  ev sessions --status running",
        Some("resume") => "  ev resume last",
        Some("top") => "  ev top --once",
        _ => return Ok(()),
    };
    writeln!(out, "\nExamples:\n{examples}")?;
    Ok(())
}
