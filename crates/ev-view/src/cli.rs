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
        ev_client::new_client_id("ev-view"),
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
                        .as_ref()
                        .map(|p| format!("  child of {}", crate::session::short(&p.session)));
                    let _ = writeln!(
                        out,
                        "{:<18} {}  {:<8} {}  {}  {}{}",
                        server.machine,
                        crate::session::short(&s.id),
                        s.status,
                        crate::theme::local(s.updated, "%m-%d %H:%M"),
                        s.cwd,
                        s.display_title(),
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

pub const DUMP_USAGE: &str = "usage: ev-view dump [--full] FILE\n       ev-view dump [--full] --live SESSION\n\n--full  Preserve visible multiline text (not private replay, reasoning or recalled facts).\n        Attachments are counted, not exported. Visible text is not redacted.\n--      End options before a literal filename or session.";

#[derive(Debug, PartialEq)]
pub struct DumpArgs<'a> {
    pub target: &'a str,
    pub live: bool,
    pub full: bool,
}

/// Only dump's two switches; help and invalid input never contact a server.
pub fn parse_dump<'a>(args: &[&'a str]) -> Result<Option<DumpArgs<'a>>, String> {
    if matches!(args, ["--help" | "-h"]) {
        return Ok(None);
    }
    let mut parsed = DumpArgs {
        target: "",
        live: false,
        full: false,
    };
    let mut literal = false;
    for arg in args {
        match *arg {
            "--" if !literal => literal = true,
            "--full" if !literal && !parsed.full => parsed.full = true,
            "--live" if !literal && !parsed.live => parsed.live = true,
            flag if !literal && flag.starts_with('-') => {
                return Err(format!("unexpected dump option {flag:?}"));
            }
            target if parsed.target.is_empty() && !target.is_empty() => parsed.target = target,
            _ => return Err("dump requires exactly one file or session".into()),
        }
    }
    if parsed.target.is_empty() {
        return Err("dump requires a file or session".into());
    }
    Ok(Some(parsed))
}

/// Prints a log file, or with `live`, a session as its server has it now.
pub fn dump(target: &str, live: bool, full: bool) -> Result<(), String> {
    let transcript = if live { fetch(target)? } else { read(target)? };
    let text = if full {
        dump::render_full(&transcript)
    } else {
        dump::render(&transcript)
    };
    print!("{text}");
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

#[cfg(test)]
mod dump_args_tests {
    use super::*;

    #[test]
    fn full_dump_args_accept_file_and_live_in_either_order() {
        for args in [vec!["--full", "log"], vec!["log", "--full"]] {
            assert_eq!(
                parse_dump(&args),
                Ok(Some(DumpArgs {
                    target: "log",
                    live: false,
                    full: true
                }))
            );
        }
        for args in [
            vec!["--full", "--live", "abc"],
            vec!["--live", "abc", "--full"],
        ] {
            assert_eq!(
                parse_dump(&args),
                Ok(Some(DumpArgs {
                    target: "abc",
                    live: true,
                    full: true
                }))
            );
        }
        assert!(!parse_dump(&["log"]).unwrap().unwrap().full);
        assert!(parse_dump(&["--live", "abc"]).unwrap().unwrap().live);
    }

    #[test]
    fn full_dump_args_allow_literal_filenames() {
        assert_eq!(
            parse_dump(&["--full", "--", "--live"]),
            Ok(Some(DumpArgs {
                target: "--live",
                live: false,
                full: true
            }))
        );
        assert_eq!(
            parse_dump(&["--live", "--", "abc"]),
            Ok(Some(DumpArgs {
                target: "abc",
                live: true,
                full: false
            }))
        );
        assert!(parse_dump(&["--"]).is_err());
        assert!(parse_dump(&["--", "one", "two"]).is_err());
    }

    #[test]
    fn full_dump_args_help_and_invalid_combinations() {
        for help in ["-h", "--help"] {
            assert_eq!(parse_dump(&[help]), Ok(None));
        }
        for args in [
            vec![],
            vec!["--full"],
            vec!["--live"],
            vec!["--unknown"],
            vec!["--full", "--full", "log"],
            vec!["--live", "--live", "id"],
            vec!["one", "two"],
            vec!["--help", "log"],
            vec![""],
        ] {
            assert!(parse_dump(&args).is_err(), "{args:?}");
        }
        assert!(DUMP_USAGE.contains("--full"));
        assert!(DUMP_USAGE.contains("--live SESSION"));
    }

    #[test]
    fn full_dump_file_and_replay_fold_omit_private_context() {
        use serde_json::json;
        let text = format!("  first\n\n{}\nlast  ", "界🙂".repeat(180));
        let values = [
            json!({"type":"session","session":{"id":"s","cwd":"", "instructions":"PRIVATE_INSTRUCTIONS_SECRET"}}),
            json!({"type":"turn.start","turn_start":{"id":"t"}}),
            json!({"type":"message","message":{"role":"user","text":text}}),
            json!({"type":"message","message":{"role":"user","text":"RECALL_BODY_SECRET",
                "memory":{"facts":[{"id":"secret","text":"RECALLED_FACT_SECRET"}]}}}),
            json!({"type":"message","message":{"role":"assistant","text":text,
                "reasoning":"PRIVATE_REASONING_SECRET","replay":"PRIVATE_REPLAY_SECRET"}}),
            json!({"type":"compact","compact":{"summary":"PRIVATE_SUMMARY_SECRET", "start":0}}),
            json!({"type":"turn.end","turn_end":{"id":"t","status":"completed"}}),
        ];
        let lines: Vec<String> = values
            .into_iter()
            .enumerate()
            .map(|(i, mut value)| {
                value["seq"] = json!(i + 1);
                value["time"] = json!("2026-06-01T12:00:00Z");
                value.to_string()
            })
            .collect();
        let events: Vec<Event> = lines
            .iter()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        // fetch uses the same owned fold as file reading, up to the live marker.
        let mut replay = Transcript::default();
        for event in &events {
            replay.push(event);
        }
        let path = std::env::temp_dir().join(format!(
            "ev-dump-{}-{}.jsonl",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, lines.join("\n")).unwrap();
        let file = read(path.to_str().unwrap());
        std::fs::remove_file(path).unwrap();
        let file = file.unwrap();
        assert_eq!(dump::render_full(&file), dump::render_full(&replay));
        for transcript in [&file, &replay] {
            let out = dump::render_full(transcript);
            assert_eq!(out.matches(&text).count(), 2);
            assert!(out.contains("recalled 1 facts"));
            assert!(!out.contains("SECRET"), "{out}");
        }
    }
}
