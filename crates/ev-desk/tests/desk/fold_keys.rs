//! The feed's fold headings by keyboard (#1932): with the feed holding
//! the keyboard, Tab steps through the headings in view, Enter and Space
//! open and close the one it is on, and focus stays on the feed; past the
//! last heading, Tab hands the keyboard on.

use crate::common;

use common::Rig;
use common::events::two_groups;
use common::screen::{self, rows_where};
use ev_host::{Event, Key, Modifiers, Pointer, PointerKind, code};
use ev_live::RowBody;

const PROMPT: &str = "Read them., expanded";
const CLOSED: &str = "Read 2 files, collapsed";
const OPEN: &str = "Read 2 files, expanded";

/// Two turns, each of a prompt, a group of two reads and an answer.
fn rig() -> Rig {
    Rig::with_journal(&two_groups(2).text())
}

/// The first group: its place and id.
fn group(rig: &mut Rig) -> (usize, u64) {
    rows_where(rig, |b| matches!(b, RowBody::Group(_)))[0]
}

/// The label of the ring around the keyboard's heading, if one shows.
fn ring(rig: &Rig) -> Option<String> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .map(|n| n.label().to_owned())
        .find(|label| label.ends_with(", collapsed") || label.ends_with(", expanded"))
}

fn tab(rig: &mut Rig, back: bool) {
    let modifiers = if back {
        Modifiers::SHIFT
    } else {
        Modifiers::NONE
    };
    rig.key(Key::Tab, modifiers, code::TAB);
}

fn feed_node(rig: &mut Rig) -> Option<ev_ui::Id> {
    rig.script.handler().focused_node_id()
}

#[test]
fn answered_question_heading_announces_the_displayed_words() {
    let fixture = include_str!("../../../ev-protocol/tests/fixtures/question.jsonl")
        .lines()
        .take(10)
        .collect::<Vec<_>>()
        .join("\n");
    for (source, expected) in [
        (
            "See **the guide** [here](https://example.com)?",
            "See the guide here?, expanded",
        ),
        (
            "Which option:  \\n**React** or Vue?",
            "Which option: React or Vue?, expanded",
        ),
    ] {
        let journal = fixture.replace("Which framework?", source);
        let mut rig = Rig::with_journal(&journal);
        rig.desk().focus_feed();
        rig.nudge();
        let label = (0..6)
            .find_map(|_| {
                tab(&mut rig, false);
                ring(&rig)
                    .filter(|label| label.starts_with(expected.split_whitespace().next().unwrap()))
            })
            .expect("the question heading was reached");
        assert_eq!(label, expected);
    }
}

#[test]
fn tab_reaches_a_group_and_enter_opens_it_with_focus_kept() {
    let mut rig = rig();
    let call = rows_where(&mut rig, |b| matches!(b, RowBody::Tool(_)))[0].1;
    rig.desk().focus_feed();
    rig.nudge();
    let feed = feed_node(&mut rig).expect("the feed is on screen");
    assert_eq!(rig.script.handler().focused_node_id(), Some(feed));
    assert_eq!(ring(&rig), None, "no heading has the keyboard yet");

    // the turn's prompt folds its turn: the first stop
    tab(&mut rig, false);
    assert_eq!(ring(&rig).as_deref(), Some(PROMPT));
    tab(&mut rig, false);
    assert_eq!(ring(&rig).as_deref(), Some(CLOSED));
    let (_, group) = group(&mut rig);
    assert_eq!(
        screen::painted(&mut rig, group).texts[0].text,
        "Read 2 files"
    );
    assert_eq!(rig.script.handler().focused_node_id(), Some(feed));

    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    rig.nudge();
    assert!(
        screen::row(&mut rig, call).is_some(),
        "Enter opened the group"
    );
    assert_eq!(ring(&rig).as_deref(), Some(OPEN));
    assert_eq!(
        screen::painted(&mut rig, group).texts[0].text,
        "Read 2 files"
    );
    assert_eq!(rig.script.handler().focused_node_id(), Some(feed));

    rig.key(Key::Space, Modifiers::NONE, code::SPACE);
    rig.nudge();
    assert!(screen::row(&mut rig, call).is_none(), "Space closed it");
    assert_eq!(ring(&rig).as_deref(), Some(CLOSED));
    assert!(
        rig.desk().feed().unwrap().composer.field.text().is_empty(),
        "the keys did not reach the message box"
    );

    // the next stop is another heading of the feed, not the group
    tab(&mut rig, false);
    assert_eq!(ring(&rig).as_deref(), Some("And these., expanded"));
    // Shift-Tab comes back, and past the first heading leaves the feed
    tab(&mut rig, true);
    assert_eq!(ring(&rig).as_deref(), Some(CLOSED));
    tab(&mut rig, true);
    tab(&mut rig, true);
    rig.nudge();
    assert_eq!(ring(&rig), None);
    assert_ne!(rig.script.handler().focused_node_id(), Some(feed));
}

#[test]
fn a_heading_a_closed_fold_hides_hands_the_keyboard_to_that_fold() {
    let mut rig = rig();
    let group = group(&mut rig);
    rig.desk().focus_feed();
    rig.nudge();
    // the prompt, the group (opened), then its first call
    tab(&mut rig, false);
    tab(&mut rig, false);
    assert_eq!(ring(&rig).as_deref(), Some(CLOSED));
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    rig.nudge();
    tab(&mut rig, false);
    let call = ring(&rig).expect("a call after the group");
    assert!(
        call.starts_with("Read") && call.contains("file-1"),
        "{call}"
    );
    rig.desk().toggle_fold(group.0).expect("close the group");
    rig.nudge();
    assert_eq!(ring(&rig).as_deref(), Some(CLOSED));
}

fn commentary_rig(title: &str) -> Rig {
    use common::events::Journal;
    use serde_json::json;

    let mut j = Journal::new(json!({"incarnation":"commentary-fixture"}));
    j.push(0, "input", json!({"id":"i","text":"go","mode":"queue"}));
    j.push(0, "turn.start", json!({"id":"t"}));
    j.push(0, "message", json!({"role":"user","text":"go","input":"i"}));
    j.push(
        1,
        "message",
        json!({"role":"assistant","phase":"commentary","text":title,"tool_calls":[
            {"id":"a","name":"shell","arguments":{"command":"git status --short"}}
        ]}),
    );
    j.push(
        2,
        "message",
        json!({"role":"tool","tool_call_id":"a","text":"broken","failed":true}),
    );
    j.push(
        3,
        "message",
        json!({"role":"assistant","text":"The final answer."}),
    );
    j.push(4, "turn.end", json!({"id":"t","status":"done"}));
    Rig::with_journal(&j.text())
}

fn assert_hover_copy(rig: &mut Rig, id: u64, expected: &str) {
    let rect = screen::painted(rig, id).rect;
    rig.desk().focus_feed();
    rig.send(Event::Pointer(Pointer::new(
        PointerKind::Moved,
        (rect.x + rect.w / 2.0, rect.y + rect.h / 2.0),
    )));
    rig.pump();
    rig.key(Key::char('c'), Modifiers::META, code::C);
    assert_eq!(rig.script.host().clipboard.as_deref(), Some(expected));
}

#[test]
fn thought_summary_supplies_the_focus_and_hover_copy_text() {
    use common::events::Journal;
    use serde_json::json;

    let title = "Preparing the commit";
    let mut j = Journal::new(json!({}));
    j.push(0, "input", json!({"id":"i","text":"go","mode":"queue"}));
    j.push(0, "turn.start", json!({"id":"t"}));
    j.push(0, "message", json!({"role":"user","text":"go","input":"i"}));
    j.push(
        1,
        "thinking",
        json!({"op":"delta","turn":"t","segment":"s","delta":title}),
    );
    j.push(4, "thinking", json!({"op":"end","turn":"t","segment":"s","duration_ms":3200,"truncated":false,"interrupted":false}));
    j.push(
        4,
        "reasoning",
        json!({"turn":"t","duration_ms":3200,"text":title}),
    );
    let mut rig = Rig::with_journal(&j.text());
    let id = rows_where(&mut rig, |b| matches!(b, RowBody::Thinking(_)))[0].1;
    assert_eq!(screen::painted(&mut rig, id).line(), title);
    rig.desk().focus_feed();
    rig.nudge();
    tab(&mut rig, false);
    tab(&mut rig, false);
    assert_eq!(
        ring(&rig).as_deref(),
        Some("Preparing the commit, collapsed")
    );
    assert_hover_copy(&mut rig, id, title);
}

#[test]
fn copying_an_expanded_group_header_uses_its_commentary_title() {
    let title = "Check the checkout.";
    let mut rig = commentary_rig(title);
    let (index, id) = group(&mut rig);
    assert_eq!(rig.desk().feed().unwrap().fold_open(index), Some(true));
    assert_eq!(screen::painted(&mut rig, id).texts[0].text, title);
    assert_hover_copy(&mut rig, id, title);
}

#[test]
fn copying_a_group_without_commentary_uses_its_activity_title() {
    let mut rig = rig();
    let (_, id) = group(&mut rig);
    assert_hover_copy(&mut rig, id, "Read 2 files");
}

#[test]
fn commentary_with_no_displayable_title_uses_the_activity_summary() {
    let mut rig = commentary_rig("```");
    let (index, id) = group(&mut rig);
    rig.desk().focus_feed();
    rig.nudge();
    tab(&mut rig, false);
    tab(&mut rig, false);
    for state in ["expanded", "collapsed"] {
        let header = screen::painted(&mut rig, id);
        assert_eq!(header.texts[0].text, "Ran a command");
        assert_eq!(ring(&rig), Some(format!("Ran a command, {state}")));
        if state == "expanded" {
            rig.desk().toggle_fold(index).expect("close the group");
            rig.nudge();
        }
    }
    assert_hover_copy(&mut rig, id, "Ran a command");
}

#[test]
fn commentary_titles_the_group_both_open_and_closed() {
    let title = "Check the checkout.";
    let mut rig = commentary_rig(title);
    let (_, group) = group(&mut rig);
    let call = rows_where(&mut rig, |b| matches!(b, RowBody::Tool(_)))[0].1;
    rig.desk().focus_feed();
    rig.nudge();
    tab(&mut rig, false);
    tab(&mut rig, false);

    for (open, state) in [(true, "expanded"), (false, "collapsed"), (true, "expanded")] {
        let header = screen::painted(&mut rig, group);
        assert_eq!(header.texts[0].text, title, "{state}");
        assert_eq!(ring(&rig), Some(format!("{title}, {state}")));
        assert_eq!(screen::row(&mut rig, call).is_some(), open);
        if open {
            assert!(screen::painted(&mut rig, call).has("git status --short"));
        }
        assert!(header.has("1 call failed"), "{}", header.line());
        let shown = screen::shown(&mut rig);
        assert_eq!(shown.iter().filter(|r| r.has(title)).count(), 1);
        assert!(shown.iter().any(|r| r.has("The final answer.")));
        rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
        rig.nudge();
    }
}

#[test]
fn inline_code_commentary_appears_once_in_the_heading() {
    let title = "I’ll check how defer, resolve, and GitHub batching actually schedule calls.";
    let mut rig = commentary_rig(
        "I’ll check how `defer`, `resolve`, and GitHub batching actually schedule calls.\n\nThen compare the remote.",
    );
    rig.resize(1280.0, 800.0);
    let (_, header) = group(&mut rig);
    for open in [true, false, true] {
        let shown = screen::shown(&mut rig);
        let displayed = if open {
            title
        } else {
            "I’ll check how defer, resolve,"
        };
        assert_eq!(
            shown.iter().filter(|row| row.has(displayed)).count(),
            1,
            "open={open}: {shown:?}"
        );
        assert!(screen::painted(&mut rig, header).has(displayed));
        assert_eq!(
            shown.iter().any(|row| row.has("Then compare the remote.")),
            open
        );
        assert_eq!(shown.iter().any(|row| row.has("git status --short")), open);
        screen::click_on(&mut rig, header, ev_desk::feed::hit::Hit::Fold);
    }
}

#[test]
fn selection_copies_formatted_commentary_once_across_rows() {
    let mut rig = commentary_rig("Check the `checkout`.\n\nThen compare the remote.");
    let (_, header) = group(&mut rig);
    let continuation = screen::shown(&mut rig)
        .into_iter()
        .find(|row| row.has("Then compare the remote."))
        .expect("painted continuation")
        .id;
    let (start, word_end, end) = {
        let surface = rig.desk().feed().unwrap().view().surface();
        let point = |id, byte| {
            let row = surface.shown_rows().find(|row| row.id == id).unwrap();
            common::text_point(&row, byte)
        };
        (
            point(header, 10),
            point(header, 18),
            point(continuation, 24),
        )
    };
    for (end, expected) in [
        (word_end, "checkout"),
        (end, "checkout.\nThen compare the remote."),
    ] {
        rig.drag_text(start, end);
        rig.cmd('c', code::C);
        assert_eq!(rig.script.host().clipboard.as_deref(), Some(expected));
    }
}

#[test]
fn selection_copies_plain_commentary_once_across_rows() {
    let mut rig = commentary_rig("Check the checkout.");
    rig.resize(1280.0, 900.0);
    let prompt = rows_where(
        &mut rig,
        |body| matches!(body, RowBody::Text(block) if &*block.text == "go"),
    )[0]
    .1;
    let answer = rows_where(
        &mut rig,
        |body| matches!(body, RowBody::Text(block) if &*block.text == "The final answer."),
    )[0]
    .1;
    let (start, end) = {
        let surface = rig.desk().feed().unwrap().view().surface();
        let point = |id, byte| {
            let row = surface.shown_rows().find(|row| row.id == id).unwrap();
            common::text_point(&row, byte)
        };
        (point(prompt, 0), point(answer, 17))
    };
    rig.drag_text(start, end);
    rig.cmd('c', code::C);
    assert_eq!(
        rig.script.host().clipboard.as_deref(),
        Some("go\nCheck the checkout.\nThe final answer.")
    );
}

#[test]
fn an_expanded_plain_note_wraps_once_and_folds_to_a_preview() {
    use ev_desk::feed::hit::Hit;
    let title = "Check the checkout and compare it with the remote before making any changes.";
    let mut rig = commentary_rig(title);
    rig.resize(640.0, 800.0);
    let (_, group) = group(&mut rig);
    for open in [true, false, true] {
        let header = screen::painted(&mut rig, group);
        assert_eq!(header.has(title), open);
        assert_eq!(
            screen::shown(&mut rig)
                .iter()
                .filter(|r| r.has("any changes."))
                .count(),
            usize::from(open)
        );
        assert!(header.has("1 call failed"));
        assert!(!header.texts.iter().any(|t| t.text == "1 call"));
        screen::click_on(&mut rig, group, Hit::Fold);
    }
    assert_hover_copy(&mut rig, group, title);
}

#[test]
fn expanded_commentary_opens_its_own_recorded_message() {
    let mut rig = commentary_rig("Check the **checkout**.");
    let (_, id) = group(&mut rig);
    rig.message_menu(id);
    rig.click_label("Show in Transcript");
    rig.settle("journal loaded", |d| d.transcript_loaded());
    assert_eq!(rig.desk().views().transcript().unwrap().picked(), Some(5));
}

#[test]
fn continuation_of_recorded_commentary_selects_its_exact_journal_event() {
    let mut rig = commentary_rig("Check the **checkout**.\n\nThen compare the remote.");
    let (_, id) = rows_where(
        &mut rig,
        |b| matches!(b, RowBody::Text(t) if &*t.text == "Then compare the remote."),
    )[0];
    rig.message_menu(id);
    assert!(
        rig.center_of("Show in Transcript").is_some(),
        "commentary continuation has no transcript action"
    );
    assert!(rig.center_of("Copy Answer").is_none());
    rig.click_label("Show in Transcript");
    rig.settle("journal loaded", |d| d.transcript_loaded());
    assert_eq!(rig.desk().views().transcript().unwrap().picked(), Some(5));
}

#[test]
fn expansion_keeps_notes_the_title_cannot_show_in_full() {
    use ev_desk::feed::hit::Hit;
    use ev_live::row::model::Role;

    let long = format!("{} final detail", "Check the checkout. ".repeat(8));

    for (note, ending, width, copied) in [
        (long.as_str(), "final detail", 1000.0, long.as_str()),
        (
            "Check the [checkout](https://example.com).",
            "checkout",
            1000.0,
            "Check the checkout.",
        ),
    ] {
        let mut rig = commentary_rig(note);
        rig.resize(width, 800.0);
        let (_, group) = group(&mut rig);
        let lead = rows_where(
            &mut rig,
            |b| matches!(b, RowBody::Text(t) if t.role == Role::Note),
        )[0]
        .1;
        let title = screen::painted(&mut rig, group).texts[0].text.clone();
        assert!(screen::painted(&mut rig, lead).has(ending));
        screen::click_on(&mut rig, group, Hit::Fold);
        assert!(screen::row(&mut rig, lead).is_none());
        screen::click_on(&mut rig, group, Hit::Fold);
        assert_eq!(screen::painted(&mut rig, group).texts[0].text, title);
        assert!(screen::painted(&mut rig, lead).has(ending));
        assert_hover_copy(&mut rig, lead, copied);
    }
}

#[test]
fn a_focused_commentary_group_keeps_its_fold_when_a_call_fails() {
    use common::events::Journal;
    use serde_json::json;

    let mut j = Journal::new(json!({}));
    j.push(0, "input", json!({"id":"i","text":"go","mode":"queue"}));
    j.push(0, "turn.start", json!({"id":"t"}));
    j.push(0, "message", json!({"role":"user","text":"go","input":"i"}));
    j.push(
        1,
        "message",
        json!({"role":"assistant","phase":"commentary","text":"Check the config.","tool_calls":[
            {"id":"a","name":"read_file","arguments":{"path":"config"}},
            {"id":"b","name":"read_file","arguments":{"path":"log"}}
        ]}),
    );
    let (mut rig, bus) = Rig::with_bus(&j.text());
    rig.desk().focus_feed();
    rig.nudge();
    tab(&mut rig, false);
    tab(&mut rig, false);
    assert_eq!(ring(&rig).as_deref(), Some("Read 2 files, collapsed"));
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    rig.nudge();
    tab(&mut rig, false);
    assert_eq!(ring(&rig).as_deref(), Some("Check the config., expanded"));
    let group = rows_where(&mut rig, |b| matches!(b, RowBody::Group(_)))[1].1;

    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    rig.nudge();
    assert_eq!(ring(&rig).as_deref(), Some("Check the config., collapsed"));

    j.push(
        2,
        "message",
        json!({"role":"tool","tool_call_id":"b","text":"not found","failed":true}),
    );
    bus.append(j.text().lines().last().unwrap());
    rig.settle("the group reports its failed call", |desk| {
        desk.feed().is_some_and(|feed| {
            feed.snapshot().rows.iter().filter(|row| {
                matches!(&*row.body, RowBody::Group(head) if head.calls == 2 && head.failed == 1)
            }).count() == 2
        })
    });
    rig.nudge();
    assert_eq!(
        rows_where(&mut rig, |b| matches!(b, RowBody::Group(_)))[1].1,
        group
    );
    assert_eq!(ring(&rig).as_deref(), Some("Check the config., collapsed"));
    assert!(screen::painted(&mut rig, group).has("1 call failed"));
}

#[test]
fn escape_takes_the_keyboard_off_the_heading_back_to_the_feed() {
    let mut rig = rig();
    rig.desk().focus_feed();
    rig.nudge();
    let feed = feed_node(&mut rig).expect("the feed is on screen");
    tab(&mut rig, false);
    assert!(ring(&rig).is_some());
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    rig.nudge();
    assert_eq!(ring(&rig), None);
    assert_eq!(rig.script.handler().focused_node_id(), Some(feed));
    assert!(!rig.desk().feed().unwrap().has_fold_focus());
}

fn press(key: Key, hardware: u16) -> ev_host::Event {
    ev_host::Event::Key(
        ev_host::KeyEvent::new(ev_host::KeyState::Down, key)
            .with_modifiers(Modifiers::NONE)
            .with_code(hardware),
    )
}

#[test]
fn keys_in_one_frame_act_in_the_order_pressed() {
    let (tab_key, enter) = ((Key::Tab, code::TAB), (Key::Enter, code::RETURN));
    let mut rig = rig();
    rig.desk().focus_feed();
    rig.nudge();
    // from no heading, Tab Tab Enter in one frame opens the heading the
    // second Tab reached: the group
    for (key, hardware) in [tab_key, tab_key, enter] {
        rig.send(press(key, hardware));
    }
    rig.pump();
    rig.nudge();
    assert_eq!(ring(&rig).as_deref(), Some(OPEN));
    // three Enters then Tab: three toggles of the group, then the step
    for (key, hardware) in [enter, enter, enter, tab_key] {
        rig.send(press(key, hardware));
    }
    rig.pump();
    rig.nudge();
    let group = group(&mut rig).0;
    assert_eq!(rig.desk().feed().unwrap().fold_open(group), Some(false));
    assert_eq!(ring(&rig).as_deref(), Some("And these., expanded"));
}

#[test]
fn a_heading_scrolled_out_of_view_lets_the_keyboard_go() {
    let mut rig = Rig::with_journal(&two_groups(256).text());
    let group = group(&mut rig).0;
    rig.desk().focus_feed();
    rig.nudge();
    for _ in 0..4 {
        if ring(&rig).is_some_and(|r| r.starts_with("Read 256 files")) {
            break;
        }
        tab(&mut rig, false);
    }
    assert!(ring(&rig).is_some_and(|r| r.starts_with("Read 256 files")));
    rig.key(Key::Enter, Modifiers::NONE, code::RETURN);
    rig.nudge();
    let open = |rig: &mut Rig| rig.desk().feed().unwrap().fold_open(group);
    assert_eq!(open(&mut rig), Some(true));
    // its 256 calls push it out of view
    rig.desk()
        .feed()
        .unwrap()
        .view()
        .surface_mut()
        .scroll_to(ev_ui::surface::Anchor::Tail);
    rig.nudge();
    rig.nudge();
    assert_eq!(ring(&rig), None, "no ring for a heading out of view");
    rig.key(Key::Space, Modifiers::NONE, code::SPACE);
    rig.nudge();
    assert_eq!(
        open(&mut rig),
        Some(true),
        "Space did not fold an unseen row"
    );
}

#[test]
fn enter_then_a_letter_in_one_frame_toggles_then_types() {
    let tab_key = (Key::Tab, code::TAB);
    let mut rig = rig();
    rig.desk().focus_feed();
    rig.nudge();
    for (key, hardware) in [tab_key, tab_key] {
        rig.send(press(key, hardware));
    }
    rig.pump();
    rig.nudge();
    assert_eq!(ring(&rig).as_deref(), Some(CLOSED));
    // Enter on the group, then `x`, before one frame: the toggle happens,
    // then the box takes the keyboard and the letter
    rig.send(press(Key::Enter, code::RETURN));
    let mut x = ev_host::KeyEvent::new(ev_host::KeyState::Down, Key::char('x')).with_code(code::X);
    x.text = Some("x".into());
    rig.send(ev_host::Event::Key(x));
    rig.pump();
    rig.nudge();
    let group = group(&mut rig).0;
    assert_eq!(rig.desk().feed().unwrap().fold_open(group), Some(true));
    assert_eq!(rig.desk().feed().unwrap().composer.field.text(), "x");
}
