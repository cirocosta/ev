use ev_host::{Event, Key, KeyEvent, KeyState};

use super::Rig;

pub fn press(rig: &mut Rig, c: char) {
    let event = KeyEvent::new(KeyState::Down, Key::char(c)).with_text(&c.to_string());
    rig.send(Event::Key(event));
    rig.pump();
}

pub fn command(rig: &mut Rig, text: &str) {
    press(rig, ':');
    for c in text.chars() {
        press(rig, c);
    }
    rig.enter(false);
}

/// runs the answer and waits for the document to consume it.
pub fn consumed(rig: &mut Rig, answer: impl FnOnce()) {
    let before = rig.desk().documents_consumed();
    answer();
    rig.settle("the answer is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
}

pub fn file_under_test(rig: &mut Rig) -> &mut ev_desk::file_tabs::FileTab {
    let desk = rig.desk();
    if desk
        .views()
        .shown
        .and_then(|serial| desk.preview_source(serial))
        .is_some()
    {
        desk.shown_preview_editor_mut().expect("preview source")
    } else {
        desk.shown_file_tab_mut().expect("file")
    }
}

pub fn replace_file_text(rig: &mut Rig, text: impl Into<String>) -> &mut ev_edit::doc::Document {
    let doc = file_under_test(rig).host.editor_mut().document_mut();
    let len = doc.buffer().len();
    let cx = ev_edit::doc::Cx::default();
    doc.text_event_in(
        &ev_host::TextEvent::CommitReplacing {
            text: text.into(),
            range: (0, len),
        },
        Some(0..len),
        &cx,
    );
    doc.key(&KeyEvent::new(KeyState::Down, Key::Escape), &cx);
    doc
}
