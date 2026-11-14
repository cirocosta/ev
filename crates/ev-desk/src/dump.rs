//! The `dump` command: print a journal as text, no window.
//!
//! A journal is a file of session events, one JSON event per line, or a
//! live session read from its server. Either way the events go through
//! `ev_live::Folder`, the same fold the viewer uses, and the rows it
//! derives are printed. A bad line stops the dump with `FILE:LINE: why`.
//!
//! The rendering is [`render`], one line per row, kept behind this one
//! function so that the row model's own dump can replace it:
//!
//! ```text
//! 0123456789ab  Fix the parser
//! /work/ev · 2 turns · 14 events · closed
//!
//! -- turn 1
//! you: fix the failing test
//! ev: done
//!   tool shell [done]: cargo test
//! -- turn 1 ended: completed
//! ```
//!
//! Without `--full` a row's text is one line of at most 200 characters.
//! With `--full` visible multiline text is kept (continuation lines are
//! indented) and tool output is shown. Reasoning is never printed. Other
//! private context (replay, recalled facts) is not part of a row at all.

use std::fmt::Write as _;
use std::io::{BufRead, BufReader};
use std::ops::ControlFlow;
use std::path::Path;
use std::time::Duration;

use ev_client::Signal as ClientSignal;
use ev_live::source::Signal;
use ev_live::{Folder, RowBody, SessionSnap, ToolState};
use ev_protocol::{Event, TYPE_LIVE};

use crate::sessions::{self, Directory};

/// How long `--live` waits for a replay to end.
pub const LIVE_WITHIN: Duration = Duration::from_secs(120);

/// The longest a row's text gets without `--full`.
const SHORT: usize = 200;

/// Events folded per `apply`: the fold derives once per batch.
const BATCH: usize = 1000;

/// Folds a journal file and renders it.
pub fn file(path: &Path, full: bool) -> Result<String, String> {
    let name = path.display();
    let input = std::fs::File::open(path).map_err(|error| format!("open {name}: {error}"))?;
    let mut folder = Folder::new("".into());
    let mut batch = Vec::with_capacity(BATCH);
    for (index, line) in BufReader::new(input).lines().enumerate() {
        let line = line.map_err(|error| format!("read {name}: {error}"))?;
        if line.trim().is_empty() {
            continue;
        }
        let event: Event = serde_json::from_str(&line)
            .map_err(|error| format!("{name}:{}: {error}", index + 1))?;
        batch.push(Signal::Event(Box::new(event)));
        if batch.len() == BATCH {
            folder.apply(std::mem::take(&mut batch));
        }
    }
    folder.apply(batch);
    Ok(render(&mut folder, full))
}

/// Reads the session whose id starts with `prefix` from its server, up to
/// the live frame, and renders it.
pub fn live(directory: &dyn Directory, prefix: &str, full: bool) -> Result<String, String> {
    let machines = directory.machines()?;
    let (machine, id) = sessions::find(&machines, prefix)?;
    let mut folder = Folder::new(id.as_str().into());
    let (mut reached, mut lost) = (false, None);
    machine
        .follow(&id, LIVE_WITHIN, &mut |signal| {
            let is_live = matches!(&signal, ClientSignal::Event(e) if e.kind == TYPE_LIVE);
            if let ClientSignal::Lost(why) = &signal {
                lost = Some(why.clone());
                return ControlFlow::Break(());
            }
            folder.apply([Signal::from(signal)]);
            if is_live {
                reached = true;
                return ControlFlow::Break(());
            }
            ControlFlow::Continue(())
        })
        .map_err(|error| format!("{}: {error}", machine.name()))?;
    // a partial replay is not the session as the server has it.
    if let Some(why) = lost {
        return Err(format!("{}: connection lost: {why}", machine.name()));
    }
    if !reached {
        return Err(format!(
            "{}: the replay did not end within {} s",
            machine.name(),
            LIVE_WITHIN.as_secs()
        ));
    }
    Ok(render(&mut folder, full))
}

/// Renders what the folder has folded: a header, then one line per row.
pub fn render(folder: &mut Folder, full: bool) -> String {
    let snap = folder.snapshot(Duration::ZERO);
    let session = folder.transcript().state.session.id.clone();
    render_snapshot(&session, &snap, full)
}

fn render_snapshot(session: &str, snap: &SessionSnap, full: bool) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "{}  {}", sessions::short(session), snap.title);
    let _ = writeln!(
        out,
        "{} rows · {} events{}",
        snap.rows.len(),
        snap.events,
        if snap.closed { " · closed" } else { "" },
    );
    out.push('\n');
    let mut turn = 0_u32;
    for row in &snap.rows {
        let indent = "  ".repeat(usize::from(row.depth.saturating_sub(1)));
        let line = match &*row.body {
            RowBody::Setup { cwd } => format!("setup: {cwd}"),
            RowBody::TurnStart { turn: number } => {
                turn = *number;
                format!("-- turn {number}")
            }
            RowBody::User { text } => format!("you: {}", text_of(text, full)),
            RowBody::Assistant { text } => format!("ev: {}", text_of(text, full)),
            RowBody::Thinking { .. } => "thinking: (not shown)".to_owned(),
            RowBody::Tool {
                name,
                summary,
                state,
                output,
            } => {
                let state = match state {
                    ToolState::Running => "running",
                    ToolState::Done => "done",
                    ToolState::Failed => "failed",
                };
                let mut line = format!("  tool {name} [{state}]: {}", text_of(summary, full));
                if let (true, Some(output)) = (full, output) {
                    let _ = write!(line, "\n    output: {}", text_of(output, full));
                }
                line
            }
            RowBody::Stream { text } => format!("ev (streaming): {}", text_of(text, full)),
            RowBody::TurnEnd { status } => format!("-- turn {turn} ended: {status}"),
            RowBody::Note { text } => format!("note: {}", text_of(text, full)),
        };
        for (at, text) in line.split('\n').enumerate() {
            // continuation lines of a multiline text line up under it.
            let pad = if at == 0 { "" } else { "  " };
            let _ = writeln!(out, "{indent}{pad}{text}");
        }
    }
    out
}

/// A row's text: whole with `full`, otherwise one trimmed line cut at
/// [`SHORT`] characters.
fn text_of(text: &str, full: bool) -> String {
    if full {
        return text.trim().to_owned();
    }
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(SHORT) {
        Some((at, _)) => format!("{}...", line[..at].trim_end()),
        None => line,
    }
}

#[cfg(test)]
mod tests;
