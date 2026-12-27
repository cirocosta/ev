//! The composer, headless: typing and Enter through the scripted host,
//! the commands it sends (recorded by a fixture source), its errors and
//! retries, Stop, approvals, questions, control, and drafts.

use crate::common;

use common::{Bus, Rig};
use ev_desk::chrome::composer::{Composer, Discard};
use ev_desk::persist::Persist;
use ev_desk::record::Records;
use ev_desk::showcase;
use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, TextEvent, Time, code};
use ev_live::{Command, SessionKey};
use ev_protocol::Reply;

const FIXTURES: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");

/// The first `n` lines of a fixture journal.
fn head(name: &str, n: usize) -> String {
    let text = std::fs::read_to_string(format!("{FIXTURES}/{name}.jsonl")).expect("fixture");
    text.lines().take(n).collect::<Vec<_>>().join("\n")
}

fn calm_session() -> String {
    // a finished turn: nothing runs, nothing waits
    head("idle", 10)
}

/// An idle fixture with a verified live session owner.
fn live_idle(n: usize) -> String {
    common::with_incarnation(&head("idle", n))
}

fn type_and_send(rig: &mut Rig, text: &str) {
    rig.cmd('l', code::L);
    rig.type_text(text);
    rig.enter(false);
}

/// Waits until the window shows "Sending..." for a send that is held: it
/// adds a line to the composer, so the buttons move, and a click must not
/// aim at where the Stop button was a frame ago.
fn await_sending_label(rig: &mut Rig) {
    let started = std::time::Instant::now();
    while rig.center_of("Sending\u{2026}").is_none() {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "the window never showed that the send waits"
        );
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
}

fn settle_sent(rig: &mut Rig, bus: &Bus, count: usize) {
    rig.settle(
        &format!("{count} commands arrived, have {:?}", bus.sent()),
        |_| bus.sent().len() >= count,
    );
}

#[cfg(all(target_os = "linux", feature = "linux-preview"))]
#[test]
fn linux_sdl_control_edits_in_the_composer() {
    use ev_draw::linux_egl::SdlEvent;

    const CTRL: u16 = 0x0040; // SDL KMOD_LCTRL
    const SHIFT: u16 = 0x0001;
    fn press(rig: &mut Rig, symbol: i32, scancode: i32, modifiers: u16) {
        for down in [true, false] {
            let event = SdlEvent::Key {
                down,
                scancode,
                symbol,
                repeat: false,
                modifiers,
            };
            if let Some(key) =
                ev_desk::linux_desk::key_input(rig.script.handler(), &event, Time::default())
            {
                rig.send(Event::Key(key));
                rig.pump();
            }
        }
    }

    let mut rig = Rig::with_journal(&calm_session());
    rig.cmd('l', code::L);
    rig.type_text("undo control");
    // Start a separate undo group without sleeping.
    rig.script.advance(std::time::Duration::from_secs(1));
    rig.type_text(" EXTRA");
    assert_eq!(rig.composer_text(), "undo control EXTRA");

    // Neither form of AltGr starts a shortcut while entering text.
    for modifiers in [CTRL | 0x0100, CTRL | 0x4000] {
        press(&mut rig, i32::from(b'z'), 29, modifiers);
        assert_eq!(rig.composer_text(), "undo control EXTRA");
    }
    press(&mut rig, i32::from(b'z'), 29, CTRL);
    assert_eq!(rig.composer_text(), "undo control");
    press(&mut rig, i32::from(b'z'), 29, CTRL | SHIFT);
    assert_eq!(rig.composer_text(), "undo control EXTRA");

    press(&mut rig, 0x4000_0050, 80, CTRL | SHIFT); // SDL left arrow
    press(&mut rig, i32::from(b'x'), 27, CTRL);
    assert_eq!(rig.composer_text(), "undo control ");
    assert_eq!(rig.script.host().clipboard.as_deref(), Some("EXTRA"));
    press(&mut rig, i32::from(b'a'), 4, CTRL);
    press(&mut rig, i32::from(b'x'), 27, CTRL);
    assert_eq!(rig.composer_text(), "");
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some("undo control ")
    );
}

#[test]
fn shell_enter_sends_only_the_literal_script_and_keeps_the_staged_effort() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    pick_effort(&mut rig, "high");
    let script = "  printf '%s\\n' 'hello'\n\t# comment\n ";
    rig.cmd('l', code::L);
    rig.type_text(&format!("!{script}"));
    assert!(rig.center_of("Shell mode").is_some());
    rig.enter(false);
    settle_sent(&mut rig, &bus, 1);
    let sent = bus.sent();
    assert!(
        matches!(&sent[..], [Command::Shell { command, id }]
        if command == script && !id.is_empty()),
        "{sent:?}"
    );
    rig.settle("the shell draft cleared", |desk| {
        desk.feed().is_some_and(|f| f.composer.field.is_empty())
    });
    assert_eq!(staged(&mut rig).effort, "high");

    type_and_send(&mut rig, "use effort");
    settle_sent(&mut rig, &bus, 3);
    let sent = bus.sent();
    assert!(
        matches!(&sent[..], [
        Command::Shell { .. },
        Command::Configure { effort, .. },
        Command::PlanQueue { text, .. },
    ] if effort == "high" && text == "use effort"),
        "{sent:?}"
    );
}

#[test]
fn shell_mode_requires_a_literal_leading_bang_and_a_nonempty_script() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    rig.cmd('l', code::L);
    rig.type_text("!");
    rig.enter(false);
    assert_eq!(rig.composer_text(), "!");
    assert_eq!(
        rig.desk().feed().expect("feed").composer.notice(),
        Some("Type a command after !.")
    );

    rig.cmd('a', code::A);
    rig.type_text(" !printf 'not a command'");
    assert!(rig.center_of("Shell mode").is_none());
    rig.enter(false);
    settle_sent(&mut rig, &bus, 1);
    let sent = bus.sent();
    assert!(
        matches!(&sent[..], [Command::PlanQueue { text, .. }]
        if text == " !printf 'not a command'"),
        "{sent:?}"
    );
}

#[test]
fn shell_draft_is_not_queued_and_failed_acceptance_can_retry_the_same_input() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    let draft = "! printf 'keep me' ";
    rig.cmd('l', code::L);
    rig.type_text(draft);
    rig.key(Key::Enter, Modifiers::META, code::RETURN);
    assert_eq!(rig.composer_text(), draft);
    assert_eq!(
        rig.desk().feed().expect("feed").composer.notice(),
        Some("Shell commands are not queued. Press Enter to run.")
    );

    bus.refuse("test refusal");
    rig.enter(false);
    settle_sent(&mut rig, &bus, 1);
    rig.settle("the shell refusal shows", |desk| {
        desk.feed().is_some_and(|f| {
            f.composer
                .error()
                .is_some_and(|e| e.contains("test refusal"))
        })
    });
    assert_eq!(rig.composer_text(), draft);
    let sent = bus.sent();
    let [Command::Shell { command, id }] = sent.as_slice() else {
        panic!("one shell request: {sent:?}");
    };
    assert_eq!(command, " printf 'keep me' ");
    assert_eq!(
        rig.desk().feed().expect("feed").composer.retry_id(),
        Some(id.as_str())
    );
    rig.enter(false);
    settle_sent(&mut rig, &bus, 2);
    assert_eq!(bus.sent(), [sent[0].clone(), sent[0].clone()]);
    rig.settle("the shell retry cleared the draft", |desk| {
        desk.feed().is_some_and(|f| f.composer.field.is_empty())
    });
}

#[test]
fn shell_enter_is_blocked_in_a_running_turn_and_in_plan_mode() {
    let draft = "!printf 'keep me'";
    for (journal, why) in [
        (
            head("idle", 4),
            "Wait for this session to be idle before running a shell command.",
        ),
        (
            common::plan::planning(None),
            "Turn off Plan mode before running a shell command.",
        ),
    ] {
        let (mut rig, bus) = Rig::with_bus(&journal);
        type_and_send(&mut rig, draft);
        assert_eq!(rig.composer_text(), draft);
        assert_eq!(
            rig.desk().feed().expect("feed").composer.notice(),
            Some(why)
        );
        assert_eq!(bus.sent(), []);
    }
}

fn shell_return(repeat: bool) -> Event {
    let key = KeyEvent::new(KeyState::Down, Key::Enter).with_code(code::RETURN);
    Event::Key(if repeat { key.with_repeat() } else { key })
}

#[test]
fn shell_activation_uses_the_draft_at_fresh_return_not_a_later_edit_in_the_same_frame() {
    let script = "!printf 'new'";
    for (before, edit, return_first) in [
        ("", TextEvent::Commit(script.into()), true),
        (
            "a note",
            TextEvent::CommitReplacing {
                text: script.into(),
                range: (0, 6),
            },
            true,
        ),
        (
            "!printf 'old'",
            TextEvent::CommitReplacing {
                text: script.into(),
                range: (0, 13),
            },
            true,
        ),
        ("", TextEvent::Commit(script.into()), false),
    ] {
        let (mut rig, bus) = Rig::with_bus(&calm_session());
        rig.cmd('l', code::L);
        if !before.is_empty() {
            rig.type_text(before);
        }
        let edit = Event::Text(edit, Time::default());
        let enter = shell_return(false);
        let events = if return_first {
            [enter, edit]
        } else {
            [edit, enter]
        };
        for event in events {
            rig.send(event);
        }
        rig.pump();
        if return_first {
            assert_eq!(rig.composer_text(), script);
            assert!(!rig.desk().feed().expect("feed").composer.sending());
            assert_eq!(bus.sent(), []);
            rig.enter(false);
        }
        settle_sent(&mut rig, &bus, 1);
        let sent = bus.sent();
        assert!(
            matches!(&sent[..], [Command::Shell { command, .. }] if command == "printf 'new'"),
            "{sent:?}"
        );
        rig.settle("the explicitly activated script was accepted", |desk| {
            desk.feed().is_some_and(|f| f.composer.field.is_empty())
        });
    }
}

#[test]
fn shell_takeover_rejects_a_held_return_and_escape_cancels_confirmation() {
    let (mut rig, bus) = Rig::with_control(&calm_session(), "terminal-1");
    rig.settle("the control frame", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.other_controller().is_some())
    });
    type_and_send(&mut rig, "!printf 'mine'");
    assert!(rig.desk().feed().expect("feed").composer.confirming());

    rig.send(shell_return(true));
    rig.send(shell_return(true));
    rig.pump();
    let feed = rig.desk().feed().expect("feed");
    assert!(feed.composer.confirming());
    assert!(!feed.composer.sending());
    assert_eq!(feed.composer.field.text(), "!printf 'mine'");
    assert_eq!(bus.sent(), []);

    rig.send(Event::Key(
        KeyEvent::new(KeyState::Up, Key::Enter).with_code(code::RETURN),
    ));
    rig.pump();
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert!(!rig.desk().feed().expect("feed").composer.confirming());
    assert_eq!(rig.composer_text(), "!printf 'mine'");
    assert_eq!(bus.sent(), []);

    rig.cmd('l', code::L);
    rig.enter(false);
    assert!(rig.desk().feed().expect("feed").composer.confirming());
    assert_eq!(bus.sent(), []);
    rig.enter(false);
    settle_sent(&mut rig, &bus, 2);
    let sent = bus.sent();
    assert!(
        matches!(&sent[..], [Command::Claim, Command::Shell { command, .. }]
            if command == "printf 'mine'"),
        "{sent:?}"
    );
}

#[test]
fn a_late_shell_control_refusal_cannot_confirm_a_new_draft() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    bus.hold(true);
    bus.refuse_control("terminal-1");
    type_and_send(&mut rig, "!printf 'old'");
    bus.await_entered(1);
    rig.cmd('a', code::A);
    rig.type_text("!printf 'new'");
    bus.hold(false);
    rig.settle("the old command's control refusal shows", |desk| {
        desk.feed().is_some_and(|f| f.composer.error().is_some())
    });
    assert!(!rig.desk().feed().expect("feed").composer.confirming());
    assert_eq!(rig.composer_text(), "!printf 'new'");

    rig.enter(false);
    assert!(rig.desk().feed().expect("feed").composer.confirming());
    assert_eq!(bus.sent().len(), 1);
    rig.enter(false);
    settle_sent(&mut rig, &bus, 3);
    let sent = bus.sent();
    assert!(
        matches!(&sent[..], [
            Command::Shell { id: first, command: old },
            Command::Claim,
            Command::Shell { id: second, command: new },
        ] if first != second && old == "printf 'old'" && new == "printf 'new'"),
        "{sent:?}"
    );
}

#[test]
fn shell_acceptance_never_strips_a_newer_draft_that_starts_with_the_old_script() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    bus.hold(true);
    let first = "!printf 'old'";
    let next = "!printf 'old' && printf 'new'";
    type_and_send(&mut rig, first);
    bus.await_entered(1);
    assert!(rig.desk().feed().expect("feed").composer.sending());
    rig.cmd('a', code::A);
    rig.type_text(next);
    assert_eq!(rig.composer_text(), next);

    bus.hold(false);
    rig.settle("the older shell request completed", |desk| {
        desk.feed().is_some_and(|f| !f.composer.sending())
    });
    assert_eq!(rig.composer_text(), next);
    let sent = bus.sent();
    assert!(
        matches!(&sent[..], [Command::Shell { command, .. }] if command == "printf 'old'"),
        "{sent:?}"
    );
}

#[test]
fn enter_sends_the_message_with_a_fresh_input_id_and_the_field_clears_when_it_is_accepted() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    type_and_send(&mut rig, "hello there");
    settle_sent(&mut rig, &bus, 1);
    let Command::PlanQueue { text, id, .. } = bus.sent().remove(0) else {
        panic!("a submit");
    };
    assert_eq!(text, "hello there");
    assert_ne!(id, "");
    rig.settle("the field cleared", |desk| {
        desk.feed().is_some_and(|f| f.composer.field.is_empty())
    });
    // the next message has its own id
    type_and_send(&mut rig, "again");
    settle_sent(&mut rig, &bus, 2);
    let Command::PlanQueue { id: second, .. } = bus.sent().remove(1) else {
        panic!("a submit");
    };
    assert_ne!(id, second);
}

#[test]
fn shift_enter_inserts_a_newline_and_sends_nothing() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    rig.cmd('l', code::L);
    rig.type_text("one");
    rig.enter(true);
    rig.type_text("two");
    assert_eq!(rig.composer_text(), "one\ntwo");
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(bus.sent(), []);
}

#[test]
fn an_uncertain_send_keeps_its_identity_for_an_unchanged_retry() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    bus.fail(ev_live::RequestError::Uncertain("response lost".into()));
    type_and_send(&mut rig, "important");
    settle_sent(&mut rig, &bus, 1);
    rig.settle("the uncertain result shows", |desk| {
        desk.feed().is_some_and(|f| f.composer.error().is_some())
    });
    let feed = rig.desk().feed().expect("feed");
    assert!(feed.composer.error().unwrap().contains("unknown"));
    assert_eq!(feed.composer.field.text(), "important");
    let Command::PlanQueue { id: first, .. } = bus.sent().remove(0) else {
        panic!("a submit");
    };
    assert_eq!(feed.composer.retry_id(), Some(first.as_str()));
    rig.enter(false);
    settle_sent(&mut rig, &bus, 2);
    let Command::PlanQueue { id: second, .. } = bus.sent().remove(1) else {
        panic!("a submit");
    };
    assert_eq!(second, first);
}

#[test]
fn a_failed_send_keeps_the_draft_says_why_and_the_retry_reuses_the_input_id() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    bus.refuse("the server is down");
    type_and_send(&mut rig, "important");
    settle_sent(&mut rig, &bus, 1);
    rig.settle("the error shows", |desk| {
        desk.feed().is_some_and(|f| f.composer.error().is_some())
    });
    let feed = rig.desk().feed().expect("feed");
    assert_eq!(
        feed.composer.error(),
        Some("Could not send: the server is down. Your message is back in the box.")
    );
    assert_eq!(feed.composer.field.text(), "important", "the draft is kept");
    let Command::PlanQueue { id: first, .. } = bus.sent().remove(0) else {
        panic!("a submit");
    };
    assert_eq!(feed.composer.retry_id(), Some(first.as_str()));
    // the same text again: the same id, and now it is accepted
    rig.enter(false);
    settle_sent(&mut rig, &bus, 2);
    let Command::PlanQueue {
        id: second, text, ..
    } = bus.sent().remove(1)
    else {
        panic!("a submit");
    };
    assert_eq!((second, text.as_str()), (first, "important"));
    rig.settle("accepted", |desk| {
        desk.feed().is_some_and(|f| f.composer.field.is_empty())
    });
    assert_eq!(rig.desk().feed().expect("feed").composer.error(), None);
    // edited text is a different message: a new id
    bus.refuse("nope");
    type_and_send(&mut rig, "x");
    settle_sent(&mut rig, &bus, 3);
    rig.settle("failed again", |desk| {
        desk.feed().is_some_and(|f| f.composer.retry_id().is_some())
    });
    rig.type_text("y");
    rig.enter(false);
    settle_sent(&mut rig, &bus, 4);
    let sent = bus.sent();
    let (Command::PlanQueue { id: a, .. }, Command::PlanQueue { id: b, .. }) = (&sent[2], &sent[3])
    else {
        panic!("submits");
    };
    assert_ne!(a, b, "changed text gets a new input id");
}

#[test]
fn the_work_rail_has_room_below_the_feed() {
    let (mut rig, _) = Rig::with_bus(&head("idle", 4));
    for width in [800.0, 420.0] {
        rig.resize(width, 700.0);
        rig.nudge();
        let (_, y, _, _) = rig.rect_of("Working").expect("the live work rail");
        let feed = rig.desk().feed().unwrap().view().presented_clip();
        let gap = y - (feed.y + feed.h);
        assert!(
            gap >= ev_desk::theme::space::S12,
            "the status starts only {gap} points below the feed at width {width}"
        );
    }
}

#[test]
fn thinking_and_queued_share_the_composer_row_metrics() {
    let running = head("idle", 4);
    let queued = r#"{"seq":5,"time":"2026-10-18T10:00:01Z","type":"input","input":{"id":"i2","text":"later","mode":"queue"}}"#;
    let (mut rig, bus) = Rig::with_bus(&format!("{running}\n{queued}"));
    bus.append(r#"{"seq":0,"time":"2026-10-18T10:00:02Z","type":"status","status":{"activity":"thinking"}}"#);
    rig.until_shown("Thinking");
    rig.until_shown("Queued");
    for width in [800.0, 420.0] {
        rig.resize(width, 700.0);
        let (work_x, work_y, _, work_h) = rig.rect_of("Thinking").unwrap();
        let (queue_x, queue_y, _, queue_h) = rig.rect_of("Queued").unwrap();
        assert_eq!(work_x, queue_x, "text inset at {width}");
        assert_eq!(work_h, queue_h, "caption height at {width}");
        assert_eq!(
            queue_y - work_y,
            ev_desk::theme::height::SMALL,
            "row pitch at {width}"
        );
    }
}

#[test]
fn the_work_rail_capitalizes_waiting_without_changing_the_model() {
    let (mut rig, bus) = Rig::with_bus(&head("idle", 4));
    bus.append(r#"{"seq":0,"time":"2026-10-18T10:00:02Z","type":"status","status":{"activity":"waiting for gpt-6.2-sol"}}"#);
    rig.settle("the waiting status", |desk| {
        desk.feed()
            .is_some_and(|feed| &*feed.snapshot().activity == "waiting for gpt-6.2-sol")
    });
    assert!(rig.rect_of("Waiting for gpt-6.2-sol").is_some());
    assert!(rig.rect_of("waiting for gpt-6.2-sol").is_none());
}

#[test]
fn the_work_rail_times_the_turn_across_activity_changes() {
    use std::sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    };
    use std::time::Duration;

    let start = chrono::DateTime::parse_from_rfc3339("2026-10-18T10:00:00Z")
        .unwrap()
        .timestamp_millis();
    let now = Arc::new(AtomicI64::new(start + 133_000));
    let clock = Arc::clone(&now);
    let (mut rig, bus) = Rig::with_bus_clock(
        &head("idle", 4),
        Arc::new(move || clock.load(Ordering::Relaxed)),
    );
    rig.send(Event::Focus(false));
    rig.nudge();
    // attaching late shows the age of turn.start, not the age of the window.
    assert!(rig.rect_of("2m 13s").is_some());
    bus.append(r#"{"seq":0,"time":"2026-10-18T10:02:13Z","type":"status","status":{"activity":"thinking"}}"#);
    rig.until_shown("Thinking");
    assert!(rig.rect_of("2m 13s").is_some());

    // a timer wake, not a pulse, redraws an unfocused window.
    now.store(start + 134_000, Ordering::Relaxed);
    rig.script.advance(Duration::from_secs(1));
    rig.pump();
    assert!(rig.rect_of("2m 14s").is_some());
    bus.append(r#"{"seq":0,"time":"2026-10-18T10:02:14Z","type":"status","status":{"activity":"compacting"}}"#);
    rig.until_shown("Compacting");
    assert!(rig.rect_of("2m 14s").is_some());
    let waiting =
        "Waiting for a very long Model-Identifier that still has to fit beside the elapsed time";
    bus.append(r#"{"seq":0,"time":"2026-10-18T10:02:14Z","type":"status","status":{"activity":"waiting for a very long Model-Identifier that still has to fit beside the elapsed time"}}"#);
    rig.until_shown(waiting);
    rig.resize(420.0, 700.0);
    let (x, y, w, h) = rig.rect_of(waiting).unwrap();
    let (elapsed_x, elapsed_y, elapsed_w, elapsed_h) = rig.rect_of("2m 14s").unwrap();
    assert!(elapsed_x >= x + w && elapsed_x + elapsed_w <= 420.0);
    assert_eq!((elapsed_y, elapsed_h), (y, h), "the time shares the row");

    bus.append(r#"{"seq":5,"time":"2026-10-18T10:02:14Z","type":"turn.end","turn_end":{"id":"t1","status":"done"}}"#);
    rig.until_gone("2m 14s");
    bus.append(
        r#"{"seq":6,"time":"2026-10-18T10:02:14Z","type":"turn.start","turn_start":{"id":"t2"}}"#,
    );
    rig.until_shown("0s");
}

#[test]
fn the_work_rail_ticks_without_running_the_display_clock() {
    use std::sync::{
        Arc,
        atomic::{AtomicI64, Ordering},
    };
    use std::time::Duration;

    // start one millisecond before the elapsed label rounds to one second.
    let start = chrono::DateTime::parse_from_rfc3339("2026-10-18T10:00:00Z")
        .unwrap()
        .timestamp_millis();
    let now = Arc::new(AtomicI64::new(start + 499));
    let clock = Arc::clone(&now);
    let (mut rig, _) = Rig::with_bus_clock(
        &head("idle", 4),
        Arc::new(move || clock.load(Ordering::Relaxed)),
    );
    rig.send(Event::Focus(true));
    let drawn = rig.nudge();
    assert!(rig.center_of("Working").is_some());
    assert!(
        !rig.script.window(rig.window).unwrap().frame_requested(),
        "the work rail still wants an immediate frame after drawing {drawn} frames"
    );

    let before = rig.frames();
    for _ in 0..200 {
        now.fetch_add(10, Ordering::Relaxed);
        rig.script.advance(Duration::from_millis(10));
        rig.pump();
    }
    #[cfg(target_os = "macos")]
    let reduce_motion =
        objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
    #[cfg(not(target_os = "macos"))]
    let reduce_motion = false;
    if !reduce_motion {
        // 33 ms deadlines plus occasional unrelated redraws, not 200 frames.
        let drawn = rig.frames() - before;
        assert!(
            (1..=60).contains(&drawn),
            "drew {drawn} frames in two seconds"
        );
    }
}

#[test]
fn the_work_rail_yields_to_an_approval_then_leaves_at_turn_end() {
    let running = head("idle", 4);
    let (mut rig, bus) = Rig::with_bus(&running);
    rig.resize(420.0, 700.0);
    rig.nudge();
    let (x, y, w, _) = rig.rect_of("Working").expect("the live work rail");
    assert!(x >= 0.0 && x + w <= 420.0);
    let (_, composer_y, _, _) = rig
        .rect_of("Steer the running turn, or / for commands")
        .expect("the composer");
    assert!(y < composer_y);

    let finished = calm_session();
    let approval = finished
        .lines()
        .skip(4)
        .take(2)
        .collect::<Vec<_>>()
        .join("\n");
    bus.append(&approval);
    rig.settle("approval", |desk| {
        desk.feed().is_some_and(|f| f.facts().approval.is_some())
    });
    rig.nudge();
    assert!(rig.center_of("Waiting for approval").is_some());
    assert!(rig.center_of("Working").is_none());

    let end = finished.lines().skip(6).collect::<Vec<_>>().join("\n");
    bus.append(&end);
    rig.settle("turn ended", |desk| {
        desk.feed().is_some_and(|f| !f.facts().running)
    });
    rig.nudge();
    assert!(rig.center_of("Waiting for approval").is_none());
    assert!(rig.center_of("Working").is_none());
}

#[test]
fn enter_steers_cmd_enter_queues_and_escape_stops_a_running_turn() {
    let (mut rig, bus) = Rig::with_bus(&head("idle", 4));
    assert!(rig.desk().feed().expect("feed").snapshot().running);
    assert!(rig.center_of("Stop").is_none());
    type_and_send(&mut rig, "change course");
    settle_sent(&mut rig, &bus, 1);
    rig.settle("the first was accepted", |desk| {
        desk.feed().is_some_and(|f| f.composer.field.is_empty())
    });
    rig.type_text("later");
    rig.key(Key::Enter, Modifiers::META, code::RETURN);
    settle_sent(&mut rig, &bus, 2);
    rig.settle("accepted", |desk| {
        desk.feed().is_some_and(|f| f.composer.field.is_empty())
    });
    rig.cmd('l', code::L);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    settle_sent(&mut rig, &bus, 3);
    let sent = bus.sent();
    assert!(
        matches!(&sent[0], Command::Steer { text, turn, .. }
            if text == "change course" && turn == "t1"),
        "Enter during a turn steers it: {:?}",
        sent[0]
    );
    assert!(
        matches!(&sent[1], Command::PlanQueue { text, lineage, expected_planning: false, .. }
            if text == "later" && lineage == "fixture"),
        "Cmd-Enter queues for the next turn: {:?}",
        sent[1]
    );
    assert_eq!(
        sent[2],
        Command::Interrupt {
            turn: "t1".into(),
            take_control: false
        }
    );
}

#[test]
fn enter_keeps_the_draft_if_the_observed_turn_ends_before_admission() {
    let (mut rig, bus) = Rig::with_bus(&head("idle", 4));
    bus.hold(true);
    bus.refuse("the turn to steer has ended");
    type_and_send(&mut rig, "change course");
    bus.await_entered(1);
    bus.replace_running_turn(&mut rig);
    bus.hold(false);
    settle_sent(&mut rig, &bus, 1);
    rig.settle("steer refusal", |desk| {
        desk.feed().is_some_and(|f| f.composer.error().is_some())
    });
    assert!(
        matches!(&bus.sent()[0], Command::Steer { text, turn, .. } if text == "change course" && turn == "t1")
    );
    assert_eq!(rig.composer_text(), "change course");
    assert_eq!(bus.sent().len(), 1);
}

#[test]
fn enter_keeps_the_draft_if_the_running_turn_has_no_id() {
    let journal =
        head("idle", 3).replace(r#""turn_start":{"id":"t1"}"#, r#""turn_start":{"id":""}"#);
    let now = chrono::DateTime::parse_from_rfc3339("2026-10-18T10:00:12Z")
        .unwrap()
        .timestamp_millis();
    let (mut rig, bus) = Rig::with_bus_at(&journal, now);
    let snap = rig.desk().feed().unwrap().snapshot();
    assert!(snap.running);
    assert!(snap.open_turn.is_none());
    let placeholder = common::screen::rows_where(
        &mut rig,
        |body| matches!(body, ev_live::RowBody::Thinking(head) if head.placeholder),
    )[0]
    .1;
    let before = common::screen::painted(&mut rig, placeholder);
    assert_ne!(common::ink::glyphs_in(&rig, before.rect), Vec::new());
    bus.append(r#"{"seq":0,"time":"2026-10-18T10:00:12Z","type":"status","status":{"activity":"thinking"}}"#);
    rig.until_shown("Thinking");
    assert!(rig.rect_of("12s").is_some());
    let after = common::screen::row(&mut rig, placeholder).unwrap();
    assert_eq!(common::ink::glyphs_in(&rig, after.rect), Vec::new());
    type_and_send(&mut rig, "keep this");
    assert_eq!(rig.composer_text(), "keep this");
    assert_eq!(
        rig.desk().feed().unwrap().composer.notice(),
        Some("The running turn is unavailable; your draft is kept.")
    );
    assert_eq!(bus.sent().len(), 0);
}

#[test]
fn escape_does_not_stop_without_a_turn_id() {
    let journal =
        head("idle", 3).replace(r#""turn_start":{"id":"t1"}"#, r#""turn_start":{"id":""}"#);
    let (mut rig, bus) = Rig::with_bus(&journal);
    assert!(rig.desk().feed().unwrap().snapshot().running);
    rig.cmd('l', code::L);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert_eq!(
        rig.desk().feed().unwrap().composer.notice(),
        Some("The running turn is unavailable; nothing was stopped.")
    );
    assert_eq!(bus.sent().len(), 0);
}

#[test]
fn escape_keeps_the_observed_turn_when_a_replacement_starts() {
    let (mut rig, bus) = Rig::with_bus(&head("idle", 4));
    bus.hold(true);
    rig.cmd('l', code::L);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    bus.await_entered(1);
    bus.replace_running_turn(&mut rig);
    bus.hold(false);
    settle_sent(&mut rig, &bus, 1);
    assert!(
        matches!(&bus.sent()[0], Command::Interrupt { turn, take_control: false } if turn == "t1")
    );
}

#[test]
fn stale_presented_turn_never_targets_its_replacement() {
    let journal = live_idle(4);
    for draft in ["", "/stop", "change course"] {
        let (mut rig, bus) = Rig::with_bus(&journal);
        rig.cmd('l', code::L);
        if !draft.is_empty() {
            rig.type_text(draft);
        }
        assert_eq!(
            rig.desk().feed().unwrap().snapshot().open_turn.as_deref(),
            Some("t1")
        );
        let gate = hold_stale_feed(&mut rig, &bus, 7, Bus::append_replacement_turn);
        let feed = rig.desk().feed().unwrap();
        assert_eq!(feed.snapshot().open_turn.as_deref(), Some("t1"));
        assert_eq!(feed.facts().open_turn.as_deref(), Some("t2"));
        rig.cmd('l', code::L);
        if draft.is_empty() {
            rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
        } else {
            rig.enter(false);
        }

        assert_no_dispatch(&mut rig, &bus, draft);
        gate.release();
    }
}

#[test]
fn stale_presented_goal_keeps_the_start_draft() {
    let (mut rig, bus) = Rig::controlled_session(&head("idle", 4), "terminal-1");
    rig.settle("the control frame", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.other_controller().is_some())
    });
    rig.cmd('l', code::L);
    rig.type_text("/goal ship it");
    rig.enter(false);
    assert_eq!(bus.sent(), []);
    let gate = hold_stale_feed(&mut rig, &bus, 6, |bus| {
        bus.append(r#"{"seq":5,"time":"2026-10-18T10:00:03Z","type":"goal","goal":{"id":"replacement","action":"set","objective":"other work"}}"#);
    });
    rig.cmd('l', code::L);
    rig.enter(false);
    assert_no_dispatch(&mut rig, &bus, "ship it");
    gate.release();
}

// Keep the old feed on screen while the slot receives new facts.
fn hold_stale_feed(
    rig: &mut Rig,
    bus: &Bus,
    first_row: u64,
    publish: impl FnOnce(&Bus),
) -> ev_desk::feed::view::CatchGate {
    use ev_desk::keys::{Action, PaneAction};
    use serde_json::json;

    rig.desk().set_settings_open(true);
    rig.nudge();
    publish(bus);
    let rows = ev_desk::feed::view::CATCH_UP_ROWS + 1;
    let messages = (0..rows)
        .map(|n| {
            json!({
                "seq": first_row + n as u64, "time":"2026-10-18T10:00:04Z", "type":"message",
                "message":{"role":"assistant", "text":format!("new row {n}")}
            })
            .to_string()
        })
        .collect::<Vec<_>>();
    bus.append(&messages.join("\n"));
    rig.settle("new rows published", |desk| {
        desk.feed().unwrap().slot().load().seq == first_row + rows as u64 - 1
    });
    let gate = rig.desk().feed().unwrap().catch_gate();
    gate.hold();
    rig.desk().set_settings_open(false);
    rig.nudge();
    assert!(rig.desk().feed().unwrap().catching());
    rig.desk().open_files_view();
    rig.desk().run(Action::Pane(PaneAction::Merge));
    rig.nudge();
    rig.desk().activate_tab(0);
    rig.nudge();
    assert!(rig.desk().feed().unwrap().catching());
    gate
}

// The marker follows any prior action on the same session worker.
fn assert_no_dispatch(rig: &mut Rig, bus: &Bus, draft: &str) {
    let key = rig.desk().feed().unwrap().key().clone();
    let marker = Command::Configure {
        provider: String::new(),
        model: String::new(),
        effort: "barrier".into(),
    };
    rig.desk().hub().request(&key, marker.clone());
    rig.settle("command barrier", |_| bus.sent().contains(&marker));
    assert_eq!(bus.sent(), [marker], "stale input with draft {draft:?}");
    assert_eq!(rig.composer_text(), draft);
}

#[test]
fn explicit_queue_and_shell_keep_draft_when_the_presented_owner_changes() {
    let journal = live_idle(10);
    for (draft, queue) in [("queue this", true), ("!pwd", false)] {
        let (mut rig, bus) = Rig::with_bus(&journal);
        rig.cmd('l', code::L);
        rig.type_text(draft);
        let old = rig.desk().feed().unwrap().snapshot().clone();
        let gate = hold_stale_feed(&mut rig, &bus, 11, Bus::replace_follow_owner);
        let feed = rig.desk().feed().unwrap();
        assert!(!old.same_source(&feed.slot().load()));
        assert!(old.same_source(feed.snapshot()));
        rig.cmd('l', code::L);
        if queue {
            rig.key(Key::Enter, Modifiers::META, code::RETURN);
        } else {
            rig.enter(false);
        }
        assert_no_dispatch(&mut rig, &bus, draft);
        gate.release();
    }
}

#[test]
fn explicit_queue_and_shell_keep_draft_when_plan_changes_unseen() {
    let journal = live_idle(10);
    for (draft, queue) in [("queue this", true), ("!pwd", false)] {
        let (mut rig, bus) = Rig::with_bus(&journal);
        rig.cmd('l', code::L);
        rig.type_text(draft);
        let event = r#"{"seq":11,"time":"2026-10-18T10:00:33Z","type":"planning","planning":{"enabled":true}}"#;
        let gate = hold_stale_feed(&mut rig, &bus, 12, |bus| bus.append(event));
        let feed = rig.desk().feed().unwrap();
        assert!(
            !feed
                .snapshot()
                .facts
                .planning
                .as_ref()
                .is_some_and(|p| p.enabled)
        );
        assert!(
            feed.slot()
                .load()
                .facts
                .planning
                .as_ref()
                .is_some_and(|p| p.enabled)
        );
        rig.cmd('l', code::L);
        if queue {
            rig.key(Key::Enter, Modifiers::META, code::RETURN);
        } else {
            rig.enter(false);
        }
        assert_no_dispatch(&mut rig, &bus, draft);
        gate.release();
    }
}

#[test]
fn explicit_queue_survives_a_turn_change_on_the_same_owner_and_plan() {
    let journal = live_idle(4);
    let (mut rig, bus) = Rig::with_bus(&journal);
    rig.cmd('l', code::L);
    rig.type_text("later");
    let gate = hold_stale_feed(&mut rig, &bus, 7, Bus::append_replacement_turn);
    let feed = rig.desk().feed().unwrap();
    assert_eq!(feed.snapshot().open_turn.as_deref(), Some("t1"));
    assert_eq!(feed.slot().load().open_turn.as_deref(), Some("t2"));
    rig.cmd('l', code::L);
    rig.key(Key::Enter, Modifiers::META, code::RETURN);
    settle_sent(&mut rig, &bus, 1);
    assert!(
        matches!(&bus.sent()[..], [Command::PlanQueue { text, expected_planning: false, .. }] if text == "later")
    );
    gate.release();
}

#[test]
fn an_active_human_shell_cannot_be_steered_but_a_message_can_be_queued() {
    let journal = [
        calm_session().as_str(),
        r#"{"seq":11,"time":"2026-10-18T11:00:00Z","type":"input","input":{"id":"shell-1","text":"printf test","mode":"queue","from":"human_shell"}}"#,
        r#"{"seq":12,"time":"2026-10-18T11:00:00Z","type":"turn.start","turn_start":{"id":"t2","human_shell":true}}"#,
        r#"{"seq":13,"time":"2026-10-18T11:00:00Z","type":"discard","discard":{"input":"shell-1","reason":"handed to the shell worker"}}"#,
        r#"{"seq":14,"time":"2026-10-18T11:00:00Z","type":"message","message":{"role":"assistant","human_shell":true,"tool_calls":[{"id":"human-shell-shell-1","name":"shell","arguments":{"action":"run","command":"printf test"}}]}}"#,
    ]
    .join("\n");
    let (mut rig, bus) = Rig::with_bus(&journal);
    assert!(
        rig.desk()
            .feed()
            .expect("feed")
            .snapshot()
            .human_shell_running
    );
    let draft = "after the shell";
    type_and_send(&mut rig, draft);
    assert_eq!(rig.composer_text(), draft);
    assert_eq!(
        rig.desk().feed().expect("feed").composer.notice(),
        Some("Wait for the shell command to finish, or queue this message.")
    );
    assert_eq!(bus.sent(), []);

    rig.key(Key::Enter, Modifiers::META, code::RETURN);
    settle_sent(&mut rig, &bus, 1);
    let sent = bus.sent();
    assert!(
        matches!(&sent[..], [Command::PlanQueue { text, lineage, expected_planning: false, .. }]
            if text == draft && lineage == "fixture"),
        "{sent:?}"
    );
    rig.settle("the queued draft cleared on acceptance", |desk| {
        desk.feed().is_some_and(|f| f.composer.field.is_empty())
    });
}

#[test]
fn with_no_turn_running_enter_and_cmd_enter_both_start_a_turn() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    assert!(!rig.desk().feed().expect("feed").snapshot().running);
    type_and_send(&mut rig, "one");
    settle_sent(&mut rig, &bus, 1);
    rig.settle("accepted", |desk| {
        desk.feed().is_some_and(|f| f.composer.field.is_empty())
    });
    rig.type_text("two");
    rig.key(Key::Enter, Modifiers::META, code::RETURN);
    settle_sent(&mut rig, &bus, 2);
    // the data plane's queue mode is what starts a turn on an idle session
    for command in bus.sent() {
        assert!(
            matches!(
                command,
                Command::PlanQueue {
                    expected_planning: false,
                    ..
                }
            ),
            "{command:?}"
        );
    }
}

#[test]
fn escape_stops_a_running_turn_and_otherwise_returns_to_the_feed() {
    let (mut rig, bus) = Rig::with_bus(&head("idle", 4));
    let before = rig.composer_rect();
    bus.stall_stops(true);
    rig.cmd('l', code::L);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.until_shown("Stopping…");
    assert_eq!(rig.composer_rect(), before, "while stopping");
    bus.stall_stops(false);
    settle_sent(&mut rig, &bus, 1);
    assert!(matches!(bus.sent()[0], Command::Interrupt { .. }));
    // with no turn running Escape moves the keyboard to the feed: typing
    // no longer reaches the field
    let (mut rig, _bus) = Rig::with_bus(&calm_session());
    rig.cmd('l', code::L);
    rig.type_text("kept");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.type_text("lost");
    assert_eq!(rig.composer_text(), "kept");
}

#[test]
fn approve_and_deny_send_the_decision() {
    for approved in [true, false] {
        let (mut rig, bus) = Rig::with_bus(&head("idle", 6));
        // the buttons are on the feed's approval row, not in the composer
        assert!(rig.center_of("Approve").is_none() && rig.center_of("Deny").is_none());
        rig.decide(approved);
        settle_sent(&mut rig, &bus, 1);
        let Command::Decide {
            approval,
            approved: sent,
            ..
        } = bus.sent().remove(0)
        else {
            panic!("a decision");
        };
        assert_eq!((approval.as_str(), sent), ("a1", approved));
    }
}

const ANSWER_FIELD: &str = "Write an answer or add detail to your choice";

fn type_answer(rig: &mut Rig, words: &str) {
    rig.click_label(ANSWER_FIELD);
    rig.type_text(words);
}

fn form_of(rig: &mut Rig) -> (usize, Vec<usize>, Vec<usize>) {
    let form = &rig.desk().feed().expect("feed").composer.form;
    (
        form.step(),
        form.picked(0).to_vec(),
        form.picked(1).to_vec(),
    )
}

#[test]
fn unsent_question_answers_survive_the_tab_limit() {
    for state in ["option", "current text", "previous text", "cleared text"] {
        let (mut rig, _bus) = Rig::with_bus(&head("question", 6));
        let original = rig.desk().tabs().get(0).unwrap().key.clone();
        if state == "option" {
            rig.click_label("React");
        } else {
            type_answer(&mut rig, "keep this answer");
            if state != "current text" {
                rig.click_label("Next question");
            }
            if state == "cleared text" {
                rig.key(Key::Left, Modifiers::NONE, code::ARROW_LEFT);
                rig.desk().feed().unwrap().composer.form.field.set_text("");
            }
        }
        for n in 0..12 {
            rig.desk()
                .open_session(&SessionKey::new("alpha", &format!("other-{n}")));
        }
        let retained = rig.desk().tabs().find(&original);
        if state == "cleared text" {
            assert!(retained.is_none(), "cleared answers allow eviction");
            continue;
        }
        let at = retained.unwrap_or_else(|| panic!("{state} was evicted"));
        let form = &rig.desk().tabs().get(at).unwrap().data.composer.form;
        match state {
            "option" => assert_eq!(form.picked(0), [0]),
            "current text" => assert_eq!(form.field.text(), "keep this answer"),
            "previous text" => assert_eq!(form.text(0), "keep this answer"),
            _ => unreachable!(),
        }
    }
}

#[test]
fn a_reopened_tab_keeps_an_unsent_answer() {
    use ev_desk::keys::Action;

    let (mut rig, bus) = Rig::with_bus(&head("question", 6));
    rig.click_label("React");
    rig.click_label("Next question");
    rig.click_label("Theme");
    type_answer(&mut rig, "keep it small");
    let kept = |rig: &mut Rig| {
        rig.settle("the question is back", |desk| {
            desk.feed().is_some_and(|f| f.snapshot().question.is_some())
        });
        rig.pump();
        let form = &rig.desk().feed().unwrap().composer.form;
        assert_eq!(form.step(), 1);
        assert_eq!((form.picked(0), form.picked(1)), (&[0][..], &[0][..]));
        assert_eq!(form.field.text(), "keep it small");
    };
    rig.desk().run(Action::CloseTab);
    rig.pump();
    assert!(rig.desk().feed().is_none(), "the tab closed");
    rig.desk().run(Action::ReopenTab);
    kept(&mut rig);

    // closed again before a frame gave the answer back to its question
    rig.desk().run(Action::CloseTab);
    rig.desk().run(Action::ReopenTab);
    rig.desk().run(Action::CloseTab);
    rig.desk().run(Action::ReopenTab);
    kept(&mut rig);
    assert_eq!(bus.sent(), [], "nothing was sent");
}

/// A tab that opens again behind others has its answer before a frame gives
/// it back to the question, and is kept for it like any other.
#[test]
fn an_answer_that_waits_for_its_question_survives_the_tab_limit() {
    use ev_desk::keys::Action;

    let (mut rig, _bus) = Rig::with_bus(&head("question", 6));
    let original = rig.desk().tabs().get(0).unwrap().key.clone();
    type_answer(&mut rig, "keep this answer");
    let desk = rig.desk();
    desk.run(Action::CloseTab);
    desk.run(Action::ReopenTab);
    assert!(
        desk.feed().unwrap().composer.form.text(0).is_empty(),
        "no frame gave the answer back yet"
    );
    assert!(desk.feed().unwrap().composer.has_local_work());
    for n in 0..12 {
        desk.open_session(&SessionKey::new("alpha", &format!("other-{n}")));
    }
    assert!(desk.tabs().find(&original).is_some(), "the tab was evicted");
    desk.open_session(&original);
    rig.settle("the question is back", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().question.is_some())
    });
    rig.pump();
    let form = &rig.desk().feed().unwrap().composer.form;
    assert_eq!(form.field.text(), "keep this answer");
}

#[test]
fn decline_uses_the_displayed_blocking_question_without_claiming() {
    let journal = common::with_incarnation(&head("question", 6));
    let (mut rig, bus) = Rig::with_bus(&journal);
    rig.click_label("React");
    assert_eq!(bus.sent(), []);
    rig.click_label("Decline to answer");
    settle_sent(&mut rig, &bus, 1);
    let sent = bus.sent();
    assert!(
        matches!(sent.as_slice(), [Command::DeclineQuestion { question, turn }]
        if question == "q1" && turn == "t1")
    );
}

#[test]
fn narrow_question_header_keeps_all_actions_inside() {
    let journal = common::with_incarnation(&head("question", 6));
    let (mut rig, bus) = Rig::with_bus(&journal);
    rig.resize(1200.0, 900.0);
    let focus = rig
        .script
        .handler()
        .geometry()
        .iter()
        .find(|n| n.label() == "Message mode" && n.role() == ev_ui::Role::Button)
        .expect("message mode button")
        .id();
    for _ in 0..48 {
        if rig.script.handler().focused_node_id() == Some(focus) {
            break;
        }
        rig.key(Key::Tab, Modifiers::NONE, code::TAB);
    }
    assert_eq!(rig.script.handler().focused_node_id(), Some(focus));
    for (width, height, sidebar, wraps) in [
        (1200.0, 900.0, 272.0, false),
        (720.0, 900.0, 272.0, false),
        (640.0, 900.0, 272.0, false),
        (640.0, 900.0, 320.0, false),
        (640.0, 900.0, 480.0, true),
        (1200.0, 900.0, 272.0, false),
        (640.0, 420.0, 480.0, true),
    ] {
        rig.desk().set_sidebar_width(sidebar);
        rig.resize(width, height);
        assert_eq!(rig.script.handler().focused_node_id(), Some(focus));
        let geometry = rig.script.handler().geometry();
        let title = geometry
            .iter()
            .find(|n| n.label() == "Answering question · 1 of 2")
            .unwrap();
        let parent = geometry.node(title.parent().unwrap()).unwrap().rect();
        let mut previous = title.rect();
        assert!(
            previous.x >= parent.x - 0.5 && previous.x + previous.w <= parent.x + parent.w + 0.5
        );
        assert!(
            previous.y >= parent.y - 0.5 && previous.y + previous.h <= parent.y + parent.h + 0.5
        );
        if wraps {
            assert!(
                parent.w <= 64.5,
                "the minimum-width fixture actually exercised the narrow header"
            );
            assert!(
                previous.h > 24.0,
                "the full title and progress wrap at the minimum width"
            );
        }
        for label in ["Decline to answer", "Message mode"] {
            let node = geometry.iter().find(|n| n.label() == label).unwrap();
            let rect = node.rect();
            eprintln!(
                "window {width}x{height} sidebar {sidebar} parent {parent:?} {label}: {rect:?}"
            );
            assert!(
                rect.x >= parent.x - 0.5
                    && rect.x + rect.w <= parent.x + parent.w + 0.5
                    && rect.y >= parent.y - 0.5
                    && rect.y + rect.h <= parent.y + parent.h + 0.5
                    && rect.y >= 0.0
                    && rect.y + rect.h <= height + 0.5,
                "{label} overflows header at {width}/{sidebar}: {rect:?} in {parent:?}"
            );
            assert!(
                rect.x >= previous.x + previous.w - 0.5 || rect.y >= previous.y + previous.h - 0.5,
                "{label} overlaps the preceding widget"
            );
            previous = rect;
        }
    }
    rig.click_label("Message mode");
    assert!(
        rig.center_of("Question waiting · Resume answering")
            .is_some()
    );
    assert_eq!(bus.sent(), []);
    // Resume on a wider pane (the message composer's waiting affordance
    // is a different control), then decline at the smallest width.
    rig.desk().set_sidebar_width(272.0);
    rig.resize(1200.0, 900.0);
    rig.click_label("Question waiting · Resume answering");
    rig.desk().set_sidebar_width(480.0);
    rig.resize(640.0, 420.0);
    rig.click_label("Decline to answer");
    settle_sent(&mut rig, &bus, 1);
    assert!(
        matches!(bus.sent().as_slice(), [Command::DeclineQuestion { question, turn }] if question == "q1" && turn == "t1")
    );
}

#[test]
fn decline_reports_stale_question_or_missing_binding() {
    use ev_desk::chrome::{answer, composer::Outcome};

    for (journal, id) in [
        (common::with_incarnation(&head("question", 6)), "old-q"),
        (head("question", 6), "q1"),
    ] {
        let (mut rig, bus) = Rig::with_bus(&journal);
        let panel = "Answering question \u{b7} 1 of 2";
        let refusal = "Wait for the displayed question to catch up; nothing was sent.";
        assert!(rig.center_of(panel).is_some());
        assert!(rig.center_of(refusal).is_none());
        rig.desk().composer_outcome(&Outcome {
            answer: answer::Out {
                decline: Some(id.into()),
                ..Default::default()
            },
            ..Default::default()
        });
        // the injected outcome bypasses input, so request a new host frame
        rig.resize(1200.0, 800.0);
        assert!(bus.sent().is_empty(), "no decline or takeover for {id}");
        assert!(
            rig.center_of(panel).is_some(),
            "question still open for {id}"
        );
        assert!(rig.center_of(refusal).is_some(), "refusal visible for {id}");
    }
}

#[test]
fn a_question_is_answered_through_its_second_query_and_submitted_with_the_last_button() {
    let (mut rig, bus) = Rig::with_bus(&head("question", 6));
    assert!(rig.center_of("Answering question \u{b7} 1 of 2").is_some());
    // the option shows its description, and a single-choice pick needs Next
    assert!(rig.center_of("hooks and a router").is_some());
    rig.click_label("React");
    assert_eq!(bus.sent(), [], "a pick answers nothing");
    rig.click_label("Next question");
    assert!(rig.center_of("Answering question \u{b7} 2 of 2").is_some());
    assert!(
        rig.center_of("Send answers").is_some(),
        "the last step sends"
    );
    rig.click_label("Theme");
    rig.click_label("Notifications");
    type_answer(&mut rig, "keep it small");
    assert!(
        rig.script
            .handler()
            .geometry()
            .iter()
            .any(|node| node.label().contains("for option shortcuts")),
        "the field says its own keys"
    );
    assert_eq!(bus.sent(), [], "nothing goes before the last answer");
    rig.click_label("Send answers");
    settle_sent(&mut rig, &bus, 1);
    let Command::Answer { question, answers } = bus.sent().remove(0) else {
        panic!("an answer");
    };
    assert_eq!(question, "q1");
    assert_eq!(
        answers,
        vec![
            Reply {
                options: vec![0],
                text: String::new()
            },
            Reply {
                options: vec![0, 2],
                text: "keep it small".into()
            }
        ]
    );
}

#[test]
fn enter_takes_the_option_with_the_keyboard_and_enter_again_goes_on() {
    let (mut rig, bus) = Rig::with_bus(&head("question", 6));
    rig.pump();
    let says = |rig: &mut Rig, what: &str| {
        let geometry = rig.script.handler().geometry();
        geometry.iter().any(|node| node.label().contains(what))
    };
    assert!(says(&mut rig, "to choose"));
    rig.enter(false);
    assert!(says(&mut rig, "to continue"));
    let picked = |rig: &mut Rig| rig.desk().feed().unwrap().composer.form.picked(0).to_vec();
    assert_eq!(picked(&mut rig), [0]);
    assert!(rig.center_of("Answering question \u{b7} 1 of 2").is_some());
    rig.enter(false);
    assert!(rig.center_of("Answering question \u{b7} 2 of 2").is_some());
    assert_eq!(picked(&mut rig), [0], "going on keeps the pick");
    // back on the first query, Enter on its pick goes on and keeps it
    rig.key(Key::Left, Modifiers::NONE, code::ARROW_LEFT);
    assert!(rig.center_of("Answering question \u{b7} 1 of 2").is_some());
    rig.enter(false);
    assert!(rig.center_of("Answering question \u{b7} 2 of 2").is_some());
    assert_eq!(picked(&mut rig), [0]);
    assert_eq!(bus.sent(), []);
}

#[test]
fn an_answered_question_gives_the_keyboard_to_the_message_box() {
    let (mut rig, bus) = Rig::with_bus(&head("question", 6));
    rig.pump();
    rig.enter(false);
    rig.enter(false);
    rig.click_label("Send answers");
    settle_sent(&mut rig, &bus, 1);
    let journal = head("question", 9);
    let rest: Vec<_> = journal.lines().skip(6).collect();
    bus.append(&rest.join("\n"));
    rig.settle("the panel is gone", |desk| {
        desk.feed().expect("feed").snapshot().question.is_none()
    });
    rig.type_text("and dark mode");
    assert_eq!(rig.composer_text(), "and dark mode");
}

#[test]
fn an_answered_question_does_not_take_the_keyboard_from_find() {
    let (mut rig, bus) = Rig::with_bus(&head("question", 6));
    rig.pump();
    rig.enter(false);
    rig.enter(false);
    rig.click_label("Send answers");
    settle_sent(&mut rig, &bus, 1);

    // The reply is still held back. The user deliberately moves to Find.
    rig.cmd('f', code::F);
    rig.type_text("frame");
    rig.settle("the search is active", |desk| {
        desk.feed()
            .is_some_and(|f| f.found().is_some_and(|(query, _)| query == "frame"))
    });

    let journal = head("question", 9);
    let rest: Vec<_> = journal.lines().skip(6).collect();
    bus.append(&rest.join("\n"));
    rig.settle("the panel is gone", |desk| {
        desk.feed().expect("feed").snapshot().question.is_none()
    });
    rig.type_text("work");
    let found = rig
        .desk()
        .feed()
        .unwrap()
        .search()
        .unwrap()
        .field
        .text()
        .to_owned();
    assert_eq!(
        (found, rig.composer_text()),
        ("framework".into(), String::new())
    );
}

#[test]
fn find_opened_in_the_frame_that_removes_an_answer_owns_the_keyboard() {
    let (mut rig, bus) = Rig::with_bus(&head("question", 6));
    rig.pump();
    rig.enter(false);
    rig.enter(false);
    rig.click_label("Send answers");
    settle_sent(&mut rig, &bus, 1);

    // Wait for the worker's newer snapshot without drawing a frame.
    let slot = rig.desk().feed().unwrap().slot().clone();
    assert!(slot.load().question.is_some());
    let journal = head("question", 9);
    let rest: Vec<_> = journal.lines().skip(6).collect();
    bus.append(&rest.join("\n"));
    let started = std::time::Instant::now();
    while slot.load().question.is_some() {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "worker applied the answer"
        );
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(rig.desk().feed().unwrap().snapshot().question.is_some());
    // Dispatch the Find action before building the first frame with the
    // newer journal snapshot. Both focus requests meet in this build.
    rig.desk().start_search();
    assert!(rig.frame_once());
    assert!(rig.desk().feed().unwrap().snapshot().question.is_none());
    assert!(rig.desk().feed().unwrap().searching());
    assert!(rig.center_of("Search this chat").is_some());
    assert!(
        rig.center_of("Steer the running turn, or / for commands")
            .is_some()
    );
    rig.type_text("framework");
    let found = rig
        .desk()
        .feed()
        .unwrap()
        .search()
        .unwrap()
        .field
        .text()
        .to_owned();
    assert_eq!(
        (found, rig.composer_text()),
        ("framework".into(), String::new())
    );
}

#[test]
fn a_question_shows_its_code_without_the_marks() {
    let journal =
        head("question", 6).replace("Which framework?", "Add `--json` beside `--top` now?");
    let (rig, _bus) = Rig::with_bus(&journal);
    assert!(rig.center_of("Add --json beside --top now?").is_some());
}

#[test]
fn a_multiple_query_toggles_and_a_single_one_keeps_the_last_pick() {
    let (mut rig, _bus) = Rig::with_bus(&head("question", 6));
    rig.click_label("React");
    rig.click_label("Vue");
    assert_eq!(form_of(&mut rig).1, [1], "single choice: the last pick");
    rig.click_label("Vue");
    assert!(form_of(&mut rig).1.is_empty(), "a second click drops it");
    rig.click_label("Vue");
    rig.click_label("Next question");
    rig.click_label("Notifications");
    rig.click_label("Theme");
    rig.click_label("Account");
    rig.click_label("Theme");
    assert_eq!(form_of(&mut rig).2, [1, 2], "multiple choice toggles");
}

#[test]
fn letters_pick_options_and_left_goes_back() {
    let (mut rig, _bus) = Rig::with_bus(&head("question", 6));
    // the panel gives the options the keyboard
    rig.key(Key::char('b'), Modifiers::NONE, 0);
    assert_eq!(form_of(&mut rig).1, [1], "B picks the second option");
    rig.key(Key::char('a'), Modifiers::NONE, 0);
    assert_eq!(form_of(&mut rig).1, [0], "A replaces it");
    rig.click_label("Next question");
    assert_eq!(form_of(&mut rig).0, 1);
    rig.click_label("Theme");
    rig.key(Key::Left, Modifiers::NONE, 0);
    assert_eq!(form_of(&mut rig).0, 0, "Left goes back");
}

#[test]
fn a_letter_then_enter_keeps_the_pick_and_goes_on() {
    let (mut rig, _bus) = Rig::with_bus(&head("question", 6));
    rig.key(Key::char('b'), Modifiers::NONE, 0);
    // before, the keyboard stayed on the first option, so Enter picked
    // it in place of B
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    let (step, first, _) = form_of(&mut rig);
    assert_eq!(step, 1, "Enter goes on to the next query");
    assert_eq!(first, [1], "B is still the answer");
}

#[test]
fn back_returns_to_the_first_query_with_its_pick_and_words() {
    let (mut rig, bus) = Rig::with_bus(&head("question", 6));
    assert!(rig.center_of("Back").is_none(), "nothing before the first");
    rig.click_label("Vue");
    type_answer(&mut rig, "mine");
    rig.click_label("Next question");
    assert!(rig.center_of("Back").is_some());
    rig.click_label("Back");
    assert!(rig.center_of("Answering question \u{b7} 1 of 2").is_some());
    let feed = rig.desk().feed().expect("feed");
    assert_eq!(
        feed.composer.form.field.text(),
        "mine",
        "the words come back"
    );
    assert_eq!(feed.composer.form.picked(0), [1], "and the pick");
    assert_eq!(bus.sent(), []);
}

#[test]
fn the_answers_stay_when_the_submission_fails_and_can_be_sent_again() {
    let (mut rig, bus) = Rig::with_bus(&head("question", 6));
    rig.click_label("React");
    rig.click_label("Next question");
    rig.click_label("Account");
    type_answer(&mut rig, "words");
    bus.refuse("the server is down");
    rig.click_label("Send answers");
    settle_sent(&mut rig, &bus, 1);
    rig.settle("the failure shows", |desk| {
        desk.feed().is_some_and(|f| f.composer.error().is_some())
    });
    let (step, first, second) = form_of(&mut rig);
    assert_eq!(
        (step, first, second),
        (1, vec![0], vec![1]),
        "nothing is lost"
    );
    assert_eq!(
        rig.desk().feed().expect("feed").composer.error(),
        Some("Could not send your answer: the server is down")
    );
    assert!(
        rig.center_of("Send answers").is_some(),
        "the button is back"
    );
    rig.click_label("Send answers");
    settle_sent(&mut rig, &bus, 2);
    let sent = bus.sent();
    assert_eq!(sent[0], sent[1], "the same answers go again");
    let Command::Answer { answers, .. } = &sent[1] else {
        panic!("an answer");
    };
    assert_eq!(answers[1].text, "words");
}

#[test]
fn a_refused_answer_error_does_not_follow_the_next_question() {
    let (mut rig, bus) = Rig::with_bus(&head("question", 6));
    rig.click_label("React");
    rig.click_label("Next question");
    rig.click_label("Account");
    bus.refuse("answer refused");
    rig.click_label("Send answers");
    settle_sent(&mut rig, &bus, 1);
    rig.settle("the refusal shows", |desk| {
        desk.feed().and_then(|f| f.composer.error())
            == Some("Could not send your answer: answer refused")
    });

    let journal = head("question", 7);
    let answered = journal.lines().last().unwrap();
    bus.append(&format!(
        "{answered}\n{}",
        serde_json::json!({"seq": 8, "time": "2026-10-18T18:00:07Z",
            "type": "question", "question": {"id": "q2", "call_id": "c2",
            "questions": [{"question": "Which database?", "options": [{"title": "SQLite"}]}]}})
    ));
    rig.settle("the next question arrived", |desk| {
        desk.feed()
            .is_some_and(|f| f.snapshot().question.as_ref().is_some_and(|q| q.id == "q2"))
    });
    assert!(rig.center_of("SQLite").is_some());
    assert_eq!(rig.desk().feed().unwrap().composer.error(), None);
}

#[test]
fn the_message_draft_is_kept_while_a_question_is_answered() {
    let (mut rig, _bus) = Rig::with_bus(&head("question", 6));
    rig.click_label("Message mode");
    rig.cmd('l', code::L);
    rig.type_text("a half-written message");
    for appearance in [ev_host::Appearance::Light, ev_host::Appearance::Dark] {
        rig.script.set_appearance(appearance);
        rig.pump();
        let (left, top, width, height) = rig
            .rect_of("Question waiting \u{b7} Resume answering")
            .expect("the waiting question offers a way back");
        assert!(
            common::ink::all_in(
                &rig,
                ev_draw::geom::Rect::new(left, top, width, height),
                ev_desk::theme::slots::QUESTION,
            ),
            "the action that answers a reader wait uses attention ink"
        );
    }
    rig.click_label("Question waiting \u{b7} Resume answering");
    assert!(rig.center_of("Answering question \u{b7} 1 of 2").is_some());
    assert!(rig.center_of("Message draft preserved").is_some());
    assert_eq!(rig.composer_text(), "a half-written message");
    for width in [1200.0, 720.0] {
        rig.resize(width, 900.0);
        let geometry = rig.script.handler().geometry();
        let left = geometry
            .iter()
            .find(|node| node.label() == "Message draft preserved")
            .expect("draft note");
        let right = geometry
            .iter()
            .find(|node| {
                let enter = if cfg!(target_os = "macos") {
                    "↩"
                } else {
                    "Enter"
                };
                node.label().starts_with(&format!("{enter} to choose"))
            })
            .expect("keyboard instruction");
        let footer = geometry
            .node(left.parent().expect("footer"))
            .unwrap()
            .rect();
        let (left, right) = (left.rect(), right.rect());
        assert!(
            right.x >= left.x + left.w + 8.0 - 0.5,
            "footer labels collide at {width}: {left:?} {right:?}"
        );
        assert!(
            right.x + right.w <= footer.x + footer.w + 0.5,
            "instruction overflows at {width}: {right:?} in {footer:?}"
        );
        assert_eq!(rig.composer_text(), "a half-written message");
    }
}

#[test]
fn another_clients_control_asks_then_sends_with_takeover() {
    let (mut rig, bus) = Rig::with_control(&live_idle(10), "terminal-1");
    rig.settle("the control frame", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.other_controller().is_some())
    });
    assert!(rig.center_of("A terminal controls this session").is_some());
    let before = rig.composer_rect();
    type_and_send(&mut rig, "take it");
    // the first Enter only asks
    assert!(rig.desk().feed().expect("feed").composer.confirming());
    assert!(rig.desk().feed().unwrap().composer.confirming());
    // the prompt names the controller as the product does, not by its id
    assert!(
        rig.center_of(
            "A terminal controls this session. Press Enter again to take control and send."
        )
        .is_some()
    );
    assert_eq!(rig.composer_rect(), before, "during takeover confirmation");
    std::thread::sleep(std::time::Duration::from_millis(30));
    assert_eq!(bus.sent(), []);
    rig.enter(false);
    settle_sent(&mut rig, &bus, 1);
    let sent = bus.sent();
    assert!(
        matches!(&sent[..], [Command::PlanQueue { text, take_control: true, .. }] if text == "take it")
    );
}

#[test]
fn sending_confirms_control_and_escape_takes_control_with_stop() {
    let (mut rig, bus) = Rig::with_control(&live_idle(4), "terminal-1");
    rig.settle("the control frame", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.other_controller().is_some())
    });
    rig.cmd('l', code::L);
    rig.type_text("now");
    rig.enter(false);
    rig.enter(false);
    settle_sent(&mut rig, &bus, 1);
    assert!(
        matches!(&bus.sent()[0], Command::Steer { turn, take_control: true, .. } if turn == "t1")
    );
    rig.settle("accepted", |desk| {
        desk.feed().is_some_and(|f| f.composer.field.is_empty())
    });
    rig.cmd('l', code::L);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    settle_sent(&mut rig, &bus, 2);
    assert!(
        matches!(&bus.sent()[1], Command::Interrupt { turn, take_control: true } if turn == "t1")
    );
    assert_eq!(bus.sent().len(), 2);
}

#[test]
fn a_refusal_for_control_puts_the_text_back_and_asks_to_take_it() {
    let (mut rig, bus) = Rig::with_bus(&live_idle(10));
    bus.refuse_control("terminal-1");
    type_and_send(&mut rig, "mine");
    settle_sent(&mut rig, &bus, 1);
    rig.settle("the refusal shows", |desk| {
        desk.feed().is_some_and(|f| f.composer.error().is_some())
    });
    let feed = rig.desk().feed().expect("feed");
    assert_eq!(
        feed.composer.error(),
        Some("Another client took control first; your message is back in the box")
    );
    assert_eq!(feed.composer.field.text(), "mine");
    assert!(feed.composer.confirming(), "the next Enter takes control");
    // the refusal named the controller, and the prompt says who it is
    assert_eq!(
        feed.composer.takeover_prompt(),
        "A terminal controls this session. Press Enter again to take control and send."
    );
    rig.enter(false);
    settle_sent(&mut rig, &bus, 2);
    assert!(
        matches!(bus.sent().as_slice(), [Command::PlanQueue { id: first, take_control: false, .. }, Command::PlanQueue { id: second, take_control: true, .. }] if first == second)
    );
}

#[test]
fn refused_confirmed_steer_sends_no_separate_claim_and_keeps_draft() {
    let (mut rig, bus) = Rig::with_control(&live_idle(4), "terminal-1");
    rig.settle("control observed", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.other_controller().is_some())
    });
    bus.refuse("the turn to steer has ended");
    type_and_send(&mut rig, "change course");
    rig.enter(false);
    settle_sent(&mut rig, &bus, 1);
    rig.settle("refusal shown", |desk| {
        desk.feed().is_some_and(|f| f.composer.error().is_some())
    });
    assert!(
        matches!(bus.sent().as_slice(), [Command::Steer { turn, take_control: true, .. }] if turn == "t1")
    );
    assert_eq!(rig.composer_text(), "change course");
}

#[test]
fn a_closed_session_says_so_in_place_of_the_composer_and_sends_nothing() {
    // the next event of the calm session (it ends at seq 10): a close, as
    // the protocol's fixtures write one
    let closed = r#"{"seq":11,"time":"2026-10-18T10:07:00Z","type":"close"}"#;
    let (mut rig, bus) = Rig::with_bus(&format!("{}\n{closed}", calm_session()));
    assert!(
        rig.desk().feed().expect("feed").snapshot().closed,
        "the journal's close event closes the session"
    );
    assert!(
        rig.center_of("This session is closed").is_some(),
        "the line takes the composer's place"
    );
    assert!(
        rig.center_of("Send a message, or / for commands").is_none(),
        "no field"
    );
    // typing goes nowhere and Enter sends nothing
    type_and_send(&mut rig, "hello");
    for _ in 0..20 {
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(bus.sent(), [], "Enter sent nothing to a closed session");
}

#[test]
fn drafts_belong_to_the_session_and_survive_switching_tabs_and_relaunching() {
    let dir = tempfile::tempdir().expect("dir");
    let records = Records::new(dir.path());
    {
        let (persist, restored) = Persist::open(records.clone()).expect("open");
        let (mut setup, firehose) = showcase::setup(common::calm(), 2);
        setup.persist = Some(persist);
        setup.restored = restored;
        firehose.pause_live();
        let mut rig = Rig::with_setup(setup, firehose);
        rig.ready();
        let (first, second) = (common::key_of(&rig, 0), common::key_of(&rig, 1));
        rig.desk().activate_tab(0);
        rig.ready();
        rig.cmd('l', code::L);
        rig.type_text("draft one");
        rig.desk().activate_tab(1);
        rig.ready();
        rig.cmd('l', code::L);
        rig.type_text("draft two");
        // switching tabs keeps each tab's draft
        rig.desk().activate_tab(0);
        rig.ready();
        assert_eq!(rig.composer_text(), "draft one");
        rig.desk().activate_tab(1);
        rig.ready();
        assert_eq!(rig.composer_text(), "draft two");
        let _ = (first, second);
        rig.desk().shutdown();
    }
    let (persist, restored) = Persist::open(records).expect("reopen");
    let (mut setup, firehose) = showcase::setup(common::calm(), 0);
    setup.persist = Some(persist);
    setup.restored = restored;
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    rig.ready();
    let mut drafts = Vec::new();
    for at in 0..2 {
        rig.desk().activate_tab(at);
        rig.ready();
        drafts.push(rig.composer_text());
    }
    assert_eq!(drafts, vec!["draft one".to_owned(), "draft two".to_owned()]);
    let _: SessionKey = common::key_of(&rig, 0);
}

#[test]
fn editing_the_draft_drops_the_takeover_confirmation() {
    let (mut rig, bus) = Rig::with_control(&live_idle(10), "terminal-1");
    rig.settle("the control frame", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.other_controller().is_some())
    });
    type_and_send(&mut rig, "a");
    assert!(rig.desk().feed().expect("feed").composer.confirming());
    // an edit invalidates it: the next Enter asks again
    rig.type_text("b");
    assert!(!rig.desk().feed().expect("feed").composer.confirming());
    rig.enter(false);
    assert!(rig.desk().feed().expect("feed").composer.confirming());
    std::thread::sleep(std::time::Duration::from_millis(30));
    assert_eq!(bus.sent(), [], "nothing took control or sent");
    rig.enter(false);
    settle_sent(&mut rig, &bus, 1);
    assert!(
        matches!(&bus.sent()[0], Command::PlanQueue { text, take_control: true, .. } if text == "ab")
    );
}

#[test]
fn text_typed_while_a_send_is_outstanding_stays_after_it_is_accepted() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    bus.hold(true);
    type_and_send(&mut rig, "first");
    rig.settle("the send is outstanding", |desk| {
        desk.feed().is_some_and(|f| f.composer.sending())
    });
    rig.type_text(" second");
    assert_eq!(rig.composer_text(), "first second");
    bus.hold(false);
    rig.settle("accepted", |desk| {
        desk.feed().is_some_and(|f| !f.composer.sending())
    });
    // only the accepted submission left the box
    assert_eq!(rig.composer_text(), "second");
    let Command::PlanQueue { text, .. } = bus.sent().remove(0) else {
        panic!("a submit");
    };
    assert_eq!(text, "first");
}

#[test]
fn accepting_a_message_keeps_a_later_bang_as_a_message() {
    for suffix in [" !printf hi", "!printf hi"] {
        let (mut rig, bus) = Rig::with_bus(&calm_session());
        bus.hold(true);
        type_and_send(&mut rig, "first");
        bus.await_entered(1);
        rig.type_text(suffix);
        bus.hold(false);
        rig.settle("the first message was accepted", |desk| {
            desk.feed().is_some_and(|f| !f.composer.sending())
        });
        assert_eq!(rig.composer_text(), " !printf hi");
        rig.enter(false);
        settle_sent(&mut rig, &bus, 2);
        assert!(matches!(&bus.sent()[1], Command::PlanQueue { text, .. } if text == " !printf hi"));
    }
}

#[test]
fn an_unconfirmed_message_is_kept_beside_a_new_bang_draft() {
    for unknown in [false, true] {
        let (mut rig, bus) = Rig::with_bus(&calm_session());
        bus.hold(true);
        bus.refuse("the server is down");
        type_and_send(&mut rig, "first");
        await_sending_label(&mut rig);
        bus.await_entered(1);
        rig.cmd('a', code::A);
        rig.type_text("!printf hi");
        if unknown {
            flood(&mut rig, 64);
        }
        bus.hold(false);
        if unknown {
            hub_settles(&mut rig);
        }
        rig.settle("the message outcome was observed", |desk| {
            desk.feed().is_some_and(|f| f.composer.error().is_some())
        });
        let composer = &rig.desk().feed().unwrap().composer;
        assert_eq!(composer.error().unwrap().contains("unknown"), unknown);
        assert_eq!(composer.field.text(), "first\n!printf hi");
    }
}

#[test]
fn a_failed_send_keeps_what_was_typed_meanwhile_and_the_failed_text() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    bus.hold(true);
    bus.refuse("boom");
    type_and_send(&mut rig, "first");
    rig.settle("the send is outstanding", |desk| {
        desk.feed().is_some_and(|f| f.composer.sending())
    });
    rig.type_text(" more");
    bus.hold(false);
    rig.settle("failed", |desk| {
        desk.feed().is_some_and(|f| f.composer.error().is_some())
    });
    assert_eq!(rig.composer_text(), "first more");
    // the box now holds more than was sent, so it is a new message
    let Command::PlanQueue { id: failed, .. } = bus.sent().remove(0) else {
        panic!("a submit");
    };
    rig.enter(false);
    settle_sent(&mut rig, &bus, 2);
    let Command::PlanQueue {
        id: again, text, ..
    } = bus.sent().remove(1)
    else {
        panic!("a submit");
    };
    assert_eq!(text, "first more");
    assert_ne!(failed, again, "the payload changed, so the id did");
}

#[test]
fn two_failed_commands_finishing_before_the_ui_looks_do_not_clear_the_draft() {
    // the send fails with one error, a Stop clicked meanwhile fails with
    // another; the session's last error is then the Stop's, and nothing
    // waits. The composer reads only its own request's outcome.
    let (mut rig, bus) = Rig::with_bus(&head("idle", 4));
    bus.hold(true);
    bus.refuse("boom one");
    bus.refuse("boom two");
    type_and_send(&mut rig, "important");
    await_sending_label(&mut rig);
    rig.cmd('l', code::L);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    // wait for the runtime's second failure without pumping the window
    let key = rig.desk().active_key().expect("a live session").clone();
    let requests = rig.desk().hub().requests();
    let later_error = ev_live::RequestError::new("boom two");
    bus.hold(false);
    let started = std::time::Instant::now();
    while !requests
        .load()
        .last_error(&key)
        .is_some_and(|failure| failure.error == later_error)
    {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "the stop failure was not published"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    rig.pump();
    rig.settle("the failure shows", |desk| {
        desk.feed().is_some_and(|f| f.composer.error().is_some())
    });
    let feed = rig.desk().feed().expect("feed");
    assert_eq!(
        feed.composer.error(),
        Some("Could not send: boom one. Your message is back in the box."),
        "the error is the send's, not the later command's"
    );
    assert_eq!(feed.composer.field.text(), "important", "the draft stays");
    assert!(feed.composer.retry_id().is_some());
    assert!(!feed.composer.sending());
}

#[test]
fn a_successful_send_does_not_wait_for_an_unrelated_command_that_is_pending() {
    let (mut rig, bus) = Rig::with_bus(&head("idle", 4));
    bus.hold(true);
    type_and_send(&mut rig, "go on");
    await_sending_label(&mut rig);
    rig.cmd('l', code::L);
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    // the send gets through; the stop stays pending
    bus.stall_stops(true);
    bus.hold(false);
    rig.settle("the send was accepted while the stop waits", |desk| {
        desk.feed().is_some_and(|f| f.composer.field.is_empty())
    });
    assert!(
        matches!(bus.sent().as_slice(), [Command::Steer { .. }]),
        "the stop has not been answered: {:?}",
        bus.sent()
    );
    bus.stall_stops(false);
    settle_sent(&mut rig, &bus, 2);
    assert!(matches!(bus.sent()[1], Command::Interrupt { .. }));
}

/// Queues `n` stops behind whatever the source holds: the first 64 wait
/// in the session's queue and the rest are refused at once.
fn flood(rig: &mut Rig, n: usize) {
    let key = SessionKey::new("alpha", "fixture");
    for _ in 0..n {
        rig.desk().hub().request(
            &key,
            Command::Interrupt {
                turn: String::new(),
                take_control: false,
            },
        );
    }
}

/// Waits, without running a frame, until the hub has settled every
/// command of the session.
fn hub_settles(rig: &mut Rig) {
    let key = SessionKey::new("alpha", "fixture");
    let requests = rig.desk().hub().requests();
    let started = std::time::Instant::now();
    while requests.load().pending(&key) > 0 {
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[test]
fn a_send_that_waits_in_the_source_survives_a_flood_of_later_commands() {
    for accepted in [true, false] {
        let (mut rig, bus) = Rig::with_bus(&calm_session());
        bus.hold(true);
        // the stops stay in the source after the send is released
        bus.stall_stops(true);
        if !accepted {
            bus.refuse("the server is down");
        }
        type_and_send(&mut rig, "first");
        await_sending_label(&mut rig);
        // the source holds the send, so the queue behind it is empty:
        // 64 more wait there and 6 are refused, past the hub's bound
        bus.await_entered(1);
        flood(&mut rig, 70);
        // the hub has said so: the send and the 64 that wait
        let key = SessionKey::new("alpha", "fixture");
        let requests = rig.desk().hub().requests();
        let started = std::time::Instant::now();
        while requests.load().pending(&key) != 65 {
            assert!(started.elapsed() < std::time::Duration::from_secs(20));
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        bus.hold(false);
        rig.settle("the send is decided", |desk| {
            desk.feed().is_some_and(|f| !f.composer.sending())
        });
        let feed = rig.desk().feed().expect("feed");
        if accepted {
            assert!(feed.composer.field.is_empty(), "only the sent text left");
            assert_eq!(feed.composer.error(), None);
        } else {
            assert_eq!(feed.composer.field.text(), "first");
            assert_eq!(
                feed.composer.error(),
                Some("Could not send: the server is down. Your message is back in the box.")
            );
        }
        bus.stall_stops(false);
        hub_settles(&mut rig);
        assert!(!rig.desk().feed().expect("feed").composer.sending());
    }
}

#[test]
fn a_send_whose_outcome_the_hub_dropped_unread_comes_back_as_unknown_and_retries_by_id() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    bus.hold(true);
    bus.refuse("the server is down");
    type_and_send(&mut rig, "important");
    await_sending_label(&mut rig);
    // the source holds the send before the flood queues behind it: none
    // of the flood is refused for a full queue, and the send is the oldest
    bus.await_entered(1);
    flood(&mut rig, 64);
    bus.hold(false);
    // the send failed and 64 later commands finished before the window
    // looked, so the hub no longer keeps the send's outcome
    hub_settles(&mut rig);
    rig.settle("the send is decided", |desk| {
        desk.feed().is_some_and(|f| !f.composer.sending())
    });
    let feed = rig.desk().feed().expect("feed");
    let error = feed.composer.error().expect("an error says so");
    assert!(error.contains("unknown"), "{error}");
    assert!(
        !error.contains("sent."),
        "nothing claims acceptance: {error}"
    );
    assert_eq!(feed.composer.field.text(), "important");
    let Command::PlanQueue { id: first, .. } = bus.sent().remove(0) else {
        panic!("a submit");
    };
    assert_eq!(feed.composer.retry_id(), Some(first.as_str()));
    // unchanged, the retry carries the same input id: the server
    // records an input id once
    let before = bus.sent().len();
    rig.enter(false);
    rig.settle("the retry arrives", |_| bus.sent().len() > before);
    let Some(Command::PlanQueue { id, text, .. }) = bus.sent().into_iter().last() else {
        panic!("a submit");
    };
    assert_eq!((id, text.as_str()), (first, "important"));
}

fn queue_input(id: &str, text: &str, mode: &str) -> String {
    format!(
        r#"{{"seq":11,"time":"2026-10-18T11:00:00Z","type":"input","input":{{"id":"{id}","text":"{text}","mode":"{mode}"}}}}"#
    )
}

#[test]
fn a_long_queue_scrolls_above_the_input_in_a_short_pane() {
    use ev_host::{Event, Scroll, ScrollUnit};
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    rig.resize(640.0, 400.0);
    let before = rig.composer_rect();
    let events = (0..40)
        .map(|n| {
            queue_input(&format!("q{n}"), &format!("Queued item {n}"), "queue").replacen(
                "\"seq\":11",
                &format!("\"seq\":{}", n + 11),
                1,
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    bus.append(&events);
    rig.settle("all inputs queued", |desk| {
        desk.feed()
            .is_some_and(|f| f.snapshot().pending.len() == 40)
    });
    rig.nudge();
    assert_eq!(rig.composer_rect(), before);
    let visible = |rig: &Rig, name: &str| {
        let node = rig
            .script
            .handler()
            .geometry()
            .iter()
            .find(|n| n.label() == name)
            .expect("queued item");
        let r = node.rect();
        let center = ev_draw::geom::Point::new(r.x + r.w * 0.5, r.y + r.h * 0.5);
        node.clip().contains(center).then_some((center.x, center.y))
    };
    let first = visible(&rig, "Queued item 0").expect("top of queue is visible");
    assert!(visible(&rig, "Queued item 39").is_none());
    rig.send(Event::Scroll(
        Scroll::new((0.0, -4000.0), ScrollUnit::Pixels).with_position(first),
    ));
    rig.pump();
    assert!(
        visible(&rig, "Queued item 39").is_some(),
        "last queued item reachable"
    );
    assert_eq!(rig.composer_rect(), before);
}

#[test]
fn queued_inputs_show_as_lines_and_remove_discards_one_and_the_line_stays_until_the_event() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    let before = rig.composer_rect();
    bus.append(&queue_input("q1", "write the docs", "queue"));
    rig.settle("the queued line", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().pending.len() == 1)
    });
    rig.pump();
    assert!(rig.center_of("Queued").is_some(), "the label");
    assert!(rig.center_of("write the docs").is_some(), "the text");
    assert_eq!(rig.composer_rect(), before, "with queued input");
    rig.click_label("Remove pending input");
    settle_sent(&mut rig, &bus, 1);
    assert_eq!(bus.sent(), [Command::Discard { input: "q1".into() }]);
    // the line stays, its button off, until the server's event arrives
    rig.settle("the removal shows", |desk| {
        desk.feed()
            .is_some_and(|f| f.snapshot().pending.iter().any(|p| p.removing))
    });
    rig.pump();
    assert!(rig.center_of("write the docs").is_some());
    assert!(rig.center_of("Removing pending input").is_some());
    rig.click_label("Removing pending input");
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(bus.sent().len(), 1, "a second click asks nothing");
    bus.append(
        r#"{"seq":12,"time":"2026-10-18T11:00:01Z","type":"discard","discard":{"input":"q1"}}"#,
    );
    rig.settle("the line is gone", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().pending.is_empty())
    });
    rig.pump();
    assert!(rig.center_of("write the docs").is_none());
    assert_eq!(rig.composer_rect(), before, "after discarding");
}

#[test]
fn narrow_voice_queue_keeps_prompts_distinct_and_remove_reachable() {
    use ev_draw::geom::Point;
    use ev_ui::Role;
    use serde_json::json;

    const COMMON: &str = "Check the builds on ";
    const LINUX: &str =
        "Check the builds on Linux, then summarize artifact and installation errors.";
    const MACOS: &str =
        "Check the builds on macOS, then summarize artifact and installation errors.";
    const STATUS: &str = "Queued · From Live Voice";

    let (mut rig, bus) = Rig::with_bus(&calm_session());
    rig.resize(640.0, 420.0);
    rig.desk().set_sidebar_open(true);
    rig.nudge();
    let records = [(11, "voice-linux", LINUX), (12, "voice-macos", MACOS)]
        .map(|(seq, id, human)| {
            json!({
                "seq": seq, "time": "2026-10-18T11:00:00Z", "type": "input",
                "input": {
                    "id": id, "text": "Delegated voice context", "mode": "queue",
                    "voice": { "request": id, "human": human },
                },
            })
            .to_string()
        })
        .join("\n");
    bus.append(&records);
    rig.settle("two voice inputs", |desk| {
        desk.feed()
            .is_some_and(|feed| feed.snapshot().pending.len() == 2)
    });
    rig.nudge();
    assert_eq!(
        rig.rects_of(STATUS).len(),
        2,
        "full accessible status for both rows"
    );

    let find_remove = |rig: &Rig, prompt: &str| {
        let geometry = rig.script.handler().geometry();
        let node = geometry
            .iter()
            .find(|n| n.label() == prompt)
            .expect("voice prompt");
        let (rect, clip) = (node.rect(), node.clip());
        let visible = (rect.x + rect.w).min(clip.x + clip.w) - rect.x.max(clip.x);
        // FixedShaper caption advances 0.6 × 11 points for these ASCII
        // glyphs. Budget for the first differing glyph and the ellipsis.
        let distinct_prefix = f32::from(u16::try_from(COMMON.len() + 2).unwrap()) * 0.6 * 11.0;
        assert!(
            visible + 0.5 >= distinct_prefix,
            "indistinguishable {prompt:?}: {visible}pt"
        );
        let y = rect.y + rect.h * 0.5;
        let remove = geometry
            .iter()
            .find(|n| {
                let r = n.rect();
                n.role() == Role::Button
                    && n.label() == "Remove pending input"
                    && y >= r.y
                    && y < r.y + r.h
            })
            .expect("the matching row's Remove");
        let (r, clip) = (remove.rect(), remove.clip());
        assert!(r.x >= clip.x - 0.5 && r.x + r.w <= clip.x + clip.w + 0.5);
        let center = Point::new(r.x + r.w * 0.5, r.y + r.h * 0.5);
        assert!(clip.contains(center), "Remove is reachable");
        center
    };
    let _ = find_remove(&rig, LINUX);
    let remove = find_remove(&rig, MACOS);
    rig.click(remove.x, remove.y);
    settle_sent(&mut rig, &bus, 1);
    assert_eq!(
        bus.sent(),
        [Command::Discard {
            input: "voice-macos".into()
        }]
    );
    assert_eq!(
        rig.rects_of(STATUS).len(),
        2,
        "a click alone does not remove the row"
    );

    bus.append(r#"{"seq":13,"time":"2026-10-18T11:00:01Z","type":"discard","discard":{"input":"voice-macos"}}"#);
    rig.settle("only the other voice input remains", |desk| {
        desk.feed().is_some_and(|feed| {
            let snap = feed.snapshot();
            snap.pending.len() == 1 && &*snap.pending[0].id == "voice-linux"
        })
    });
    rig.nudge();
    assert!(rig.center_of(MACOS).is_none());
    let _ = find_remove(&rig, LINUX);
}

#[test]
fn a_message_in_flight_is_a_sending_line_with_no_working_button() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    bus.hold(true);
    type_and_send(&mut rig, "slow one");
    rig.settle("the sending line", |desk| {
        desk.feed().is_some_and(|f| {
            f.snapshot()
                .pending
                .iter()
                .any(|p| !p.recorded && p.mine && &*p.text == "slow one")
        })
    });
    rig.pump();
    assert!(rig.center_of("Sending").is_some());
    assert!(
        rig.center_of("Input is still sending").is_some(),
        "its button says why it is off"
    );
    rig.click_label("Input is still sending");
    bus.hold(false);
    settle_sent(&mut rig, &bus, 1);
    assert!(
        bus.sent()
            .iter()
            .all(|c| !matches!(c, Command::Discard { .. })),
        "nothing discards an input the server has not recorded"
    );
}

#[test]
fn another_clients_control_turns_the_remove_button_off() {
    let (mut rig, bus) = Rig::with_control(&calm_session(), "terminal-1");
    bus.append(&queue_input("q1", "theirs", "steer"));
    rig.settle("the queued line", |desk| {
        desk.feed().is_some_and(|f| f.snapshot().pending.len() == 1)
    });
    rig.pump();
    assert!(
        rig.center_of("Take control first to remove pending input")
            .is_some()
    );
    rig.click_label("Take control first to remove pending input");
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(bus.sent(), [], "a discard never takes control");
}

fn staged(rig: &mut Rig) -> ev_desk::chrome::picker::Staged {
    rig.desk().feed().expect("feed").composer.staged.clone()
}

fn pick_effort(rig: &mut Rig, effort: &str) {
    // opening the picker asks for the lists; the menu shows when they come
    rig.cmd('l', code::L);
    rig.type_text("/effort ");
    rig.settle("the lists arrived", |desk| {
        desk.feed().is_some_and(|f| f.composer.models.is_some())
    });
    rig.pump();
    rig.click_label(effort);
    rig.pump();
}

#[test]
fn a_pick_sends_nothing_and_the_next_send_carries_configure_then_submit_once() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    pick_effort(&mut rig, "high");
    assert_eq!(staged(&mut rig).effort, "high");
    assert!(
        rig.center_of("Next message uses codex / m / high.")
            .is_some(),
        "the input confirms the next message's choice"
    );
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(bus.sent(), [], "a pick sends nothing");
    type_and_send(&mut rig, "with a new effort");
    settle_sent(&mut rig, &bus, 2);
    let sent = bus.sent();
    assert_eq!(
        sent[0],
        Command::Configure {
            provider: String::new(),
            model: String::new(),
            effort: "high".into()
        }
    );
    assert!(matches!(&sent[1], Command::PlanQueue { text, .. } if text == "with a new effort"));
    rig.settle("the pick is spent", |desk| {
        desk.feed().is_some_and(|f| f.composer.staged.is_empty())
    });
    // the next message carries no configure
    type_and_send(&mut rig, "and again");
    settle_sent(&mut rig, &bus, 3);
    std::thread::sleep(std::time::Duration::from_millis(50));
    let sent = bus.sent();
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert!(matches!(&sent[2], Command::PlanQueue { .. }));
}

#[test]
fn a_model_pick_names_its_provider_and_fixes_an_effort_it_lacks() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    rig.cmd('l', code::L);
    rig.type_text("/model ");
    rig.settle("the lists arrived", |desk| {
        desk.feed().is_some_and(|f| f.composer.models.is_some())
    });
    rig.pump();
    rig.click_label("claude / opus");
    rig.pump();
    let pick = staged(&mut rig);
    assert_eq!(
        (pick.provider.as_str(), pick.model.as_str()),
        ("claude", "opus")
    );
    assert_eq!(
        pick.effort, "low",
        "the session has no effort claude offers"
    );
    assert_eq!(bus.sent(), []);
    type_and_send(&mut rig, "hello");
    settle_sent(&mut rig, &bus, 2);
    assert_eq!(
        bus.sent()[0],
        Command::Configure {
            provider: "claude".into(),
            model: "opus".into(),
            effort: "low".into()
        }
    );
}

#[test]
fn a_failed_configure_does_not_submit_and_keeps_the_draft_and_the_pick() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    pick_effort(&mut rig, "medium");
    bus.refuse("that effort is not allowed");
    type_and_send(&mut rig, "keep me");
    settle_sent(&mut rig, &bus, 1);
    rig.settle("the error shows", |desk| {
        desk.feed().is_some_and(|f| f.composer.error().is_some())
    });
    std::thread::sleep(std::time::Duration::from_millis(50));
    let sent = bus.sent();
    assert_eq!(sent.len(), 1, "no submit followed: {sent:?}");
    assert!(matches!(sent[0], Command::Configure { .. }));
    let feed = rig.desk().feed().expect("feed");
    assert_eq!(feed.composer.field.text(), "keep me");
    assert_eq!(feed.composer.staged.effort, "medium", "the pick stays");
    assert!(
        feed.composer
            .error()
            .is_some_and(|e| e.contains("that effort is not allowed")),
        "{:?}",
        feed.composer.error()
    );
    // the retry configures again, then sends
    rig.enter(false);
    settle_sent(&mut rig, &bus, 3);
    assert!(matches!(bus.sent()[2], Command::PlanQueue { .. }));
}

#[test]
fn enter_without_text_sends_nothing_and_a_draft_can_be_sent() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    // empty: a click on Send asks nothing
    rig.cmd('l', code::L);
    rig.enter(false);
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(bus.sent(), []);
    rig.cmd('l', code::L);
    rig.type_text("by button");
    rig.pump();
    rig.cmd('l', code::L);
    rig.enter(false);
    settle_sent(&mut rig, &bus, 1);
    assert!(matches!(&bus.sent()[0], Command::PlanQueue { text, .. } if text == "by button"));
}

/// The left edge of the node with this label, from the frame on screen.
fn left_of(rig: &Rig, label: &str) -> Option<f32> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label)
        .map(|n| n.rect().x)
}

#[test]
fn the_closed_line_starts_at_the_reading_column_with_no_bar() {
    let closed = r#"{"seq":11,"time":"2026-10-18T10:07:00Z","type":"close"}"#;
    let (shut, _bus) = Rig::with_bus(&format!("{}\n{closed}", calm_session()));
    let (open, _bus) = Rig::with_bus(&calm_session());
    let line = left_of(&shut, "This session is closed").expect("the line");
    let column = left_of(&open, "Send a message, or / for commands").expect("the box");
    // the box hangs one reading bleed outside the column; the line is
    // text, on the column's edge
    assert!(
        (line - (column + 12.0)).abs() < 1.0,
        "the line starts on the box's text edge: {line} vs {column}"
    );
    // nothing is filled behind it: the composer's nodes carry no fill
    let geometry = shut.script.handler().geometry();
    let bar = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .any(|n| n.label() == "This session is closed" && n.rect().w > 400.0);
    assert!(!bar, "the label is its text's width, not a bar");
}

// A command's id can be read from the hub before the hub has published
// anything about it: that is "not known yet", not "finished".

/// Polls the hub's published outcomes until `id` has one that `want`
/// accepts; returns the snapshot.
fn published(
    rig: &mut Rig,
    key: &SessionKey,
    id: ev_live::RequestId,
    what: &str,
    want: impl Fn(Option<&ev_live::Outcome>) -> bool,
) -> std::sync::Arc<ev_live::Requests> {
    let requests = rig.desk().hub().requests();
    let started = std::time::Instant::now();
    loop {
        let snap = requests.load();
        if want(snap.outcome(key, id)) {
            return snap;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "waiting for {what}: {:?}",
            snap.outcome(key, id)
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// `command` is sent while the source holds commands, and the composer
/// follows its id (`track`) and is read (`followed`) at three moments:
/// with a snapshot of the hub from before the request, while the command
/// waits, and after it failed. The hub must then see the outcome
/// acknowledged: the composer read it once.
fn follow(
    command: Command,
    track: impl Fn(&mut Composer, ev_live::RequestId),
    followed: Option<fn(&Composer) -> bool>,
) -> Composer {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    let key = SessionKey::new("alpha", "fixture");
    bus.hold(true);
    bus.stall_stops(true);
    let before = rig.desk().hub().requests().load();
    let id = rig.desk().hub().request(&key, command);
    let mut composer = Composer::new("");
    track(&mut composer, id);
    composer.observe(rig.desk().hub(), &before, &key);
    assert!(
        followed.is_none_or(|f| f(&composer)),
        "an unpublished id is still followed"
    );
    let pending = published(&mut rig, &key, id, "it to wait", |o| {
        matches!(o, Some(ev_live::Outcome::Pending))
    });
    composer.observe(rig.desk().hub(), &pending, &key);
    assert!(
        followed.is_none_or(|f| f(&composer)),
        "a waiting id is still followed"
    );
    bus.refuse("boom");
    bus.stall_stops(false);
    bus.hold(false);
    let failed = published(&mut rig, &key, id, "it to fail", |o| {
        matches!(o, Some(ev_live::Outcome::Failed(_)))
    });
    composer.observe(rig.desk().hub(), &failed, &key);
    assert!(
        followed.is_none_or(|f| !f(&composer)),
        "a failed id is not followed"
    );
    published(&mut rig, &key, id, "the acknowledgement", |o| o.is_none());
    composer
}

#[test]
fn a_discard_the_hub_has_not_published_yet_stays_followed_until_it_fails() {
    // the fake source refuses a discard of an input it never recorded at
    // once; a stop that it holds stands in: the composer follows any id
    let composer = follow(
        Command::Interrupt {
            turn: String::new(),
            take_control: false,
        },
        |composer, id| {
            assert_eq!(composer.discard("i1", &["i1"], false), Discard::Dispatch);
            composer.discard_sent(id, "i1");
        },
        Some(|composer| composer.discarding("i1")),
    );
    assert_eq!(
        composer.error(),
        Some("Could not remove pending input: boom")
    );
}

#[test]
fn a_stop_the_hub_has_not_published_yet_keeps_reading_stopping() {
    let composer = follow(
        Command::Interrupt {
            turn: String::new(),
            take_control: false,
        },
        Composer::stop_sent,
        Some(Composer::is_stopping),
    );
    // the refusal is told, as the old viewer's "Could not stop the turn",
    // and the button is Stop again; `follow` saw the id acknowledged
    assert_eq!(composer.error(), Some("Could not stop the turn: boom"));
    assert!(!composer.is_stopping());
}

#[test]
fn a_stop_whose_outcome_the_hub_dropped_unread_says_the_result_is_unknown() {
    let (mut rig, bus) = Rig::with_bus(&calm_session());
    let key = SessionKey::new("alpha", "fixture");
    bus.hold(true);
    let id = rig.desk().hub().request(
        &key,
        Command::Interrupt {
            turn: String::new(),
            take_control: false,
        },
    );
    let mut composer = Composer::new("");
    composer.stop_sent(id);
    // the source holds the stop before the flood queues behind it, so the
    // flood is not refused for a full queue and the stop is the oldest
    bus.await_entered(1);
    flood(&mut rig, 64);
    // everything waits in the source, and the hub has said so
    let requests = rig.desk().hub().requests();
    let started = std::time::Instant::now();
    while requests.load().pending(&key) < 64 {
        assert!(started.elapsed() < std::time::Duration::from_secs(20));
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    bus.hold(false);
    hub_settles(&mut rig);
    let seen = rig.desk().hub().requests().load();
    composer.observe(rig.desk().hub(), &seen, &key);
    assert!(!composer.is_stopping(), "the button is Stop again");
    let error = composer.error().expect("the result is told");
    assert!(error.contains("unknown"), "{error}");
}

#[test]
fn a_loose_id_the_hub_has_not_published_yet_is_acknowledged_once() {
    // a loose id has no state of its own: the acknowledgement at the end
    // of `follow` is the proof that it was followed to its outcome
    follow(
        Command::Interrupt {
            turn: String::new(),
            take_control: false,
        },
        Composer::loose,
        None,
    );
}

#[test]
fn an_uncertain_retry_keeps_the_original_input_mode() {
    let (mut rig, bus) = Rig::with_bus(&head("idle", 4));
    bus.fail(ev_live::RequestError::Uncertain("response lost".into()));
    type_and_send(&mut rig, "important");
    settle_sent(&mut rig, &bus, 1);
    rig.settle("the uncertain result shows", |desk| {
        desk.feed().is_some_and(|f| f.composer.error().is_some())
    });
    rig.key(Key::Enter, Modifiers::META, code::RETURN);
    rig.pump();
    assert_eq!(
        bus.sent().len(),
        1,
        "a changed mode cannot retry an uncertain input"
    );
    // the pending-input snapshot moves the retry buttons below it
    rig.until_shown("Unconfirmed");
    rig.click_label("Retry steer");
    settle_sent(&mut rig, &bus, 2);
    let sent = bus.sent();
    let (
        Command::Steer {
            id: first,
            turn: first_turn,
            ..
        },
        Command::Steer {
            id: second,
            turn: second_turn,
            ..
        },
    ) = (&sent[0], &sent[1])
    else {
        panic!("submits")
    };
    assert_eq!(first, second);
    assert_eq!(first_turn, "t1");
    assert_eq!(first_turn, second_turn);
}

#[test]
fn an_uncertain_takeover_retry_never_claims_control_again() {
    let (mut rig, bus) = Rig::with_control(&live_idle(10), "terminal-1");
    rig.settle("control observed", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.other_controller().is_some())
    });
    bus.fail(ev_live::RequestError::Uncertain(
        "input response lost".into(),
    ));
    type_and_send(&mut rig, "important");
    rig.enter(false);
    settle_sent(&mut rig, &bus, 1);
    rig.settle("input uncertain", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.retry_id().is_some() && !f.composer.sending())
    });
    // The later pending-input snapshot moves the Retry buttons below it.
    rig.until_shown("Unconfirmed");
    rig.desk().feed().unwrap().composer.staged.effort = "high".into();
    rig.click_label("Retry queue");
    rig.click_label("Retry queue");
    settle_sent(&mut rig, &bus, 2);
    let sent = bus.sent();
    let [
        Command::PlanQueue {
            id: first,
            take_control: true,
            ..
        },
        Command::PlanQueue {
            id: second,
            take_control: false,
            ..
        },
    ] = sent.as_slice()
    else {
        panic!("expected one takeover followed by a non-taking retry: {sent:?}");
    };
    assert_eq!(first, second);
}

#[test]
fn a_failed_claim_does_not_start_the_guarded_input() {
    let (mut rig, bus) = Rig::with_control(&live_idle(10), "terminal-1");
    rig.settle("control observed", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.other_controller().is_some())
    });
    pick_effort(&mut rig, "high");
    bus.refuse("claim unavailable");
    type_and_send(&mut rig, "keep this message");
    assert!(rig.desk().feed().unwrap().composer.confirming());
    rig.enter(false);
    settle_sent(&mut rig, &bus, 1);
    rig.settle("claim failure", |desk| {
        desk.feed().is_some_and(|f| {
            f.composer
                .error()
                .is_some_and(|e| e.contains("claim unavailable"))
        })
    });
    assert_eq!(bus.sent(), [Command::Claim]);
    let feed = rig.desk().feed().unwrap();
    assert_eq!(feed.composer.field.text(), "keep this message");
    assert!(feed.composer.retry_id().is_some());
}

#[test]
fn confirmed_takeover_with_staged_settings_keeps_separate_setup() {
    let (mut rig, bus) = Rig::with_control(&live_idle(10), "terminal-1");
    rig.settle("control observed", |desk| {
        desk.feed()
            .is_some_and(|f| f.composer.other_controller().is_some())
    });
    pick_effort(&mut rig, "high");
    type_and_send(&mut rig, "configure first");
    rig.enter(false);
    settle_sent(&mut rig, &bus, 3);
    assert!(
        matches!(bus.sent().as_slice(), [Command::Claim, Command::Configure { effort, .. }, Command::PlanQueue { take_control: false, text, .. }] if effort == "high" && text == "configure first")
    );
}

#[test]
fn uncertain_input_mode_changes_never_create_a_new_request() {
    for (first_queue, accepted) in [(false, false), (false, true), (true, false), (true, true)] {
        let (mut rig, bus) = Rig::with_bus(&head("idle", 4));
        bus.fail(ev_live::RequestError::Uncertain("reply lost".into()));
        rig.cmd('l', code::L);
        rig.type_text("draft");
        if first_queue {
            rig.key(Key::Enter, Modifiers::META, code::RETURN);
        } else {
            rig.enter(false);
        }
        settle_sent(&mut rig, &bus, 1);
        rig.answers_consumed();
        // its row comes with a later snapshot and moves the buttons below
        rig.until_shown("Unconfirmed");
        let first = bus.sent()[0].clone();
        if accepted {
            let id = match &first {
                Command::Steer { id, .. } if !first_queue => id,
                Command::PlanQueue {
                    id,
                    expected_planning: false,
                    ..
                } if first_queue => id,
                _ => panic!("expected ordinary input: {first:?}"),
            };
            let mode = if first_queue { "queue" } else { "steer" };
            bus.append(&format!(r#"{{"seq":5,"time":"2026-10-18T10:00:01Z","type":"input","input":{{"id":"{id}","mode":"{mode}","text":"draft"}}}}"#));
            rig.settle("input recorded", |desk| {
                desk.feed().unwrap().facts().seq >= 5
            });
        }
        if first_queue {
            rig.enter(false);
        } else {
            rig.key(Key::Enter, Modifiers::META, code::RETURN);
        }
        rig.pump();
        assert_eq!(
            bus.sent().len(),
            1,
            "a different send mode must not replace an uncertain input"
        );
        let retry = if first_queue {
            "Retry queue"
        } else {
            "Retry steer"
        };
        // The refusal notice can move Retry on the pointer's first frame.
        let at = rig.center_of(retry).expect("retry button");
        rig.send(Event::Pointer(ev_host::Pointer::new(
            ev_host::PointerKind::Moved,
            (at.x, at.y),
        )));
        rig.pump();
        rig.click_label(retry);
        rig.pump();
        settle_sent(&mut rig, &bus, 2);
        assert_eq!(bus.sent()[1], first);
    }
}

#[test]
fn the_work_rail_ticks_at_a_deadline_without_advancing_input_time() {
    use ev_desk::theme::{icon::DOT, slots};
    use ev_draw::color::Paint;
    use std::time::Duration;

    let (mut rig, bus) = Rig::with_bus(&head("idle", 4));
    rig.until_shown("Working");
    let opacity = |rig: &Rig| {
        let (x, y, _, h) = rig.rect_of("Working").expect("work label");
        rig.script
            .handler()
            .presenter()
            .0
            .resolved()
            .find_map(|(i, slot)| {
                let r = i.rect();
                let left = r.x + slot.offset[0];
                let top = r.y + slot.offset[1];
                if i.glyph_slot().is_some()
                    || (r.w - DOT).abs() > 0.1
                    || (r.h - DOT).abs() > 0.1
                    || left + r.w > x
                    || top + r.h * 0.5 < y
                    || top + r.h * 0.5 > y + h
                {
                    return None;
                }
                match i.fill_paint() {
                    Paint::Indexed { index, alpha } if index.0 == slots::RUNNING => Some(alpha),
                    _ => None,
                }
            })
            .expect("the painted work dot")
    };
    common::rest::assert_rests(&mut rig, "the decorative dot");
    let before = opacity(&rig);
    let frames = rig.frames();
    assert_eq!(rig.pump(), 0, "state settling must not burn virtual time");
    assert_eq!(rig.frames(), frames);

    #[cfg(target_os = "macos")]
    let reduced =
        objc2_app_kit::NSWorkspace::sharedWorkspace().accessibilityDisplayShouldReduceMotion();
    #[cfg(not(target_os = "macos"))]
    let reduced = false;

    if !reduced {
        rig.script.advance(Duration::from_millis(700));
        assert!(rig.pump() > 0, "a future pulse deadline redraws");
        let during = opacity(&rig);
        rig.script.advance(Duration::from_millis(700));
        assert!(rig.pump() > 0, "the pulse keeps its future deadline");
        let after = opacity(&rig);
        assert!(
            before != during || during != after,
            "opacity changes over time"
        );
    }
    common::rest::assert_rests(&mut rig, "the decorative dot after a timer");

    let finished = calm_session();
    bus.append(&finished.lines().skip(4).collect::<Vec<_>>().join("\n"));
    rig.settle("turn ended", |desk| {
        desk.feed().is_some_and(|f| !f.facts().running)
    });
    rig.until_gone("Working");
    // A frame already due may still arrive. It must not renew the pulse.
    rig.script.advance(Duration::from_millis(40));
    rig.pump();
    common::rest::assert_rests(&mut rig, "the completed turn");
    let frames = rig.frames();
    rig.script.advance(Duration::from_millis(40));
    assert_eq!(rig.pump(), 0, "ended turns do not schedule another pulse");
    assert_eq!(rig.frames(), frames);
}
