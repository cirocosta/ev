//! Key bindings that run actions (`docs/ev-view/commands.md`, "Application
//! shortcuts"): a key finds its command in the catalog and runs it; a
//! changed binding moves the key; commands whose feature is not built say
//! so in the status bar.

use crate::common;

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
fn toggle_details_shows_the_sessions_details_and_returns_to_the_conversation() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    rig.cmd('r', code::R);
    let shown = rig.desk().views().shown.expect("Details is on screen");
    assert!(matches!(
        rig.desk().views().get(shown).map(|v| &v.body),
        Some(ev_desk::views::Body::Details)
    ));
    rig.cmd('r', code::R);
    assert!(
        rig.desk().conversation_shown(),
        "Details showing: it leaves"
    );
    rig.cmd('r', code::R);
    assert_eq!(rig.desk().views().shown, Some(shown), "the same view");
    assert_eq!(rig.desk().views().len(), 1);
}

#[test]
fn toggle_files_opens_the_files_view_and_returns_to_the_conversation_from_it() {
    let mut rig = Rig::new(calm(), 1);
    rig.ready();
    assert!(rig.desk().conversation_shown());
    rig.cmd('e', code::E);
    let files = rig.desk().views().shown.expect("Files is on screen");
    assert!(rig.desk().views().files_view(files).is_some());
    assert!(!rig.desk().conversation_shown());
    rig.cmd('e', code::E);
    assert!(rig.desk().conversation_shown(), "Files showing: it leaves");
    assert_eq!(rig.desk().views().len(), 1, "the view stays open");
    rig.cmd('e', code::E);
    assert_eq!(rig.desk().views().shown, Some(files), "the same view");
    assert_eq!(rig.desk().views().len(), 1);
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
    rig.key(
        Key::Left,
        Modifiers::META | Modifiers::ALT | Modifiers::SHIFT,
        code::ARROW_LEFT,
    );
    assert_eq!(rig.desk().notice(), Some("Move Tab Left is not built yet"));
    // a file tab has no preview yet: Cmd-Shift-V says so, not nothing
    rig.key(Key::char('v'), shift(), code::V);
    assert_eq!(
        rig.desk().notice(),
        Some("Toggle File Preview is not built yet")
    );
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

// -- the message box's own commands ------------------------------------

fn calm_session() -> String {
    common::journal(&[("hi", "hello")])
}

fn box_text(rig: &mut Rig) -> String {
    rig.desk()
        .feed()
        .expect("feed")
        .composer
        .field
        .text()
        .to_owned()
}

fn submits(bus: &common::Bus) -> Vec<(String, ev_live::SubmitMode)> {
    bus.sent()
        .into_iter()
        .filter_map(|c| match c {
            ev_live::Command::Submit { text, mode, .. } => Some((text, mode)),
            _ => None,
        })
        .collect()
}

#[test]
fn a_changed_send_key_sends_and_enter_inserts_a_newline() {
    let keymap = Keymap::defaults()
        .with(
            "composer.send",
            Some(Chord::parse("ctrl-enter").expect("chord")),
        )
        .expect("valid");
    let (mut rig, bus) = Rig::with_keys(&calm_session(), Keys::new(keymap));
    rig.cmd('l', code::L);
    rig.type_text("one");
    rig.enter(false);
    rig.type_text("two");
    assert_eq!(box_text(&mut rig), "one\ntwo", "Enter no longer sends");
    rig.key(Key::Enter, Modifiers::CTRL, code::RETURN);
    rig.settle("the message arrives", |_| !submits(&bus).is_empty());
    assert_eq!(submits(&bus)[0].0, "one\ntwo");
}

#[test]
fn a_changed_queue_key_queues_and_the_old_one_does_not() {
    let keymap = Keymap::defaults()
        .with("app.next", None)
        .expect("valid")
        .with(
            "composer.queue",
            Some(Chord::parse("cmd-j").expect("chord")),
        )
        .expect("valid");
    let (mut rig, bus) = Rig::with_keys(&calm_session(), Keys::new(keymap));
    rig.cmd('l', code::L);
    rig.type_text("later");
    rig.key(Key::Enter, Modifiers::META, code::RETURN);
    assert!(
        !rig.desk().feed().expect("feed").composer.sending(),
        "the old key queues nothing"
    );
    rig.cmd('j', code::J);
    rig.settle("the message arrives", |_| !submits(&bus).is_empty());
    assert_eq!(
        submits(&bus),
        [("later".to_owned(), ev_live::SubmitMode::Queue)]
    );
}

#[test]
fn a_changed_newline_key_inserts_a_newline_where_shift_enter_still_does() {
    let keymap = Keymap::defaults()
        .with(
            "composer.newline",
            Some(Chord::parse("ctrl-j").expect("chord")),
        )
        .expect("valid");
    let (mut rig, _bus) = Rig::with_keys(&calm_session(), Keys::new(keymap));
    rig.cmd('l', code::L);
    rig.type_text("a");
    rig.key(Key::char('j'), Modifiers::CTRL, code::J);
    rig.type_text("b");
    assert_eq!(box_text(&mut rig), "a\nb");
}

#[test]
fn a_changed_stop_key_stops_the_turn_and_esc_only_leaves_the_box() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../ev-protocol/tests/fixtures/idle.jsonl"
    ))
    .expect("fixture");
    // the first four events leave a turn running
    let running = text.lines().take(4).collect::<Vec<_>>().join("\n");
    let keymap = Keymap::defaults()
        .with(
            "composer.interrupt",
            Some(Chord::parse("ctrl-c").expect("chord")),
        )
        .expect("valid");
    let (mut rig, bus) = Rig::with_keys(&running, Keys::new(keymap));
    rig.cmd('l', code::L);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(rig.desk().feed().expect("feed").snapshot().running);
    assert!(
        !rig.desk().feed().expect("feed").composer.is_stopping(),
        "Esc no longer stops"
    );
    rig.cmd('l', code::L);
    rig.key(Key::char('c'), Modifiers::CTRL, code::C);
    rig.settle("the stop arrives", |_| {
        bus.sent()
            .iter()
            .any(|c| matches!(c, ev_live::Command::Interrupt { .. }))
    });
}
