//! The slash commands of the message box through the window
//! (`docs/desk.md`, "Slash commands"): the chips that `/`
//! opens, the keys that move and take them, and what each command does.

use crate::common;

use common::{Bus, Rig};
use ev_desk::chrome::composer::Composer;
use ev_host::{Key, Modifiers, code};
use ev_live::{Command, GoalCommand};

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");

/// The first `n` lines of a fixture journal.
fn head(name: &str, n: usize) -> String {
    let text = std::fs::read_to_string(format!("{FIXTURES}/{name}.jsonl")).expect("fixture");
    text.lines().take(n).collect::<Vec<_>>().join("\n")
}

/// A finished turn: nothing runs.
fn calm() -> String {
    head("idle", 10)
}

/// A turn that runs.
fn running() -> String {
    head("idle", 4)
}

fn composer(rig: &mut Rig) -> &mut Composer {
    &mut rig.desk().feed().expect("feed").composer
}

fn text(rig: &mut Rig) -> String {
    composer(rig).field.text().to_owned()
}

fn labels(rig: &mut Rig) -> Vec<String> {
    composer(rig)
        .slash_items()
        .map(|items| items.iter().map(|s| s.label.clone()).collect())
        .unwrap_or_default()
}

/// Focuses the box and types `typed`.
fn typed(rig: &mut Rig, typed: &str) {
    rig.cmd('l', code::L);
    rig.type_text(typed);
}

fn press(rig: &mut Rig, key: Key, hardware: u16) {
    rig.key(key, Modifiers::NONE, hardware);
}

fn settle_sent(rig: &mut Rig, bus: &Bus, count: usize) {
    rig.settle(
        &format!("{count} commands arrived, have {:?}", bus.sent()),
        |_| bus.sent().len() >= count,
    );
}

#[test]
fn a_slash_shows_the_commands_as_chips_and_typing_filters_them() {
    let mut rig = Rig::with_journal(&calm());
    typed(&mut rig, "/");
    let all = labels(&mut rig);
    assert_eq!(all.len(), 19, "every command is on offer");
    assert_eq!(&all[..3], ["/new", "/model", "/effort"]);
    // the row draws the first 12 of them: /changes is the twelfth
    assert!(rig.center_of("/stop").is_some());
    assert!(rig.center_of("/search").is_none() && rig.center_of("/help").is_none());
    // the line of the highlighted one is under the box
    assert!(rig.center_of("Start a session in this directory").is_some());
    // names that start with the text first, then those that hold it
    rig.type_text("f");
    assert_eq!(
        labels(&mut rig),
        ["/fold", "/files", "/fork", "/effort", "/unfold"]
    );
    // archive keeps history and in-place files, but discards the owned workspace.
    let mut archive = Rig::with_journal(&calm());
    typed(&mut archive, "/arc");
    assert_eq!(labels(&mut archive), ["/archive", "/search"]);
    assert!(
        archive
            .center_of("Archive this session, retaining history and discarding its owned workspace")
            .is_some()
    );
    // text that is not a command shows nothing
    let mut other = Rig::with_journal(&calm());
    typed(&mut other, "hello");
    assert!(composer(&mut other).slash_items().is_none());
    assert!(other.center_of("/new").is_none());
}

#[test]
fn up_and_down_wrap_around_and_the_footer_follows_the_highlight() {
    let mut rig = Rig::with_journal(&calm());
    typed(&mut rig, "/");
    assert_eq!(composer(&mut rig).slash_at(), 0);
    press(&mut rig, Key::Down, code::ARROW_DOWN);
    assert_eq!(composer(&mut rig).slash_at(), 1);
    let detail = composer(&mut rig).slash_items().expect("chips")[1]
        .detail
        .clone();
    assert!(detail.starts_with("Switch the model from the next message"));
    assert!(
        rig.center_of(&detail).is_some(),
        "the footer reads {detail:?}"
    );
    press(&mut rig, Key::Up, code::ARROW_UP);
    press(&mut rig, Key::Up, code::ARROW_UP);
    // above the first is the last chip drawn, the twelfth
    assert_eq!(composer(&mut rig).slash_at(), 11);
    press(&mut rig, Key::Down, code::ARROW_DOWN);
    assert_eq!(composer(&mut rig).slash_at(), 0);
    // the keys moved the highlight, not the caret nor the text
    assert_eq!(text(&mut rig), "/");
}

#[test]
fn escape_clears_the_box_and_does_not_stop_the_turn() {
    let (mut rig, bus) = Rig::with_bus(&running());
    typed(&mut rig, "/st");
    assert_eq!(labels(&mut rig)[0], "/stop");
    press(&mut rig, Key::Escape, code::ESCAPE);
    assert_eq!(text(&mut rig), "");
    assert!(composer(&mut rig).slash_items().is_none());
    // with no command showing, Escape stops the turn that runs: this is
    // the first command the source ever sees
    press(&mut rig, Key::Escape, code::ESCAPE);
    settle_sent(&mut rig, &bus, 1);
    assert!(matches!(bus.sent()[0], Command::Interrupt { .. }));
    assert_eq!(bus.sent().len(), 1);
}

#[test]
fn a_command_that_matches_nothing_says_so_and_never_sends() {
    let (mut rig, bus) = Rig::with_bus(&calm());
    typed(&mut rig, "/zzz");
    assert!(
        composer(&mut rig)
            .slash_items()
            .is_some_and(<[_]>::is_empty)
    );
    assert!(rig.center_of("No command matches").is_some());
    rig.enter(false);
    assert_eq!(
        composer(&mut rig).notice(),
        Some(if cfg!(target_os = "macos") {
            "No command matches; ⎋ to clear the box"
        } else {
            "No command matches; Esc to clear the box"
        })
    );
    assert_eq!(text(&mut rig), "/zzz", "the text stays");
    // typing on takes the notice away
    press(&mut rig, Key::Escape, code::ESCAPE);
    assert_eq!(text(&mut rig), "");
    rig.type_text("ok");
    rig.enter(false);
    settle_sent(&mut rig, &bus, 1);
    // the only command is the message: the Enter on /zzz sent nothing
    assert!(
        matches!(&bus.sent()[0], Command::PlanQueue { expected_planning: false, text, .. } if text == "ok")
    );
    assert_eq!(bus.sent().len(), 1);
}

#[test]
fn a_line_that_adds_text_to_a_command_without_choices_is_a_message() {
    let (mut rig, bus) = Rig::with_bus(&calm());
    typed(&mut rig, "/new later");
    assert!(composer(&mut rig).slash_items().is_none());
    rig.enter(false);
    settle_sent(&mut rig, &bus, 1);
    assert!(
        matches!(&bus.sent()[0], Command::PlanQueue { expected_planning: false, text, .. } if text == "/new later")
    );
}

#[test]
fn tab_shows_a_commands_choices_and_picking_one_stages_it_for_the_next_message() {
    let (mut rig, bus) = Rig::with_bus(&calm());
    typed(&mut rig, "/mod");
    press(&mut rig, Key::Tab, code::TAB);
    assert_eq!(text(&mut rig), "/model ", "Tab writes the command");
    // the lists come from the server when `/model` needs them
    rig.settle("the models are listed", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.slash_items().is_some_and(|i| i.len() == 3))
    });
    assert_eq!(
        labels(&mut rig),
        ["codex / gpt-a", "codex / gpt-b", "claude / opus"]
    );
    press(&mut rig, Key::Down, code::ARROW_DOWN);
    press(&mut rig, Key::Tab, code::TAB);
    assert_eq!(text(&mut rig), "", "a local command clears the box");
    assert_eq!(composer(&mut rig).staged.model, "gpt-b");
    // nothing was sent for the pick; the next message carries it
    assert_eq!(bus.sent(), []);
    rig.type_text("go");
    rig.enter(false);
    settle_sent(&mut rig, &bus, 2);
    assert!(matches!(
        &bus.sent()[0],
        Command::Configure { model, .. } if model == "gpt-b"
    ));
    assert!(
        matches!(&bus.sent()[1], Command::PlanQueue { expected_planning: false, text, .. } if text == "go")
    );
}

#[test]
fn effort_lists_the_values_and_marks_the_one_in_use() {
    let mut rig = Rig::with_journal(&calm());
    typed(&mut rig, "/effort ");
    rig.settle("the efforts are listed", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.slash_items().is_some_and(|i| !i.is_empty()))
    });
    let items = composer(&mut rig).slash_items().expect("chips").to_vec();
    assert_eq!(
        items.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(),
        ["minimal", "low", "medium", "high"]
    );
    // the one in use is the session's own (the fixture sets none, so
    // none is marked), and the rest say what they do
    let effort = rig.desk().feed().expect("feed").snapshot().effort.clone();
    assert_eq!(&*effort, "");
    assert!(items.iter().all(|s| !s.current));
    assert!(items.iter().all(|s| if s.current {
        s.detail == "In use now"
    } else {
        s.detail == format!("Use {} from the next message", s.label)
    }));
}

#[test]
fn stop_keeps_its_text_when_the_turn_id_is_missing() {
    let journal = running().replace(r#""turn_start":{"id":"t1"}"#, r#""turn_start":{"id":""}"#);
    let (mut rig, bus) = Rig::with_bus(&journal);
    typed(&mut rig, "/stop");
    rig.enter(false);
    assert_eq!(text(&mut rig), "/stop");
    assert_eq!(
        composer(&mut rig).notice(),
        Some("The running turn is unavailable; nothing was stopped.")
    );
    assert_eq!(bus.sent().len(), 0);
}

#[test]
fn stop_keeps_its_text_until_the_server_accepts_and_a_refusal_keeps_it() {
    let (mut rig, bus) = Rig::with_bus(&running());
    bus.hold(true);
    typed(&mut rig, "/stop");
    rig.enter(false);
    bus.await_entered(1);
    // the request waits: the text stays in the box
    assert_eq!(text(&mut rig), "/stop");
    bus.hold(false);
    rig.settle("the box emptied when the stop was accepted", |desk| {
        desk.feed().is_some_and(|f| f.composer.field.is_empty())
    });
    assert!(matches!(bus.sent()[0], Command::Interrupt { .. }));
    // a refusal leaves the text and says why
    bus.refuse("the turn is gone");
    typed(&mut rig, "/stop");
    rig.enter(false);
    rig.settle("the refusal shows", |desk| {
        desk.feed().is_some_and(|f| f.composer.error().is_some())
    });
    assert_eq!(
        composer(&mut rig).error(),
        Some("Could not stop the turn: the turn is gone")
    );
    assert_eq!(text(&mut rig), "/stop", "the draft stays");
}

#[test]
fn stop_without_a_turn_says_so() {
    let (mut rig, bus) = Rig::with_bus(&calm());
    typed(&mut rig, "/stop");
    rig.enter(false);
    assert_eq!(composer(&mut rig).notice(), Some("No turn is running"));
    assert_eq!(text(&mut rig), "/stop");
    assert!(rig.center_of("No turn is running").is_some());
    // the next message is the first thing the source gets
    rig.cmd('a', code::A);
    rig.type_text("hello");
    rig.enter(false);
    settle_sent(&mut rig, &bus, 1);
    assert!(matches!(
        &bus.sent()[0],
        Command::PlanQueue {
            expected_planning: false,
            ..
        }
    ));
}

#[test]
fn goal_mode_sets_the_objective_with_the_text_kept_until_the_server_has_it() {
    let (mut rig, bus) = Rig::with_bus(&common::with_incarnation(&calm()));
    typed(&mut rig, "/goal ship it");
    assert_eq!(text(&mut rig), "ship it");
    assert!(labels(&mut rig).is_empty(), "no chips in Goal mode");
    bus.hold(true);
    rig.enter(false);
    bus.await_entered(1);
    assert_eq!(text(&mut rig), "ship it");
    bus.hold(false);
    rig.settle("accepted", |desk| {
        desk.feed().is_some_and(|f| f.composer.field.is_empty())
    });
    let Command::Goal(GoalCommand::Set {
        objective,
        expect,
        take_control,
        ..
    }) = bus.sent()[0].clone()
    else {
        panic!("a goal set, got {:?}", bus.sent());
    };
    assert_eq!(objective, "ship it");
    assert_eq!(expect, ev_protocol::command::ExpectGoal::Absent {});
    assert!(!take_control);
}

#[test]
fn goal_start_targets_the_displayed_goal() {
    let journal = format!(
        "{}\n{}",
        calm(),
        r#"{"seq":11,"time":"2026-10-18T10:00:33Z","type":"goal","goal":{"id":"g1","action":"set","objective":"old work"}}"#
    );
    let (mut rig, bus) = Rig::with_bus(&common::with_incarnation(&journal));
    typed(&mut rig, "/goal new work");
    rig.enter(false);
    settle_sent(&mut rig, &bus, 1);
    assert!(
        matches!(&bus.sent()[0], Command::Goal(GoalCommand::Set { objective, expect: ev_protocol::command::ExpectGoal::Matching { id, objective: old, finished: false }, .. }) if objective == "new work" && id == "g1" && old == "old work")
    );
}

#[test]
fn goal_start_confirms_takeover_in_the_guarded_request() {
    let (mut rig, bus) = Rig::controlled_session(&calm(), "terminal-1");
    rig.settle("the control frame", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.other_controller().is_some())
    });
    typed(&mut rig, "/goal ship it");
    rig.enter(false);
    assert_eq!(text(&mut rig), "ship it");
    assert_eq!(
        composer(&mut rig).notice(),
        Some("A terminal has control. Press Enter again to take control and change the goal.")
    );
    assert_eq!(bus.sent(), []);
    rig.enter(false);
    settle_sent(&mut rig, &bus, 1);
    assert!(
        matches!(bus.sent().as_slice(), [Command::Goal(GoalCommand::Set { objective, expect: ev_protocol::command::ExpectGoal::Absent {}, take_control: true, .. })] if objective == "ship it")
    );
}

#[test]
fn a_command_for_the_controller_asks_first_when_another_client_has_control() {
    let (mut rig, bus) = Rig::with_control(&running(), "terminal-1");
    rig.settle("the control frame", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.other_controller().is_some())
    });
    typed(&mut rig, "/stop");
    rig.enter(false);
    assert_eq!(
        composer(&mut rig).notice(),
        Some("A terminal has control. Press Enter again to take control and stop the turn.")
    );
    assert_eq!(text(&mut rig), "/stop");
    // Confirmation for a previous turn cannot authorize takeover on its successor.
    bus.replace_running_turn(&mut rig);
    rig.enter(false);
    assert_eq!(
        composer(&mut rig).notice(),
        Some("A terminal has control. Press Enter again to take control and stop the turn.")
    );
    rig.enter(false);
    settle_sent(&mut rig, &bus, 1);
    assert!(
        matches!(bus.sent().as_slice(), [Command::Interrupt { turn, take_control: true }] if turn == "t2")
    );
}

#[test]
fn local_commands_run_and_clear_the_box() {
    let mut rig = Rig::with_journal(&calm());
    let origin = rig.desk().panes().command();
    // /files shows the Files view beside the conversation
    typed(&mut rig, "/files");
    rig.enter(false);
    let files = rig.desk().views().shown.expect("a view is on screen");
    assert!(rig.desk().views().files_view(files).is_some());
    let panes = rig.desk().panes();
    assert_eq!(panes.panes()[0].id(), origin);
    assert_eq!(
        panes.panes()[1].selected(),
        Some(ev_desk::panes::Resource::View(files))
    );
    rig.desk().activate_tab(0);
    rig.pump();
    // /search opens the search bar
    typed(&mut rig, "/search");
    rig.enter(false);
    rig.settle("the search bar shows", |desk| {
        desk.feed().is_some_and(|f| f.searching())
    });
    // /help writes a slash into the box and lists the commands
    let mut rig = Rig::with_journal(&calm());
    typed(&mut rig, "/hel");
    rig.enter(false);
    assert_eq!(text(&mut rig), "/");
    assert_eq!(labels(&mut rig).len(), 19);
}

#[test]
fn live_voice_controls_follow_the_room_and_preserve_typed_text() {
    use ev_desk::{VoicePhase, VoiceState};
    let mut rig = Rig::with_journal(&calm());
    let key = rig.desk().active_key().unwrap().clone();
    typed(&mut rig, "a typed message");
    for (phase, wanted, absent) in [
        (VoicePhase::Joining, "Cancel Live Voice", "Rejoin"),
        (VoicePhase::Listening, "End Live Voice", "Rejoin"),
        (VoicePhase::Speaking, "End Live Voice", "Cut In"),
        (VoicePhase::Muted, "End Live Voice", "Unmute"),
        (VoicePhase::Ending, "Ending Live Voice…", "Rejoin"),
        (VoicePhase::Interrupted, "Rejoin", "End Live Voice"),
        (VoicePhase::Error, "Live Voice stopped", "End Live Voice"),
    ] {
        rig.desk().stage_voice(VoiceState {
            key: Some(key.clone()),
            attempt: 1,
            phase,
            muted: phase == VoicePhase::Muted,
            ..VoiceState::default()
        });
        rig.until_shown(wanted);
        assert!(rig.center_of(absent).is_none());
        assert_eq!(text(&mut rig), "a typed message");
    }
}

// With the meter still (no motion at level 0, as under Reduce Motion), a
// muted microphone and a quiet room must not look the same.
#[test]
fn a_muted_call_is_distinct_from_silent_listening_in_the_same_slot() {
    use ev_desk::{VoicePhase, VoiceState};
    let mut rig = Rig::with_journal(&calm());
    let key = rig.desk().active_key().unwrap().clone();
    let stage = |rig: &mut Rig, phase, muted, name: &str| {
        rig.desk().stage_voice(VoiceState {
            key: Some(key.clone()),
            attempt: 1,
            phase,
            muted,
            ..VoiceState::default()
        });
        rig.until_shown(name);
        rig.nudge();
        let slot = rig.rect_of(name).expect("state slot");
        let stop = rig.rect_of("End Live Voice").expect("stop button");
        let glyphs = common::ink::glyphs_in(
            rig,
            ev_draw::geom::Rect::new(slot.0, slot.1, slot.2, slot.3),
        )
        .len();
        (slot, stop, rig.composer_rect(), glyphs)
    };
    let silent = stage(&mut rig, VoicePhase::Listening, false, "Listening");
    let muted = stage(&mut rig, VoicePhase::Muted, true, "Microphone muted");
    assert_eq!(silent.3, 0, "a quiet room draws bars, not a glyph");
    assert!(muted.3 > 0, "a muted microphone draws a crossed-out glyph");
    assert_eq!(muted.0, silent.0, "the 16-point slot does not move");
    assert_eq!(muted.0.2, 16.0);
    assert_eq!(muted.1, silent.1, "the stop control does not move");
    assert_eq!(muted.2, silent.2, "the box does not move");
}

fn voice_hint(rig: &mut Rig, command: &str) -> String {
    rig.cmd('l', code::L);
    rig.cmd('a', code::A);
    rig.type_text(command);
    let items = composer(rig).slash_items().expect("voice choices");
    let label = if command.ends_with(' ') {
        "/voice on"
    } else {
        "/voice"
    };
    assert_eq!(items[0].label, label);
    items[0].detail.clone()
}

// the one-click start has no confirmation, so the picker says what it does
#[test]
fn the_voice_start_hint_names_the_owner_and_where_audio_goes() {
    let mut rig = Rig::with_journal(&calm());
    let owner = rig.desk().active_key().unwrap().machine.to_string();
    for command in ["/voice", "/voice "] {
        let hint = voice_hint(&mut rig, command);
        for part in [
            owner.as_str(),
            "microphone audio",
            "Codex",
            "final lines",
            "this session",
        ] {
            assert!(hint.contains(part), "{part:?} missing from {hint:?}");
        }
        assert!(!hint.contains("Move"), "{hint:?}");
    }
}

#[test]
#[cfg(target_os = "macos")]
fn the_voice_start_hint_says_when_it_moves_the_active_call() {
    use ev_desk::{VoicePhase, VoiceState};
    let journal = calm();
    let (mut rig, _) = Rig::with_children(&journal, "", &[("other", &journal)]);
    let owner = rig.desk().active_key().unwrap().clone();
    let other = ev_live::SessionKey::new(&owner.machine, "other");
    rig.desk().stage_voice(VoiceState {
        key: Some(owner.clone()),
        attempt: 1,
        phase: VoicePhase::Listening,
        ..VoiceState::default()
    });
    rig.until_shown("End Live Voice");
    rig.desk().open_session(&other);
    rig.nudge();
    rig.until_gone("End Live Voice");
    for command in ["/voice", "/voice "] {
        let hint = voice_hint(&mut rig, command);
        for part in [
            "Move",
            "ends the current call",
            owner.machine.as_ref(),
            "microphone audio",
            "Codex",
            "final lines",
        ] {
            assert!(hint.contains(part), "{part:?} missing from {hint:?}");
        }
    }
}

#[test]
#[cfg(target_os = "macos")]
fn switching_sessions_keeps_the_call_in_its_own_composer() {
    use ev_desk::{VoicePhase, VoiceState};
    let journal = calm();
    let (mut rig, _) = Rig::with_children(&journal, "", &[("other", &journal)]);
    let owner = rig.desk().active_key().unwrap().clone();
    let other = ev_live::SessionKey::new(&owner.machine, "other");
    typed(&mut rig, "draft in the call");
    rig.desk().stage_voice(VoiceState {
        key: Some(owner.clone()),
        attempt: 1,
        phase: VoicePhase::Speaking,
        ..VoiceState::default()
    });
    rig.until_shown("End Live Voice");
    rig.desk().open_session(&other);
    rig.nudge();
    rig.until_gone("End Live Voice");
    assert!(rig.center_of("Start Live Voice").is_none());
    typed(&mut rig, "draft in the other session");
    assert_eq!(text(&mut rig), "draft in the other session");
    rig.desk().open_session(&owner);
    rig.nudge();
    rig.until_shown("End Live Voice");
    assert_eq!(text(&mut rig), "draft in the call");
}

#[test]
#[cfg(target_os = "macos")]
fn a_voice_command_consumes_only_the_accepted_attempt_and_draft() {
    use ev_desk::{VoicePhase, VoiceState};
    let mut rig = Rig::with_journal(&calm());
    let key = rig.desk().active_key().unwrap().clone();
    let stage = |rig: &mut Rig, attempt, muted| {
        rig.desk().stage_voice(VoiceState {
            key: Some(key.clone()),
            attempt,
            muted,
            phase: if muted {
                VoicePhase::Muted
            } else {
                VoicePhase::Listening
            },
            ..VoiceState::default()
        });
        rig.until_shown(if muted {
            "Microphone muted"
        } else {
            "Listening"
        });
    };
    stage(&mut rig, 1, false);
    typed(&mut rig, "/voice mute");
    rig.enter(false);
    assert_eq!(text(&mut rig), "/voice mute");
    stage(&mut rig, 1, true);
    assert_eq!(text(&mut rig), "");

    stage(&mut rig, 2, false);
    typed(&mut rig, "/voice mute");
    rig.enter(false);
    stage(&mut rig, 3, true);
    assert_eq!(
        text(&mut rig),
        "/voice mute",
        "new call with the same session"
    );
    stage(&mut rig, 3, false);
    rig.enter(false);
    rig.type_text(" later");
    stage(&mut rig, 3, true);
    assert_eq!(text(&mut rig), "/voice mute later");
}

#[test]
fn a_command_that_cannot_run_yet_says_so_and_a_click_takes_a_chip() {
    let (mut rig, bus) = Rig::with_bus(&calm());
    typed(&mut rig, "/");
    // a click on a chip takes it, whatever the highlight
    rig.click_label("/voice");
    #[cfg(target_os = "macos")]
    {
        assert!(rig.center_of("Continue").is_none());
        assert!(
            composer(&mut rig)
                .notice()
                .is_some_and(|notice| notice.contains("Connect to this session's owner first."))
        );
    }
    #[cfg(not(target_os = "macos"))]
    assert_eq!(
        composer(&mut rig).notice(),
        Some("Live Voice needs a Mac microphone and speaker")
    );
    assert_eq!(text(&mut rig), "/", "a command that sends keeps its text");
    rig.cmd('l', code::L);
    press(&mut rig, Key::Escape, code::ESCAPE);
    typed(&mut rig, "/new");
    rig.enter(false);
    assert_eq!(text(&mut rig), "", "a local command clears the box");
    assert_eq!(
        composer(&mut rig).notice(),
        Some("Starting a session in this directory is not built yet")
    );
    // Send takes the highlighted chip as Enter does
    typed(&mut rig, "/compact");
    rig.enter(false);
    assert_eq!(
        composer(&mut rig).notice(),
        Some("Compacting a conversation is not built yet")
    );
    assert_eq!(
        text(&mut rig),
        "/compact",
        "a request's command keeps its text"
    );
    // none of it reached the source
    rig.cmd('l', code::L);
    press(&mut rig, Key::Escape, code::ESCAPE);
    rig.type_text("x");
    rig.enter(false);
    settle_sent(&mut rig, &bus, 1);
    assert!(matches!(
        &bus.sent()[0],
        Command::PlanQueue {
            expected_planning: false,
            ..
        }
    ));
}

#[test]
fn a_pointer_model_pick_restores_focus_in_its_release_frame() {
    use ev_host::{Button, Event, Pointer, PointerKind};
    use std::sync::Arc;
    for release_frame in [false, true] {
        let (mut rig, bus) = Rig::with_bus(&calm());
        composer(&mut rig).models = Some(Arc::new(ev_live::Models {
            providers: vec![ev_live::Provider {
                name: "codex".into(),
                models: vec!["next".into()],
                efforts: vec!["high".into()],
                ..Default::default()
            }],
        }));
        typed(&mut rig, "/model ");
        let point = rig.center_of("codex / next").expect("model choice");
        let pointer = |kind| {
            Event::Pointer(Pointer {
                kind,
                position: (point.x, point.y),
                button: Some(Button::Left),
                clicks: 1,
                modifiers: Modifiers::NONE,
                time: ev_host::Time::default(),
            })
        };
        rig.send(pointer(PointerKind::Down));
        rig.pump();
        rig.send(pointer(PointerKind::Up));
        if release_frame {
            assert!(rig.script.frame(rig.window));
        }
        rig.send(Event::Text(
            ev_host::TextEvent::Commit("native ".into()),
            ev_host::Time::default(),
        ));
        rig.pump();
        rig.type_text("draft");
        assert_eq!(text(&mut rig), "native draft");
        assert_eq!(bus.sent(), []);
    }
}

#[test]
fn a_refreshed_model_catalog_keeps_the_highlighted_model() {
    use std::sync::Arc;

    let (mut rig, _bus) = Rig::with_bus(&calm());
    let catalog = |names: &[&str]| {
        Some(Arc::new(ev_live::Models {
            providers: vec![ev_live::Provider {
                name: "codex".into(),
                models: names.iter().map(|&name| name.to_owned()).collect(),
                ..Default::default()
            }],
        }))
    };
    composer(&mut rig).models = catalog(&["model-b", "model-c"]);
    typed(&mut rig, "/model ");
    press(&mut rig, Key::Down, code::ARROW_DOWN);
    assert_eq!(composer(&mut rig).slash_at(), 1);

    composer(&mut rig).models = catalog(&["model-a", "model-b", "model-c"]);
    rig.nudge();
    assert!(rig.center_of("codex / model-a").is_some());
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    assert_eq!(composer(&mut rig).staged.model, "model-c");
}

#[test]
fn a_multiline_model_draft_is_a_message() {
    use std::sync::Arc;
    let (mut rig, bus) = Rig::with_bus(&calm());
    composer(&mut rig).models = Some(Arc::new(ev_live::Models {
        providers: vec![ev_live::Provider {
            name: "codex".into(),
            models: vec!["next".into()],
            efforts: vec!["high".into()],
            ..Default::default()
        }],
    }));
    typed(&mut rig, "/model next");
    rig.enter(true);
    rig.type_text("explain this syntax");
    assert!(composer(&mut rig).slash_items().is_none());
    rig.enter(false);
    settle_sent(&mut rig, &bus, 1);
    assert!(
        matches!(&bus.sent()[0], Command::PlanQueue { expected_planning: false, text, .. }
        if text == "/model next\nexplain this syntax")
    );
}

#[test]
fn duplicate_model_names_keep_the_actual_provider_when_switching() {
    use std::sync::Arc;
    let mut lines: Vec<serde_json::Value> = calm()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    lines[0]["session"]["settings"]["provider"] = "claude".into();
    lines[0]["session"]["settings"]["model"] = "shared".into();
    let journal = lines
        .iter()
        .map(serde_json::Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let (mut rig, bus) = Rig::with_bus(&journal);
    composer(&mut rig).models = Some(Arc::new(ev_live::Models {
        providers: ["codex", "claude"]
            .map(|name| ev_live::Provider {
                name: name.into(),
                models: vec!["shared".into()],
                efforts: vec!["high".into()],
                ..Default::default()
            })
            .to_vec(),
    }));
    typed(&mut rig, "/model ");
    let items = composer(&mut rig).slash_items().unwrap();
    assert!(
        items
            .iter()
            .any(|item| item.label == "claude / shared" && item.current)
    );
    assert!(
        items
            .iter()
            .any(|item| item.label == "codex / shared" && !item.current)
    );
    rig.click_label("codex / shared");
    rig.type_text("use the other provider");
    rig.enter(false);
    settle_sent(&mut rig, &bus, 2);
    assert!(
        matches!(&bus.sent()[0], Command::Configure { provider, model, .. } if provider == "codex" && model == "shared")
    );
    assert!(
        matches!(&bus.sent()[1], Command::PlanQueue { expected_planning: false, text, .. } if text == "use the other provider")
    );
}

#[test]
fn changing_codex_model_keeps_a_supported_effort() {
    use std::sync::Arc;

    let mut lines: Vec<serde_json::Value> = calm()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    lines[0]["session"]["settings"]
        .as_object_mut()
        .unwrap()
        .extend([
            ("provider".into(), "codex".into()),
            ("model".into(), "gpt-6.2-astra".into()),
            ("effort".into(), "max".into()),
        ]);
    let journal = lines
        .iter()
        .map(serde_json::Value::to_string)
        .collect::<Vec<_>>()
        .join("\n");
    let (mut rig, bus) = Rig::with_bus(&journal);
    let models = serde_json::from_str(
        r#"{"providers":[{
            "name":"codex","models":["gpt-6.2-astra","gpt-6.2-sol"],
            "efforts":["minimal","low","medium","high"],
            "model_efforts":{"gpt-6.2-sol":["low","medium","high","xhigh","max"]}
        }]}"#,
    )
    .unwrap();
    composer(&mut rig).models = Some(Arc::new(models));
    typed(&mut rig, "/model gpt-6.2-sol");
    press(&mut rig, Key::Tab, code::TAB);
    assert_eq!(composer(&mut rig).staged.model, "gpt-6.2-sol");
    assert_eq!(composer(&mut rig).staged.effort, "");

    rig.type_text("/effort ");
    let items = composer(&mut rig).slash_items().unwrap();
    assert!(items.iter().any(|item| item.label == "xhigh"));
    assert!(items.iter().any(|item| item.label == "max" && item.current));
    press(&mut rig, Key::Escape, code::ESCAPE);
    rig.type_text("review this");
    rig.enter(false);
    settle_sent(&mut rig, &bus, 2);
    assert!(
        matches!(&bus.sent()[0], Command::Configure { model, effort, .. }
        if model == "gpt-6.2-sol" && effort.is_empty())
    );
}

#[test]
fn model_and_effort_picks_preserve_text_queued_in_the_same_frame() {
    use ev_host::{Event, KeyEvent, KeyState, TextEvent, Time};
    use std::sync::Arc;
    for (command, prefix, modifiers) in [
        ("/model next", "", Modifiers::NONE),
        ("/effort high", "", Modifiers::NONE),
        ("/model next", "", Modifiers::META),
        ("/effort high", "", Modifiers::META),
        ("/effort h", "igh", Modifiers::NONE),
    ] {
        let (mut rig, bus) = Rig::with_bus(&calm());
        composer(&mut rig).models = Some(Arc::new(ev_live::Models {
            providers: vec![ev_live::Provider {
                name: "codex".into(),
                models: vec!["next".into()],
                efforts: vec!["high".into()],
                ..Default::default()
            }],
        }));
        typed(&mut rig, command);
        if !prefix.is_empty() {
            rig.send(Event::Text(
                TextEvent::Commit(prefix.into()),
                Time::default(),
            ));
        }
        if modifiers.meta() {
            rig.send(Event::Key(
                KeyEvent::new(KeyState::Down, Key::Meta)
                    .with_modifiers(Modifiers::META)
                    .with_code(55),
            ));
        }
        rig.send(Event::Key(
            KeyEvent::new(KeyState::Down, Key::Enter)
                .with_modifiers(modifiers)
                .with_code(code::RETURN),
        ));
        if modifiers.meta() {
            rig.send(Event::Key(
                KeyEvent::new(KeyState::Up, Key::Meta).with_code(55),
            ));
        }
        rig.send(Event::Text(
            TextEvent::Commit("first line".into()),
            Time::default(),
        ));
        if !prefix.is_empty() {
            for (key, code) in [(Key::Enter, code::RETURN), (Key::Tab, code::TAB)] {
                rig.send(Event::Key(
                    KeyEvent::new(KeyState::Down, key).with_code(code),
                ));
            }
        }
        rig.pump();
        assert_eq!(text(&mut rig), "first line", "{command}");
        let (_, model, effort) = composer(&mut rig).picked();
        if command.starts_with("/model") {
            assert_eq!(model, "next");
        } else {
            assert_eq!(effort, "high");
        }
        rig.enter(true);
        rig.type_text("second line");
        assert_eq!(text(&mut rig), "first line\nsecond line");
        assert!(
            bus.sent().is_empty(),
            "a pick does not send the following draft"
        );
    }
}

#[test]
fn long_remote_model_hints_scroll_to_the_last_name_without_moving_the_input() {
    use ev_host::{Event, Scroll, ScrollUnit};
    use std::sync::Arc;

    let mut rig = Rig::with_journal(&calm());
    rig.resize(640.0, 400.0);
    let before = rig.composer_rect();
    let names: Vec<String> = (1..=6)
        .map(|n| {
            format!(
                "Regional model {n} {}edition {n}",
                "long deployment name ".repeat(12)
            )
        })
        .collect();
    composer(&mut rig).models = Some(Arc::new(ev_live::Models {
        providers: vec![ev_live::Provider {
            name: "codex".into(),
            models: names.clone(),
            efforts: Vec::new(),
            ..Default::default()
        }],
    }));
    // A complete command without a trailing space lists the available names
    // in the highlighted command's description.
    typed(&mut rig, "/model");
    let detail = format!(
        "Switch the model from the next message: {}",
        names
            .iter()
            .map(|name| format!("codex / {name}"))
            .collect::<Vec<_>>()
            .join(", ")
    );
    rig.until_shown(&detail);
    let bounds = |rig: &Rig| {
        let node = rig
            .script
            .handler()
            .geometry()
            .iter()
            .find(|node| node.label() == detail)
            .expect("complete command description");
        let text = node.rect();
        (text, text.intersect(node.clip()))
    };
    assert_eq!(rig.composer_rect(), before, "long description opened");
    let (text, visible) = bounds(&rig);
    assert!(
        visible.h > 0.0 && visible.h < text.h,
        "the hint has a viewport"
    );
    assert!(visible.y + visible.h <= before.y);
    assert!((visible.y - text.y).abs() <= 1.0, "first line is visible");
    let center = (visible.x + visible.w * 0.5, visible.y + visible.h * 0.5);
    rig.send(Event::Scroll(
        Scroll::new((0.0, -text.h), ScrollUnit::Pixels).with_position(center),
    ));
    rig.pump();
    let (text, visible) = bounds(&rig);
    assert!(
        visible.h > 0.0 && (text.y + text.h - visible.y - visible.h).abs() <= 1.0,
        "last line is visible after scrolling: {text:?}, {visible:?}"
    );
    assert_eq!(rig.composer_rect(), before, "reading the last model");
    press(&mut rig, Key::Escape, code::ESCAPE);
    rig.until_gone(&detail);
    assert_eq!(rig.composer_rect(), before, "after dismissing the picker");
}

#[test]
#[cfg(target_os = "macos")]
fn ending_voice_at_the_trailing_edge_keeps_the_draft_and_its_keyboard() {
    use ev_desk::{VoicePhase, VoiceState};
    let mut rig = Rig::with_journal(&calm());
    typed(&mut rig, "draft");
    let before = rig.composer_rect();
    assert!(rig.rect_of("Start Live Voice").is_none());
    let key = rig.desk().active_key().unwrap().clone();
    rig.desk().stage_voice(VoiceState {
        key: Some(key),
        attempt: 1,
        phase: VoicePhase::Listening,
        ..VoiceState::default()
    });
    rig.until_shown("End Live Voice");
    let (x, y, w, h) = rig.rect_of("End Live Voice").expect("voice button");
    let field = rig.composer_rect();
    assert_eq!(field, before);
    let inside =
        x >= field.x && x + w <= field.x + field.w && y >= field.y && y + h <= field.y + field.h;
    assert!(
        inside,
        "the button {:?} is in the box {field:?}",
        (x, y, w, h)
    );
    assert!(
        x > field.x + field.w / 2.0,
        "on the box's trailing side: {:?} in {field:?}",
        (x, y, w, h)
    );
    rig.click_label("End Live Voice");
    rig.desk().stage_voice(VoiceState::default());
    rig.until_gone("End Live Voice");
    rig.type_text(" retained");
    assert_eq!(text(&mut rig), "draft retained");
    assert_eq!(rig.composer_rect(), before);
}
