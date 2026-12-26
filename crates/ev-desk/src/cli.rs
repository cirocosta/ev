//! The viewer's command line, parsed into a [`Command`] without I/O.
//!
//! `ev open` forwards a validated local path; `ev view` resolves or
//! creates its session and forwards `open --local ID`. The public CLI
//! handles its own `--` escape before handing either request to Desk.

use std::fmt;

/// The one-line usage text printed for an unknown command.
pub const USAGE: &str = "usage: ev-view [--isolated-workbench [open [--local] SESSION | review [DIRECTORY] | settings]]\n       ev-view [open [--local] SESSION | review [DIRECTORY] | settings | monitor --root DIR --repo OWNER/NAME --number N [--machine NAME] | sessions | dump [--full] FILE | dump [--full] --live SESSION | sound-test | dictation-preview | showcase [--gallery composers|controls|changes | --feed | --browser] [--sessions N] [--summary-changes N] [--follows N] [--events N] [--replay N] [--auto [--screenshot DIR | --phases[=PREFIX]]] | perf ...]";

/// The usage of `dump`, printed by `dump --help` and after a bad `dump`.
pub const DUMP_USAGE: &str = "usage: ev-view dump [--full] FILE\n       ev-view dump [--full] --live SESSION\n\n--full  Preserve visible multiline text (not private replay or reasoning).\n        Attachments are counted, not exported. Visible text is not redacted.\n--      End options before a literal filename or session.";

/// What a window launch asks of the viewer; also the request a second
/// launch hands to the running one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Launch {
    /// Open the window or bring it to the front.
    Activate,
    Editor(crate::local::Open),
    /// Open the session with this id or id prefix, on any machine.
    Cluster(String),
    /// Open the session with this full id on the local server.
    Local(String),
    /// Open the Settings page.
    Settings,
    Review(String),
    /// Open the reader of one pull request in its own window.
    Monitor(crate::monitor::Monitor),
}

/// Which session or file `dump` reads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Source {
    /// A file of session events, one JSON event per line.
    File(String),
    /// A session id or prefix, read from its server.
    Live(String),
}

/// What `showcase` generates and whether it runs by itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Showcase {
    /// A component page instead of the streaming feed.
    pub gallery: Option<crate::chrome::gallery::Section>,
    /// Open the staged feed specimens in real conversation tabs.
    pub feed: bool,
    /// Show the Browser next to the synthetic feed.
    pub browser: bool,
    /// Sessions in the directory.
    pub sessions: usize,
    /// Summary changes a second, over all sessions.
    pub summary_changes: f64,
    /// Tabs opened at start, each following a streaming session.
    pub follows: usize,
    /// Events a second for each followed session.
    pub events: f64,
    /// Events of history a followed session replays.
    pub replay: usize,
    /// Run the scripted phases, print the report and exit.
    pub auto: bool,
    /// With `auto`: where the screenshots go.
    pub screenshot: Option<String>,
    /// With `auto`: only the measured phases whose names start with this.
    pub phases: Option<String>,
}

impl Default for Showcase {
    fn default() -> Self {
        Self {
            gallery: None,
            feed: false,
            browser: false,
            sessions: 5_000,
            summary_changes: 2_000.0,
            follows: 4,
            events: 2_000.0,
            replay: 20_000,
            auto: false,
            screenshot: None,
            phases: None,
        }
    }
}

/// A parsed command line.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// A command that opens the window.
    Window(Launch),
    IsolatedWindow(Launch),
    /// The same window on generated sessions; it needs no server.
    Showcase(Showcase),
    /// Hidden: open the window on the server, show the first listed
    /// session, take a screenshot into the directory and exit.
    AutoReal {
        /// Where the screenshot goes.
        screenshot: String,
    },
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
    /// A bad `monitor`: print the message and [`USAGE`], exit 2.
    Target(String),
}

impl fmt::Display for Error {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Usage => out.write_str(USAGE),
            Self::Dump(why) => write!(out, "{why}\n{DUMP_USAGE}"),
            Self::Target(why) => write!(out, "{why}\n{USAGE}"),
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
        // a monitoring window keeps no workbench, shared or isolated.
        ["--isolated-workbench", "monitor" | "__local", ..] => Err(Error::Usage),
        ["--isolated-workbench", rest @ ..] if !rest.contains(&"--isolated-workbench") => {
            match parse(rest)? {
                Command::Window(launch) => Ok(Command::IsolatedWindow(launch)),
                _ => Err(Error::Usage),
            }
        }
        [] => Ok(Command::Window(Launch::Activate)),
        ["__local", kind @ ("file" | "directory"), path] => {
            let target = crate::local::Open {
                path: (*path).to_owned(),
                kind: if *kind == "file" {
                    crate::local::Kind::File
                } else {
                    crate::local::Kind::Directory
                },
            };
            if !target.valid_path() {
                return Err(Error::Usage);
            }
            Ok(Command::Window(Launch::Editor(target)))
        }
        ["open", session] if !session.starts_with('-') => {
            Ok(Command::Window(Launch::Cluster((*session).to_owned())))
        }
        ["open", "--local", session] if is_full_id(session) => {
            Ok(Command::Window(Launch::Local((*session).to_owned())))
        }
        ["review"] => Ok(Command::Window(Launch::Review(".".to_owned()))),
        ["review", directory] if !directory.is_empty() => {
            Ok(Command::Window(Launch::Review((*directory).to_owned())))
        }
        ["monitor", rest @ ..] => monitor(rest),
        ["settings"] => Ok(Command::Window(Launch::Settings)),
        ["sessions"] => Ok(Command::Sessions),
        ["showcase", rest @ ..] => showcase(rest),
        ["--auto-real", "--screenshot", dir] if !dir.is_empty() => Ok(Command::AutoReal {
            screenshot: (*dir).to_owned(),
        }),
        ["sound-test"] => Ok(Command::SoundTest),
        ["dictation-preview"] => Ok(Command::DictationPreview),
        ["perf", rest @ ..] => Ok(Command::Perf(
            rest.iter().map(|arg| (*arg).to_owned()).collect(),
        )),
        ["dump", rest @ ..] => dump(rest),
        _ => Err(Error::Usage),
    }
}

/// `monitor` takes its target as `--flag VALUE` or `--flag=VALUE`, in any
/// order, and each flag at most once. `--machine` is optional: empty is this
/// machine.
fn monitor(args: &[&str]) -> Result<Command, Error> {
    let (mut machine, mut root, mut repository, mut number) = (None, None, None, None);
    let mut words = args.iter().copied();
    while let Some(word) = words.next() {
        let (flag, inline) = match word.split_once('=') {
            Some((flag, value)) => (flag, Some(value)),
            None => (word, None),
        };
        let value = inline.or_else(|| words.next()).ok_or(Error::Usage)?;
        let slot = match flag {
            "--machine" => &mut machine,
            "--root" => &mut root,
            "--repo" => &mut repository,
            "--number" => &mut number,
            _ => return Err(Error::Usage),
        };
        if slot.replace(value).is_some() {
            return Err(Error::Usage);
        }
    }
    let root = root.ok_or(Error::Usage)?;
    let repository = repository.ok_or(Error::Usage)?;
    let number: u64 = number
        .ok_or(Error::Usage)?
        .parse()
        .map_err(|_| Error::Usage)?;
    let target =
        crate::monitor::Monitor::new(machine.unwrap_or_default(), root, repository, number)
            .map_err(Error::Target)?;
    Ok(Command::Window(Launch::Monitor(target)))
}

/// `showcase` takes its numbers as `--flag N` or `--flag=N`.
fn showcase(args: &[&str]) -> Result<Command, Error> {
    let mut out = Showcase::default();
    let mut words = args.iter().copied();
    while let Some(word) = words.next() {
        let (flag, inline) = match word.split_once('=') {
            Some((flag, value)) => (flag, Some(value)),
            None => (word, None),
        };
        if flag == "--browser" && inline.is_none() && cfg!(target_os = "macos") {
            out.browser = true;
            continue;
        }
        if flag == "--auto" && inline.is_none() {
            out.auto = true;
            continue;
        }
        if flag == "--feed" && inline.is_none() {
            out.feed = true;
            continue;
        }
        if flag == "--phases" {
            // the prefix is only taken inline: a bare flag means all
            out.phases = Some(inline.unwrap_or_default().to_owned());
            continue;
        }
        let value = inline.or_else(|| words.next()).ok_or(Error::Usage)?;
        match flag {
            "--gallery" => {
                out.gallery = Some(match value {
                    "changes" => crate::chrome::gallery::Section::Changes,
                    "composers" => crate::chrome::gallery::Section::Composers,
                    "controls" | "buttons" => crate::chrome::gallery::Section::Buttons,
                    _ => return Err(Error::Usage),
                });
            }
            "--sessions" => out.sessions = value.parse().map_err(|_| Error::Usage)?,
            "--follows" => out.follows = value.parse().map_err(|_| Error::Usage)?,
            "--replay" => out.replay = value.parse().map_err(|_| Error::Usage)?,
            "--summary-changes" => out.summary_changes = rate(value)?,
            "--events" => out.events = rate(value)?,
            "--screenshot" if !value.is_empty() => out.screenshot = Some(value.to_owned()),
            _ => return Err(Error::Usage),
        }
    }
    if ((out.screenshot.is_some() || out.phases.is_some()) && !out.auto)
        || (out.screenshot.is_some() && out.phases.is_some())
        || (out.gallery.is_some() && out.auto)
        || (out.feed && (out.gallery.is_some() || out.auto || out.browser))
        || (out.browser
            && (out.gallery.is_some() || out.auto || out.sessions == 0 || out.follows == 0))
    {
        return Err(Error::Usage);
    }
    Ok(Command::Showcase(out))
}

/// A rate: a number of events a second, not negative.
fn rate(text: &str) -> Result<f64, Error> {
    text.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.0)
        .ok_or(Error::Usage)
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
    fn local_open_requires_one_absolute_path() {
        assert!(matches!(
            ok(&["__local", "file", "/tmp/a"]),
            Command::Window(Launch::Editor(_))
        ));
        assert!(parse(&["__local", "file", "new", "/tmp/a"]).is_err());
        assert!(parse(&["__local", "file", "relative"]).is_err());
    }

    #[test]
    fn window_commands() {
        assert_eq!(
            ok(&["--isolated-workbench"]),
            Command::IsolatedWindow(Launch::Activate)
        );
        assert_eq!(
            ok(&["--isolated-workbench", "settings"]),
            Command::IsolatedWindow(Launch::Settings)
        );
        assert!(parse(&["--isolated-workbench", "sessions"]).is_err());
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
    fn a_monitor_names_its_pull_request() {
        let target = crate::monitor::Monitor::new("", "/src/ev", "example/ev", 42).expect("target");
        assert_eq!(
            ok(&[
                "monitor",
                "--root",
                "/src/ev",
                "--repo",
                "example/ev",
                "--number",
                "42"
            ]),
            Command::Window(Launch::Monitor(target))
        );
        // any order, and the `=` form; a remote root keeps its spelling.
        let remote =
            crate::monitor::Monitor::new("ssh:beta", "/srv/ev/", "Example/Ev", 7).expect("target");
        assert_eq!(remote.root(), "/srv/ev");
        assert_eq!(
            ok(&[
                "monitor",
                "--number=7",
                "--repo=Example/Ev",
                "--machine=ssh:beta",
                "--root=/srv/ev/"
            ]),
            Command::Window(Launch::Monitor(remote))
        );
    }

    #[test]
    fn a_monitor_refuses_an_incomplete_target() {
        let check = |args: &[&str]| assert!(parse(args).is_err(), "{args:?}");
        check(&["monitor"]);
        check(&["monitor", "--root", "/src/ev"]);
        check(&["monitor", "--root", "/src/ev", "--repo", "example/ev"]);
        check(&[
            "monitor",
            "--root",
            "/src/ev",
            "--repo",
            "example/ev",
            "--number",
        ]);
        check(&[
            "monitor",
            "--root",
            "/src/ev",
            "--repo",
            "example/ev",
            "--number",
            "x",
        ]);
        check(&[
            "monitor",
            "--root",
            "/src/ev",
            "--repo",
            "example/ev",
            "--number",
            "0",
        ]);
        check(&[
            "monitor",
            "--root",
            "src/ev",
            "--repo",
            "example/ev",
            "--number",
            "42",
        ]);
        // each part once, and no other flag.
        check(&[
            "monitor",
            "--root",
            "/src/ev",
            "--repo",
            "example/ev",
            "--number",
            "42",
            "--root",
            "/other",
        ]);
        check(&[
            "monitor",
            "--root",
            "/src/ev",
            "--repo",
            "example/ev",
            "--number",
            "42",
            "--name",
            "x",
        ]);
        // a monitoring window keeps no workbench, isolated or not.
        check(&[
            "--isolated-workbench",
            "monitor",
            "--root",
            "/src/ev",
            "--repo",
            "example/ev",
            "--number",
            "42",
        ]);
        // a refused target says why, then the usage.
        let error = parse(&[
            "monitor",
            "--root",
            "src/ev",
            "--repo",
            "example/ev",
            "--number",
            "42",
        ])
        .expect_err("relative root");
        assert!(
            error
                .to_string()
                .starts_with("the checkout root must be absolute"),
            "{error}"
        );
        assert!(error.to_string().ends_with(USAGE), "{error}");
    }

    #[test]
    fn simple_commands() {
        assert_eq!(ok(&["sessions"]), Command::Sessions);
        assert_eq!(ok(&["showcase"]), Command::Showcase(Showcase::default()));
        assert_eq!(ok(&["sound-test"]), Command::SoundTest);
        assert_eq!(ok(&["dictation-preview"]), Command::DictationPreview);
    }

    #[test]
    fn showcase_takes_its_numbers_and_the_scripted_run() {
        let Command::Showcase(show) = ok(&[
            "showcase",
            "--sessions",
            "50",
            "--summary-changes=10.5",
            "--follows",
            "2",
            "--events",
            "300",
            "--replay",
            "7",
            "--auto",
            "--screenshot",
            "/tmp/shots",
        ]) else {
            panic!("showcase");
        };
        assert_eq!((show.sessions, show.follows, show.replay), (50, 2, 7));
        assert!((show.summary_changes - 10.5).abs() < f64::EPSILON);
        assert!((show.events - 300.0).abs() < f64::EPSILON);
        assert!(show.auto);
        assert_eq!(show.screenshot.as_deref(), Some("/tmp/shots"));
        assert_eq!(
            ok(&["--auto-real", "--screenshot", "/tmp/real"]),
            Command::AutoReal {
                screenshot: "/tmp/real".into()
            }
        );
    }

    #[test]
    fn the_measured_phases_can_run_alone() {
        for (flag, prefix) in [("--phases", ""), ("--phases=side", "side")] {
            let Command::Showcase(show) = ok(&["showcase", "--auto", flag]) else {
                panic!("showcase");
            };
            assert_eq!(show.phases.as_deref(), Some(prefix));
            assert!(parse(&["showcase", flag]).is_err());
            assert!(parse(&["showcase", "--auto", flag, "--screenshot", "/tmp/x"]).is_err());
        }
        assert!(parse(&["showcase", "--auto", "--phases", "side"]).is_err());
    }

    #[test]
    fn gallery_sections_are_interactive_only() {
        use crate::chrome::gallery::Section;
        for (name, section) in [
            ("composers", Section::Composers),
            ("changes", Section::Changes),
            ("buttons", Section::Buttons),
            ("controls", Section::Buttons),
        ] {
            let Command::Showcase(show) = ok(&["showcase", "--gallery", name]) else {
                panic!("showcase");
            };
            assert_eq!(show.gallery, Some(section));
            assert!(parse(&["showcase", "--gallery", name, "--auto"]).is_err());
            assert!(parse(&["showcase", "--auto", "--gallery", name]).is_err());
        }
        assert!(parse(&["showcase", "--gallery", "unknown"]).is_err());
        assert!(parse(&["showcase", "--gallery"]).is_err());
    }

    #[test]
    fn the_feed_showcase_is_a_dedicated_interactive_world() {
        let Command::Showcase(show) = ok(&["showcase", "--feed"]) else {
            panic!("showcase");
        };
        assert!(show.feed);
        for flags in [
            &["--auto"][..],
            &["--browser"][..],
            &["--gallery", "changes"][..],
        ] {
            let mut args = vec!["showcase", "--feed"];
            args.extend_from_slice(flags);
            assert!(parse(&args).is_err(), "accepted {args:?}");
        }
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
            vec!["showcase", "--sessions"],
            vec!["showcase", "--sessions", "many"],
            vec!["showcase", "--events", "-3"],
            vec!["showcase", "--screenshot", "/tmp/x"],
            vec!["--auto-real"],
            vec![""],
            vec!["--help"],
            vec!["/tmp"],
        ] {
            assert_eq!(parse(&args), Err(Error::Usage), "{args:?}");
        }
        assert!(Error::Usage.to_string().starts_with("usage: ev-view"));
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
