//! The API key of a connection (Settings > Providers): typed in a masked
//! field, sent once by Set key, cleared when the server has it and when
//! the reader leaves, kept when the write fails, and never shown, copied,
//! logged or put in a message.

use crate::common;

use common::{Rig, calm};
use ev_desk::settings::Files;
use ev_desk::showcase;
use ev_host::{Event, Pointer, PointerKind, Scroll, ScrollUnit, code};

/// The wheel step that moves the page up under the pointer.
const SCROLL: f32 = -200.0;

const KEY: &str = "sk-live-SECRET-9x";
/// The pieces of the key that no other text of the page holds.
const PIECES: [&str; 3] = ["sk-live", "SECRET", "9x"];
const BULLET: char = '\u{2022}';

struct World {
    _dir: tempfile::TempDir,
    rig: Rig,
}

fn world() -> World {
    let dir = tempfile::tempdir().expect("scratch");
    let (mut setup, firehose) = showcase::setup(calm(), 1);
    setup.files = Files {
        settings: Some(dir.path().join("home").join("settings.json")),
        shortcuts: Some(dir.path().join("state").join("view-shortcuts.json")),
    };
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    World { _dir: dir, rig }
}

/// Opens Providers on the local machine, selects the Router connection
/// (a chat API: it takes a key) and puts the caret in the key field.
fn open(rig: &mut Rig) {
    let before = rig.desk().settings_consumed();
    rig.cmd(',', code::COMMA);
    rig.settle("both files read", |d| d.settings_consumed() >= before + 2);
    rig.click_label("Providers");
    rig.settle("the provider answer", |d| {
        d.settings_consumed() >= before + 3
    });
    rig.click_label("Router");
    focus_key(rig);
}

/// Scrolls the page until the node labelled `label` is in the window.
fn bring(rig: &mut Rig, label: &str) {
    let height = Rig::window_size().1;
    for _ in 0..30 {
        let (_, y, _, h) = rig.rect_of(label).expect(label);
        let step = if y + h > height - 8.0 {
            SCROLL
        } else if y < 160.0 && label != "Back to app" {
            -SCROLL
        } else {
            return;
        };
        rig.send(Event::Pointer(Pointer::new(
            PointerKind::Moved,
            (700.0, 400.0),
        )));
        rig.pump();
        rig.send(Event::Scroll(
            Scroll::new((0.0, step), ScrollUnit::Pixels).with_position((700.0, 400.0)),
        ));
        rig.pump();
    }
    panic!("{label} never came into view");
}

fn focus_key(rig: &mut Rig) {
    bring(rig, "Paste a key");
    rig.click_label("Paste a key");
}

fn wait_for_answer(rig: &mut Rig, what: &str, act: impl FnOnce(&mut Rig)) {
    let before = rig.desk().settings_consumed();
    act(rig);
    rig.settle(what, |d| d.settings_consumed() > before);
}

/// Everything of the key that the window shows or tells: the nodes'
/// labels, the layout dump and the input method's text.
fn leaks(rig: &Rig, piece: &str) -> Vec<&'static str> {
    let mut found = Vec::new();
    let handler = rig.script.handler();
    let geometry = handler.geometry();
    if (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .any(|n| n.label().contains(piece))
    {
        found.push("a node label");
    }
    if handler.layout_json().contains(piece) {
        found.push("the layout dump");
    }
    let told = rig
        .script
        .window(rig.window)
        .and_then(|w| w.text_input())
        .is_some_and(|t| t.text.contains(piece));
    if told {
        found.push("the input method");
    }
    found
}

fn assert_hidden(rig: &Rig) {
    for piece in PIECES {
        assert_eq!(leaks(rig, piece), Vec::<&str>::new(), "{piece}");
    }
}

#[test]
fn a_typed_key_shows_bullets_and_nothing_else() {
    let mut w = world();
    let rig = &mut w.rig;
    open(rig);
    rig.type_text(KEY);
    assert_eq!(rig.desk().providers_key().0, KEY.len());
    assert_hidden(rig);
    // the bullets are on screen: the dump has them, one per character
    let json = rig.script.handler().layout_json();
    assert!(
        json.contains(&BULLET.to_string().repeat(KEY.len())),
        "the field shows one bullet per character"
    );
    let told = rig
        .script
        .window(rig.window)
        .and_then(|w| w.text_input())
        .expect("the field told the input method")
        .text
        .clone();
    assert_eq!(told, BULLET.to_string().repeat(KEY.len()));
}

#[test]
fn set_key_sends_exactly_the_key_once_and_then_nothing_of_it_stays() {
    let mut w = world();
    let rig = &mut w.rig;
    open(rig);
    rig.type_text(KEY);
    assert!(rig.desk().providers_key().1 > 0, "typing made history");
    wait_for_answer(rig, "the key answered", |rig| rig.click_label("Set key"));
    assert_eq!(rig.firehose.provider_keys(), vec![KEY.to_owned()]);
    assert_eq!(
        rig.desk().providers_status(),
        ev_desk::settings::providers::KEY_SAVED
    );
    // the field is empty and its history is gone
    assert_eq!(rig.desk().providers_key(), (0, 0));
    focus_key(rig);
    rig.cmd('z', code::Z);
    assert_eq!(rig.desk().providers_key(), (0, 0), "undo brought nothing");
    assert_hidden(rig);
    // nothing sent it again by itself
    rig.pump();
    assert_eq!(rig.firehose.provider_keys().len(), 1);
}

#[test]
fn leaving_the_tab_the_connection_or_the_page_clears_the_key() {
    let mut w = world();
    let rig = &mut w.rig;
    open(rig);
    rig.type_text(KEY);
    rig.click_label("Defaults");
    assert_eq!(rig.desk().providers_key(), (0, 0), "another tab");
    rig.click_label("Providers");
    focus_key(rig);
    rig.type_text(KEY);
    bring(rig, "Codex");
    rig.click_label("Codex");
    assert_eq!(rig.desk().providers_key(), (0, 0), "another connection");
    bring(rig, "Router");
    rig.click_label("Router");
    focus_key(rig);
    rig.type_text(KEY);
    bring(rig, "Back to app");
    rig.click_label("Back to app");
    assert_eq!(rig.desk().providers_key(), (0, 0), "the page closed");
    assert!(rig.firehose.provider_keys().is_empty(), "nothing was sent");
}

#[test]
fn a_refusal_keeps_the_typed_key_masked_says_why_and_never_echoes_it() {
    let mut w = world();
    let rig = &mut w.rig;
    open(rig);
    // a careless server repeats what it was given
    rig.firehose
        .refuse_provider_keys(Some("rejected {key}: not a valid key"));
    rig.type_text(KEY);
    wait_for_answer(rig, "the refusal", |rig| rig.click_label("Set key"));
    let status = rig.desk().providers_status().to_owned();
    assert!(status.contains("not a valid key"), "{status}");
    for piece in PIECES {
        assert!(
            !status.contains(piece),
            "the status shows {piece}: {status}"
        );
    }
    assert_eq!(
        rig.desk().providers_key().0,
        KEY.len(),
        "what was typed stays"
    );
    assert_hidden(rig);
    // it is sent again only by the reader
    assert_eq!(rig.firehose.provider_keys().len(), 1);
    rig.pump();
    assert_eq!(rig.firehose.provider_keys().len(), 1);
}

#[test]
fn a_lost_answer_says_the_key_may_have_been_saved_and_sends_nothing_more() {
    let mut w = world();
    let rig = &mut w.rig;
    open(rig);
    rig.firehose.lose_provider_answers(true);
    rig.type_text(KEY);
    wait_for_answer(rig, "the lost answer", |rig| rig.click_label("Set key"));
    let status = rig.desk().providers_status().to_owned();
    assert!(status.contains("The key may have been saved"), "{status}");
    assert_eq!(
        rig.desk().providers_key().0,
        KEY.len(),
        "what was typed stays"
    );
    rig.pump();
    assert_eq!(rig.firehose.provider_keys(), vec![KEY.to_owned()]);
    assert_hidden(rig);
}

#[test]
fn copy_and_cut_in_the_key_field_leave_the_clipboard_alone() {
    let mut w = world();
    let rig = &mut w.rig;
    open(rig);
    rig.script.host_mut().clipboard = Some("before".to_owned());
    rig.type_text(KEY);
    rig.cmd('a', code::A);
    rig.cmd('c', code::C);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("before"));
    rig.cmd('x', code::X);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("before"));
    assert_eq!(
        rig.desk().providers_key().0,
        KEY.len(),
        "cut deleted nothing"
    );
}
