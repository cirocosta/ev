//! Commands that print instead of opening a window: `sessions` lists the
//! sessions of every machine, and `dump` prints a session as text.

use std::fmt::Write as _;
use std::io::{BufRead, BufReader};
use std::ops::ControlFlow;

use ev_client::{Client, Endpoint, Server, Signal};
use ev_protocol::{Event, TYPE_LIVE, Transcript};

use crate::dump;

fn local() -> Client {
    Client::new(
        Endpoint::Socket(ev_client::default_socket()),
        ev_client::new_client_id(),
    )
}

fn servers() -> Result<Vec<Server>, String> {
    ev_client::discover(&local()).map_err(|err| format!("local ev server: {err}"))
}

pub fn sessions() -> Result<(), String> {
    let mut out = String::new();
    for server in servers()? {
        match server.client.list() {
            Ok(infos) => {
                for s in infos {
                    let parent = s
                        .parent
                        .map(|p| format!("  child of {}", crate::session::short(&p.session)));
                    let _ = writeln!(
                        out,
                        "{:<18} {}  {:<8} {}  {}  {}{}",
                        server.machine,
                        crate::session::short(&s.id),
                        s.status,
                        crate::theme::local(s.updated, "%m-%d %H:%M"),
                        s.cwd,
                        s.title,
                        parent.unwrap_or_default(),
                    );
                }
            }
            Err(err) => {
                let _ = writeln!(out, "{:<18} unreachable: {err}", server.machine);
            }
        }
    }
    print!("{out}");
    Ok(())
}

/// Prints a log file, or with `live`, a session as its server has it now.
pub fn dump(target: &str, live: bool) -> Result<(), String> {
    let transcript = if live { fetch(target)? } else { read(target)? };
    print!("{}", dump::render(&transcript));
    Ok(())
}

fn read(path: &str) -> Result<Transcript, String> {
    let file = std::fs::File::open(path).map_err(|err| format!("open {path}: {err}"))?;
    let mut transcript = Transcript::default();
    for (index, line) in BufReader::new(file).lines().enumerate() {
        let line = line.map_err(|err| format!("read {path}: {err}"))?;
        let event: Event =
            serde_json::from_str(&line).map_err(|err| format!("{path}:{}: {err}", index + 1))?;
        transcript.push_owned(Box::new(event));
    }
    Ok(transcript)
}

/// Finds the session by id or prefix on any machine, then reads its
/// replay up to the live frame.
fn fetch(prefix: &str) -> Result<Transcript, String> {
    let mut found = Vec::new();
    for server in servers()? {
        let Ok(infos) = server.client.list() else {
            continue;
        };
        for info in infos.into_iter().filter(|s| s.id.starts_with(prefix)) {
            found.push((server.clone(), info.id));
        }
    }
    let (server, id) = match found.as_slice() {
        [one] => one.clone(),
        [] => return Err(format!("no session {prefix:?} on any machine")),
        _ => {
            return Err(format!(
                "{prefix:?} matches {} sessions; give more of the id",
                found.len()
            ));
        }
    };
    let mut transcript = Transcript::default();
    let mut lost = None;
    server
        .client
        .follow(&id, 0, |signal| match signal {
            Signal::Event(e) if e.kind == TYPE_LIVE => ControlFlow::Break(()),
            Signal::Event(e) => {
                transcript.push_owned(e);
                ControlFlow::Continue(())
            }
            Signal::Unreadable(seq, why) => {
                transcript.unreadable(seq, why);
                ControlFlow::Continue(())
            }
            Signal::Reset => {
                transcript = Transcript::default();
                ControlFlow::Continue(())
            }
            Signal::Lost(why) => {
                lost = Some(why);
                ControlFlow::Break(())
            }
            Signal::Connected | Signal::KeepAlive => ControlFlow::Continue(()),
        })
        .map_err(|err| format!("{}: {err}", server.machine))?;
    // a partial replay is not the session as the server has it.
    match lost {
        Some(why) => Err(format!("{}: connection lost: {why}", server.machine)),
        None => Ok(transcript),
    }
}
