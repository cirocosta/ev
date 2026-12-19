//! The memory panel of a session, in its Details view: the facts listed,
//! "Remember something", an edit in place, the X and its `Forgot` line,
//! "Move to", suggestions, Restore and Undo of a merge, "Show N more",
//! and what the reader is told of each change's end.

use crate::common;
use crate::memory_rig::{self, PROJECT, SESSION, Server, Store, fact};

use std::time::{Duration, Instant};

use common::Rig;
use ev_draw::geom::Rect;
use ev_host::{Event, Key, Modifiers, Pointer, PointerKind, Scroll, ScrollUnit, code};
use ev_live::{MemoryRequest, Proposal, RequestError};
use ev_protocol::{LEVEL_MACHINE, LEVEL_PROJECT, LEVEL_SESSION};

/// The first node labelled `label` below the strip.
fn node(rig: &Rig, label: &str) -> Option<Rect> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label && n.rect().y >= 40.0)
        .map(|n| n.rect())
}

fn labelled(rig: &Rig, label: &str) -> bool {
    node(rig, label).is_some()
}

/// Whether some node's label contains `text`.
fn says(rig: &Rig, text: &str) -> bool {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .any(|n| n.label().contains(text))
}

/// Pumps, with short sleeps for the runtime's threads, until `done`.
fn until(rig: &mut Rig, what: &str, done: impl Fn(&Rig) -> bool) {
    let started = Instant::now();
    loop {
        rig.pump();
        if done(rig) {
            return;
        }
        assert!(started.elapsed() < Duration::from_secs(20), "never: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn click(rig: &mut Rig, label: &str) {
    let rect = node(rig, label).unwrap_or_else(|| panic!("no {label:?}"));
    rig.click(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
}

/// Moves the pointer over the row of `text`, where its actions show.
fn hover(rig: &mut Rig, text: &str) {
    let rect = node(rig, text).unwrap_or_else(|| panic!("no row {text:?}"));
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (rect.x + 4.0, rect.y + rect.h / 2.0),
    )));
    rig.pump();
}

/// Scrolls the view until the node labelled `label` is in the window.
fn scroll_to(rig: &mut Rig, label: &str) {
    for _ in 0..40 {
        let rect = node(rig, label).unwrap_or_else(|| panic!("no {label:?}"));
        if rect.y + rect.h < Rig::window_size().1 - 8.0 {
            return;
        }
        rig.send(Event::Pointer(Pointer::new(
            PointerKind::Moved,
            (700.0, 400.0),
        )));
        rig.pump();
        rig.send(Event::Scroll(
            Scroll::new((0.0, -200.0), ScrollUnit::Pixels).with_position((700.0, 400.0)),
        ));
        rig.pump();
    }
    panic!("{label:?} never came into view");
}

fn escape(rig: &mut Rig) {
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
}

/// The text of the open field, if one is open.
fn field_text(rig: &mut Rig) -> Option<String> {
    let key = ev_live::SessionKey::new("alpha", SESSION);
    rig.desk().details_memory_field(&key).map(ToOwned::to_owned)
}

fn store(facts: &[(&str, &str, &str)]) -> Store {
    Store {
        facts: facts
            .iter()
            .map(|(id, level, text)| fact(id, level, text))
            .collect(),
        ..Store::default()
    }
}

/// The writes of kind `Change` the store received, as `(id, change)`.
fn changes(server: &Server) -> Vec<(String, ev_live::FactChange)> {
    server
        .writes()
        .into_iter()
        .filter_map(|w| match w {
            MemoryRequest::Change { id, change } => Some((id, change)),
            _ => None,
        })
        .collect()
}

const HELD: &str = "Use the subprocess harness for tool tests.";

#[test]
fn wrapped_fact_stays_clear_of_its_hover_actions() {
    // An unbroken run can exceed the width of the text column.
    let text = format!(
        "{} is the generated fixture name. Use it in tests.",
        "W".repeat(120)
    );
    for width in [640.0, Rig::window_size().0] {
        check_wrapped_fact(width, &text);
    }
}

fn check_wrapped_fact(width: f32, text: &str) {
    let (mut rig, _server) = memory_rig::details(store(&[
        ("m1", LEVEL_SESSION, text),
        ("m2", LEVEL_SESSION, HELD),
        ("m3", LEVEL_SESSION, "Keep the fixtures small."),
        ("m4", LEVEL_SESSION, "Use synthetic data."),
    ]));
    rig.resize(width, 700.0);
    let text_rect = |rig: &Rig| {
        let geometry = rig.script.handler().geometry();
        (0..geometry.len())
            .filter_map(|i| geometry.node(i))
            .find(|n| n.role() == ev_ui::Role::Label && n.label() == text)
            .expect("fact text label")
            .rect()
    };
    let position = rig.center_of(text).expect("fact row");
    let pane = {
        let viewport = rig
            .script
            .handler()
            .geometry()
            .wheel_target(position)
            .expect("Details scroll viewport at the fact row");
        viewport.rect().intersect(viewport.clip())
    };
    let before_scroll = node(&rig, text).expect("fact row");
    // start with the pointer outside the row so the resting frame has no actions
    let scroll_at = (position.x, pane.y + 12.0);
    rig.send(Event::Pointer(Pointer::new(PointerKind::Moved, scroll_at)));
    rig.pump();
    rig.send(Event::Scroll(
        Scroll::new((0.0, -24.0), ScrollUnit::Pixels).with_position(scroll_at),
    ));
    rig.pump();
    let row = node(&rig, text).expect("scrolled fact row");
    assert!(row.y < before_scroll.y, "{width}: Details scrolled");
    let neighbor = node(&rig, HELD).expect("neighboring short fact");
    let rest = text_rect(&rig);
    assert!(rest.h > 22.0, "the fact wraps: {rest:?}");
    let actions = ["Edit", "Move to", "Forget"];
    assert!(actions.iter().all(|label| !labelled(&rig, label)));

    hover(&mut rig, text);
    assert_eq!(node(&rig, text), Some(row), "{width}: hover moved the row");
    assert_eq!(text_rect(&rig), rest, "{width}: hover reflowed the text");
    assert_eq!(
        node(&rig, HELD),
        Some(neighbor),
        "{width}: hover moved the neighboring fact"
    );
    for label in actions {
        let geometry = rig.script.handler().geometry();
        let action = geometry
            .iter()
            .find(|n| n.label() == label && n.role() == ev_ui::Role::Button)
            .unwrap_or_else(|| panic!("{width}: no {label:?} button"));
        let button = action.rect();
        let visible = pane.intersect(action.clip());
        assert!(
            !button.is_empty() && button.intersect(visible) == button,
            "{width}: {label} button {button:?} is outside visible Details {visible:?}"
        );
        assert!(
            rest.intersect(button).is_empty(),
            "{width}: fact text {rest:?} overlaps the {label} button {button:?}"
        );
    }
    click(&mut rig, "Move to");
    assert!(
        labelled(&rig, "Move to project"),
        "{width}: move menu opened"
    );
    assert!(
        labelled(&rig, "Move to machine"),
        "{width}: move menu opened"
    );
}

#[test]
fn remember_something_adds_a_fact_of_the_session_and_it_shows_at_once() {
    let (mut rig, server) = memory_rig::details(store(&[("m1", LEVEL_SESSION, HELD)]));
    assert!(labelled(&rig, HELD), "the session's own fact is listed");
    assert!(!labelled(&rig, "Forget"), "the actions show on hover only");
    click(&mut rig, "Remember something");
    assert!(labelled(&rig, crate::memory_rig::HINT), "the field opened");
    rig.type_text("The deploy needs a VPN.");
    rig.enter(false);
    until(&mut rig, "the fact is listed", |rig| {
        labelled(rig, "The deploy needs a VPN.")
    });
    assert!(!labelled(&rig, crate::memory_rig::HINT), "the field closed");
    let added = server.writes().into_iter().find_map(|w| match w {
        MemoryRequest::Add(draft) => Some(draft),
        _ => None,
    });
    let draft = added.expect("an add");
    assert_eq!(
        (draft.level.as_str(), draft.scope.as_str()),
        (LEVEL_SESSION, SESSION)
    );
    assert!(says(&rig, "Remembered for this session"));
}

#[test]
fn a_fact_edits_in_place_and_escape_keeps_its_text_until_the_reader_leaves() {
    let (mut rig, server) = memory_rig::details(store(&[("m1", LEVEL_SESSION, HELD)]));
    click(&mut rig, HELD);
    assert_eq!(
        field_text(&mut rig).as_deref(),
        Some(HELD),
        "the fact's text"
    );
    rig.cmd('a', code::A);
    rig.type_text("Half an edit");
    escape(&mut rig);
    assert_eq!(field_text(&mut rig), None, "Escape closed the field");
    assert!(labelled(&rig, HELD), "nothing was saved");
    assert_eq!(changes(&server).len(), 0, "nothing was saved");
    // the text Escape put aside comes back
    click(&mut rig, HELD);
    assert_eq!(field_text(&mut rig).as_deref(), Some("Half an edit"));
    escape(&mut rig);
    // the reader leaves the view and comes back: it is gone
    rig.desk().activate_tab(0);
    rig.nudge();
    rig.desk().show_details();
    rig.nudge();
    until(&mut rig, "listed again", |rig| labelled(rig, HELD));
    click(&mut rig, HELD);
    assert_eq!(field_text(&mut rig).as_deref(), Some(HELD));
    rig.cmd('a', code::A);
    rig.type_text("Use the harness in tests/support.");
    rig.enter(false);
    until(&mut rig, "the new words show", |rig| {
        labelled(rig, "Use the harness in tests/support.")
    });
    let (id, change) = changes(&server).pop().expect("a change");
    assert_eq!(id, "m1");
    assert_eq!(
        change.text.as_deref(),
        Some("Use the harness in tests/support.")
    );
    assert_eq!(change.session, SESSION, "a session fact names its session");
}

#[test]
fn the_x_forgets_a_fact_and_undo_brings_it_back_for_ten_seconds() {
    let (mut rig, server) = memory_rig::details(store(&[
        ("m1", LEVEL_SESSION, HELD),
        ("m2", LEVEL_SESSION, "Another fact."),
    ]));
    hover(&mut rig, HELD);
    click(&mut rig, "Forget");
    let line = format!("Forgot \u{201c}{HELD}\u{201d}");
    until(&mut rig, "the Forgot line", |rig| labelled(rig, &line));
    assert!(!labelled(&rig, HELD), "the row is gone");
    assert!(
        server.fact("m1").is_some_and(|f| f.forgotten),
        "the store marks it and keeps it"
    );
    click(&mut rig, "Undo");
    until(&mut rig, "the fact is back", |rig| labelled(rig, HELD));
    assert!(!labelled(&rig, &line), "the line went with the undo");
    assert!(server.fact("m1").is_some_and(|f| !f.forgotten));
    let (_, undo) = changes(&server).pop().expect("the undo");
    assert_eq!(undo.forgotten, Some(false));
    // forgotten again, the line stays 10 seconds and goes
    hover(&mut rig, HELD);
    click(&mut rig, "Forget");
    until(&mut rig, "the Forgot line", |rig| labelled(rig, &line));
    rig.script.advance(Duration::from_secs(9));
    rig.pump();
    assert!(labelled(&rig, &line), "9 seconds on, Undo is still offered");
    rig.script.advance(Duration::from_secs(1));
    rig.pump();
    assert!(!labelled(&rig, &line), "10 seconds on, it is gone");
    assert!(!labelled(&rig, "Undo"));
}

#[test]
fn the_arrow_moves_a_fact_with_move_to_and_a_scope() {
    let (mut rig, server) = memory_rig::details(store(&[("m1", LEVEL_SESSION, HELD)]));
    hover(&mut rig, HELD);
    click(&mut rig, "Move to");
    assert!(labelled(&rig, "Move to project"));
    assert!(labelled(&rig, "Move to machine"));
    assert!(
        !labelled(&rig, "Move to this session"),
        "not to where it is"
    );
    click(&mut rig, "Move to project");
    until(&mut rig, "the move is sent", |_| {
        !changes(&server).is_empty()
    });
    let (id, change) = changes(&server).pop().expect("a move");
    assert_eq!(id, "m1");
    assert_eq!(
        (change.level.as_str(), change.scope.as_str()),
        (LEVEL_PROJECT, PROJECT)
    );
    // a fact the session did not meet and that is not its own any more
    // leaves the session's panel
    until(&mut rig, "the row left", |rig| !labelled(rig, HELD));
    assert!(server.fact("m1").is_some_and(|f| f.level == LEVEL_PROJECT));
}

#[test]
fn a_suggestion_is_accepted_or_rejected() {
    let mut facts = store(&[
        ("m1", LEVEL_SESSION, HELD),
        ("m2", LEVEL_SESSION, "Another fact."),
    ]);
    facts.proposals = vec![
        Proposal {
            id: "p1".into(),
            kind: "forget".into(),
            fact: "m1".into(),
            session: SESSION.into(),
            text: HELD.into(),
            reason: "It is out of date.".into(),
            ..Proposal::default()
        },
        Proposal {
            id: "p2".into(),
            kind: "promote".into(),
            fact: "m2".into(),
            session: SESSION.into(),
            level: LEVEL_MACHINE.into(),
            text: "Another fact.".into(),
            reason: "Every project uses it.".into(),
            ..Proposal::default()
        },
    ];
    let (mut rig, server) = memory_rig::details(facts);
    assert!(labelled(&rig, "Suggested: Forget"));
    assert!(labelled(&rig, "Suggested: Move to machine"));
    // the first suggestion's Accept
    click(&mut rig, "Accept");
    until(&mut rig, "the decision is applied", |rig| {
        !labelled(rig, "Suggested: Forget")
    });
    click(&mut rig, "Reject");
    until(&mut rig, "the second is gone", |rig| {
        !labelled(rig, "Suggested: Move to machine")
    });
    let decided: Vec<_> = server
        .writes()
        .into_iter()
        .filter_map(|w| match w {
            MemoryRequest::Decide { id, accept } => Some((id, accept)),
            _ => None,
        })
        .collect();
    assert_eq!(decided, [("p1".into(), true), ("p2".into(), false)]);
}

#[test]
fn a_session_restores_a_fact_forgotten_since_and_undoes_a_merge() {
    let journal = memory_rig::recalling(&[
        ("m-old", LEVEL_PROJECT, "Old words."),
        ("m-gone", LEVEL_SESSION, "A gone fact."),
    ]);
    let mut kept = store(&[
        ("m-new", LEVEL_PROJECT, "New words."),
        ("m-old", LEVEL_PROJECT, "Old words."),
        ("m-gone", LEVEL_SESSION, "A gone fact."),
    ]);
    for f in &mut kept.facts {
        f.forgotten = f.id != "m-new";
    }
    kept.replaced.insert("m-old".into(), "m-new".into());
    kept.tidied.insert(
        "m-new".into(),
        ev_live::Tidy {
            reason: "the same fact".into(),
            merged: vec!["m-old".into()],
        },
    );
    let at = |t: &str| chrono::DateTime::parse_from_rfc3339(t).expect("a time");
    let version = |text: &str, updated: &str, routine: &str| ev_protocol::Version {
        fact: ev_protocol::Fact {
            text: text.into(),
            updated: Some(at(updated)),
            ..fact("m-new", LEVEL_PROJECT, text)
        },
        by: ev_protocol::FactSource {
            routine: routine.into(),
            ..ev_protocol::FactSource::default()
        },
        ..ev_protocol::Version::default()
    };
    kept.history.insert(
        "m-new".into(),
        vec![
            version("New words, first.", "2026-10-18T09:00:00Z", ""),
            version("New words.", "2026-10-18T09:30:00Z", "consolidate"),
        ],
    );
    let (mut rig, server) = memory_rig::details_with(kept, &journal);
    assert!(says(&rig, "Forgotten since"), "what became of it");
    assert!(says(&rig, "Replaced by consolidation"));
    click(&mut rig, "Restore");
    until(&mut rig, "restored", |rig| !says(rig, "Forgotten since"));
    assert!(server.fact("m-gone").is_some_and(|f| !f.forgotten));
    click(&mut rig, "Undo");
    until(&mut rig, "the merge is undone", |rig| {
        !says(rig, "Replaced by consolidation")
    });
    let undone: Vec<_> = changes(&server)
        .into_iter()
        .map(|(id, c)| (id, c.forgotten, c.revert.is_some()))
        .collect();
    assert_eq!(
        undone[1..],
        [
            ("m-old".into(), Some(false), false),
            ("m-new".into(), None, true)
        ],
        "the merged fact back, then the merge's own change reverted"
    );
    assert!(server.fact("m-old").is_some_and(|f| !f.forgotten));
}

#[test]
fn a_panel_draws_forty_facts_then_show_n_more() {
    let facts: Vec<(String, String)> = (1..=45)
        .map(|n| (format!("m{n}"), format!("Fact number {n}.")))
        .collect();
    let refs: Vec<(&str, &str, &str)> = facts
        .iter()
        .map(|(id, text)| (id.as_str(), LEVEL_SESSION, text.as_str()))
        .collect();
    let (mut rig, _server) = memory_rig::details(store(&refs));
    assert!(labelled(&rig, "Fact number 40."));
    assert!(!labelled(&rig, "Fact number 41."), "the 41st waits");
    scroll_to(&mut rig, "Show 5 more");
    click(&mut rig, "Show 5 more");
    assert!(labelled(&rig, "Fact number 45."));
    assert!(!labelled(&rig, "Show 5 more"));
}

#[test]
fn a_refused_edit_keeps_the_text_with_the_reason_and_a_lost_one_may_have_been_saved() {
    let (mut rig, server) = memory_rig::details(store(&[("m1", LEVEL_SESSION, HELD)]));
    server.fail_next(RequestError::new("a fact is at most two sentences"));
    click(&mut rig, HELD);
    rig.cmd('a', code::A);
    rig.type_text("Too long.");
    rig.enter(false);
    until(&mut rig, "the refusal", |rig| {
        says(rig, "Could not save: a fact is at most two sentences")
    });
    assert_eq!(field_text(&mut rig).as_deref(), Some("Too long."), "kept");
    server.fail_next(RequestError::Uncertain("connection reset".into()));
    rig.enter(false);
    until(&mut rig, "the uncertain end", |rig| {
        says(rig, "may have been saved")
    });
    assert_eq!(field_text(&mut rig).as_deref(), Some("Too long."), "kept");
    assert!(!says(&rig, "Could not save"), "not told as a refusal");
    // a refused forget says why under its row, which stays
    server.fail_next(RequestError::new("the store is read-only"));
    escape(&mut rig);
    hover(&mut rig, HELD);
    click(&mut rig, "Forget");
    until(&mut rig, "the forget's refusal", |rig| {
        says(rig, "Could not forget: the store is read-only")
    });
    assert!(labelled(&rig, HELD));
}

#[test]
fn a_fact_another_client_adds_shows_without_a_click() {
    let (mut rig, server) = memory_rig::details(store(&[("m1", LEVEL_SESSION, HELD)]));
    let lists = server.lists();
    server.add_elsewhere(fact("m9", LEVEL_SESSION, "Added elsewhere."));
    until(&mut rig, "listed again", |rig| {
        labelled(rig, "Added elsewhere.")
    });
    assert!(server.lists() > lists);
}

#[test]
fn the_keyboard_on_a_row_shows_its_actions_and_return_edits_it() {
    let (mut rig, _server) = memory_rig::details(store(&[("m1", LEVEL_SESSION, HELD)]));
    assert!(!labelled(&rig, "Edit"), "hidden at rest");
    for _ in 0..80 {
        if labelled(&rig, "Edit") {
            break;
        }
        rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    }
    assert!(
        labelled(&rig, "Edit"),
        "Tab reached the row: its actions show"
    );
    // the row's own key opens its field, with the fact's text
    rig.enter(false);
    assert_eq!(field_text(&mut rig).as_deref(), Some(HELD));
}
