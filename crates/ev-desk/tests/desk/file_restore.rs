//! File tabs after a restart: the records name them, the window reopens
//! them without asking the server, and a tab reads its file when it is
//! first shown. Unsaved text is never kept.

use crate::common;

use common::{Bus, Rig, journal_titled};
use ev_host::{Event, Key, KeyEvent, KeyState};
use ev_live::FileReadError;

fn journal() -> String {
    journal_titled("A named session", &[("hi", "hello")])
}

fn consumed(rig: &mut Rig, answer: impl FnOnce()) {
    let before = rig.desk().documents_consumed();
    answer();
    rig.settle("the answer is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
}

fn says(rig: &Rig, text: &str) -> bool {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .any(|n| n.label().contains(text))
}

/// A window that had `notes.txt` (at line 3, edited) and `gone.txt` open,
/// the first one shown when it quit.
fn first_run(dir: &std::path::Path) {
    let (mut rig, bus): (Rig, Bus) = Rig::with_records(&journal(), dir);
    let text = "line\n".repeat(10);
    rig.desk().open_file("gone.txt", 0);
    rig.settle("gone is asked for", |_| bus.file_calls().len() == 1);
    consumed(&mut rig, || bus.answer_read(0, Ok(("x\n", "v1"))));
    rig.desk().open_file("notes.txt", 3);
    rig.settle("notes is asked for", |_| bus.file_calls().len() == 2);
    consumed(&mut rig, || bus.answer_read(1, Ok((&text, "v1"))));
    // an edit that was never saved
    let key = KeyEvent::new(KeyState::Down, Key::char('i')).with_text("i");
    rig.send(Event::Key(key));
    rig.pump();
    rig.type_text("UNSAVED");
    assert!(rig.desk().file_tabs().shown_tab().unwrap().dirty());
    rig.desk().shutdown();
}

#[test]
fn file_tabs_come_back_lazily_and_a_missing_file_offers_retry() {
    let dir = tempfile::tempdir().expect("dir");
    first_run(dir.path());
    let (mut rig, bus) = Rig::with_records(&journal(), dir.path());
    assert_eq!(rig.desk().file_tabs().len(), 2, "both tabs are back");
    // the shown one reads its file; the other waits for its tab
    rig.settle("the shown file is asked for", |_| {
        !bus.file_calls().is_empty()
    });
    consumed(&mut rig, || {
        bus.answer_read(0, Ok(("line\n".repeat(10).as_str(), "v1")));
    });
    assert_eq!(bus.file_calls().len(), 1, "one file read: the shown one");
    assert_eq!(bus.file_calls()[0].0, "notes.txt");
    let notes = rig.desk().file_tabs().shown_tab().expect("shown again");
    assert_eq!(notes.host.editor().document().line(), 2, "line 3 from 0");
    assert!(!notes.host.editor().text().contains("UNSAVED"));
    assert!(!notes.dirty(), "no draft comes back");
    // showing the other reads it; it no longer exists
    rig.click_label("gone.txt");
    rig.settle("gone is asked for", |_| bus.file_calls().len() == 2);
    consumed(&mut rig, || {
        bus.answer_read(
            1,
            Err(FileReadError::Missing("no such file or directory".into())),
        );
    });
    assert!(says(&rig, "Could not open gone.txt"));
    assert!(says(&rig, "Retry"));
}
