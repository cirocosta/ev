//! Shell preview counts fit beside the call's metadata at narrow widths.

use crate::common::Rig;
use crate::common::events::Journal;
use crate::common::screen::{painted, rows_where};
use ev_live::RowBody;
use serde_json::json;

fn journal(script: &str, running: bool) -> String {
    let mut j = Journal::new(json!({}));
    j.push(
        0,
        "input",
        json!({"id": "i", "text": "check", "mode": "queue"}),
    );
    j.push(0, "turn.start", json!({"id": "t"}));
    j.push(
        0,
        "message",
        json!({"role": "user", "text": "check", "input": "i"}),
    );
    j.call(
        1,
        "read",
        "read_file",
        json!({"path": "/w/a"}),
        json!({"text": "ready"}),
    );
    j.call(
        1,
        "c",
        "shell",
        json!({"action": "run", "command": script}),
        json!({
            "text": json!({"id": "sh1", "running": running,
                "exit_code": if running { None } else { Some(0) }, "output": "ok"}).to_string(),
            "facts": {"shell": {"id": "sh1", "background": running,
                "exit_code": if running { None } else { Some(0) }}},
            "run": {"start": "2026-10-18T10:00:01Z", "duration_ms": 1500}
        }),
    );
    j.text()
}

#[test]
fn an_unreported_shell_status_outlasts_optional_timing() {
    for duration in [900, 1500] {
        let mut j = Journal::new(json!({}));
        j.push(
            0,
            "input",
            json!({"id":"i","text":"Check the build","mode":"queue"}),
        );
        j.push(0, "turn.start", json!({"id":"t"}));
        j.push(
            0,
            "message",
            json!({"role":"user","text":"Check the build","input":"i"}),
        );
        j.call(
            1,
            "c",
            "shell",
            json!({"action":"run","command":"make"}),
            json!({
                "text": json!({"id":"sh1","output":"x\n"}).to_string(),
                "run": {"start":"2026-10-18T10:00:01Z","duration_ms":duration}
            }),
        );
        let mut rig = Rig::with_journal(&j.text());
        rig.resize(396.0, 800.0);
        let id = rows_where(
            &mut rig,
            |b| matches!(b, RowBody::Tool(t) if &*t.name == "shell"),
        )[0]
        .1;
        let row = painted(&mut rig, id);
        assert!(row.has("Status"), "{duration}: {}", row.line());
        assert!(!row.has("1.5s"), "{duration}: {}", row.line());
    }
}

#[test]
fn a_shell_preview_keeps_its_whole_count_without_overlapping_metadata() {
    let long = format!("echo {}", "x".repeat(80));
    for running in [false, true] {
        for (script, suffix) in [
            (format!("{long}\necho b\necho c\necho d"), " \u{b7} +1 more"),
            (
                format!("for f in {}\ndo echo done; done", "x".repeat(80)),
                " \u{b7} +1 lines",
            ),
        ] {
            let mut rig = Rig::with_journal(&journal(&script, running));
            for width in [640.0, 720.0, 1200.0] {
                rig.resize(width, 800.0);
                let id = rows_where(
                    &mut rig,
                    |b| matches!(b, RowBody::Tool(t) if &*t.name == "shell"),
                )[0]
                .1;
                let row = painted(&mut rig, id);
                assert!(row.has(suffix), "{width}: {}", row.line());
                let status = "Running when last observed";
                // a completed run says nothing at the right
                assert!(!row.has("Completed"), "{width}: {}", row.line());
                if running && width > 1000.0 {
                    assert!(
                        row.has(status),
                        "the wide row keeps its status: {}",
                        row.line()
                    );
                } else if running {
                    assert!(
                        !row.has(status),
                        "the status gives the count room: {}",
                        row.line()
                    );
                }
                let feed = rig.desk().feed().expect("feed");
                let shown = feed
                    .view()
                    .surface()
                    .shown_rows()
                    .find(|r| r.id == id)
                    .expect("shown");
                let (left, column_width) = ev_desk::feed::paint::column(shown.rect.w);
                let right = shown.rect.x + left + column_width;
                let mut spans: Vec<_> = shown
                    .chunk
                    .expect("chunk")
                    .texts()
                    .iter()
                    .map(|t| {
                        (
                            shown.rect.x + t.origin.x,
                            shown.rect.x + t.origin.x + t.lines.lines[0].width,
                        )
                    })
                    .collect();
                for span in &spans {
                    assert!(
                        span.1 <= right + 0.01,
                        "{width}: {span:?} exceeds {right}: {}",
                        row.line()
                    );
                }
                spans.sort_by(|a, b| a.0.total_cmp(&b.0));
                for pair in spans.windows(2) {
                    assert!(
                        pair[0].1 <= pair[1].0 + 0.01,
                        "{width}: overlap {pair:?}: {}",
                        row.line()
                    );
                }
            }
        }
    }
}
