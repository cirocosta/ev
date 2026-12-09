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
pub const USAGE: &str = "usage: ev-view [--isolated-workbench [open [--local] SESSION | review [DIRECTORY] | settings]]\n       ev-view [open [--local] SESSION | review [DIRECTORY] | settings | monitor --root DIR --repo OWNER/NAME --number N [--machine NAME] | sessions | dump [--full] FILE | dump [--full] --live SESSION | sound-test | dictation-preview [--capture DIR] | showcase [--gallery composers|controls|changes|home | --browser] [--window WxH] [--sessions N] [--summary-changes N] [--follows N] [--events N] [--replay N] [--auto [--screenshot DIR] [--layout DIR] [--guides LIST] [--only POSE,...] | --measure selection [--trace] [--stay] [--edge top] [--mail hold|deliver] [--persist hold|write] | --measure resize [--trace] [--stay] [--trial settled|continuous]] | perf ...]";

/// The usage of `dump`, printed by `dump --help` and after a bad `dump`.
pub const DUMP_USAGE: &str = "usage: ev-view dump [--full] FILE\n       ev-view dump [--full] --live SESSION\n\n--full  Preserve visible multiline text (not private replay, reasoning or recalled facts).\n        Attachments are counted, not exported. Visible text is not redacted.\n--      End options before a literal filename or session.";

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
    /// Show the Browser next to the synthetic feed.
    pub browser: bool,
    /// The window's content size at start, in logical pixels.
    pub window: Option<(f32, f32)>,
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
    /// With `auto`: where each pose's laid-out tree goes, as JSON.
    pub layout: Option<String>,
    /// With `auto`: the layout guides painted over each pose.
    pub guides: Option<ev_ui::Guides>,
    /// With `auto`: take only the poses whose names contain one of these
    /// fragments, and skip the measured phases. Empty takes every pose.
    pub only: Vec<String>,
    /// A native timing run in place of the showcase.
    pub measure: Option<Measure>,
}

/// `showcase --measure`: a native timing run in place of the showcase, in
/// a build with the `perf` feature.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Measure {
    /// `selection`: a selection drag across history beside a streaming pane.
    Selection(SelectionMeasure),
    /// `resize`: a native window-edge resize with a live feed.
    Resize(ResizeMeasure),
}

/// The options of `--measure resize`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ResizeMeasure {
    /// `--trace`: record the detailed draw trace, not only frame timing.
    pub trace: bool,
    /// `--stay`: leave the window open after the report.
    pub stay: bool,
    /// `--trial continuous`: track a held gesture instead of the settled
    /// size (`--trial settled`, the default).
    pub continuous: bool,
}

/// The options of `--measure selection`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SelectionMeasure {
    /// `--trace`: match each painted selection to its Metal presentation.
    pub trace: bool,
    /// `--stay`: leave the window open after the report.
    pub stay: bool,
    /// `--edge top`: start lower and hold the pointer above the feed.
    pub edge: bool,
    /// `--mail hold|deliver`: stage a hidden file tab, whose file arrives
    /// during the drag with `deliver` (`Some(true)`).
    pub mail: Option<bool>,
    /// `--persist hold|write`: seed private records, whose draft changes
    /// during the drag with `write` (`Some(true)`).
    pub persist: Option<bool>,
}

impl Default for Showcase {
    fn default() -> Self {
        Self {
            gallery: None,
            browser: false,
            window: None,
            sessions: 5_000,
            summary_changes: 2_000.0,
            follows: 4,
            events: 2_000.0,
            replay: 20_000,
            auto: false,
            screenshot: None,
            layout: None,
            guides: None,
            only: Vec::new(),
            measure: None,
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
    DictationPreview {
        /// Where PNGs of the overlay's own layer go, one per state.
        capture: Option<String>,
    },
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
        ["--isolated-workbench", "monitor", ..] => Err(Error::Usage),
        ["--isolated-workbench", rest @ ..] if !rest.contains(&"--isolated-workbench") => {
            match parse(rest)? {
                Command::Window(launch) => Ok(Command::IsolatedWindow(launch)),
                _ => Err(Error::Usage),
            }
        }
        [] => Ok(Command::Window(Launch::Activate)),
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
        ["dictation-preview"] => Ok(Command::DictationPreview { capture: None }),
        ["dictation-preview", "--capture", dir] if !dir.is_empty() => {
            Ok(Command::DictationPreview {
                capture: Some((*dir).to_owned()),
            })
        }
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
    let mut measure = MeasureFlags::default();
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
        if flag == "--trace" && inline.is_none() {
            measure.trace = true;
            continue;
        }
        if flag == "--stay" && inline.is_none() {
            measure.stay = true;
            continue;
        }
        let value = inline.or_else(|| words.next()).ok_or(Error::Usage)?;
        match flag {
            "--gallery" => {
                out.gallery = Some(match value {
                    "changes" => crate::chrome::gallery::Section::Changes,
                    "home" => crate::chrome::gallery::Section::Home,
                    "composers" => crate::chrome::gallery::Section::Composers,
                    "controls" | "buttons" => crate::chrome::gallery::Section::Buttons,
                    _ => return Err(Error::Usage),
                });
            }
            "--window" => out.window = Some(window_size(value)?),
            "--sessions" => out.sessions = value.parse().map_err(|_| Error::Usage)?,
            "--follows" => out.follows = value.parse().map_err(|_| Error::Usage)?,
            "--replay" => out.replay = value.parse().map_err(|_| Error::Usage)?,
            "--summary-changes" => out.summary_changes = rate(value)?,
            "--events" => out.events = rate(value)?,
            "--screenshot" if !value.is_empty() => out.screenshot = Some(value.to_owned()),
            "--layout" if !value.is_empty() => out.layout = Some(value.to_owned()),
            "--guides" => out.guides = Some(ev_ui::Guides::parse(value).ok_or(Error::Usage)?),
            "--only" => {
                out.only = value
                    .split(',')
                    .map(str::trim)
                    .filter(|fragment| !fragment.is_empty())
                    .map(str::to_owned)
                    .collect();
                if out.only.is_empty() {
                    return Err(Error::Usage);
                }
            }
            "--measure" => measure.name = Some(value),
            "--edge" if value == "top" => measure.edge = true,
            "--mail" => measure.mail = Some(choice(value, "hold", "deliver")?),
            "--persist" => measure.persist = Some(choice(value, "hold", "write")?),
            "--trial" => measure.trial = Some(choice(value, "settled", "continuous")?),
            _ => return Err(Error::Usage),
        }
    }
    out.measure = measure.run()?;
    let captures = out.screenshot.is_some()
        || out.layout.is_some()
        || out.guides.is_some()
        || !out.only.is_empty();
    if (captures && !out.auto)
        || (out.measure.is_some() && (out.auto || out.gallery.is_some()))
        || (out.gallery.is_some() && out.auto)
        || (out.browser
            && (out.gallery.is_some() || out.auto || out.sessions == 0 || out.follows == 0))
    {
        return Err(Error::Usage);
    }
    Ok(Command::Showcase(out))
}

/// The `--measure` flags of `showcase` as given, before they are checked
/// against the run they belong to.
#[derive(Default)]
struct MeasureFlags<'a> {
    name: Option<&'a str>,
    trace: bool,
    stay: bool,
    edge: bool,
    mail: Option<bool>,
    persist: Option<bool>,
    trial: Option<bool>,
}

impl MeasureFlags<'_> {
    /// The run they ask for: `None` without `--measure`, and a usage error
    /// for an option without `--measure` or of another run.
    fn run(self) -> Result<Option<Measure>, Error> {
        let selection = self.edge || self.mail.is_some() || self.persist.is_some();
        let resize = self.trial.is_some();
        match self.name {
            None if self.trace || self.stay || selection || resize => Err(Error::Usage),
            None => Ok(None),
            Some("selection") if !resize => Ok(Some(Measure::Selection(SelectionMeasure {
                trace: self.trace,
                stay: self.stay,
                edge: self.edge,
                mail: self.mail,
                persist: self.persist,
            }))),
            Some("resize") if !selection => Ok(Some(Measure::Resize(ResizeMeasure {
                trace: self.trace,
                stay: self.stay,
                continuous: self.trial.unwrap_or(false),
            }))),
            Some(_) => Err(Error::Usage),
        }
    }
}

/// One of two named values: `off` is false and `on` is true.
fn choice(value: &str, off: &str, on: &str) -> Result<bool, Error> {
    if value == off {
        Ok(false)
    } else if value == on {
        Ok(true)
    } else {
        Err(Error::Usage)
    }
}

/// A window size as `WIDTHxHEIGHT` in logical pixels, each at least 100,
/// so paired captures against the old viewer compare equal sizes.
fn window_size(text: &str) -> Result<(f32, f32), Error> {
    let (width, height) = text.split_once('x').ok_or(Error::Usage)?;
    match (width.parse::<u16>(), height.parse::<u16>()) {
        (Ok(width), Ok(height)) if width >= 100 && height >= 100 => {
            Ok((f32::from(width), f32::from(height)))
        }
        _ => Err(Error::Usage),
    }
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
        assert_eq!(
            ok(&["dictation-preview"]),
            Command::DictationPreview { capture: None }
        );
        assert_eq!(
            ok(&["dictation-preview", "--capture", "/tmp/capsule"]),
            Command::DictationPreview {
                capture: Some("/tmp/capsule".into())
            }
        );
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
            (show.layout, show.guides, show.only),
            (None, None, Vec::<String>::new())
        );
        assert_eq!(
            ok(&["--auto-real", "--screenshot", "/tmp/real"]),
            Command::AutoReal {
                screenshot: "/tmp/real".into()
            }
        );
    }

    #[test]
    fn showcase_takes_the_capture_options_of_the_scripted_run() {
        let Command::Showcase(show) = ok(&[
            "showcase",
            "--auto",
            "--layout",
            "/tmp/dumps",
            "--guides=padding,gaps",
            "--only",
            "dense-feed, 64-details-idle-light,",
        ]) else {
            panic!("showcase");
        };
        assert_eq!(show.layout.as_deref(), Some("/tmp/dumps"));
        assert_eq!(
            show.guides,
            Some(ev_ui::Guides::PADDING | ev_ui::Guides::GAPS)
        );
        assert_eq!(show.only, ["dense-feed", "64-details-idle-light"]);
        for args in [
            vec!["showcase", "--layout", "/tmp/dumps"],
            vec!["showcase", "--guides", "1"],
            vec!["showcase", "--only", "dense-feed"],
            vec!["showcase", "--auto", "--layout="],
            vec!["showcase", "--auto", "--guides", "margins"],
            vec!["showcase", "--auto", "--only", ","],
            vec!["showcase", "--auto", "--only"],
        ] {
            assert_eq!(parse(&args), Err(Error::Usage), "{args:?}");
        }
    }

    #[test]
    fn showcase_opens_its_window_at_width_x_height() {
        for (size, expected) in [("1440x900", (1440.0, 900.0)), ("820x900", (820.0, 900.0))] {
            let Command::Showcase(show) = ok(&["showcase", "--window", size]) else {
                panic!("showcase");
            };
            assert_eq!(show.window, Some(expected));
        }
        let Command::Showcase(show) = ok(&["showcase", "--auto", "--window=1100x700"]) else {
            panic!("showcase");
        };
        assert_eq!(show.window, Some((1100.0, 700.0)));
        for bad in ["", "1440", "1440x", "x900", "50x900", "axb", "1440x900x2"] {
            assert_eq!(
                parse(&["showcase", "--window", bad]),
                Err(Error::Usage),
                "{bad}"
            );
        }
    }

    fn measure_of(args: &[&str]) -> Option<Measure> {
        let Command::Showcase(show) = ok(args) else {
            panic!("showcase");
        };
        show.measure
    }

    #[test]
    fn showcase_takes_the_selection_measurement() {
        assert_eq!(measure_of(&["showcase"]), None);
        assert_eq!(
            measure_of(&["showcase", "--measure", "selection"]),
            Some(Measure::Selection(SelectionMeasure::default()))
        );
        assert_eq!(
            measure_of(&[
                "showcase",
                "--measure=selection",
                "--trace",
                "--stay",
                "--edge",
                "top",
            ]),
            Some(Measure::Selection(SelectionMeasure {
                trace: true,
                stay: true,
                edge: true,
                ..SelectionMeasure::default()
            }))
        );
        assert_eq!(
            measure_of(&[
                "showcase",
                "--mail=deliver",
                "--persist",
                "hold",
                "--measure",
                "selection",
            ]),
            Some(Measure::Selection(SelectionMeasure {
                mail: Some(true),
                persist: Some(false),
                ..SelectionMeasure::default()
            }))
        );
        assert_eq!(
            measure_of(&["showcase", "--measure", "selection", "--mail", "hold"]),
            Some(Measure::Selection(SelectionMeasure {
                mail: Some(false),
                ..SelectionMeasure::default()
            }))
        );
        for args in [
            vec!["showcase", "--measure"],
            vec!["showcase", "--measure", "scroll"],
            vec!["showcase", "--trace"],
            vec!["showcase", "--stay"],
            vec!["showcase", "--edge", "top"],
            vec!["showcase", "--mail", "deliver"],
            vec!["showcase", "--persist", "write"],
            vec!["showcase", "--measure", "selection", "--trace=on"],
            vec!["showcase", "--measure", "selection", "--edge", "bottom"],
            vec!["showcase", "--measure", "selection", "--mail", "send"],
            vec!["showcase", "--measure", "selection", "--persist", "on"],
            vec!["showcase", "--measure", "selection", "--auto"],
            vec!["showcase", "--measure", "selection", "--gallery", "home"],
            vec!["showcase", "--measure", "selection", "--trial", "settled"],
        ] {
            assert_eq!(parse(&args), Err(Error::Usage), "{args:?}");
        }
    }

    #[test]
    fn showcase_takes_the_resize_measurement() {
        assert_eq!(
            measure_of(&["showcase", "--measure", "resize"]),
            Some(Measure::Resize(ResizeMeasure::default()))
        );
        assert_eq!(
            measure_of(&["showcase", "--measure", "resize", "--trial", "settled"]),
            Some(Measure::Resize(ResizeMeasure::default()))
        );
        assert_eq!(
            measure_of(&[
                "showcase",
                "--window",
                "1000x650",
                "--trial=continuous",
                "--trace",
                "--stay",
                "--measure=resize",
            ]),
            Some(Measure::Resize(ResizeMeasure {
                trace: true,
                stay: true,
                continuous: true,
            }))
        );
        for args in [
            vec!["showcase", "--trial", "continuous"],
            vec!["showcase", "--measure", "resize", "--trial", "held"],
            vec!["showcase", "--measure", "resize", "--edge", "top"],
            vec!["showcase", "--measure", "resize", "--mail", "hold"],
            vec!["showcase", "--measure", "resize", "--persist", "write"],
            vec!["showcase", "--measure", "resize", "--auto"],
        ] {
            assert_eq!(parse(&args), Err(Error::Usage), "{args:?}");
        }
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
            vec!["dictation-preview", "x"],
            vec!["dictation-preview", "--capture"],
            vec!["dictation-preview", "--capture", ""],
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
