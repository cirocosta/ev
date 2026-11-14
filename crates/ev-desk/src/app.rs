//! What `main` does: parse the command line, read the environment once,
//! install the panic log, and run the command.
//!
//! Exit statuses: 0 done (or the request was handed to the running
//! viewer), 1 the command failed (the message is on stderr), 2 a bad
//! command line or a command this build cannot run, 70 after a panic on
//! the UI thread (see [`crate::log`]).
//!
//! Window commands acquire the instance first (see [`crate::instance`]):
//! a second launch hands its request to the running viewer and exits 0.
//! The window itself does not exist yet: [`run_window`] is the one place
//! the application replaces.

use std::io::Write as _;
use std::path::PathBuf;

use crate::cli::{self, Command, DUMP_USAGE, Launch, Source};
use crate::instance::{Identity, Instance, Owner, Role};
use crate::paths::{Env, Paths};
use crate::sessions::{self, LocalDirectory};
use crate::{dump, log};

/// The baseline of the perf cases, relative to the repository root.
pub const DEFAULT_BASELINE: &str = "perf/desk-baseline.json";

/// Runs the viewer with the arguments after the program name and returns
/// the exit status.
pub fn run(args: &[String]) -> u8 {
    let command = match cli::parse(args) {
        Ok(command) => command,
        Err(error) => {
            eprintln!("{error}");
            return 2;
        }
    };
    if command == Command::DumpHelp {
        write_out(&format!("{DUMP_USAGE}\n"));
        return 0;
    }
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => return fail(&error),
    };
    let paths = env.paths();
    // before any work, so that every later panic leaves a record.
    log::install(paths.panic_log());
    match command {
        Command::Window(launch) => window(&env, &paths, launch),
        Command::Sessions => sessions_command(&paths),
        Command::Dump { source, full } => dump_command(&paths, &source, full),
        Command::Perf(rest) => perf(&rest),
        Command::DumpHelp => 0,
        Command::Showcase | Command::SoundTest | Command::DictationPreview => {
            not_built("this window")
        }
    }
}

fn fail(error: &dyn std::fmt::Display) -> u8 {
    eprintln!("ev-desk: {error}");
    1
}

fn not_built(what: &str) -> u8 {
    eprintln!("ev-desk: the window is not built yet ({what})");
    2
}

/// Writes to stdout and ignores a closed pipe, as `| head` closes it.
fn write_out(text: &str) {
    let _ = std::io::stdout().lock().write_all(text.as_bytes());
}

fn window(env: &Env, paths: &Paths, launch: Launch) -> u8 {
    let identity = match Identity::from_env(env) {
        Ok(identity) => identity,
        Err(error) => return fail(&format!("{}: {error}", paths.state.display())),
    };
    match Instance::acquire(&identity) {
        Err(error) => fail(&error),
        Ok(Role::Other(other)) => match other.send(launch.into()) {
            Ok(()) => 0,
            Err(error) => fail(&error),
        },
        Ok(Role::Owner(owner)) => run_window(owner, env, launch),
    }
}

/// Opens the window and runs it until the user quits. The next task
/// replaces this body: forward `owner.forward(..)` requests to the UI
/// thread, open the window on `launch`, and return the exit status.
/// Dropping `owner` removes the instance's socket and releases its lock.
fn run_window(owner: Owner, _env: &Env, _launch: Launch) -> u8 {
    drop(owner);
    not_built("the window")
}

fn sessions_command(paths: &Paths) -> u8 {
    let directory = LocalDirectory::new(paths.socket.clone());
    match sessions::render(&directory, &sessions::local_time) {
        Ok(text) => {
            write_out(&text);
            0
        }
        Err(error) => fail(&error),
    }
}

fn dump_command(paths: &Paths, source: &Source, full: bool) -> u8 {
    let result = match source {
        Source::File(path) => dump::file(std::path::Path::new(path), full),
        Source::Live(session) => {
            let directory = LocalDirectory::new(paths.socket.clone());
            dump::live(&directory, session, full)
        }
    };
    match result {
        Ok(text) => {
            write_out(&text);
            0
        }
        Err(error) => fail(&error),
    }
}

/// Takes `--baseline=PATH` out of the perf arguments; the rest go to the
/// harness as they are. The last `--baseline` wins.
pub fn split_baseline(args: &[String]) -> (PathBuf, Vec<String>) {
    let mut baseline = PathBuf::from(DEFAULT_BASELINE);
    let mut rest = Vec::with_capacity(args.len());
    for arg in args {
        match arg.strip_prefix("--baseline=") {
            Some(path) => baseline = PathBuf::from(path),
            None => rest.push(arg.clone()),
        }
    }
    (baseline, rest)
}

#[cfg(feature = "perf")]
fn perf(args: &[String]) -> u8 {
    let (baseline, rest) = split_baseline(args);
    // the other crates' cases join this list as they are written.
    ev_gauge::main(ev_live::perf::CASES, &baseline, &rest)
}

#[cfg(not(feature = "perf"))]
fn perf(_: &[String]) -> u8 {
    eprintln!("ev-desk: no perf cases are registered: build with --features perf");
    2
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| (*w).to_owned()).collect()
    }

    #[test]
    fn the_baseline_defaults_to_the_repository_file() {
        let (path, rest) = split_baseline(&args(&["live.", "--rounds=2"]));
        assert_eq!(path, PathBuf::from("perf/desk-baseline.json"));
        assert_eq!(rest, args(&["live.", "--rounds=2"]));
    }

    #[test]
    fn a_baseline_argument_is_taken_out() {
        let (path, rest) =
            split_baseline(&args(&["--baseline=/tmp/b.json", "x", "--write-baseline"]));
        assert_eq!(path, PathBuf::from("/tmp/b.json"));
        assert_eq!(rest, args(&["x", "--write-baseline"]));
        let (path, _) = split_baseline(&args(&["--baseline=a", "--baseline=b"]));
        assert_eq!(path, PathBuf::from("b"));
    }

    #[test]
    fn a_bad_command_line_is_status_2() {
        assert_eq!(run(&args(&["bogus"])), 2);
        assert_eq!(run(&args(&["dump"])), 2);
    }
}
