//! Files and Details views after a restart: the records name them, the
//! window opens them again after the conversations, and the one that was
//! on screen shows. A kind this version does not know is written back.

use crate::common;

use common::{Bus, Rig, journal_titled};
use ev_desk::views::Body;

fn journal() -> String {
    journal_titled("A named session", &[("hi", "hello")])
}

/// A window with Files and Details open and Details on screen.
fn first_run(dir: &std::path::Path) {
    let (mut rig, _bus): (Rig, Bus) = Rig::with_records(&journal(), dir);
    rig.desk().open_files_view();
    rig.nudge();
    rig.desk().open_details_view();
    rig.nudge();
    rig.desk().shutdown();
}

#[test]
fn open_views_and_the_shown_one_come_back() {
    let dir = tempfile::tempdir().expect("dir");
    first_run(dir.path());
    let (mut rig, bus) = Rig::with_records(&journal(), dir.path());
    let kinds: Vec<&str> = rig
        .desk()
        .views()
        .iter()
        .map(|view| match view.body {
            Body::Files(_) => "files",
            Body::Details => "details",
            _ => "other",
        })
        .collect();
    assert_eq!(kinds, ["files", "details"]);
    let shown = rig.desk().views().shown.expect("one is on screen");
    assert!(matches!(
        rig.desk().views().get(shown).map(|v| &v.body),
        Some(Body::Details)
    ));
    // a view that is back but not on screen asks nothing
    rig.pump();
    assert!(
        bus.dir_calls().is_empty(),
        "Files was not shown: no listing"
    );
}

#[test]
fn a_kind_this_version_does_not_know_is_written_back() {
    let dir = tempfile::tempdir().expect("dir");
    first_run(dir.path());
    // a later version added a Git view
    let path = dir.path().join("view-workbench").join("workbench.json");
    let text = std::fs::read_to_string(&path).expect("the workbench record");
    let mut value: serde_json::Value = serde_json::from_str(&text).expect("json");
    value["content"]["state"]["views"]
        .as_array_mut()
        .expect("views")
        .push(serde_json::json!({
            "session": ["alpha", "fixture"], "kind": "git", "worktree": "/w"
        }));
    std::fs::write(&path, value.to_string()).expect("write");
    {
        let (mut rig, _bus): (Rig, Bus) = Rig::with_records(&journal(), dir.path());
        assert_eq!(
            rig.desk().views().len(),
            2,
            "the unknown kind opens nothing"
        );
        // something changes, so the records are written again
        let first = rig.desk().views().iter().next().expect("view").serial;
        rig.desk().close_view(first);
        rig.nudge();
        rig.desk().shutdown();
    }
    let text = std::fs::read_to_string(&path).expect("the workbench record");
    let value: serde_json::Value = serde_json::from_str(&text).expect("json");
    let views = value["content"]["state"]["views"]
        .as_array()
        .expect("views");
    assert!(
        views
            .iter()
            .any(|v| v["kind"] == "git" && v["worktree"] == "/w"),
        "{text}"
    );
}
