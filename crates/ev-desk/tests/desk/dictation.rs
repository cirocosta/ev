//! The ordinary viewer owns dictation; probes never access native services.

use std::sync::{Arc, Mutex};

use crate::common::{Rig, calm, rest::assert_rests, wakes::Notifications};
use ev_desk::{
    dictation::Host,
    instance::{Identity, Instance, Role},
    settings::Files,
    showcase,
};
use ev_host::{Command, Event, Window, code};

struct World {
    dir: tempfile::TempDir,
    rig: Rig,
    effects: Arc<Mutex<Vec<bool>>>,
    wakes: Notifications,
    identity: Identity,
}

fn world(allowed: bool) -> World {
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
    std::fs::write(&shortcuts, br#"{"app.settings":"cmd-u"}"#).expect("shortcuts");
    let effects = Arc::new(Mutex::new(Vec::new()));
    let (mut setup, firehose) = showcase::setup(calm(), 1);
    setup.owner = Some(owner);
    setup.files = Files {
        settings: Some(path),
        shortcuts: Some(shortcuts),
    };
    setup.dictation = Some(Host::probe(allowed, Arc::clone(&effects)));
    let wakes = Notifications::new();
    let mut rig = Rig::with_setup_wakes(setup, firehose, Some(&wakes));
    wakes.until(&mut rig, "startup settings read", |d| {
        d.settings_consumed() >= 1
    });
    World {
        dir,
        rig,
        effects,
        wakes,
        identity,
    }
}

impl World {
    fn effects(&self) -> Vec<bool> {
        self.effects.lock().expect("effects").clone()
    }

    fn open_settings(&mut self) {
        let before = self.rig.desk().settings_consumed();
        self.rig.cmd(',', code::COMMA);
        self.wakes
            .until(&mut self.rig, "initial shortcuts read", |d| {
                d.settings_consumed() > before && !d.settings_busy()
            });
    }

    fn save(&mut self) {
        let before = self.rig.desk().settings_consumed();
        self.rig.click_label("Save changes");
        self.wakes.until(&mut self.rig, "save answered", |d| {
            d.settings_consumed() > before
        });
    }
}

#[test]
fn startup_applies_the_saved_switch_without_opening_settings() {
    let mut w = world(true);
    assert!(!w.rig.desk().settings_open());
    assert_eq!(w.effects(), [true]);
}

#[test]
fn successful_save_applies_the_persisted_switch() {
    let mut w = world(true);
    w.open_settings();
    w.rig.click_label("System-wide dictation switch");
    assert!(w.rig.desk().settings_dirty());
    assert_eq!(w.effects(), [true], "an unsaved draft has no native effect");
    w.save();
    assert_eq!(w.effects(), [true, false]);
    w.rig.click_label("Notification sounds switch");
    w.save();
    assert_eq!(
        w.effects(),
        [true, false],
        "saving other fields is idempotent"
    );
}

#[test]
fn failed_save_keeps_the_running_value_and_the_edit() {
    let mut w = world(true);
    w.open_settings();
    w.rig.click_label("System-wide dictation switch");
    std::fs::write(w.dir.path().join("settings.json"), br#"{"external":true}"#)
        .expect("external edit");
    w.save();
    assert!(w.rig.desk().settings_dirty());
    assert!(w.rig.desk().settings_status().contains("changed on disk"));
    assert_eq!(w.effects(), [true]);
}

#[test]
fn debug_override_prevents_runtime_effects_and_residency() {
    let mut w = world(false);
    w.open_settings();
    w.rig.click_label("System-wide dictation switch");
    w.save();
    assert_eq!(w.effects(), [] as [bool; 0]);
    w.rig.send(Event::CloseRequested);
    w.rig.pump();
    assert!(w.rig.script.host().quit_called);
}

#[test]
fn close_keeps_the_service_owner_and_reopen_restores_the_window() {
    let mut w = world(true);
    w.rig.send(Event::CloseRequested);
    w.rig.pump();
    assert!(
        !w.rig.script.host().quit_called,
        "ordinary close keeps dictation alive"
    );
    assert!(
        !w.rig
            .script
            .host()
            .script_window(w.rig.window)
            .expect("retained")
            .is_visible()
    );
    assert_eq!(w.effects(), [true]);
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
    assert_eq!(w.effects(), [true, false]);
    assert!(matches!(
        Instance::acquire(&w.identity).expect("released owner"),
        Role::Owner(_)
    ));
}

#[test]
fn hosted_close_still_protects_unsaved_settings() {
    let mut w = world(true);
    w.open_settings();
    w.rig.click_label("System-wide dictation switch");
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
    assert_eq!(w.effects(), [true]);
}

#[test]
fn opening_settings_after_startup_still_loads_shortcut_bindings() {
    let mut w = world(true);
    w.open_settings();
    w.rig
        .key(ev_host::Key::Escape, ev_host::Modifiers::NONE, code::ESCAPE);
    assert!(!w.rig.desk().settings_open());
    w.rig.cmd('u', code::U);
    assert!(w.rig.desk().settings_open(), "the saved binding was loaded");
}

#[test]
fn a_second_launch_reopens_the_hidden_window_without_an_input_event() {
    let mut w = world(true);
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
