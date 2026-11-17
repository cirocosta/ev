//! Missing credentials keep the complete recovery guidance at narrow widths.

use crate::common::Rig;
use crate::common::events::Journal;
use crate::common::screen::{hit_point, painted, rows_where};
use ev_desk::feed::hit::Hit;
use ev_desk::theme::role;
use ev_live::RowBody;
use serde_json::json;

fn journal(compact: bool) -> String {
    let mut j = Journal::new(json!({}));
    let end = json!({"status": "error", "error": "no key", "reason": "credentials",
        "connection": "work-enterprise-connection-with-a-long-name"});
    if compact {
        j.push(
            0,
            "input",
            json!({"id": "i", "mode": "queue", "compact": true}),
        );
        j.push(0, "turn.start", json!({"id": "t"}));
        j.push(
            0,
            "discard",
            json!({"input": "i", "reason": "compaction requested"}),
        );
        let mut end = end;
        end["id"] = json!("t");
        j.push(1, "turn.end", end);
    } else {
        j.turn(1, (0, 1), "deploy", "", end);
    }
    j.text()
}

#[test]
fn missing_credentials_wrap_the_full_recovery_block_for_a_prompt_and_compaction() {
    for compact in [false, true] {
        let mut rig = Rig::with_journal(&journal(compact));
        for width in [640.0, 1200.0] {
            rig.resize(width, 800.0);
            let id = rows_where(&mut rig, |b| matches!(b, RowBody::TurnEnd(_)))[0].1;
            let row = painted(&mut rig, id);
            let advice = row.text("Nothing was sent.").expect("recovery guidance");
            assert_eq!(advice.ink, Some(role::TEXT_2));
            assert_eq!(
                advice.text,
                "Nothing was sent. Save a key for the connection, then try again; this conversation is kept."
            );
            if width < 1000.0 {
                assert!(advice.lines > 1, "the full advice wraps: {}", row.line());
            }
            let heading = row.text("No API key for connection").expect("connection");
            let button = row
                .text("Open connection settings")
                .expect("settings action");
            let bottom = |text: &crate::common::screen::Placed| {
                text.y + text.rows.last().expect("line").0 + 18.0
            };
            assert!(
                advice.y >= bottom(heading),
                "heading and advice overlap: {row:?}"
            );
            assert!(
                button.y >= bottom(advice),
                "the action follows the advice: {row:?}"
            );
            assert!(hit_point(&mut rig, id, Hit::OpenSettings).is_some());
            let feed = rig.desk().feed().expect("feed");
            let shown = feed
                .view()
                .surface()
                .shown_rows()
                .find(|r| r.id == id)
                .expect("shown");
            let (left, column_width) = ev_desk::feed::paint::column(shown.rect.w);
            let right = shown.rect.x + left + column_width;
            for text in shown.chunk.expect("chunk").texts() {
                for line in &text.lines.lines {
                    assert!(
                        shown.rect.x + text.origin.x + line.left + line.width <= right + 0.01,
                        "text escapes the column at {width}: {}",
                        row.line()
                    );
                }
            }
            assert!(
                row.rect.y + row.rect.h >= bottom(button),
                "the row contains its action"
            );
        }
    }
}
