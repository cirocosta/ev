//! Quitting and the window's close button with unsaved Settings edits:
//! both are refused, the page shows with its question, and a shortcuts
//! write that is out counts as something to lose.

use crate::common;
use crate::common::settings::settings_rig;

use common::{Rig, calm};
use ev_desk::settings::{Files, State, shortcuts};
use ev_desk::showcase;
use ev_host::{Event, code};

fn world() -> (tempfile::TempDir, Rig) {
    let (dir, mut rig) = settings_rig();
    let before = rig.desk().settings_consumed();
    rig.cmd(',', code::COMMA);
    rig.settle("both files read", |d| d.settings_consumed() >= before + 2);
    (dir, rig)
}

/// A General switch toggled, and the page left for a session.
fn dirty_and_away(rig: &mut Rig) {
    rig.click_label("Notification sounds switch");
    assert!(rig.desk().settings_dirty());
    rig.desk().activate_tab(0);
    rig.pump();
    assert!(!rig.desk().settings_open(), "a session shows");
}

#[test]
fn quit_with_unsaved_settings_shows_the_page_and_refuses() {
    let (_dir, mut rig) = world();
    dirty_and_away(&mut rig);
    rig.cmd('q', code::Q);
    rig.pump();
    assert!(!rig.script.host().quit_called, "the edits are not lost");
    assert!(rig.desk().settings_open(), "the page shows");
    assert!(rig.rect_of("Keep editing").is_some(), "with its question");
    assert!(rig.desk().settings_dirty());
    // discarding answers the question; then the quit goes through
    rig.click_label("Discard and close");
    rig.cmd('q', code::Q);
    rig.pump();
    assert!(rig.script.host().quit_called);
}

#[test]
fn the_close_button_asks_the_same() {
    let (_dir, mut rig) = world();
    dirty_and_away(&mut rig);
    rig.send(Event::CloseRequested);
    rig.pump();
    assert!(!rig.script.host().quit_called);
    assert!(rig.desk().settings_open());
    assert!(rig.rect_of("Keep editing").is_some());
}

#[test]
fn a_shortcuts_write_that_is_out_blocks_closing() {
    let dir = tempfile::tempdir().expect("scratch");
    let path = dir.path().join("view-shortcuts.json");
    let mut state = State::new(Files {
        settings: None,
        shortcuts: Some(path.clone()),
    });
    state.shortcuts.snap = Some(shortcuts::load(path).expect("defaults"));
    assert!(!state.blocks_close());
    let keymap = state.shortcuts.snap.as_ref().expect("snap").keymap.clone();
    state.begin_shortcuts_save(keymap).expect("a write starts");
    assert!(state.blocks_close(), "the write is out");
}

#[test]
fn persistence_and_quit_with_held_stderr() {
    use std::io::{ErrorKind, Write};
    use std::os::fd::OwnedFd;
    use std::os::unix::net::UnixStream;
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    // Re-exec because stderr and libtest's output capturing are process-wide.
    const CHILD: &str = "EV_DESK_HELD_STDERR_TEST";
    let mode = std::env::var(CHILD).ok();
    if mode.as_deref() == Some("quit") {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("blocked");
        std::fs::write(&parent, b"not a directory").unwrap();
        let bad = parent.join("record");
        let good = dir.path().join("good");
        let recorder = ev_desk::record::Recorder::with_delay(Duration::ZERO).unwrap();
        recorder.put(&bad, vec![]).unwrap();
        // Wait for the failed write before enqueueing a separate writer round.
        // The first flush must report the failure even while stderr is held.
        let error = recorder.flush().unwrap_err();
        assert!(!error.timed_out);
        assert_eq!(error.failures[0].path, bad);
        recorder.put(&good, b"new".to_vec()).unwrap();
        recorder.flush().unwrap();
        assert_eq!(std::fs::read(good).unwrap(), b"new");
        drop(recorder);

        missing_draft_with_held_stderr();
        let records = ev_desk::record::Records::new(dir.path());
        let (persist, _) = ev_desk::persist::Persist::open(records.clone()).unwrap();
        std::fs::create_dir(records.layout()).unwrap();
        let (mut setup, feed) = showcase::setup(calm(), 1);
        setup.persist = Some(persist);
        let mut rig = Rig::with_setup(setup, feed);
        rig.ready();
        rig.cmd('q', code::Q);
        rig.settle("quit accepted", |desk| desk.quit_requested());
        assert!(rig.script.host().quit_called);
        assert!(
            rig.desk()
                .notice()
                .is_some_and(|text| text.contains("view-layout.json"))
        );
        return;
    }
    if mode.as_deref() == Some("backup") {
        failed_backup_with_held_stderr();
        return;
    }

    let (_held, mut sink) = UnixStream::pair().unwrap();
    sink.set_nonblocking(true).unwrap();
    // Single-byte writes ensure there isn't room left for a short diagnostic.
    loop {
        if let Err(error) = sink.write_all(&[0; 4096]) {
            assert_eq!(error.kind(), ErrorKind::WouldBlock);
            break;
        }
    }
    loop {
        if let Err(error) = sink.write_all(&[0]) {
            assert_eq!(error.kind(), ErrorKind::WouldBlock);
            break;
        }
    }
    sink.set_nonblocking(false).unwrap();
    let mut command = Command::new(std::env::current_exe().unwrap());
    command.args([
        "--exact",
        "settings_quit::persistence_and_quit_with_held_stderr",
        "--nocapture",
    ]);
    let mut child = command
        .env(CHILD, "quit")
        .stderr(Stdio::from(OwnedFd::from(sink)))
        .spawn()
        .unwrap();
    let start = Instant::now();
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert!(status.success(), "held-stderr child: {status}");
            break;
        }
        if start.elapsed() >= Duration::from_secs(8) {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("persistence and Quit did not finish with stderr held");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let output = command
        .env(CHILD, "backup")
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
}

fn missing_draft_with_held_stderr() {
    use ev_desk::persist::Persist;
    use ev_desk::record::{
        Records, WorkbenchFile,
        workbench::{Draft, Loaded},
    };

    let dir = tempfile::tempdir().unwrap();
    let records = Records::new(dir.path());
    let mut seed = Rig::new_paused(calm(), 2);
    seed.ready();
    let keys = [common::key_of(&seed, 0), common::key_of(&seed, 1)];
    std::fs::create_dir_all(records.workbench_directory()).unwrap();
    let tabs: Vec<_> = keys
        .iter()
        .map(|key| serde_json::json!([&*key.machine, &*key.id]))
        .collect();
    let saved = serde_json::json!({"version":1,"content":{"state":{"workbench":{
        "columns":[{"id":1,"tabs":tabs,"active":tabs[0],"width":640.0}],
        "focused":tabs[0],"next_id":2
    }}}});
    std::fs::write(records.workbench(), saved.to_string()).unwrap();
    let (persist, _) = Persist::open(records.clone()).unwrap();
    persist.draft(&keys[0], "missing draft");
    persist.draft(&keys[1], "intact draft");
    persist.flush().unwrap();
    drop(persist);
    let Loaded::Ready(file) = WorkbenchFile::load(&records.workbench()) else {
        panic!("manifest")
    };
    let name = format!("{}/{}", keys[0].machine, keys[0].id);
    let Draft::Payload(id) = &file.content.drafts[&name] else {
        panic!("payload")
    };
    let path = records
        .workbench_directory()
        .join("draft-payloads")
        .join(id);
    let bytes = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();

    let (persist, restored) = Persist::open(records.clone()).unwrap();
    assert_eq!(restored.session(&keys[1]).draft, "intact draft");
    let (mut setup, feed) = showcase::setup(calm(), 2);
    setup.persist = Some(persist);
    setup.restored = restored;
    let mut rig = Rig::with_setup(setup, feed);
    rig.ready();
    rig.desk().activate_tab(0);
    rig.pump();
    assert!(rig.center_of("Saved draft could not be restored").is_some());
    rig.desk().activate_tab(1);
    rig.desk().focus_composer();
    rig.pump();
    rig.type_text(" revised");
    rig.desk().shutdown();
    std::fs::write(path, bytes).unwrap();
    let (_, restored) = Persist::open(records).unwrap();
    assert_eq!(restored.session(&keys[0]).draft, "missing draft");
    assert_ne!(restored.session(&keys[1]).draft, "intact draft");
}

fn failed_backup_with_held_stderr() {
    use std::time::Duration;

    let dir = tempfile::tempdir().unwrap();
    let records = ev_desk::record::Records::new(dir.path());
    std::fs::create_dir_all(records.workbench_directory()).unwrap();
    let original = br#"{"version":9}"#;
    std::fs::write(records.workbench(), original).unwrap();
    // Opening an unusable record itself logs; do it before blocking a backup.
    let (persist, _) = ev_desk::persist::Persist::open(records.clone()).unwrap();
    let blocked = records.workbench().with_extension("json.unusable");
    std::fs::create_dir(&blocked).unwrap();
    let stderr = std::io::stderr();
    let held = stderr.lock();
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        persist.layout(400.0, false);
        tx.send(persist.flush()).unwrap();
    });
    let report = rx.recv_timeout(Duration::from_secs(5));
    drop(held);
    worker.join().unwrap();
    let error = report
        .expect("backup must report before stderr is released")
        .unwrap_err();
    assert_eq!(error.failures.len(), 1, "no duplicate generic backup error");
    let backup = error
        .failures
        .iter()
        .find(|f| f.path == records.workbench())
        .unwrap();
    assert!(backup.error.raw_os_error().is_some(), "{backup}");
    assert_eq!(std::fs::read(records.workbench()).unwrap(), original);
}
