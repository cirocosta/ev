//! `ev lisp`: run, check and debug a code-mode program without a session.
//!
//! A program's calls reach this machine's file, search and shell tools in
//! the working directory, with their real effects. Nothing is journaled, no
//! workspace is verified, and no MCP or session tool is offered. A recording
//! of what the tools answered reruns the program without them, and the
//! debugger always runs against one.

use std::fs::File;
use std::io::{BufRead as _, IsTerminal as _, Read as _, Write as _};
use std::os::fd::AsFd as _;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use ev_lisp::debug::Debugger;
use ev_lisp::record::{Recorder, Replay};
use ev_protocol::model::{ToolCall, ToolSpec};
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
        if crate::args::help_flag(word) {
            return Err(Error::Help);
        }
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

/// Which file an open file is. Its path does not say: a link is another
/// path to it, and standard input has none.
type Identity = (u64, u64);

fn identity(metadata: &std::fs::Metadata) -> Identity {
    (metadata.dev(), metadata.ino())
}

/// A program's text and the file it was read from, if it was read from one.
struct Source {
    text: String,
    file: Option<Identity>,
}

/// The program: a file, standard input for `-`, or `-e`'s argument.
fn source(options: &Options, stdin: bool) -> Result<Source> {
    match (&options.file, &options.source) {
        (Some(_), Some(_)) => Err(Error::Usage("give -f FILE or -e SOURCE, not both".into())),
        (None, None) => Err(Error::Usage(
            "give the program with -f FILE or -e SOURCE".into(),
        )),
        (None, Some(source)) => Ok(Source {
            text: source.clone(),
            file: None,
        }),
        (Some(file), None) if file == "-" && stdin => {
            let input = std::io::stdin();
            // a file unknown is a file unguarded, so this must not fail quietly.
            let redirected = input
                .as_fd()
                .try_clone_to_owned()
                .and_then(|input| File::from(input).metadata())
                .map_err(|error| Error::Message(format!("standard input: {error}")))?;
            Ok(Source {
                text: bounded(input, "standard input")?,
                file: Some(identity(&redirected)),
            })
        }
        (Some(file), None) if file == "-" => Err(Error::Usage(
            "the debugger reads its commands from standard input; give the program with -f FILE"
                .into(),
        )),
        (Some(path), None) => {
            let failed = |error| Error::Message(format!("{path}: {error}"));
            let file = File::open(path).map_err(failed)?;
            Ok(Source {
                file: Some(identity(&file.metadata().map_err(failed)?)),
                text: bounded(file, path)?,
            })
        }
    }
}

/// Opens the file a recording goes to and empties it, unless it is the file
/// the program was read from: the program would be lost. The two are
/// compared once both are open, which a path under another name, a link or
/// a redirection cannot get around.
fn create(path: &str, program: Option<Identity>) -> Result<File> {
    let failed = |error| Error::Message(format!("{path}: {error}"));
    let file = File::options()
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .map_err(failed)?;
    let metadata = file.metadata().map_err(failed)?;
    if program == Some(identity(&metadata)) {
        return Err(Error::Usage(format!(
            "--record {path} would overwrite the program"
        )));
    }
    // a device or a pipe holds nothing to empty, and some refuse the attempt.
    if metadata.is_file() {
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(failed)?;
        file.set_len(0).map_err(failed)?;
    }
    Ok(file)
}

/// A recording as it is written: to its file when it has one, and kept.
/// The debugger replays what was kept and not the file, which the program
/// it ran could have replaced.
#[derive(Default)]
struct Kept {
    file: Option<File>,
    text: Vec<u8>,
    /// Why the file does not hold what was kept, once a write to it failed.
    failed: Option<String>,
}

impl std::io::Write for Kept {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if let Some(file) = &mut self.file {
            file.write_all(bytes)
                .inspect_err(|error| self.failed = Some(error.to_string()))?;
        }
        self.text.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.as_mut().map_or(Ok(()), std::io::Write::flush)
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

fn tools(args: &[String]) -> Result<()> {
    if args.iter().any(|arg| crate::args::help_flag(arg)) {
        return Err(Error::Help);
    }
    let mut out = std::io::stdout().lock();
    let local = Local::new(None)?;
    match args {
        [] => {
            for tool in local.offered {
                writeln!(out, "{}", tool.name)?;
            }
        }
        [name] => {
            let tool = local
                .offered
                .iter()
                .find(|tool| tool.name == *name)
                .ok_or_else(|| {
                    Error::Usage(format!("unknown local tool {name:?}; run ev lisp tools"))
                })?;
            if out.is_terminal() {
                writeln!(out, "{:#}", tool.parameters)?;
            } else {
                writeln!(out, "{}", tool.parameters)?;
            }
        }
        _ => return Err(Error::Usage("ev lisp tools takes at most one name".into())),
    }
    Ok(())
}

pub fn run(input: &[String]) -> Result<()> {
    const COMMON: &[&str] = &["f", "file", "e", "expression", "cwd"];
    let Some((command, rest)) = input.split_first() else {
        return Err(Error::Help);
    };
    match command.as_str() {
        "tools" => tools(rest),
        "check" => {
            let options = options(rest, &COMMON[..4])?;
            compile(&source(&options, true)?.text)?;
            Ok(writeln!(std::io::stdout(), "ok")?)
        }
        "run" => {
            let options = options(rest, &[COMMON, &["record", "replay"]].concat())?;
            let source = source(&options, true)?;
            let program = compile(&source.text)?;
            let result = if let Some(path) = &options.replay {
                let mut replay = recording(path)?;
                let result = execute(&program, &mut replay, &AtomicBool::new(false));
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
                // the recording is created before the program runs: a path
                // that cannot be written fails before any effect. it is
                // emptied last of what can fail before the run.
                let mut local = Local::new(options.cwd.as_deref())?;
                live(&mut local, |local| match &options.record {
                    Some(path) => {
                        let file = create(path, source.file)?;
                        execute(&program, &mut Recorder::new(local, file)?, &STOP)
                    }
                    None => execute(&program, local, &STOP),
                })?
            };
            Ok(writeln!(std::io::stdout(), "{}", result?)?)
        }
        "debug" => debug(&options(
            rest,
            &[COMMON, &["record", "replay", "ex"]].concat(),
        )?),
        "help" | "--help" | "-h" => Err(Error::Help),
        other => Err(Error::Usage(format!(
            "unknown ev lisp command {other}; it takes run, check, debug or tools"
        ))),
    }
}

// One live run per process. A positive state holds its first signal;
// FINISHED lets the listener signal a debugger waiting for input normally.
static STOP: AtomicBool = AtomicBool::new(false);
static SIGNAL: AtomicI32 = AtomicI32::new(0);
const FINISHED: i32 = -1;

fn live<T>(tools: &mut Local, run: impl FnOnce(&mut Local) -> T) -> Result<T> {
    use tokio::signal::unix::{SignalKind, signal};

    let runtime = crate::current_thread_runtime()?;
    let entered = runtime.enter();
    let listen = |number| {
        if crate::app::ignored(number) {
            Ok(None)
        } else {
            signal(SignalKind::from_raw(number)).map(Some)
        }
    };
    let mut interrupt = listen(libc::SIGINT)?;
    let mut terminate = listen(libc::SIGTERM)?;
    drop(entered);
    std::thread::spawn(move || {
        runtime.block_on(async {
            loop {
                let number = tokio::select! {
                    () = crate::app::received(&mut interrupt) => libc::SIGINT,
                    () = crate::app::received(&mut terminate) => libc::SIGTERM,
                };
                match SIGNAL.compare_exchange(0, number, Ordering::AcqRel, Ordering::Acquire) {
                    Ok(_) => STOP.store(true, Ordering::Release),
                    Err(FINISHED) => crate::app::die_of(number),
                    // a second signal must not cut group cleanup short.
                    Err(_) => (),
                }
            }
        });
    });
    let result = run(tools);
    tools.tools.close_shells_on_cancel(&STOP);
    let number = SIGNAL.swap(FINISHED, Ordering::AcqRel);
    if number != 0 {
        crate::app::die_of(number);
    }
    Ok(result)
}

fn execute(program: &Program, host: &mut dyn Host, cancel: &AtomicBool) -> Result<String> {
    program
        .run(host, cancel)
        .map_err(|error| Error::Message(error.to_string()))
}

fn debug(options: &Options) -> Result<()> {
    let Source { text: source, file } = source(options, false)?;
    let program = compile(&source)?;
    let replay = if let Some(path) = &options.replay {
        recording(path)?
    } else {
        // once for real, so that going backward never repeats an effect.
        // the recording is created before the program runs: a path that
        // cannot be written fails before any effect, and each reply is kept
        // as it arrives.
        let mut local = Local::new(options.cwd.as_deref())?;
        let mut kept = Kept::default();
        let live = live(&mut local, |local| -> Result<_> {
            if let Some(path) = &options.record {
                kept.file = Some(create(path, file)?);
            }
            Ok(Recorder::new(local, &mut kept)
                .map_err(Error::from)
                .and_then(|mut host| execute(&program, &mut host, &STOP)))
        })??;
        // a file that holds less than the run was answered is not its
        // recording, and a session must not start as if it were.
        if let (Some(path), Some(error)) = (&options.record, &kept.failed) {
            return Err(Error::Message(format!(
                "{path}: the recording could not be written: {error}"
            )));
        }
        let text =
            String::from_utf8(kept.text).map_err(|error| Error::Message(error.to_string()))?;
        let replay = Replay::parse(&text).map_err(Error::Message)?;
        say!(
            "ev: the program ran once against this machine's tools; the debugger replays what they answered ({} recorded)",
            replay.unused()
        );
        // the debugger shows the replay, so it must end as the run did,
        // after it asked for all that the run was answered.
        let mut replayed = replay.rewound();
        let again = execute(&program, &mut replayed, &AtomicBool::new(false));
        let shown = |end: &Result<String>| match end {
            Ok(result) => format!("returned {result}"),
            Err(error) => format!("failed: {error}"),
        };
        if shown(&live) != shown(&again) || replayed.unused() > 0 {
            say!(
                "ev: the recording does not repeat that run, which {}; the debugger shows the replay, which {} with {} recorded left",
                shown(&live),
                shown(&again),
                replayed.unused()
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
    offered: Vec<ToolSpec>,
    calls: usize,
}

impl Local {
    fn forbidden(name: &str) -> bool {
        codemode::FORBIDDEN.contains(&name) || matches!(name, "get_goal" | "update_goal")
    }

    fn new(cwd: Option<&str>) -> Result<Self> {
        let directory = match cwd {
            Some(cwd) => std::fs::canonicalize(cwd)
                .map_err(|error| Error::Message(format!("{cwd}: {error}")))?,
            None => std::env::current_dir()?,
        };
        let tools = ToolSet::new(PathBuf::from(&directory), std::env::vars().collect());
        let offered = tools
            .specs()
            .into_iter()
            .filter(|tool| !Self::forbidden(&tool.name))
            .collect();
        Ok(Self {
            tools,
            offered,
            calls: 0,
        })
    }

    fn admit(&mut self, name: &str, arguments: &str) -> std::result::Result<ToolCall, String> {
        if Self::forbidden(name) {
            return Err(format!(
                "code mode cannot call {name}; call {name} directly instead, outside code mode"
            ));
        }
        if !self.offered.iter().any(|tool| tool.name == name) {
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
            Ok(_) => self.tools.execute_structured(&call, &STOP),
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
    fn can_defer(&mut self, name: &str, from_call: bool) -> std::result::Result<bool, String> {
        Ok(!from_call
            && self.offered.iter().any(|tool| tool.name == name)
            && self.tools.can_defer_read(name))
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
            let (result, data, _) = read.execute(&STOP);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recording_its_file_refused_is_not_kept_as_written() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.jsonl");
        std::fs::write(&path, "").unwrap();
        // opened for reading only, so a write to it fails as a full disk's would.
        let mut kept = Kept {
            file: Some(File::open(&path).unwrap()),
            ..Kept::default()
        };
        assert!(kept.write_all(b"{\"recording\":1}\n").is_err());
        assert!(kept.failed.is_some());
        assert_eq!(kept.text, b"");
        // with no file, what is written is kept and nothing fails.
        let mut kept = Kept::default();
        kept.write_all(b"{\"recording\":1}\n").unwrap();
        assert_eq!(kept.text, b"{\"recording\":1}\n");
        assert!(kept.failed.is_none());
    }
}
