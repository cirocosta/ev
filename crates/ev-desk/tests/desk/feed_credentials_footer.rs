//! missing-key recovery keeps the ordinary turn summary beneath its action.

use crate::common::screen::{Placed, hit_point, painted, rows_where};
use crate::common::{credentials, rest::assert_rests};
use ev_desk::feed::hit::Hit;
use ev_live::RowBody;

fn bottom(text: &Placed) -> f32 {
    text.y + text.rows.last().expect("line").0 + 18.0
}

fn check(compact: bool) {
    for tokens in [false, true] {
        let mut rig = credentials::rig(compact, tokens);
        for width in [640.0, 1200.0] {
            rig.resize(width, 800.0);
            let id = rows_where(&mut rig, |b| matches!(b, RowBody::TurnEnd(_)))[0].1;
            let row = painted(&mut rig, id);
            let time = row.text("Worked for 2m 5s").unwrap_or_else(|| {
                panic!(
                    "{compact}/{tokens} at {width}: no ordinary footer: {}",
                    row.line()
                )
            });
            let meta = row.text(" in ").expect("token counts, including zero");
            assert_eq!(
                meta.text,
                if tokens {
                    "100 in · 7 out"
                } else {
                    "0 in · 0 out"
                }
            );
            assert!(meta.x > time.x && (meta.y - time.y).abs() < 0.01);
            let heading = row
                .text("No API key for connection")
                .expect("connection heading");
            let advice = row.text("Nothing was sent.").expect("recovery guidance");
            assert_eq!(
                advice.text,
                "Nothing was sent. Save a key for the connection, then try again; this conversation is kept."
            );
            let action = row
                .text("Open connection settings")
                .expect("settings action");
            assert!(advice.y >= bottom(heading) && action.y >= bottom(advice));
            assert!(
                time.y >= bottom(action),
                "footer follows the action: {row:?}"
            );
            if width < 1000.0 {
                assert!(advice.lines > 1);
            }
            assert!(row.rect.y + row.rect.h >= bottom(time).max(bottom(meta)));
            assert!(!row.has("ompaction failed") && !row.has("no key"));
            assert!(hit_point(&mut rig, id, Hit::OpenSettings).is_some());
            let feed = rig.desk().feed().expect("feed");
            let snap = feed.snapshot();
            let end = snap.rows.iter().find(|r| r.id.0 == id).expect("end row");
            assert_eq!(
                ev_desk::feed::copy::row_text(&end.body),
                "No API key for connection work-enterprise-connection-with-a-long-name"
            );
            let mut dump = String::new();
            ev_live::row::dump(&snap.rows, &mut dump);
            assert!(
                dump.contains(
                    "No API key for connection work-enterprise-connection-with-a-long-name"
                )
            );
            let shown = feed
                .view()
                .surface()
                .shown_rows()
                .find(|r| r.id == id)
                .expect("shown");
            let (left, column) = ev_desk::feed::paint::column(shown.rect.w);
            for text in shown.chunk.expect("chunk").texts() {
                for line in &text.lines.lines {
                    assert!(text.origin.x + line.left >= left - 0.01);
                    assert!(
                        text.origin.x + line.left + line.width <= left + column + 0.01,
                        "text escapes the column: {}",
                        row.line()
                    );
                }
            }
            assert_rests(&mut rig, "missing-key recovery and ordinary footer");
        }
    }
}

#[test]
fn a_missing_key_prompt_keeps_the_ordinary_footer() {
    check(false);
}

#[test]
fn a_missing_key_compaction_keeps_the_ordinary_footer() {
    check(true);
}
