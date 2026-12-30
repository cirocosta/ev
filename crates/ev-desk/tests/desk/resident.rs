//! A workbench remains available to Dock reopen and subsequent launches.

use crate::common::{Rig, calm, rest::assert_rests, wakes::Notifications};
use ev_desk::{
    instance::{Identity, Instance, Role},
    settings::Files,
    showcase,
};
use ev_host::{Command, Event, Window, code};

struct World {
    _dir: tempfile::TempDir,
    rig: Rig,
    wakes: Notifications,
    identity: Identity,
}

fn world() -> World {
    let dir = tempfile::tempdir().expect("scratch");
    let path = dir.path().join("settings.json");
    std::fs::write(&path, br#"{"dictation":true}"#).expect("settings");
    let identity = Identity::new(
        &dir.path().join("ev.sock"),
        &path,
        &dir.path().join("codex"),
        dir.path(),
    )
    .expect("identity");
    let Role::Owner(owner) = Instance::acquire(&identity).expect("acquire") else {
        panic!("fresh owner");
    };
    let shortcuts = dir.path().join("view-shortcuts.json");
    std::fs::write(
        &shortcuts,
        br#"{"app.settings":"cmd-u","app.assistant_panel":"cmd-y"}"#,
    )
    .expect("shortcuts");
    let (mut setup, firehose) = showcase::setup(calm(), 1);
    setup.owner = Some(owner);
    setup.files = Files {
        settings: Some(path),
        shortcuts: Some(shortcuts),
    };
    setup.resident = true;
    let wakes = Notifications::new();
    let mut rig = Rig::with_setup_wakes(setup, firehose, Some(&wakes));
    rig.ready();
    World {
        _dir: dir,
        rig,
        wakes,
        identity,
    }
}

impl World {
    fn open_settings(&mut self) {
        let before = self.rig.desk().settings_consumed();
        self.rig.cmd(',', code::COMMA);
        self.wakes
            .until(&mut self.rig, "settings and shortcuts", |d| {
                d.settings_consumed() >= before + 2 && !d.settings_busy()
            });
    }
}

#[test]
fn close_keeps_the_owner_and_reopen_restores_the_window() {
    let mut w = world();
    w.rig.send(Event::CloseRequested);
    w.rig.pump();
    assert!(
        !w.rig.script.host().quit_called,
        "ordinary close keeps the workbench available"
    );
    assert!(
        !w.rig
            .script
            .host()
            .script_window(w.rig.window)
            .expect("retained")
            .is_visible()
    );
    assert!(matches!(
        Instance::acquire(&w.identity).expect("second launch"),
        Role::Other(_)
    ));
    assert_rests(&mut w.rig, "hidden window drained");
    assert_eq!(w.rig.pump(), 0, "stable hidden window schedules no frames");
    w.rig.script.command(Command::Reopen);
    w.rig.pump();
    assert!(
        w.rig
            .script
            .host()
            .script_window(w.rig.window)
            .expect("retained")
            .is_visible()
    );
    w.rig.cmd('q', code::Q);
    w.rig.pump();
    assert!(w.rig.script.host().quit_called);
    assert!(matches!(
        Instance::acquire(&w.identity).expect("released owner"),
        Role::Owner(_)
    ));
}

#[test]
fn workbench_close_still_protects_unsaved_settings() {
    let mut w = world();
    w.open_settings();
    w.rig.click_label("Notification sounds switch");
    w.rig.send(Event::CloseRequested);
    w.rig.pump();
    assert!(!w.rig.script.host().quit_called);
    assert!(
        w.rig
            .script
            .host()
            .script_window(w.rig.window)
            .expect("retained")
            .is_visible()
    );
    assert!(w.rig.rect_of("Keep editing").is_some());
}

#[test]
fn old_settings_allow_editing_and_preserve_active_shortcuts() {
    let mut w = world();
    w.open_settings();
    assert!(w.rig.rect_of("System-wide dictation switch").is_none());
    w.rig.click_label("Notification sounds switch");
    assert!(w.rig.desk().settings_dirty());
    w.rig.click_label("Save changes");
    w.wakes.until(&mut w.rig, "saved", |d| !d.settings_dirty());
    w.rig
        .key(ev_host::Key::Escape, ev_host::Modifiers::NONE, code::ESCAPE);
    assert!(!w.rig.desk().settings_open());
    w.rig.cmd('u', code::U);
    assert!(w.rig.desk().settings_open(), "the saved binding was loaded");
}

#[test]
fn a_second_launch_reopens_the_hidden_window_without_an_input_event() {
    let mut w = world();
    w.rig.send(Event::CloseRequested);
    w.rig.pump();
    let Role::Other(other) = Instance::acquire(&w.identity).expect("second launch") else {
        panic!("resident owner");
    };
    other
        .send(ev_desk::instance::Request::Settings)
        .expect("request queued");
    w.wakes.until(&mut w.rig, "settings request consumed", |d| {
        d.settings_open()
    });
    assert!(
        w.rig
            .script
            .host()
            .script_window(w.rig.window)
            .expect("retained")
            .is_visible()
    );
    assert!(!w.rig.desk().activation_pending());
    assert_rests(&mut w.rig, "second launch restored the window");
}
