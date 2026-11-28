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
fn pull_request_tabs_restore_by_number_and_survive_together() {
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let (mut rig, _bus): (Rig, Bus) = Rig::with_records(&journal(), dir.path());
    rig.desk().open_details_view();
    rig.nudge();
    rig.desk().shutdown();
    drop(rig);

    let path = dir.path().join("view-workbench/workbench.json");
    let mut value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let first = json!({"view":{"kind":"review","machine":"alpha","root":"/w","pull":42}});
    let second = json!({"view":{"kind":"review","machine":"alpha","root":"/w","pull":41}});
    value["content"]["state"]["views"] = json!([]);
    let workbench = &mut value["content"]["state"]["workbench"];
    workbench["columns"] = json!([{
        "id": 1,
        "tabs": [first.clone(), second.clone()],
        "active": first.clone(),
        "width": 800.0
    }]);
    workbench["focused"] = first;
    std::fs::write(&path, value.to_string()).unwrap();

    let (mut rig, _bus): (Rig, Bus) = Rig::with_records(&journal(), dir.path());
    let labels: Vec<_> = rig
        .desk()
        .views()
        .iter()
        .map(|view| view.label().to_owned())
        .collect();
    assert_eq!(labels.len(), 2, "two pull tabs survive restore: {labels:?}");
    assert!(labels.iter().any(|label| label == "#42"), "{labels:?}");
    assert!(labels.iter().any(|label| label == "#41"), "{labels:?}");
    let shown = rig.desk().views().shown.expect("one pull tab shows");
    assert_eq!(rig.desk().views().get(shown).unwrap().label(), "#42");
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

#[test]
fn native_columns_keep_selections_widths_and_opaque_records_after_a_known_close() {
    use ev_desk::keys::{Action, PaneAction};
    use ev_desk::record::workbench::{Loaded, Tab, WorkbenchFile};
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, _bus): (Rig, Bus) = Rig::with_records(&journal(), dir.path());
    rig.desk().open_details_view();
    rig.nudge();
    rig.desk().run(Action::Pane(PaneAction::Swap));
    rig.nudge();
    rig.desk().run(Action::Pane(PaneAction::Widen));
    rig.nudge();
    assert_eq!(rig.desk().panes().panes().len(), 2);
    let selected: Vec<_> = rig
        .desk()
        .panes()
        .panes()
        .iter()
        .map(|pane| (pane.id(), pane.width(), pane.selected()))
        .collect();
    rig.desk().shutdown();
    drop(rig);
    let path = dir.path().join("view-workbench/workbench.json");
    let mut value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    value["content"]["state"]["workbench"]["columns"].as_array_mut().unwrap().push(serde_json::json!({"id": 81,"tabs":[{"future":"opaque"}],"active":{"future":"opaque"},"width":777,"extra-column":true}));
    value["content"]["state"]["views"][0]["future-metadata"] = serde_json::json!(7);
    std::fs::write(&path, value.to_string()).unwrap();
    let (mut rig, _bus): (Rig, Bus) = Rig::with_records(&journal(), dir.path());
    let actual: Vec<_> = rig
        .desk()
        .panes()
        .panes()
        .iter()
        .map(|pane| (pane.id(), pane.width(), pane.selected().is_some()))
        .collect();
    assert_eq!(
        actual,
        selected
            .iter()
            .map(|(id, width, _)| (*id, *width, true))
            .collect::<Vec<_>>()
    );
    let desk = rig.desk();
    assert!(matches!(
        desk.views().get(desk.views().shown.unwrap()).unwrap().body,
        Body::Details
    ));
    let details = rig.desk().views().shown.unwrap();
    rig.desk().activate_tab(0);
    rig.desk().open_details_view();
    assert_eq!(rig.desk().views().shown, Some(details));
    assert_eq!(rig.desk().panes().command(), selected[0].0);
    rig.desk().close_view(details);
    rig.nudge();
    rig.desk().shutdown();
    drop(rig);
    let Loaded::Ready(file) = WorkbenchFile::load(&path) else {
        panic!("saved file")
    };
    assert_eq!(
        file.content
            .state
            .workbench
            .columns
            .iter()
            .find(|column| column.id == 81)
            .unwrap()
            .tabs,
        [Tab::Other(serde_json::json!({"future":"opaque"}))]
    );
    assert!(
        !file
            .content
            .state
            .workbench
            .columns
            .iter()
            .flat_map(|column| &column.tabs)
            .any(|tab| matches!(tab, Tab::ViewReference { .. })),
        "closed known references do not resurrect from the immutable template"
    );
    let (mut rig, _bus): (Rig, Bus) = Rig::with_records(&journal(), dir.path());
    assert!(rig.desk().views().is_empty());
    rig.desk().shutdown();
}

#[test]
fn legacy_references_do_not_steal_exact_placement() {
    use ev_desk::panes::Resource;
    use serde_json::json;

    let dir = tempfile::tempdir().unwrap();
    let (mut rig, _) = Rig::with_records(&journal(), dir.path());
    rig.desk().open_file("/tmp/notes.txt", 0);
    rig.nudge();
    rig.desk().shutdown();
    drop(rig);

    let path = dir.path().join("view-workbench/workbench.json");
    let mut value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let state = &mut value["content"]["state"];
    state["views"] = json!([{"kind": "files", "session": ["alpha", "fixture"], "root": "/w"}]);
    let bench = &mut state["workbench"];
    let file = bench["columns"][0]["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tab| tab.get("file").is_some())
        .unwrap()
        .clone();
    let files = json!({"view": {"kind": "files", "machine": "alpha", "root": "/w", "session": ["alpha", "fixture"]}});
    let legacy = |mut tab: serde_json::Value, kind: &str| {
        tab[kind].as_object_mut().unwrap().remove("session");
        tab
    };
    bench["columns"] = json!([
        {"id": 1, "tabs": [["alpha", "fixture"], legacy(file.clone(), "file"), legacy(files.clone(), "view")], "width": 500},
        {"id": 2, "tabs": [file, files], "active": file, "width": 500}
    ]);
    bench["focused"] = file;
    bench["next_id"] = json!(3);
    std::fs::write(&path, value.to_string()).unwrap();

    let (mut rig, _) = Rig::with_records(&journal(), dir.path());
    let desk = rig.desk();
    for view in desk.views().iter() {
        assert_eq!(
            desk.panes()
                .placement(Resource::View(view.serial))
                .unwrap()
                .serial(),
            2
        );
    }
    assert_eq!(desk.views().iter().count(), 2);
    assert_eq!(desk.panes().command().serial(), 2);
    rig.desk().shutdown();
}

#[test]
fn ambiguous_legacy_file_marker_does_not_select_a_file() {
    use ev_desk::panes::Resource;
    let dir = tempfile::tempdir().unwrap();
    let (mut rig, _bus): (Rig, Bus) = Rig::with_records(&journal(), dir.path());
    rig.desk().open_file("/tmp/first.txt", 0);
    rig.nudge();
    rig.desk().open_file("/tmp/second.txt", 0);
    rig.nudge();
    rig.desk().shutdown();
    drop(rig);
    let path = dir.path().join("view-workbench/workbench.json");
    let mut value: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let bench = &mut value["content"]["state"]["workbench"];
    let owner = serde_json::json!(["alpha", "fixture"]);
    let marker = serde_json::json!({"owner": owner});
    bench["columns"][0]["tabs"] = serde_json::json!([owner, marker]);
    bench["columns"][0]["active"] = marker.clone();
    bench["focused"] = marker;
    std::fs::write(&path, value.to_string()).unwrap();
    let (mut rig, _bus): (Rig, Bus) = Rig::with_records(&journal(), dir.path());
    assert_eq!(
        rig.desk()
            .views()
            .iter()
            .filter(|view| matches!(view.body, Body::File(_)))
            .count(),
        2
    );
    let panes = rig.desk().panes();
    assert!(matches!(
        panes.pane(panes.command()).unwrap().selected(),
        Some(Resource::Session(_))
    ));
    rig.desk().shutdown();
}
