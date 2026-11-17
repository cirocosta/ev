//! An idle window draws nothing (`CONTRIBUTING.md`, "Performance"): in
//! every state a reader leaves it in (a conversation, Details, Files, a
//! file, a terminal, Home, Settings, and with a menu, panel or picker
//! open and untouched), once what it was given is drawn it asks for no
//! frame. A failure names what asked, as the trace line does.

use crate::common;

use std::sync::Arc;

use common::listed::{Listed, summary};
use common::rest::assert_rests;
use common::{Bus, Rig, calm};
use ev_desk::app::Setup;
use ev_draw::geom::Rect;
use ev_host::{Button, Event, Key, KeyEvent, KeyState, Modifiers, Pointer, PointerKind, code};
use ev_live::{Firehose, Params, SessionKey, Status, SyntheticTerminals};

const NOW: i64 = 1_800_000_000_000;
const MINUTE: i64 = 60_000;

/// Four sessions, one with two children, the first shown in a tab; the
/// clock stands still.
fn window() -> (Rig, Bus) {
    window_of(&common::journal_titled(
        "A named session",
        &[("hi", "hello")],
    ))
}

/// [`window`] with the conversation of `journal`.
fn window_of(journal: &str) -> (Rig, Bus) {
    let sessions = vec![
        summary("fixture", None, NOW - MINUTE),
        summary("a", None, NOW - 2 * MINUTE),
        summary("b", None, NOW - 5 * MINUTE),
        summary("c1", Some("b"), NOW - 6 * MINUTE),
        summary("c2", Some("b"), NOW - 7 * MINUTE),
    ];
    let source = Listed::new(sessions, journal);
    let bus = source.bus();
    let mut setup = Setup::new(Arc::new(source));
    setup.clock = Arc::new(|| NOW);
    setup.terminals = Some(SyntheticTerminals::new());
    setup.open = vec![SessionKey::new("alpha", "fixture")];
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 0,
        ..calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("the listing and the conversation, drawn", |desk| {
        desk.sidebar().len() == 5
            && desk.feed().is_some_and(|f| {
                matches!(f.snapshot().status, Status::Live)
                    && f.view()
                        .layout()
                        .is_some_and(|l| !l.rows_in_view.is_empty() && !l.needs_frame)
            })
    });
    (rig, bus)
}

fn escape(rig: &mut Rig) {
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
}

fn click_at(rig: &mut Rig, rect: Rect) {
    rig.click(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
}

fn right_click(rig: &mut Rig, x: f32, y: f32) {
    let at = |kind| {
        Event::Pointer(Pointer {
            kind,
            position: (x, y),
            button: Some(Button::Right),
            clicks: 1,
            modifiers: Modifiers::NONE,
            time: ev_host::Time::default(),
        })
    };
    rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, (x, y))));
    rig.pump();
    rig.send(at(PointerKind::Down));
    rig.pump();
    rig.send(at(PointerKind::Up));
    rig.pump();
}

/// Moves the pointer off every control, where it rests in the real
/// window between looks.
fn pointer_away(rig: &mut Rig) {
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (700.0, 500.0),
    )));
    rig.pump();
}

#[test]
fn every_kind_of_tab_rests() {
    let (mut rig, bus) = window();
    assert_rests(&mut rig, "a conversation");

    rig.desk().show_details();
    rig.nudge();
    assert_rests(&mut rig, "Details");

    rig.desk().show_files(&[]);
    rig.settle("the root is asked for", |_| bus.dir_calls().len() == 1);
    bus.answer_dir(0, Ok(&["notes.txt"]));
    rig.settle("the listing is shown", |desk| desk.listings_consumed() == 1);
    assert_rests(&mut rig, "Files");

    let node = common::views::tree_node(&rig, "notes.txt").expect("the file in the tree");
    click_at(&mut rig, node);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    let consumed = rig.desk().documents_consumed();
    bus.answer_read(0, Ok(("one\ntwo\n", "v1")));
    rig.settle("the file is shown", |desk| {
        desk.documents_consumed() > consumed
    });
    pointer_away(&mut rig);
    assert_rests(&mut rig, "a file tab");

    // an edit saved through the tab, as in the window that kept drawing
    let key =
        |c: char| Event::Key(KeyEvent::new(KeyState::Down, Key::char(c)).with_text(&c.to_string()));
    for c in ['A', '!'] {
        rig.send(key(c));
        rig.pump();
    }
    escape(&mut rig);
    rig.cmd('s', code::S);
    rig.settle("the save is asked for", |_| bus.file_calls().len() == 2);
    let consumed = rig.desk().documents_consumed();
    bus.answer_save(1, Ok("v2"));
    rig.settle("the save is answered", |desk| {
        desk.documents_consumed() > consumed
    });
    assert_rests(&mut rig, "a file saved");

    rig.key(Key::char('`'), Modifiers::CTRL, code::BACKQUOTE);
    rig.settle("the shell is live", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|tab| tab.snapshot().status.is_live())
    });
    assert_rests(&mut rig, "a terminal tab");
}

#[test]
fn home_and_settings_rest() {
    let (mut rig, _bus) = window();
    rig.desk().open_home();
    rig.nudge();
    assert_eq!(rig.desk().start_page(), Some("home"));
    assert_rests(&mut rig, "Home");
    escape(&mut rig);
    rig.desk().set_settings_open(true);
    rig.nudge();
    assert_rests(&mut rig, "Settings");
}

#[test]
fn an_open_menu_panel_or_picker_rests() {
    let (mut rig, _bus) = window();

    rig.click_label("Open view");
    pointer_away(&mut rig);
    assert!(rig.center_of("Details").is_some(), "the view menu is open");
    assert_rests(&mut rig, "the view menu open");
    escape(&mut rig);

    rig.click_label("Notification center");
    pointer_away(&mut rig);
    assert_rests(&mut rig, "the notification panel open");
    rig.click_label("Notification center");

    let y = common::side_rows::row_line_y(&rig, 0, 0);
    right_click(&mut rig, 120.0, y);
    assert!(
        rig.center_of("Copy Session ID").is_some(),
        "the row menu is open"
    );
    assert_rests(&mut rig, "the row menu open");
    escape(&mut rig);

    rig.click_label("All machines");
    pointer_away(&mut rig);
    assert_rests(&mut rig, "the machine menu open");
    escape(&mut rig);

    rig.cmd('k', code::K);
    assert_rests(&mut rig, "the palette open");
    escape(&mut rig);

    rig.cmd('f', code::F);
    rig.type_text("hello");
    rig.settle("the scan is done", |desk| {
        desk.feed().is_some_and(|f| f.found().is_some())
    });
    pointer_away(&mut rig);
    assert!(
        rig.center_of("Close search").is_some(),
        "the find bar shows"
    );
    assert_rests(&mut rig, "the find bar open");
    escape(&mut rig);

    rig.cmd('n', code::N);
    rig.type_text("@");
    pointer_away(&mut rig);
    assert!(rig.desk().start_picker().is_some(), "Home's picker is open");
    assert_rests(&mut rig, "Home's picker open");
    escape(&mut rig);
    // this source says nothing of its defaults: the modes need no list
    let modes = rig
        .rect_of("Default permissions")
        .expect("the permission picker");
    rig.click(modes.0 + 4.0, modes.1 + modes.3 / 2.0);
    pointer_away(&mut rig);
    assert!(
        rig.center_of("full-access").is_some(),
        "Home's modes are open"
    );
    assert_rests(&mut rig, "Home's permission picker open");
    escape(&mut rig);
    escape(&mut rig);

    rig.cmd('l', code::L);
    rig.type_text("/effort ");
    rig.settle("the lists arrived", |desk| {
        desk.feed().is_some_and(|f| f.composer.models.is_some())
    });
    pointer_away(&mut rig);
    assert!(
        rig.center_of("high").is_some(),
        "the effort choices are open"
    );
    assert_rests(&mut rig, "the effort choices open");
    escape(&mut rig);
}

#[test]
fn a_tab_that_caught_up_through_a_worker_rests() {
    let (mut rig, bus) = window();
    // covered, the conversation gains more rows than a frame takes
    rig.desk().set_settings_open(true);
    rig.nudge();
    let turns: Vec<(String, String)> = (1..80)
        .map(|n| {
            let answer: Vec<String> = (0..30)
                .map(|p| format!("Answer {n}, paragraph {p}."))
                .collect();
            (format!("Question {n}"), answer.join("\n\n"))
        })
        .collect();
    let refs: Vec<(&str, &str)> = turns
        .iter()
        .map(|(q, a)| (q.as_str(), a.as_str()))
        .collect();
    bus.append(&common::more_turns(1, &refs));
    rig.settle("the covered conversation moved on", |desk| {
        desk.feed()
            .is_some_and(|f| f.slot().load().rows.len() > 2 * ev_desk::feed::view::CATCH_UP_ROWS)
    });
    let gate = rig.desk().feed().expect("a tab").catch_gate();
    rig.desk().set_settings_open(false);
    rig.nudge();
    rig.settle("the rows a worker built are in", |desk| {
        desk.feed().is_some_and(|f| {
            !f.catching()
                && !f.stale()
                && f.view().layout().is_some_and(|l| {
                    !l.rows_in_view.is_empty() && !l.needs_frame && l.placeholders == 0
                })
        })
    });
    assert_eq!(gate.started(), 1, "the rows came from a worker");
    assert_rests(&mut rig, "a tab that caught up through a worker");
}

/// A memory panel rests: listed, and with its `Forgot` line shown, whose
/// 10 seconds are a timer, not a frame at every refresh.
#[test]
fn the_memory_panel_rests_and_its_forgot_line_is_a_timer() {
    use crate::memory_rig::{self, Store, fact};
    let held = "Use the subprocess harness for tool tests.";
    let store = Store {
        facts: vec![fact("m1", ev_protocol::LEVEL_SESSION, held)],
        ..Store::default()
    };
    let (mut rig, server) = memory_rig::details(store);
    pointer_away(&mut rig);
    assert_rests(&mut rig, "a listed memory panel");
    let row = common::views::tree_node(&rig, held).expect("the fact's row");
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (row.x + 4.0, row.y + row.h / 2.0),
    )));
    rig.pump();
    let forget = common::views::tree_node(&rig, "Forget").expect("the X");
    click_at(&mut rig, forget);
    let line = format!("Forgot \u{201c}{held}\u{201d}");
    let started = std::time::Instant::now();
    while common::views::tree_node(&rig, &line).is_none() {
        assert!(started.elapsed().as_secs() < 20, "never forgot");
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(server.fact("m1").is_some_and(|f| f.forgotten));
    pointer_away(&mut rig);
    assert_rests(&mut rig, "the Forgot line");
    // nine seconds pass: the line stays and the window draws at most the
    // frame of a timer, not one at every refresh
    let before = rig.frames();
    rig.script.advance(std::time::Duration::from_secs(9));
    assert_rests(&mut rig, "nine seconds on");
    assert!(
        rig.frames() - before <= 2,
        "{} frames",
        rig.frames() - before
    );
    assert!(
        common::views::tree_node(&rig, &line).is_some(),
        "still offered"
    );
    let before = rig.frames();
    rig.script.advance(std::time::Duration::from_secs(1));
    assert_rests(&mut rig, "after the line went");
    assert!(
        rig.frames() > before,
        "the line's end is a frame of its own"
    );
    assert!(common::views::tree_node(&rig, &line).is_none(), "it went");
}

/// A machine page between polls asks for no frame, and a poll's arrival
/// draws one.
#[test]
fn a_machine_page_between_polls_rests_and_a_poll_draws_one_frame() {
    use crate::memory_rig::{self, Store};
    let (mut rig, server) = memory_rig::rig(Store::default());
    rig.desk().open_machine_page("alpha");
    rig.nudge();
    rig.settle("the first poll is in", |desk| {
        desk.machine_page_polls() >= 1
    });
    pointer_away(&mut rig);
    assert_rests(&mut rig, "a machine page between polls");
    let before = rig.frames();
    let polls = server.polls();
    rig.desk().poll_machine_page();
    rig.settle("the next poll is in", |desk| desk.machine_page_polls() >= 2);
    assert!(server.polls() > polls);
    assert_rests(&mut rig, "after the poll");
    let drawn = rig.frames() - before;
    assert_eq!(drawn, 1, "the poll's arrival drew {drawn} frames");
}

/// A Changes tab rests: its list and a diff shown, nothing arriving.
#[test]
fn a_changes_tab_rests() {
    let (mut rig, bus) = window_of(&common::changes::journal(
        "Tidy the parser",
        &[("src/parse.rs", 3), ("README.md", 2)],
    ));
    // wide: the list and the diff side by side
    rig.desk().run(ev_desk::keys::Action::ToggleSidebar);
    rig.desk().show_changes();
    rig.settle("the server is asked", |_| !bus.changes_calls().is_empty());
    bus.answer_changes(
        0,
        Ok(vec![
            common::changes::net("/w/README.md", "a", "b"),
            common::changes::net("/w/src/parse.rs", "c", "d"),
        ]),
    );
    rig.settle("the diff shows", |desk| {
        desk.views()
            .shown_changes()
            .is_some_and(|v| !v.diff_rows().is_empty())
    });
    pointer_away(&mut rig);
    assert_rests(&mut rig, "a Changes tab with the list focused and a diff");
    // the steps of the next file
    rig.key(Key::char('j'), Modifiers::NONE, code::J);
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    rig.settle("the steps show", |desk| {
        desk.views()
            .shown_changes()
            .is_some_and(|v| v.mode == ev_desk::changes::Mode::Steps && !v.diff_rows().is_empty())
    });
    assert_rests(&mut rig, "a Changes tab on its steps");
}

#[test]
fn a_markdown_preview_rests_shown_and_hidden() {
    let (mut rig, bus) = window();
    rig.desk().open_file("README.md", 0);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    let consumed = rig.desk().documents_consumed();
    bus.answer_read(
        0,
        Ok((
            "---\ntitle: Notes\n---\n# Notes\n\nSome *text* and a [link](https://example.com).\n\n- one\n- two\n",
            "v1",
        )),
    );
    rig.settle("the file is shown", |desk| {
        desk.documents_consumed() > consumed
    });
    rig.key(Key::char('v'), Modifiers::META | Modifiers::SHIFT, code::V);
    rig.settle("the preview is drawn", |desk| {
        desk.shown_preview()
            .is_some_and(|p| p.shown().is_some() && !p.asking() && p.drawn())
    });
    pointer_away(&mut rig);
    assert_rests(&mut rig, "a Markdown preview");
    // the conversation on screen: the hidden preview asks for nothing
    rig.desk().activate_tab(0);
    rig.nudge();
    assert_rests(&mut rig, "a conversation over a hidden preview");
}

/// The journal of `ev-protocol`'s fixture `name`.
fn timeline_fixture(name: &str) -> String {
    std::fs::read_to_string(format!(
        "{}/../ev-protocol/tests/fixtures/{name}.jsonl",
        env!("CARGO_MANIFEST_DIR")
    ))
    .expect("fixture")
}

/// Frames drawn while two seconds pass, in steps of 50 ms.
fn two_seconds(rig: &mut Rig) -> u64 {
    let before = rig.frames();
    for _ in 0..40 {
        rig.script.advance(std::time::Duration::from_millis(50));
        rig.pump();
    }
    rig.frames() - before
}

/// A Timeline tab of a settled session rests: its spans and labels drawn,
/// a span picked, a slice zoomed into, nothing arriving.
#[test]
fn a_timeline_tab_of_a_settled_session_rests() {
    let (mut rig, _bus) = window_of(&timeline_fixture("timed"));
    rig.desk().open_timeline_view();
    rig.settle("the spans and their words are drawn", |desk| {
        desk.shown_timeline_mut()
            .is_some_and(|v| v.snapshot().spans > 0)
            && desk.timeline_drawn()
    });
    pointer_away(&mut rig);
    assert_rests(&mut rig, "a Timeline tab of a settled session");
    // the turn, then a step of it under the turn's middle, zoomed into
    rig.key(Key::Right, Modifiers::NONE, code::ARROW_RIGHT);
    rig.key(Key::Down, Modifiers::NONE, code::ARROW_DOWN);
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    rig.settle("zoomed, every word drawn", |desk| {
        desk.shown_timeline_mut().is_some_and(|v| v.zoomed()) && desk.timeline_drawn()
    });
    assert_rests(&mut rig, "a Timeline tab zoomed into a span");
    // time passing draws at most the frame of a timer armed before it
    // (the keys' own), not one at every refresh or at four a second
    let drawn = two_seconds(&mut rig);
    assert!(drawn <= 1, "{drawn} frames in two seconds");
}

/// A Timeline tab of a running turn draws its open spans four times a
/// second, and no more often, while it is shown; hidden, it adds nothing
/// to what the conversation draws.
#[test]
fn a_timeline_tab_of_a_running_turn_draws_four_frames_a_second() {
    let journal = timeline_fixture("timed");
    // the turn has not ended
    let running: Vec<&str> = journal
        .lines()
        .filter(|l| !l.contains("turn.end"))
        .collect();
    let (mut rig, _bus) = window_of(&running.join("\n"));
    pointer_away(&mut rig);
    rig.pump();
    let conversation = two_seconds(&mut rig);
    rig.desk().open_timeline_view();
    rig.settle("the spans and their words are drawn", |desk| {
        desk.shown_timeline_mut()
            .is_some_and(|v| v.snapshot().running && v.snapshot().spans > 0)
            && desk.timeline_drawn()
    });
    rig.pump();
    assert_eq!(two_seconds(&mut rig), 8, "four frames a second");
    rig.desk().run(ev_desk::keys::Action::ToggleTimeline);
    rig.pump();
    // the timer the view armed last may still fire once
    let hidden = two_seconds(&mut rig);
    assert!(
        hidden <= conversation + 1,
        "{hidden} frames with the timeline hidden, {conversation} before it opened"
    );
}
