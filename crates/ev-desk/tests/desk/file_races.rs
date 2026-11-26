//! What a file tab keeps when an answer and the reader's keys meet in
//! one frame.

use crate::common;

use common::{Bus, Rig, journal_titled};
use ev_host::{Event, Key, KeyEvent, KeyState, Modifiers, code};

fn key_event(c: char) -> Event {
    Event::Key(KeyEvent::new(KeyState::Down, Key::char(c)).with_text(&c.to_string()))
}

fn press(rig: &mut Rig, c: char) {
    rig.send(key_event(c));
    rig.pump();
}

fn command(rig: &mut Rig, text: &str) {
    press(rig, ':');
    for c in text.chars() {
        press(rig, c);
    }
    rig.enter(false);
}

/// `notes.txt` open on `text` at version `v1`, in NORMAL mode.
fn opened(text: &str) -> (Rig, Bus) {
    let (mut rig, bus) = Rig::with_bus(&journal_titled("A named session", &[("hi", "hello")]));
    rig.desk().show_files(&[]);
    rig.settle("the root is asked for", |_| bus.dir_calls().len() == 1);
    bus.answer_dir(0, Ok(&["notes.txt"]));
    rig.settle("the listing is shown", |desk| desk.listings_consumed() == 1);
    rig.pump();
    let geometry = rig.script.handler().geometry();
    let at = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == "notes.txt" && n.rect().y >= 40.0)
        .map(|n| n.rect())
        .expect("the file in the tree");
    rig.click(at.x + at.w / 2.0, at.y + at.h / 2.0);
    rig.settle("the file is asked for", |_| bus.file_calls().len() == 1);
    let before = rig.desk().documents_consumed();
    bus.answer_read(0, Ok((text, "v1")));
    rig.settle("the file is shown", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
    (rig, bus)
}

fn text(rig: &mut Rig) -> Option<String> {
    rig.desk()
        .file_tabs()
        .shown_tab()
        .map(|tab| tab.host.editor().text())
}

/// Waits until mail waits for the next frame, without drawing one.
fn until_mail(rig: &mut Rig) {
    let started = std::time::Instant::now();
    while !rig.desk().mail_waiting() {
        assert!(
            started.elapsed() < std::time::Duration::from_secs(20),
            "the answer never reached the inbox"
        );
        std::thread::yield_now();
    }
}

fn reload(rig: &mut Rig, bus: &Bus) {
    rig.desk().shown_file_tab_mut().unwrap().host.start();
    rig.settle("the reload is sent", |_| bus.file_calls().len() == 2);
}

fn reply(rig: &mut Rig, bus: &Bus) {
    reply_with_head(rig, bus, None);
}

fn reply_with_head(rig: &mut Rig, bus: &Bus, head: Option<ev_live::DeferredHead>) {
    let before = rig.desk().documents_consumed();
    bus.answer_open(1, Ok(("NEW\n", "v2")), head);
    until_mail(rig);
    assert_eq!(rig.desk().documents_consumed(), before);
}

fn frame(rig: &mut Rig) {
    rig.send(Event::Visibility(true));
    rig.script.wake_pending();
    rig.pool.run_pending(usize::MAX);
    assert!(rig.script.frame(rig.window));
}

#[test]
fn queued_insert_and_ime_replacement_stay_on_the_original_file() {
    use ev_host::TextEvent;

    for ime in [false, true] {
        for reply_first in [false, true] {
            let (mut rig, bus) = opened("A😀B\n");
            press(&mut rig, 'i');
            let event = if ime {
                let doc = rig
                    .desk()
                    .shown_file_tab_mut()
                    .unwrap()
                    .host
                    .editor_mut()
                    .document_mut();
                doc.select(1, 5);
                frame(&mut rig);
                let range = rig
                    .script
                    .window(rig.window)
                    .unwrap()
                    .text_input()
                    .unwrap()
                    .selection;
                assert_eq!(range, (1, 3));
                TextEvent::CommitReplacing {
                    text: "字".into(),
                    range,
                }
            } else {
                TextEvent::Commit("X".into())
            };
            reload(&mut rig, &bus);
            if reply_first {
                reply(&mut rig, &bus);
            }
            rig.send(Event::Text(event, ev_host::Time::default()));
            if !reply_first {
                reply(&mut rig, &bus);
            }
            frame(&mut rig);
            let tab = rig.desk().file_tabs().shown_tab().unwrap();
            let editor = tab.host.editor();
            assert_eq!(
                editor.text(),
                if ime { "A字B\n" } else { "XA😀B\n" },
                "ime={ime}, reply_first={reply_first}"
            );
            assert_eq!(editor.files.version.as_deref(), Some("v1"));
            assert!(editor.dirty());
            assert!(editor.files.notice.contains("Your draft is kept"));
            click_label(&mut rig, "Reload from disk");
            click_label(&mut rig, "Discard draft");
            assert_eq!(text(&mut rig).as_deref(), Some("NEW\n"));
            assert_eq!(
                bus.file_calls().len(),
                2,
                "the reply was staged for recovery"
            );
        }
    }
}

#[test]
fn working_reload_keeps_queued_text_and_defers_head_until_adopted() {
    for reply_first in [false, true] {
        let (mut rig, bus) = opened("abc\n");
        press(&mut rig, 'i');
        reload(&mut rig, &bus);
        let (loaded_head, head_started) = std::sync::mpsc::channel();
        let head: ev_live::DeferredHead = Box::pin(async move {
            loaded_head.send(()).unwrap();
            Some("base\n".into())
        });
        let mut head = Some(head);
        if reply_first {
            reply_with_head(&mut rig, &bus, head.take());
        }
        rig.send(Event::Text(
            ev_host::TextEvent::Commit("X".into()),
            ev_host::Time::default(),
        ));
        if !reply_first {
            reply_with_head(&mut rig, &bus, head);
        }
        frame(&mut rig);
        let editor = rig.desk().file_tabs().shown_tab().unwrap().host.editor();
        assert_eq!(editor.text(), "Xabc\n", "reply_first={reply_first}");
        assert_eq!(editor.files.version.as_deref(), Some("v1"));
        assert!(editor.files.notice.contains("Your draft is kept"));
        click_label(&mut rig, "Reload from disk");
        assert_eq!(
            head_started.try_recv(),
            Err(std::sync::mpsc::TryRecvError::Empty)
        );
        click_label(&mut rig, "Discard draft");
        assert_eq!(text(&mut rig).as_deref(), Some("NEW\n"));
        head_started
            .recv_timeout(std::time::Duration::from_secs(5))
            .unwrap();
    }
}

#[test]
fn queued_insert_survives_focus_loss_when_reply_hides_the_editor() {
    let (mut rig, bus) = opened("abc\n");
    let serial = rig.desk().file_tabs().shown_tab().unwrap().serial;
    press(&mut rig, 'i');
    reload(&mut rig, &bus);
    rig.send(Event::Text(
        ev_host::TextEvent::Commit("X".into()),
        ev_host::Time::default(),
    ));
    rig.send(Event::Pointer(ev_host::Pointer {
        button: Some(ev_host::Button::Left),
        ..ev_host::Pointer::new(ev_host::PointerKind::Down, (1.0, 1.0))
    }));
    rig.desk().activate_tab(0);
    reply(&mut rig, &bus);
    frame(&mut rig);
    assert!(rig.desk().file_tabs().shown_tab().is_none());
    rig.desk().show_file(serial);
    let editor = rig.desk().file_tabs().shown_tab().unwrap().host.editor();
    assert_eq!(editor.text(), "Xabc\n");
    assert_eq!(editor.files.version.as_deref(), Some("v1"));
    assert!(editor.files.notice.contains("Your draft is kept"));
}

#[test]
fn an_untouched_reload_reaches_a_hidden_tab() {
    let (mut rig, bus) = opened("abc\n");
    let serial = rig.desk().file_tabs().shown_tab().unwrap().serial;
    reload(&mut rig, &bus);
    rig.desk().activate_tab(0);
    rig.pump();
    assert!(rig.desk().file_tabs().shown_tab().is_none());
    reply(&mut rig, &bus);
    frame(&mut rig);
    // Select it again but do not give the editor another frame to settle.
    rig.desk().show_file(serial);
    let editor = rig.desk().file_tabs().shown_tab().unwrap().host.editor();
    assert_eq!(editor.text(), "NEW\n");
    assert_eq!(editor.files.version.as_deref(), Some("v2"));
    assert!(!editor.dirty());
}

#[test]
fn text_typed_in_the_frame_a_save_and_close_is_answered_is_not_lost() {
    let (mut rig, bus) = opened("abc\n");
    command(&mut rig, "wq");
    rig.settle("the save is sent", |_| bus.file_calls().len() == 2);
    // the reader's keys are queued; the answer lands in the same frame
    rig.send(key_event('i'));
    rig.send(Event::Text(
        ev_host::TextEvent::Commit("X".into()),
        ev_host::Time::default(),
    ));
    bus.answer_save(1, Ok("v2"));
    until_mail(&mut rig);
    rig.pump();
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    assert_eq!(rig.desk().file_tabs().len(), 1, "the tab stayed");
    assert_eq!(text(&mut rig).as_deref(), Some("Xabc\n"));
    assert!(rig.desk().file_tabs().shown_tab().unwrap().dirty());
}

fn click_label(rig: &mut Rig, label: &str) {
    let geometry = rig.script.handler().geometry();
    let at = (0..geometry.len())
        .filter_map(|i| geometry.node(i))
        .find(|n| n.label() == label)
        .map_or_else(|| panic!("a {label} button"), |n| n.rect());
    rig.click(at.x + at.w / 2.0, at.y + at.h / 2.0);
}

#[test]
fn text_typed_while_a_reload_is_out_is_kept_and_the_files_text_is_offered() {
    let (mut rig, bus) = opened("abc\n");
    // a refused save, then undo: the buffer is clean and the notice still
    // offers "Reload from disk", which then asks nothing
    press(&mut rig, 'i');
    rig.type_text("X");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    command(&mut rig, "w");
    rig.settle("the save is sent", |_| bus.file_calls().len() == 2);
    let before = rig.desk().documents_consumed();
    bus.answer_save(
        1,
        Err(ev_live::SaveError::Refused {
            code: "invalid".into(),
            message: "no".into(),
        }),
    );
    rig.settle("refused", |desk| desk.documents_consumed() > before);
    rig.pump();
    press(&mut rig, 'u');
    assert!(!rig.desk().file_tabs().shown_tab().unwrap().dirty());
    click_label(&mut rig, "Reload from disk");
    rig.settle("the reload is sent", |_| bus.file_calls().len() == 3);
    // typed while it is out: the editor takes the keys back with a click
    let node = rig
        .desk()
        .file_tabs()
        .shown_tab()
        .expect("the open file")
        .host
        .editor()
        .node();
    let rect = rig.script.handler().geometry().rect(node).expect("editor");
    rig.click(rect.x + rect.w / 2.0, rect.y + rect.h / 2.0);
    press(&mut rig, 'i');
    rig.type_text("Y");
    rig.key(Key::Escape, Modifiers::NONE, code::ESCAPE);
    let before = rig.desk().documents_consumed();
    bus.answer_read(2, Ok(("agent\n", "v2")));
    rig.settle("the answer is consumed", |desk| {
        desk.documents_consumed() > before
    });
    rig.pump();
    assert_eq!(
        text(&mut rig).as_deref(),
        Some("abYc\n"),
        "nothing was lost"
    );
    assert!(rig.desk().file_tabs().shown_tab().unwrap().dirty());
    // "Reload from disk" now offers the file that was read, after asking
    click_label(&mut rig, "Reload from disk");
    assert_eq!(text(&mut rig).as_deref(), Some("abYc\n"), "it asks first");
    click_label(&mut rig, "Discard draft");
    assert_eq!(text(&mut rig).as_deref(), Some("agent\n"));
    assert_eq!(bus.file_calls().len(), 3, "the file read was in hand");
}
