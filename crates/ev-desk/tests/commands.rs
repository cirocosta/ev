//! Key bindings that run actions (`docs/ev-view/commands.md`, "Application
//! shortcuts"): a key finds its command in the catalog and runs it; a
//! changed binding moves the key; commands whose feature is not built say
//! so in the status bar.

mod common;

use common::{Rig, calm};
use ev_desk::keys::Keys;
use ev_desk::shortcuts::{Chord, Keymap};
use ev_desk::showcase;
use ev_host::{Key, Modifiers, code};

fn shift() -> Modifiers {
    Modifiers::META | Modifiers::SHIFT
}

fn rig_with(keymap: Keymap) -> Rig {
    let (mut setup, firehose) = showcase::setup(calm(), 1);
    setup.keys = Keys::new(keymap);
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    rig
}

#[test]
fn a_key_runs_the_action_of_its_command() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    assert!(rig.desk().sidebar_open());
    rig.cmd('b', code::B);
    assert!(!rig.desk().sidebar_open(), "Cmd-B hides the sidebar");
    rig.cmd('b', code::B);
    assert!(rig.desk().sidebar_open());
    rig.cmd('n', code::N);
    assert_eq!(rig.desk().start_page(), Some("home"));
    rig.key(Key::char('n'), shift(), code::N);
    assert_eq!(rig.desk().start_page(), Some("directory"));
    rig.cmd(',', code::COMMA);
    assert!(rig.desk().settings_open());
    // Cmd-Q ends the session of the window, records written
    assert!(!rig.desk().quit_requested());
    rig.cmd('q', code::Q);
    assert!(rig.desk().quit_requested());
}

#[test]
fn the_right_panel_toggles_with_its_key() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    // Cmd-R and Cmd-E show the right panel; Cmd-E again hides it on Files
    let docked = rig.desk().inspector_open();
    rig.cmd('r', code::R);
    assert_ne!(rig.desk().inspector_open(), docked);
    rig.cmd('r', code::R);
    assert_eq!(rig.desk().inspector_open(), docked);
}

#[test]
fn toggle_files_opens_the_panel_on_files_and_hides_it_when_it_shows_files() {
    use ev_desk::chrome::inspector::Tab;
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    rig.cmd('e', code::E);
    assert!(rig.desk().inspector_open());
    assert_eq!(rig.desk().inspector_tab(), Tab::Files);
    rig.cmd('e', code::E);
    assert!(!rig.desk().inspector_open(), "Files showing: it hides");
    rig.cmd('r', code::R);
    rig.desk().set_inspector_tab(Tab::Details);
    rig.cmd('e', code::E);
    assert!(rig.desk().inspector_open(), "another tab showing: Files");
    assert_eq!(rig.desk().inspector_tab(), Tab::Files);
}

#[test]
fn minimize_asks_the_host_to_minimize_the_window() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    assert!(
        !rig.script
            .window(rig.window)
            .expect("window")
            .is_minimized()
    );
    rig.cmd('m', code::M);
    assert!(
        rig.script
            .window(rig.window)
            .expect("window")
            .is_minimized()
    );
}

#[test]
fn a_command_whose_feature_is_not_built_says_so() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    rig.key(Key::char('c'), shift(), code::C);
    assert_eq!(rig.desk().notice(), Some("Toggle Changes is not built yet"));
    rig.cmd('t', code::T);
    assert_eq!(rig.desk().notice(), Some("New Terminal is not built yet"));
    rig.key(
        Key::Left,
        Modifiers::META | Modifiers::ALT | Modifiers::SHIFT,
        code::ARROW_LEFT,
    );
    assert_eq!(rig.desk().notice(), Some("Move Tab Left is not built yet"));
    // Toggle File Preview does nothing without a Markdown file
    let before = rig.desk().notice().map(str::to_owned);
    rig.key(Key::char('v'), shift(), code::V);
    assert_eq!(rig.desk().notice().map(str::to_owned), before);
}

#[test]
fn a_changed_binding_moves_the_key_and_frees_the_old_one() {
    let keymap = Keymap::defaults()
        .with("app.sidebar", Some(Chord::parse("cmd-o").expect("chord")))
        .expect("valid")
        .with("app.minimize", None)
        .expect("valid");
    let mut rig = rig_with(keymap);
    rig.cmd('b', code::B);
    assert!(rig.desk().sidebar_open(), "the old key does nothing");
    rig.cmd('o', code::O);
    assert!(!rig.desk().sidebar_open(), "the new key runs the action");
    rig.cmd('m', code::M);
    assert!(
        !rig.script
            .window(rig.window)
            .expect("window")
            .is_minimized()
    );
}

#[test]
fn fixed_keys_stay_fixed_whatever_the_bindings() {
    let mut rig = rig_with(Keymap::defaults());
    let keys: Vec<_> = (0..3).map(|n| common::key_of(&rig, n)).collect();
    for key in &keys {
        rig.desk().open_session(key);
    }
    let (c, dc) = common::digit(1);
    rig.cmd(c, dc);
    assert_eq!(rig.desk().active_key(), Some(&keys[0]), "Cmd-1");
    rig.key(Key::char(']'), shift(), code::RIGHT_BRACKET);
    assert_eq!(rig.desk().active_key(), Some(&keys[1]), "Cmd-Shift-]");
    rig.cmd('[', code::LEFT_BRACKET);
    assert_eq!(rig.desk().active_key(), Some(&keys[0]), "Cmd-[ goes back");
    // Ctrl-W closes the tab like Cmd-W
    let before = rig.desk().tabs().len();
    rig.key(Key::char('w'), Modifiers::CTRL, code::W);
    assert_eq!(rig.desk().tabs().len(), before - 1);
}

#[test]
fn next_session_needing_you_walks_the_sessions_that_wait_and_wraps() {
    use ev_desk::sidebar::Mark;
    let mut params = calm();
    params.approval_every = 7;
    params.question_every = 11;
    let mut rig = Rig::new(params, 0);
    rig.ready();
    // the sessions that need the reader, as the sidebar marks them
    let rows = rig.desk().sidebar().len();
    let mut waiting = Vec::new();
    for at in 0..rows {
        let row = rig.desk().sidebar().row(at).expect("row");
        if row.more.is_none()
            && matches!(
                row.mark(),
                Mark::Approval | Mark::Question | Mark::NewResult
            )
        {
            waiting.push(row.summary.key.clone());
        }
    }
    assert!(waiting.len() >= 2, "the world has sessions that wait");
    rig.cmd('j', code::J);
    let first = rig.desk().active_key().cloned().expect("a tab opened");
    assert!(waiting.contains(&first));
    rig.cmd('j', code::J);
    let second = rig.desk().active_key().cloned().expect("a tab");
    assert_ne!(first, second, "the next one, not the same");
    assert!(waiting.contains(&second));
}

#[test]
fn next_session_needing_you_says_so_when_none_does() {
    // the fixture source lists no session: none waits
    let mut rig = Rig::with_journal(&common::journal(&[("hello", "hi")]));
    assert!(rig.desk().sidebar().is_empty());
    rig.cmd('j', code::J);
    assert_eq!(rig.desk().notice(), Some("Nothing needs you"));
}
