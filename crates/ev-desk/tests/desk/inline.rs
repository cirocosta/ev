//! A call that started a child session shows the child inside its
//! parent's feed (`Hub::inline_child`), and a shell call copies the
//! transcript the data plane builds (`Hub::shell_transcript`).

use crate::common;

use common::Rig;
use ev_live::RowBody;
use ev_protocol::child_id;
use serde_json::json;

fn line(seq: u64, kind: &str, payload: &serde_json::Value) -> String {
    json!({"seq": seq, "time": "2026-11-01T12:00:00Z", "type": kind, kind.replace('.', "_"): payload})
        .to_string()
}

/// A parent (the fixture's key is `fixture`) that delegated a call.
fn parent() -> (String, String) {
    let child = child_id("fixture", "call");
    let lines = [
        line(1, "session", &json!({"id": "fixture", "cwd": "/w"})),
        line(2, "turn.start", &json!({"id": "t1"})),
        line(
            3,
            "message",
            &json!({"role": "user", "text": "delegate it"}),
        ),
        line(
            4,
            "message",
            &json!({"role":"assistant","tool_calls":[{"id":"call","name":"subagent",
                "arguments":{"task":"look it up"}}]}),
        ),
        line(
            5,
            "delegation",
            &json!({"action":"start","child":child,"call":"call","task":"work",
                "permissions":"ask","status":"running"}),
        ),
        line(
            6,
            "message",
            &json!({"role":"tool","tool_call_id":"call","text":"handle"}),
        ),
    ];
    (lines.join("\n"), child)
}

fn child_journal(parent: &str) -> String {
    let id = child_id(parent, "call");
    [
        line(
            1,
            "session",
            &json!({"id": id, "cwd": "/w", "parent": {"session": parent, "call": "call"}}),
        ),
        line(2, "turn.start", &json!({"id": "ct1"})),
        line(
            3,
            "message",
            &json!({"role": "user", "text": "the child's task"}),
        ),
        line(
            4,
            "message",
            &json!({"role": "assistant", "text": "found it inside the child"}),
        ),
    ]
    .join("\n")
}

fn answers(rig: &mut Rig) -> Vec<String> {
    rig.desk()
        .feed()
        .expect("feed")
        .snapshot()
        .rows
        .iter()
        .filter_map(|r| match &*r.body {
            RowBody::Text(t) => Some(t.text.to_string()),
            _ => None,
        })
        .collect()
}

fn child_row(rig: &mut Rig) -> (usize, u64) {
    let feed = rig.desk().feed().expect("feed");
    let rows = feed.snapshot().rows.clone();
    let at = (0..rows.len())
        .find(|&i| {
            rows.get(i)
                .is_some_and(|r| matches!(&*r.body, RowBody::Child(_)))
        })
        .expect("a Child row");
    (at, rows.get(at).expect("row").id.0)
}

#[test]
fn a_click_on_a_child_row_opens_the_child_in_place_and_a_second_closes_it() {
    let (journal, _) = parent();
    let children = [(child_id("fixture", "call"), child_journal("fixture"))];
    let list: Vec<(&str, &str)> = children
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let (mut rig, _bus) = Rig::with_children(&journal, "", &list);
    assert!(
        !answers(&mut rig)
            .iter()
            .any(|t| t.contains("inside the child"))
    );
    let (index, id) = child_row(&mut rig);
    rig.desk().toggle_inline_child(index, id);
    rig.settle("the child's rows are under the call", |desk| {
        desk.feed().is_some_and(|f| {
            f.snapshot().rows.iter().any(
                |r| matches!(&*r.body, RowBody::Text(t) if t.text.contains("inside the child")),
            )
        })
    });
    // a second click closes it
    rig.desk().toggle_inline_child(index, id);
    rig.settle("the child's rows are gone", |desk| {
        desk.feed().is_some_and(|f| {
            !f.snapshot().rows.iter().any(
                |r| matches!(&*r.body, RowBody::Text(t) if t.text.contains("inside the child")),
            )
        })
    });
}

#[test]
fn copying_a_shell_call_puts_its_whole_transcript_on_the_clipboard() {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../ev-protocol/tests/fixtures");
    let journal = std::fs::read_to_string(format!("{dir}/shell.jsonl")).expect("fixture");
    let mut rig = Rig::with_journal(&journal);
    let index = {
        let feed = rig.desk().feed().expect("feed");
        let rows = feed.snapshot().rows.clone();
        (0..rows.len())
            .find(|&i| {
                rows.get(i)
                    .is_some_and(|r| matches!(&*r.body, RowBody::Tool(l) if &*l.name == "shell"))
            })
            .expect("a shell call")
    };
    assert!(rig.desk().copy_shell(index), "it is a shell call");
    let started = std::time::Instant::now();
    while rig.script.host().clipboard.is_none() {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "nothing reached the clipboard"
        );
        rig.pump();
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    let text = rig.script.host().clipboard.clone().expect("a copy");
    assert!(text.starts_with("$ pwd; command -v luna"), "{text:?}");
    assert!(
        text.contains("23200") || text.contains(".agi.local"),
        "the output: {text:?}"
    );
    // an answer is not a shell call
    let answer = {
        let feed = rig.desk().feed().expect("feed");
        let rows = feed.snapshot().rows.clone();
        (0..rows.len())
            .find(|&i| {
                rows.get(i)
                    .is_some_and(|r| matches!(&*r.body, RowBody::Text(_)))
            })
            .expect("text")
    };
    assert!(!rig.desk().copy_shell(answer));
}

#[test]
fn a_click_on_the_row_outside_its_regions_toggles_the_child() {
    let (journal, _) = parent();
    let (mut rig, _bus) = Rig::with_children(&journal, "", &[]);
    let (index, id) = child_row(&mut rig);
    let click = ev_ui::Click {
        hit: ev_ui::surface::SurfaceHit {
            index,
            id,
            present: true,
            hit: None,
            local: ev_draw::geom::Point::default(),
        },
        double: false,
    };
    rig.desk().feed_click(&click);
    assert!(rig.desk().feed().expect("feed").inline_open.contains(&id));
    // the row knows, so it draws its chevron open
    assert!(rig.desk().feed().expect("feed").inline_shown(id));
    rig.desk().feed_click(&click);
    assert!(!rig.desk().feed().expect("feed").inline_open.contains(&id));
    assert!(!rig.desk().feed().expect("feed").inline_shown(id));
}
