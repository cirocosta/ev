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
    for _ in 0..30 {
        // the footer stays over the page's bottom: what lies under its
        // row (12 above its buttons) is out of view, and what is on its
        // row is always in view; at the top, the strip (36) covers the
        // page
        let footer = rig.rect_of("Discard edits").map(|(_, y, _, _)| y);
        let (_, y, _, h) = rig.rect_of(label).expect(label);
        if footer.is_some_and(|f| (f - y).abs() < 1.0) {
            return;
        }
        let height = footer.map_or(Rig::window_size().1, |f| f - 12.0);
        let step = if y + h > height - 8.0 {
            SCROLL
        } else if y < 36.0 {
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
    // Settings is a tab: closing it is closing the tab
    rig.desk().run(ev_desk::keys::Action::CloseTab);
    rig.pump();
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
        .refuse_provider_keys(Some("rejected {key} / {rev}: not a valid key"));
    rig.type_text(KEY);
    wait_for_answer(rig, "the refusal", |rig| rig.click_label("Set key"));
    let status = rig.desk().providers_status().to_owned();
    // the server's words are never shown for a key: no echo can pass
    assert_eq!(status, "The server refused the key (invalid_key).");
    assert!(!status.contains("not a valid key"), "{status}");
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

/// Types `KEY`, sends it with the server's answer held, and waits until
/// the server has it: the key is out and the page waits.
fn send_and_hold(rig: &mut Rig) {
    rig.firehose.hold_provider_answers(true);
    rig.type_text(KEY);
    bring(rig, "Set key");
    rig.click_label("Set key");
    let firehose = rig.firehose.clone();
    rig.settle("the server has the key", |_| {
        !firehose.provider_keys().is_empty()
    });
    assert!(rig.desk().providers_busy(), "the answer is still out");
}

/// The answer of a held call arrives, and the page takes it.
fn release(rig: &mut Rig) {
    let before = rig.desk().settings_consumed();
    rig.firehose.hold_provider_answers(false);
    rig.settle("the answer taken", |d| d.settings_consumed() > before);
}

#[test]
fn a_key_typed_while_another_is_out_is_not_cleared_by_the_first_success() {
    let mut w = world();
    let rig = &mut w.rig;
    open(rig);
    send_and_hold(rig);
    // the field stays editable: the reader types a second key
    focus_key(rig);
    rig.type_text("second");
    release(rig);
    assert_eq!(
        rig.desk().providers_status(),
        ev_desk::settings::providers::KEY_SAVED_EARLIER
    );
    assert_eq!(rig.desk().providers_key().0, KEY.len() + "second".len());
    assert_eq!(rig.firehose.provider_keys(), vec![KEY.to_owned()]);
    assert_hidden(rig);
}

#[test]
fn a_key_left_alone_while_it_is_out_is_cleared_by_its_success() {
    let mut w = world();
    let rig = &mut w.rig;
    open(rig);
    send_and_hold(rig);
    release(rig);
    assert_eq!(rig.desk().providers_key(), (0, 0));
    assert_eq!(
        rig.desk().providers_status(),
        ev_desk::settings::providers::KEY_SAVED
    );
}

#[test]
fn clearing_while_the_key_is_out_leaves_the_field_empty_after_the_success() {
    let mut w = world();
    let rig = &mut w.rig;
    open(rig);
    send_and_hold(rig);
    rig.click_label("Clear");
    assert_eq!(rig.desk().providers_key(), (0, 0));
    release(rig);
    assert_eq!(rig.desk().providers_key(), (0, 0));
    assert_eq!(
        rig.desk().providers_status(),
        ev_desk::settings::providers::KEY_SAVED
    );
}

#[test]
fn a_refusal_or_a_lost_answer_keeps_what_was_typed_meanwhile_too() {
    for lost in [false, true] {
        let mut w = world();
        let rig = &mut w.rig;
        open(rig);
        if lost {
            rig.firehose.lose_provider_answers(true);
        } else {
            rig.firehose.refuse_provider_keys(Some("no: {key} {rev}"));
        }
        send_and_hold(rig);
        focus_key(rig);
        rig.type_text("second");
        release(rig);
        let status = rig.desk().providers_status().to_owned();
        if lost {
            assert!(status.contains("The key may have been saved"), "{status}");
        } else {
            assert_eq!(status, "The server refused the key (invalid_key).");
        }
        assert_eq!(rig.desk().providers_key().0, KEY.len() + "second".len());
        assert_eq!(rig.firehose.provider_keys().len(), 1, "nothing resent");
    }
}

#[test]
fn reveal_shows_the_key_until_it_is_hidden_or_the_reader_leaves() {
    let mut w = world();
    let rig = &mut w.rig;
    open(rig);
    rig.type_text(KEY);
    bring(rig, "Reveal");
    rig.click_label("Reveal");
    // what is drawn changes; what is told and copied does not
    focus_key(rig);
    let told = rig
        .script
        .window(rig.window)
        .and_then(|w| w.text_input())
        .map(|t| t.text.clone());
    assert_eq!(told, Some(BULLET.to_string().repeat(KEY.len())));
    assert_hidden(rig);
    rig.script.host_mut().clipboard = Some("before".to_owned());
    rig.cmd('a', code::A);
    rig.cmd('c', code::C);
    rig.cmd('x', code::X);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("before"));
    assert_eq!(
        rig.desk().providers_key().0,
        KEY.len(),
        "cut deleted nothing"
    );
    bring(rig, "Hide");
    rig.click_label("Hide");
    focus_key(rig);
    assert_hidden(rig);
    rig.click_label("Reveal");
    rig.click_label("Defaults");
    rig.click_label("Providers");
    assert!(rig.rect_of("Reveal").is_some(), "hidden again");
    assert_hidden(rig);
}

#[test]
fn a_revealed_key_is_hidden_when_the_window_stops_being_active() {
    let mut w = world();
    let rig = &mut w.rig;
    open(rig);
    rig.type_text(KEY);
    bring(rig, "Reveal");
    rig.click_label("Reveal");
    assert!(rig.rect_of("Hide").is_some(), "revealed");
    rig.send(Event::Focus(false));
    rig.pump();
    assert!(rig.rect_of("Reveal").is_some(), "hidden again");
    assert_eq!(rig.desk().providers_key().0, KEY.len(), "the key stays");
}

#[test]
fn a_pasted_newline_is_not_part_of_the_key() {
    let mut w = world();
    let rig = &mut w.rig;
    open(rig);
    // a single-line field turns the newline into a space
    rig.type_text(&format!("{KEY}\n"));
    assert_eq!(rig.desk().providers_key().0, KEY.len() + 1);
    wait_for_answer(rig, "the key answered", |rig| rig.click_label("Set key"));
    assert_eq!(rig.firehose.provider_keys(), vec![KEY.to_owned()]);
}

#[test]
fn a_key_of_spaces_is_refused_on_the_client_without_a_request() {
    let mut w = world();
    let rig = &mut w.rig;
    open(rig);
    rig.type_text("   ");
    bring(rig, "Set key");
    rig.click_label("Set key");
    rig.pump();
    assert_eq!(
        rig.desk().providers_status(),
        "Type the key first: the field is empty or holds only spaces."
    );
    assert!(rig.firehose.provider_keys().is_empty(), "nothing was sent");
    assert!(!rig.desk().providers_busy());
}

#[test]
fn text_still_being_composed_is_not_sent_with_the_key() {
    let mut w = world();
    let rig = &mut w.rig;
    open(rig);
    rig.type_text(KEY);
    rig.send(Event::Text(
        ev_host::TextEvent::Compose {
            text: "x".to_owned(),
            selection: (1, 1),
            replacement: None,
        },
        ev_host::Time::default(),
    ));
    rig.pump();
    // a click would end the composition by moving the keyboard (the
    // toolkit takes marked text as typed then); Enter keeps it
    rig.enter(false);
    assert!(
        rig.desk().providers_status().starts_with("Finish the text"),
        "{}",
        rig.desk().providers_status()
    );
    assert_eq!(rig.firehose.provider_keys(), Vec::<String>::new());
}

#[test]
fn a_key_typed_for_one_connection_is_dropped_when_another_takes_its_place() {
    use ev_live::providers::Config;
    use ev_live::{ProviderRequest, Source};
    use ev_protocol::providers::Connection;
    let mut w = world();
    let rig = &mut w.rig;
    open(rig);
    rig.type_text(KEY);
    // the server's list changes behind the page's back: the connection
    // at the selected place is another one, and the revision moves on
    let other = |id: &str| Connection {
        id: id.into(),
        name: id.into(),
        adapter: "chat".into(),
        base_url: "https://other.example/v1".into(),
        models: vec!["m".into()],
    };
    let codex = Connection {
        id: "codex".into(),
        name: "Codex".into(),
        adapter: "codex".into(),
        ..Connection::default()
    };
    let config = Config {
        connections: vec![codex, other("other")],
        ..Config::default()
    };
    drop(rig.firehose.providers(
        "alpha".into(),
        ProviderRequest::Settings {
            revision: "r1".into(),
            config,
        },
    ));
    wait_for_answer(rig, "the stale write", |rig| {
        bring(rig, "Set key");
        rig.click_label("Set key");
    });
    assert!(
        rig.desk().providers_status().contains("changed"),
        "a conflict"
    );
    assert_eq!(
        rig.desk().providers_key().0,
        KEY.len(),
        "kept after a conflict"
    );
    bring(rig, "Reload");
    wait_for_answer(rig, "the reload", |rig| rig.click_label("Reload"));
    assert_eq!(rig.desk().providers_key(), (0, 0), "another connection now");
    assert!(rig.firehose.provider_keys().is_empty(), "nothing was sent");
}
