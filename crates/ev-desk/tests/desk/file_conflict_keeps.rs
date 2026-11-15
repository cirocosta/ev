//! After a conflicting save, cancelling the reload keeps the conflict on
//! screen, and reloading keeps the cursor's line.

use crate::common;

use common::{Rig, journal_titled};
use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, code};
use ev_live::SaveError;

fn press(rig: &mut Rig, c: char) {
    let event = KeyEvent::new(KeyState::Down, Key::char(c)).with_text(&c.to_string());
    rig.send(Event::Key(event));
    rig.pump();
}

fn says(rig: &Rig, text: &str) -> bool {
    let geometry = rig.script.handler().geometry();
    (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .any(|n| n.label().contains(text))
}

fn click_label(rig: &mut Rig, label: &str) {
    let geometry = rig.script.handler().geometry();
    let at = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label)
        .map_or_else(|| panic!("a {label} button"), |n| n.rect());
    rig.click(at.x + at.w / 2.0, at.y + at.h / 2.0);
}

/// A file of ten lines, the cursor on line 7 with an edit saved into a
/// conflict.
fn conflicted() -> Rig {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]));
    rig.desk().open_file("notes.txt", 0);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    let before = rig.desk().documents_consumed();
    let text = "line 1\nline 2\nline 3\nline 4\nline 5\nline 6\nline 7\nline 8\nline 9\nline 10\n";
    bus.answer_read(0, Ok((text, "v1")));
    rig.settle("the file is shown", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
    press(&mut rig, '6');
    press(&mut rig, 'j');
    press(&mut rig, 'i');
    rig.type_text("X");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    for c in ":w".chars() {
        press(&mut rig, c);
    }
    rig.enter(false);
    rig.settle("the save is sent", |_| bus.file_calls().len() == 2);
    let before = rig.desk().documents_consumed();
    bus.answer_save(
        1,
        Err(SaveError::Conflict {
            server: Some(std::sync::Arc::new(ev_live::FileContent {
                path: "notes.txt".into(),
                content: format!("new first line\n{text}"),
                version: "v9".into(),
                git_head: None,
            })),
        }),
    );
    rig.settle("the conflict is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
    rig
}

fn line(rig: &mut Rig) -> usize {
    rig.desk()
        .file_tabs()
        .shown_tab()
        .map(|tab| tab.host.editor().document().line())
        .expect("a file is shown")
}

#[test]
fn cancelling_the_reload_question_keeps_the_conflict_on_screen() {
    let mut rig = conflicted();
    assert!(says(&rig, "The save conflicted"));
    click_label(&mut rig, "Reload from disk");
    assert!(says(&rig, "Discard the draft to reload"));
    click_label(&mut rig, "Cancel");
    assert!(
        says(&rig, "The save conflicted"),
        "the conflict is still there"
    );
    assert!(says(&rig, "Reload from disk"), "and so is its action");
}

#[test]
fn reloading_from_disk_keeps_the_cursors_line() {
    let mut rig = conflicted();
    assert_eq!(line(&mut rig), 6, "the cursor is on line 7");
    click_label(&mut rig, "Reload from disk");
    click_label(&mut rig, "Discard draft");
    rig.pump();
    let text = rig
        .desk()
        .file_tabs()
        .shown_tab()
        .map(|tab| tab.host.editor().text())
        .expect("a file");
    assert!(text.starts_with("new first line"), "the file was reloaded");
    assert_eq!(line(&mut rig), 6, "the cursor kept its line");
}
