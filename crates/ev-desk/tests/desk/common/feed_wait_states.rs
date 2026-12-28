//! named prepared question states for steady-frame allocation checks.

use super::{Rig, question_journal::Harness, rest::assert_rests, screen};
use ev_desk::feed::hit::Hit;
use serde_json::json;

pub fn question(withdrawn: bool, open: bool) -> Rig {
    let mut h = Harness::new(false, false);
    let row = h.question_with(&json!([{"question":"Which implementation should preserve this complete question across the narrow reading column?"}, {"question":"What else?"}]));
    let answers = if withdrawn {
        json!([])
    } else {
        json!([{"text":"Preserve this complete answer across the narrow reading column."}, {}])
    };
    let seq = h.publish(
        "answer",
        json!({"question":"q", "answers":answers, "reason":"changed direction"}),
    );
    h.journal_consumed(seq);
    h.rig.resize(640.0, 800.0);
    screen::reveal(&mut h.rig, row);
    prepared(&mut h);
    if open {
        screen::click_on(&mut h.rig, row, Hit::Fold);
        prepared(&mut h);
    }
    assert_rests(&mut h.rig, "completed question disclosure");
    h.rig
}

pub fn readonly_question() -> Rig {
    let mut h = Harness::new(false, false);
    let row = h.question();
    let seq = h.publish("close", json!({}));
    h.journal_consumed(seq);
    screen::reveal(&mut h.rig, row);
    prepared(&mut h);
    assert_rests(&mut h.rig, "read-only pending question");
    h.rig
}

fn prepared(h: &mut Harness) {
    h.notifications
        .until(&mut h.rig, "question drawing prepared", |desk| {
            desk.feed().is_some_and(|f| {
                f.view()
                    .layout()
                    .is_some_and(|l| !l.needs_frame && l.placeholders == 0)
            })
        });
}
