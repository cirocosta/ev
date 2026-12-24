//! The Providers and Defaults tabs: a machine's provider configuration,
//! read from its server through the hub, edited on the page and written
//! back over the revision that was read. The synthetic world's `alpha`
//! is the machine the viewer's own server runs on; `beta` is remote,
//! where connections and logins are read-only and defaults stay
//! editable.
//!
//! Every test names its own scratch files.

use crate::common;
use crate::common::settings::settings_rig;

use common::Rig;
use ev_host::{Event, Key, Modifiers, Pointer, PointerKind, Scroll, ScrollUnit, code};
use ev_live::{ProviderRequest, Source};

const SAVED: &str = "Saved. Applies to new work; running tasks keep their selection.";

struct World {
    _dir: tempfile::TempDir,
    rig: Rig,
}

fn world() -> World {
    let (dir, rig) = settings_rig();
    World { _dir: dir, rig }
}

/// Opens the page on a tab and waits until the machine's answer was
/// taken.
fn open(rig: &mut Rig, tab: &str) {
    let before = rig.desk().settings_consumed();
    rig.cmd(',', code::COMMA);
    rig.settle("both files read", |d| d.settings_consumed() >= before + 2);
    rig.click_label(tab);
    rig.settle("the provider answer", |d| {
        d.settings_consumed() >= before + 3
    });
}

fn wait_for_answer(rig: &mut Rig, what: &str, act: impl FnOnce(&mut Rig)) {
    let before = rig.desk().settings_consumed();
    act(rig);
    rig.settle(what, |d| d.settings_consumed() > before);
}

fn wheel(rig: &mut Rig, dy: f32) {
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (700.0, 400.0),
    )));
    rig.pump();
    rig.send(Event::Scroll(
        Scroll::new((0.0, dy), ScrollUnit::Pixels).with_position((700.0, 400.0)),
    ));
    rig.pump();
}

fn has(rig: &Rig, label: &str) -> bool {
    rig.rect_of(label).is_some()
}

/// Changes the synthetic server behind the page's back, as another
/// viewer would: the synthetic source answers while the call is made.
fn elsewhere(rig: &Rig, machine: &str, request: ProviderRequest) {
    drop(rig.firehose.providers(machine.into(), request));
}

#[test]
fn the_local_machine_lists_its_connections_and_a_new_one_is_saved_over_the_revision() {
    let mut w = world();
    let rig = &mut w.rig;
    open(rig, "Providers");
    assert_eq!(rig.desk().providers_machine(), Some("alpha"));
    assert!(has(rig, "Codex") && has(rig, "Router"));
    assert!(!has(rig, "Connection details"), "none selected yet");
    wheel(rig, -300.0);
    assert!(!rig.desk().providers_dirty());
    rig.click_label("Add Claude");
    assert!(
        rig.desk().providers_dirty(),
        "an added connection is an edit"
    );
    assert_eq!(rig.desk().providers_status(), "");
    wait_for_answer(rig, "the save answered", |rig| rig.click_label("Save"));
    assert_eq!(rig.desk().providers_status(), SAVED);
    assert!(!rig.desk().providers_dirty());
    // the server has it: a read brings it back
    wait_for_answer(rig, "the reload answered", |rig| rig.click_label("Reload"));
    assert!(has(rig, "Claude"), "the new connection is the server's");
}

#[test]
fn editing_a_saved_connection_shows_unsaved_changes() {
    let mut w = world();
    let rig = &mut w.rig;
    open(rig, "Providers");
    wheel(rig, -300.0);
    rig.click_label("Add Claude");
    wait_for_answer(rig, "the save answered", |rig| rig.click_label("Save"));
    assert_eq!(rig.desk().providers_status(), SAVED);

    let (x, y, _, h) = rig.rect_of("Name").expect("connection name label");
    rig.click(x + 10.0, y + h + 16.0);
    rig.type_text(" renamed");
    assert!(rig.desk().providers_dirty(), "the name was edited");
    assert!(
        has(rig, "Unsaved changes"),
        "footer still shows {}",
        rig.desk().providers_status()
    );
}

#[test]
fn reloading_providers_keeps_the_selected_connection() {
    use ev_live::providers::Config;
    use ev_protocol::providers::Connection;

    let mut w = world();
    let rig = &mut w.rig;
    open(rig, "Providers");
    rig.click_label("Router");
    assert!(has(rig, "Set key"), "Router details are open");
    let config = Config {
        connections: vec![
            Connection {
                id: "router".into(),
                name: "Router".into(),
                adapter: "chat".into(),
                base_url: "https://router.example/v1".into(),
                models: vec!["synthetic".into(), "synthetic-large".into()],
            },
            Connection {
                id: "codex".into(),
                name: "Codex".into(),
                adapter: "codex".into(),
                ..Connection::default()
            },
        ],
        ..Config::default()
    };
    elsewhere(
        rig,
        "alpha",
        ProviderRequest::Settings {
            revision: "r1".into(),
            config,
        },
    );
    wait_for_answer(rig, "the reordered list arrived", |rig| {
        rig.click_label("Reload");
    });
    assert!(rig.rect_of("Router").unwrap().1 < rig.rect_of("Codex").unwrap().1);
    assert!(has(rig, "Set key"), "Router details are still open");
}

#[test]
fn a_remote_machine_is_read_only_for_connections_and_editable_for_defaults() {
    let mut w = world();
    let rig = &mut w.rig;
    open(rig, "Providers");
    wait_for_answer(rig, "beta read", |rig| rig.click_label("beta"));
    assert_eq!(rig.desk().providers_machine(), Some("beta"));
    assert!(has(
        rig,
        "Connections and login are read-only remotely. Manage them on this machine; Defaults remain editable."
    ));
    assert!(
        !has(rig, "Add Claude"),
        "nothing to add on a remote machine"
    );

    rig.click_label("Defaults");
    rig.click_label("Enabled");
    assert!(rig.desk().providers_dirty());
    wait_for_answer(rig, "the defaults saved", |rig| rig.click_label("Save"));
    assert_eq!(rig.desk().providers_status(), SAVED);
    wait_for_answer(rig, "the reload answered", |rig| rig.click_label("Reload"));
    assert!(
        !rig.desk().providers_dirty() && has(rig, "Disabled"),
        "the server kept the change"
    );
}

#[test]
fn a_change_made_elsewhere_stops_the_save_and_keeps_the_edit() {
    let mut w = world();
    let rig = &mut w.rig;
    open(rig, "Defaults");
    rig.click_label("Enabled");
    // another viewer saves first: the revision moves on
    elsewhere(
        rig,
        "alpha",
        ProviderRequest::Defaults {
            revision: "r1".into(),
            defaults: ev_protocol::providers::Defaults::default(),
        },
    );
    wait_for_answer(rig, "the save answered", |rig| rig.click_label("Save"));
    assert_eq!(
        rig.desk().providers_status(),
        "Configuration changed on this machine. Your edits are kept. Reload explicitly to discard them, then try again."
    );
    assert!(rig.desk().providers_dirty(), "the edit is still on screen");
}

#[test]
fn leaving_for_another_machine_with_edits_is_refused_and_reload_asks_twice() {
    let mut w = world();
    let rig = &mut w.rig;
    open(rig, "Defaults");
    rig.click_label("Enabled");
    rig.click_label("beta");
    rig.pump();
    assert_eq!(
        rig.desk().providers_status(),
        "Save or discard changes before switching machines."
    );
    assert_eq!(rig.desk().providers_machine(), Some("alpha"));
    rig.click_label("Reload");
    assert_eq!(
        rig.desk().providers_status(),
        "Reload will discard your edits. Click Confirm reload to continue."
    );
    wait_for_answer(rig, "the reload answered", |rig| {
        rig.click_label("Confirm reload (discard edits)");
    });
    assert!(!rig.desk().providers_dirty());
    // and Discard edits drops an edit without asking the server
    let can_discard = |rig: &Rig| {
        let nodes = rig.script.handler().geometry();
        nodes
            .iter()
            .any(|n| n.role() == ev_ui::Role::Button && n.label() == "Discard edits")
    };
    assert!(!can_discard(rig), "there is nothing to discard");
    rig.click_label("Enabled");
    assert!(rig.desk().providers_dirty());
    assert!(can_discard(rig));
    rig.click_label("Discard edits");
    assert!(!rig.desk().providers_dirty());
}

#[test]
fn a_login_changes_at_once_and_closing_with_unsaved_connections_asks() {
    let mut w = world();
    let rig = &mut w.rig;
    open(rig, "Providers");
    rig.click_label("Codex");
    assert!(has(rig, "Connection details") || has(rig, "Log out"));
    wait_for_answer(rig, "the login answered", |rig| rig.click_label("Log out"));
    assert!(!rig.desk().providers_dirty());
    rig.click_label("Remove connection");
    assert!(rig.desk().providers_dirty(), "removal waits for Save");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.desk().settings_open(), "the page asks first");
    assert!(has(rig, "Keep editing"));
    rig.click_label("Discard and close");
    assert!(!rig.desk().settings_open());
    assert!(!rig.desk().providers_dirty());
}
