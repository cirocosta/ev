//! Every command of the shortcut catalog does something the reader can
//! see: it changes the window or says in the status bar why it cannot. A
//! command that does neither fails silently, which the transition page
//! promises never to do.

use crate::common;

use common::{Rig, calm, key_of};
use ev_desk::keys::Keys;

/// What the reader could see of the window: the notice, the page and
/// every labeled node.
fn seen(rig: &mut Rig) -> (Option<String>, bool, Vec<String>, Option<String>, bool) {
    rig.nudge();
    rig.pump();
    let notice = rig.desk().notice().map(str::to_owned);
    let quit = rig.desk().quit_requested();
    let active = rig.desk().active_key().map(|k| k.id.to_string());
    let settings = rig.desk().settings_open();
    let geometry = rig.script.handler().geometry();
    let labels = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .map(|n| format!("{} {:?}", n.label(), n.rect()))
        .collect();
    (notice, quit, labels, active, settings)
}

#[test]
fn no_catalog_command_fails_silently() {
    let names: Vec<(&'static str, ev_desk::keys::Action)> = Keys::defaults()
        .actions()
        .into_iter()
        .map(|(name, _, action)| (name, action))
        .collect();
    assert!(names.len() > 20, "the catalog was found");
    let mut silent = Vec::new();
    for (name, action) in names {
        // asks the host to minimize the window, which only a key event
        // delivers; `commands.rs` proves it
        if name == "Minimize" {
            continue;
        }
        let mut rig = Rig::new(calm(), 0);
        rig.ready();
        let keys: Vec<_> = (0..3).map(|n| key_of(&rig, n)).collect();
        for key in &keys {
            rig.desk().open_session(key);
        }
        // a closed tab for Reopen, a history for Back
        rig.desk().close_tab(2);
        rig.desk().open_session(&keys[0]);
        // the keyboard is on the feed, so a command that moves it to the
        // message box shows by where a typed letter lands
        rig.desk().focus_feed();
        let before = seen(&mut rig);
        rig.desk().run(action);
        let mut after = seen(&mut rig);
        rig.type_text("q");
        let typed = rig
            .desk()
            .feed()
            .map(|f| f.composer.field.text().to_owned());
        after.0 = after.0.or(typed.filter(|t| !t.is_empty()));
        if before == after {
            silent.push(name);
        }
    }
    assert!(silent.is_empty(), "silent commands: {silent:?}");
}
