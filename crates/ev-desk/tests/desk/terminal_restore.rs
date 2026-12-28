//! The terminal tab across a restart (`docs/desk.md`, "What
//! happens when the viewer or the session closes"): the workbench keeps
//! the server's terminal id, a new window attaches to the same shell and
//! shows what it retained, quitting never ends a shell and closing the
//! tab does, and the file stays readable by the old viewer.

use crate::common;

use std::sync::Arc;

use common::{Rig, calm};
use ev_desk::persist::Persist;
use ev_desk::record::Records;
use ev_desk::showcase;
use ev_host::{Key, Modifiers, code};
use ev_live::SyntheticTerminals;
use ev_live::terminal::{Status, WireInput};
use serde_json::{Value, json};

/// What the records said of the terminals.
struct Kept {
    terminals: Vec<(ev_live::SessionKey, String)>,
    terminal_active: Option<usize>,
}

/// A window over `records` and a shell source, with one session open.
fn window(records: &Records, source: &Arc<SyntheticTerminals>, follows: usize) -> (Rig, Kept) {
    let (persist, restored) = Persist::open(records.clone()).expect("records");
    let (mut setup, firehose) = showcase::setup(calm(), follows);
    setup.persist = Some(persist);
    let kept = Kept {
        terminals: restored.terminals.clone(),
        terminal_active: restored.terminal_active,
    };
    setup.restored = restored;
    setup.terminals = Some(source.clone());
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    // a terminal may cover the feed, which `ready` waits to see drawn
    rig.settle("the directory is listed", |desk| !desk.sidebar().is_empty());
    (rig, kept)
}

fn open_terminal(rig: &mut Rig) {
    rig.key(Key::char('`'), Modifiers::CTRL, code::BACKQUOTE);
    rig.settle("the shell is live", |desk| {
        desk.terms()
            .shown_tab()
            .is_some_and(|tab| tab.snapshot().status.is_live() && tab.focused())
    });
}

fn workbench(records: &Records) -> Value {
    let text = std::fs::read_to_string(records.workbench()).expect("the workbench file");
    serde_json::from_str(&text).expect("json")
}

fn tabs_of(file: &Value) -> Vec<Value> {
    file["content"]["state"]["workbench"]["columns"]
        .as_array()
        .expect("columns")
        .iter()
        .flat_map(|column| column["tabs"].as_array().expect("tabs"))
        .cloned()
        .collect()
}

fn screen_has(rig: &mut Rig, text: &str) -> bool {
    rig.desk().terms().shown_tab().is_some_and(|tab| {
        tab.snapshot()
            .lines()
            .any(|line| line.text.starts_with(text))
    })
}

#[test]
fn a_restart_attaches_the_same_shell_and_shows_what_it_retained_and_quitting_ends_nothing() {
    let dir = tempfile::tempdir().expect("dir");
    let records = Records::new(dir.path());
    let source = SyntheticTerminals::new();
    let (id, owner);
    {
        let (mut rig, _) = window(&records, &source, 1);
        open_terminal(&mut rig);
        rig.type_text("echo retained");
        rig.enter(false);
        rig.settle("the output", |desk| {
            desk.terms()
                .shown_tab()
                .is_some_and(|t| t.snapshot().lines().any(|l| l.text.starts_with("retained")))
        });
        let tab = rig.desk().terms().shown_tab().expect("shown");
        (id, owner) = (tab.id().to_string(), tab.session.clone());
        // Cmd-Q
        rig.desk().shutdown();
    }
    // the shell outlived the window. Barrier: the window's attachment is
    // gone (its task ended); a close sent on the way out would have run
    // by then, and would have removed the shell from the server
    let started = std::time::Instant::now();
    while source.stats().attached > 0 {
        assert!(started.elapsed().as_secs() < 20, "the attachment ended");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(source.has(&id), "the server still has the shell");
    assert_eq!(source.stats().closes, 0, "quitting closes nothing");
    assert_eq!(source.stats().starts, 1);

    let (mut rig, restored) = window(&records, &source, 0);
    assert_eq!(restored.terminals, [(owner.clone(), id.clone())]);
    assert_eq!(restored.terminal_active, Some(0), "it was on screen");
    rig.settle("the terminal is back, live, with its output", |desk| {
        desk.terms().shown_tab().is_some_and(|t| {
            t.snapshot().status.is_live()
                && t.snapshot().lines().any(|l| l.text.starts_with("retained"))
        })
    });
    assert_eq!(&**rig.desk().terms().shown_tab().expect("shown").id(), id);
    assert_eq!(rig.desk().active_key(), Some(&owner), "over its session");
    assert_eq!(source.stats().starts, 1, "never a replacement");
    assert!(source.stats().attaches >= 2);
    assert!(screen_has(&mut rig, "retained"));
}

#[test]
fn a_terminal_that_was_in_the_background_comes_back_in_the_background() {
    let dir = tempfile::tempdir().expect("dir");
    let records = Records::new(dir.path());
    let source = SyntheticTerminals::new();
    let (id, size);
    {
        let (mut rig, _) = window(&records, &source, 1);
        open_terminal(&mut rig);
        id = (rig.desk().terms().shown_tab().expect("shown").id()).to_string();
        let at = source.clone();
        rig.settle("the shell has the grid's size", |_| {
            at.grid_size(&id).is_some_and(|size| size != (80, 24))
        });
        size = source.grid_size(&id);
        // the session's tab is shown again: the terminal is not
        let owner = rig.desk().active_key().expect("a session").clone();
        rig.desk().open_session(&owner);
        rig.nudge();
        assert!(rig.desk().terms().shown.is_none());
        rig.desk().shutdown();
    }
    let (mut rig, restored) = window(&records, &source, 0);
    assert_eq!(restored.terminals.len(), 1);
    assert_eq!(restored.terminal_active, None);
    assert_eq!(rig.desk().terms().len(), 1);
    assert!(rig.desk().terms().shown.is_none());
    rig.settle("attached in the background", |desk| {
        desk.terms().iter().all(|t| t.snapshot().status.is_live())
    });
    // a stand-in size would make the shell's programs redraw at it
    let to_the_stand_in = |input: &WireInput| matches!(input, WireInput::Resize(size) if (size.cols, size.rows) == (80, 24));
    assert!(!source.stats().inputs.iter().any(to_the_stand_in));
    assert_eq!(source.grid_size(&id), size);
}

#[test]
fn closing_the_tab_ends_the_shell_and_forgets_the_id_once_the_server_answered() {
    let dir = tempfile::tempdir().expect("dir");
    let records = Records::new(dir.path());
    let source = SyntheticTerminals::new();
    let (mut rig, _) = window(&records, &source, 1);
    open_terminal(&mut rig);
    let id = rig
        .desk()
        .terms()
        .shown_tab()
        .expect("shown")
        .id()
        .to_string();
    source.hold_closes(true);
    rig.cmd('w', code::W);
    // the server has not answered: the id is still in the file, so a
    // restart now finds the terminal it may still have
    rig.desk().shutdown();
    let saved = tabs_of(&workbench(&records));
    assert!(
        saved.iter().any(|t| t["id"] == json!(id)),
        "the id stays until the server answers: {saved:?}"
    );
    drop(rig);
    source.hold_closes(false);

    let (mut rig, restored) = window(&records, &source, 0);
    assert_eq!(restored.terminals.len(), 1);
    // closing it for good: the answer arrives, the file forgets it
    rig.settle("restored", |desk| desk.terms().len() == 1);
    let serial = rig.desk().terms().iter().next().expect("tab").serial;
    rig.desk().close_terminal(serial);
    rig.settle("the close is answered", |desk| {
        desk.terms().is_empty() && desk.terms().closing() == 0
    });
    rig.desk().shutdown();
    let saved = tabs_of(&workbench(&records));
    assert!(
        !saved.iter().any(|t| t.get("id").is_some()),
        "no terminal is left in the file: {saved:?}"
    );
}

#[test]
fn a_terminal_the_server_lost_is_said_in_the_tab_and_never_replaced() {
    let dir = tempfile::tempdir().expect("dir");
    let records = Records::new(dir.path());
    let first = SyntheticTerminals::new();
    let id;
    {
        let (mut rig, _) = window(&records, &first, 1);
        open_terminal(&mut rig);
        id = rig
            .desk()
            .terms()
            .shown_tab()
            .expect("shown")
            .id()
            .to_string();
        rig.desk().shutdown();
    }
    // a server that restarted: it knows no terminal
    let second = SyntheticTerminals::new();
    let (mut rig, _) = window(&records, &second, 0);
    rig.settle("lost", |desk| {
        desk.terms().shown_tab().is_some_and(|t| {
            matches!(&t.snapshot().status, Status::Lost(why) if why.contains("no replacement was created"))
        })
    });
    assert_eq!(second.stats().starts, 0, "no replacement shell");
    assert!(rig.center_of("Reconnect").is_some());
    // the tab keeps its id: the file still names the terminal
    rig.desk().shutdown();
    assert!(
        tabs_of(&workbench(&records))
            .iter()
            .any(|t| t["id"] == json!(id))
    );
}

#[test]
fn startup_leaves_placement_alone_until_the_window_changes_it() {
    let dir = tempfile::tempdir().unwrap();
    let records = Records::new(dir.path());
    let source = SyntheticTerminals::new();
    let (mut rig, _) = window(&records, &source, 1);
    rig.ready();
    rig.desk().shutdown();
    drop(rig);

    let mut file = workbench(&records);
    let future = json!({"version": 99, "new_shape": ["future"]});
    for topology in [None, Some(&future)] {
        let bench = file["content"]["state"]["workbench"]
            .as_object_mut()
            .unwrap();
        // The older writer used a width we clamp in memory. Do not migrate it
        // just because startup projects a different live arrangement.
        bench.get_mut("columns").unwrap()[0]["width"] = json!(200.0);
        if let Some(topology) = topology {
            bench.insert("pane_topology".into(), topology.clone());
        }
        std::fs::write(records.workbench(), file.to_string()).unwrap();
        let (mut rig, _) = window(&records, &source, 0);
        rig.ready();
        rig.desk().shutdown();
        // Feed state shares this file and can be saved independently.
        assert_eq!(
            workbench(&records)["content"]["state"]["workbench"],
            file["content"]["state"]["workbench"]
        );
    }

    let (mut rig, _) = window(&records, &source, 0);
    let key = common::key_of(&rig, 1);
    let pane = rig.desk().panes().command();
    rig.desk().open_session_beside(pane, &key);
    rig.ready();
    rig.desk().shutdown();
    let file = workbench(&records);
    let bench = &file["content"]["state"]["workbench"];
    assert_eq!(bench["columns"].as_array().unwrap().len(), 2);
    assert!(bench.get("pane_topology").is_none());
}

#[test]
fn the_workbench_keeps_the_old_shape_and_the_fields_it_does_not_know() {
    let dir = tempfile::tempdir().expect("dir");
    let records = Records::new(dir.path());
    let source = SyntheticTerminals::new();
    let (owner, id);
    {
        let (mut rig, _) = window(&records, &source, 1);
        open_terminal(&mut rig);
        let tab = rig.desk().terms().shown_tab().expect("shown");
        (owner, id) = (tab.session.clone(), tab.id().to_string());
        rig.desk().shutdown();
    }
    // the old viewer's file has more than this one knows
    let mut file = workbench(&records);
    file["future"] = json!(7);
    file["content"]["state"]["workbench"]["columns"][0]["pane"] = json!({"split": 2});
    let tabs = file["content"]["state"]["workbench"]["columns"][0]["tabs"]
        .as_array_mut()
        .expect("tabs");
    tabs.push(json!({"canvas": "sketch"}));
    std::fs::write(records.workbench(), file.to_string()).expect("write");
    {
        let (mut rig, restored) = window(&records, &source, 0);
        assert_eq!(restored.terminals, [(owner.clone(), id.clone())]);
        // a change that rewrites the file
        rig.desk().toggle_sidebar();
        rig.nudge();
        rig.desk().shutdown();
    }
    let file = workbench(&records);
    assert_eq!(file["version"], json!(1));
    assert_eq!(file["future"], json!(7));
    let column = &file["content"]["state"]["workbench"]["columns"][0];
    assert_eq!(column["pane"], json!({"split": 2}));
    assert!(file["content"]["state"].get("surfaces").is_none());
    let machine = owner.machine.to_string();
    let session = owner.id.to_string();
    let tabs = tabs_of(&file);
    // the session tab and the terminal tab, as the old viewer wrote them
    assert!(tabs.contains(&json!([machine, session])), "{tabs:?}");
    assert!(
        tabs.contains(&json!({"owner": [machine, session], "id": id})),
        "{tabs:?}"
    );
    assert!(
        tabs.contains(&json!({"canvas": "sketch"})),
        "a tab of a kind this version does not know is kept"
    );
    assert_eq!(
        file["content"]["state"]["workbench"]["focused"],
        json!({"owner": [machine, session], "id": id}),
        "the terminal on screen has the focus"
    );
}

#[test]
fn showing_a_terminal_of_the_session_on_screen_is_saved_as_the_focus() {
    let dir = tempfile::tempdir().expect("dir");
    let records = Records::new(dir.path());
    let source = SyntheticTerminals::new();
    {
        let (mut rig, _) = window(&records, &source, 1);
        open_terminal(&mut rig);
        let owner = rig.desk().active_key().expect("a session").clone();
        // the session is shown (the focus is saved as the session)...
        rig.desk().open_session(&owner);
        rig.nudge();
        // ...and the reader clicks the terminal's tab: same session
        let serial = rig.desk().terms().iter().next().expect("tab").serial;
        rig.desk().show_terminal(serial);
        rig.nudge();
        assert_eq!(rig.desk().terms().shown, Some(serial));
        rig.desk().shutdown();
    }
    let (_rig, restored) = window(&records, &source, 0);
    assert_eq!(
        restored.terminal_active,
        Some(0),
        "the terminal had the focus"
    );
}

#[test]
fn a_launch_into_settings_is_not_covered_by_the_restored_terminal() {
    let dir = tempfile::tempdir().expect("dir");
    let records = Records::new(dir.path());
    let source = SyntheticTerminals::new();
    {
        let (mut rig, _) = window(&records, &source, 1);
        open_terminal(&mut rig);
        rig.desk().shutdown();
    }
    let (persist, restored) = Persist::open(records.clone()).expect("records");
    assert_eq!(restored.terminal_active, Some(0), "it had the focus");
    let (mut setup, firehose) = showcase::setup(calm(), 0);
    setup.persist = Some(persist);
    setup.restored = restored;
    setup.terminals = Some(source.clone());
    setup.launch = ev_desk::cli::Launch::Settings;
    firehose.pause_live();
    let mut rig = Rig::with_setup(setup, firehose);
    rig.settle("the directory is listed", |desk| !desk.sidebar().is_empty());
    assert!(rig.desk().settings_open(), "the launch asked for Settings");
    // the terminal is back, in the background
    assert_eq!(rig.desk().terms().len(), 1);
    assert!(rig.desk().terms().shown.is_none());
}

#[test]
fn an_unreachable_machines_tabs_survive_a_rearrangement() {
    let dir = tempfile::tempdir().expect("dir");
    let records = Records::new(dir.path());
    let source = SyntheticTerminals::new();
    let (mut rig, _) = window(&records, &source, 1);
    let local = rig.desk().active_key().expect("local session").clone();
    rig.desk().shutdown();
    drop(rig);

    let mut saved = workbench(&records);
    let remote = json!(["unreachable", "remote"]);
    let tabs = json!([
        remote,
        {"owner":remote,"id":"remote-shell"},
        {"file":{"machine":"unreachable","root":"/w","path":"src/main.rs","session":remote}},
        {"view":{"kind":"files","machine":"unreachable","root":"/w","session":remote}},
        {"view":{"kind":"details","session":remote}},
        {"view":{"kind":"review","machine":"unreachable","root":"/w","pull":{"number":42}}}
    ]);
    let state = &mut saved["content"]["state"];
    state["files"] = json!([{"session":remote,"root":"/w","path":"src/main.rs"}]);
    state["views"] = json!([{"session":remote,"kind":"files","root":"/w"}]);
    let arrangement = &mut state["workbench"];
    arrangement["columns"].as_array_mut().unwrap().insert(
        0,
        json!({
            "id": 2, "tabs": tabs, "active": remote, "width": 400.0
        }),
    );
    arrangement["next_id"] = json!(3);
    std::fs::write(records.workbench(), saved.to_string()).unwrap();

    let (mut rig, _) = window(&records, &source, 0);
    let new = ev_live::SessionKey::new(&local.machine, "another-local-session");
    let origin = rig.desk().panes().command();
    rig.desk().open_session_beside(origin, &new);
    rig.nudge();
    rig.desk().shutdown();
    drop(rig);

    let rewritten = workbench(&records);
    let columns = rewritten["content"]["state"]["workbench"]["columns"]
        .as_array()
        .unwrap();
    assert_eq!(columns.len(), 3, "the window saved a new pane");
    let remote_pane = columns.iter().find(|column| column["id"] == 2).unwrap();
    assert_eq!(remote_pane["tabs"], tabs);
    assert_eq!(remote_pane["active"], remote);
    assert_eq!(remote_pane["width"], 400.0);
}
