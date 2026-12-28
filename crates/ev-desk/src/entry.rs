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
//! The window is `app::Desk`; this module only builds its [`Setup`] for
//! each command and runs it (`window`, macOS only).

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
    #[cfg(target_os = "macos")]
    if let [flag, rest @ ..] = args
        && flag == "__handoff"
    {
        return handoff(rest);
    }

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
        Command::Window(launch) => window(&env, &paths, launch, false),
        Command::IsolatedWindow(launch) => window(&env, &paths, launch, true),
        Command::Sessions => sessions_command(&paths),
        Command::Dump { source, full } => dump_command(&paths, &source, full),
        Command::Perf(rest) => perf(&rest),
        Command::DumpHelp => 0,
        Command::Showcase(args) => showcase_command(&args),
        Command::AutoReal { screenshot } => auto_real(&env, &paths, &screenshot),
        Command::DictationPreview => dictation_preview(),
        Command::SoundTest => not_built("this window"),
    }
}

/// The installed CLI tries the application socket first, reaching the
/// running app without opening another GUI process in Launch Services.
#[cfg(target_os = "macos")]
fn handoff(args: &[String]) -> u8 {
    let launch = match cli::parse(args) {
        Ok(Command::Window(launch)) => launch,
        Ok(_) => return 3,
        Err(error) => {
            eprintln!("{error}");
            return 2;
        }
    };
    let env = match Env::from_process() {
        Ok(env) => env,
        Err(error) => return fail(&error),
    };
    let identity = match Identity::from_env(&env) {
        Ok(identity) => identity,
        Err(error) => return fail(&error),
    };
    let identity = match &launch {
        Launch::Monitor(target) => identity.monitor(target),
        Launch::Editor(_) => identity.local(),
        _ => identity,
    };
    match Instance::running(&identity) {
        Ok(None) => 3,
        Ok(Some(other)) => match other.send(launch.into()) {
            Ok(()) => 0,
            Err(error) => fail(&error),
        },
        Err(error) => fail(&error),
    }
}

/// Hidden: `EV_DESK_WINDOW=WIDTHxHEIGHT` opens the window at exactly that
/// content size in logical pixels, so paired captures against the old
/// viewer compare equal sizes. Anything else, or a size under 100, is
/// ignored.
pub fn window_size(value: Option<&str>) -> Option<(f32, f32)> {
    let (width, height) = value?.split_once('x')?;
    let (width, height) = (width.parse::<u16>().ok()?, height.parse::<u16>().ok()?);
    (width >= 100 && height >= 100).then_some((f32::from(width), f32::from(height)))
}

fn fail(error: &dyn std::fmt::Display) -> u8 {
    eprintln!("ev-view: {error}");
    1
}

fn not_built(what: &str) -> u8 {
    eprintln!("ev-view: the window is not built yet ({what})");
    2
}

#[cfg(target_os = "macos")]
fn dictation_preview() -> u8 {
    crate::dictation::preview()
}

#[cfg(not(target_os = "macos"))]
fn dictation_preview() -> u8 {
    eprintln!("ev-view: dictation preview needs macOS");
    2
}

/// Writes to stdout and ignores a closed pipe, as `| head` closes it.
fn write_out(text: &str) {
    let _ = std::io::stdout().lock().write_all(text.as_bytes());
}

fn window(env: &Env, paths: &Paths, launch: Launch, isolated: bool) -> u8 {
    let launch = if let Launch::Review(root) = launch {
        match std::path::absolute(&root) {
            Ok(path) => match path.into_os_string().into_string() {
                Ok(path) => Launch::Review(path),
                Err(_) => return fail(&"the repository path must be UTF-8"),
            },
            Err(error) => return fail(&format!("cannot resolve {root}: {error}")),
        }
    } else {
        launch
    };
    let identity = match Identity::from_env(env) {
        Ok(identity) => identity,
        Err(error) => return fail(&format!("{}: {error}", paths.state.display())),
    };
    let identity = match &launch {
        Launch::Monitor(target) => identity.monitor(target),
        Launch::Editor(_) => identity.local(),
        _ if isolated => identity.isolated(),
        _ => identity,
    };
    match Instance::acquire(&identity) {
        Err(error) => fail(&error),
        Ok(Role::Other(other)) => match other.send(launch.into()) {
            Ok(()) => 0,
            Err(error) => fail(&error),
        },
        Ok(Role::Owner(owner)) => run_window(owner, env, launch, isolated),
    }
}

/// Opens the window on the server of `$EV_STATE` and runs it until the
/// user quits. A second launch's requests reach the window through the
/// instance owner. Dropping `owner` removes the instance's socket and
/// releases its lock.
#[cfg(target_os = "macos")]
fn run_window(owner: Owner, env: &Env, launch: Launch, isolated: bool) -> u8 {
    if let Launch::Editor(target) = &launch {
        let mut setup = standalone_setup(target, env);
        setup.owner = Some(owner);
        crate::window::run(setup, None, None);
    }
    // the installed app's own launch starts the server it reads; only
    // the instance owner does, as a second launch hands off and exits
    crate::bootstrap::start(&env.paths().panic_log());
    // a monitoring window hosts no dictation: it reads one pull request.
    let dictation = keeps_workbench(&launch);
    let mut setup = match real_setup(env, Some(owner), launch, isolated) {
        Ok(setup) => setup,
        Err(error) => return workbench_startup_failure(&error),
    };
    if dictation {
        setup.dictation = Some(crate::dictation::Host::native());
    }
    #[cfg(feature = "perf")]
    let script = crate::scroll_run::script();
    #[cfg(not(feature = "perf"))]
    let script = None;
    crate::window::run(setup, script, None)
}

#[cfg(not(target_os = "macos"))]
fn run_window(owner: Owner, env: &Env, _launch: Launch, isolated: bool) -> u8 {
    if isolated && let Err(error) = open_workbench(&workbench_records(env, true)) {
        return fail(&error);
    }
    drop(owner);
    eprintln!("ev-view: the window needs macOS");
    2
}

#[cfg(target_os = "macos")]
fn standalone_setup(target: &crate::local::Open, env: &Env) -> crate::app::Setup {
    let mut setup = crate::local::setup(target);
    // read the viewer's shortcuts without opening a workbench or naming writable settings.
    setup.keys = load_keys(&workbench_records(env, false).shortcuts());
    setup
}

#[cfg(target_os = "macos")]
fn load_keys(path: &std::path::Path) -> crate::keys::Keys {
    use crate::shortcuts::Keymap;

    // a bad shortcuts file keeps the defaults; the settings page will show why when it exists.
    let bytes = std::fs::read(path).ok();
    let keymap = Keymap::decode(bytes.as_deref()).unwrap_or_else(|error| {
        eprintln!("ev-view: {}: {error}", path.display());
        Keymap::defaults()
    });
    crate::keys::Keys::new(keymap)
}

/// The setup of the window on the real server: the client source over
/// the server's socket, the records, and the viewer's own settings.
#[cfg(target_os = "macos")]
pub(crate) fn real_setup(
    env: &Env,
    owner: Option<Owner>,
    launch: Launch,
    isolated: bool,
) -> std::io::Result<crate::app::Setup> {
    use std::sync::Arc;

    use ev_live::{ClientConfig, ClientSource, Config};

    use crate::app::Setup;
    use crate::persist::Restored;

    let paths = env.paths();
    let client = ev_client::new_client_id("ev-desk");
    let config = ClientConfig::new(client.clone()).socket(paths.socket.clone());
    let terminals = ev_live::ClientTerminals::new(&config);
    let source = ClientSource::new(config);
    let mut setup = Setup::new(Arc::new(source));
    setup.terminals = Some(Arc::new(terminals));
    setup.config = Config {
        client: client.into(),
        ..Config::default()
    };
    // a monitoring window is an instance of its own that keeps no
    // workbench: it opens neither the shared nor the isolated writer, and
    // names no settings file, so it cannot change them.
    if keeps_workbench(&launch) {
        let records = workbench_records(env, isolated);
        let restored = open_workbench(&records);
        match restored {
            Ok((persist, restored)) => {
                setup.persist = Some(persist);
                setup.restored = restored;
            }
            Err(error) if isolated => return Err(error),
            Err(error) => {
                eprintln!(
                    "ev-view: cannot keep records in {}: {error}",
                    paths.state.display()
                );
                setup.restored = Restored::empty();
            }
        }
        let shortcuts = records.shortcuts();
        setup.keys = load_keys(&shortcuts);
        setup.files = crate::settings::Files {
            settings: Some(paths.settings.clone()),
            shortcuts: Some(shortcuts),
        };
    }
    setup.owner = owner;
    setup.launch = launch;
    Ok(setup)
}

/// Whether a window keeps the workbench: its presentation records, its
/// settings files, and its dictation host. A monitoring window keeps none of
/// them; it draws one pull request and writes nothing.
#[cfg(target_os = "macos")]
fn keeps_workbench(launch: &Launch) -> bool {
    !matches!(launch, Launch::Monitor(_))
}

fn workbench_records(env: &Env, isolated: bool) -> crate::record::Records {
    let records = crate::record::Records::new(env.paths().state);
    if isolated {
        records.isolated()
    } else {
        records
    }
}

fn open_workbench(
    records: &crate::record::Records,
) -> std::io::Result<(crate::persist::Persist, crate::persist::Restored)> {
    std::thread::scope(|scope| {
        scope
            .spawn(|| crate::persist::Persist::open(records.clone()))
            .join()
            .expect("persistence restore worker")
    })
}

#[cfg(target_os = "macos")]
fn workbench_startup_failure(error: &std::io::Error) -> u8 {
    use objc2::MainThreadMarker;
    use objc2_app_kit::{
        NSAlert, NSApplication, NSApplicationActivationPolicy, NSModalPanelWindowLevel,
    };
    use objc2_foundation::NSString;
    use std::io::IsTerminal;

    if !std::io::stderr().is_terminal()
        && let Some(mtm) = MainThreadMarker::new()
    {
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Regular);
        app.finishLaunching();
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str("Cannot open isolated workbench"));
        alert.setInformativeText(&NSString::from_str(&error.to_string()));
        // the other viewer can still be frontmost.
        alert.window().setLevel(NSModalPanelWindowLevel);
        alert.runModal();
    }
    fail(error)
}

/// `showcase`: the window on the firehose, or its scripted run.
#[cfg(target_os = "macos")]
fn showcase_command(args: &cli::Showcase) -> u8 {
    #[cfg(feature = "perf")]
    if let Ok(mode) = std::env::var("EV_DESK_BROWSER_MEASURE") {
        return crate::browser_run::run(args, &mode);
    }
    #[cfg(feature = "perf")]
    if let Ok(capture) = std::env::var("EV_DESK_RESIZE_MEASURE") {
        return match capture.as_str() {
            "on" => crate::resize_run::run(args, true),
            "off" => crate::resize_run::run(args, false),
            _ => {
                eprintln!("EV_DESK_RESIZE_MEASURE expects on or off");
                2
            }
        };
    }
    #[cfg(feature = "perf")]
    if let Ok(capture) = std::env::var("EV_DESK_SELECTION_MEASURE") {
        return match capture.as_str() {
            "on" => crate::selection_run::run(args, true),
            "off" => crate::selection_run::run(args, false),
            _ => {
                eprintln!("EV_DESK_SELECTION_MEASURE expects on or off");
                2
            }
        };
    }
    if args.auto {
        return crate::auto::run(args);
    }
    if args.feed {
        crate::window::run(crate::feed_gallery::setup(), None, None);
    }
    let mut params = crate::showcase::params(args);
    if args.gallery.is_some() {
        params.sessions = 0;
        params.summary_changes_per_sec = 0.0;
        params.events_per_sec = 0.0;
    }
    let (mut setup, _firehose) = crate::showcase::setup(params, args.follows);
    setup.gallery = args.gallery;
    {
        setup.browser_url = args.browser.then(|| ev_host::BROWSER_BLANK_URL.to_owned());
    }
    crate::window::run(setup, None, None)
}

#[cfg(not(target_os = "macos"))]
fn showcase_command(_: &cli::Showcase) -> u8 {
    eprintln!("ev-view: the window needs macOS");
    2
}

/// The hidden `--auto-real`: opens the first session the server lists,
/// waits for it to be live, takes a screenshot and exits.
#[cfg(target_os = "macos")]
fn auto_real(env: &Env, paths: &Paths, screenshot: &str) -> u8 {
    let identity = match Identity::from_env(env) {
        Ok(identity) => identity,
        Err(error) => return fail(&format!("{}: {error}", paths.state.display())),
    };
    match Instance::acquire(&identity) {
        Err(error) => fail(&error),
        Ok(Role::Other(_)) => fail(&"another viewer owns this EV_STATE"),
        Ok(Role::Owner(owner)) => match real_setup(env, Some(owner), Launch::Activate, false) {
            Ok(setup) => crate::auto::run_real(setup, screenshot),
            Err(error) => fail(&error),
        },
    }
}

#[cfg(not(target_os = "macos"))]
fn auto_real(_: &Env, _: &Paths, _: &str) -> u8 {
    eprintln!("ev-view: the window needs macOS");
    2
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
    use ev_gauge::Case;

    let (baseline, rest) = split_baseline(args);
    let sets: [&[Case]; 9] = [
        ev_draw::perf::CASES,
        ev_ui::perf::CASES,
        ev_ui::perf_surface::CASES,
        #[cfg(target_os = "macos")]
        ev_ui::perf_window::CASES,
        #[cfg(not(target_os = "macos"))]
        &[],
        ev_live::perf::CASES,
        crate::perf::CASES,
        crate::perf::REVIEW_CASES,
        crate::review::stack_perf::CASES,
        crate::review::stack_perf::ARRIVAL_CASES,
    ];
    // `Case` is plain data: the harness takes one slice, so the sets are
    // joined by copying their fields
    let cases: Vec<Case> = sets
        .iter()
        .flat_map(|set| set.iter())
        .map(|c| Case {
            name: c.name,
            budget: c.budget,
            run: c.run,
            zero_alloc: c.zero_alloc,
            report_only: c.report_only,
        })
        .collect();
    ev_gauge::main(&cases, &baseline, &rest)
}

#[cfg(not(feature = "perf"))]
fn perf(_: &[String]) -> u8 {
    eprintln!("ev-view: no perf cases are registered: build with --features perf");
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
    fn the_window_size_comes_from_width_x_height() {
        assert_eq!(window_size(Some("1440x900")), Some((1440.0, 900.0)));
        assert_eq!(window_size(Some("820x900")), Some((820.0, 900.0)));
        for bad in ["", "1440", "1440x", "x900", "50x900", "axb", "1440x900x2"] {
            assert_eq!(window_size(Some(bad)), None, "{bad}");
        }
        assert_eq!(window_size(None), None);
    }

    /// A viewer environment under one directory, as `Env::from_map` reads
    /// one from the process.
    #[cfg(target_os = "macos")]
    fn env(root: &std::path::Path) -> Env {
        Env {
            home: root.join("home"),
            state: root.join("state"),
            config: root.join("ev"),
            codex: root.join("codex"),
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_monitoring_window_keeps_no_workbench() {
        let dir = tempfile::tempdir().unwrap();
        let target = crate::monitor::Monitor::new("", "/src/ev", "example/ev", 42).expect("target");
        let setup =
            real_setup(&env(dir.path()), None, Launch::Monitor(target), false).expect("setup");
        assert!(!keeps_workbench(&setup.launch));
        // neither the shared nor the isolated workbench writer is opened.
        assert!(setup.persist.is_none());
        // with no settings file named, the page cannot change settings.
        assert!(setup.files.settings.is_none());
        assert!(setup.files.shortcuts.is_none());
        assert!(setup.restored.tabs.is_empty(), "a monitor restores no tabs");
        // and nothing of the workbench was created on the way.
        let state = dir.path().join("state");
        for name in [
            "view-workbench",
            "view-workbench-v2",
            "view-layout.json",
            "view-shortcuts.json",
        ] {
            assert!(!state.join(name).exists(), "{name} must not exist");
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_standalone_editor_reads_shortcuts_without_opening_a_workbench() {
        use crate::shortcuts::Chord;

        let dir = tempfile::tempdir().unwrap();
        let env = env(dir.path());
        let state = env.paths().state;
        std::fs::create_dir(&state).unwrap();
        let shortcuts = state.join("view-shortcuts.json");
        let remap = r#"{"app.inspector":null,"app.file_preview":"cmd-r"}"#;
        std::fs::write(&shortcuts, remap).unwrap();
        let target = crate::local::Open {
            path: "/workspace/report.html".into(),
            kind: crate::local::Kind::File,
        };
        let setup = standalone_setup(&target, &env);
        let preview = setup.keys.keymap().binding("app.file_preview").unwrap();
        assert_eq!(preview.chord, Some(Chord::parse("cmd-r").unwrap()));
        assert!(setup.persist.is_none());
        assert!(setup.files.shortcuts.is_none());
        assert!(setup.files.settings.is_none());
        assert_eq!(std::fs::read_to_string(&shortcuts).unwrap(), remap);
        assert_eq!(std::fs::read_dir(state).unwrap().count(), 1);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_workbench_window_still_keeps_its_records() {
        let dir = tempfile::tempdir().unwrap();
        let setup = real_setup(&env(dir.path()), None, Launch::Activate, false).expect("setup");
        assert!(keeps_workbench(&setup.launch));
        assert!(setup.persist.is_some());
        assert_eq!(
            setup.files.settings,
            Some(dir.path().join("ev/settings.json"))
        );
        assert_eq!(
            setup.files.shortcuts,
            Some(dir.path().join("state/view-shortcuts.json"))
        );
    }
}
