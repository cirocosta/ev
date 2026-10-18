//! `ev-view dump FILE`: prints a session log as plain text, to check the
//! transcript without a window.

use std::fmt::Write as _;
use std::io::{BufRead, BufReader};

use ev_protocol::{Entry, Event, Item, Note, Transcript, Turn};

pub fn run(path: &str) -> Result<(), String> {
    let file = std::fs::File::open(path).map_err(|err| format!("open {path}: {err}"))?;
    let mut transcript = Transcript::default();
    for (index, line) in BufReader::new(file).lines().enumerate() {
        let line = line.map_err(|err| format!("read {path}: {err}"))?;
        let event: Event =
            serde_json::from_str(&line).map_err(|err| format!("{path}:{}: {err}", index + 1))?;
        transcript.push(&event);
    }
    print!("{}", render(&transcript));
    Ok(())
}

pub fn render(t: &Transcript) -> String {
    let mut out = String::new();
    let s = &t.state;
    let _ = writeln!(out, "{}  {}", s.session.id, s.title);
    let _ = writeln!(
        out,
        "{} · {} {} · {} in / {} out{}\n",
        s.session.cwd,
        s.session.settings.model,
        s.session.settings.effort,
        s.usage.input_tokens,
        s.usage.output_tokens,
        if s.closed { " · closed" } else { "" },
    );
    let mut number = 0;
    for entry in &t.entries {
        match entry {
            Entry::Turn(turn) => {
                number += 1;
                render_turn(&mut out, number, turn);
            }
            Entry::Note(note) => {
                let _ = writeln!(out, "{}\n", note_line(note));
            }
        }
    }
    out
}

fn render_turn(out: &mut String, number: usize, turn: &Turn) {
    let status = turn
        .end
        .as_ref()
        .map_or("running", |(_, end)| end.status.as_str());
    let _ = writeln!(
        out,
        "-- turn {number} · {} · {status} · {}s",
        turn.start.format("%H:%M:%S"),
        turn.duration(chrono::Utc::now().fixed_offset())
            .num_seconds(),
    );
    for item in &turn.items {
        match item {
            Item::User { text, .. } => {
                let _ = writeln!(out, "you: {}", one_line(text));
            }
            Item::Assistant {
                text, interrupted, ..
            } => {
                let mark = if *interrupted { " (interrupted)" } else { "" };
                let _ = writeln!(out, "ev{mark}: {}", one_line(text));
            }
            Item::Tool(tool) => {
                let result = tool.result.as_ref().map_or("no result".to_string(), |r| {
                    let mark = if r.failed { "failed: " } else { "" };
                    format!("{mark}{}", one_line(&r.text))
                });
                let _ = writeln!(out, "  {} {}", tool.call.name, tool.call.arguments);
                let _ = writeln!(out, "    = {result}");
                if let Some(child) = &tool.child {
                    let _ = writeln!(out, "    child {} on {}", child.session, child.machine);
                }
            }
            Item::Approval {
                approval, decision, ..
            } => {
                let answer = match decision {
                    Some(d) if d.approved => "approved",
                    Some(_) => "denied",
                    None => "waiting",
                };
                let _ = writeln!(out, "  approval {}: {answer}", approval.tool);
            }
            Item::Note(note) => {
                let _ = writeln!(out, "  {}", note_line(note));
            }
        }
    }
    if let Some((_, end)) = &turn.end
        && !end.error.is_empty()
    {
        let _ = writeln!(out, "  error: {}", end.error);
    }
    out.push('\n');
}

fn note_line(note: &Note) -> String {
    match note {
        Note::Discard { text, reason, .. } => format!("discarded {:?}: {reason}", one_line(text)),
        Note::Compact { .. } => "earlier messages compacted".to_string(),
        Note::Close { .. } => "session closed".to_string(),
        Note::Error(err) => format!("unreadable {err}"),
    }
}

fn one_line(text: &str) -> String {
    const LIMIT: usize = 160;
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() <= LIMIT {
        return line;
    }
    let cut: String = line.chars().take(LIMIT).collect();
    format!("{cut}...")
}
