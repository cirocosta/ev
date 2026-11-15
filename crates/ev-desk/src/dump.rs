//! The `dump` command: print a journal as text, no window.
//!
//! A journal is a file of session events, one JSON event per line, or a
//! live session read from its server. Either way the events go through
//! `ev_live::Folder`, the same fold the viewer uses, and the rows it
//! derives are printed. A bad line stops the dump with `FILE:LINE: why`.
//!
//! The rendering is [`render`]: a header, then `ev_live::dump` over the
//! rows. Without `--full` the rows are what a reader sees with every fold
//! at its default: a row under a `Closed` fold (a deeper row after it) is
//! left out, and the fold row itself shows. With `--full` every row is
//! printed, folded or not. Reasoning and other private context never
//! reach the output unless the row model puts them in a row.
//!
//! ```text
//! 0123456789ab  Fix the parser
//! 12 rows · 14 events · closed
//!
//! v [turn] Turn 1 ...
//! ```

use std::fmt::Write as _;
use std::io::{BufRead, BufReader};
use std::ops::ControlFlow;
use std::path::Path;
use std::time::Duration;

use ev_client::Signal as ClientSignal;
use ev_live::source::Signal;
use ev_live::{Fold, Folder, Row, SessionSnap, Tree};
use ev_protocol::{Event, TYPE_LIVE};

use crate::sessions::{self, Directory};

/// How long `--live` waits for a replay to end.
pub const LIVE_WITHIN: Duration = Duration::from_secs(120);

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
    let shown = if full {
        snap.rows.clone()
    } else {
        unfolded(&snap.rows)
    };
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
    ev_live::dump(&shown, &mut out);
    out
}

/// The rows a reader sees with every fold at its default: a row that
/// follows a `Closed` row and is deeper than it is hidden.
pub fn unfolded(rows: &Tree<Row>) -> Tree<Row> {
    let mut hidden_under: Option<u8> = None;
    let mut keep = Vec::with_capacity(rows.len());
    for row in rows {
        if hidden_under.is_some_and(|depth| row.depth > depth) {
            continue;
        }
        hidden_under = (row.fold == Fold::Closed).then_some(row.depth);
        keep.push(row.clone());
    }
    keep.into_iter().collect()
}

#[cfg(test)]
mod tests;
