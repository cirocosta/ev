//! `/plan` and `/goal` turn the message box into their mode, as on iOS
//! (`docs/desk.md`, "Draft and review"): the command leaves
//! the text, the words after it stay with the caret, and the box says
//! nothing more than its color and its placeholder.

use crate::common;

use common::Rig;
use common::plan::{calm, planning};
use ev_desk::chrome::composer::{Aim, Composer};
use ev_live::{Command, GoalCommand, RequestError};

const UNKNOWN: &str =
    "Delivery is unknown. Check the feed before choosing Retry with the original draft.";

fn composer(rig: &mut Rig) -> &mut Composer {
    &mut rig.desk().feed().expect("feed").composer
}

fn backspace(rig: &mut Rig) {
    rig.key(
        ev_host::Key::Backspace,
        ev_host::Modifiers::NONE,
        ev_host::code::BACKSPACE,
    );
}

#[test]
fn typing_plan_turns_the_box_into_plan_mode_and_keeps_the_words_after_it() {
    let (mut rig, bus) = Rig::with_bus(&calm());
    rig.cmd('l', ev_host::code::L);
    rig.type_text("/plan propose a change");
    assert_eq!(composer(&mut rig).field.text(), "propose a change");
    assert_eq!(composer(&mut rig).field.selection(), (16, 16), "the caret");
    assert_eq!(composer(&mut rig).aim(), Some(Aim::Plan));
    assert!(composer(&mut rig).slash_items().is_none(), "no chips");
    rig.settle("asked", |_| !bus.sent().is_empty());
    assert_eq!(bus.sent(), [Command::Planning { enabled: true }]);
    rig.answers_consumed();
    // the words after the command are the next message, not the command's
    assert_eq!(composer(&mut rig).field.text(), "propose a change");
    assert_eq!(composer(&mut rig).notice(), None);
    assert_eq!(composer(&mut rig).error(), None);
    // no hint, no echo of the text, no "Plan mode" words
    rig.until_gone("Plan mode");
    rig.until_gone("Use /plan, /plan on, /plan off, or /plan implement");
}

#[test]
fn key_by_key_the_command_waits_for_its_separator_and_nothing_is_dropped() {
    let (mut rig, bus) = Rig::with_bus(&calm());
    rig.cmd('l', ev_host::code::L);
    for c in ["/", "p", "l", "a", "n"] {
        rig.type_text(c);
    }
    assert_eq!(composer(&mut rig).field.text(), "/plan");
    assert_eq!(
        composer(&mut rig).aim(),
        None,
        "no mode before the separator"
    );
    for c in [" ", "f", "i", "x", " ", "i", "t"] {
        rig.type_text(c);
    }
    assert_eq!(composer(&mut rig).field.text(), "fix it");
    assert_eq!(composer(&mut rig).aim(), Some(Aim::Plan));
    rig.settle("asked", |_| !bus.sent().is_empty());
    assert_eq!(bus.sent(), [Command::Planning { enabled: true }]);
}

#[test]
fn a_word_that_starts_like_the_command_typed_key_by_key_stays_text() {
    let (mut rig, bus) = Rig::with_bus(&calm());
    rig.cmd('l', ev_host::code::L);
    for word in ["/planner notes", "/plan/notes", "/goals"] {
        composer(&mut rig).set_box("");
        rig.pump();
        for c in word.chars() {
            rig.type_text(&c.to_string());
        }
        assert_eq!(composer(&mut rig).field.text(), word);
        assert_eq!(composer(&mut rig).aim(), None, "{word}");
    }
    assert_eq!(bus.sent(), [], "nothing asked of the server");
}

#[test]
fn the_plan_chip_does_what_the_separator_does() {
    let (mut rig, bus) = Rig::with_bus(&calm());
    rig.cmd('l', ev_host::code::L);
    rig.type_text("/plan");
    rig.key(
        ev_host::Key::Tab,
        ev_host::Modifiers::NONE,
        ev_host::code::TAB,
    );
    assert_eq!(composer(&mut rig).field.text(), "");
    assert_eq!(composer(&mut rig).aim(), Some(Aim::Plan));
    rig.settle("asked", |_| !bus.sent().is_empty());
    assert_eq!(bus.sent(), [Command::Planning { enabled: true }]);
}

#[test]
fn a_running_turn_accepts_plan_selection_without_losing_the_draft() {
    let text = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../ev-protocol/tests/fixtures/idle.jsonl"
    ))
    .expect("fixture");
    let running: String = text.lines().take(4).collect::<Vec<_>>().join("\n");
    let (mut rig, bus) = Rig::with_bus(&running);
    rig.cmd('l', ev_host::code::L);
    rig.type_text("/plan draft it");
    rig.settle("asked", |_| !bus.sent().is_empty());
    assert_eq!(composer(&mut rig).field.text(), "draft it");
    assert_eq!(bus.sent(), [Command::Planning { enabled: true }]);
}

#[test]
fn a_confirmed_queue_keeps_its_selection_when_a_peer_switches() {
    let (mut rig, bus) = Rig::controlled_session(&calm(), "terminal-1");
    rig.settle("other controller", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.other_controller().is_some())
    });
    bus.hold(true);
    rig.cmd('l', ev_host::code::L);
    rig.type_text("keep this draft");
    rig.enter(false);
    rig.enter(false);
    bus.await_entered(1);
    bus.append(
        r#"{"seq":18,"time":"2026-10-18T10:08:00Z","type":"planning","planning":{"enabled":true}}"#,
    );
    rig.settle("peer selection observed", |desk| {
        desk.feed().unwrap().facts().seq >= 18
    });
    bus.fail_plan_queue(RequestError::new("planning selection changed"));
    bus.hold(false);
    rig.settle("request refused", |desk| {
        desk.feed().is_some_and(|f| f.composer.error().is_some())
    });
    assert!(
        matches!(bus.sent().as_slice(), [Command::PlanQueue { expected_planning: false, take_control: true, text, .. }] if text == "keep this draft")
    );
    assert_eq!(composer(&mut rig).field.text(), "keep this draft");
}

#[test]
fn a_queued_draft_keeps_the_observed_selection_when_a_peer_switches() {
    for selected in [false, true] {
        let journal = if selected { planning(None) } else { calm() };
        let (mut rig, bus) = Rig::with_bus(&journal);
        bus.hold(true);
        rig.cmd('l', ev_host::code::L);
        rig.type_text("keep this draft");
        rig.enter(false);
        bus.await_entered(1);
        let seq = if selected { 19 } else { 18 };
        bus.append(&format!(r#"{{"seq":{seq},"time":"2026-10-18T10:08:00Z","type":"planning","planning":{{"enabled":{}}}}}"#, !selected));
        rig.settle("peer selection observed", |desk| {
            desk.feed().unwrap().facts().seq >= seq
        });
        bus.fail_plan_queue(RequestError::new("planning selection changed"));
        bus.hold(false);
        rig.settle("queued request", |_| !bus.sent().is_empty());
        let first = bus.sent()[0].clone();
        assert!(
            matches!(&first, Command::PlanQueue { lineage, expected_planning, text, .. }
            if lineage == "fixture" && *expected_planning == selected && text == "keep this draft"),
            "{first:?}"
        );
        rig.settle("selection conflict", |desk| {
            desk.feed()
                .is_some_and(|f| f.composer.error().is_some() && !f.composer.sending())
        });
        assert_eq!(composer(&mut rig).field.text(), "keep this draft");
        assert_eq!(bus.sent().len(), 1, "no unguarded retry");
        rig.enter(false);
        rig.settle("new selection submitted", |_| bus.sent().len() == 2);
        let (
            Command::PlanQueue { id: old, .. },
            Command::PlanQueue {
                id: new,
                expected_planning,
                ..
            },
        ) = (&first, &bus.sent()[1])
        else {
            panic!("guarded queues")
        };
        assert_ne!(old, new, "a changed selection is a new input");
        assert_eq!(*expected_planning, !selected);
    }
}

#[test]
fn an_uncertain_guarded_queue_retries_the_original_selection() {
    let (mut rig, bus) = Rig::with_bus(&calm());
    bus.hold(true);
    bus.fail_plan_queue(RequestError::Uncertain("reply lost".into()));
    rig.cmd('l', ev_host::code::L);
    rig.type_text("draft");
    rig.enter(false);
    bus.await_entered(1);
    bus.append(
        r#"{"seq":18,"time":"2026-10-18T10:08:00Z","type":"planning","planning":{"enabled":true}}"#,
    );
    rig.settle("new selection", |desk| {
        desk.feed().unwrap().facts().seq >= 18
    });
    bus.hold(false);
    rig.settle("uncertain queue", |_| !bus.sent().is_empty());
    rig.answers_consumed();
    let first = bus.sent()[0].clone();
    assert!(matches!(
        &first,
        Command::PlanQueue {
            expected_planning: false,
            ..
        }
    ));
    rig.click_label("Retry queue");
    rig.settle("exact retry", |_| bus.sent().len() == 2);
    assert_eq!(bus.sent()[1], first);
}

#[test]
fn a_pending_plan_queues_enter_but_explicit_steer_names_the_open_turn() {
    let prefix = include_str!("../../../ev-protocol/tests/fixtures/idle.jsonl")
        .lines()
        .take(4)
        .collect::<Vec<_>>()
        .join("\n");
    let journal = format!(
        "{prefix}\n{}",
        r#"{"seq":5,"time":"2026-10-18T10:00:01Z","type":"planning","planning":{"enabled":true}}"#
    );
    for steer in [false, true] {
        let (mut rig, bus) = Rig::with_bus(&journal);
        rig.cmd('l', ev_host::code::L);
        rig.type_text("my draft");
        if steer {
            rig.click_label("Steer current turn");
        } else {
            rig.enter(false);
        }
        rig.settle("message request", |_| !bus.sent().is_empty());
        match &bus.sent()[0] {
            Command::Steer { turn, text, .. } if steer => {
                assert_eq!(turn, "t1");
                assert_eq!(text, "my draft");
            }
            Command::PlanQueue {
                lineage,
                expected_planning,
                text,
                ..
            } if !steer => {
                assert_eq!(lineage, "fixture");
                assert!(*expected_planning);
                assert_eq!(text, "my draft");
            }
            command => panic!("unexpected command: {command:?}"),
        }
    }
}

#[test]
fn a_send_during_plan_confirmation_queues_only_for_a_matching_receipt() {
    let prefix = include_str!("../../../ev-protocol/tests/fixtures/idle.jsonl")
        .lines()
        .take(4)
        .collect::<Vec<_>>()
        .join("\n");
    let event =
        r#"{"seq":5,"time":"2026-10-18T10:00:01Z","type":"planning","planning":{"enabled":true}}"#;
    for (feed_first, next_turn, flipped, lineage, refused) in [
        (false, false, false, "fixture", false),
        (true, false, false, "fixture", false),
        (true, true, false, "fixture", false),
        (true, false, true, "fixture", false),
        (false, false, false, "old", false),
        (false, false, false, "fixture", true),
    ] {
        let (mut rig, bus) = Rig::with_bus(&prefix);
        bus.plan_receipt(5, lineage);
        bus.hold(true);
        rig.cmd('l', ev_host::code::L);
        rig.type_text("/plan my draft");
        bus.await_entered(1);
        rig.enter(false);
        assert_eq!(composer(&mut rig).field.text(), "my draft");
        assert_eq!(bus.sent(), []);
        if feed_first {
            bus.append(event);
            if next_turn {
                bus.append(concat!(
                    r#"{"seq":6,"time":"2026-10-18T10:00:02Z","type":"turn.end","turn_end":{"id":"t1","status":"done"}}"#, "\n",
                    r#"{"seq":7,"time":"2026-10-18T10:00:03Z","type":"turn.start","turn_start":{"id":"t2"}}"#,
                ));
            }
            if flipped {
                bus.append(r#"{"seq":6,"time":"2026-10-18T10:00:02Z","type":"planning","planning":{"enabled":false}}"#);
            }
            rig.settle("planning feed caught up", |desk| {
                desk.feed().unwrap().facts().seq
                    >= if next_turn {
                        7
                    } else if flipped {
                        6
                    } else {
                        5
                    }
            });
        }
        if refused {
            bus.refuse("Plan refused");
        }
        bus.hold(false);
        if refused || lineage == "old" || flipped {
            rig.settle("Plan request reached the owner", |_| !bus.sent().is_empty());
            rig.answers_consumed();
            assert_eq!(composer(&mut rig).field.text(), "my draft");
            assert_eq!(bus.sent().len(), 1);
        } else {
            rig.settle("staged queue request", |_| bus.sent().len() == 2);
            assert!(
                matches!(&bus.sent()[1], Command::PlanQueue { lineage, text, expected_planning: true, .. } if lineage == "fixture" && text == "my draft")
            );
        }
    }
}

#[test]
fn a_refused_plan_mode_drops_the_color_and_keeps_the_words() {
    let (mut rig, bus) = Rig::with_bus(&calm());
    bus.refuse("Pause or clear the goal before changing Plan mode");
    rig.cmd('l', ev_host::code::L);
    rig.type_text("/plan draft it");
    rig.settle("the refusal", |desk| {
        desk.feed().is_some_and(|f| f.composer.error().is_some())
    });
    assert_eq!(
        composer(&mut rig).error(),
        Some("Could not change Plan mode: Pause or clear the goal before changing Plan mode")
    );
    assert_eq!(composer(&mut rig).field.text(), "draft it");
    assert_eq!(composer(&mut rig).aim(), None);
}

#[test]
fn an_uncertain_plan_mode_is_not_told_as_a_refusal() {
    let (mut rig, bus) = Rig::with_bus(&calm());
    bus.fail(RequestError::Uncertain("connection reset".into()));
    rig.cmd('l', ev_host::code::L);
    rig.type_text("/plan ");
    rig.settle("the failure", |desk| {
        desk.feed().is_some_and(|f| f.composer.error().is_some())
    });
    let error = composer(&mut rig).error().unwrap().to_owned();
    assert!(
        error.starts_with("Could not confirm the request to change Plan mode"),
        "{error}"
    );
}

#[test]
fn backspace_in_the_empty_box_leaves_plan_mode_but_a_held_one_does_not() {
    let (mut rig, bus) = Rig::with_bus(&planning(None));
    rig.cmd('l', ev_host::code::L);
    rig.type_text("x");
    let mut held = ev_host::KeyEvent::new(ev_host::KeyState::Down, ev_host::Key::Backspace)
        .with_code(ev_host::code::BACKSPACE);
    held.repeat = true;
    rig.send(ev_host::Event::Key(held.clone()));
    rig.pump();
    rig.send(ev_host::Event::Key(held));
    rig.pump();
    assert_eq!(composer(&mut rig).field.text(), "");
    assert_eq!(bus.sent(), [], "a held key does not leave the mode");
    backspace(&mut rig);
    rig.settle("left", |_| !bus.sent().is_empty());
    assert_eq!(bus.sent(), [Command::Planning { enabled: false }]);
}

#[test]
fn goal_mode_sets_the_text_as_the_objective_and_backspace_leaves_it() {
    let (mut rig, bus) = Rig::with_bus(&common::with_incarnation(&calm()));
    rig.cmd('l', ev_host::code::L);
    rig.type_text("/goal ");
    assert_eq!(composer(&mut rig).aim(), Some(Aim::Goal));
    backspace(&mut rig);
    assert_eq!(composer(&mut rig).aim(), None);
    rig.type_text("/goal ship it");
    assert_eq!(composer(&mut rig).field.text(), "ship it");
    rig.enter(false);
    rig.settle("set", |_| !bus.sent().is_empty());
    let Command::Goal(GoalCommand::Set {
        objective, expect, ..
    }) = bus.sent()[0].clone()
    else {
        panic!("a goal, not a message: {:?}", bus.sent());
    };
    assert_eq!(objective, "ship it");
    assert_eq!(expect, ev_protocol::command::ExpectGoal::Absent {});
    rig.settle("accepted", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.field.is_empty() && f.composer.aim().is_none())
    });
}

#[test]
fn uncertain_staged_queue_requires_explicit_retry_before_steer() {
    let prefix = include_str!("../../../ev-protocol/tests/fixtures/idle.jsonl")
        .lines()
        .take(4)
        .collect::<Vec<_>>()
        .join("\n");
    for (accepted, forget) in [(false, false), (true, false), (false, true)] {
        let (mut rig, bus) = Rig::with_bus(&prefix);
        bus.plan_receipt(5, "fixture");
        bus.fail_plan_queue(ev_live::RequestError::Uncertain("reply lost".into()));
        bus.hold(true);
        rig.cmd('l', ev_host::code::L);
        rig.type_text("/plan my draft");
        bus.await_entered(1);
        rig.enter(false);
        bus.hold(false);
        bus.append(r#"{"seq":5,"time":"2026-10-18T10:00:01Z","type":"planning","planning":{"enabled":true}}"#);
        rig.settle("queue uncertain", |_| bus.sent().len() == 2);
        rig.answers_consumed();
        // its row comes with a later snapshot and moves the buttons below
        rig.until_shown("Unconfirmed");
        assert_eq!(composer(&mut rig).error(), Some(UNKNOWN));
        let first = bus.sent()[1].clone();
        let id = match &first {
            Command::PlanQueue { id, .. } => id.clone(),
            command => panic!("{command:?}"),
        };
        if accepted {
            bus.append(&format!(r#"{{"seq":6,"time":"2026-10-18T10:00:02Z","type":"input","input":{{"id":"{id}","mode":"queue","text":"my draft","plan_only":true}}}}"#));
            rig.settle("queued event", |desk| desk.feed().unwrap().facts().seq >= 6);
        }
        rig.click_label("Steer current turn");
        rig.pump();
        assert_eq!(
            bus.sent().len(),
            2,
            "steer must not retry or replace the queue"
        );
        assert_eq!(composer(&mut rig).field.text(), "my draft");
        if forget {
            composer(&mut rig).field.set_text("different draft");
            rig.pump();
            rig.click_label("Steer current turn");
            rig.pump();
            assert_eq!(bus.sent().len(), 2);
            rig.click_label("Forget queue retry");
            rig.pump();
            assert_eq!(bus.sent().len(), 2);
            rig.click_label("Confirm forget queue retry");
            rig.pump();
            assert_eq!(bus.sent().len(), 2);
            rig.click_label("Steer current turn");
            rig.settle("explicit new steer", |_| bus.sent().len() == 3);
            assert!(
                matches!(&bus.sent()[2], Command::Steer { text, turn, .. } if text == "different draft" && turn == "t1")
            );
            continue;
        }
        if !accepted {
            composer(&mut rig).staged.effort = "high".into();
            bus.fail_plan_queue(RequestError::new("retry refused"));
        }
        rig.click_label("Retry queue");
        rig.pump();
        rig.settle("queue retry", |_| bus.sent().len() >= 3);
        assert_eq!(bus.sent()[2], first);
        rig.answers_consumed();
        if !accepted {
            assert_eq!(composer(&mut rig).error(), Some(UNKNOWN));
            assert_eq!(
                composer(&mut rig).staged.effort,
                "high",
                "recovery must leave the next-message picker intact"
            );
            rig.click_label("Retry queue");
            rig.settle("second queue retry", |_| bus.sent().len() >= 4);
            assert_eq!(bus.sent()[3], first);
        }
    }
}

#[test]
fn same_frame_plan_text_and_enter_stages_until_plan_is_confirmed() {
    let (mut rig, bus) = Rig::with_bus(&calm());
    bus.plan_receipt(18, "fixture");
    bus.hold(true);
    rig.cmd('l', ev_host::code::L);
    rig.queue_paste(Some("/plan my draft"), None);
    rig.send(ev_host::Event::Key(
        ev_host::KeyEvent::new(ev_host::KeyState::Down, ev_host::Key::Enter)
            .with_code(ev_host::code::RETURN),
    ));
    rig.pump();
    bus.await_entered(1);
    assert_eq!(composer(&mut rig).field.text(), "my draft");
    assert_eq!(bus.sent(), []);
    bus.hold(false);
    rig.settle("planning request and staged draft", |_| {
        bus.sent().len() == 2
    });
    assert_eq!(bus.sent()[0], Command::Planning { enabled: true });
    assert!(
        matches!(&bus.sent()[1], Command::PlanQueue { text, expected_planning: true, .. } if text == "my draft")
    );
}

#[test]
fn enter_during_pending_leave_queues_after_its_own_receipt() {
    let (mut rig, bus) = Rig::with_bus(&planning(None));
    bus.plan_receipt(19, "fixture");
    bus.hold(true);
    rig.cmd('l', ev_host::code::L);
    backspace(&mut rig);
    bus.await_entered(1);
    rig.type_text("draft");
    rig.enter(false);
    assert_eq!(bus.sent(), []);
    bus.hold(false);
    rig.settle("leave and staged draft", |_| bus.sent().len() == 2);
    assert_eq!(bus.sent()[0], Command::Planning { enabled: false });
    assert!(
        matches!(&bus.sent()[1], Command::PlanQueue { text, expected_planning: false, .. } if text == "draft")
    );
}

#[test]
fn same_frame_plan_draft_does_not_queue_after_a_pending_leave() {
    let (mut rig, bus) = Rig::with_bus(&planning(None));
    bus.plan_receipt(19, "fixture");
    bus.hold(true);
    rig.cmd('l', ev_host::code::L);
    backspace(&mut rig);
    bus.await_entered(1);
    rig.queue_paste(Some("/plan draft"), None);
    rig.send(ev_host::Event::Key(
        ev_host::KeyEvent::new(ev_host::KeyState::Down, ev_host::Key::Enter)
            .with_code(ev_host::code::RETURN),
    ));
    rig.pump();
    assert_eq!(composer(&mut rig).field.text(), "draft");
    bus.hold(false);
    rig.settle("leave reply", |_| !bus.sent().is_empty());
    rig.answers_consumed();
    bus.append(r#"{"seq":19,"time":"2026-10-18T10:07:01Z","type":"planning","planning":{"enabled":false}}"#);
    rig.settle("leave event", |desk| desk.feed().unwrap().facts().seq >= 19);
    rig.answers_consumed();
    assert_eq!(bus.sent(), [Command::Planning { enabled: false }]);
    assert_eq!(composer(&mut rig).field.text(), "draft");
}

#[test]
fn pending_plan_selection_controls_backspace_and_superseded_aim() {
    let prefix = include_str!("../../../ev-protocol/tests/fixtures/idle.jsonl")
        .lines()
        .take(4)
        .collect::<Vec<_>>()
        .join("\n");
    let pending = format!(
        "{prefix}\n{}",
        r#"{"seq":5,"time":"2026-10-18T10:00:01Z","type":"planning","planning":{"enabled":true}}"#
    );
    let (mut rig, bus) = Rig::with_bus(&pending);
    rig.cmd('l', ev_host::code::L);
    backspace(&mut rig);
    rig.settle("cancel pending Plan", |_| !bus.sent().is_empty());
    assert_eq!(bus.sent(), [Command::Planning { enabled: false }]);

    let (mut rig, bus) = Rig::with_bus(&prefix);
    bus.plan_receipt(5, "fixture");
    bus.hold(true);
    rig.cmd('l', ev_host::code::L);
    rig.type_text("/plan draft");
    bus.await_entered(1);
    bus.append(concat!(
        r#"{"seq":5,"time":"2026-10-18T10:00:01Z","type":"planning","planning":{"enabled":true}}"#,
        "\n",
        r#"{"seq":6,"time":"2026-10-18T10:00:02Z","type":"planning","planning":{"enabled":false}}"#
    ));
    rig.settle("superseding selection", |desk| {
        desk.feed().unwrap().facts().seq >= 6
    });
    bus.hold(false);
    rig.settle("selection reply", |_| !bus.sent().is_empty());
    rig.answers_consumed();
    assert_eq!(composer(&mut rig).aim(), None);
    assert_eq!(composer(&mut rig).field.text(), "draft");
}

#[test]
fn uncertain_explicit_steer_cannot_be_replaced_by_queue() {
    let prefix = include_str!("../../../ev-protocol/tests/fixtures/idle.jsonl")
        .lines()
        .take(4)
        .collect::<Vec<_>>()
        .join("\n");
    let journal = format!(
        "{prefix}\n{}",
        r#"{"seq":5,"time":"2026-10-18T10:00:01Z","type":"planning","planning":{"enabled":true}}"#
    );
    let (mut rig, bus) = Rig::with_bus(&journal);
    bus.fail(RequestError::Uncertain("reply lost".into()));
    rig.cmd('l', ev_host::code::L);
    rig.type_text("draft");
    rig.click_label("Steer current turn");
    rig.settle("first steer", |_| !bus.sent().is_empty());
    // Zero pending requests can also mean the publisher has not observed it yet.
    rig.settle("uncertain steer outcome", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.error() == Some(UNKNOWN) && !f.composer.sending())
    });
    let first = bus.sent()[0].clone();
    assert!(matches!(&first, Command::Steer { turn, .. } if turn == "t1"));
    rig.key(
        ev_host::Key::Enter,
        ev_host::Modifiers::META,
        ev_host::code::RETURN,
    );
    rig.pump();
    assert_eq!(bus.sent().len(), 1);
    rig.click_label("Retry steer");
    rig.pump();
    rig.settle("same steer retry", |_| bus.sent().len() >= 2);
    assert_eq!(bus.sent()[1], first);
}
