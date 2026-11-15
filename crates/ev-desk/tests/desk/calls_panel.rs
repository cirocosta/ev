//! The Details tab's Linked sessions and Tools sections: a linked session
//! shows the title the directory gives it, and a tool lists its calls,
//! each of which shows its place in the feed.

use crate::common;

use std::sync::Arc;

use common::{Fixture, Rig};
use ev_desk::app::Setup;
use ev_draw::geom::Rect;
use ev_live::{DirectoryUpdate, Firehose, Params, SessionKey, SessionStatus, Source, Summary};
use ev_protocol::child_id;
use serde_json::{Value, json};

/// A source that follows the fixture's journals and lists `directory`.
struct Listed {
    inner: Fixture,
    directory: Vec<DirectoryUpdate>,
}

impl Source for Listed {
    fn follow(
        &self,
        session: SessionKey,
        after: u64,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<ev_live::Batch>,
    ) -> ev_live::BoxFuture<'static, ()> {
        self.inner.follow(session, after, cancel, out)
    }

    fn watch(
        &self,
        cancel: tokio_util::sync::CancellationToken,
        out: tokio::sync::mpsc::Sender<DirectoryUpdate>,
    ) -> ev_live::BoxFuture<'static, ()> {
        let directory = self.directory.clone();
        Box::pin(async move {
            for update in directory {
                let _ = out.send(update).await;
            }
            cancel.cancelled().await;
        })
    }
}

fn line(seq: u64, kind: &str, payload: &Value) -> String {
    json!({"seq": seq, "time": "2026-11-01T12:00:00Z", "type": kind, kind.replace('.', "_"): payload})
        .to_string()
}

/// The parent journal: three reads (the second fails), a shell command
/// that names `/other`, a read under it, a subagent, then `filler` turns
/// of text that push the first turn out of view.
fn journal(filler: usize) -> String {
    let mut lines = vec![line(1, "session", &json!({"id": "fixture", "cwd": "/w"}))];
    let mut seq = 1;
    let mut push = |kind: &str, payload: Value| {
        seq += 1;
        lines.push(line(seq, kind, &payload));
    };
    push("turn.start", json!({"id": "t0"}));
    push("message", json!({"role": "user", "text": "work"}));
    let calls = [
        ("r1", "read_file", json!({"path": "/w/a.rs"}), false),
        ("r2", "read_file", json!({"path": "/w/b.rs"}), true),
        ("r3", "read_file", json!({"path": "/w/c.rs"}), false),
        (
            "sh",
            "shell",
            json!({"command": "ls", "cwd": "/other"}),
            false,
        ),
        ("r4", "read_file", json!({"path": "/other/d.rs"}), false),
    ];
    for (id, name, arguments, failed) in calls {
        push(
            "message",
            json!({"role": "assistant", "tool_calls": [{"id": id, "name": name, "arguments": arguments}]}),
        );
        let mut result = json!({"role": "tool", "tool_call_id": id, "text": "ok"});
        if failed {
            result["failed"] = json!(true);
        }
        push("message", result);
    }
    push(
        "message",
        json!({"role": "assistant", "tool_calls": [{"id": "sub", "name": "subagent",
            "arguments": {"task": "look it up"}}]}),
    );
    push(
        "delegation",
        json!({"action": "start", "child": child_id("fixture", "sub"), "call": "sub",
            "task": "work", "permissions": "ask", "status": "running"}),
    );
    push(
        "message",
        json!({"role": "tool", "tool_call_id": "sub", "text": "handle"}),
    );
    push("turn.end", json!({"id": "t0", "status": "done"}));
    for n in 0..filler {
        push("turn.start", json!({"id": format!("f{n}")}));
        push(
            "message",
            json!({"role": "user", "text": format!("question {n}")}),
        );
        push(
            "message",
            json!({"role": "assistant", "text": format!("answer {n} {}", "words ".repeat(60))}),
        );
        push("turn.end", json!({"id": format!("f{n}"), "status": "done"}));
    }
    lines.join("\n")
}

fn rig(filler: usize, directory: Vec<DirectoryUpdate>) -> Rig {
    let fixture = Fixture::parse(&journal(filler));
    let source = Listed {
        inner: fixture,
        directory,
    };
    let mut setup = Setup::new(Arc::new(source));
    setup.open = vec![SessionKey::new("alpha", "fixture")];
    let firehose = Arc::new(Firehose::new(Params {
        sessions: 1,
        ..common::calm()
    }));
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("the journal is in view", |desk| {
        desk.feed().is_some_and(|f| {
            // the counts are always there; the calls only once a tool is open
            f.snapshot()
                .summary
                .tools
                .iter()
                .any(|(name, n)| &**name == "read_file" && *n == 4)
                && f.view()
                    .layout()
                    .is_some_and(|l| !l.rows_in_view.is_empty())
        })
    });
    rig.desk().show_details();
    rig.nudge();
    rig
}

fn child_summary(title: &str) -> Summary {
    Summary {
        key: SessionKey::new("alpha", &child_id("fixture", "sub")),
        title: title.into(),
        status: SessionStatus::Idle,
        updated_ms: 1_700_000_000_000,
        parent: Some(SessionKey::new("alpha", "fixture")),
        depth: 0,
        cwd: "".into(),
        activity: "".into(),
        last_turn: None,
        project: None,
        extra: None,
    }
}

/// The first node with this label whose left edge is at or past `from`.
fn node(rig: &Rig, label: &str, from: f32) -> Option<Rect> {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label && n.rect().x >= from)
        .map(|n| n.rect())
}

/// Pumps until the panel shows a node with `label`: the line of a call
/// comes from the data plane after the tool opens.
fn wait_for(rig: &mut Rig, label: &str) {
    let started = std::time::Instant::now();
    loop {
        rig.pump();
        if node(rig, label, 272.0).is_some() {
            return;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "never shown: {label:?}"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

fn click(rig: &mut Rig, label: &str) {
    let rect =
        node(rig, label, 272.0).unwrap_or_else(|| panic!("no {label:?} in the Details view"));
    rig.click(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
}

#[test]
fn a_linked_session_shows_the_title_the_directory_gives_it() {
    let child = child_summary("Look it up for me");
    let mut rig = rig(
        0,
        vec![DirectoryUpdate::Listing {
            machine: "alpha".into(),
            sessions: vec![child],
        }],
    );
    let key = SessionKey::new("alpha", &child_id("fixture", "sub"));
    rig.settle("the directory lists the child", |desk| {
        desk.hub().directory().load().session(&key).is_some()
    });
    click(&mut rig, "Linked sessions");
    assert!(node(&rig, "Look it up for me", 272.0).is_some());
    let id = child_id("fixture", "sub");
    assert!(
        node(&rig, &id.chars().take(12).collect::<String>(), 272.0).is_none(),
        "the id is not shown once a title is"
    );
}

#[test]
fn a_linked_session_the_directory_does_not_list_shows_the_start_of_its_id() {
    let mut rig = rig(0, Vec::new());
    click(&mut rig, "Linked sessions");
    let id = child_id("fixture", "sub");
    let short: String = id.chars().take(12).collect();
    assert!(node(&rig, &short, 272.0).is_some(), "{short}");
}

/// Opens `tool` under Tools and waits until the hub has built the call
/// index and the summary holds it.
fn open_tool(rig: &mut Rig, tool: &str) {
    click(rig, &ev_live::row::tool_label(tool));
    rig.settle("the call index is built", |desk| {
        desk.feed().is_some_and(|f| {
            f.snapshot().summary.calls_watched && f.snapshot().summary.calls_of(tool).is_some()
        })
    });
}

/// The index in the feed of the first call of `tool` and its row id.
fn first_call_row(rig: &mut Rig, tool: &str) -> (usize, u64) {
    let feed = rig.desk().feed().expect("feed");
    let snap = Arc::clone(feed.snapshot());
    let id = snap
        .summary
        .calls_of(tool)
        .and_then(|calls| calls.get(0))
        .expect("a call")
        .row
        .0;
    let at = snap
        .rows
        .iter()
        .position(|r| r.id.0 == id)
        .expect("the call is a row");
    (at, id)
}

#[test]
fn a_tool_lists_its_calls_with_their_hints_and_a_click_shows_the_call_in_the_feed() {
    let mut rig = rig(40, Vec::new());
    click(&mut rig, "Tools");
    open_tool(&mut rig, "read_file");
    let (at, _) = first_call_row(&mut rig, "read_file");
    let in_view = |rig: &mut Rig| {
        rig.desk()
            .feed()
            .and_then(|f| f.view().layout().map(|l| l.rows_in_view.contains(&at)))
            .unwrap_or(false)
    };
    assert!(!in_view(&mut rig), "the first turn is far above the view");
    // the hints as the shell's directory scopes them: the read after the
    // shell call names /other is relative to it
    for hint in ["./a.rs", "./b.rs", "./c.rs", "./d.rs"] {
        wait_for(&mut rig, hint);
    }
    click(&mut rig, "./a.rs");
    rig.settle("the feed shows the call", |desk| {
        desk.feed()
            .and_then(|f| f.view().layout().map(|l| l.rows_in_view.contains(&at)))
            .unwrap_or(false)
    });
    // the click showed the conversation first: Details is behind it
    assert!(rig.desk().conversation_shown());
    rig.desk().show_details();
    rig.nudge();
    // a second click on the tool closes its list
    click(&mut rig, &ev_live::row::tool_label("read_file"));
    assert!(node(&rig, "./a.rs", 272.0).is_none());
}

#[test]
fn a_call_far_from_the_viewport_shows_its_hint_when_its_tool_opens() {
    let mut rig = rig(60, Vec::new());
    click(&mut rig, "Tools");
    // before the tool opens no line is asked for: only its count shows
    assert!(node(&rig, "./a.rs", 272.0).is_none());
    open_tool(&mut rig, "read_file");
    let (at, _) = first_call_row(&mut rig, "read_file");
    let far = rig
        .desk()
        .feed()
        .and_then(|f| f.view().layout().map(|l| !l.rows_in_view.contains(&at)))
        .unwrap_or(false);
    assert!(far, "the call's row is far from the view");
    // the lines come from the rows of the calls, wherever they are, and
    // the feed does not move for them
    wait_for(&mut rig, "./a.rs");
    wait_for(&mut rig, "./d.rs");
    let still_far = rig
        .desk()
        .feed()
        .and_then(|f| f.view().layout().map(|l| !l.rows_in_view.contains(&at)))
        .unwrap_or(false);
    assert!(still_far, "listing the calls did not scroll the feed");
}
