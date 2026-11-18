//! The call index is kept by the data plane only while the Details tab
//! lists a tool's calls: opening a tool watches it, and closing the tool,
//! hiding Details or closing the tab leaves it.

use crate::common;

use std::sync::Arc;
use std::time::Duration;

use common::details_view::node;
use common::{Fixture, Rig};
use ev_desk::app::Setup;
use ev_live::{Firehose, Params, SessionKey, Source};
use serde_json::{Value, json};

fn line(seq: u64, kind: &str, payload: &Value) -> String {
    json!({"seq": seq, "time": "2026-11-01T12:00:00Z", "type": kind, kind.replace('.', "_"): payload})
        .to_string()
}

fn journal() -> String {
    let mut lines = vec![line(1, "session", &json!({"id": "fixture", "cwd": "/w"}))];
    let mut seq = 1;
    let mut push = |kind: &str, payload: Value| {
        seq += 1;
        lines.push(line(seq, kind, &payload));
    };
    push("turn.start", json!({"id": "t0"}));
    push("message", json!({"role": "user", "text": "work"}));
    for n in 0..4 {
        let id = format!("r{n}");
        push(
            "message",
            json!({"role": "assistant", "tool_calls": [{"id": id, "name": "read_file",
                "arguments": {"path": format!("/w/f{n}.rs")}}]}),
        );
        push(
            "message",
            json!({"role": "tool", "tool_call_id": id, "text": "ok"}),
        );
    }
    push("turn.end", json!({"id": "t0", "status": "done"}));
    lines.join("\n")
}

fn key() -> SessionKey {
    SessionKey::new("alpha", "fixture")
}

fn rig() -> Rig {
    let mut setup = Setup::new(Arc::new(Fixture::parse(&journal())) as Arc<dyn Source>);
    setup.open = vec![key()];
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 1,
        ..common::calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("the journal is in view", |desk| {
        desk.feed().is_some_and(|f| {
            f.facts()
                .summary
                .tools
                .iter()
                .any(|(name, n)| &**name == "read_file" && *n == 4)
        })
    });
    // the fixture lists an empty memory, which draws as the panel does
    // while it is asked: no section moves when the answer comes
    rig.desk().show_details();
    rig.nudge();
    rig
}

fn click(rig: &mut Rig, label: &str) {
    let rect = node(rig, label).unwrap_or_else(|| panic!("no {label:?} in the Details view"));
    rig.click(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
}

fn watched(rig: &mut Rig) -> bool {
    rig.desk().hub().open(key()).load().summary.calls_watched
}

/// Returns once the follow took everything sent to it before: it answers
/// a question after it handled the messages that came first.
fn barrier(rig: &mut Rig) {
    let (tx, rx) = std::sync::mpsc::channel();
    rig.desk()
        .hub()
        .call_rows(&key(), Vec::new(), move |answer| {
            let _ = tx.send(answer);
        });
    rx.recv_timeout(Duration::from_secs(10))
        .expect("the follow answers")
        .expect("rows");
}

#[test]
fn the_index_is_watched_while_a_tool_is_open_in_the_visible_tab() {
    let mut rig = rig();
    click(&mut rig, "Tools");
    rig.pump();
    barrier(&mut rig);
    assert!(!watched(&mut rig), "no tool is open: the counts are enough");
    assert!(
        rig.desk()
            .feed()
            .is_some_and(|f| f.facts().summary.tools.iter().any(|(_, n)| *n == 4)),
        "the counts are shown without the index"
    );

    let label = ev_live::row::tool_label("read_file");
    click(&mut rig, &label);
    rig.settle("the summary holds the calls", |desk| {
        desk.feed().is_some_and(|f| {
            f.facts()
                .summary
                .calls_of("read_file")
                .is_some_and(|c| c.len() == 4)
        })
    });

    // closing the tool leaves the index
    click(&mut rig, &label);
    rig.settle("the index is dropped", |desk| {
        desk.feed()
            .is_some_and(|f| !f.facts().summary.calls_watched)
    });
}

#[test]
fn the_index_stays_until_the_details_pane_shows_another_view() {
    let mut rig = rig();
    click(&mut rig, "Tools");
    click(&mut rig, &ev_live::row::tool_label("read_file"));
    rig.settle("watched", |desk| {
        desk.feed().is_some_and(|f| f.facts().summary.calls_watched)
    });
    // the conversation takes focus while Details is still visible
    rig.desk().toggle_details();
    rig.nudge();
    assert!(rig.desk().conversation_shown());
    barrier(&mut rig);
    assert!(watched(&mut rig));

    rig.desk().open_files_view();
    rig.nudge();
    rig.settle("the index is dropped", |desk| {
        desk.feed()
            .is_some_and(|f| !f.facts().summary.calls_watched)
    });
}

#[test]
fn closing_the_tab_leaves_the_index() {
    let mut rig = rig();
    click(&mut rig, "Tools");
    click(&mut rig, &ev_live::row::tool_label("read_file"));
    rig.settle("watched", |desk| {
        desk.feed().is_some_and(|f| f.facts().summary.calls_watched)
    });
    rig.desk().close_tab(0);
    rig.nudge();
    // the follow stays warm in the hub: its slot tells
    rig.settle("the index is dropped", |desk| {
        !desk.hub().open(key()).load().summary.calls_watched
    });
}
