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
