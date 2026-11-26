//! A live group keeps its failure signal when its count cannot fit.

use crate::common::Rig;
use crate::common::events::Journal;
use crate::common::screen::{click_on, painted, rows_where};
use ev_desk::feed::hit::Hit;
use ev_draw::color::Paint;
use ev_live::RowBody;
use serde_json::{Value, json};

#[test]
fn a_live_group_keeps_its_failure_ink_when_the_failure_count_does_not_fit() {
    let mut j = Journal::new(json!({}));
    j.push(
        0,
        "input",
        json!({"id": "i", "text": "remember", "mode": "queue"}),
    );
    j.push(0, "turn.start", json!({"id": "t"}));
    j.push(
        0,
        "message",
        json!({"role": "user", "text": "remember", "input": "i"}),
    );
    j.call(
        1,
        "a",
        "memory",
        json!({"action": "add", "text": "first"}),
        json!({"text": "broken", "failed": true}),
    );
    j.call(
        2,
        "b",
        "memory",
        json!({"action": "search", "text": "second"}),
        Value::Null,
    );
    let mut rig = Rig::with_journal(&j.text());
    rig.resize(640.0, 800.0);
    let group = rows_where(&mut rig, |b| matches!(b, RowBody::Group(_)))[0].1;
    for folded in [true, false] {
        assert_eq!(
            rig.desk().feed().unwrap().view().surface().is_folded(group),
            folded
        );
        let row = painted(&mut rig, group);
        assert!(
            !row.has("1 call failed"),
            "the count cannot fit: {}",
            row.line()
        );
        let inks: Vec<_> = rig
            .script
            .handler()
            .presenter()
            .0
            .resolved()
            .filter_map(|(i, slot)| {
                let r = i.rect();
                let (x, y) = (r.x + slot.offset[0], r.y + slot.offset[1]);
                (i.glyph_slot().is_some()
                    && (r.w - 16.0).abs() < 0.01
                    && x > row.texts[0].x
                    && x < row.rect.x + row.rect.w
                    && y >= row.rect.y
                    && y < row.rect.y + row.rect.h)
                    .then(|| i.fill_paint())
            })
            .collect();
        assert_eq!(inks, [Paint::indexed(ev_desk::theme::slots::FAILED)]);
        if folded {
            click_on(&mut rig, group, Hit::Fold);
        }
    }
}
