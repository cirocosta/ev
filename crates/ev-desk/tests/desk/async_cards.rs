//! Nonblocking question cards in the feed (#1890): a card arrives without
//! taking the keyboard, Later folds it and a reply still goes after the
//! turn moved on, and a reply whose answer was lost is sent again with
//! the same operation id once the session reconnects.

use ev_desk::feed::hit::{CardAct, Hit};
use ev_desk::keys;
use ev_host::{Event, Key, KeyEvent, KeyState};
use ev_live::{Command, RequestError, Signal};
use ev_protocol::async_question::{Action, Status};
use serde_json::json;

use crate::common::async_cards::{CARD, Cards, detail, kept};
use crate::common::screen;

#[test]
fn a_card_arrives_in_the_feed_without_taking_the_keyboard() {
    let dir = tempfile::tempdir().expect("records");
    let mut h = Cards::new(dir.path());
    h.rig.desk().focus_composer();
    h.rig.nudge();
    h.rig.ready();
    h.rig.type_text("keep ");
    h.post();
    assert_eq!(h.rig.desk().feed().unwrap().snapshot().questions_waiting, 1);
    h.rig.type_text("typing");
    assert_eq!(
        h.rig.desk().feed().unwrap().composer.field.text(),
        "keep typing",
        "the card took no key"
    );
    // the composer stayed the message box: no panel replaced it
    assert!(h.rig.desk().feed().unwrap().composer.replying.is_none());
    let row = h.row();
    let shown = screen::painted(&mut h.rig, row);
    assert!(shown.has("Who reads it?"), "{}", shown.line());
    assert!(shown.has("Reply") && shown.has("Later"), "{}", shown.line());
}

#[test]
fn later_folds_a_card_and_a_reply_still_goes_after_the_turn_ended() {
    let dir = tempfile::tempdir().expect("records");
    let mut h = Cards::new(dir.path());
    h.post();
    h.publish(
        "message",
        "message",
        json!({"role": "tool", "tool_call_id": "c", "text": "posted"}),
    );
    h.publish("turn.end", "turn_end", json!({"id": "t", "status": "done"}));
    let row = h.row();
    screen::click_on(&mut h.rig, row, Hit::Card(CardAct::Later));
    h.rig.nudge();
    let folded = screen::painted(&mut h.rig, row);
    assert!(folded.has("Question put away"), "{}", folded.line());
    assert!(!folded.has("Reply"), "{}", folded.line());
    assert_eq!(h.rig.desk().feed().unwrap().snapshot().questions_waiting, 1);
    screen::click_on(&mut h.rig, row, Hit::Card(CardAct::Show));
    h.rig.nudge();
    let (gate, request) = h.reply();
    assert_eq!(
        request.action,
        Action::Reply {
            answers: vec![ev_protocol::Reply {
                options: vec![1],
                text: String::new()
            }]
        }
    );
    assert_eq!(request.target, detail(Status::Open).target);
    assert!(!request.take_control);
    // kept before it left
    assert_eq!(kept(dir.path()).len(), 1);
    h.finish(gate, Ok(()));
    assert!(kept(dir.path()).is_empty(), "a settled reply is not kept");
    h.publish(
        "question.async",
        "async_question",
        json!({"kind": "operation", "question": CARD, "operation_id": request.operation_id,
            "action": {"action": "reply", "answers": [{"options": [1]}]},
            "input": "0123456789abcdef0123456789abcdee"}),
    );
    let replied = screen::painted(&mut h.rig, row);
    assert!(replied.has("Reply sent"), "{}", replied.line());
    assert!(replied.has("Maintainers"), "{}", replied.line());
}

#[test]
fn a_refused_reply_keeps_the_typed_answer_until_accepted() {
    let dir = tempfile::tempdir().expect("records");
    let mut h = Cards::new(dir.path());
    h.post();
    let row = h.row();
    screen::click_on(&mut h.rig, row, Hit::Card(CardAct::Reply));
    h.rig
        .click_label("Write an answer or add detail to your choice");
    h.rig.type_text("the release team");
    h.rig.click_label("Send answer");
    let gate = h.next();
    let Command::QuestionOperation(request) = &gate.command else {
        panic!("not a card operation: {:?}", gate.command);
    };
    assert_eq!(
        request.action,
        Action::Reply {
            answers: vec![ev_protocol::Reply {
                options: vec![],
                text: "the release team".into(),
            }],
        }
    );
    h.finish(gate, Err(RequestError::new("reply refused")));
    let shown = screen::painted(&mut h.rig, row);
    assert!(shown.has("reply refused"), "{}", shown.line());
    assert!(
        h.rig.desk().feed().unwrap().composer.has_local_work(),
        "the tab is not evicted with the kept words"
    );

    screen::click_on(&mut h.rig, row, Hit::Card(CardAct::Reply));
    assert_eq!(
        h.rig.desk().feed().unwrap().composer.form.field.text(),
        "the release team",
        "Reply must reopen with the unsent words"
    );
    h.rig.click_label("Message mode");
    screen::click_on(&mut h.rig, row, Hit::Card(CardAct::Reply));
    assert_eq!(
        h.rig.desk().feed().unwrap().composer.form.field.text(),
        "the release team",
        "putting the panel away must not discard a refused reply"
    );
    h.rig.click_label("Send answer");
    let gate = h.next();
    h.finish(gate, Ok(()));
    // The test has not published the receipt to the feed yet.
    screen::click_on(&mut h.rig, row, Hit::Card(CardAct::Reply));
    assert_eq!(h.rig.desk().feed().unwrap().composer.form.field.text(), "");
}

#[test]
fn sending_after_someone_else_replies_returns_the_words_to_the_box() {
    let dir = tempfile::tempdir().expect("records");
    let mut h = Cards::new(dir.path());
    h.rig.cmd('l', ev_host::code::L);
    h.rig.type_text("existing draft");
    h.post();
    let row = h.row();
    screen::click_on(&mut h.rig, row, Hit::Card(CardAct::Reply));
    h.rig
        .click_label("Write an answer or add detail to your choice");
    h.rig.type_text("the release team");

    *h.status.lock().unwrap() = Status::ReplyQueued;
    h.publish(
        "question.async",
        "async_question",
        json!({"kind": "operation", "question": CARD,
            "operation_id": "0123456789abcdef0123456789abcdef",
            "action": {"action": "reply", "answers": [{"options": [1]}]},
            "input": "0123456789abcdef0123456789abcdee"}),
    );
    h.rig.click_label("Send answer");
    h.settle();
    let shown = screen::painted(&mut h.rig, row);
    assert!(shown.has("Nothing was sent"), "{}", shown.line());
    assert_eq!(h.rig.composer_text(), "the release team\nexisting draft");
}

#[test]
fn a_kept_reply_goes_with_the_card_that_no_longer_takes_one() {
    let dir = tempfile::tempdir().expect("records");
    let mut h = Cards::new(dir.path());
    h.post();
    let row = h.row();
    screen::click_on(&mut h.rig, row, Hit::Card(CardAct::Reply));
    h.rig
        .click_label("Write an answer or add detail to your choice");
    h.rig.type_text("the release team");
    h.rig.click_label("Send answer");
    let gate = h.next();
    h.finish(gate, Err(RequestError::new("reply refused")));
    assert!(h.rig.desk().feed().unwrap().composer.has_local_work());
    // another client answers the card
    h.publish(
        "question.async",
        "async_question",
        json!({"kind": "operation", "question": CARD,
            "operation_id": "0123456789abcdef0123456789abcdef",
            "action": {"action": "reply", "answers": [{"options": [1]}]},
            "input": "0123456789abcdef0123456789abcdee"}),
    );
    let feed = h.rig.desk().feed().unwrap();
    assert_eq!(feed.snapshot().questions_waiting, 0);
    assert!(
        !feed.composer.has_local_work(),
        "nothing can show the words"
    );
}

#[test]
fn a_lost_reply_goes_again_with_its_operation_id_after_a_reconnect() {
    let dir = tempfile::tempdir().expect("records");
    let mut h = Cards::new(dir.path());
    h.post();
    let (gate, first) = h.reply();
    h.finish(
        gate,
        Err(RequestError::Uncertain("connection reset".into())),
    );
    let row = h.row();
    let lost = screen::painted(&mut h.rig, row);
    assert!(lost.has("Try again"), "{}", lost.line());
    assert_eq!(
        kept(dir.path())[0].request,
        first,
        "the lost reply stays kept"
    );
    // the owner admitted it meanwhile: a fresh reply would be refused
    *h.status.lock().unwrap() = Status::ReplyQueued;
    h.send(Signal::Lost("cut".into()));
    h.notifications
        .until(&mut h.rig, "the follow drops", |desk| {
            desk.feed()
                .is_some_and(|f| !matches!(f.snapshot().status, ev_live::Status::Live))
        });
    h.send(Signal::Connected);
    let live = json!({"seq":0,"time":"2026-10-18T10:00:02Z","type":"live",
        "live":{"controller":"","status":{"activity":""}}});
    h.send(Signal::Event(Box::new(
        serde_json::from_value(live).expect("live"),
    )));
    let gate = h.next();
    let Command::QuestionOperation(again) = &gate.command else {
        panic!("not a card operation: {:?}", gate.command);
    };
    assert_eq!(
        **again, first,
        "the same operation, so the owner keeps one receipt"
    );
    h.finish(gate, Ok(()));
    assert_eq!(kept(dir.path()).len(), 0, "settled");
    assert!(h.entered.try_recv().is_err(), "no other operation was sent");
}

#[test]
fn a_reply_before_the_saved_operations_load_reuses_the_recovered_one() {
    let dir = tempfile::tempdir().expect("records");
    let mut h = Cards::new(dir.path());
    h.post();
    // a past launch left a reply whose outcome is unknown
    let recovered = ev_protocol::async_question::Request {
        target: detail(Status::Open).target,
        operation_id: "abababababababababababababababab".into(),
        action: Action::Reply {
            answers: vec![ev_protocol::Reply {
                options: vec![0],
                text: String::new(),
            }],
        },
        take_control: false,
    };
    ev_desk::record::CardOperation::new("alpha", recovered.clone())
        .save(&dir.path().join("view-question-operations"))
        .expect("saved");
    let release = h.rig.desk().hold_question_files();
    h.rig.desk().reload_questions();
    // the reader replies while the saved operations are still being read
    h.send_reply();
    h.settle();
    release.send(()).expect("load waits");
    let gate = h.next();
    let Command::QuestionOperation(sent) = &gate.command else {
        panic!("not a card operation: {:?}", gate.command);
    };
    assert_eq!(**sent, recovered, "the recovered operation, not a new id");
    h.finish(gate, Ok(()));
    h.settle();
    assert!(
        h.entered.try_recv().is_err(),
        "no new operation for the card"
    );
}

#[test]
fn a_settled_reply_never_removes_a_newer_operation_of_its_card() {
    let dir = tempfile::tempdir().expect("records");
    let mut h = Cards::new(dir.path());
    h.post();
    let release = h.rig.desk().hold_question_files();
    let (gate, first) = h.reply();
    // accepted: its file is removed by a worker that the test holds
    h.finish(gate, Ok(()));
    // the card still reads open; another reply for it, if the card offers one
    let row = h.row();
    screen::reveal(&mut h.rig, row);
    if screen::hit_point(&mut h.rig, row, Hit::Card(CardAct::Reply)).is_some() {
        h.send_reply();
        h.settle();
    }
    release.send(()).expect("settlement waits");
    h.settle();
    let outstanding: Vec<_> = std::iter::from_fn(|| h.entered.try_recv().ok())
        .map(|gate| match gate.command {
            Command::QuestionOperation(request) => *request,
            other => panic!("not a card operation: {other:?}"),
        })
        .collect();
    let on_disk: Vec<_> = kept(dir.path()).into_iter().map(|op| op.request).collect();
    assert!(!on_disk.contains(&first), "the settled reply is removed");
    // what is still on its way stays kept, so a restart can send it again
    assert_eq!(on_disk, outstanding);
}

#[test]
fn settling_a_reply_in_a_long_feed_walks_no_rows() {
    let dir = tempfile::tempdir().expect("records");
    let mut h = Cards::with_history(dir.path(), 300);
    h.post();
    let rows = h.rig.desk().feed().unwrap().snapshot().rows.len();
    assert!(rows > 1000, "a long feed: {rows} rows");
    let (gate, _) = h.reply();
    let before = ev_desk::card_rows_visited();
    h.finish(gate, Ok(()));
    h.settle();
    let walked = ev_desk::card_rows_visited() - before;
    assert_eq!(
        walked, 0,
        "settling one card walked {walked} of {rows} rows"
    );
}

#[test]
fn a_held_send_press_cannot_answer_a_different_question() {
    use ev_host::{Button, Event, Pointer, PointerKind};
    let dir = tempfile::tempdir().expect("records");
    let mut h = Cards::new(dir.path());
    h.post();
    let row = h.row();
    screen::click_on(&mut h.rig, row, Hit::Card(CardAct::Reply));
    h.rig.click_label("Maintainers");
    let send = h.rig.center_of("Send answer").expect("card send button");
    let at = (send.x, send.y);
    for kind in [PointerKind::Moved, PointerKind::Down] {
        h.rig.send(Event::Pointer(
            Pointer::new(kind, at).with_button(Button::Left),
        ));
        h.rig.pump();
    }
    let queries = crate::common::async_cards::queries();
    h.publish(
        "message",
        "message",
        json!({"role":"assistant","tool_calls":[
            {"id":"blocking-call","name":"ask","arguments":{"questions":queries}}
        ]}),
    );
    h.publish(
        "question",
        "question",
        json!({
            "id":"blocking-q","call_id":"blocking-call","questions":queries
        }),
    );
    let send = h
        .rig
        .center_of("Send answer")
        .expect("blocking send button");
    assert_eq!(
        (send.x, send.y),
        at,
        "same screen position, different question"
    );
    h.rig.send(Event::Pointer(
        Pointer::new(PointerKind::Up, at).with_button(Button::Left),
    ));
    h.rig.pump();
    assert!(
        !h.rig.desk().feed().unwrap().composer.form.sending(),
        "a press on the async card cannot start an answer to the blocking question"
    );
    assert!(
        h.entered.try_recv().is_err(),
        "a press on the async card cannot answer the blocking question"
    );
}

#[test]
fn message_mode_keeps_the_first_reply_to_a_card() {
    let dir = tempfile::tempdir().expect("records");
    let mut h = Cards::new(dir.path());
    h.post();
    let row = h.row();
    screen::click_on(&mut h.rig, row, Hit::Card(CardAct::Reply));
    h.rig.click_label("Maintainers");
    h.rig
        .click_label("Write an answer or add detail to your choice");
    h.rig.type_text("the release team");
    h.rig.click_label("Message mode");
    screen::click_on(&mut h.rig, row, Hit::Card(CardAct::Reply));
    let form = &h.rig.desk().feed().unwrap().composer.form;
    assert_eq!(form.field.text(), "the release team");
    assert_eq!(form.picked(0), [1]);
}

#[test]
fn a_reopened_tab_keeps_an_unsent_reply_to_a_card() {
    let dir = tempfile::tempdir().expect("records");
    let mut h = Cards::new(dir.path());
    h.post();
    let row = h.row();
    screen::click_on(&mut h.rig, row, Hit::Card(CardAct::Reply));
    h.rig.click_label("Maintainers");
    h.rig
        .click_label("Write an answer or add detail to your choice");
    h.rig.type_text("the release team");
    h.rig.desk().run(keys::Action::CloseTab);
    h.rig.pump();
    h.rig.desk().run(keys::Action::ReopenTab);
    h.rig.settle("the card is back", |desk| {
        desk.feed()
            .is_some_and(|f| f.snapshot().questions_waiting == 1)
    });
    let row = h.row();
    screen::click_on(&mut h.rig, row, Hit::Card(CardAct::Reply));
    let form = &h.rig.desk().feed().unwrap().composer.form;
    assert_eq!(form.field.text(), "the release team");
    assert_eq!(form.picked(0), [1]);
}

/// The key, which options take, with the text a message box takes.
fn press_a(rig: &mut crate::common::Rig) {
    let mut key = KeyEvent::new(KeyState::Down, Key::char('a'));
    key.text = Some("a".into());
    rig.send(Event::Key(key));
}

/// "a" picks the first option and Space presses Send: the rest of a
/// sentence must do neither. A pause makes them answers again.
#[test]
fn a_question_does_not_take_the_keys_of_a_sentence() {
    for pause in [false, true] {
        let dir = tempfile::tempdir().expect("records");
        let mut h = Cards::new(dir.path());
        h.rig.desk().focus_composer();
        h.rig.nudge();
        h.rig.ready();
        h.rig.type_text("please ");
        if pause {
            h.rig.script.advance(std::time::Duration::from_secs(3));
        }
        let queries = crate::common::async_cards::queries();
        h.publish(
            "message",
            "message",
            json!({"role":"assistant","tool_calls":[
                {"id":"blocking-call","name":"ask","arguments":{"questions":queries}}]}),
        );
        h.publish(
            "question",
            "question",
            json!({"id":"blocking-q","call_id":"blocking-call","questions":queries}),
        );
        h.rig.pump();
        press_a(&mut h.rig);
        h.rig.pump();
        let composer = &h.rig.desk().feed().unwrap().composer;
        let (text, picks): (_, &[usize]) = if pause {
            ("please ", &[0])
        } else {
            ("please a", &[])
        };
        assert_eq!(composer.field.text(), text);
        assert_eq!(composer.form.picked(0), picks);
        if !pause {
            h.rig
                .click_label("Question waiting \u{b7} Resume answering");
            press_a(&mut h.rig);
            h.rig.pump();
            let composer = &h.rig.desk().feed().unwrap().composer;
            assert_eq!(
                composer.form.picked(0),
                [0],
                "its options have the keyboard"
            );
        }
    }
}
