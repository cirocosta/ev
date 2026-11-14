//! The viewer's command line, parsed into a [`Command`] without I/O.
//!
//! Contract: the parser accepts exactly what `ev view` forwards to the
//! viewer binary, which is one of the forms below. `ev view DIR` never
//! reaches the viewer as a directory: `ev` creates the session and
//! forwards `open --local ID`, so the `--` escape belongs to `ev`'s own
//! parser. Anything else is a [`Error::Usage`] and the caller exits with
//! status 2.

use std::fmt;

/// The one-line usage text printed for an unknown command.
pub const USAGE: &str = "usage: ev-desk [open [--local] SESSION | settings | sessions | dump [--full] FILE | dump [--full] --live SESSION | sound-test | dictation-preview | showcase | perf ...]";

/// The usage of `dump`, printed by `dump --help` and after a bad `dump`.
pub const DUMP_USAGE: &str = "usage: ev-desk dump [--full] FILE\n       ev-desk dump [--full] --live SESSION\n\n--full  Preserve visible multiline text (not private replay, reasoning or recalled facts).\n        Attachments are counted, not exported. Visible text is not redacted.\n--      End options before a literal filename or session.";

/// What a window launch asks of the viewer; also the request a second
/// launch hands to the running one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Launch {
    /// Open the window or bring it to the front.
    Activate,
    /// Open the session with this id or id prefix, on any machine.
    Cluster(String),
    /// Open the session with this full id on the local server.
    Local(String),
    /// Open the Settings page.
    Settings,
}

/// Which session or file `dump` reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// A file of session events, one JSON event per line.
    File(String),
    /// A session id or prefix, read from its server.
    Live(String),
}

/// A parsed command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// A command that opens the window.
    Window(Launch),
    /// The feed showcase window; it needs no server.
    Showcase,
    /// Print the sessions of every machine.
    Sessions,
    /// Print a session as text.
    Dump {
        /// What to read.
        source: Source,
        /// Keep visible multiline text.
        full: bool,
    },
    /// Print the usage of `dump` and exit 0.
    DumpHelp,
    /// The perf harness, with its arguments untouched.
    Perf(Vec<String>),
    /// Play the notification cues (macOS only).
    SoundTest,
    /// Show the dictation overlay states (macOS only).
    DictationPreview,
}

/// Why a command line does not parse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// Not a command: print [`USAGE`], exit 2.
    Usage,
    /// A bad `dump`: print the message and [`DUMP_USAGE`], exit 2.
    Dump(String),
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage => out.write_str(USAGE),
            Self::Dump(why) => write!(out, "{why}\n{DUMP_USAGE}"),
        }
    }
}

impl std::error::Error for Error {}

/// Whether `id` is a full session id: 32 lowercase hexadecimal digits.
pub fn is_full_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Parses the arguments after the program name.
pub fn parse<S: AsRef<str>>(args: &[S]) -> Result<Command, Error> {
    let args: Vec<&str> = args.iter().map(AsRef::as_ref).collect();
    match args.as_slice() {
        [] => Ok(Command::Window(Launch::Activate)),
        ["open", session] if !session.starts_with('-') => {
            Ok(Command::Window(Launch::Cluster((*session).to_owned())))
        }
        ["open", "--local", session] if is_full_id(session) => {
            Ok(Command::Window(Launch::Local((*session).to_owned())))
        }
        ["settings"] => Ok(Command::Window(Launch::Settings)),
        ["sessions"] => Ok(Command::Sessions),
        ["showcase"] => Ok(Command::Showcase),
        ["sound-test"] => Ok(Command::SoundTest),
        ["dictation-preview"] => Ok(Command::DictationPreview),
        ["perf", rest @ ..] => Ok(Command::Perf(
            rest.iter().map(|arg| (*arg).to_owned()).collect(),
        )),
        ["dump", rest @ ..] => dump(rest),
        _ => Err(Error::Usage),
    }
}

/// `dump` takes `--full`, `--live`, and one target, in any order; `--`
/// ends the options so a file may be named `--live`.
fn dump(args: &[&str]) -> Result<Command, Error> {
    if matches!(args, ["--help" | "-h"]) {
        return Ok(Command::DumpHelp);
    }
    let (mut live, mut full, mut literal) = (false, false, false);
    let mut target = "";
    for arg in args {
        match *arg {
            "--" if !literal => literal = true,
            "--full" if !literal && !full => full = true,
            "--live" if !literal && !live => live = true,
            flag if !literal && flag.starts_with('-') => {
                return Err(Error::Dump(format!("unexpected dump option {flag:?}")));
            }
            word if target.is_empty() && !word.is_empty() => target = word,
            _ => {
                return Err(Error::Dump(
                    "dump requires exactly one file or session".into(),
                ));
            }
        }
    }
    if target.is_empty() {
        return Err(Error::Dump("dump requires a file or session".into()));
    }
    let target = target.to_owned();
    let source = if live {
        Source::Live(target)
    } else {
        Source::File(target)
    };
    Ok(Command::Dump { source, full })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0123456789abcdef0123456789abcdef";

    fn ok(args: &[&str]) -> Command {
        parse(args).unwrap_or_else(|error| panic!("{args:?}: {error}"))
    }

    #[test]
    fn window_commands() {
        assert_eq!(ok(&[]), Command::Window(Launch::Activate));
        assert_eq!(ok(&["settings"]), Command::Window(Launch::Settings));
        assert_eq!(
            ok(&["open", "abc"]),
            Command::Window(Launch::Cluster("abc".into()))
        );
        assert_eq!(
            ok(&["open", "--local", ID]),
            Command::Window(Launch::Local(ID.into()))
        );
    }

    #[test]
    fn simple_commands() {
        assert_eq!(ok(&["sessions"]), Command::Sessions);
        assert_eq!(ok(&["showcase"]), Command::Showcase);
        assert_eq!(ok(&["sound-test"]), Command::SoundTest);
        assert_eq!(ok(&["dictation-preview"]), Command::DictationPreview);
    }

    #[test]
    fn perf_passes_everything_through() {
        assert_eq!(ok(&["perf"]), Command::Perf(vec![]));
        assert_eq!(
            ok(&["perf", "--rounds=3", "live.", "--baseline=x", "--"]),
            Command::Perf(
                ["--rounds=3", "live.", "--baseline=x", "--"]
                    .map(String::from)
                    .to_vec()
            )
        );
    }

    #[test]
    fn open_needs_a_session_and_refuses_flags() {
        for args in [
            vec!["open"],
            vec!["open", "--local"],
            vec!["open", "-x"],
            vec!["open", "--local", "abc"],
            vec!["open", "--local", &ID.to_uppercase()],
            vec!["open", "--local", &format!("{ID}0")],
            vec!["open", "a", "b"],
            vec!["open", "--local", ID, "x"],
        ] {
            assert_eq!(parse(&args), Err(Error::Usage), "{args:?}");
        }
    }

    #[test]
    fn unknown_and_extra_arguments_print_usage() {
        for args in [
            vec!["bogus"],
            vec!["settings", "x"],
            vec!["sessions", "--all"],
            vec!["showcase", "x"],
            vec![""],
            vec!["--help"],
            vec!["/tmp"],
        ] {
            assert_eq!(parse(&args), Err(Error::Usage), "{args:?}");
        }
        assert!(Error::Usage.to_string().starts_with("usage: ev-desk"));
    }

    fn dump_of(source: Source, full: bool) -> Command {
        Command::Dump { source, full }
    }

    #[test]
    fn dump_accepts_options_in_either_order() {
        for args in [["dump", "--full", "log"], ["dump", "log", "--full"]] {
            assert_eq!(ok(&args), dump_of(Source::File("log".into()), true));
        }
        assert_eq!(
            ok(&["dump", "--live", "abc", "--full"]),
            dump_of(Source::Live("abc".into()), true)
        );
        assert_eq!(
            ok(&["dump", "--full", "--live", "abc"]),
            dump_of(Source::Live("abc".into()), true)
        );
        assert_eq!(
            ok(&["dump", "log"]),
            dump_of(Source::File("log".into()), false)
        );
    }

    #[test]
    fn dump_double_dash_allows_literal_names() {
        assert_eq!(
            ok(&["dump", "--full", "--", "--live"]),
            dump_of(Source::File("--live".into()), true)
        );
        assert_eq!(
            ok(&["dump", "--live", "--", "abc"]),
            dump_of(Source::Live("abc".into()), false)
        );
        assert_eq!(
            ok(&["dump", "--", "-x"]),
            dump_of(Source::File("-x".into()), false)
        );
    }

    #[test]
    fn dump_help_and_errors() {
        for help in ["-h", "--help"] {
            assert_eq!(ok(&["dump", help]), Command::DumpHelp);
        }
        for args in [
            vec!["dump"],
            vec!["dump", "--full"],
            vec!["dump", "--live"],
            vec!["dump", "--unknown"],
            vec!["dump", "--full", "--full", "log"],
            vec!["dump", "--live", "--live", "id"],
            vec!["dump", "one", "two"],
            vec!["dump", "--help", "log"],
            vec!["dump", ""],
            vec!["dump", "--"],
            vec!["dump", "--", "one", "two"],
        ] {
            assert!(matches!(parse(&args), Err(Error::Dump(_))), "{args:?}");
        }
        let text = Error::Dump("why".into()).to_string();
        assert!(text.starts_with("why\n") && text.contains("--live SESSION"));
    }

    #[test]
    fn full_id_is_lowercase_hex_of_32() {
        assert!(is_full_id(ID));
        for bad in [
            "",
            "abc",
            "zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
            "0123456789ABCDEF0123456789ABCDEF",
        ] {
            assert!(!is_full_id(bad), "{bad:?}");
        }
    }
}
