//! completed questions disclose full answers; read-only pending rows offer no action.

use crate::common::{question_journal::Harness, rest::assert_rests, screen};
use ev_desk::feed::hit::Hit;
use ev_desk::theme::role;
use ev_live::RowBody;
use serde_json::json;

fn prepared(h: &mut Harness) {
    h.notifications
        .until(&mut h.rig, "question context prepared", |desk| {
            desk.feed().is_some_and(|f| {
                f.view()
                    .layout()
                    .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
            })
        });
}

#[test]
fn closed_and_inline_pending_questions_wait_without_a_composer_hit() {
    for inline in [false, true] {
        let mut h = Harness::new(false, inline);
        let root = h.question();
        let row = if inline {
            h.open_child();
            h.child_question()
        } else {
            let seq = h.publish("close", json!({}));
            h.journal_consumed(seq);
            root
        };
        prepared(&mut h);
        let shown = screen::painted(&mut h.rig, row);
        let waiting = shown
            .text("Waiting for an answer")
            .expect("read-only status");
        assert_eq!(waiting.ink, Some(role::TEXT_2));
        assert!(!shown.has("Answer in composer"));
        assert!(screen::hit_point(&mut h.rig, row, Hit::Composer).is_none());
        assert_rests(&mut h.rig, "read-only pending question");
    }
}

#[test]
fn answered_and_withdrawn_questions_start_open_and_fold_away_on_a_click() {
    for (width, reason) in [
        (640.0, None),
        (1200.0, None),
        (640.0, Some("changed direction")),
        (640.0, Some("")),
    ] {
        let mut h = Harness::new(false, false);
        let query = "Which implementation should preserve this complete question while the narrow reading column wraps its text across several lines, including the final question suffix?";
        let reply = "Use the existing implementation and preserve this entire answer while the narrow reading column wraps its text across several lines, including the final answer suffix.";
        let row = h.question_with(&json!([{"question":query}, {"question":"What else?"}]));
        let answers = if reason.is_none() {
            json!([{"text":reply}, {}])
        } else {
            json!([])
        };
        let seq = h.publish(
            "answer",
            json!({"question":"q", "answers":answers, "reason":reason.unwrap_or_default()}),
        );
        h.journal_consumed(seq);
        h.rig.resize(width, 800.0);
        prepared(&mut h);
        let shown = screen::painted(&mut h.rig, row);
        let index = shown.index;
        // settled questions start open: what was asked is read in place
        assert_eq!(
            h.rig.desk().feed().expect("feed").fold_open(index),
            Some(true)
        );
        // the summary reads like an activity group's line
        assert_eq!(
            shown.text("Asked 2 questions").expect("question count").ink,
            Some(role::TEXT)
        );
        assert!(shown.has(query));
        // a click folds it to its one line, and another opens it again
        screen::click_on(&mut h.rig, row, Hit::Fold);
        prepared(&mut h);
        let shown = screen::painted(&mut h.rig, row);
        assert!(!shown.has(query) && !shown.has(reply));
        if let Some(reason) = reason {
            let words = if reason.is_empty() {
                "Not answered"
            } else {
                "Changed direction"
            };
            assert_eq!(shown.text(words).expect(words).ink, Some(role::TEXT_2));
        }
        screen::click_on(&mut h.rig, row, Hit::Fold);
        prepared(&mut h);
        let shown = screen::row(&mut h.rig, row).expect("expanded question");
        assert!(shown.has(query) && shown.has("What else?"));
        assert_eq!(
            shown.text("No answer").expect("unanswered query").ink,
            Some(role::TEXT_2)
        );
        if reason.is_none() {
            assert!(shown.has(reply));
            if width < 1000.0 {
                assert!(shown.text(query).expect("query").lines > 1);
                assert!(shown.text(reply).expect("reply").lines > 1);
            }
        }
        let feed = h.rig.desk().feed().expect("feed");
        let surface = feed.view().surface();
        let chunk = surface
            .shown_rows()
            .find(|r| r.id == row)
            .and_then(|r| r.chunk)
            .expect("question chunk");
        for text in chunk.texts() {
            assert!(
                text.origin.x >= 0.0 && text.origin.x + text.lines.size.w <= chunk.size().w + 0.5
            );
            assert!(
                text.origin.y >= 0.0 && text.origin.y + text.lines.size.h <= chunk.size().h + 0.5
            );
        }
        screen::click_on(&mut h.rig, row, Hit::Fold);
        prepared(&mut h);
        assert_eq!(
            h.rig.desk().feed().expect("feed").fold_open(index),
            Some(false)
        );
        assert_rests(&mut h.rig, "completed question disclosure closed again");
        assert!(matches!(
            &*h.rig
                .desk()
                .feed()
                .expect("feed")
                .row(index)
                .expect("question")
                .body,
            RowBody::Question(_)
        ));
    }
}

#[test]
fn only_a_current_open_question_restores_its_form_and_preserves_the_message_draft() {
    for closed in [false, true] {
        let mut h = Harness::new(false, false);
        let row = h.question();
        {
            let composer = &mut h.rig.desk().feed().expect("feed").composer;
            composer.set_box("message draft");
            composer.form.message_mode = true;
        }
        h.rig.nudge();
        let click = h.saved_composer_hit(row);
        if closed {
            h.publish("close", json!({}));
        }
        // dispatch before a frame consumes the newest closed snapshot.
        h.rig.desk().feed_click(&click);
        let composer = &h.rig.desk().feed().expect("feed").composer;
        assert_eq!(composer.form.message_mode, closed);
        assert_eq!(composer.field.text(), "message draft");
        assert_rests(&mut h.rig, "restoring a question draft");
    }
}

#[test]
fn split_panes_update_a_background_question_without_taking_the_keyboard() {
    use ev_desk::keys::{Action, PaneAction};
    use ev_desk::staged_feed::ID;
    use ev_live::SessionKey;
    let mut h = Harness::new(false, true);
    let parent = SessionKey::new("alpha", ID);
    let child = SessionKey::new("alpha", &ev_protocol::child_id(ID, "spawn"));
    h.rig.desk().open_session(&child);
    h.rig.desk().run(Action::Pane(PaneAction::Beside));
    h.rig.desk().focus_composer();
    h.rig.nudge();
    h.rig.ready();
    h.rig.type_text("keep ");
    h.publish(
        "message",
        json!({"role":"assistant", "tool_calls":[
            {"id":"ask", "name":"ask", "arguments":{"questions":[{"question":"Which?"}]}}
        ]}),
    );
    let seq = h.publish(
        "question",
        json!({"id":"q", "call_id":"ask", "questions":[{"question":"Which?"}]}),
    );
    h.notifications
        .until(&mut h.rig, "the other pane takes its question", |desk| {
            let at = desk.tabs().find(&parent).unwrap();
            let feed = &desk.tabs().get(at).unwrap().data;
            feed.snapshot().seq >= seq && feed.snapshot().question_row.is_some()
        });
    h.rig.type_text("typing");
    assert_eq!(h.rig.desk().active_key(), Some(&child));
    assert_eq!(
        h.rig.desk().feed().unwrap().composer.field.text(),
        "keep typing"
    );
    assert_eq!(h.rig.desk().panes().panes().len(), 2);
}

#[test]
fn pane_repairs_navigate_into_a_background_question_and_answer_its_live_input() {
    use ev_desk::keys::{Action, PaneAction};
    use ev_desk::staged_feed::ID;
    use ev_host::{Key, Modifiers, code};
    use ev_live::SessionKey;
    for (options, direct) in [(true, false), (false, false), (true, true), (false, true)] {
        let mut h = Harness::new(false, true);
        let parent = SessionKey::new("alpha", ID);
        let child = SessionKey::new("alpha", &ev_protocol::child_id(ID, "spawn"));
        let field = h.rig.desk().feed().unwrap().composer.field_id.unwrap();
        let rect = h.rig.script.handler().geometry().rect(field).unwrap();
        h.rig.click(rect.x + 20.0, rect.y + rect.h / 2.0);
        h.rig.type_text("parent draft");
        h.rig.desk().open_session(&child);
        h.rig.desk().run(Action::Pane(PaneAction::Beside));
        h.rig.nudge();
        h.rig.ready();
        h.rig.type_text("child draft");
        let queries = if options {
            json!([{"question":"Which?", "options":[{"title":"First"},{"title":"Second"}]}])
        } else {
            json!([{"question":"Which?"}])
        };
        h.publish(
            "message",
            json!({"role":"assistant", "tool_calls":[
                {"id":"ask", "name":"ask", "arguments":{"questions":queries}}
            ]}),
        );
        let seq = h.publish(
            "question",
            json!({"id":"q", "call_id":"ask", "questions":queries}),
        );
        h.notifications
            .until(&mut h.rig, "background question is shown", |desk| {
                desk.tabs()
                    .get(desk.tabs().find(&parent).unwrap())
                    .unwrap()
                    .data
                    .snapshot()
                    .seq
                    >= seq
            });
        assert!(h.rig.script.handler().geometry().rect(field).is_none());
        if direct {
            h.rig.click_label(if options {
                "Second"
            } else {
                "Write an answer or add detail to your choice"
            });
            if options {
                assert_eq!(h.rig.desk().feed().unwrap().composer.form.picked(0), [1]);
                h.rig.key(Key::Space, Modifiers::NONE, code::SPACE);
                assert_eq!(
                    h.rig.desk().feed().unwrap().composer.form.picked(0),
                    &[] as &[usize]
                );
            }
        } else {
            h.rig.key(
                Key::char('['),
                Modifiers::ALT | Modifiers::META,
                code::LEFT_BRACKET,
            );
        }
        assert_eq!(h.rig.desk().active_key(), Some(&parent));
        if options {
            h.rig.key(Key::char('a'), Modifiers::NONE, code::A);
            assert_eq!(h.rig.desk().feed().unwrap().composer.form.picked(0), [0]);
        } else {
            h.rig.type_text("answer for parent");
            assert_eq!(
                h.rig.desk().feed().unwrap().composer.form.field.text(),
                "answer for parent"
            );
        }
        let desk = h.rig.desk();
        assert_eq!(
            desk.tabs()
                .get(desk.tabs().find(&child).unwrap())
                .unwrap()
                .data
                .composer
                .field
                .text(),
            "child draft"
        );
        assert_eq!(desk.feed().unwrap().composer.field.text(), "parent draft");
    }
}
