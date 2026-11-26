//! A terminal tab against the real server (the router and the PTY of
//! `ev-server`, started in this process on a socket of a scratch
//! directory): a real shell computes what the test types, the window is
//! quit and a new one attaches to the same shell and shows its retained
//! screen, and closing the tab ends the shell on the server.
//!
//! The shell is a child of this process, and a login shell reads the
//! account's profile. The test therefore re-runs itself as a child
//! process with a scratch `HOME`, `EV_STATE`, `EV_HOME` and a plain
//! `SHELL=/bin/sh`, so nothing of the account is read or written. The
//! child holds the scenario; the parent only checks that it passed.
//!
//! This is its own test target, not a module of `desk`: it re-runs the
//! test binary as a child process by the exact name of its test
//! (`--exact`), and a module path would change that name; the child
//! also needs its own environment.

#[path = "desk/common/mod.rs"]
mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::Rig;
use ev_client::{Client, Endpoint};
use ev_desk::app::Setup;
use ev_desk::persist::Persist;
use ev_desk::record::Records;
use ev_host::{Key, Modifiers, code};
use ev_live::{ClientConfig, ClientSource, ClientTerminals, Config, Firehose, Params};

const CHILD: &str = "EV_TERMINAL_REAL_SERVER_SCRATCH";

#[test]
fn a_real_shell_survives_the_viewer_and_closing_the_tab_ends_it() {
    if let Ok(scratch) = std::env::var(CHILD) {
        scenario(&PathBuf::from(scratch));
        return;
    }
    // a short root: the server's socket must fit `sun_path`
    let real = std::fs::canonicalize("/tmp").expect("/tmp");
    let scratch = tempfile::Builder::new()
        .prefix("evt")
        .tempdir_in(real)
        .expect("scratch");
    let home = scratch.path().join("home");
    std::fs::create_dir_all(&home).expect("home");
    let output = std::process::Command::new(std::env::current_exe().expect("this test"))
        .args([
            "--exact",
            "a_real_shell_survives_the_viewer_and_closing_the_tab_ends_it",
            "--nocapture",
        ])
        .env(CHILD, scratch.path())
        .env("HOME", &home)
        .env("SHELL", "/bin/sh")
        .env("EV_STATE", scratch.path().join("state"))
        .env("EV_HOME", scratch.path().join("evhome"))
        .env("CODEX_HOME", scratch.path().join("codex"))
        .env_remove("ENV")
        .output()
        .expect("the child test");
    assert!(
        output.status.success(),
        "the scenario failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    // a filter that matched nothing also exits cleanly
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("1 passed"),
        "the child did not run the scenario"
    );
}

fn wait(what: &str, mut check: impl FnMut() -> bool) {
    let started = Instant::now();
    while !check() {
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "timed out: {what}"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A window over the real server, with records in `records`.
fn window(socket: &std::path::Path, records: &Records) -> Rig {
    let endpoint = Endpoint::Socket(socket.to_path_buf());
    let mut config = ClientConfig::new("viewer");
    config.local = endpoint.clone();
    config.list_interval = Duration::from_millis(100);
    let terminals = ClientTerminals::new(&config);
    let source = ClientSource::new(config);
    let (persist, restored) = Persist::open(records.clone()).expect("records");
    let mut setup = Setup::new(Arc::new(source));
    setup.config = Config {
        client: "viewer".into(),
        ..Config::default()
    };
    setup.persist = Some(persist);
    setup.restored = restored;
    setup.terminals = Some(Arc::new(terminals));
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 1,
        ..common::calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("the session is listed", |desk| !desk.sidebar().is_empty());
    rig
}

fn has(rig: &mut Rig, text: &str) -> bool {
    rig.desk().terms().shown_tab().is_some_and(|tab| {
        tab.snapshot()
            .lines()
            .any(|line| line.text.starts_with(text))
    })
}

fn scenario(scratch: &std::path::Path) {
    let state = scratch.join("state");
    let home = scratch.join("evhome");
    let work = scratch.join("work");
    for dir in [&home, &work] {
        std::fs::create_dir_all(dir).expect("dir");
    }
    // the server, on a runtime of its own thread
    let mut config = ev_server::Config::new(state.clone(), home, work.clone());
    config.tailscale = Some(false);
    let server = std::thread::spawn(move || {
        let runtime = tokio::runtime::Runtime::new().expect("runtime");
        runtime.block_on(ev_server::run(config))
    });
    let socket = state.join("ev.sock");
    let client = Client::new(Endpoint::Socket(socket.clone()), "probe");
    wait("the server", || client.info().is_ok());
    let id = format!("{:032x}", 7);
    client
        .create(&ev_client::Create {
            id: id.clone(),
            cwd: work.display().to_string(),
            provider: "codex".into(),
            model: "gpt-5.5".into(),
            permissions: "full-access".into(),
            ..ev_client::Create::default()
        })
        .expect("a session");
    let records = Records::new(scratch.join("view-state"));

    // the first window: open the session, start a shell, compute
    let terminal;
    {
        let mut rig = window(&socket, &records);
        let key = rig.desk().sidebar().key_at(0).expect("the session");
        rig.desk().open_session(&key);
        rig.nudge();
        rig.key(Key::char('`'), Modifiers::CTRL, code::BACKQUOTE);
        rig.settle("the shell is live", |desk| {
            desk.terms()
                .shown_tab()
                .is_some_and(|t| t.snapshot().status.is_live() && t.focused())
        });
        // start a fresh line even if the login prompt arrives after PTY echo
        rig.type_text(r#"printf '\nretained-%s\n' "$((6*7))""#);
        rig.enter(false);
        rig.settle("the shell's answer", |desk| {
            desk.terms().shown_tab().is_some_and(|t| {
                t.snapshot()
                    .lines()
                    .any(|l| l.text.starts_with("retained-42"))
            })
        });
        terminal = rig
            .desk()
            .terms()
            .shown_tab()
            .expect("shown")
            .id()
            .to_string();
        rig.desk().shutdown();
    }
    // the viewer is gone; the shell is not
    assert!(
        !client
            .terminal_info(&terminal)
            .expect("the terminal")
            .exited,
        "quitting the viewer leaves the shell running"
    );

    // the second window attaches to the same terminal by its id
    {
        let mut rig = window(&socket, &records);
        rig.settle("the same shell, with its screen", |desk| {
            desk.terms().shown_tab().is_some_and(|t| {
                &**t.id() == terminal.as_str()
                    && t.snapshot().status.is_live()
                    && t.snapshot()
                        .lines()
                        .any(|l| l.text.starts_with("retained-42"))
            })
        });
        assert!(has(&mut rig, "retained-42"));
        assert_eq!(rig.desk().terms().len(), 1, "no second shell was started");
        // closing the tab ends the shell on the server
        rig.cmd('w', code::W);
        rig.settle("the server answered the close", |desk| {
            desk.terms().is_empty() && desk.terms().closing() == 0
        });
        rig.desk().shutdown();
    }
    wait("the server forgot the terminal", || {
        client.terminal_info(&terminal).is_err()
    });
    let _ = client.shutdown();
    let _ = server.join();
}
