//! `ev lisp`: run, check and debug a code-mode program without a session.
//!
//! A program's calls reach this machine's file, search and shell tools in
//! the working directory, with their real effects. Nothing is journaled, no
//! workspace is verified, and no MCP or session tool is offered. A recording
//! of what the tools answered reruns the program without them, and the
//! debugger always runs against one.

use std::io::{BufRead as _, IsTerminal as _, Read as _, Write as _};
use std::path::PathBuf;
use std::sync::atomic::AtomicBool;

use ev_lisp::debug::Debugger;
use ev_lisp::record::{Recorder, Replay};
use ev_protocol::model::ToolCall;
use ev_tools::codemode::{self, Data, DeferredCall, Host, Program, Reply, ResolvedReply};
use ev_tools::{ToolResult, ToolSet};

use crate::{Error, Result};

const PROMPT: &str = "(ev-lisp) ";

#[derive(Default)]
struct Options {
    file: Option<String>,
    source: Option<String>,
    record: Option<String>,
    replay: Option<String>,
    cwd: Option<String>,
    commands: Vec<String>,
}

/// Options keep their order and `-ex` repeats, so they are read here and
/// not by the session commands' parser.
fn options(input: &[String], allowed: &[&str]) -> Result<Options> {
    let mut options = Options::default();
    let mut input = input.iter();
    while let Some(word) = input.next() {
        let name = word.trim_start_matches('-');
        if !word.starts_with('-') || !allowed.contains(&name) {
            return Err(Error::Usage(format!("unknown argument {word}")));
        }
        let value = input
            .next()
            .cloned()
            .ok_or_else(|| Error::Usage(format!("{word} requires a value")))?;
        let slot = match name {
            "f" | "file" => &mut options.file,
            "e" | "expression" => &mut options.source,
            "record" => &mut options.record,
            "replay" => &mut options.replay,
            "cwd" => &mut options.cwd,
            _ => {
                options.commands.push(value);
                continue;
            }
        };
        if slot.replace(value).is_some() {
            return Err(Error::Usage(format!("{word} is given twice")));
        }
    }
    if options.record.is_some() && options.replay.is_some() {
        return Err(Error::Usage(
            "--record and --replay exclude each other: a replay calls no tool to record".into(),
        ));
    }
    // the recording is created before the program runs, and would empty it.
    if let (Some(record), Some(file)) = (&options.record, &options.file)
        && let Ok(target) = std::fs::canonicalize(record)
        && std::fs::canonicalize(file).is_ok_and(|file| file == target)
    {
        return Err(Error::Usage(format!(
            "--record {record} would overwrite the program"
        )));
    }
    Ok(options)
}

/// Reads a program, and no more input than a program may be long.
fn bounded(input: impl std::io::Read, name: &str) -> Result<String> {
    let limit = codemode::limits().source;
    let mut bytes = Vec::new();
    input
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| Error::Message(format!("{name}: {error}")))?;
    if bytes.len() > limit {
        return Err(Error::Message(format!(
            "{name}: source exceeds {limit} bytes"
        )));
    }
    String::from_utf8(bytes)
        .map_err(|_| Error::Message(format!("{name}: the program is not UTF-8")))
}

/// The program's text: a file, standard input for `-`, or `-e`'s argument.
fn source(options: &Options, stdin: bool) -> Result<String> {
    match (&options.file, &options.source) {
        (Some(_), Some(_)) => Err(Error::Usage("give -f FILE or -e SOURCE, not both".into())),
        (None, None) => Err(Error::Usage(
            "give the program with -f FILE or -e SOURCE".into(),
        )),
        (None, Some(source)) => Ok(source.clone()),
        (Some(file), None) if file == "-" && stdin => bounded(std::io::stdin(), "standard input"),
        (Some(file), None) if file == "-" => Err(Error::Usage(
            "the debugger reads its commands from standard input; give the program with -f FILE"
                .into(),
        )),
        (Some(file), None) => bounded(
            std::fs::File::open(file)
                .map_err(|error| Error::Message(format!("{file}: {error}")))?,
            file,
        ),
    }
}

fn compile(source: &str) -> Result<Program> {
    Program::compile(source, &codemode::limits()).map_err(|error| Error::Message(error.to_string()))
}

fn recording(path: &str) -> Result<Replay> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| Error::Message(format!("{path}: {error}")))?;
    Replay::parse(&text).map_err(|error| Error::Message(format!("{path}: {error}")))
}

pub fn run(input: &[String]) -> Result<()> {
    const COMMON: &[&str] = &["f", "file", "e", "expression", "cwd"];
    let Some((command, rest)) = input.split_first() else {
        return Err(Error::Help);
    };
    match command.as_str() {
        "check" => {
            let options = options(rest, &COMMON[..4])?;
            compile(&source(&options, true)?)?;
            Ok(writeln!(std::io::stdout(), "ok")?)
        }
        "run" => {
            let options = options(rest, &[COMMON, &["record", "replay"]].concat())?;
            let program = compile(&source(&options, true)?)?;
            let result = if let Some(path) = &options.replay {
                let mut replay = recording(path)?;
                let result = execute(&program, &mut replay);
                // a run that ends where its recording did has asked for all
                // of it; a divergence has already said what differs.
                let left = format!(
                    "{path} has {} more events: it was recorded from another program; record it again",
                    replay.unused()
                );
                match result {
                    _ if replay.unused() == 0 || replay.diverged() => result,
                    Ok(_) => Err(Error::Message(format!("the program finished, but {left}"))),
                    Err(error) => Err(Error::Message(format!("{error}; {left}"))),
                }
            } else {
                let mut local = Local::new(options.cwd.as_deref())?;
                let result = match &options.record {
                    Some(path) => {
                        let file = std::fs::File::create(path)
                            .map_err(|error| Error::Message(format!("{path}: {error}")))?;
                        execute(&program, &mut Recorder::new(&mut local, file)?)
                    }
                    None => execute(&program, &mut local),
                };
                local.tools.close();
                result
            };
            Ok(writeln!(std::io::stdout(), "{}", result?)?)
        }
        "debug" => debug(&options(
            rest,
            &[COMMON, &["record", "replay", "ex"]].concat(),
        )?),
        "help" | "--help" | "-h" => Err(Error::Help),
        other => Err(Error::Usage(format!(
            "unknown ev lisp command {other}; it takes run, check or debug"
        ))),
    }
}

fn execute(program: &Program, host: &mut dyn Host) -> Result<String> {
    program
        .run(host, &AtomicBool::new(false))
        .map_err(|error| Error::Message(error.to_string()))
}

fn debug(options: &Options) -> Result<()> {
    let source = source(options, false)?;
    let program = compile(&source)?;
    let replay = if let Some(path) = &options.replay {
        recording(path)?
    } else {
        // once for real, so that going backward never repeats an effect.
        // the recording is created first: a path that cannot be written
        // fails before any effect, and each reply is kept as it arrives.
        let mut local = Local::new(options.cwd.as_deref())?;
        let (live, text) = if let Some(path) = &options.record {
            let failed = |error: std::io::Error| Error::Message(format!("{path}: {error}"));
            let file = std::fs::File::create(path).map_err(failed)?;
            let live = execute(&program, &mut Recorder::new(&mut local, file)?);
            (live, std::fs::read_to_string(path).map_err(failed)?)
        } else {
            let mut log = Vec::new();
            let live = execute(&program, &mut Recorder::new(&mut local, &mut log)?);
            let text = String::from_utf8(log).map_err(|error| Error::Message(error.to_string()))?;
            (live, text)
        };
        local.tools.close();
        let replay = Replay::parse(&text).map_err(Error::Message)?;
        say!(
            "ev: the program ran once against this machine's tools; the debugger replays what they answered ({} recorded)",
            replay.unused()
        );
        // the debugger shows the replay, so it must end as the run did.
        let again = execute(&program, &mut replay.rewound());
        let shown = |end: &Result<String>| match end {
            Ok(result) => format!("returned {result}"),
            Err(error) => format!("failed: {error}"),
        };
        if shown(&live) != shown(&again) {
            say!(
                "ev: the recording does not repeat that run, which {}; the debugger shows the replay, which {}",
                shown(&live),
                shown(&again)
            );
        }
        replay
    };
    let mut debugger = Debugger::new(&source, &program, replay);
    let mut out = std::io::stdout().lock();
    let interactive = std::io::stdin().is_terminal();
    let mut answer = |out: &mut std::io::StdoutLock, command: &str, echo: bool| -> Result<bool> {
        if echo {
            writeln!(out, "{PROMPT}{command}")?;
        }
        match debugger.command(command) {
            Some(text) if text.is_empty() => Ok(true),
            Some(text) => Ok(writeln!(out, "{text}").map(|()| true)?),
            None => Ok(false),
        }
    };
    for command in &options.commands {
        if !answer(&mut out, command, true)? {
            return Ok(());
        }
    }
    let mut lines = std::io::stdin().lock().lines();
    loop {
        if interactive {
            write!(out, "{PROMPT}")?;
            out.flush()?;
        }
        let Some(line) = lines.next().transpose()? else {
            return Ok(());
        };
        // piped commands are echoed, so the output reads as a session.
        if !answer(&mut out, &line, !interactive)? {
            return Ok(());
        }
    }
}

/// This machine's tools in one directory, called as a session would call
/// them from a program, without the session: no journal and no approval.
struct Local {
    tools: ToolSet,
    offered: Vec<String>,
    cancel: AtomicBool,
    calls: usize,
}

impl Local {
    fn new(cwd: Option<&str>) -> Result<Self> {
        let directory = match cwd {
            Some(cwd) => std::fs::canonicalize(cwd)
                .map_err(|error| Error::Message(format!("{cwd}: {error}")))?,
            None => std::env::current_dir()?,
        };
        let tools = ToolSet::new(PathBuf::from(&directory), std::env::vars().collect());
        let offered = tools.specs().into_iter().map(|tool| tool.name).collect();
        Ok(Self {
            tools,
            offered,
            cancel: AtomicBool::new(false),
            calls: 0,
        })
    }

    fn admit(&mut self, name: &str, arguments: &str) -> std::result::Result<ToolCall, String> {
        if codemode::FORBIDDEN.contains(&name) || matches!(name, "get_goal" | "update_goal") {
            return Err(format!(
                "code mode cannot call {name}; call {name} directly instead, outside code mode"
            ));
        }
        if !self.offered.iter().any(|offered| offered == name) {
            return Err(format!(
                "unknown or unavailable tool {name:?}; ev lisp offers only this machine's file, search and shell tools"
            ));
        }
        self.calls += 1;
        Ok(ToolCall {
            id: format!("lisp-{}", self.calls),
            name: name.into(),
            arguments: serde_json::from_str(arguments).map_err(|error| error.to_string())?,
        })
    }

    /// One call. The outer error stops the program; `tolerant` makes a
    /// tool's failure the inner one, as `try-call` asks.
    fn nested(
        &mut self,
        name: &str,
        arguments: &str,
        tolerant: bool,
    ) -> std::result::Result<std::result::Result<Reply, String>, String> {
        if tolerant && !self.tools.failure_is_definite(name) {
            return Err(format!(
                "try-call supports only local edit_file, write_file, read_file, glob_files and grep_files, not {name:?} here, because its failure could leave effects unknown; use call"
            ));
        }
        let call = self.admit(name, arguments)?;
        let (result, data) = match self.tools.effect(&call) {
            Err(error) => (ToolResult::failure(error), Data::FromText),
            Ok(_) => self.tools.execute_structured(&call, &self.cancel),
        };
        if result.failed {
            let failure = ev_tools::cap_at(&result.text, 2048);
            return if tolerant {
                Ok(Err(failure))
            } else {
                Err(format!("{name} failed: {failure}"))
            };
        }
        Ok(Ok(Reply {
            text: result.text,
            data,
        }))
    }
}

impl Host for Local {
    fn can_defer(&mut self, name: &str) -> std::result::Result<bool, String> {
        Ok(self.offered.iter().any(|offered| offered == name) && self.tools.can_defer_read(name))
    }

    fn call(&mut self, name: &str, arguments: &str) -> std::result::Result<Reply, String> {
        self.nested(name, arguments, false)?
    }

    fn try_call(
        &mut self,
        name: &str,
        arguments: &str,
    ) -> std::result::Result<std::result::Result<Reply, String>, String> {
        self.nested(name, arguments, true)
    }

    /// Runs the reads in order. A session overlaps them; the replies are the
    /// same, and a failure likewise returns none of them.
    fn resolve(
        &mut self,
        calls: &[DeferredCall],
        max_reply_bytes: usize,
    ) -> std::result::Result<Vec<ResolvedReply>, String> {
        // the whole batch is valid before any of it runs.
        let mut reads = Vec::with_capacity(calls.len());
        for deferred in calls {
            let call = self.admit(&deferred.name, &deferred.arguments)?;
            let read = self
                .tools
                .prepare_read(&call)
                .map_err(|error| error.to_string())?;
            reads.push((deferred, read));
        }
        let mut replies = Vec::with_capacity(reads.len());
        let mut kept = 0;
        for (deferred, read) in reads {
            let (result, data, _) = read.execute(&self.cancel);
            if result.failed {
                return Err(format!(
                    "{} failed: {}",
                    deferred.name,
                    ev_tools::cap_at(&result.text, 2048)
                ));
            }
            let reply = Reply {
                text: result.text,
                data,
            };
            kept += reply.retained_bytes(max_reply_bytes.saturating_sub(kept))?;
            replies.push(ResolvedReply {
                recipe: deferred.recipe,
                reply,
            });
        }
        Ok(replies)
    }
}
